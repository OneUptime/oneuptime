//! The signed-in person's own account (sign-in management, two-factor state,
//! reauthentication, profile), the master administrator's account tools, and
//! the second factors: TOTP, backup codes and passkeys.

use crate::support::*;
use axum::http::StatusCode;
use ou_auth::crypto_tokens::{generate_totp_code, generate_totp_secret};
use ou_crypto::{generate_password_salt, hash_password, verify_password};
use ou_domain_core::{CoreDomainConfig, CoreStore, UserRecord, UserWebAuthnCredential};
use serde_json::json;

const PASSWORD: &str = "correct horse battery";
const NOBODY: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";

async fn user(fx: &Fixture, id: &str) -> Res<UserRecord> {
    fx.store
        .get_user(id)
        .await?
        .ok_or_else(|| "no such user".into())
}

/// `OWNER` with a password, a passkey and a TOTP authenticator.
fn owner_with_credentials(fx: &Fixture) -> Res<String> {
    let secret = generate_totp_secret();
    let salt = generate_password_salt();
    let mut owner = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    owner.password_hash = Some(hash_password(
        PASSWORD,
        &salt,
        &fx.state.config.encryption_secret,
    )?);
    owner.password_salt = Some(salt);
    owner.totp_secret = Some(secret.clone());
    owner.totp_verified = true;
    owner.webauthn_credentials = vec![UserWebAuthnCredential {
        id: "passkey-1".to_string(),
        name: "Laptop".to_string(),
        created_at_ms: 1,
    }];
    fx.store.insert_user(owner);
    Ok(secret)
}

fn totp_now(fx: &Fixture, secret: &str) -> Res<String> {
    let seconds = u64::try_from(fx.now_ms() / 1_000)?;
    Ok(generate_totp_code(secret, seconds)?)
}

async fn required(fx: &Fixture, token: String) -> Res<serde_json::Value> {
    let reply = fx
        .get("/api/user/two-factor-auth-status")
        .bearer(&token)
        .send()
        .await?;
    reply.assert_ok();
    Ok(reply.json["isTwoFactorAuthRequired"].clone())
}

async fn fresh(fx: &Fixture) -> Res<serde_json::Value> {
    Ok(fx
        .get("/api/user/reauthentication")
        .by_owner()
        .send()
        .await?
        .json)
}

#[tokio::test]
async fn sign_in_management_describes_the_callers_own_sign_in() -> TestResult {
    let fx = Fixture::new()?;
    owner_with_credentials(&fx)?;

    let reply = fx
        .get("/api/user/sign-in-management")
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "userId": OWNER,
            "email": "owner@acme.test",
            "hasLocalSignIn": true,
            "hasPassword": true,
            "enableTwoFactorAuth": false,
            "passkeyCount": 1,
        })
    );

    fx.get("/api/user/sign-in-management")
        .send()
        .await?
        .assert_error(
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        );
    let ghost = sign(&fx.resolver, NOBODY, false)?;
    fx.get("/api/user/sign-in-management")
        .bearer(&ghost)
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "User not found.");
    Ok(())
}

/// Two factors are required of a user who turned them on, whom an
/// administrator marked, or - when the server says so - a master
/// administrator whose password is their own.
#[tokio::test]
async fn two_factor_status_says_when_a_second_factor_is_required() -> TestResult {
    let fx = Fixture::new()?;
    assert_eq!(required(&fx, fx.owner.clone()).await?, json!(false));
    assert_eq!(required(&fx, fx.master.clone()).await?, json!(false));

    let mut marked = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    marked.is_two_factor_auth_required = true;
    fx.store.insert_user(marked);
    assert_eq!(required(&fx, fx.owner.clone()).await?, json!(true));

    let mut enabled = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    enabled.enable_two_factor_auth = true;
    enabled.totp_verified = true;
    enabled.backup_code_hashes = vec!["h1".to_string(), "h2".to_string()];
    fx.store.insert_user(enabled);
    let reply = fx
        .get("/api/user/two-factor-auth-status")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({
            "userId": MEMBER,
            "enableTwoFactorAuth": true,
            "isTwoFactorAuthRequired": true,
            "totpVerified": true,
            "backupCodesRemaining": 2,
            "passkeyCount": 0,
        })
    );

    let strict = Fixture::build(
        CoreDomainConfig {
            require_two_factor_for_master_admins: true,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    assert_eq!(required(&strict, strict.master.clone()).await?, json!(true));
    assert_eq!(required(&strict, strict.owner.clone()).await?, json!(false));
    Ok(())
}

#[tokio::test]
async fn reauthentication_accepts_a_password_a_totp_code_or_a_known_passkey() -> TestResult {
    let fx = Fixture::new()?;
    let secret = owner_with_credentials(&fx)?;
    let reauth = |body: serde_json::Value| {
        fx.post("/api/user/reauthentication")
            .by_owner()
            .json(body)
            .send()
    };
    let failed = "Reauthentication failed. Verify your credentials and try again.";

    for refused in [
        json!({ "password": "wrong password" }),
        json!({ "totpCode": "000000" }),
        json!({ "webauthnCredentialId": "somebody-elses-key" }),
        json!({}),
    ] {
        reauth(refused)
            .await?
            .assert_error(StatusCode::UNAUTHORIZED, failed);
    }
    assert_eq!(user(&fx, OWNER).await?.last_reauth_at_ms, None);

    for accepted in [
        json!({ "password": PASSWORD }),
        json!({ "totpCode": totp_now(&fx, &secret)? }),
        json!({ "webauthnCredentialId": "passkey-1" }),
    ] {
        let reply = reauth(accepted).await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({ "reauthenticated": true, "reauthenticatedAtMs": fx.now_ms() })
        );
    }
    assert_eq!(user(&fx, OWNER).await?.last_reauth_at_ms, Some(fx.now_ms()));

    // Somebody with no password and no authenticator cannot use either.
    for refused in [
        json!({ "password": PASSWORD }),
        json!({ "totpCode": "123456" }),
    ] {
        fx.post("/api/user/reauthentication")
            .by_member()
            .json(refused)
            .send()
            .await?
            .assert_error(StatusCode::UNAUTHORIZED, failed);
    }
    Ok(())
}

#[tokio::test]
async fn a_reauthentication_stays_fresh_for_fifteen_minutes() -> TestResult {
    let fx = Fixture::new()?;
    owner_with_credentials(&fx)?;
    let before = fresh(&fx).await?;
    assert_eq!(
        before,
        json!({
            "reauthenticated": false,
            "lastReauthAtMs": null,
            "methods": { "password": true, "totp": true, "webauthn": true },
        })
    );

    fx.post("/api/user/reauthentication")
        .by_owner()
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?
        .assert_ok();
    let at = fx.now_ms();
    fx.advance_ms(15 * 60_000);
    assert_eq!(fresh(&fx).await?["reauthenticated"], json!(true));
    fx.advance_ms(1);
    let stale = fresh(&fx).await?;
    assert_eq!(stale["reauthenticated"], json!(false));
    assert_eq!(stale["lastReauthAtMs"], json!(at));

    let methods = fx
        .get("/api/user/reauthentication")
        .by_member()
        .send()
        .await?
        .json["methods"]
        .clone();
    assert_eq!(
        methods,
        json!({ "password": false, "totp": false, "webauthn": false })
    );
    Ok(())
}

#[tokio::test]
async fn webauthn_reauthentication_options_allow_only_the_callers_passkeys() -> TestResult {
    let fx = Fixture::new()?;
    owner_with_credentials(&fx)?;
    let reply = fx
        .post("/api/user/reauthentication/webauthn-options")
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json["allowCredentials"],
        json!([{ "id": "passkey-1", "type": "public-key" }])
    );
    assert_eq!(reply.json["userVerification"], "required");
    let challenge = reply.json["challenge"].as_str().unwrap_or_default();
    assert!(uuid::Uuid::parse_str(challenge).is_ok(), "{challenge}");
    Ok(())
}

#[tokio::test]
async fn a_profile_update_changes_only_what_it_names() -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .post("/api/user/bulk-update-profiles")
        .by_owner()
        .json(json!({ "name": "  ", "timezone": " Europe/Oslo ", "companyName": " Acme " }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "updated": true,
            "userId": OWNER,
            "name": "Olive Owner",
            "timezone": "Europe/Oslo",
            "companyName": "Acme",
        })
    );

    fx.post("/api/user/bulk-update-profiles")
        .by_owner()
        .json(json!({ "name": " Olivia " }))
        .send()
        .await?
        .assert_ok();
    let saved = user(&fx, OWNER).await?;
    assert_eq!(
        (
            saved.name.as_str(),
            saved.timezone.as_deref(),
            saved.company_name.as_deref()
        ),
        ("Olivia", Some("Europe/Oslo"), Some("Acme"))
    );

    fx.post("/api/user/bulk-update-profiles")
        .through_read_only_mcp()
        .json(json!({ "name": "Mallory" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.",
        );
    Ok(())
}

#[tokio::test]
async fn a_profile_picture_is_public_and_cached_for_five_minutes() -> TestResult {
    let fx = Fixture::new()?;
    let mut with_jpeg = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    with_jpeg.profile_picture_bytes = Some(vec![0xff, 0xd8, 0xff]);
    with_jpeg.profile_picture_mime = Some("image/jpeg".to_string());
    fx.store.insert_user(with_jpeg);
    let mut no_mime = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    no_mime.profile_picture_bytes = Some(vec![0x89, b'P']);
    fx.store.insert_user(no_mime);

    let reply = fx
        .get(&format!("/api/user/profile-picture/{OWNER}"))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.bytes.as_ref(), &[0xff, 0xd8, 0xff]);
    assert_eq!(reply.header("content-type"), Some("image/jpeg"));
    assert_eq!(reply.header("cache-control"), Some("public, max-age=300"));

    let reply = fx
        .get(&format!("/api/user/profile-picture/{MEMBER}"))
        .send()
        .await?;
    assert_eq!(reply.header("content-type"), Some("image/png"));

    // A stored type that is no header value is never written into one.
    let mut forged = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    forged.profile_picture_bytes = Some(vec![1]);
    forged.profile_picture_mime = Some("image/png\r\nset-cookie: a=b".to_string());
    fx.store.insert_user(forged);
    let reply = fx
        .get(&format!("/api/user/profile-picture/{MEMBER}"))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(reply.header("set-cookie"), None);

    for id in [MASTER, NOBODY, "not-a-user"] {
        fx.get(&format!("/api/user/profile-picture/{id}"))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Profile picture not found.");
    }
    Ok(())
}

#[tokio::test]
async fn account_tools_are_for_master_administrators_only() -> TestResult {
    let fx = Fixture::new()?;
    let refused = "Unauthorized: Only master admins can perform this action.";
    let routes = [
        ("POST", format!("/api/user/{MEMBER}/projects")),
        ("POST", format!("/api/user/{MEMBER}/remove-from-project")),
        ("GET", format!("/api/user/{MEMBER}/authentication-status")),
        ("POST", format!("/api/user/{MEMBER}/set-password")),
        (
            "POST",
            format!("/api/user/{MEMBER}/send-password-reset-link"),
        ),
        ("POST", format!("/api/user/{MEMBER}/set-password-link")),
        (
            "POST",
            format!("/api/user/{MEMBER}/set-two-factor-auth-required"),
        ),
        ("POST", format!("/api/user/{MEMBER}/reset-two-factor-auth")),
        ("POST", format!("/api/user/{MEMBER}/clear-local-sign-in")),
    ];
    for (method, uri) in &routes {
        let call = if *method == "GET" {
            fx.get(uri)
        } else {
            fx.post(uri)
        };
        call.by_owner()
            .json(json!({ "projectId": PROJECT, "password": PASSWORD, "required": true }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, refused);
    }
    for (method, uri) in &routes {
        let bad = uri.replace(MEMBER, "not-a-user");
        let call = if *method == "GET" {
            fx.get(&bad)
        } else {
            fx.post(&bad)
        };
        call.by_master()
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Invalid user ID.");
    }
    Ok(())
}

#[tokio::test]
async fn an_administrator_sees_the_projects_a_user_is_in() -> TestResult {
    let fx = Fixture::new()?;
    // A second team in the same project counts the project once, and a
    // project that is gone is not listed.
    fx.store.insert_team_member(membership(
        "0e000000-0000-4000-8000-000000000009",
        "0e000000-0000-4000-8000-00000000000a",
        MEMBER,
        "member@acme.test",
    ));
    let mut gone = membership(
        "0e000000-0000-4000-8000-00000000000b",
        "0e000000-0000-4000-8000-00000000000c",
        MEMBER,
        "member@acme.test",
    );
    gone.project_id = UNKNOWN_PROJECT.to_string();
    fx.store.insert_team_member(gone);
    let reply = fx
        .post(&format!("/api/user/{MEMBER}/projects"))
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "userId": MEMBER, "projects": [{ "id": PROJECT, "name": "Acme Prod" }] })
    );

    let reply = fx
        .post(&format!("/api/user/{OUTSIDER}/projects"))
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.json["projects"], json!([]));
    Ok(())
}

#[tokio::test]
async fn an_administrator_removes_a_user_from_a_project() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!("/api/user/{MEMBER}/remove-from-project");
    fx.post(&uri)
        .by_master()
        .json(json!({}))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "projectId is required.");
    fx.post(&uri)
        .bearer(&fx.master)
        .json(json!({ "projectId": "nope" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Invalid UUID \"nope\". Expected a UUID such as 550e8400-e29b-41d4-a716-446655440000.",
        );

    let reply = fx
        .post(&uri)
        .by_master()
        .json(json!({ "projectId": PROJECT }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "userId": MEMBER, "projectId": PROJECT, "removedMemberships": 1 })
    );
    assert!(!fx.store.is_active_project_member(PROJECT, MEMBER).await?);

    let again = fx
        .post(&uri)
        .by_master()
        .json(json!({ "projectId": PROJECT }))
        .send()
        .await?;
    assert_eq!(again.json["removedMemberships"], 0);
    Ok(())
}

#[tokio::test]
async fn an_administrator_reads_a_users_authentication_status() -> TestResult {
    let fx = Fixture::new()?;
    owner_with_credentials(&fx)?;
    let reply = fx
        .get(&format!("/api/user/{OWNER}/authentication-status"))
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "userId": OWNER,
            "hasPassword": true,
            "hasLocalSignIn": true,
            "enableTwoFactorAuth": false,
            "isTwoFactorAuthRequired": false,
            "backupCodesRemaining": 0,
            "passkeyCount": 1,
            "sessionsWithoutSso": 1,
        })
    );
    fx.get(&format!("/api/user/{NOBODY}/authentication-status"))
        .by_master()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "User not found.");
    Ok(())
}

#[tokio::test]
async fn an_administrator_sets_a_password_of_at_least_eight_characters() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!("/api/user/{MEMBER}/set-password");
    for short in [json!({}), json!({ "password": "1234567" })] {
        fx.post(&uri)
            .by_master()
            .json(short)
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                "Password must be at least 8 characters.",
            );
    }
    fx.post(&format!("/api/user/{NOBODY}/set-password"))
        .by_master()
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "User not found.");

    let mut without = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    without.has_local_sign_in = false;
    fx.store.insert_user(without);
    let reply = fx
        .post(&uri)
        .by_master()
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "userId": MEMBER, "passwordUpdated": true })
    );

    let saved = user(&fx, MEMBER).await?;
    assert!(saved.has_local_sign_in);
    let hash = saved.password_hash.unwrap_or_default();
    assert!(verify_password(
        PASSWORD,
        &hash,
        saved.password_salt.as_deref(),
        &fx.state.config.encryption_secret
    )?);
    assert!(!verify_password(
        "another password",
        &hash,
        saved.password_salt.as_deref(),
        &fx.state.config.encryption_secret
    )?);
    Ok(())
}

#[tokio::test]
async fn an_administrator_gets_a_reset_or_set_password_link_for_a_user() -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .post(&format!("/api/user/{MEMBER}/send-password-reset-link"))
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "userId": MEMBER, "email": "member@acme.test", "sent": true })
    );

    let reply = fx
        .post(&format!("/api/user/{MEMBER}/set-password-link"))
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let link = reply.json["setPasswordLink"].as_str().unwrap_or_default();
    let token = link
        .strip_prefix("https://oneuptime.local/accounts/reset-password/")
        .unwrap_or_default();
    assert!(uuid::Uuid::parse_str(token).is_ok(), "{link}");

    for uri in [
        format!("/api/user/{NOBODY}/send-password-reset-link"),
        format!("/api/user/{NOBODY}/set-password-link"),
    ] {
        fx.post(&uri)
            .by_master()
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "User not found.");
    }
    Ok(())
}

#[tokio::test]
async fn an_administrator_requires_resets_and_clears_a_users_sign_in() -> TestResult {
    let fx = Fixture::new()?;
    owner_with_credentials(&fx)?;
    let mut owner = user(&fx, OWNER).await?;
    owner.enable_two_factor_auth = true;
    owner.backup_code_hashes = vec!["h".to_string()];
    owner.backup_codes_generated_at_ms = Some(1);
    fx.store.insert_user(owner);

    let uri = format!("/api/user/{OWNER}/set-two-factor-auth-required");
    fx.post(&uri)
        .by_master()
        .json(json!({ "required": "yes" }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "required boolean is required.");
    for (body, required) in [
        (json!({ "required": true }), true),
        (json!({ "isTwoFactorAuthRequired": false }), false),
    ] {
        let reply = fx.post(&uri).by_master().json(body).send().await?;
        assert_eq!(
            reply.json,
            json!({ "userId": OWNER, "isTwoFactorAuthRequired": required })
        );
        assert_eq!(
            user(&fx, OWNER).await?.is_two_factor_auth_required,
            required
        );
    }

    let reply = fx
        .post(&format!("/api/user/{OWNER}/reset-two-factor-auth"))
        .by_master()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "userId": OWNER, "twoFactorReset": true })
    );
    let reset = user(&fx, OWNER).await?;
    assert!(!reset.enable_two_factor_auth && !reset.totp_verified);
    assert_eq!(reset.totp_secret, None);
    assert!(reset.backup_code_hashes.is_empty() && reset.webauthn_credentials.is_empty());
    assert_eq!(reset.backup_codes_generated_at_ms, None);
    assert!(
        reset.password_hash.is_some(),
        "a 2FA reset keeps the password"
    );

    owner_with_credentials(&fx)?;
    let reply = fx
        .post(&format!("/api/user/{OWNER}/clear-local-sign-in"))
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.json, json!({ "userId": OWNER, "cleared": true }));
    let cleared = user(&fx, OWNER).await?;
    assert!(!cleared.has_local_sign_in && !cleared.enable_two_factor_auth);
    assert_eq!(
        (
            cleared.password_hash,
            cleared.password_salt,
            cleared.totp_secret
        ),
        (None, None, None)
    );
    assert!(cleared.webauthn_credentials.is_empty());

    for uri in [
        format!("/api/user/{NOBODY}/set-two-factor-auth-required"),
        format!("/api/user/{NOBODY}/reset-two-factor-auth"),
        format!("/api/user/{NOBODY}/clear-local-sign-in"),
    ] {
        fx.post(&uri)
            .by_master()
            .json(json!({ "required": true }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "User not found.");
    }
    Ok(())
}

#[tokio::test]
async fn a_valid_totp_code_turns_two_factor_authentication_on() -> TestResult {
    let fx = Fixture::new()?;
    let uri = "/api/user-totp-auth/validate";
    fx.post(uri)
        .by_member()
        .json(json!({}))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "TOTP code is required.");
    fx.post(uri)
        .by_member()
        .json(json!({ "code": "123456" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "No TOTP authenticator is configured.",
        );

    let mut broken = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    broken.totp_secret = Some("not base32!".to_string());
    fx.store.insert_user(broken);
    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({ "code": "123456" }))
        .send()
        .await?;
    // An unreadable secret verifies no code, as Node's TotpAuth.verifyToken decides.
    reply.assert_error(StatusCode::BAD_REQUEST, "Invalid TOTP code.");

    let secret = generate_totp_secret();
    let mut enrolling = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    enrolling.totp_secret = Some(secret.clone());
    fx.store.insert_user(enrolling);
    fx.post(uri)
        .by_member()
        .json(json!({ "code": "abcdef" }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid TOTP code.");
    assert!(!user(&fx, MEMBER).await?.enable_two_factor_auth);

    let reply = fx
        .post(uri)
        .by_member()
        .json(json!({ "code": totp_now(&fx, &secret)? }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "verified": true }));
    let enrolled = user(&fx, MEMBER).await?;
    assert!(enrolled.totp_verified && enrolled.enable_two_factor_auth);
    Ok(())
}

/// Backup codes are shown once, never cached, and only their hashes kept.
#[tokio::test]
async fn backup_codes_are_shown_once_and_stored_hashed() -> TestResult {
    let fx = Fixture::new()?;
    let status = fx
        .get("/api/user-two-factor-backup-code/status")
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        status.json,
        json!({ "hasBackupCodes": false, "remainingCount": 0, "generatedAtMs": null })
    );

    let reply = fx
        .post("/api/user-two-factor-backup-code/generate")
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.json["count"], 10);
    let codes: Vec<String> = reply.json["backupCodes"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(codes.len(), 10);

    let saved = user(&fx, OWNER).await?;
    assert_eq!(saved.backup_code_hashes.len(), 10);
    assert!(codes.iter().all(|c| !saved.backup_code_hashes.contains(c)));
    assert_eq!(saved.backup_codes_generated_at_ms, Some(fx.now_ms()));

    let status = fx
        .get("/api/user-two-factor-backup-code/status")
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        status.json,
        json!({ "hasBackupCodes": true, "remainingCount": 10, "generatedAtMs": fx.now_ms() })
    );

    fx.post("/api/user-two-factor-backup-code/generate")
        .through_read_only_mcp()
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.",
        );
    Ok(())
}

#[tokio::test]
async fn a_passkey_registers_only_against_the_challenge_issued_for_it() -> TestResult {
    let fx = Fixture::new()?;
    let options = fx
        .post("/api/user-webauthn/generate-registration-options")
        .by_owner()
        .send()
        .await?;
    options.assert_ok();
    assert_eq!(
        options.json["rp"],
        json!({ "name": "OneUptime", "id": "oneuptime.local" })
    );
    assert_eq!(
        options.json["user"],
        json!({ "id": OWNER, "name": "owner@acme.test", "displayName": "Olive Owner" })
    );
    let challenge = options.json["challenge"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    let verify = |body: serde_json::Value| {
        fx.post("/api/user-webauthn/verify-registration")
            .by_owner()
            .json(body)
            .send()
    };
    verify(json!({ "credentialId": "key" }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "challenge is required.");
    verify(json!({ "challenge": challenge, "credentialId": " " }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "credentialId is required.");
    verify(json!({ "challenge": "another", "credentialId": "key" }))
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "WebAuthn registration challenge mismatch or expired.",
        );

    let reply = verify(json!({ "challenge": challenge, "credentialId": "key-1" })).await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "verified": true, "credentialId": "key-1" })
    );
    let saved = user(&fx, OWNER).await?;
    assert_eq!(
        saved.webauthn_credentials,
        vec![UserWebAuthnCredential {
            id: "key-1".to_string(),
            name: "Security Key".to_string(),
            created_at_ms: fx.now_ms(),
        }]
    );
    assert!(saved.enable_two_factor_auth);
    assert_eq!(saved.pending_webauthn_challenge, None);

    // The challenge is spent: replaying it registers nothing.
    verify(json!({ "challenge": challenge, "credentialId": "key-2", "name": "Phone" }))
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "WebAuthn registration challenge mismatch or expired.",
        );
    Ok(())
}

#[tokio::test]
async fn routine_emails_are_reduced_for_the_caller() -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .post("/api/user-notification-setting/reduce-routine-emails")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "reduced": true }));
    assert!(user(&fx, MEMBER).await?.reduce_routine_emails);
    assert!(!user(&fx, OWNER).await?.reduce_routine_emails);
    Ok(())
}

/// The instance's master API key may read which projects somebody is in, as
/// in Node, but changes nobody's sign-in: a static key that could set a
/// password or take somebody off a project would be a headless account
/// takeover, so it is answered as a request with no access token.
#[tokio::test]
async fn the_master_api_key_reads_memberships_but_takes_over_no_account() -> TestResult {
    let fx = Fixture::new()?;
    let reply = fx
        .post(&format!("/api/user/{MEMBER}/projects"))
        .with_master_api_key()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["projects"][0]["id"], PROJECT);

    let refused = "Unauthorized: Access token is required.";
    for (uri, body) in [
        (
            format!("/api/user/{MEMBER}/set-password"),
            json!({ "password": PASSWORD }),
        ),
        (format!("/api/user/{MEMBER}/set-password-link"), json!({})),
        (
            format!("/api/user/{MEMBER}/send-password-reset-link"),
            json!({}),
        ),
        (
            format!("/api/user/{MEMBER}/remove-from-project"),
            json!({ "projectId": PROJECT }),
        ),
        (
            format!("/api/user/{MEMBER}/reset-two-factor-auth"),
            json!({}),
        ),
        (format!("/api/user/{MEMBER}/clear-local-sign-in"), json!({})),
        (
            format!("/api/user/{MEMBER}/set-two-factor-auth-required"),
            json!({ "required": false }),
        ),
    ] {
        fx.post(&uri)
            .with_master_api_key()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::UNAUTHORIZED, refused);
    }
    fx.get(&format!("/api/user/{MEMBER}/authentication-status"))
        .with_master_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, refused);
    fx.put(&format!("/api/project/{PROJECT}/extend-trial"))
        .with_master_api_key()
        .json(json!({ "days": 7 }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, refused);
    assert!(fx.store.is_active_project_member(PROJECT, MEMBER).await?);
    assert_eq!(user(&fx, MEMBER).await?.password_hash, None);
    Ok(())
}
