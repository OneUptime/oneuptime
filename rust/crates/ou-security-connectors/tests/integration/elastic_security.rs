//! Elastic Security's connector against a fake Kibana, held to Node's suites
//! (`ElasticSecurityClient.test.ts`, `ElasticSecurityConnector.test.ts`).

use chrono::{DateTime, Duration as Span, Utc};
use ou_security::log_parsers::json::parse;
use ou_security_connectors::elastic_security::ElasticSecurityConnector;
use ou_security_connectors::testing::{answer, json_of, path_of, FakeApi};
use ou_security_connectors::{
    iso, CheckStatus, ConnectorError, ConnectorSettings, FetchOptions, FetchPurpose, FetchResult,
    FetchWindow, HttpRequest, HttpResponse, Provider, SecurityEventConnector, TestOptions,
    TransportError,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const API_KEY: &str = "VnVhQ2ZHY0JDZGJrUW0tZTVhT3g6dWkybHAyYXhUTm1zeWFrdzl0dk5udw==";
const SEARCH: &str = "/s/security/api/detection_engine/signals/search";
const STATUS: &str = "/s/security/api/status";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn settings(changes: Value) -> ConnectorSettings {
    let mut config =
        object(json!({ "kibanaUrl": "https://kibana.example.com/", "space": "security" }));
    config.extend(object(changes));
    ConnectorSettings {
        provider: Provider::ElasticSecurity,
        config,
        secrets: object(json!({ "apiKey": API_KEY })),
        alerting_only: true,
        blocking: None,
    }
}

fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_789_207_200, 0).unwrap_or_default()
}

/// A Kibana with `alerts`, each an id and the minute its rule made it, that answers the search it
/// is asked as Elasticsearch would.
fn kibana(
    alerts: Vec<(String, i64)>,
) -> impl Fn(&HttpRequest, usize) -> Result<HttpResponse, TransportError> + Send + Sync {
    move |request, _| {
        if path_of(request) != SEARCH {
            return Ok(answer(404, &json!({ "path": path_of(request) })));
        }
        let asked = json_of(request);
        let within = asked["query"]["range"]["@timestamp"].as_object();
        let bool_query = &asked["query"]["bool"];
        let range = within.or_else(|| bool_query["filter"][0]["range"]["@timestamp"].as_object());
        let bound = |key: &str| {
            range
                .and_then(|range| range[key].as_str())
                .unwrap_or("")
                .to_owned()
        };
        let (from, until) = (bound("gte"), bound("lt"));
        let but = bool_query["must_not"][0]["ids"]["values"].clone();
        let found: Vec<Value> = alerts
            .iter()
            .map(|(id, minute)| (id, iso(start() + Span::minutes(*minute))))
            .filter(|(id, at)| *at >= from && *at < until && !but.to_string().contains(&format!("\"{id}\"")))
            .map(|(id, at)| json!({ "_id": id, "_source": { "@timestamp": at, "kibana.alert.rule.name": "Rule" } }))
            .collect();
        let size = usize::try_from(asked["size"].as_u64().unwrap_or(0)).unwrap_or(0);
        let total = json!({ "value": found.len(), "relation": "eq" });
        let page: Vec<&Value> = found.iter().take(size).collect();
        Ok(answer(
            200,
            &json!({ "hits": { "total": total, "hits": page } }),
        ))
    }
}

async fn fetch(
    api: &Arc<FakeApi>,
    max_requests: u64,
    max_events: usize,
) -> Result<FetchResult, ConnectorError> {
    let window = FetchWindow {
        start: start(),
        end: start() + Span::days(1),
    };
    let options = FetchOptions {
        max_requests,
        max_events,
        request_timeout: Duration::from_secs(5),
        sample_limit: 2,
        purpose: FetchPurpose::Poll,
        max_duration: None,
        poll_interval_in_minutes: 5,
    };
    ElasticSecurityConnector::new(api.clone())
        .fetch_events(&settings(json!({})), window, &options)
        .await
}

#[tokio::test]
async fn every_alert_of_a_window_is_read_however_many_one_rule_made_at_once() -> TestResult {
    // 2,500 made in the same moment, more than two pages of them, between others.
    let mut alerts: Vec<(String, i64)> = vec![("first".to_owned(), 1)];
    alerts.extend((0..2500).map(|n| (format!("tie-{n}"), 5)));
    alerts.extend((0..700).map(|n| (format!("later-{n}"), 6 + n)));
    let api = FakeApi::new(kibana(alerts));
    let result = fetch(&api, 20, 10_000).await?;
    assert!(result.complete, "{:?}", result.warnings);
    assert_eq!((result.events.len(), result.request_count), (3201, 4));

    let requests = api.requests();
    let first = json_of(&requests[0]);
    assert_eq!(
        first,
        json!({
            "query": { "range": { "@timestamp": { "gte": "2026-09-12T10:00:00.000Z", "lt": "2026-09-13T10:00:00.000Z" } } },
            "size": 1000, "sort": [{ "@timestamp": "asc" }]
        })
    );
    let expected = format!("ApiKey {API_KEY}");
    assert_eq!(
        requests[0].header_value("authorization"),
        Some(expected.as_str())
    );
    assert_eq!(requests[0].header_value("kbn-xsrf"), Some("true"));
    // The next page starts where the first one ended, without what it had there.
    let second = json_of(&requests[1]);
    assert_eq!(
        second["query"]["bool"]["filter"][0]["range"]["@timestamp"]["gte"],
        "2026-09-12T10:05:00.000Z"
    );
    assert_eq!(
        second["query"]["bool"]["must_not"][0]["ids"]["values"]
            .as_array()
            .map(Vec::len),
        Some(999)
    );

    let api = FakeApi::new(kibana((0..30).map(|n| (format!("a{n}"), n)).collect()));
    let result = fetch(&api, 20, 10).await?;
    assert_eq!((result.complete, result.events.len()), (false, 10));
    assert_eq!(result.resume_after, Some(start() + Span::minutes(9)));
    assert_eq!(
        result.warnings,
        ["Stopped after collecting 10 alerts; the window holds more."]
    );
    Ok(())
}

#[tokio::test]
async fn what_is_no_answer_of_the_search_is_never_no_alerts() -> TestResult {
    for (status, body, said) in [
        (
            200,
            json!({ "statusCode": 404, "message": "Not Found" }),
            "returned an unrecognized response shape",
        ),
        (
            200,
            json!({ "hits": { "hits": null } }),
            "hits.hits is not an array",
        ),
        (
            403,
            json!({ "message": format!("no {API_KEY}") }),
            "failed (HTTP 403): ",
        ),
    ] {
        let api = FakeApi::new(move |_, _| Ok(answer(status, &body)));
        let error = fetch(&api, 20, 100).await.err().ok_or(said)?.to_string();
        assert!(
            error.starts_with("Elastic Security alerts search ") && error.contains(said),
            "{error}"
        );
        assert!(!error.contains(API_KEY), "{error}");
    }
    // Something on the way dropped what was left out: the read stops, and says so.
    let alerts: Vec<Value> = (0..1000)
        .map(|n| json!({ "_id": format!("t{n}"), "_source": { "@timestamp": iso(start()), "kibana.alert.uuid": "x" } }))
        .collect();
    let same = json!({ "hits": { "hits": alerts } });
    let api = FakeApi::new(move |_, _| Ok(answer(200, &same)));
    let result = fetch(&api, 20, 10_000).await?;
    assert_eq!(
        (result.complete, result.events.len(), result.request_count),
        (false, 1000, 2)
    );
    assert!(result.warnings[0].contains("contained only alerts already read"));
    Ok(())
}

#[tokio::test]
async fn a_test_tells_a_kibana_that_ignored_the_key_from_one_that_took_it() -> TestResult {
    use CheckStatus::{Fail, Pass, Skip};
    let options = TestOptions {
        request_timeout: Duration::from_secs(5),
        skip_availability: false,
    };
    let made = |status: Value| {
        let search = kibana(vec![("a".to_owned(), 0)]);
        let api = FakeApi::new(move |request, before| {
            if path_of(request) == STATUS {
                return Ok(answer(200, &status));
            }
            search(request, before)
        });
        async move {
            let tested = ElasticSecurityConnector::new(api)
                .test_connection(&settings(json!({})), &options)
                .await;
            tested
                .checks
                .into_iter()
                .map(|check| (check.status, check.message))
                .collect::<Vec<_>>()
        }
    };
    let known = made(json!({ "name": "kibana", "version": { "number": "8.15.0" }, "status": { "overall": { "level": "available" } } })).await;
    let came: Vec<CheckStatus> = known.iter().map(|(status, _)| *status).collect();
    assert_eq!(came[..2], [Pass, Pass]);
    assert_eq!(
        known[0].1,
        "Kibana 8.15.0 at kibana.example.com accepted the API key. Overall status: available."
    );

    let ignored = made(json!({ "status": { "overall": { "level": "available" } } })).await;
    let came: Vec<CheckStatus> = ignored.iter().map(|(status, _)| *status).collect();
    assert_eq!(came, [Fail, Skip, Skip]);
    assert!(ignored[0]
        .1
        .contains("answered without authenticating the request"));

    for (change, why) in [
        (
            json!({ "kibanaUrl": "https://k.example.com/s/ops" }),
            "Kibana URL must not include the /s/<space> prefix",
        ),
        (
            json!({ "kibanaUrl": "https://k.example.com/api/status" }),
            "Kibana URL must be the base URL Kibana is served from",
        ),
        (
            json!({ "kibanaUrl": "k.example.com" }),
            "Kibana URL must be an absolute URL",
        ),
        (
            json!({ "space": "Security Team" }),
            "Kibana space must be a space id",
        ),
    ] {
        let refused =
            ElasticSecurityConnector::new(FakeApi::new(|_, _| Ok(answer(200, &json!({})))))
                .validate_settings(&settings(change));
        let said = refused.err().ok_or(why)?.to_string();
        assert!(said.starts_with(why), "{said}");
    }
    let mut pair = settings(json!({}));
    pair.secrets = object(json!({ "apiKey": "id:api_key" }));
    let refused = ElasticSecurityConnector::new(FakeApi::new(|_, _| Ok(answer(200, &json!({})))))
        .validate_settings(&pair);
    assert!(refused
        .err()
        .is_some_and(|error| error.to_string().contains("not the raw id:api_key pair")));
    assert!(parse("{}").is_some());
    Ok(())
}
