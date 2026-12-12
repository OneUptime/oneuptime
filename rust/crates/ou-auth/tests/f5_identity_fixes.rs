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

/// An authenticator code as RFC 6238 computes it with HMAC-SHA-256 (what an
/// app given a SHA-256 URI shows), written here independently of the crate.
fn sha256_totp(
    secret_base32: &str,
    unix_seconds: u64,
) -> Result<String, Box<dyn std::error::Error>> {
    use hmac::{Hmac, Mac};
    let key = data_encoding::BASE32_NOPAD.decode(secret_base32.as_bytes())?;
    let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(&key)?;
    mac.update(&(unix_seconds / 30).to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[31] & 0x0f);
    let binary = u32::from_be_bytes([
        digest[offset],
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]) & 0x7fff_ffff;
    Ok(format!("{:06}", binary % 1_000_000))
}

/// Node's `TotpAuth.verifyToken` takes a code from three steps either side
/// of now (`TotpValidationWindow`), computed with SHA-1 or SHA-256
/// (`SupportedTotpAlgorithms`), and reads only its digits ("123 456").
#[tokio::test]
async fn authenticator_codes_are_taken_as_node_takes_them() -> TestResult {
    use ou_auth::crypto_tokens::generate_totp_code;
    let app = App::new()?;
    let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
    let mut account = user("totp@example.com", "Totp-Password-1")?;
    account.enable_two_factor_auth = true;
    account.totp_secret = Some(secret.to_string());
    app.store.upsert_user(account).await?;

    let now = f5_common::now_secs();
    let two_steps_ago = generate_totp_code(secret, now - 60)?;
    let spaced = format!("{} {}", &two_steps_ago[..3], &two_steps_ago[3..]);
    for code in [two_steps_ago, spaced, sha256_totp(secret, now)?] {
        let (status, _, body) = app
            .post(
                "/api/identity/verify-totp-auth",
                json!({ "data": { "email": "totp@example.com", "password": "Totp-Password-1", "token": code } }),
                &[],
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{code}: {body}");
    }
    Ok(())
}

/// Codes of `JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP` around 1 700 000 000 as
/// Node's otpauth computes them (`TOTP.generate`), by steps from now.
const OTPAUTH_SHA1: [(i64, &str); 7] = [
    (-4, "802198"),
    (-3, "169221"),
    (-1, "797823"),
    (0, "406058"),
    (1, "661763"),
    (3, "072814"),
    (4, "962926"),
];
const OTPAUTH_SHA256: [(i64, &str); 7] = [
    (-4, "331045"),
    (-3, "289625"),
    (-1, "401375"),
    (0, "053238"),
    (1, "996081"),
    (3, "983961"),
    (4, "875685"),
];

#[test]
fn authenticator_codes_match_otpauth_within_three_steps() -> TestResult {
    use ou_auth::crypto_tokens::{
        generate_totp_code, generate_totp_code_with, verify_totp_code, TotpAlgorithm,
    };
    let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
    let now: u64 = 1_700_000_000;
    for (algorithm, table) in [
        (TotpAlgorithm::Sha1, OTPAUTH_SHA1),
        (TotpAlgorithm::Sha256, OTPAUTH_SHA256),
    ] {
        for (step, code) in table {
            let at = now.checked_add_signed(step * 30).ok_or("time")?;
            assert_eq!(generate_totp_code_with(secret, at, algorithm)?, code);
            // Taken within three steps of now (otpauth's validate, window 3).
            assert_eq!(
                verify_totp_code(secret, code, now),
                step.abs() <= 3,
                "{code}"
            );
        }
    }
    assert_eq!(generate_totp_code(secret, now)?, "406058");
    // Secrets read as otpauth reads them; digits only in the code.
    assert!(verify_totp_code(
        "jbswy3dpehpk3pxp jbswy3dpehpk3pxp==",
        "406-058",
        now
    ));
    assert!(!verify_totp_code(secret, "40605", now));
    assert!(!verify_totp_code(secret, "4060581", now));
    assert!(!verify_totp_code("", "406058", now));
    assert!(!verify_totp_code("not base 32!", "406058", now));
    assert!(generate_totp_code("not base 32!", now).is_err());
    // Before the epoch's fourth step, the steps before it do not exist.
    let first = generate_totp_code(secret, 0)?;
    assert!(verify_totp_code(secret, &first, 0));
    Ok(())
}

/// Node's `/reseller/auth/:resellerid` (`Reseller.ts`): the reseller's
/// password as Node keeps it (`Reseller.password`) compared in constant
/// time, the partner's token answered as `access` and good for a year, and
/// every wrong answer the same refusal.
#[tokio::test]
async fn a_reseller_signs_in_as_node_answers_it() -> TestResult {
    use ou_auth::crypto_tokens::{DecodeOptions, JsonWebToken, JsonWebTokenPurpose};
    let app = App::new()?;
    app.store
        .seed_reseller("appsumo", "partner", "Reseller-Pass-1");

    let (status, _, body) = app
        .post(
            "/api/identity/reseller/auth/appsumo",
            json!({ "username": "partner", "password": "Reseller-Pass-1" }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let access = body["access"].as_str().ok_or("access")?;
    let decoded = JsonWebToken::verify_for_purpose(
        &app.state.config.token_signing_key,
        access,
        JsonWebTokenPurpose::Reseller,
        DecodeOptions::default(),
    )?;
    assert_eq!(decoded.claims["resellerId"], "appsumo");
    let lifetime =
        decoded.expires_at_ms.unwrap_or_default() - decoded.issued_at_ms.unwrap_or_default();
    assert_eq!(lifetime, 365 * 24 * 60 * 60 * 1000);

    for (route, wrong) in [
        (
            "appsumo",
            json!({ "username": "partner", "password": "wrong" }),
        ),
        (
            "appsumo",
            json!({ "username": "someone", "password": "Reseller-Pass-1" }),
        ),
        (
            "nobody",
            json!({ "username": "partner", "password": "Reseller-Pass-1" }),
        ),
    ] {
        let (status, _, body) = app
            .post(&format!("/api/identity/reseller/auth/{route}"), wrong, &[])
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["message"],
            "Reseller not found or username and password is incorrect"
        );
    }
    for (missing, message) in [
        (
            json!({ "password": "Reseller-Pass-1" }),
            "Username not found",
        ),
        (
            json!({ "username": "partner", "password": "" }),
            "Password not found",
        ),
    ] {
        let (status, _, body) = app
            .post("/api/identity/reseller/auth/appsumo", missing, &[])
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["message"], message);
    }
    Ok(())
}

/// An invitation's token proves only the invited mailbox, and Node's
/// invitation routes never set a password (`/sign-up-invitation` reads the
/// invitation, `/signup` makes a new account). Redeeming one for an address
/// that already has an account must not replace that account's password and
/// sign the holder in as it.
#[tokio::test]
async fn an_invitation_never_takes_over_an_existing_account() -> TestResult {
    use ou_auth::router::InvitationRecord;
    let app = App::new()?;
    let mut admin = user("admin@example.com", "Admin-Password-1")?;
    admin.is_master_admin = true;
    app.store.upsert_user(admin).await?;
    app.store.seed_invitation(InvitationRecord {
        token: "invitation-for-admin".to_string(),
        project_id: "4f8a7d0e-2c1b-4e6f-9a3d-5b7c9e1f2a3b".to_string(),
        team_id: "6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".to_string(),
        email: "admin@example.com".to_string(),
        accepted: false,
    });

    let (status, headers, body) = app
        .post(
            "/api/identity/sign-up-invitation",
            json!({ "data": { "token": "invitation-for-admin", "password": "Attacker-Password-1" } }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.get("token").is_none());
    assert!(headers.get("set-cookie").is_none());

    let (status, _, _) = app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "admin@example.com", "password": "Admin-Password-1" } }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "admin@example.com", "password": "Attacker-Password-1" } }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Node's `/invitation-sso-sign-in` answers every request with the same empty
/// success, never cached (`Authentication.ts`), so asking tells nobody whether
/// a token is live or which project it is for. It takes a live invitation as its
/// mailbox's consent only on OneUptime Cloud, and never for an invitation already
/// accepted or a blocked or administrator's account (`InvitationSsoSignIn.confirm`,
/// `SignUpInvitationUtil.confirmProjectSsoForAccount`).
#[tokio::test]
async fn an_invitation_sso_sign_in_is_answered_alike_and_confirmed_as_node_confirms_it(
) -> TestResult {
    use ou_auth::router::InvitationRecord;
    const PROJECT: &str = "5f1c1b9e-6a0e-4a8e-9d55-0b6c8a3e2f10";

    let mut hosted = AuthConfig::new(f5_common::HOST, HttpProtocol::Https, f5_common::SECRET);
    hosted.is_billing_enabled = true;
    let cloud = App::with_config(hosted)?;
    let self_hosted = App::new()?;

    let mut accounts = Vec::new();
    for app in [&cloud, &self_hosted] {
        let mut ids = Vec::new();
        for (name, blocked, admin, accepted) in [
            ("live", false, false, false),
            ("blocked", true, false, false),
            ("admin", false, true, false),
            ("accepted", false, false, true),
        ] {
            let mut account = user(&format!("{name}@example.com"), "Account-Password-1")?;
            account.is_blocked = blocked;
            account.is_master_admin = admin;
            let account = app.store.upsert_user(account).await?;
            app.store.seed_invitation(InvitationRecord {
                token: format!("{name}-token"),
                project_id: PROJECT.to_string(),
                team_id: "team".to_string(),
                email: format!("{name}@example.com"),
                accepted,
            });
            ids.push((name, account.id));
        }
        app.store.seed_invitation(InvitationRecord {
            token: "nobody-token".to_string(),
            project_id: PROJECT.to_string(),
            team_id: "team".to_string(),
            email: "nobody@example.com".to_string(),
            accepted: false,
        });
        accounts.push(ids);
    }

    for app in [&cloud, &self_hosted] {
        for body in [
            json!({}),
            json!({ "data": { "token": "no-such-token" } }),
            json!({ "data": { "token": "nobody-token" } }),
            json!({ "data": { "token": "blocked-token" } }),
            json!({ "data": { "token": "admin-token" } }),
            json!({ "data": { "token": "accepted-token" } }),
            json!({ "data": { "invitationToken": "live-token" } }),
        ] {
            let (status, headers, answer) = app
                .post("/api/identity/invitation-sso-sign-in", body.clone(), &[])
                .await?;
            assert_eq!((status, &answer), (StatusCode::OK, &json!({})), "{body}");
            assert_eq!(
                headers.get("cache-control").and_then(|v| v.to_str().ok()),
                Some("no-store, no-cache, must-revalidate"),
            );
            assert_eq!(
                headers.get("pragma").and_then(|v| v.to_str().ok()),
                Some("no-cache")
            );
            assert_eq!(
                headers.get("expires").and_then(|v| v.to_str().ok()),
                Some("0")
            );
        }
    }

    let consents = |app: &App, ids: &[(&'static str, String)]| {
        let store = app.store.clone();
        let ids = ids.to_vec();
        async move {
            let mut confirmed = Vec::new();
            for (name, id) in ids {
                if store.has_project_sso_consent(PROJECT, &id).await? {
                    confirmed.push(name);
                }
            }
            Ok::<_, ou_auth::AuthError>(confirmed)
        }
    };
    assert_eq!(consents(&cloud, &accounts[0]).await?, ["live"]);
    assert!(consents(&self_hosted, &accounts[1]).await?.is_empty());
    Ok(())
}
