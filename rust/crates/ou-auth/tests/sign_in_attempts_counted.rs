//! Each sign-in attempt is counted in `oneuptime.auth.attempt.count` as Node's Identity routes
//! counted it (`trackAuthAttempt`): by how it was made (`auth.method`) and how it was answered,
//! `success` for 2xx and 3xx, `failure` for anything else. The counters are this process's, and
//! nextest runs each test in a process of its own.

mod f5_common;

use axum::http::StatusCode;
use f5_common::{App, TestResult};
use ou_runtime::app_metrics::access::AUTH_ATTEMPT_COUNT;
use serde_json::json;

fn attempts(method: &str, outcome: &str) -> f64 {
    AUTH_ATTEMPT_COUNT.sum_of(&[("auth.method", method), ("outcome", outcome)])
}

#[tokio::test]
async fn each_sign_in_attempt_is_counted_by_its_method_and_outcome() -> TestResult {
    let app = App::new()?;

    // An address no account has, with a password.
    let (status, _, _) = app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "nobody@example.com", "password": "Not-The-Password-1" } }),
            &[],
        )
        .await?;
    assert!(!status.is_success(), "{status}");
    assert_eq!(attempts("password", "failure"), 1.0);

    // A link that is no link, and a refresh with no token.
    let (status, _, _) = app
        .post(
            "/api/identity/login-with-magic-link",
            json!({ "magicLinkToken": "" }),
            &[],
        )
        .await?;
    assert!(!status.is_success(), "{status}");
    let (status, _, _) = app
        .post("/api/identity/refresh-token", json!({}), &[])
        .await?;
    assert!(!status.is_success(), "{status}");
    assert_eq!(attempts("magic_link", "failure"), 1.0);
    assert_eq!(attempts("refresh_token", "failure"), 1.0);

    // A route that is no sign-in is not counted.
    let (status, _, _) = app
        .post("/api/identity/forgot-password", json!({ "data": {} }), &[])
        .await?;
    assert_ne!(status, StatusCode::IM_A_TEAPOT);
    assert_eq!(attempts("password", "failure"), 1.0);
    assert_eq!(attempts("password", "success"), 0.0);
    Ok(())
}
