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

/// A backup code's hash as Node's `TwoFactorBackupCode.hashCode` writes it:
/// HMAC-SHA256 keyed by `ENCRYPTION_SECRET` over `2:v1`, `<len>:<userId>`
/// and `<len>:<code>` (computed with Node's `crypto` for this secret, user
/// and code).
const NODE_BACKUP_CODE_USER: &str = "0b0f2c3e-58a5-4c3e-9a4b-2a7f0f6f3a11";
const NODE_BACKUP_CODE: &str = "7KQ2MZ9XA4";
const NODE_BACKUP_CODE_HASH: &str =
    "6e9e51e0d6cb2fddacd342fa44f9dccca388eee9c43a2b53f4a9fe1622186043";

/// A code Node issued (and hashed) signs in once, typed as the user reads it
/// off the list Node showed (`7KQ2M-Z9XA4`, any case), and never again.
#[tokio::test]
async fn backup_codes_node_issued_sign_in_once() -> TestResult {
    let app = App::new()?;
    let mut account = user("backup@example.com", "Backup-Password-1")?;
    account.id = NODE_BACKUP_CODE_USER.to_string();
    account.backup_code_hashes = vec![NODE_BACKUP_CODE_HASH.to_string()];
    app.store.upsert_user(account).await?;

    let attempt = json!({ "data": {
        "email": "backup@example.com",
        "password": "Backup-Password-1",
        "code": "7kq2m-z9xa4",
    }});
    let (status, _, body) = app
        .post("/api/identity/verify-backup-code", attempt.clone(), &[])
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["token"].is_string());
    let (status, _, _) = app
        .post("/api/identity/verify-backup-code", attempt, &[])
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Node's `TwoFactorBackupCode`: the hash, the reading of a typed code, and
/// the set a user is shown.
#[test]
fn backup_codes_are_hashed_read_and_issued_as_node_does() {
    use ou_auth::crypto_tokens::{
        generate_backup_codes, hash_backup_code, normalize_backup_code, BACKUP_CODE_ALPHABET,
        BACKUP_CODE_LENGTH, BACKUP_CODE_SET_SIZE,
    };
    let secret = f5_common::SECRET;
    let user = NODE_BACKUP_CODE_USER;
    assert_eq!(
        hash_backup_code(NODE_BACKUP_CODE, user, secret),
        NODE_BACKUP_CODE_HASH
    );
    assert_eq!(
        hash_backup_code(" 7kq2m-z9xa4 ", user, secret),
        NODE_BACKUP_CODE_HASH
    );
    // Keyed by the secret and bound to the account.
    assert_ne!(
        hash_backup_code(NODE_BACKUP_CODE, user, "another-secret"),
        NODE_BACKUP_CODE_HASH
    );
    assert_ne!(
        hash_backup_code(
            NODE_BACKUP_CODE,
            "9c6a1f0e-1d0b-4c43-8a54-55f3a3b8f7d2",
            secret
        ),
        NODE_BACKUP_CODE_HASH
    );
    // I and L read as 1, O as 0, and anything outside the alphabet is dropped.
    assert_eq!(normalize_backup_code("iLoO-uu 2z"), "11002Z");
    assert_eq!(normalize_backup_code("--"), "");

    let set = generate_backup_codes(user, secret);
    assert_eq!(set.len(), BACKUP_CODE_SET_SIZE);
    let mut seen = std::collections::BTreeSet::new();
    for (shown, hash) in &set {
        let (first, second) = shown.split_once('-').unwrap_or_default();
        assert_eq!(first.len() + second.len(), BACKUP_CODE_LENGTH, "{shown}");
        assert_eq!(first.len(), 5, "{shown}");
        assert!(format!("{first}{second}")
            .chars()
            .all(|c| BACKUP_CODE_ALPHABET.contains(c)));
        assert_eq!(&hash_backup_code(shown, user, secret), hash);
        seen.insert(shown.clone());
    }
    assert_eq!(seen.len(), BACKUP_CODE_SET_SIZE);
}
