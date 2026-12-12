//! Regression tests of the Identity bugs fixed against Node's behaviour
//! (`packages/App/FeatureSet/Identity`, `packages/Common/Server/Utils`).

mod f5_common;

use axum::http::StatusCode;
use f5_common::{private_user, user, App, TestResult};
use ou_auth::router::{IdentityStore, PrivateResourceKind};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::json;

/// Node's forgot-password and send-magic-link answer every address with the
/// same empty success and mail the token (`Authentication.ts`,
/// `StatusPageAuthentication.ts`); a sign-up's verification token goes to the
/// inbox too. A token in the answer lets anyone take over the account.
#[tokio::test]
async fn reset_sign_in_link_and_verification_tokens_reach_only_the_inbox() -> TestResult {
    let app = App::new()?;
    app.store
        .upsert_user(user("victim@example.com", "Victim-Password-1")?)
        .await?;

    for route in [
        "/api/identity/forgot-password",
        "/api/identity/send-magic-link",
    ] {
        for email in ["victim@example.com", "nobody@example.com"] {
            let (status, _, body) = app
                .post(route, json!({ "data": { "email": email } }), &[])
                .await?;
            assert_eq!(status, StatusCode::OK, "{route} {email}");
            assert_eq!(body, json!({}), "{route} {email}");
        }
    }
    let victim = app
        .store
        .find_user_by_email("victim@example.com")
        .await?
        .ok_or("victim")?;
    assert!(victim.reset_password_token.is_some());
    assert!(victim.magic_link_token.is_some());

    let sp_id = "5e0d4c2a-7a51-4d77-9d8e-2f8f9a3b1c01";
    app.store
        .upsert_private_user(private_user(
            PrivateResourceKind::StatusPage,
            sp_id,
            "reader@example.com",
            "Reader-Password-1",
        )?)
        .await?;
    for route in [
        "/status-page/forgot-password",
        "/status-page/send-magic-link",
    ] {
        let (status, _, body) = app
            .post(
                route,
                json!({ "data": { "statusPageId": sp_id, "email": "reader@example.com" } }),
                &[],
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{route}");
        assert_eq!(body, json!({}), "{route}");
    }
    let reader = app
        .store
        .find_private_user_by_email(PrivateResourceKind::StatusPage, sp_id, "reader@example.com")
        .await?
        .ok_or("reader")?;
    assert!(reader.reset_password_token.is_some());
    assert!(reader.magic_link_token.is_some());

    let mut hosted = AuthConfig::new(f5_common::HOST, HttpProtocol::Https, f5_common::SECRET);
    hosted.is_billing_enabled = true;
    let cloud = App::with_config(hosted)?;
    let (status, _, body) = cloud
        .post(
            "/api/identity/signup",
            json!({ "data": { "email": "new@example.com", "password": "New-Password-1", "name": "New" } }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["emailVerificationRequired"], true);
    let pending = cloud
        .store
        .find_user_by_email("new@example.com")
        .await?
        .ok_or("new account")?;
    let token = pending
        .email_verification_token
        .ok_or("verification token")?;
    assert!(!body.to_string().contains(&token), "{body}");
    Ok(())
}
