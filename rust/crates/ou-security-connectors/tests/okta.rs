//! Okta's connector against a fake System Log, held to Node's suites (`OktaConnector.test.ts`,
//! `OktaClient.test.ts`): what it asks, what it makes of the answers and what it says when Okta
//! refuses.

use chrono::{DateTime, Utc};
use ou_security_connectors::okta::{default_event_filter, OktaConnector};
use ou_security_connectors::testing::{
    answer, path_of, query_names, query_of, timed_out, with_header, FakeApi,
};
use ou_security_connectors::{
    iso, CheckStatus, ConnectorSettings, FetchOptions, FetchPurpose, FetchResult, FetchWindow,
    HttpRequest, HttpResponse, Provider, SecurityEventConnector, TestOptions,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ORG_URL: &str = "https://acme.okta.com";
const API_TOKEN: &str = "00Zx9QkLm3VpR7tWyB2nHc5JdF8gS4aE6uK1oP0iNv";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn settings(config: Value, secrets: Value) -> ConnectorSettings {
    ConnectorSettings {
        provider: Provider::OktaSystemLog,
        config: object(config),
        secrets: object(secrets),
        alerting_only: true,
        blocking: None,
    }
}

fn usual_settings() -> ConnectorSettings {
    settings(
        json!({ "orgUrl": ORG_URL, "filter": "" }),
        json!({ "apiToken": API_TOKEN }),
    )
}

fn at(text: &str) -> TestResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn window() -> TestResult<FetchWindow> {
    Ok(FetchWindow {
        start: at("2026-09-12T10:00:00.250Z")?,
        end: at("2026-09-13T10:00:00.750Z")?,
    })
}

fn options(max_requests: u64, max_events: usize) -> FetchOptions {
    FetchOptions {
        max_requests,
        max_events,
        request_timeout: Duration::from_secs(30),
        sample_limit: 2,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    }
}

fn event(uuid: &str, hour: u32, changes: Value) -> Value {
    let mut event = json!({
        "uuid": uuid,
        "published": format!("2026-09-12T1{hour}:15:00.123Z"),
        "eventType": "user.session.start",
        "severity": "INFO",
        "displayMessage": "User login to Okta",
        "actor": { "type": "User", "alternateId": format!("user{hour}@example.com") },
        "client": { "ipAddress": format!("203.0.113.{hour}") },
        "outcome": { "result": "SUCCESS" }
    });
    if let (Some(event), Some(changes)) = (event.as_object_mut(), changes.as_object()) {
        event.extend(changes.clone());
    }
    event
}

/// A page of the log, which names itself and the one after it.
fn page(events: &[Value], next: Option<&str>) -> HttpResponse {
    let this = format!("<{ORG_URL}/api/v1/logs?limit=1000>; rel=\"self\"");
    let link = match next {
        Some(after) => {
            format!("{this}, <{ORG_URL}/api/v1/logs?limit=1000&after={after}>; rel=\"next\"")
        }
        None => this,
    };
    with_header(answer(200, &json!(events)), "Link", &link)
}

async fn fetch(
    api: &Arc<FakeApi>,
    settings: &ConnectorSettings,
    options: FetchOptions,
) -> TestResult<FetchResult> {
    Ok(OktaConnector::new(api.clone())
        .fetch_events(settings, window()?, &options)
        .await?)
}

fn uids(result: &FetchResult) -> Vec<&str> {
    result.events.iter().map(|e| e.event_uid.as_str()).collect()
}

#[tokio::test]
async fn a_window_is_read_by_when_events_were_published_page_after_page() -> TestResult {
    let api = FakeApi::new(|_, before| {
        Ok(match before {
            0 => page(
                &[
                    event("A1", 0, json!({})),
                    event(
                        "B2",
                        1,
                        json!({
                            "eventType": "user.account.update_password",
                            "target": [{ "type": "User", "alternateId": "bob@example.com" }]
                        }),
                    ),
                ],
                Some("p1"),
            ),
            // The last event of a page comes again on the next one, and a record that is none.
            1 => page(
                &[
                    event("B2", 1, json!({})),
                    event(
                        "C3",
                        2,
                        json!({ "eventType": "security.threat.detected", "severity": "WARN" }),
                    ),
                    json!({ "errorCode": "E0000011" }),
                ],
                Some("p2"),
            ),
            _ => page(&[], Some("p3")),
        })
    });
    let result = fetch(&api, &usual_settings(), options(20, 100)).await?;

    assert!(result.complete);
    assert_eq!(result.resume_after, None);
    assert_eq!(result.warnings, Vec::<String>::new());
    assert_eq!(
        (
            result.fetched_count,
            result.rejected_count,
            result.request_count
        ),
        (4, 1, 3)
    );
    assert_eq!(uids(&result), ["A1", "B2", "C3"]);
    assert_eq!(
        result
            .events
            .iter()
            .map(|e| e.class_uid)
            .collect::<Vec<_>>(),
        [3002, 3001, 2004]
    );
    assert_eq!(result.events[1].target_user, "bob@example.com");
    // At most two samples, as asked.
    assert_eq!(result.samples.len(), 2);
    assert_eq!(
        serde_json::to_value(&result.samples[0])?,
        json!({
            "id": "A1", "title": "User login to Okta", "severity": "Informational",
            "createdTime": "2026-09-12T10:15:00.123Z", "eventTime": "2026-09-12T10:15:00.123Z"
        })
    );

    let requests = api.requests();
    let first = &requests[0];
    assert_eq!(path_of(first), "/api/v1/logs");
    assert_eq!(
        query_names(first),
        ["filter", "limit", "since", "sortOrder", "until"]
    );
    assert_eq!(
        query_of(first, "since").as_deref(),
        Some("2026-09-12T10:00:00.250Z")
    );
    assert_eq!(
        query_of(first, "until").as_deref(),
        Some("2026-09-13T10:00:00.750Z")
    );
    assert_eq!(query_of(first, "sortOrder").as_deref(), Some("ASCENDING"));
    assert_eq!(query_of(first, "limit").as_deref(), Some("100"));
    assert_eq!(query_of(first, "filter"), Some(default_event_filter()));
    assert!(default_event_filter().starts_with("eventType sw \"user.session\" or eventType sw"));
    // Okta's own address for the next page, as it wrote it.
    assert_eq!(
        requests[1].url,
        format!("{ORG_URL}/api/v1/logs?limit=1000&after=p1")
    );
    for request in &requests {
        assert_eq!(
            request.header_value("authorization"),
            Some(format!("SSWS {API_TOKEN}").as_str())
        );
        assert_eq!(request.timeout, Duration::from_secs(30));
    }
    Ok(())
}

#[tokio::test]
async fn a_read_that_stops_says_where_the_next_goes_on_from() -> TestResult {
    let pages = |_: &HttpRequest, before: usize| {
        Ok(match before {
            0 => page(&[event("A1", 0, json!({}))], Some("p1")),
            1 => page(
                &[event("B2", 1, json!({})), event("C3", 2, json!({}))],
                Some("p2"),
            ),
            _ => page(&[event("D4", 3, json!({}))], None),
        })
    };

    let api = FakeApi::new(pages);
    let result = fetch(&api, &usual_settings(), options(2, 100)).await?;
    assert!(!result.complete);
    assert_eq!(
        result.resume_after.map(iso).as_deref(),
        Some("2026-09-12T12:15:00.123Z")
    );
    assert_eq!(
        result.warnings,
        ["Stopped after 2 requests with events still unread in the window 2026-09-12T10:00:00.250Z to 2026-09-13T10:00:00.750Z. The last event read was published at 2026-09-12T12:15:00.123Z."]
    );
    assert_eq!(api.requests().len(), 2);

    // The event it stopped at was not read, so the next poll does not go on from it.
    let api = FakeApi::new(pages);
    let result = fetch(&api, &usual_settings(), options(20, 2)).await?;
    assert_eq!(uids(&result), ["A1", "B2"]);
    assert_eq!(
        result.resume_after.map(iso).as_deref(),
        Some("2026-09-12T11:15:00.123Z")
    );
    assert_eq!(
        result.warnings,
        ["Stopped after collecting 2 events; the window holds more. The last event read was published at 2026-09-12T11:15:00.123Z."]
    );
    assert_eq!(query_of(&api.requests()[0], "limit").as_deref(), Some("2"));
    Ok(())
}

#[tokio::test]
async fn the_connections_own_filter_and_the_days_events_are_tested() -> TestResult {
    let filter = "eventType sw \"user.session\"";
    let api = FakeApi::new(move |request, before| {
        Ok(match before {
            0 => {
                assert_eq!(query_names(request), ["limit"]);
                page(&[event("probe", 0, json!({}))], None)
            }
            1 => page(&[event("A1", 0, json!({}))], Some("more")),
            2 => page(&[event("A1", 0, json!({}))], None),
            _ => page(
                &[event("A1", 0, json!({})), event("B2", 1, json!({}))],
                Some("more"),
            ),
        })
    });
    let connector = OktaConnector::new(api.clone());
    let test = TestOptions {
        request_timeout: Duration::from_secs(15),
        skip_availability: false,
    };
    let tested = connector
        .test_connection(
            &settings(
                json!({ "orgUrl": ORG_URL, "filter": filter }),
                json!({ "apiToken": API_TOKEN }),
            ),
            &test,
        )
        .await;

    let said: Vec<(&str, CheckStatus, &str)> = tested
        .checks
        .iter()
        .map(|check| (check.key.as_str(), check.status, check.message.as_str()))
        .collect();
    assert_eq!(
        said,
        [
            ("authentication", CheckStatus::Pass, "Okta at acme.okta.com accepted the API token for the System Log."),
            ("read-permission", CheckStatus::Pass, "The System Log is readable through the connection's Event filter; the one-record probe over the last 24 hours returned a \"user.session.start\" event."),
            ("detections-available", CheckStatus::Pass, "1 event published in the last 24 hours and 2+ in the last 7 days."),
        ]
    );
    assert_eq!(
        tested.checks[2].details,
        Some(json!({
            "createdLast24h": 1, "createdLast7d": 2, "hasMoreLast24h": false,
            "hasMoreLast7d": true, "usingDefaultFilter": false
        }))
    );

    let requests = api.requests();
    assert_eq!(requests.len(), 4);
    let length = |request: &HttpRequest| -> TestResult<i64> {
        let moment = |name| at(&query_of(request, name).unwrap_or_default());
        Ok((moment("until")? - moment("since")?).num_days())
    };
    assert_eq!((length(&requests[2])?, length(&requests[3])?), (1, 7));
    for request in &requests[1..] {
        assert_eq!(query_of(request, "filter").as_deref(), Some(filter));
    }
    assert_eq!(query_of(&requests[1], "limit").as_deref(), Some("1"));
    assert_eq!(query_of(&requests[3], "limit").as_deref(), Some("1000"));
    Ok(())
}

#[tokio::test]
async fn a_refusal_names_what_failed_what_okta_said_and_what_to_do_and_never_the_token(
) -> TestResult {
    let refused = json!({
        "errorCode": "E0000011",
        "errorSummary": format!("Invalid token provided: {API_TOKEN}"),
        "api_token": API_TOKEN
    });
    for (status, says, remedy) in [
        (
            401,
            "Okta did not accept the API token.",
            "Create a new API token",
        ),
        (
            403,
            "is not allowed to read the System Log",
            "cannot read the System Log",
        ),
        (
            404,
            "Okta answered 404.",
            "Check the Okta organization URL.",
        ),
        (
            429,
            "Okta is rate limiting the token.",
            "Okta is rate limiting this token.",
        ),
        (500, "Okta failed internally", "check status.okta.com"),
        (
            302,
            "Okta redirected the request.",
            "OneUptime could not get an answer from Okta.",
        ),
    ] {
        let body = refused.clone();
        let api = FakeApi::new(move |_, _| Ok(answer(status, &body)));
        let error = fetch(&api, &usual_settings(), options(20, 100))
            .await
            .err()
            .ok_or("Okta refused, and the read did not fail")?
            .to_string();
        assert!(
            error.starts_with(&format!(
                "Okta System Log events request failed (HTTP {status}): {{"
            )),
            "{error}"
        );
        assert!(error.contains("\"errorCode\":\"E0000011\""), "{error}");
        assert!(error.contains(says), "{error}");
        assert!(!error.contains(API_TOKEN), "{error}");

        let tested = OktaConnector::new(api)
            .test_connection(
                &usual_settings(),
                &TestOptions {
                    request_timeout: Duration::from_secs(5),
                    skip_availability: false,
                },
            )
            .await;
        let statuses: Vec<CheckStatus> = tested.checks.iter().map(|check| check.status).collect();
        assert_eq!(
            statuses,
            [CheckStatus::Fail, CheckStatus::Skip, CheckStatus::Skip]
        );
        let remediation = tested.checks[0].remediation.clone().unwrap_or_default();
        assert!(remediation.contains(remedy), "{status}: {remediation}");
        assert!(!serde_json::to_string(&tested.checks)?.contains(API_TOKEN));
    }

    // No answer at all, and answers that are no page of events: never an empty window.
    let api = FakeApi::new(|_, _| Err(timed_out()));
    let error = fetch(&api, &usual_settings(), options(20, 100))
        .await
        .err()
        .ok_or("timed out")?;
    assert_eq!(
        error.to_string(),
        "Okta System Log events request did not complete: Could not reach data source: Timeout Error."
    );
    for (body, says) in [
        ("<html>Sign in</html>", "returned a non-JSON body."),
        (
            "{\"status\":\"ok\"}",
            "returned an unrecognized response shape: {\"status\":\"ok\"}",
        ),
    ] {
        let api = FakeApi::new(move |_, _| Ok(HttpResponse::new(200, body, Default::default())));
        let error = fetch(&api, &usual_settings(), options(20, 100))
            .await
            .err()
            .ok_or(says)?;
        assert!(error.to_string().ends_with(says), "{error}");
    }
    Ok(())
}

#[tokio::test]
async fn a_next_page_outside_the_organization_is_not_followed() -> TestResult {
    for next in [
        "https://evil.example.com/api/v1/logs?after=1",
        "http://acme.okta.com/api/v1/logs?after=1",
        "https://acme.okta.com:8443/api/v1/logs?after=1",
        "not a url",
    ] {
        let api = FakeApi::new(move |_, _| {
            Ok(with_header(
                answer(200, &json!([event("A1", 0, json!({}))])),
                "link",
                &format!("<{next}>; rel=\"next\""),
            ))
        });
        let error = fetch(&api, &usual_settings(), options(20, 100))
            .await
            .err()
            .ok_or(next)?;
        assert!(
            error.to_string().contains("it was not followed."),
            "{error}"
        );
        // The token went to the organization alone.
        assert_eq!(api.requests().len(), 1, "{next}");
    }
    Ok(())
}

#[tokio::test]
async fn a_filter_that_matches_nothing_is_a_warning_and_a_wrong_one_a_failed_read() -> TestResult {
    let custom = settings(
        json!({ "orgUrl": ORG_URL, "filter": "eventType eq \"nothing\"" }),
        json!({ "apiToken": API_TOKEN }),
    );
    let test = TestOptions {
        request_timeout: Duration::from_secs(5),
        skip_availability: false,
    };
    let api = FakeApi::new(|_, _| Ok(page(&[], None)));
    let tested = OktaConnector::new(api)
        .test_connection(&custom, &test)
        .await;
    assert_eq!(tested.checks[2].status, CheckStatus::Warn);
    assert!(tested.checks[2].remediation.as_deref().is_some_and(
        |r| r.starts_with("The connection's Event filter matched nothing in seven days.")
    ));

    let api = FakeApi::new(|_, before| {
        Ok(match before {
            0 => page(&[], None),
            _ => answer(400, &json!({ "errorCode": "E0000053" })),
        })
    });
    let tested = OktaConnector::new(api)
        .test_connection(&custom, &test)
        .await;
    let statuses: Vec<CheckStatus> = tested.checks.iter().map(|check| check.status).collect();
    assert_eq!(
        statuses,
        [CheckStatus::Pass, CheckStatus::Fail, CheckStatus::Skip]
    );
    assert!(tested.checks[1]
        .remediation
        .as_deref()
        .is_some_and(|r| r.contains("not a valid System Log filter expression")));
    Ok(())
}

#[test]
fn settings_that_cannot_work_are_refused_by_the_name_the_form_gives_them() {
    let connector = OktaConnector::new(FakeApi::new(|_, _| Err(timed_out())));
    let long = "x".repeat(2001);
    for (org_url, filter, token, refusal) in [
        ("https://acme.okta.com/", "", API_TOKEN, None),
        ("https://acme.oktapreview.com", "debugContext.debugData.published eq \"x\"", API_TOKEN, None),
        ("", "", API_TOKEN, Some("Okta organization URL is required.")),
        ("acme.okta.com", "", API_TOKEN, Some("Okta organization URL must be an absolute URL such as https://acme.okta.com.")),
        ("http://acme.okta.com", "", API_TOKEN, Some("Okta organization URL must use https.")),
        ("https://acme.okta.com?x=1", "", API_TOKEN, Some("Okta organization URL must not contain a query string or fragment.")),
        ("https://acme.okta.com/api/v1/logs", "", API_TOKEN, Some("Okta organization URL must be the org's base URL without a path (for example https://acme.okta.com, not https://acme.okta.com/api/v1/logs).")),
        ("https://acme-admin.okta.com", "", API_TOKEN, Some("Okta organization URL must be the org URL users sign in to (for example https://acme.okta.com), not the Admin Console's -admin URL.")),
        (ORG_URL, long.as_str(), API_TOKEN, Some("Event filter must be at most 2000 characters.")),
        (ORG_URL, "a\nb", API_TOKEN, Some("Event filter must be a single-line filter expression.")),
        (ORG_URL, "published gt \"2026\"", API_TOKEN, Some("Event filter must not filter on the published attribute; the connector sets the time range itself.")),
        (ORG_URL, "", "", Some("API token is required.")),
        (ORG_URL, "", "SSWS 00abc", Some("API token must be pasted without the 'SSWS' prefix.")),
        (ORG_URL, "", "00abc def", Some("API token must be the token value alone, without spaces.")),
    ] {
        let checked = connector.validate_settings(&settings(
            json!({ "orgUrl": org_url, "filter": filter }),
            json!({ "apiToken": token }),
        ));
        let said = checked.err().map(|error| error.to_string());
        assert_eq!(said.as_deref(), refusal, "{org_url} {filter}");
    }
}
