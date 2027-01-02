//! A monitor with very many filters, and a check with a very long text in it: what judging a step
//! holds at once, and whether the rest of the server goes on meanwhile.

use crate::judged::judge_step;
use chrono::Utc;
use ou_monitor::criteria::{JudgedMonitor, StepVerdict};
use ou_monitor::evaluation_summary::MonitorEvaluationSummary;
use ou_runtime::testing::OtherWork;
use serde_json::{json, Value};
use std::error::Error;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// What a criteria with `filters` alone makes of `check`.
async fn judged(
    monitor_type: &str,
    condition: &str,
    filters: &Value,
    check: &Value,
) -> TestResult<(StepVerdict, MonitorEvaluationSummary)> {
    let step = json!({ "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [{ "value": {
        "id": "1", "name": "Down", "filterCondition": condition, "filters": filters,
    } }] } } });
    let monitor = JudgedMonitor {
        monitor_type,
        now: Utc::now(),
    };
    let step = step.as_object().ok_or("a step")?;
    Ok(judge_step(monitor, step, check).await?)
}

/// `count` filters on a part of a check, all alike.
fn filters_on(count: usize, check_on: &str, filter_type: &str, value: &str) -> Value {
    let filter = json!({ "checkOn": check_on, "filterType": filter_type, "value": value });
    vec![filter; count].into()
}

const MIB: usize = 1024 * 1024;

/// Each of a criteria's filters says what it found in words of its own, and a server or a name
/// server that somebody controls may say very much. What each of them keeps is short all the same.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_long_text_of_a_check_is_not_kept_for_each_filter() -> TestResult {
    const FILTERS: usize = 60;
    let long = "x".repeat(MIB);
    let certificate = |ssl: Value| json!({ "isOnline": true, "sslResponse": ssl });
    let cases = [
        (
            "SSL Certificate",
            filters_on(FILTERS, "Is Valid Certificate", "False", ""),
            certificate(json!({ "isValidCertificate": false, "certificateValidationError": long })),
            "SSL certificate is not valid: x",
        ),
        (
            "SSL Certificate",
            filters_on(FILTERS, "Is Revoked Certificate", "True", ""),
            certificate(json!({ "revocationStatus": "Revoked", "revocationReason": long })),
            "SSL certificate has been revoked by its issuer (reason: x",
        ),
        (
            "DNSSEC",
            filters_on(FILTERS, "DNSSEC Chain Is Valid", "False", ""),
            json!({ "dnssecResponse": { "isChainValid": false, "domainName": long } }),
            "DNSSEC chain validation failed for x",
        ),
        (
            "External Status Page",
            filters_on(
                FILTERS,
                "External Status Page Component Status",
                "Equal To",
                "down",
            ),
            json!({ "externalStatusPageResponse": {
                "componentStatuses": [{ "name": long, "status": "down" }] } }),
            "Component \"x",
        ),
        (
            "Incoming Request",
            filters_on(FILTERS, "Request Body", "Not Contains", &long[..10_000]),
            json!({ "requestBody": "up" }),
            "Request body does not contain x",
        ),
    ];
    for (monitor_type, filters, check, start) in &cases {
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        for condition in ["Any", "All"] {
            let (verdict, summary) = judged(monitor_type, condition, filters, check).await?;
            let told = &summary.criteria_results[0].filters;
            assert_eq!(told.len(), FILTERS, "{monitor_type}");
            for filter in told {
                assert!(
                    filter.met && filter.message.starts_with(start),
                    "{monitor_type}"
                );
                assert!(filter.message.ends_with('…'), "{monitor_type}");
                assert!(filter.message.len() < 20_000, "{monitor_type}");
                // A sentence is there to be read in another language: it would have the whole text.
                assert_eq!(filter.message_sentence, None, "{monitor_type}");
            }
            let root_cause = verdict
                .first_met
                .ok_or("a criteria that is met")?
                .root_cause;
            let (first, all) = ("x".repeat(100), FILTERS * 20_000);
            assert!(root_cause.contains(&first), "{monitor_type}");
            assert!(
                root_cause.len() < all,
                "{monitor_type}: {}",
                root_cause.len()
            );
        }
        let grown = ou_testkit::most_memory_kb()? - before;
        assert!(grown < 40_000, "{monitor_type}: {grown} kB");
    }
    Ok(())
}

/// With "Any" the reason is what the first filter that is met found.
#[tokio::test]
async fn the_first_of_many_findings_is_the_reason() -> TestResult {
    let filters = json!([
        { "checkOn": "Is Online", "filterType": "False" },
        { "checkOn": "Response Status Code", "filterType": "Equal To", "value": 503 },
        { "checkOn": "Is Online", "filterType": "True" },
    ]);
    let check = json!({ "isOnline": true, "responseCode": 503 });
    let (verdict, summary) = judged("API", "Any", &filters, &check).await?;
    let met = verdict.first_met.ok_or("a criteria that is met")?;
    let reason =
        "**Filter Conditions Met**: Response Status Code was 503, equal to the 503 threshold.";
    assert!(met.root_cause.contains(reason), "{}", met.root_cause);
    let result = &summary.criteria_results[0];
    let met: Vec<bool> = result.filters.iter().map(|filter| filter.met).collect();
    assert_eq!(met, [false, true, true]);
    assert!(result
        .filters
        .iter()
        .all(|filter| !filter.message.is_empty()));
    Ok(())
}

/// The checks that look for a text in a body, and a check whose body is `body`.
fn checks_with(body: &str) -> [(&'static str, &'static str, Value); 4] {
    let sent = json!({ "text": body });
    [
        ("Website", "Response Body", json!({ "responseBody": body })),
        ("API", "Response Body", json!({ "responseBody": body })),
        (
            "Incoming Request",
            "Request Body",
            json!({ "requestBody": body }),
        ),
        // The JSON as it was sent is beside what was read from it.
        (
            "Incoming Request",
            "Request Body",
            json!({ "requestBodyText": sent.to_string(), "requestBody": sent }),
        ),
    ]
}

/// A filter looks for its text in the body where that is.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_filter_makes_no_copy_of_the_body_it_looks_through() -> TestResult {
    const BODY: usize = 48 * MIB;
    for (monitor_type, check_on, check) in checks_with(&"x".repeat(BODY)) {
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        for filter_type in ["Contains", "Not Contains"] {
            let filters = filters_on(1, check_on, filter_type, "down");
            let (verdict, _) = judged(monitor_type, "Any", &filters, &check).await?;
            let is_met = filter_type == "Not Contains";
            assert_eq!(verdict.first_met.is_some(), is_met, "{monitor_type}");
        }
        let grown = ou_testkit::most_memory_kb()? - before;
        assert!(grown < 40_000, "{monitor_type}: {grown} kB");
    }
    Ok(())
}

/// A page that is loaded, a health check and the renewal of a job's lease share a thread with the
/// judging, which waits for nothing: they have their turn between two filters.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn others_go_on_while_many_filters_are_judged() -> TestResult {
    let body = "x".repeat(MIB);
    for (monitor_type, check_on, check) in checks_with(&body) {
        for filter_type in ["Contains", "Not Contains"] {
            let filters = filters_on(400, check_on, filter_type, "down");
            let check = check.clone();
            let judging = tokio::spawn(async move {
                let others = OtherWork::begin();
                tokio::task::yield_now().await;
                let before = others.turns();
                let judged = judged(monitor_type, "All", &filters, &check).await;
                judged.map(|_| others.turns() - before)
            });
            let turns = judging.await??;
            assert!(turns > 2, "{monitor_type}, {filter_type}: {turns} turns");
        }
    }
    Ok(())
}
