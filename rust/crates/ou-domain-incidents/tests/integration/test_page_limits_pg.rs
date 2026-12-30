//! How often test pages may go out (#16604): twenty of a project an hour, which the servers of an
//! installation count together, one of a person every two minutes and one of a policy every five.
//! What is refused uses up nothing of that. Whoever sends them may send twenty tests an hour,
//! whatever they test (#14381).

use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB, PROJECT};
use crate::test_page_messages_pg::{watched_by, FAILURE};
use axum::http::{Method, StatusCode};
use chrono::Utc;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_domain_incidents::state::IncidentsDomainState;
use ou_notifications::test_send_limit::{count_tests_sent_before, MOST_TESTS_AN_HOUR};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const HOUR: Duration = Duration::from_secs(3_600);

/// Where the servers count the project's test pages of this hour, and of the next in case it
/// begins meanwhile.
fn hours() -> [String; 2] {
    let hour = Utc::now().timestamp() / 3_600;
    [hour, hour + 1].map(|hour| format!("oncall-test-page-project-{PROJECT}:{hour}"))
}

/// A server that counts in the cache it is answered with.
fn server(w: &OnCallWorld) -> (Arc<IncidentsDomainState>, Arc<LocalCacheBackend>) {
    let (server, cache) = (w.state(), Arc::new(LocalCacheBackend::new(64)));
    server.set_cache(cache.clone(), cache.clone());
    (server, cache)
}

/// What the server answers Ada, who starts `test` at `path`, and its status.
async fn send(
    w: &OnCallWorld,
    server: &Arc<IncidentsDomainState>,
    path: &str,
    test: Value,
) -> TestResult<(StatusCode, Value)> {
    send_as(w, server, ADA, path, test).await
}

/// What it answers `sender`.
async fn send_as(
    w: &OnCallWorld,
    server: &Arc<IncidentsDomainState>,
    sender: Uuid,
    path: &str,
    mut test: Value,
) -> TestResult<(StatusCode, Value)> {
    test["recordKind"] = json!("Incident");
    test["severityId"] = json!(Kind::Incident.severity(Severity::Critical));
    let path = format!("/on-call-test-page/{path}");
    w.send_to(Arc::clone(server), sender, Method::POST, &path, Some(&test))
        .await
}

/// Eighteen test pages went out in this hour. A fire drill of three policies is refused, and the
/// two that are left can still be sent, about its policies too.
#[tokio::test]
async fn a_fire_drill_that_is_refused_uses_up_none_of_the_hour_s_test_pages() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let mut policies = Vec::new();
    for name in ["Primary", "Backup", "Database"] {
        policies.push(w.policy(name, &[(&[BOB], 5)]).await?);
    }
    let monitor = watched_by(&w, &policies).await?;
    let (server, cache) = server(&w);
    for hour in hours() {
        cache.increment_by_with_expiry(&hour, 18, HOUR).await?;
    }

    let drill = json!({ "monitorId": monitor, "eventKey": FAILURE });
    let (status, refused) = send(&w, &server, "fire-drill/start", drill).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");

    let mut answers = Vec::new();
    for policy in policies {
        let test = json!({ "policyId": policy });
        answers.push(send(&w, &server, "page-policy", test).await?.0);
    }
    let sent = StatusCode::OK;
    assert_eq!(answers, [sent, sent, StatusCode::TOO_MANY_REQUESTS]);
    Ok(())
}

/// Ada sent as many tests as one person may in an hour, whatever they tested. The next test page and
/// the next fire drill are refused, and use up neither the two minutes of the person nor the
/// project's hour: Bob can send one to that person at once.
#[tokio::test]
async fn one_person_s_test_pages_are_counted_with_all_they_test() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Primary", &[(&[BOB], 5)]).await?;
    let monitor = watched_by(&w, &[policy]).await?;
    let (server, cache) = server(&w);
    let ada = ADA.to_string();
    count_tests_sent_before(cache.as_ref(), &ada, MOST_TESTS_AN_HOUR).await?;

    let test = json!({ "userId": BOB });
    for (path, test) in [
        ("page-person", test.clone()),
        ("page-policy", json!({ "policyId": policy })),
        (
            "fire-drill/start",
            json!({ "monitorId": monitor, "eventKey": FAILURE }),
        ),
    ] {
        let (status, refused) = send(&w, &server, path, test).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path}: {refused}");
        let why = refused["message"].as_str().unwrap_or_default();
        assert!(why.starts_with("One person may send up to 20 tests an hour: test pages, fire drills, test SMS messages and test calls. Try again in "), "{path}: {why}");
    }
    for hour in hours() {
        assert_eq!(cache.get(&hour).await?, None);
    }
    w.settle().await;
    assert_eq!(w.letters_to("bob").len(), 0);

    let (status, sent) = send_as(&w, &server, BOB, "page-person", test).await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    w.settle().await;
    assert_eq!(w.letters_to("bob").len(), 1);
    Ok(())
}

/// Where the servers cannot count a test page, it does not go out, and the same person can be
/// sent one as soon as they can.
#[tokio::test]
async fn a_test_page_that_cannot_be_counted_goes_out_once_it_can_be() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let (server, cache) = server(&w);
    for hour in hours() {
        cache.set(&hour, "no count".to_string(), HOUR).await?;
    }

    let test = json!({ "userId": BOB });
    let (status, refused) = send(&w, &server, "page-person", test.clone()).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    assert_eq!(
        refused["message"],
        "Test pages can't be sent right now, because OneUptime can't check how often they are sent. Try again in a minute."
    );
    w.settle().await;
    assert_eq!(w.letters_to("bob").len(), 0);

    for hour in hours() {
        cache.delete(&hour).await?;
    }
    let (status, sent) = send(&w, &server, "page-person", test).await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    w.settle().await;
    assert_eq!(w.letters_to("bob").len(), 1);
    Ok(())
}
