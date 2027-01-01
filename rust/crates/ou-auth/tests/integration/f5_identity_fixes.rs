//! Regression tests of the Identity bugs fixed against Node's behaviour
//! (`packages/App/FeatureSet/Identity`, `packages/Common/Server/Utils`).
use crate::f5_common;
use crate::f5_common::{private_user, user, App, TestResult};
use axum::http::StatusCode;
use chrono::{Duration, Utc};
use ou_auth::crypto_tokens::{generate_totp_secret, totp_otp_url};
use ou_auth::invitation_sso_sign_in::{
    self, check_link, invitation_sso_sign_in_signature, mint_invitation_sso_sign_in_link,
    spend_link, InvitationSsoSignInOutcome as Outcome, PickedProvider,
};
use ou_auth::router::{
    EmailVerificationTokenRecord, GlobalAuthSettings, IdentityAppState, IdentityStore,
    InvitationRecord, OidcProviderConfig, PrivateResourceConfig, PrivateResourceKind,
    TotpAuthenticatorRecord,
};
use ou_auth::sso_consent::ProviderToConfirm;
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::json;
use uuid::Uuid;

/// Node's forgot-password and send-magic-link answer every address with the
/// same empty success and mail the token (`Authentication.ts`,
/// `StatusPageAuthentication.ts`); a sign-up's verification token goes to the
/// inbox too. A token in the answer lets anyone take over the account.
async fn reset_sign_in_link_and_verification_tokens_reach_only_the_inbox() -> TestResult {
    let app = App::new()?;
    // A server that can send email: one that cannot refuses every link.
    app.store
        .set_server_email_config(Some(ou_auth::server_sending::ServerEmailConfig {
            email_server_type: Some("Custom SMTP".to_string()),
            smtp_host: Some("smtp.example.com".to_string()),
            smtp_port: Some(587),
            smtp_from_email: Some("noreply@example.com".to_string()),
            smtp_from_name: Some("OneUptime".to_string()),
            ..Default::default()
        }));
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
            // The link is made once the answer has gone.
            app.settled().await?;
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
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: sp_id.to_string(),
        project_id: sp_id.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://status.example.com".to_string(),
        name: "Status".to_string(),
        allow_magic_link_sign_in: true,
    });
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
        app.settled().await?;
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
            json!({ "data": { "email": "new@example.com", "password": (["New", "Account", "Password", "1"].join("-")), "name": "New" } }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    // The verification link goes to the inbox alone: the answer is the same
    // for every address, and carries only what asks for the email again.
    let mut misc = body["_miscData"].clone();
    let resend_token = misc
        .as_object_mut()
        .and_then(|misc| misc.remove("verificationEmailResendToken"));
    assert!(resend_token.is_some_and(|token| token.as_str().is_some_and(|t| t.starts_with("v2."))));
    let alike = json!({
        "emailVerificationRequired": true,
        "verificationEmailResendAvailableInSeconds": 60,
    });
    assert_eq!(misc, alike);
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
async fn backup_codes_node_issued_sign_in_once() -> TestResult {
    let app = App::new()?;
    let mut account = user("backup@example.com", "Backup-Password-1")?;
    account.id = NODE_BACKUP_CODE_USER.to_string();
    account.enable_two_factor_auth = true;
    app.store.upsert_user(account).await?;
    let secret = generate_totp_secret();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: Uuid::new_v4().to_string(),
            user_id: NODE_BACKUP_CODE_USER.to_string(),
            name: "Authenticator App".to_string(),
            otp_url: totp_otp_url(&secret, "backup@example.com"),
            secret,
            is_verified: true,
        })
        .await?;
    app.store
        .add_backup_codes(NODE_BACKUP_CODE_USER, &[NODE_BACKUP_CODE_HASH.to_string()])
        .await?;

    let attempt = json!({ "data": {
        "email": "backup@example.com",
        "password": "Backup-Password-1",
        "backupCode": "7kq2m-z9xa4",
    }});
    let (status, _, body) = app
        .post("/api/identity/verify-backup-code", attempt.clone(), &[])
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["_miscData"]["accessToken"].is_string(), "{body}");
    let (status, _, body) = app
        .post("/api/identity/verify-backup-code", attempt, &[])
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let spent =
        "That backup code is not right, or it was already used. Each backup code works once.";
    assert_eq!(body, json!({ "message": spent }));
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
/// (`SupportedTotpAlgorithms`), and reads only its digits ("123 456"). Each
/// code is taken once.
async fn authenticator_codes_are_taken_as_node_takes_them() -> TestResult {
    use ou_auth::crypto_tokens::generate_totp_code;
    let app = App::new()?;
    let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
    let mut account = user("totp@example.com", "Totp-Password-1")?;
    account.enable_two_factor_auth = true;
    let account = app.store.upsert_user(account).await?;
    let authenticator = uuid::Uuid::new_v4().to_string();
    app.store
        .save_totp_authenticator(ou_auth::router::TotpAuthenticatorRecord {
            id: authenticator.clone(),
            user_id: account.id,
            name: "Authenticator App".to_string(),
            secret: secret.to_string(),
            otp_url: String::new(),
            is_verified: true,
        })
        .await?;

    let now = f5_common::now_secs();
    let two_steps_ago = generate_totp_code(secret, now - 60)?;
    let one_step_ago = generate_totp_code(secret, now - 30)?;
    let spaced = format!("{} {}", &one_step_ago[..3], &one_step_ago[3..]);
    for code in [two_steps_ago, spaced, sha256_totp(secret, now)?] {
        let (status, _, body) = app
            .post(
                "/api/identity/verify-totp-auth",
                json!({ "data": {
                    "email": "totp@example.com",
                    "password": "Totp-Password-1",
                    "code": code,
                    "twoFactorAuthId": authenticator,
                } }),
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
        generate_totp_code, generate_totp_code_with, totp_code_step, TotpAlgorithm,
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
            let taken = (step.abs() <= 3).then_some(at / 30);
            assert_eq!(totp_code_step(secret, code, now), taken, "{code}");
        }
    }
    assert_eq!(generate_totp_code(secret, now)?, "406058");
    // Secrets read as otpauth reads them; digits only in the code.
    let spaced = "jbswy3dpehpk3pxp jbswy3dpehpk3pxp==";
    assert_eq!(totp_code_step(spaced, "406-058", now), Some(now / 30));
    for (secret, code) in [
        (secret, "40605"),
        (secret, "4060581"),
        ("", "406058"),
        ("not base 32!", "406058"),
    ] {
        assert_eq!(totp_code_step(secret, code, now), None, "{secret}: {code}");
    }
    assert!(generate_totp_code("not base 32!", now).is_err());
    // Before the epoch's fourth step, the steps before it do not exist.
    let first = generate_totp_code(secret, 0)?;
    assert_eq!(totp_code_step(secret, &first, 0), Some(0));
    Ok(())
}

/// Node's `/reseller/auth/:resellerid` (`Reseller.ts`): the reseller's
/// password as Node keeps it (`Reseller.password`) compared in constant
/// time, the partner's token answered as `access` and good for a year, and
/// every wrong answer the same refusal.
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
    assert!(decoded.claims["pwv"]
        .as_str()
        .is_some_and(|pwv| !pwv.is_empty()));
    let lifetime =
        decoded.expires_at_ms.unwrap_or_default() - decoded.issued_at_ms.unwrap_or_default();
    assert_eq!(lifetime, 60 * 60 * 1000);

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
async fn an_invitation_never_takes_over_an_existing_account() -> TestResult {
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
            json!({ "email": "admin@example.com", "token": "invitation-for-admin", "password": "Attacker-Password-1" }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "invitation": null }));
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
/// success, never cached (`Authentication.ts`), whatever came of it. It takes
/// an invitation's single-use link - a stored token, its signature for this
/// purpose and the project, the project, and the provider picked on its page -
/// as the mailbox's consent, on OneUptime Cloud only, and spends it
/// (`InvitationSsoSignIn.confirm`). An invitation's own token, which the route
/// took before, is no such link.
async fn an_invitation_sso_sign_in_is_answered_alike_and_takes_only_a_signed_link() -> TestResult {
    const PROJECT: &str = "5f1c1b9e-6a0e-4a8e-9d55-0b6c8a3e2f10";
    // Each server's invitation, in a database the two may share.
    const LIVE_INVITATIONS: [&str; 2] = [
        "1e2f3a4b-5c6d-4e7f-8a9b-0c1d2e3f4a5b",
        "2f3a4b5c-6d7e-4f8a-9b0c-1d2e3f4a5b6c",
    ];
    const EMAILS: [&str; 2] = ["live@example.com", "live.too@example.com"];

    let mut hosted = AuthConfig::new(f5_common::HOST, HttpProtocol::Https, f5_common::SECRET);
    hosted.is_billing_enabled = true;
    let cloud = App::with_config(hosted)?;
    let self_hosted = App::new()?;

    let mut links = Vec::new();
    for ((app, invitation), email) in [&cloud, &self_hosted]
        .into_iter()
        .zip(LIVE_INVITATIONS)
        .zip(EMAILS)
    {
        app.store.seed_project_managing_sign_in_with_sso(PROJECT);
        app.store.seed_oidc_provider(project_oidc_provider(PROJECT));
        let mut account = user(email, "Account-Password-1")?;
        account.is_email_verified = false;
        let account = app.store.upsert_user(account).await?;
        app.store.seed_invitation(InvitationRecord {
            token: invitation.to_string(),
            project_id: PROJECT.to_string(),
            team_id: Uuid::new_v4().to_string(),
            email: email.to_string(),
            accepted: false,
        });
        let page = mint_invitation_sso_sign_in_link(
            app.store.as_ref(),
            &app.state.config,
            &account.id,
            email,
            PROJECT,
        )
        .await?;
        links.push((invitation, account.id, link_of(&page)?));
    }

    for (app, (invitation, account, (token, signature))) in
        [&cloud, &self_hosted].into_iter().zip(&links)
    {
        let link = json!({
            "token": token,
            "signature": signature,
            "projectId": PROJECT,
            "providerType": PICKED.provider_type,
            "providerId": PICKED.id,
        });
        for body in [
            json!({}),
            json!({ "token": invitation }),
            json!({ "invitationToken": invitation, "projectId": PROJECT }),
            json!({ "token": token, "projectId": PROJECT }),
            json!({ "token": token, "signature": "0".repeat(64), "projectId": PROJECT }),
            // Node reads the link from the top of the body, as the page sends it.
            json!({ "data": link.clone() }),
            link.clone(),
            link,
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
        let is_cloud = std::ptr::eq(app, &cloud);
        let picked = ProviderToConfirm::from(&project_oidc_provider(PROJECT)).consent;
        let consent = app
            .store
            .find_project_sso_consent(PROJECT, account, &picked);
        assert_eq!(consent.await?.is_some(), is_cloud);
        // On the cloud the link was spent, the invitation accepted and the
        // address verified, which ended the password chosen before; a
        // self-hosted server wrote nothing.
        assert_eq!(
            app.store
                .find_email_verification_token(token)
                .await?
                .is_none(),
            is_cloud
        );
        let invitation = app
            .store
            .find_invitation(invitation)
            .await?
            .ok_or("no invitation")?;
        assert_eq!(invitation.accepted, is_cloud);
        let account = app
            .store
            .find_user_by_id(account)
            .await?
            .ok_or("no account")?;
        assert_eq!(account.is_email_verified, is_cloud);
        assert_eq!(account.is_password_generated, is_cloud);
        // And its permissions were built once it was in the project.
        let (built, projects) = match is_cloud {
            true => (vec![account.id], vec![vec![PROJECT.to_string()]]),
            false => (vec![], vec![]),
        };
        assert_eq!(
            (app.refreshed.users(), app.refreshed.projects()),
            (built, projects)
        );
    }
    Ok(())
}

/// Every way `InvitationSsoSignIn.confirm` ends, as Node reads the link and
/// `SignUpInvitationUtil.confirmProjectSsoForAccount` the account.
async fn an_invitation_link_confirms_only_what_node_confirms() -> TestResult {
    const PROJECT: &str = "5f1c1b9e-6a0e-4a8e-9d55-0b6c8a3e2f10";
    const UNMANAGED: &str = "7d3e2f1a-0b9c-4d8e-a7f6-5e4d3c2b1a09";
    const NO_PROVIDER: &str = "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d";

    let mut hosted = AuthConfig::new(f5_common::HOST, HttpProtocol::Https, f5_common::SECRET);
    hosted.is_billing_enabled = true;
    let app = App::with_config(hosted)?;
    app.store.seed_project_managing_sign_in_with_sso(PROJECT);
    app.store
        .seed_project_managing_sign_in_with_sso(NO_PROVIDER);
    app.store.seed_oidc_provider(project_oidc_provider(PROJECT));
    let state = app.state.as_ref();
    let key = &state.config.token_signing_key;

    // An account invited into `projects`, and a link minted for it.
    let invited = |name: &'static str, projects: &'static [&'static str]| {
        let store = app.store.clone();
        let config = app.state.config.clone();
        async move {
            let account = store
                .upsert_user(user(&format!("{name}@example.com"), "Account-Password-1")?)
                .await?;
            for project in projects {
                store.seed_invitation(InvitationRecord {
                    token: Uuid::new_v4().to_string(),
                    project_id: (*project).to_string(),
                    team_id: Uuid::new_v4().to_string(),
                    email: format!("{name}@example.com"),
                    accepted: false,
                });
            }
            let page = mint_invitation_sso_sign_in_link(
                store.as_ref(),
                &config,
                &account.id,
                &format!("{name}@example.com"),
                PROJECT,
            )
            .await?;
            let (token, signature) = link_of(&page)?;
            Ok::<_, Box<dyn std::error::Error>>((account, token, signature))
        }
    };

    // The page the invitation email links to, signed as Node signs it.
    let (_, token, signature) = invited("page", &[PROJECT]).await?;
    assert_eq!(
        signature,
        invitation_sso_sign_in_signature(key, &token, PROJECT)
    );
    assert_eq!(
        invitation_sso_sign_in_signature(
            key,
            "0B8F2C4E-9A1D-4E7B-8C3F-6D5A4B3C2E1F",
            "5F1C1B9E-6A0E-4A8E-9D55-0B6C8A3E2F10"
        ),
        "a834cffdbd29e2501d7ad1a284269f43271eb3eed45b02364c50afdb7335e7da"
    );

    // What the request names.
    for (token, signature, project) in [
        ("", "", ""),
        (token.as_str(), "", PROJECT),
        (token.as_str(), &signature.to_uppercase(), PROJECT),
        (token.as_str(), signature.as_str(), "not-a-project"),
        ("not-a-token", signature.as_str(), PROJECT),
    ] {
        assert_eq!(
            confirm(state, token, signature, project).await,
            Outcome::LinkNotAsked
        );
    }
    assert_eq!(
        confirm(state, &token, &signature, UNMANAGED).await,
        Outcome::LinkNotSigned
    );

    // A link the server signed, for a token it never stored, one expired,
    // and one whose account is gone.
    let unstored = "2c3d4e5f-6a7b-4c8d-9e0f-1a2b3c4d5e6f";
    let signed = invitation_sso_sign_in_signature(key, unstored, PROJECT);
    assert_eq!(
        confirm(state, unstored, &signed, PROJECT).await,
        Outcome::LinkNotLive
    );
    let (expired_account, _, _) = invited("expired", &[PROJECT]).await?;
    let (gone_account, _, _) = invited("gone", &[PROJECT]).await?;
    for (token, account, expires_at) in [
        (
            "3d4e5f6a-7b8c-4d9e-8f0a-1b2c3d4e5f6a",
            &expired_account,
            Utc::now() - Duration::seconds(1),
        ),
        (
            "4e5f6a7b-8c9d-4e0f-9a1b-2c3d4e5f6a7b",
            &gone_account,
            Utc::now() + Duration::days(1),
        ),
    ] {
        app.store
            .save_email_verification_token(EmailVerificationTokenRecord {
                token: token.to_string(),
                user_id: account.id.clone(),
                email: account.email.clone(),
                expires_at,
                created_at: Utc::now(),
            })
            .await?;
    }
    app.store.remove_user(&gone_account.id);
    for token in [
        "3d4e5f6a-7b8c-4d9e-8f0a-1b2c3d4e5f6a",
        "4e5f6a7b-8c9d-4e0f-9a1b-2c3d4e5f6a7b",
    ] {
        let signed = invitation_sso_sign_in_signature(key, token, PROJECT);
        assert_eq!(
            confirm(state, token, &signed, PROJECT).await,
            Outcome::LinkNotLive
        );
    }

    // The account behind the link.
    let (mut moved, token, signature) = invited("moved", &[PROJECT]).await?;
    moved.email = "moved.away@example.com".to_string();
    app.store.upsert_user(moved).await?;
    assert_eq!(
        confirm(state, &token, &signature, PROJECT).await,
        Outcome::AccountMoved
    );
    for (name, blocked, outcome) in [
        ("blocked", true, Outcome::Blocked),
        ("admin", false, Outcome::Administrator),
    ] {
        let (mut account, token, signature) = invited(name, &[PROJECT]).await?;
        account.is_blocked = blocked;
        account.is_master_admin = !blocked;
        app.store.upsert_user(account).await?;
        assert_eq!(confirm(state, &token, &signature, PROJECT).await, outcome);
    }
    // Nobody has opened the account, and nobody signs up at its email domain; one whose person
    // chose its password goes on.
    let (mut unopened, token, signature) = invited("unopened", &[PROJECT]).await?;
    unopened.is_password_generated = true;
    app.store.upsert_user(unopened).await?;
    let (_, live, signed) = invited("opened", &[PROJECT]).await?;
    app.store.set_global_settings(GlobalAuthSettings {
        blocked_email_domains: Some("example.com".to_string()),
        ..GlobalAuthSettings::default()
    });
    assert_eq!(
        confirm(state, &token, &signature, PROJECT).await,
        Outcome::AddressRefused
    );
    assert_eq!(
        confirm(state, &live, &signed, PROJECT).await,
        Outcome::Confirmed
    );
    app.store.set_global_settings(GlobalAuthSettings::default());
    let (_, token, signature) = invited("elsewhere", &[UNMANAGED]).await?;
    assert_eq!(
        confirm(state, &token, &signature, PROJECT).await,
        Outcome::NoInvitationWaiting
    );
    // Someone also invited where single sign-on does not manage sign-in
    // keeps their own sign-in.
    let (_, token, signature) = invited("both", &[PROJECT, UNMANAGED]).await?;
    assert_eq!(
        confirm(state, &token, &signature, PROJECT).await,
        Outcome::NotManagedBySso
    );
    let (_, token, _) = invited("unprovided", &[NO_PROVIDER]).await?;
    let signed = invitation_sso_sign_in_signature(key, &token, NO_PROVIDER);
    assert_eq!(
        confirm(state, &token, &signed, NO_PROVIDER).await,
        Outcome::NoProjectProvider
    );
    // None of these spent its link.
    assert!(app
        .store
        .find_email_verification_token(&token)
        .await?
        .is_some());

    // A server that requires single sign-on manages everyone's sign-in itself,
    // and one whose settings cannot be read finishes nothing.
    let (_, token, signature) = invited("server", &[PROJECT]).await?;
    for (settings, outcome) in [
        (
            GlobalAuthSettings {
                is_sso_required: true,
                ..GlobalAuthSettings::default()
            },
            Outcome::NotManagedBySso,
        ),
        (
            GlobalAuthSettings {
                simulate_config_outage: true,
                ..GlobalAuthSettings::default()
            },
            Outcome::Failed,
        ),
    ] {
        app.store.set_global_settings(settings);
        assert_eq!(confirm(state, &token, &signature, PROJECT).await, outcome);
    }
    app.store.set_global_settings(GlobalAuthSettings::default());

    // The link, in any case, confirms once.
    let (account, token, signature) = invited("live", &[PROJECT]).await?;
    assert_eq!(
        confirm(
            state,
            &token.to_uppercase(),
            &signature,
            &PROJECT.to_uppercase()
        )
        .await,
        Outcome::Confirmed
    );
    let picked = ProviderToConfirm::from(&project_oidc_provider(PROJECT)).consent;
    let consent = app
        .store
        .find_project_sso_consent(PROJECT, &account.id, &picked);
    assert!(consent.await?.is_some());
    assert_eq!(
        confirm(state, &token, &signature, PROJECT).await,
        Outcome::LinkNotLive
    );

    // Of two requests that read one link, only the first to spend it goes on;
    // and an account whose invitation another link accepted meanwhile joins
    // nothing more, so no consent is recorded for it.
    let (account, token, signature) = invited("raced", &[PROJECT]).await?;
    let first = check_link(state, &token, &signature, PROJECT).await?;
    let second = check_link(state, &token, &signature, PROJECT).await?;
    let (Ok(first), Ok(second)) = (first, second) else {
        return Err("both reads pass every check".into());
    };
    let printed = format!("{first:?}");
    assert!(!printed.contains(&token), "{printed}");
    assert!(printed.contains(&account.id), "{printed}");
    assert_eq!(spend_link(state, first, PICKED).await?, Outcome::Confirmed);
    assert_eq!(
        spend_link(state, second, PICKED).await?,
        Outcome::LinkSpentMeanwhile
    );

    let (account, token, signature) = invited("twice", &[PROJECT]).await?;
    let other = mint_invitation_sso_sign_in_link(
        app.store.as_ref(),
        &app.state.config,
        &account.id,
        "twice@example.com",
        PROJECT,
    )
    .await?;
    let (other_token, other_signature) = link_of(&other)?;
    let first = check_link(state, &token, &signature, PROJECT).await?;
    let second = check_link(state, &other_token, &other_signature, PROJECT).await?;
    let (Ok(first), Ok(second)) = (first, second) else {
        return Err("both links pass every check".into());
    };
    assert_eq!(spend_link(state, first, PICKED).await?, Outcome::Confirmed);
    assert_eq!(spend_link(state, second, PICKED).await?, Outcome::NotJoined);

    // A self-hosted server asks no mailbox.
    let self_hosted = App::new()?;
    assert_eq!(
        confirm(self_hosted.state.as_ref(), &token, &signature, PROJECT).await,
        Outcome::NotNeeded
    );
    Ok(())
}

#[test]
fn an_invitation_links_outcomes_read_as_nodes() {
    for (outcome, said) in [
        (Outcome::Confirmed, "confirmed"),
        (Outcome::JoinedOnly, "the person is in the project, and confirms its single sign-on from the email their first sign-in sends: no provider of the project was named, or their account has two-factor authentication"),
        (Outcome::NotNeeded, "this server signs people in through a project's single sign-on without asking their mailbox"),
        (Outcome::LinkNotAsked, "the request did not name a link's token, its signature and a project"),
        (Outcome::LinkNotSigned, "the link's signature is not the server's, for this project"),
        (Outcome::LinkNotLive, "the link's token is not live for the address"),
        (Outcome::AccountMoved, "the account's address is no longer the one the link was sent to"),
        (Outcome::Blocked, "the account is blocked"),
        (Outcome::Administrator, "the account is a OneUptime administrator's"),
        (Outcome::NoInvitationWaiting, "no invitation into the project waits for the account"),
        (Outcome::NotManagedBySso, "single sign-on would not manage the person's sign-in once they join the project"),
        (Outcome::NoProjectProvider, "the project has no provider of its own turned on"),
        (Outcome::LinkSpentMeanwhile, "another request spent the link first"),
        (Outcome::NotJoined, "no invitation was accepted, so no consent was recorded"),
        (Outcome::Failed, "the server could not finish"),
    ] {
        assert_eq!(outcome.as_str(), said);
    }
}

/// The provider of [`project_oidc_provider`], as the page posts it.
const PICKED: PickedProvider<'static> = PickedProvider {
    provider_type: "ProjectOIDC",
    id: "6f0a7f0e-3a86-4a35-8a06-7b6f2f6c9d11",
};

/// Confirms a link whose person picked [`PICKED`].
async fn confirm(state: &IdentityAppState, token: &str, signature: &str, project: &str) -> Outcome {
    invitation_sso_sign_in::confirm(state, token, signature, project, PICKED).await
}

/// An enabled OIDC provider of `project`'s own.
fn project_oidc_provider(project: &str) -> OidcProviderConfig {
    OidcProviderConfig {
        id: PICKED.id.to_string(),
        owner_id: Some(project.to_string()),
        name: "Okta".to_string(),
        description: String::new(),
        is_enabled: true,
        discovery_url: "https://idp.example/.well-known/openid-configuration".to_string(),
        issuer_url: "https://idp.example".to_string(),
        authorization_endpoint: "https://idp.example/authorize".to_string(),
        client_id: "client".to_string(),
        client_secret: "client-secret".to_string(),
        scopes: "openid email profile".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: Vec::new(),
        disable_sign_up_with_sso: false,
        sign_out_of_identity_provider: false,
        global_attachments: Vec::new(),
    }
}

/// The token and signature of the project SSO page an invitation links to.
fn link_of(page: &str) -> Result<(String, String), Box<dyn std::error::Error>> {
    let query = page
        .strip_prefix(&format!("https://{}/accounts/sso/", f5_common::HOST))
        .and_then(|rest| rest.split_once('?'))
        .map(|(_, query)| query)
        .ok_or("not the project's SSO page")?;
    let (token, signature) = query
        .strip_prefix("invitation=")
        .and_then(|rest| rest.split_once("&signature="))
        .ok_or("no link on the page")?;
    Ok((token.to_string(), signature.to_string()))
}

ou_auth::twin_tests!(
    reset_sign_in_link_and_verification_tokens_reach_only_the_inbox,
    backup_codes_node_issued_sign_in_once,
    authenticator_codes_are_taken_as_node_takes_them,
    a_reseller_signs_in_as_node_answers_it,
    an_invitation_never_takes_over_an_existing_account,
    an_invitation_sso_sign_in_is_answered_alike_and_takes_only_a_signed_link,
    an_invitation_link_confirms_only_what_node_confirms,
);
