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

fn claims(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    }
}

/// Node's `JSONWebToken.isFor`: a user session names its user and its session
/// by id (`isId`: a string in the hyphenated UUID form), whether it says what
/// it is for or is an earlier release's 15-minute token, and a claim names a
/// status page, a session or an SSO provider when it is truthy as JavaScript
/// reads it.
#[test]
fn a_user_session_names_its_user_and_session_as_node_reads_them() {
    use ou_auth::crypto_tokens::{JsonWebToken, JsonWebTokenPurpose};
    let user = "0b0f2c3e-58a5-4c3e-9a4b-2a7f0f6f3a11";
    let session = "9c6a1f0e-1d0b-4c43-8a54-55f3a3b8f7d2";
    let purpose = JsonWebTokenPurpose::UserSession;

    assert!(JsonWebToken::is_for(
        &claims(json!({ "purpose": "user-session", "userId": user, "sessionId": session })),
        purpose
    ));
    for refused in [
        json!({ "purpose": "user-session", "userId": user }),
        json!({ "purpose": "user-session", "sessionId": session }),
        json!({ "purpose": "user-session", "userId": user, "sessionId": "not-an-id" }),
        json!({ "purpose": "user-session", "userId": 42, "sessionId": session }),
        json!({ "purpose": "user-session", "userId": user.replace('-', ""), "sessionId": session }),
        json!({ "purpose": "user-session", "userId": format!("{{{user}}}"), "sessionId": session }),
        json!({ "iat": 1_000, "exp": 1_900, "userId": user }),
        json!({ "purpose": "user-session", "userId": user, "sessionId": session, "statusPageId": " " }),
        json!({ "purpose": "user-session", "userId": user, "sessionId": session, "statusPageId": 7 }),
        json!({ "purpose": "user-session", "userId": user, "sessionId": session, "ssoProviderId": true }),
    ] {
        assert!(
            !JsonWebToken::is_for(&claims(refused.clone()), purpose),
            "{refused}"
        );
    }
    assert!(JsonWebToken::is_for(
        &claims(json!({ "iat": 1_000, "exp": 1_900, "userId": user, "sessionId": session })),
        purpose
    ));

    // A sign-out cookie's ids are read the same way.
    let sign_out = JsonWebTokenPurpose::UserSessionSignOut;
    assert!(JsonWebToken::is_for(
        &claims(
            json!({ "purpose": "user-session-sign-out", "userId": user, "sessionId": session })
        ),
        sign_out
    ));
    assert!(!JsonWebToken::is_for(
        &claims(
            json!({ "purpose": "user-session-sign-out", "userId": user.to_uppercase().replace('-', ""), "sessionId": session })
        ),
        sign_out
    ));
    // An empty statusPageId names no status page; any other text does.
    let status_page = JsonWebTokenPurpose::StatusPageSession;
    assert!(!JsonWebToken::is_for(
        &claims(json!({ "purpose": "status-page-session", "statusPageId": "" })),
        status_page
    ));
    assert!(JsonWebToken::is_for(
        &claims(json!({ "purpose": "status-page-session", "statusPageId": " " })),
        status_page
    ));
}
