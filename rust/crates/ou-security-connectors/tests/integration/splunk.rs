//! Splunk's connector against a fake search head, held to Node's suites (`SplunkClient.test.ts`,
//! `SplunkConnector.test.ts`).

use chrono::{DateTime, Duration as Span, Utc};
use ou_security_connectors::splunk::SplunkConnector;
use ou_security_connectors::testing::{answer, field_of, path_of, FakeApi};
use ou_security_connectors::{
    iso, CheckStatus, ConnectorError, ConnectorSettings, FetchOptions, FetchPurpose, FetchResult,
    FetchWindow, HttpRequest, HttpResponse, Provider, SecurityEventConnector, TestOptions,
    TransportError,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TOKEN: &str = "eyJraWQiOiJzcGx1bmsuc2VjcmV0In0";
const EXPORT: &str = "/services/search/v2/jobs/export";
const OLD_EXPORT: &str = "/services/search/jobs/export";
const CONTEXT: &str = "/services/authentication/current-context";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn settings(config: Value, secrets: Value) -> ConnectorSettings {
    let mut all = object(json!({ "url": "https://splunk.example.com:8089/" }));
    all.extend(object(config));
    ConnectorSettings {
        provider: Provider::SplunkEnterpriseSecurity,
        config: all,
        secrets: object(secrets),
        alerting_only: true,
        blocking: None,
    }
}

fn with_token() -> ConnectorSettings {
    settings(json!({}), json!({ "apiToken": TOKEN }))
}

fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_789_207_200, 250_000_000).unwrap_or_default()
}

/// What an export streams: a line a row, after one of what it found so far.
fn lines(rows: &[Value]) -> HttpResponse {
    let mut body = json!({ "preview": true, "result": { "_time": "preview" } }).to_string() + "\n";
    for row in rows {
        body += &(json!({ "preview": false, "result": row }).to_string() + "\n");
    }
    HttpResponse::new(200, body, BTreeMap::new())
}

fn notable(minutes: i64) -> Value {
    json!({ "_time": iso(start() + Span::minutes(minutes)), "event_id": format!("n{minutes}"), "rule_name": "Rule" })
}

async fn fetch(api: &Arc<FakeApi>, max_events: usize) -> Result<FetchResult, ConnectorError> {
    let window = FetchWindow {
        start: start(),
        end: start() + Span::days(1),
    };
    let options = FetchOptions {
        max_requests: 20,
        max_events,
        request_timeout: Duration::from_secs(5),
        sample_limit: 2,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    };
    SplunkConnector::new(api.clone())
        .fetch_events(&with_token(), window, &options)
        .await
}

#[tokio::test]
async fn a_window_is_exported_oldest_first_and_goes_on_from_the_last_row_when_it_holds_more(
) -> TestResult {
    let api = FakeApi::new(|_, _| Ok(lines(&[notable(1), notable(2), notable(3)])));
    let result = fetch(&api, 100).await?;
    assert!(result.complete && result.warnings.is_empty());
    let uids: Vec<&str> = result
        .events
        .iter()
        .map(|event| event.event_uid.as_str())
        .collect();
    assert_eq!(uids, ["n1", "n2", "n3"]);
    let request = &api.requests()[0];
    assert_eq!(
        request.url,
        format!("https://splunk.example.com:8089{EXPORT}")
    );
    assert_eq!(
        request.header_value("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(
        field_of(request, "search").as_deref(),
        Some("search index=notable | fields * | sort 0 _time | head 101")
    );
    // Whole seconds, outwards.
    assert_eq!(
        field_of(request, "earliest_time").as_deref(),
        Some("1789207200")
    );
    assert_eq!(
        field_of(request, "latest_time").as_deref(),
        Some("1789293601")
    );

    let result = fetch(&api, 2).await?;
    assert_eq!((result.complete, result.events.len()), (false, 2));
    assert_eq!(result.resume_after, Some(start() + Span::minutes(2)));
    assert!(result.warnings[0]
        .starts_with("Stopped after collecting 2 records; the window holds more."));
    Ok(())
}

#[tokio::test]
async fn an_older_search_head_is_asked_where_it_has_the_export() -> TestResult {
    let api = FakeApi::new(|request, _| {
        Ok(if path_of(request) == OLD_EXPORT {
            lines(&[notable(1)])
        } else {
            answer(404, &json!({}))
        })
    });
    let result = fetch(&api, 100).await?;
    assert_eq!((result.events.len(), result.request_count), (1, 2));
    assert!(result.warnings[0].contains("deprecated search/jobs/export"));
    Ok(())
}

#[tokio::test]
async fn an_answer_that_is_no_export_is_never_an_empty_window() -> TestResult {
    let web = "<!DOCTYPE html><html>Splunk Web</html>";
    let fatal =
        json!({ "messages": [{ "type": "FATAL", "text": format!("Error in 'search' {TOKEN}") }] })
            .to_string();
    for (status, body, said) in [
        (
            200,
            web.to_owned(),
            "is not newline-delimited JSON. Splunk answered with HTML",
        ),
        (
            200,
            fatal,
            "was rejected by Splunk on an HTTP 200: Error in 'search'",
        ),
        (
            403,
            json!({ "messages": [{ "type": "WARN", "text": format!("no {TOKEN}") }] }).to_string(),
            "search export failed (HTTP 403): ",
        ),
    ] {
        let api =
            FakeApi::new(move |_, _| Ok(HttpResponse::new(status, body.clone(), BTreeMap::new())));
        let error = fetch(&api, 100).await.err().ok_or(said)?.to_string();
        assert!(
            error.starts_with("Splunk Enterprise Security search export ") && error.contains(said),
            "{error}"
        );
        assert!(!error.contains(TOKEN), "{error}");
    }
    Ok(())
}

async fn statuses(
    api: impl Fn(&HttpRequest, usize) -> Result<HttpResponse, TransportError> + Send + Sync + 'static,
    settings: &ConnectorSettings,
) -> Vec<(String, CheckStatus, String)> {
    let options = TestOptions {
        request_timeout: Duration::from_secs(5),
        skip_availability: false,
    };
    let tested = SplunkConnector::new(FakeApi::new(api))
        .test_connection(settings, &options)
        .await;
    tested
        .checks
        .into_iter()
        .map(|check| {
            (
                check.key,
                check.status,
                format!(
                    "{} {}",
                    check.message,
                    check.remediation.unwrap_or_default()
                ),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_test_says_who_splunk_takes_the_credentials_for_and_what_the_search_finds() -> TestResult
{
    use CheckStatus::{Fail, Pass, Skip};
    let context = json!({ "entry": [{ "content": { "username": "reader", "roles": ["ess_user"], "capabilities": ["search"] } }] });
    let by_password = settings(
        json!({ "username": "reader" }),
        json!({ "password": "correct horse" }),
    );
    let made = statuses(
        move |request, _| {
            if path_of(request) == CONTEXT {
                assert_eq!(
                    request.header_value("authorization"),
                    Some("Basic cmVhZGVyOmNvcnJlY3QgaG9yc2U=")
                );
                return Ok(answer(200, &context));
            }
            let is_count =
                field_of(request, "search").is_some_and(|search| search.ends_with("| stats count"));
            Ok(if is_count {
                lines(&[json!({ "count": "7" })])
            } else {
                lines(&[notable(1)])
            })
        },
        &by_password,
    )
    .await;
    let came: Vec<(&str, CheckStatus)> = made
        .iter()
        .map(|(key, status, _)| (key.as_str(), *status))
        .collect();
    assert_eq!(
        came,
        [
            ("authentication", Pass),
            ("read-permission", Pass),
            ("detections-available", Pass)
        ]
    );
    assert!(made[0].2.starts_with(
        "Splunk accepted the username and password as user reader with roles: ess_user."
    ));
    assert!(made[2]
        .2
        .starts_with("7 records created in the last 24 hours and 7 in the last 7 days."));

    let made = statuses(
        |_, _| Ok(answer(401, &json!({ "messages": [] }))),
        &with_token(),
    )
    .await;
    let came: Vec<CheckStatus> = made.iter().map(|(_, status, _)| *status).collect();
    assert_eq!(came, [Fail, Skip, Skip]);
    assert!(
        made[0]
            .2
            .contains("Create a new authentication token in Splunk"),
        "{}",
        made[0].2
    );

    for (secrets, config, why) in [
        (
            json!({}),
            json!({}),
            "Provide an Authentication token, or a Username and Password.",
        ),
        (
            json!({ "password": "x" }),
            json!({}),
            "Username is required when a Password is set.",
        ),
        (
            json!({}),
            json!({ "username": "x" }),
            "Password is required when a Username is set and no Authentication token is given.",
        ),
    ] {
        let refused = SplunkConnector::new(FakeApi::new(|_, _| Ok(answer(200, &json!({})))))
            .validate_settings(&settings(config, secrets));
        assert_eq!(
            refused.err().map(|error| error.to_string()).as_deref(),
            Some(why)
        );
    }
    Ok(())
}
