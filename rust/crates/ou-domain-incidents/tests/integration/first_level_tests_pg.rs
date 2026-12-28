//! A test of a policy's first level alone waits there for its answer, as long as any test does:
//! the job that moves runs on pages nobody else meanwhile (#17889).

use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT};
use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

/// Tests the first level of a policy that pages Bob, and Cat after a minute. Answers the path of
/// the test's result.
async fn test_first_level(w: &OnCallWorld) -> TestResult<String> {
    let policy = w.policy("Primary", &[(&[BOB], 1), (&[CAT], 1)]).await?;
    let test = json!({
        "policyId": policy, "recordKind": "Incident",
        "severityId": Kind::Incident.severity(Severity::Critical), "walksEscalation": false,
    });
    let (status, sent) = w
        .send(
            ADA,
            Method::POST,
            "/on-call-test-page/page-policy",
            Some(&test),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let run: Uuid = serde_json::from_value(sent["executionLogId"].clone())?;
    Ok(format!("/on-call-test-page/result/{run}"))
}

/// How the test stands, in the words of its result, and the people it paged.
fn told(result: &Value) -> (&str, &str, Vec<&str>) {
    let steps = result["steps"].as_array().into_iter().flatten();
    (
        result["status"].as_str().unwrap_or_default(),
        result["statusMessage"].as_str().unwrap_or_default(),
        steps.filter_map(|step| step["userName"].as_str()).collect(),
    )
}

const WAITING: &str =
    "Test page sent to the first escalation level. Waiting for somebody to acknowledge it.";

#[tokio::test]
async fn a_test_of_the_first_level_is_answered_after_minutes() -> TestResult {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(());
    };
    let path = test_first_level(&w).await?;
    w.run_job(5).await?;
    let waiting = w.request(ADA, Method::GET, &path).await?;
    assert_eq!(told(&waiting), ("Paging", WAITING, vec!["Bob Kahn"]));

    let message = waiting["steps"][0]["deliveries"][0]["id"].as_str();
    let message = message.ok_or_else(|| format!("nothing was sent: {waiting}"))?;
    let acknowledge = format!("/on-call-test-page/acknowledge/{message}");
    w.request(BOB, Method::POST, &acknowledge).await?;
    let answered = w.request(ADA, Method::GET, &path).await?;
    assert_eq!(answered["status"], "Acknowledged", "{answered}");
    assert_eq!(answered["acknowledgedByName"], "Bob Kahn");
    Ok(())
}

#[tokio::test]
async fn a_test_of_the_first_level_that_nobody_answers_ends_after_fifteen_minutes() -> TestResult {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(());
    };
    let path = test_first_level(&w).await?;
    w.run_job(14).await?;
    let waiting = w.request(ADA, Method::GET, &path).await?;
    assert_eq!(told(&waiting), ("Paging", WAITING, vec!["Bob Kahn"]));

    // The job comes a moment early as often as late.
    w.run_job_at(Utc::now() + Duration::seconds(15 * 60 - 3))
        .await?;
    let ended = w.request(ADA, Method::GET, &path).await?;
    let nobody = "Test ended: nobody acknowledged it within 15 minutes.";
    assert_eq!(told(&ended), ("Ended", nobody, vec!["Bob Kahn"]));
    Ok(())
}
