//! CrowdStrike Falcon's connector against a fake Falcon API, held to Node's suites
//! (`CrowdStrikeFalconConnector.test.ts`, `CrowdStrikeFalconClient.test.ts`,
//! `BlockingConnectionChecks.test.ts`).

use chrono::{DateTime, Duration as Span, Utc};
use ou_security_connectors::crowdstrike_falcon::{created_between, CrowdStrikeFalconConnector};
use ou_security_connectors::testing::{
    answer, field_of, json_of, path_of, query_of, timed_out, with_header, FakeApi,
};
use ou_security_connectors::{
    iso, CheckStatus, ConnectorSettings, FetchOptions, FetchPurpose, FetchResult, FetchWindow,
    HttpRequest, HttpResponse, Provider, SecurityEventConnector, TestOptions, TransportError,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const CLIENT_ID: &str = "5c3a1f6e8b7d4c2a9e0f1b2c3d4e5f60";
const CLIENT_SECRET: &str = "Zq3vT8kLmN5pR7sU2wXyA4bC6dE9fGhJ";
const ACCESS_TOKEN: &str = "falcon-access-token-0123456789abcdef";

const TOKEN: &str = "/oauth2/token";
const QUERY: &str = "/alerts/queries/alerts/v2";
const ENTITIES: &str = "/alerts/entities/alerts/v2";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn settings(config: Value) -> ConnectorSettings {
    ConnectorSettings {
        provider: Provider::CrowdStrikeFalcon,
        config: object(config),
        secrets: object(json!({ "clientSecret": CLIENT_SECRET })),
        alerting_only: true,
        blocking: None,
    }
}

fn usual_settings() -> ConnectorSettings {
    settings(json!({ "clientId": CLIENT_ID, "cloud": "us-2" }))
}

fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_789_207_200, 0).unwrap_or_default()
}

fn window() -> FetchWindow {
    FetchWindow {
        start: start(),
        end: start() + Span::days(1),
    }
}

fn options(max_requests: u64, max_events: usize) -> FetchOptions {
    FetchOptions {
        max_requests,
        max_events,
        request_timeout: Duration::from_secs(5),
        sample_limit: 2,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    }
}

fn id(index: usize) -> String {
    format!("cid:ind:host:{index:06}")
}

/// The alert of an id, created a second after the one before it.
fn alert(id: &str) -> Value {
    let index: i64 = id
        .rsplit(':')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let created = start() + Span::seconds(index);
    json!({
        "composite_id": id,
        "display_name": "Adware/PUP detected",
        "description": format!("Alert {index}"),
        "severity_name": "high",
        "created_timestamp": iso(created),
        "timestamp": iso(created - Span::hours(1)),
        "device": { "hostname": "ABC709-1175" }
    })
}

fn token() -> HttpResponse {
    answer(
        201,
        &json!({ "access_token": ACCESS_TOKEN, "expires_in": 1799 }),
    )
}

/// Falcon with `count` alerts, its ids paged and its alerts given back in no order.
fn falcon(
    count: usize,
    says_total: bool,
) -> impl Fn(&HttpRequest, usize) -> Result<HttpResponse, TransportError> + Send + Sync {
    move |request, _| {
        Ok(match path_of(request).as_str() {
            TOKEN => token(),
            QUERY => {
                let number = |name| {
                    query_of(request, name)
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0)
                };
                let (limit, offset): (usize, usize) = (number("limit"), number("offset"));
                let ids: Vec<String> = (offset..count.min(offset + limit)).map(id).collect();
                let pagination = if says_total {
                    json!({ "pagination": { "total": count, "offset": offset, "limit": limit } })
                } else {
                    json!({})
                };
                answer(200, &json!({ "meta": pagination, "resources": ids }))
            }
            ENTITIES => {
                let mut alerts: Vec<Value> = json_of(request)["composite_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(alert)
                    .collect();
                alerts.reverse();
                answer(200, &json!({ "resources": alerts }))
            }
            other => answer(404, &json!({ "path": other })),
        })
    }
}

async fn fetch(api: &Arc<FakeApi>, options: FetchOptions) -> TestResult<FetchResult> {
    Ok(CrowdStrikeFalconConnector::new(api.clone())
        .fetch_events(&usual_settings(), window(), &options)
        .await?)
}

#[tokio::test]
async fn the_alerts_created_in_a_window_are_read_page_after_page_oldest_first() -> TestResult {
    let api = FakeApi::new(falcon(1500, true));
    let result = fetch(&api, options(20, 10_000)).await?;

    assert!(result.complete);
    assert_eq!(result.resume_after, None);
    assert_eq!((result.fetched_count, result.request_count), (1500, 5));
    assert_eq!(result.events.len(), 1500);
    // Put back in the order they were created in, whatever order Falcon answered in.
    assert_eq!(result.events[0].event_uid, id(0));
    assert_eq!(result.events[1499].event_uid, id(1499));
    assert_eq!(result.events[0].severity_name, "High");
    assert_eq!(result.samples.len(), 2);
    assert_eq!(result.samples[0].created_time, Some(iso(start())));
    assert_eq!(
        result.samples[0].event_time,
        Some(iso(start() - Span::hours(1)))
    );

    let requests = api.requests();
    let paths: Vec<String> = requests.iter().map(path_of).collect();
    assert_eq!(paths, [TOKEN, QUERY, ENTITIES, QUERY, ENTITIES]);
    let signed_in = &requests[0];
    assert_eq!(
        signed_in.url,
        "https://api.us-2.crowdstrike.com/oauth2/token"
    );
    assert_eq!(field_of(signed_in, "client_id").as_deref(), Some(CLIENT_ID));
    assert_eq!(
        field_of(signed_in, "client_secret").as_deref(),
        Some(CLIENT_SECRET)
    );
    let asked = &requests[1];
    assert_eq!(
        query_of(asked, "filter"),
        Some(created_between(window().start, window().end))
    );
    assert!(created_between(window().start, window().end)
        .starts_with("created_timestamp:>='2026-09-12T10:00:00.000Z'+created_timestamp:<'"));
    // The `+` between the two is escaped, or Falcon would read a space.
    assert!(asked.url.contains("%2Bcreated_timestamp"), "{}", asked.url);
    assert_eq!(
        query_of(asked, "sort").as_deref(),
        Some("created_timestamp.asc")
    );
    assert_eq!(query_of(&requests[3], "offset").as_deref(), Some("1000"));
    for request in &requests[1..] {
        assert_eq!(
            request.header_value("Authorization"),
            Some(format!("Bearer {ACCESS_TOKEN}").as_str())
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_read_that_stops_names_the_creation_time_it_got_to() -> TestResult {
    // The requests a poll may make are spent: nine pages, and the sign-in.
    let api = FakeApi::new(falcon(12_000, true));
    let result = fetch(&api, options(20, 20_000)).await?;
    assert!(!result.complete);
    assert_eq!((result.request_count, result.fetched_count), (19, 9000));
    let last = start() + Span::seconds(8999);
    assert_eq!(result.resume_after, Some(last));
    assert_eq!(
        result.warnings,
        [format!("Stopped after 19 requests before reading the whole window. Alerts are read oldest first; every alert created before {} was read.", iso(last))]
    );

    // Falcon pages no further than 10,000.
    let api = FakeApi::new(falcon(12_000, false));
    let result = fetch(&api, options(100, 20_000)).await?;
    assert_eq!(result.resume_after, Some(start() + Span::seconds(9999)));
    assert!(result.warnings[0].starts_with(
        "Falcon's alerts query cannot page past 10000 results and this window holds more."
    ));

    // The most alerts a run takes, reached in the middle of a page: only those are asked for.
    let api = FakeApi::new(falcon(1500, true));
    let result = fetch(&api, options(20, 1200)).await?;
    assert_eq!(result.fetched_count, 1200);
    assert_eq!(result.resume_after, Some(start() + Span::seconds(1199)));
    assert_eq!(
        json_of(&api.requests()[4])["composite_ids"]
            .as_array()
            .map(Vec::len),
        Some(200)
    );
    Ok(())
}

#[tokio::test]
async fn alerts_out_of_order_name_no_place_to_go_on_from() -> TestResult {
    let usual = falcon(1500, true);
    let api = FakeApi::new(move |request, before| {
        if path_of(request) != ENTITIES {
            return usual(request, before);
        }
        let alerts: Vec<Value> = json_of(request)["composite_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, id)| {
                json!({ "composite_id": id, "created_timestamp": iso(start() + Span::seconds(5000 - index as i64)) })
            })
            .collect();
        Ok(answer(200, &json!({ "resources": alerts })))
    });
    let result = fetch(&api, options(3, 10_000)).await?;
    assert!(!result.complete);
    assert_eq!(result.resume_after, None);
    assert_eq!(result.warnings.len(), 2);
    assert!(result.warnings[1].contains("out of created_timestamp order"));
    Ok(())
}

#[tokio::test]
async fn a_token_refused_in_the_middle_of_a_read_is_asked_for_again_once() -> TestResult {
    let usual = falcon(1, true);
    let api = FakeApi::new(move |request, before| match path_of(request).as_str() {
        ENTITIES if before == 0 => Ok(answer(
            401,
            &json!({ "errors": [{ "message": "access denied" }] }),
        )),
        _ => usual(request, before),
    });
    let result = fetch(&api, options(20, 10_000)).await?;
    assert_eq!(result.events.len(), 1);
    let paths: Vec<String> = api.requests().iter().map(path_of).collect();
    assert_eq!(paths, [TOKEN, QUERY, ENTITIES, TOKEN, ENTITIES]);
    Ok(())
}

#[tokio::test]
async fn a_refusal_says_which_step_what_falcon_said_and_never_a_credential() -> TestResult {
    let echo = json!({
        "errors": [{ "code": 403, "message": format!("denied for {CLIENT_SECRET}") }],
        "client_secret": CLIENT_SECRET
    });
    for (refused_path, status, step) in [
        (TOKEN, 403, "token request"),
        (QUERY, 403, "alerts query"),
        (ENTITIES, 500, "alerts fetch"),
        (QUERY, 429, "alerts query"),
    ] {
        let usual = falcon(1, true);
        let echo = echo.clone();
        let api = FakeApi::new(move |request, before| {
            if path_of(request) == refused_path {
                let refusal = answer(status, &echo);
                return Ok(with_header(refusal, "X-RateLimit-RetryAfter", "1789207260"));
            }
            usual(request, before)
        });
        let error = fetch(&api, options(20, 100))
            .await
            .err()
            .ok_or(step)?
            .to_string();
        assert!(
            error.starts_with(&format!(
                "CrowdStrike Falcon {step} failed (HTTP {status}): {{"
            )),
            "{error}"
        );
        assert!(error.contains("denied for [REDACTED]"), "{error}");
        assert!(!error.contains(CLIENT_SECRET), "{error}");
        assert_eq!(
            error.contains("X-RateLimit-RetryAfter: 1789207260"),
            status == 429,
            "{error}"
        );
    }

    let api = FakeApi::new(|_, _| Err(timed_out()));
    let error = fetch(&api, options(20, 100))
        .await
        .err()
        .ok_or("timed out")?;
    assert_eq!(
        error.to_string(),
        "CrowdStrike Falcon token request could not be completed: Could not reach data source: Timeout Error."
    );
    Ok(())
}

async fn test_of(api: Arc<FakeApi>, config: Value) -> Vec<(String, CheckStatus, String, String)> {
    let options = TestOptions {
        request_timeout: Duration::from_secs(5),
        skip_availability: false,
    };
    CrowdStrikeFalconConnector::new(api)
        .test_connection(&settings(config), &options)
        .await
        .checks
        .into_iter()
        .map(|check| {
            (
                check.key,
                check.status,
                check.message,
                check.remediation.unwrap_or_default(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_connection_test_signs_in_reads_one_alert_and_counts_them() -> TestResult {
    let api = FakeApi::new(falcon(12, true));
    let checks = test_of(api, json!({ "clientId": CLIENT_ID, "cloud": "EU-1" })).await;
    let said: Vec<(&str, CheckStatus, &str)> = checks
        .iter()
        .map(|(key, status, message, _)| (key.as_str(), *status, message.as_str()))
        .collect();
    assert_eq!(
        said,
        [
            ("authentication", CheckStatus::Pass, "Falcon issued an OAuth2 access token for the EU-1 cloud (api.eu-1.crowdstrike.com)."),
            ("read-permission", CheckStatus::Pass, "The Alerts API accepted a query with the Alerts: Read scope (1 alert id returned for a one-record probe over the last 24 hours)."),
            ("detections-available", CheckStatus::Pass, "12 alerts created in the last 24 hours and 12 in the last 7 days."),
        ]
    );

    let checks = test_of(
        FakeApi::new(falcon(0, true)),
        json!({ "clientId": CLIENT_ID }),
    )
    .await;
    assert_eq!(checks[2].1, CheckStatus::Warn);
    assert!(checks[2]
        .3
        .starts_with("Confirm that alerts exist for this CID"));
    // Without a total, the one id asked for is all that is known of.
    let checks = test_of(
        FakeApi::new(falcon(5, false)),
        json!({ "clientId": CLIENT_ID }),
    )
    .await;
    assert_eq!(
        checks[2].2,
        "1+ alerts created in the last 24 hours and 1+ in the last 7 days."
    );
    Ok(())
}

#[tokio::test]
async fn a_connection_test_names_one_cause_and_what_to_do() -> TestResult {
    for (refused_path, status, statuses, remedy) in [
        (
            TOKEN,
            403,
            [CheckStatus::Fail, CheckStatus::Skip, CheckStatus::Skip],
            "Check that the Falcon cloud (us-1) is the cloud your CID is hosted in",
        ),
        (
            TOKEN,
            429,
            [CheckStatus::Fail, CheckStatus::Skip, CheckStatus::Skip],
            "Falcon is rate limiting this API client.",
        ),
        (
            QUERY,
            403,
            [CheckStatus::Pass, CheckStatus::Fail, CheckStatus::Skip],
            "enable the Alerts: Read scope",
        ),
        (
            QUERY,
            401,
            [CheckStatus::Pass, CheckStatus::Fail, CheckStatus::Skip],
            "The token was minted but the Alerts API refused it.",
        ),
    ] {
        let usual = falcon(1, true);
        let api = FakeApi::new(move |request, before| {
            if path_of(request) == refused_path {
                return Ok(answer(status, &json!({ "errors": [] })));
            }
            usual(request, before)
        });
        let checks = test_of(api, json!({ "clientId": CLIENT_ID })).await;
        assert_eq!(
            checks.iter().map(|check| check.1).collect::<Vec<_>>(),
            statuses,
            "{refused_path} {status}"
        );
        let failed = checks
            .iter()
            .find(|check| check.1 == CheckStatus::Fail)
            .ok_or("none failed")?;
        assert!(failed.3.contains(remedy), "{}", failed.3);
    }

    let api = FakeApi::new(|_, _| Err(timed_out()));
    let checks = test_of(api, json!({ "clientId": CLIENT_ID, "cloud": "us-gov-1" })).await;
    assert!(
        checks[0].3.ends_with("to api.laggar.gcw.crowdstrike.com."),
        "{}",
        checks[0].3
    );

    let api = FakeApi::new(|_, _| Err(timed_out()));
    let checks = test_of(api.clone(), json!({ "clientId": "short" })).await;
    assert_eq!(checks.len(), 1);
    assert!(checks[0]
        .2
        .starts_with("Client ID must be the Falcon API client ID"));
    assert_eq!(api.requests().len(), 0);
    Ok(())
}

#[tokio::test]
async fn a_connection_that_blocks_files_is_tested_for_the_right_to_and_changes_nothing(
) -> TestResult {
    let config = json!({ "clientId": CLIENT_ID, "cloud": "us-1", "blockIndicators": true });
    for (read, write, status, says) in [
        (200, 400, CheckStatus::Pass, "The API client holds IOC Management: Read and Write. OneUptime holds 2 custom IOCs in Falcon."),
        (200, 403, CheckStatus::Fail, "The API client does not hold IOC Management: Write, so OneUptime cannot add the IOCs that block the files you block."),
        (403, 403, CheckStatus::Fail, "The API client does not hold IOC Management: Read and Write, so OneUptime cannot add the IOCs that block the files you block."),
        (429, 400, CheckStatus::Fail, "CrowdStrike Falcon IOC read check was throttled by CrowdStrike Falcon. OneUptime tries again later."),
    ] {
        let usual = falcon(1, true);
        let api = FakeApi::new(move |request, before| {
            Ok(match path_of(request).as_str() {
                "/iocs/queries/indicators/v1" => answer(read, &json!({ "resources": ["a"] })),
                "/iocs/entities/indicators/v1" => answer(write, &json!({ "resources": [] })),
                "/iocs/combined/indicator/v1" => answer(
                    200,
                    &json!({ "resources": [
                        { "id": "a", "type": "sha256" }, { "id": "b" }, { "id": "c", "deleted": true }
                    ] }),
                ),
                _ => return usual(request, before),
            })
        });
        let checks = test_of(api.clone(), config.clone()).await;
        let blocks = checks.last().ok_or("no checks")?;
        assert_eq!((blocks.0.as_str(), blocks.1, blocks.2.as_str()), ("block-permission", status, says));
        // The write is asked for with nothing to write.
        let asked: Vec<HttpRequest> = api
            .requests()
            .into_iter()
            .filter(|request| request.method == "PATCH")
            .collect();
        assert!(asked.iter().all(|request| json_of(request)["indicators"] == json!([])));
        // One sign-in serves every check.
        assert_eq!(api.requests().iter().filter(|r| path_of(r) == TOKEN).count(), 1);
    }

    let api = FakeApi::new(|_, _| Ok(answer(401, &json!({}))));
    let checks = test_of(api, config).await;
    let blocks = checks.last().ok_or("no checks")?;
    assert_eq!(
        (blocks.1, blocks.2.as_str()),
        (CheckStatus::Skip, "Skipped because authentication failed.")
    );
    Ok(())
}
