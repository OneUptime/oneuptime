//! The release check of an SLO, which a rollout asks before it goes on: the options it takes from
//! its address and from a body, what it answers, and the one sentence behind its verdict.

use crate::common::{api_key_headers, platform, router, send, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::slo::{
    decide_release_check, parse_release_check_options, ReleaseCheckMeasurement,
    ReleaseCheckOptions, ReleaseCheckVerdict,
};
use ou_domain_platform::state::{
    SliType, SloEventBucket, SloMultiMonitorMode, SloRecord, SloStatus, SloWindowType,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";

fn options(asked: Value) -> TestResult<ReleaseCheckOptions> {
    let asked = asked.as_object().ok_or("options are an object")?;
    Ok(parse_release_check_options(asked)?)
}

#[test]
fn an_option_is_a_text_a_number_or_the_last_of_a_list() -> TestResult {
    let of_an_address = json!({
        "windowInMinutes": "15",
        "maxBurnRate": "2.5",
        "minimumRequestCount": "100",
        "serviceVersion": " 1.4.2 ",
        "includeDeploymentGate": "false",
        "failWithStatusCode": "true",
    });
    let read = ReleaseCheckOptions {
        window_in_minutes: 15,
        max_burn_rate: 2.5,
        minimum_request_count: 100,
        service_version: Some("1.4.2".to_string()),
        include_deployment_gate: false,
        fail_with_status_code: true,
    };
    assert_eq!(options(of_an_address)?, read);

    let of_a_body = json!({
        "windowInMinutes": 30,
        "maxBurnRate": 14.4,
        "minimumRequestCount": 0,
        "serviceVersion": 42,
        "includeDeploymentGate": "1",
        "failWithStatusCode": "0",
    });
    let read = ReleaseCheckOptions {
        window_in_minutes: 30,
        max_burn_rate: 14.4,
        minimum_request_count: 0,
        service_version: Some("42".to_string()),
        include_deployment_gate: true,
        fail_with_status_code: false,
    };
    assert_eq!(options(of_a_body)?, read);

    for (window, minutes) in [(json!(1), 1), (json!(360), 360), (json!(["5", "20"]), 20)] {
        let read = options(json!({ "windowInMinutes": window }))?;
        assert_eq!(read.window_in_minutes, minutes);
    }
    Ok(())
}

#[test]
fn an_option_that_cannot_be_read_is_refused_with_what_it_takes() {
    let switches = "includeDeploymentGate and failWithStatusCode must be true or false.";
    let cases = [
        (
            "windowInMinutes",
            json!([0, -5, 361, 2.5, "ten", "1e3", true, {}]),
            "windowInMinutes must be a whole number of minutes from 1 to 360.",
        ),
        (
            "maxBurnRate",
            json!([0, -1, "fast", "Infinity", false, {}]),
            "maxBurnRate must be a number greater than 0, such as 1 (the window met the SLO's target) or 2.",
        ),
        (
            "minimumRequestCount",
            json!([-1, 1.5, "some", {}]),
            "minimumRequestCount must be a whole number of requests from 0 up.",
        ),
        (
            "serviceVersion",
            json!(["v".repeat(201), { "version": "1" }, true]),
            "serviceVersion must be the service.version of the release, at most 200 characters.",
        ),
        ("includeDeploymentGate", json!(["yes", 1, {}]), switches),
        ("failWithStatusCode", json!(["yes", 0, {}]), switches),
    ];
    for (option, values, sentence) in cases {
        for value in values.as_array().into_iter().flatten() {
            let refused = options(json!({ option: value })).map_err(|error| error.to_string());
            assert_eq!(refused, Err(sentence.to_string()), "{option}: {value}");
        }
    }
}

/// What a check of requests or of events found.
fn counted(burn_rate: f64, sli_percentage: Option<f64>, total: u64) -> ReleaseCheckMeasurement {
    ReleaseCheckMeasurement {
        burn_rate,
        sli_percentage,
        good_request_count: Some(total),
        total_request_count: Some(total),
        measured_seconds: None,
    }
}

/// What a check of monitors found that were watched for `seconds`.
fn watched(burn_rate: f64, sli_percentage: Option<f64>, seconds: f64) -> ReleaseCheckMeasurement {
    ReleaseCheckMeasurement {
        burn_rate,
        sli_percentage,
        good_request_count: None,
        total_request_count: None,
        measured_seconds: Some(seconds),
    }
}

/// The sentences of Node's own tests and of the documentation's page on release checks, whose
/// answer a pipeline shows in its log.
#[test]
fn the_verdict_comes_with_the_sentence_a_rollout_shows() -> TestResult {
    use ReleaseCheckVerdict::{Fail, NotEnoughData, Pass};
    use SliType::{Metric, MonitorUptime, RequestLatency, RequestSuccess};
    let cases = [
        (RequestSuccess, 99.9, json!({}), counted(1.0, Some(99.9), 1000), Pass,
            "The last 10 minutes burned the error budget at 1x, within the 1x this check allows (SLI 99.9% against the 99.9% target)."),
        (RequestSuccess, 99.9, json!({}), counted(3.2, Some(99.68), 5000), Fail,
            "The last 10 minutes burned the error budget at 3.2x, faster than the 1x this check allows (SLI 99.68% against the 99.9% target)."),
        (RequestLatency, 99.0, json!({ "windowInMinutes": 5, "maxBurnRate": 2 }),
            counted(5.123, Some(94.877), 100_000), Fail,
            "The last 5 minutes burned the error budget at 5.12x, faster than the 2x this check allows (SLI 94.877% against the 99% target)."),
        (RequestSuccess, 99.9, json!({ "minimumRequestCount": 100, "serviceVersion": "1.4.2" }),
            counted(0.0, Some(100.0), 12), NotEnoughData,
            "Only 12 requests of version 1.4.2 in the last 10 minutes, and this check needs at least 100 requests to judge."),
        (RequestSuccess, 99.9, json!({ "minimumRequestCount": 1200 }),
            counted(0.0, Some(100.0), 1199), NotEnoughData,
            "Only 1,199 requests in the last 10 minutes, and this check needs at least 1,200 requests to judge."),
        (RequestSuccess, 99.9, json!({ "windowInMinutes": 1, "minimumRequestCount": 2 }),
            counted(0.0, Some(100.0), 1), NotEnoughData,
            "Only 1 request in the last 1 minute, and this check needs at least 2 requests to judge."),
        (RequestSuccess, 99.9, json!({}), counted(0.0, None, 0), NotEnoughData,
            "Only 0 requests in the last 10 minutes, and this check needs at least 1 request to judge."),
        (RequestSuccess, 99.9, json!({ "minimumRequestCount": 0 }), counted(0.0, None, 0), Pass,
            "No requests in the last 10 minutes, so nothing burned the error budget."),
        (Metric, 99.9, json!({ "minimumRequestCount": 100 }), counted(0.0, Some(100.0), 1),
            NotEnoughData,
            "Only 1 event in the last 10 minutes, and this check needs at least 100 events to judge."),
        (Metric, 99.9, json!({ "minimumRequestCount": 0 }), counted(0.0, None, 0), Pass,
            "No events in the last 10 minutes, so nothing burned the error budget."),
        (MonitorUptime, 99.9, json!({ "windowInMinutes": 60 }), watched(0.0, Some(100.0), 3600.0),
            Pass,
            "The last 60 minutes burned the error budget at 0x, within the 1x this check allows (SLI 100% against the 99.9% target)."),
        (MonitorUptime, 99.9, json!({}), watched(0.0, None, 0.0), NotEnoughData,
            "This SLO's monitors recorded no status in the last 10 minutes, so there is nothing to judge."),
    ];
    for (sli_type, target, asked, measurement, verdict, sentence) in cases {
        let asked = options(asked)?;
        // The error budget policy allows deployments, or is not asked.
        for (gate, are_deployments_allowed) in [(true, true), (false, true), (false, false)] {
            let asked = ReleaseCheckOptions {
                include_deployment_gate: gate,
                ..asked.clone()
            };
            let decision = decide_release_check(
                sli_type,
                target,
                &asked,
                &measurement,
                are_deployments_allowed,
                Some("Budget exhausted"),
            );
            assert_eq!(decision.reason, sentence);
            assert_eq!(decision.verdict, verdict, "{sentence}");
            assert_eq!(decision.is_safe_to_continue, verdict == Pass, "{sentence}");
        }
    }

    // A policy that froze deployments fails a release whatever was measured.
    let frozen = [
        (Some("Budget exhausted"),
            "Deployments are frozen: this SLO is in the \"Budget exhausted\" tier of its error budget policy, which freezes deployments."),
        (Some("  "), "Deployments are frozen by this SLO's error budget policy."),
        (None, "Deployments are frozen by this SLO's error budget policy."),
    ];
    for (tier, sentence) in frozen {
        let measurement = counted(0.0, Some(100.0), 1000);
        let asked = options(json!({}))?;
        let decision =
            decide_release_check(RequestSuccess, 99.9, &asked, &measurement, false, tier);
        assert_eq!(decision.reason, sentence);
        assert_eq!(decision.verdict, Fail);
        assert!(!decision.is_safe_to_continue);
    }
    Ok(())
}

/// A server with the SLO of the checkout: a thousand requests of a minute ago, all of them good.
struct Checkout {
    router: Router,
    project: String,
    slo: String,
}

impl Checkout {
    fn open(are_deployments_allowed: bool) -> TestResult<Self> {
        let (state, store) = platform();
        let now: DateTime<Utc> = "2026-03-15T12:00:00Z".parse()?;
        state.config.set_now(Some(now));
        let project = Uuid::new_v4().to_string();
        let slo = Uuid::new_v4().to_string();
        store.seed_slo(SloRecord {
            id: slo.clone(),
            project_id: project.clone(),
            name: "Checkout".to_string(),
            sli_type: SliType::RequestSuccess,
            target_percentage: 99.0,
            window_type: SloWindowType::Rolling,
            window_days: Some(30),
            timezone: None,
            multi_monitor_mode: SloMultiMonitorMode::AnyDown,
            monitor_ids: Vec::new(),
            monitor_names: BTreeMap::new(),
            downtime_status_ids: Vec::new(),
            monitor_timelines: Vec::new(),
            monitor_first_measured_at: BTreeMap::new(),
            event_buckets: vec![SloEventBucket {
                bucket_start: now - Duration::minutes(1),
                good_count: 1000,
                total_count: 1000,
                service_version: None,
            }],
            metric_query_config: None,
            status: SloStatus::Healthy,
            at_risk_threshold_percentage: 25.0,
            active_policy_tier_id: None,
            active_policy_tier_name: None,
            deployments_allowed: are_deployments_allowed,
            deployments_frozen_at: None,
        });
        Ok(Self {
            router: router(state),
            project,
            slo,
        })
    }

    /// Asks for a check with `query` in its address, and a body of the type `content_type`.
    async fn ask(
        &self,
        method: Method,
        query: &str,
        content_type: Option<&str>,
        body: Option<&str>,
    ) -> TestResult<HttpResponse> {
        let path = format!(
            "/api/service-level-objective/{}/release-check?{query}",
            self.slo
        );
        let mut headers = api_key_headers(&self.project);
        headers.extend(content_type.map(|content_type| ("content-type", content_type)));
        let body = body.map(|body| body.as_bytes().to_vec());
        send(&self.router, method, &path, &headers, body).await
    }

    /// The answer to a check that names no options.
    fn answer(&self) -> Value {
        json!({
            "isSafeToContinue": true,
            "verdict": "Pass",
            "reason": "The last 10 minutes burned the error budget at 0x, within the 1x this check allows (SLI 100% against the 99% target).",
            "sloId": self.slo,
            "sloName": "Checkout",
            "sliType": "Request Success",
            "targetPercentage": 99,
            "windowInMinutes": 10,
            "maxBurnRate": 1,
            "burnRate": 0,
            "sliPercentage": 100,
            "deploymentsAllowed": true,
            "errorBudgetPolicyTier": null,
            "sloStatus": "Healthy",
            "checkedAt": "2026-03-15T12:00:00.000Z",
            "goodRequestCount": 1000,
            "totalRequestCount": 1000,
            "minimumRequestCount": 1,
            "serviceVersion": null,
        })
    }
}

/// A pipeline fills its options from variables, and one of them may be empty: that option is left
/// out, in the address and in a body.
#[tokio::test]
async fn an_option_sent_without_a_value_takes_its_default() -> TestResult {
    // Deployments are frozen, so that the answer shows what every option is: the check fails
    // while the policy is asked, and answers 200 while no other status is wished for.
    let checkout = Checkout::open(false)?;
    let mut expected = checkout.answer();
    expected["isSafeToContinue"] = json!(false);
    expected["verdict"] = json!("Fail");
    expected["reason"] = json!("Deployments are frozen by this SLO's error budget policy.");
    expected["deploymentsAllowed"] = json!(false);

    let names = [
        "windowInMinutes",
        "maxBurnRate",
        "minimumRequestCount",
        "serviceVersion",
        "includeDeploymentGate",
        "failWithStatusCode",
    ];
    for name in names {
        for query in [format!("{name}="), format!("{name}=%20%20+")] {
            let answer = checkout.ask(Method::GET, &query, None, None).await?;
            assert_eq!(answer.status, StatusCode::OK, "{query}");
            assert_eq!(answer.json()?, expected, "{query}");
        }
        for value in [json!(""), json!("   "), json!(null)] {
            let body = json!({ name: value }).to_string();
            let answer = checkout
                .ask(Method::POST, "", Some(JSON), Some(&body))
                .await?;
            assert_eq!(answer.status, StatusCode::OK, "{body}");
            assert_eq!(answer.json()?, expected, "{body}");
        }
    }
    Ok(())
}

/// Many a client names a content type with every request it sends, with a body or without.
#[tokio::test]
async fn a_check_without_a_body_is_answered_whatever_type_it_names() -> TestResult {
    let checkout = Checkout::open(true)?;
    let types = [None, Some(JSON), Some(FORM), Some("text/plain"), Some("")];
    for method in [Method::GET, Method::POST] {
        for content_type in types {
            let answer = checkout.ask(method.clone(), "", content_type, None).await?;
            assert_eq!(answer.status, StatusCode::OK, "{method} {content_type:?}");
            assert_eq!(answer.json()?, checkout.answer());
        }
    }
    Ok(())
}

/// A body goes before the address, may be JSON or a form, and may be one that says nothing of
/// the check: Flagger posts its canary with every webhook it calls.
#[tokio::test]
async fn a_body_adds_its_options_to_those_of_the_address() -> TestResult {
    let checkout = Checkout::open(true)?;
    let canary = json!({
        "name": "checkout",
        "namespace": "shop",
        "phase": "Progressing",
        "metadata": { "type": "rollout" },
    })
    .to_string();
    let cases = [
        (
            "windowInMinutes=5",
            JSON,
            r#"{ "windowInMinutes": 20 }"#,
            20,
            1,
        ),
        (
            "windowInMinutes=5",
            JSON,
            r#"{ "minimumRequestCount": 7 }"#,
            5,
            7,
        ),
        (
            "windowInMinutes=5&windowInMinutes=20",
            JSON,
            canary.as_str(),
            20,
            1,
        ),
        ("windowInMinutes=5", JSON, "[]", 5, 1),
        ("", FORM, "windowInMinutes=20&minimumRequestCount=7", 20, 7),
        ("windowInMinutes=5", "text/plain", "20", 5, 1),
    ];
    for (query, content_type, body, window, minimum) in cases {
        let answer = checkout
            .ask(Method::POST, query, Some(content_type), Some(body))
            .await?;
        assert_eq!(answer.status, StatusCode::OK, "{body}");
        let answer = answer.json()?;
        assert_eq!(answer["windowInMinutes"], window, "{body}");
        assert_eq!(answer["minimumRequestCount"], minimum, "{body}");
    }

    let broken = checkout
        .ask(Method::POST, "", Some(JSON), Some("{ windowInMinutes"))
        .await?;
    assert_eq!(broken.status, StatusCode::BAD_REQUEST);
    assert!(broken.json()?["error"].is_string());
    Ok(())
}

/// An address with the ID of no SLO of the project says where to look.
#[tokio::test]
async fn an_unknown_slo_is_not_found() -> TestResult {
    let mut checkout = Checkout::open(true)?;
    checkout.slo = Uuid::new_v4().to_string();
    let answer = checkout.ask(Method::GET, "", None, None).await?;
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert_eq!(
        answer.json()?["message"],
        "Service Level Objective not found. Check the SLO's ID, and that the API key belongs to its project."
    );
    Ok(())
}
