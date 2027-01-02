//! The signed-in person's own account (sign-in management, two-factor state,
//! profile), the master administrator's account tools, and the second
//! factors: TOTP, backup codes and passkeys. Confirm it's you is in
//! `reauthentication`.

use crate::support::*;
use axum::http::StatusCode;
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::{
    AccountMailError, AccountMailKind, AccountSecurityEvent, AccountSecurityMail,
    InMemoryAccountMailer, UndeliveredAccountMailer,
};
use ou_auth::authenticator_codes::USED_CODE_MESSAGE;
use ou_auth::crypto_tokens::{generate_totp_code, generate_totp_secret, hash_backup_code};
use ou_auth::request_origin::RequestOriginEmailVars;
use ou_auth::HttpProtocol;
use ou_base_api::UserSessionClaims;
use ou_crypto::{generate_password_salt, hash_password, legacy_hash_bare, verify_password};
use ou_domain_core::users::{
    CLEAR_LOCAL_SIGN_IN_CONFIRMATION_NOT_BOOLEAN_MESSAGE,
    CLEAR_MASTER_ADMIN_CONFIRMATION_REQUIRED_MESSAGE, CLEAR_OWN_LOCAL_SIGN_IN_MESSAGE,
    MASTER_ADMIN_TWO_FACTOR_STAYS_REQUIRED_MESSAGE, PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE,
    SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE, SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE,
    SSO_MANAGED_SIGN_IN_MESSAGE,
};
use ou_domain_core::{
    CoreDomainConfig, ProjectRecord, UserRecord, UserTotpAuthenticator, UserWebAuthnCredential,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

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
    owner.totp_authenticators = vec![authenticator(&secret, true)];
    owner.webauthn_credentials = vec![UserWebAuthnCredential {
        id: "0f000000-0000-4000-8000-0000000000b2".to_string(),
        name: "Laptop".to_string(),
        created_at_ms: 1,
        credential_id: "cGFzc2tleS0x".to_string(),
        public_key: String::new(),
        counter: 0,
        is_passkey: Some(true),
        transports: Vec::new(),
        is_verified: true,
    }];
    fx.store.insert_user(owner);
    Ok(secret)
}

/// An authenticator app showing codes of `secret`.
fn authenticator(secret: &str, is_verified: bool) -> UserTotpAuthenticator {
    UserTotpAuthenticator {
        id: "0f000000-0000-4000-8000-000000000001".to_string(),
        name: "Phone".to_string(),
        secret: secret.to_string(),
        is_verified,
    }
}

fn totp_now(fx: &Fixture, secret: &str) -> Res<String> {
    let seconds = u64::try_from(fx.now_ms() / 1_000)?;
    Ok(generate_totp_code(secret, seconds)?)
}

async fn two_factor_status(fx: &Fixture, token: String) -> Res<serde_json::Value> {
    let reply = fx
        .get("/api/user/two-factor-auth-status")
        .bearer(&token)
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    Ok(reply.json)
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
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(
        reply.json,
        json!({
            "isManagedBySso": false,
            "ssoProviderNames": [],
            "localSignInProjectNames": [],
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
    assert_eq!(
        two_factor_status(&fx, fx.owner.clone()).await?,
        json!({ "status": "NotEnabled", "verifiedMethodCount": 0 })
    );
    assert_eq!(
        two_factor_status(&fx, fx.master.clone()).await?,
        json!({ "status": "NotEnabled", "verifiedMethodCount": 0 })
    );

    let mut marked = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    marked.is_two_factor_auth_required = true;
    fx.store.insert_user(marked);
    assert_eq!(
        two_factor_status(&fx, fx.owner.clone()).await?,
        json!({ "status": "EnabledPendingSetup", "verifiedMethodCount": 0 })
    );

    let mut enabled = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    enabled.enable_two_factor_auth = true;
    enabled.totp_authenticators = vec![authenticator("JBSWY3DPEHPK3PXP", true)];
    enabled.backup_code_hashes = vec!["h1".to_string(), "h2".to_string()];
    fx.store.insert_user(enabled);
    assert_eq!(
        two_factor_status(&fx, fx.member.clone()).await?,
        json!({ "status": "EnabledConfigured", "verifiedMethodCount": 1 })
    );

    let strict = Fixture::new()?;
    strict.require_two_factor_of_master_admins().await?;
    assert_eq!(
        two_factor_status(&strict, strict.master.clone()).await?,
        json!({ "status": "EnabledPendingSetup", "verifiedMethodCount": 0 })
    );
    assert_eq!(
        two_factor_status(&strict, strict.owner.clone()).await?,
        json!({ "status": "NotEnabled", "verifiedMethodCount": 0 })
    );
    Ok(())
}

#[tokio::test]
async fn a_profile_update_changes_only_what_it_names() -> TestResult {
    let fx = Fixture::new()?;
    // Master admin only.
    fx.post("/api/user/bulk-update-profiles")
        .by_owner()
        .json(json!({ "csvText": "email,name\nowner@acme.test,Olivia\n" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Unauthorized: Only master admins can perform this action.",
        );

    let reply = fx
        .post("/api/user/bulk-update-profiles")
        .by_master()
        .json(json!({
            "csvText": "email,name,timezone,companyName\nowner@acme.test,  ,Europe/Oslo,Acme\nunknown@acme.test,Nobody,UTC,None\n"
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "updatedCount": 1,
            "createdCount": 0,
            "skippedCount": 1,
            "failed": [],
        })
    );

    let reply = fx
        .post("/api/user/bulk-update-profiles")
        .by_master()
        .json(json!({
            "csvText": "email,name\nowner@acme.test,Olivia\nnewperson@acme.test,New Person\n",
            "createMissingUsers": true,
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["updatedCount"], 1);
    assert_eq!(reply.json["createdCount"], 1);
    assert_eq!(reply.json["failed"], json!([]));

    let saved = user(&fx, OWNER).await?;
    assert_eq!(
        (saved.name.as_str(), saved.timezone.as_deref()),
        ("Olivia", Some("Europe/Oslo"))
    );
    let imported = fx
        .store
        .find_user_by_email("newperson@acme.test")
        .await?
        .ok_or("imported user missing")?;
    assert!(
        !imported.is_email_verified,
        "billing-enabled cloud bulk profile import should leave created users unverified"
    );
    drop(fx);

    let self_hosted = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let reply = self_hosted
        .post("/api/user/bulk-update-profiles")
        .by_master()
        .json(json!({
            "csvText": "email,name\nselfhosted-import@acme.test,Self Hosted\n",
            "createMissingUsers": true,
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["createdCount"], 1);
    assert_eq!(reply.json["failed"], json!([]));
    let self_hosted_imported = self_hosted
        .store
        .find_user_by_email("selfhosted-import@acme.test")
        .await?
        .ok_or("self-hosted imported user missing")?;
    assert!(
        self_hosted_imported.is_email_verified,
        "self-hosted bulk profile import should mark created users verified"
    );
    Ok(())
}

#[tokio::test]
async fn a_profile_picture_is_shown_to_those_who_know_the_person() -> TestResult {
    let fx = Fixture::new()?;
    let mut with_jpeg = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    with_jpeg.profile_picture_bytes = Some(vec![0xff, 0xd8, 0xff]);
    with_jpeg.profile_picture_mime = Some("image/jpeg".to_string());
    fx.store.insert_user(with_jpeg);
    let uri = format!("/api/user/profile-picture/{OWNER}");
    let is_blank = |reply: &Reply| {
        reply.assert_ok();
        assert_eq!(
            reply.header("cache-control"),
            Some("no-store, no-cache, must-revalidate")
        );
        let is_blank = reply.header("content-type") == Some("image/svg+xml");
        assert_eq!(is_blank, reply.bytes.starts_with(b"<?xml"));
        is_blank
    };

    // Themselves, a colleague and a master admin.
    for reply in [
        fx.get(&uri).by_owner().send().await?,
        fx.get(&uri).by_member().send().await?,
        fx.get(&uri).by_master().send().await?,
    ] {
        assert!(!is_blank(&reply));
        assert_eq!(reply.bytes.as_ref(), &[0xff, 0xd8, 0xff]);
        assert_eq!(reply.header("content-type"), Some("image/jpeg"));
        assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    }
    // Nobody who is not signed in, or who shares no project with them.
    assert!(is_blank(&fx.get(&uri).send().await?));
    assert!(is_blank(&fx.get(&uri).by_outsider().send().await?));
    // Nor a project they are only invited to.
    let mut invited = membership(
        "0e000000-0000-4000-8000-0000000000f1",
        OWNERS_TEAM,
        OUTSIDER,
        "outsider@elsewhere.test",
    );
    invited.has_accepted_invitation = false;
    fx.store.insert_team_member(invited);
    let mut stranger = UserRecord::new(OUTSIDER, "outsider@elsewhere.test", "Otto");
    stranger.profile_picture_bytes = Some(vec![0x89, b'P']);
    fx.store.insert_user(stranger);
    let uri = format!("/api/user/profile-picture/{OUTSIDER}");
    assert!(is_blank(&fx.get(&uri).by_owner().send().await?));
    let own = fx.get(&uri).by_outsider().send().await?;
    assert!(!is_blank(&own));
    assert_eq!(own.header("content-type"), Some("image/png"));

    // A stored type that is no header value is never written into one, and a file that is no
    // picture is downloaded, not shown.
    let mut forged = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    forged.profile_picture_bytes = Some(vec![1]);
    for stored in ["image/png\r\nset-cookie: a=b", "text/html"] {
        forged.profile_picture_mime = Some(stored.to_string());
        fx.store.insert_user(forged.clone());
        let reply = fx
            .get(&format!("/api/user/profile-picture/{MEMBER}"))
            .by_member()
            .send()
            .await?;
        assert_eq!(
            reply.header("content-type"),
            Some("application/octet-stream")
        );
        assert_eq!(reply.header("set-cookie"), None);
        assert!(reply
            .header("content-disposition")
            .unwrap_or_default()
            .starts_with("attachment"));
    }
    for id in [MASTER, NOBODY, "not-a-user"] {
        let reply = fx
            .get(&format!("/api/user/profile-picture/{id}"))
            .by_master()
            .send()
            .await?;
        assert!(is_blank(&reply), "{id}");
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
    assert_eq!(reply.json["count"], 1);
    assert_eq!(reply.json["skip"], 0);
    assert_eq!(reply.json["limit"], 10);
    assert_eq!(reply.json["data"][0]["projectId"], PROJECT);
    assert_eq!(reply.json["data"][0]["project"]["_id"], PROJECT);
    assert_eq!(reply.json["data"][0]["project"]["name"], "Acme Prod");
    assert_eq!(reply.json["data"][0]["hasAcceptedInvitation"], true);
    assert!(reply.json["data"][0]["teamMemberIds"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));
    assert_eq!(reply.json["data"][0]["pendingTeamCount"], 0);

    let reply = fx
        .post(&format!("/api/user/{OUTSIDER}/projects"))
        .by_master()
        .send()
        .await?;
    assert_eq!(reply.json["data"], json!([]));
    assert_eq!(reply.json["count"], 0);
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
            "Invalid ID format: \"nope\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        );

    let reply = fx
        .post(&uri)
        .by_master()
        .json(json!({ "projectId": PROJECT }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "numberOfMembershipsDeleted": 1 }));
    assert!(!fx.store.is_active_project_member(PROJECT, MEMBER).await?);

    let again = fx
        .post(&uri)
        .by_master()
        .json(json!({ "projectId": PROJECT }))
        .send()
        .await?;
    assert_eq!(again.json["numberOfMembershipsDeleted"], 0);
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
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(
        reply.json,
        json!({
            "hasPassword": true,
            "isEmailVerified": false,
            "isTwoFactorAuthEnabled": false,
            "twoFactorAuthStatus": "NotEnabled",
            "verifiedTwoFactorAuthMethodCount": 2,
            "unusedTwoFactorBackupCodeCount": 0,
            "hasPendingPasswordResetLink": false,
            "isMasterAdmin": false,
            "signInManagedBy": null,
        })
    );
    fx.get(&format!("/api/user/{NOBODY}/authentication-status"))
        .by_master()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "User not found.");

    // Server-wide SSO uses PascalCase "Server", and isTwoFactorAuthEnabled reflects
    // user.enable_two_factor_auth independently of admin-required twoFactorAuthStatus.
    let mut cfg = fx.store.get_global_config().await?;
    cfg.require_sso_for_login = true;
    fx.store.set_global_config(cfg).await?;
    let mut u = user(&fx, OWNER).await?;
    u.enable_two_factor_auth = false;
    u.is_two_factor_auth_required = true;
    fx.store.upsert_user(u).await?;
    let reply = fx
        .get(&format!("/api/user/{OWNER}/authentication-status"))
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["signInManagedBy"], json!("Server"));
    assert_eq!(reply.json["isTwoFactorAuthEnabled"], json!(false));
    assert_eq!(
        reply.json["twoFactorAuthStatus"],
        json!("EnabledConfigured")
    );
    Ok(())
}

#[tokio::test]
async fn an_administrator_sets_only_a_password_its_owner_could_choose() -> TestResult {
    let fx = Fixture::new()?;
    let uri = format!("/api/user/{MEMBER}/set-password");
    for not_text in [json!({}), json!({ "password": 12345678 })] {
        fx.post(&uri)
            .by_master()
            .json(not_text)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Password is required");
    }
    fx.confirm_master().await?;
    for (weak, refusal) in [
        ("Tr0ub4dor&3", "Password must be at least 15 characters."),
        (
            "password-123456789",
            "Choose a less predictable password. Try a few unrelated words.",
        ),
    ] {
        fx.post(&uri)
            .by_master()
            .json(json!({ "password": weak }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, refusal);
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
    assert_eq!(reply.json, json!({}));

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

/// A master admin emails somebody the link `/forgot-password` sends (Node's
/// `UserService.sendPasswordResetLink`): to reset their password, for a day,
/// or - with no password yet - to set their first, for a week, on this
/// server's own address. The server keeps only the token's hash, as the
/// reset page reads it, and answers where the link went.
#[tokio::test]
async fn an_administrator_emails_a_user_a_link_to_choose_their_password() -> TestResult {
    let mailer = Arc::new(InMemoryAccountMailer::new());
    let outbox = Arc::clone(&mailer);
    let fx = Fixture::build(
        CoreDomainConfig {
            host: "status.acme.example:8443".to_string(),
            http_protocol: HttpProtocol::Https,
            ..CoreDomainConfig::default()
        },
        |state| state.account_mailer = mailer,
    )?;
    let uri = format!("/api/user/{MEMBER}/send-password-reset-link");
    let day = 24 * 60 * 60 * 1000;
    let mut member = user(&fx, MEMBER).await?;
    member.password_hash = Some("a-hash".to_string());
    fx.store.insert_user(member);
    for (page, kind, subject, days, next_verified) in [
        (
            "reset-password",
            AccountMailKind::ForgotPassword,
            "Password Reset Request for OneUptime",
            1,
            false,
        ),
        (
            "set-password",
            AccountMailKind::SetPassword,
            "Set Your Password for OneUptime",
            7,
            true,
        ),
        (
            "set-password",
            AccountMailKind::SetPasswordForExistingAccount,
            "Set Your Password for OneUptime",
            7,
            true,
        ),
    ] {
        let reply = fx.post(&uri).by_master().send().await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "email": "member@acme.test" }));
        let mail = outbox.sent().pop().ok_or("no email")?;
        assert_eq!(
            (mail.kind, mail.to.as_str(), mail.subject.as_str()),
            (kind, "member@acme.test", subject)
        );
        let link = mail.link.unwrap_or_default();
        let prefix = format!("https://status.acme.example:8443/accounts/{page}/");
        let token = link.strip_prefix(&prefix).ok_or(link.clone())?;
        uuid::Uuid::parse_str(token)?;
        let saved = user(&fx, MEMBER).await?;
        assert_eq!(
            saved.reset_password_token_hash,
            Some(hash_link_token(token, &fx.state.config.encryption_secret))
        );
        assert_eq!(
            saved.reset_password_expires_at_ms,
            Some(START_MS as i64 + days * day)
        );
        // Next: first a newly created account without a password, then an existing verified
        // account (such as Google sign-in or cleared sign-in settings) without a password.
        let mut without = saved;
        without.password_hash = Some(String::new());
        without.is_email_verified = next_verified;
        without.sessions_without_sso = 0;
        fx.store.insert_user(without);
        fx.store.end_user_sessions_without_sso(MEMBER).await?;
    }
    assert_eq!(outbox.sent().len(), 3);

    fx.store
        .insert_user(UserRecord::new(MEMBER, " ", "Milo Member"));
    fx.post(&uri).by_master().send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "This user has no email address, so a password link cannot be sent to them.",
    );
    assert_eq!(outbox.sent().len(), 3);
    Ok(())
}

#[tokio::test]
async fn an_administrator_gets_a_reset_or_set_password_link_for_a_user() -> TestResult {
    let fx = Fixture::new()?;
    fx.confirm_master().await?;
    let reply = fx
        .post(&format!("/api/user/{MEMBER}/send-password-reset-link"))
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "email": "member@acme.test" }));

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

/// The link a master admin copies for somebody with no password yet is on
/// this server's own address, opens the page that sets a first password,
/// and works for seven days; the server keeps only its token's hash (Node's
/// `UserService.getSetPasswordLink`). An account with a password, or with
/// no address, has none.
#[tokio::test]
async fn a_set_password_link_is_on_the_servers_own_address_and_kept_as_a_hash() -> TestResult {
    let fx = Fixture::build(
        CoreDomainConfig {
            host: "status.acme.example:8443".to_string(),
            http_protocol: HttpProtocol::Https,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    fx.confirm_master().await?;
    let uri = format!("/api/user/{MEMBER}/set-password-link");
    let reply = fx.post(&uri).by_master().send().await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let link = reply.json["link"].as_str().ok_or("no link")?;
    let token = link
        .strip_prefix("https://status.acme.example:8443/accounts/set-password/")
        .ok_or(link.to_string())?;
    uuid::Uuid::parse_str(token)?;
    assert_eq!(reply.json["email"], "member@acme.test");
    let saved = user(&fx, MEMBER).await?;
    assert_eq!(
        saved.reset_password_token_hash,
        Some(legacy_hash_bare(token, &fx.state.config.encryption_secret))
    );
    let week = 7 * 24 * 60 * 60 * 1000;
    assert_eq!(
        saved.reset_password_expires_at_ms,
        Some(START_MS as i64 + week)
    );

    let mut with_password = saved;
    with_password.password_hash = Some("a-hash".to_string());
    fx.store.insert_user(with_password);
    fx.post(&uri).by_master().send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE,
    );
    fx.store
        .insert_user(UserRecord::new(MEMBER, " ", "Milo Member"));
    fx.post(&uri).by_master().send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "This user has no email address, so a password link cannot be made for them.",
    );
    Ok(())
}

/// A master admin's change to how somebody signs in waits until their own
/// session confirmed it's them (Node's
/// `MasterAdminAuthorization.assertSessionConfirmed`): setting a password,
/// making a set-password link, no longer requiring two-factor
/// authentication, resetting it and clearing somebody's sign-in. Requiring
/// it takes nothing away, and asks nothing.
#[tokio::test]
async fn a_master_admins_change_to_a_sign_in_waits_until_they_confirm_its_them() -> TestResult {
    let fx = Fixture::new()?;
    let changes = [
        ("set-password-link", json!({})),
        ("set-password", json!({ "password": PASSWORD })),
        (
            "set-two-factor-auth-required",
            json!({ "isRequired": false }),
        ),
        ("reset-two-factor-auth", json!({})),
        (
            "clear-local-sign-in",
            json!({ "isMasterAdminConfirmed": false }),
        ),
    ];
    let required = "Confirm it's you before you make this change, then try again.";
    for (change, body) in &changes {
        let reply = fx
            .post(&format!("/api/user/{MEMBER}/{change}"))
            .by_master()
            .json(body.clone())
            .send()
            .await?;
        reply.assert_error(StatusCode::BAD_REQUEST, required);
        assert_eq!(
            (
                &reply.json["refusalCode"],
                &reply.json["reauthenticationPurpose"]
            ),
            (&json!("reauthentication_required"), &json!("AdminChange")),
            "{change}"
        );
    }
    fx.post(&format!("/api/user/{MEMBER}/set-two-factor-auth-required"))
        .by_master()
        .json(json!({ "isRequired": true }))
        .send()
        .await?
        .assert_ok();
    assert!(user(&fx, MEMBER).await?.enable_two_factor_auth);
    let sessionless = fx.resolver.sign_user_jwt(&UserSessionClaims {
        user_id: MASTER.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;
    fx.post(&format!("/api/user/{MEMBER}/reset-two-factor-auth"))
        .bearer(&sessionless)
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "This change can only be made from a session you signed in to, after you confirm it's you. An API key cannot make it.",
        );
    fx.post(&format!("/api/user/{MEMBER}/clear-local-sign-in"))
        .by_master()
        .json(json!({ "isMasterAdminConfirmed": "yes" }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            CLEAR_LOCAL_SIGN_IN_CONFIRMATION_NOT_BOOLEAN_MESSAGE,
        );

    fx.confirm_master().await?;
    for (change, body) in changes {
        fx.post(&format!("/api/user/{MEMBER}/{change}"))
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_ok();
    }

    // Two-factor authentication the server requires of a master admin stays required.
    let strict = Fixture::new()?;
    strict.require_two_factor_of_master_admins().await?;
    strict.confirm_master().await?;
    strict
        .post(&format!("/api/user/{MASTER}/set-two-factor-auth-required"))
        .by_master()
        .json(json!({ "isRequired": false }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            MASTER_ADMIN_TWO_FACTOR_STAYS_REQUIRED_MESSAGE,
        );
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
    for not_a_boolean in [json!({ "isRequired": "yes" }), json!({ "required": true })] {
        fx.post(&uri)
            .by_master()
            .json(not_a_boolean)
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                "isRequired is required and must be a boolean.",
            );
    }
    fx.confirm_master().await?;
    for required in [false, true] {
        let reply = fx
            .post(&uri)
            .by_master()
            .json(json!({ "isRequired": required }))
            .send()
            .await?;
        assert_eq!((reply.status, reply.json), (StatusCode::OK, json!({})));
        assert_eq!(user(&fx, OWNER).await?.enable_two_factor_auth, required);
    }

    let reply = fx
        .post(&format!("/api/user/{OWNER}/reset-two-factor-auth"))
        .by_master()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    let reset = user(&fx, OWNER).await?;
    // Node keeps enableTwoFactorAuth unchanged while clearing all 2FA credentials.
    assert!(reset.enable_two_factor_auth && reset.totp_authenticators.is_empty());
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
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "cleared": {
                "hasPassword": true,
                "hasPasswordResetLink": false,
                "isTwoFactorAuthEnabled": false,
                "authenticatorAppCount": 1,
                "passkeyAndSecurityKeyCount": 1,
                "backupCodeCount": 0,
            },
            "sessionsEnded": 1,
        })
    );
    // A master admin cannot clear their own local sign-in.
    fx.post(&format!("/api/user/{MASTER}/clear-local-sign-in"))
        .by_master()
        .json(json!({ "isMasterAdminConfirmed": true }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, CLEAR_OWN_LOCAL_SIGN_IN_MESSAGE);
    // Clearing another master admin requires explicit confirmation.
    let mut second_admin = UserRecord::new(MEMBER, "member@acme.test", "Milo Master");
    second_admin.is_master_admin = true;
    fx.store.insert_user(second_admin);
    fx.post(&format!("/api/user/{MEMBER}/clear-local-sign-in"))
        .by_master()
        .json(json!({ "isMasterAdminConfirmed": false }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            CLEAR_MASTER_ADMIN_CONFIRMATION_REQUIRED_MESSAGE,
        );
    fx.post(&format!("/api/user/{MEMBER}/clear-local-sign-in"))
        .by_master()
        .json(json!({ "isMasterAdminConfirmed": true }))
        .send()
        .await?
        .assert_ok();
    let cleared = user(&fx, OWNER).await?;
    assert!(!cleared.has_local_sign_in && !cleared.enable_two_factor_auth);
    assert_eq!((cleared.password_hash, cleared.password_salt), (None, None));
    assert!(cleared.totp_authenticators.is_empty() && cleared.webauthn_credentials.is_empty());

    for uri in [
        format!("/api/user/{NOBODY}/set-two-factor-auth-required"),
        format!("/api/user/{NOBODY}/reset-two-factor-auth"),
        format!("/api/user/{NOBODY}/clear-local-sign-in"),
    ] {
        fx.post(&uri)
            .by_master()
            .json(json!({ "isRequired": true }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "User not found.");
    }
    Ok(())
}

const VALIDATE_TOTP: &str = "/api/user-totp-auth/validate";
/// The ID of the authenticator app `authenticator` makes.
const APP: &str = "0f000000-0000-4000-8000-000000000001";
const MASTERS_APP: &str = "0f000000-0000-4000-8000-000000000002";

/// `who` with a password and an authenticator app being set up, showing
/// codes of `secret`.
fn setting_up_an_app(fx: &Fixture, who: UserRecord, secret: &str) -> Res<()> {
    setting_up_an_app_with_id(fx, who, secret, APP)
}

/// `setting_up_an_app`, the app's row being `id`: no two people's apps
/// share a row.
fn setting_up_an_app_with_id(fx: &Fixture, who: UserRecord, secret: &str, id: &str) -> Res<()> {
    let salt = generate_password_salt();
    let mut who = who;
    who.password_hash = Some(hash_password(
        PASSWORD,
        &salt,
        &fx.state.config.encryption_secret,
    )?);
    who.password_salt = Some(salt);
    who.totp_authenticators = vec![UserTotpAuthenticator {
        id: id.to_string(),
        ..authenticator(secret, false)
    }];
    fx.store.insert_user(who);
    Ok(())
}

fn milo() -> UserRecord {
    UserRecord::new(MEMBER, "member@acme.test", "Milo Member")
}

/// Node's `UserTotpAuthAPI` validate: the code of the app its `id` names,
/// from its owner's session once it confirmed it's them, verifies the app,
/// and mints backup codes when the account has none.
#[tokio::test]
async fn a_code_verifies_the_app_it_names_once_its_owner_confirmed_its_them() -> TestResult {
    let fx = Fixture::new()?;
    let secret = generate_totp_secret();
    setting_up_an_app(&fx, milo(), &secret)?;
    let validate = |body: serde_json::Value| fx.post(VALIDATE_TOTP).by_member().json(body).send();

    for unknown in [json!({}), json!({ "id": NOBODY }), json!({ "id": 7 })] {
        validate(unknown)
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "TOTP auth not found");
    }
    for stranger in [
        fx.post(VALIDATE_TOTP).by_owner(),
        fx.post(VALIDATE_TOTP).with_api_key().project(PROJECT),
    ] {
        stranger
            .json(json!({ "id": APP, "code": "123456" }))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Two factor auth not found");
    }
    let unconfirmed = validate(json!({ "id": APP, "code": totp_now(&fx, &secret)? })).await?;
    unconfirmed.assert_error(
        StatusCode::BAD_REQUEST,
        "Confirm it's you before you change how you sign in, then try again.",
    );
    assert_eq!(
        (
            &unconfirmed.json["refusalCode"],
            &unconfirmed.json["reauthenticationPurpose"]
        ),
        (&json!("reauthentication_required"), &json!("OwnSignIn"))
    );

    fx.post("/api/user/reauthentication")
        .by_member()
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?
        .assert_ok();
    // A code is text: Node's TotpAuth reads no number, nor nothing.
    let right_as_a_number: u64 = totp_now(&fx, &secret)?.parse()?;
    for wrong in [json!("abcdef"), json!(right_as_a_number), json!(null)] {
        validate(json!({ "id": APP, "code": wrong }))
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Invalid code");
    }
    assert!(!user(&fx, MEMBER).await?.totp_authenticators[0].is_verified);

    let reply =
        validate(json!({ "id": APP.to_uppercase(), "code": totp_now(&fx, &secret)? })).await?;
    reply.assert_ok();
    let shown: Vec<String> = serde_json::from_value(reply.json["backupCodes"].clone())?;
    let saved = user(&fx, MEMBER).await?;
    assert!(saved.totp_authenticators[0].is_verified);
    assert!(!saved.enable_two_factor_auth, "turned on apart, as in Node");
    let secret_key = &fx.state.config.encryption_secret;
    let hashes: Vec<String> = shown
        .iter()
        .map(|code| hash_backup_code(code, MEMBER, secret_key))
        .collect();
    let mut kept = saved.backup_code_hashes.clone();
    let mut hashes = hashes;
    kept.sort_unstable();
    hashes.sort_unstable();
    assert_eq!((shown.len(), &kept), (10, &hashes));
    assert_eq!(saved.backup_codes_generated_at_ms, Some(fx.now_ms()));
    // Shown as Node's formatForDisplay shows them: two groups of five.
    assert!(shown
        .iter()
        .all(|code| code.len() == 11 && code.find('-') == Some(5)));

    // The code is used up. With the next one, an account that has backup codes
    // gets no new ones.
    validate(json!({ "id": APP, "code": totp_now(&fx, &secret)? }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, USED_CODE_MESSAGE);
    fx.advance_ms(30_000);
    let again = validate(json!({ "id": APP, "code": totp_now(&fx, &secret)? })).await?;
    assert_eq!(again.json, json!({ "backupCodes": [] }));
    let mut still = user(&fx, MEMBER).await?.backup_code_hashes;
    still.sort_unstable();
    assert_eq!(still, hashes);

    // An unreadable secret verifies no code, as Node's TotpAuth.verifyToken decides.
    let mut broken = user(&fx, MEMBER).await?;
    broken.totp_authenticators = vec![authenticator("not base32!", false)];
    fx.store.insert_user(broken.clone());
    validate(json!({ "id": APP, "code": "123456" }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid code");
    broken.email = String::new();
    fx.store.insert_user(broken);
    validate(json!({ "id": APP, "code": "123456" }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "User email not found");
    Ok(())
}

/// Backup codes alone are no second step. Those an account has from before its first one were made
/// while the password alone opened it, by whoever knew that: they end as it gets one, and its owner
/// is shown new ones. Another app leaves them alone.
#[tokio::test]
async fn codes_from_before_a_first_app_end_with_it() -> TestResult {
    let fx = Fixture::new()?;
    let secret = generate_totp_secret();
    let mut milo = milo();
    milo.backup_code_hashes = vec!["from before".to_string()];
    milo.backup_codes_total_count = 1;
    setting_up_an_app(&fx, milo, &secret)?;
    fx.post("/api/user/reauthentication")
        .by_member()
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?
        .assert_ok();
    let validate = |id: &str, code: String| {
        let body = json!({ "id": id, "code": code });
        fx.post(VALIDATE_TOTP).by_member().json(body).send()
    };
    let reply = validate(APP, totp_now(&fx, &secret)?).await?;
    reply.assert_ok();
    let shown: Vec<String> = serde_json::from_value(reply.json["backupCodes"].clone())?;
    let secret_key = &fx.state.config.encryption_secret;
    let hashes: BTreeSet<String> = shown
        .iter()
        .map(|code| hash_backup_code(code, MEMBER, secret_key))
        .collect();
    let mut saved = user(&fx, MEMBER).await?;
    let kept = saved.backup_code_hashes.clone();
    assert_eq!((shown.len(), kept.len()), (10, 10));
    assert_eq!(BTreeSet::from_iter(kept.clone()), hashes);

    let (tablet, secret) = (MASTERS_APP, generate_totp_secret());
    saved.totp_authenticators.push(UserTotpAuthenticator {
        id: tablet.to_string(),
        ..authenticator(&secret, false)
    });
    fx.store.insert_user(saved);
    let reply = validate(tablet, totp_now(&fx, &secret)?).await?;
    assert_eq!(reply.json, json!({ "backupCodes": [] }));
    let still = user(&fx, MEMBER).await?;
    assert!(still.totp_authenticators.iter().all(|app| app.is_verified));
    assert_eq!(still.backup_code_hashes, kept);
    Ok(())
}

/// Where single sign-on manages a person's sign-in, their identity provider
/// keeps their second step, so no app of theirs is set up here (Node's
/// `SsoManagedSignIn.assertMayChangeLocalSignIn`), whatever their session
/// confirmed.
#[tokio::test]
async fn no_app_is_set_up_where_single_sign_on_manages_sign_in() -> TestResult {
    let fx = Fixture::new()?;
    setting_up_an_app(&fx, milo(), &generate_totp_secret())?;
    let mut mara = UserRecord::new(MASTER, "master@oneuptime.test", "Mara Master");
    mara.is_master_admin = true;
    setting_up_an_app_with_id(&fx, mara, &generate_totp_secret(), MASTERS_APP)?;
    let body = json!({ "id": APP, "code": "123456" });
    let required = "Confirm it's you before you change how you sign in, then try again.";

    let mut sso = ProjectRecord::new(PROJECT, "Acme Prod");
    sso.require_sso_for_login = true;
    sso.manage_sign_in_with_sso = true;
    fx.store.insert_project(sso.clone());
    fx.post(VALIDATE_TOTP)
        .by_member()
        .json(body.clone())
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, SSO_MANAGED_SIGN_IN_MESSAGE);
    // In a project that does not manage it too, their sign-in is their own.
    let mut elsewhere = membership(
        "0e000000-0000-4000-8000-000000000009",
        OWNERS_TEAM,
        MEMBER,
        "member@acme.test",
    );
    elsewhere.project_id = OTHER_PROJECT.to_string();
    fx.store.insert_team_member(elsewhere);
    fx.post(VALIDATE_TOTP)
        .by_member()
        .json(body.clone())
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, required);
    // A deleted project counts for nothing.
    let mut gone = ProjectRecord::new(OTHER_PROJECT, "Other Co");
    gone.is_deleted = true;
    fx.store.insert_project(gone);
    fx.post(VALIDATE_TOTP)
        .by_member()
        .json(body.clone())
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, SSO_MANAGED_SIGN_IN_MESSAGE);

    // The server's requirement manages everybody's but a master admin's.
    fx.store
        .insert_project(ProjectRecord::new(PROJECT, "Acme Prod"));
    let mut config = fx.store.get_global_config().await?;
    config.require_sso_for_login = true;
    fx.store.set_global_config(config).await?;
    fx.post(VALIDATE_TOTP)
        .by_member()
        .json(body.clone())
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, SSO_MANAGED_SIGN_IN_MESSAGE);
    fx.post(VALIDATE_TOTP)
        .by_master()
        .json(json!({ "id": MASTERS_APP, "code": "123456" }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, required);
    Ok(())
}

/// Backup codes are shown once, never cached, and only their hashes kept.
#[tokio::test]
async fn backup_codes_are_shown_once_and_stored_hashed() -> TestResult {
    let fx = Fixture::new()?;
    owner_with_credentials(&fx)?;
    let status = fx
        .get("/api/user-two-factor-backup-code/status")
        .by_owner()
        .send()
        .await?;
    status.assert_ok();
    assert_eq!(
        status.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(
        status.json,
        json!({ "total": 0, "unused": 0, "generatedAt": null })
    );

    let reply = fx
        .post("/api/user-two-factor-backup-code/generate")
        .by_owner()
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.json["replacedCodeCount"], 0);
    let codes: Vec<String> = reply.json["codes"]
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
    status.assert_ok();
    assert_eq!(status.json["total"], 10);
    assert_eq!(status.json["unused"], 10);
    assert_eq!(status.json["generatedAt"], "2026-01-01T00:00:00.000Z");

    // Replacing unused backup codes requires recent reauthentication (#13891).
    let unconfirmed = fx
        .post("/api/user-two-factor-backup-code/generate")
        .by_owner()
        .send()
        .await?;
    unconfirmed.assert_error(
        StatusCode::BAD_REQUEST,
        "Confirm it's you before you change how you sign in, then try again.",
    );
    assert_eq!(unconfirmed.json["refusalCode"], "reauthentication_required");

    fx.post("/api/user/reauthentication")
        .by_owner()
        .json(json!({ "password": PASSWORD }))
        .send()
        .await?
        .assert_ok();
    let replaced = fx
        .post("/api/user-two-factor-backup-code/generate")
        .by_owner()
        .send()
        .await?;
    replaced.assert_ok();
    assert_eq!(replaced.json["replacedCodeCount"], 10);

    // API keys and delegated MCP tokens cannot manage backup codes (401).
    for denied in [
        fx.post("/api/user-two-factor-backup-code/generate")
            .through_read_only_mcp(),
        fx.post("/api/user-two-factor-backup-code/generate")
            .with_api_key(),
        fx.get("/api/user-two-factor-backup-code/status")
            .with_api_key(),
    ] {
        denied.send().await?.assert_error(
            StatusCode::UNAUTHORIZED,
            "API keys and delegated tokens cannot manage two-factor backup codes. Sign in to your session instead.",
        );
    }
    Ok(())
}

/// `#16180`: `ou-domain-core` does not mount unverified `/api/user-webauthn/*`
/// registration stubs; `ou-auth` owns `/user-webauthn/*` with full attestation
/// verification.
#[tokio::test]
async fn unverified_webauthn_registration_stubs_are_not_mounted() -> TestResult {
    let fx = Fixture::new()?;
    let options = fx
        .post("/api/user-webauthn/generate-registration-options")
        .by_owner()
        .send()
        .await?;
    assert_eq!(options.status, StatusCode::NOT_FOUND);

    let verify = fx
        .post("/api/user-webauthn/verify-registration")
        .by_owner()
        .json(json!({ "challenge": "c", "credentialId": "key-1" }))
        .send()
        .await?;
    assert_eq!(verify.status, StatusCode::NOT_FOUND);
    Ok(())
}

/// What is done with how somebody signs in is emailed to them, at the address on their account:
/// when, on their own clock, and from where and on which device - a server admin's change without
/// those two, and a first password not at all.
#[tokio::test]
async fn an_accounts_owner_is_emailed_what_was_done_with_its_sign_in() -> TestResult {
    const CHROME: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
    let mailer = Arc::new(InMemoryAccountMailer::new());
    let outbox = Arc::clone(&mailer);
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.account_mailer = mailer;
    })?;
    let secret = generate_totp_secret();
    let berliner = UserRecord {
        timezone: Some("Europe/Berlin".to_string()),
        ..milo()
    };
    setting_up_an_app(&fx, berliner, &secret)?;
    let by_milo = async |uri: &str, body: serde_json::Value| -> TestResult {
        let call = fx.post(uri).by_member().header("user-agent", CHROME);
        let peer = SocketAddr::from(([203, 0, 113, 7], 50_000));
        call.via_peer(peer).json(body).send().await?.assert_ok();
        Ok(())
    };
    let mail = |event, ip: &str, device: &str| AccountSecurityMail {
        to: "member@acme.test".to_string(),
        event,
        origin: RequestOriginEmailVars {
            requested_at: "Jan 1, 2026, 1:00 AM CET".to_string(),
            request_ip_address: ip.to_string(),
            request_location: String::new(),
            request_device: device.to_string(),
        },
        language: None,
    };
    let by_himself = |event| mail(event, "203.0.113.7", "Chrome 130 on macOS");

    // A first authenticator app comes with backup codes.
    by_milo(
        "/api/user/reauthentication",
        json!({ "password": PASSWORD }),
    )
    .await?;
    let code =
        || -> Res<serde_json::Value> { Ok(json!({ "id": APP, "code": totp_now(&fx, &secret)? })) };
    by_milo(VALIDATE_TOTP, code()?).await?;
    let mut expected = vec![by_himself(AccountSecurityEvent::BackupCodesCreated {
        count: 10,
    })];
    fx.state.after_answer.wait().await;
    assert_eq!(outbox.sent_security(), expected);

    // The next one brings none; new ones he asks for take the place of the first.
    fx.advance_ms(30_000);
    by_milo(VALIDATE_TOTP, code()?).await?;
    by_milo("/api/user-two-factor-backup-code/generate", json!({})).await?;
    expected.push(by_himself(AccountSecurityEvent::BackupCodesReplaced {
        count: 10,
    }));
    fx.state.after_answer.wait().await;
    assert_eq!(outbox.sent_security(), expected);

    // Otto has no password yet.
    fx.confirm_master().await?;
    for person in [OUTSIDER, MEMBER] {
        fx.post(&format!("/api/user/{person}/set-password"))
            .by_master()
            .header("user-agent", CHROME)
            .json(json!({ "password": PASSWORD }))
            .send()
            .await?
            .assert_ok();
    }
    expected.push(mail(AccountSecurityEvent::PasswordChangedByAdmin, "", ""));
    fx.state.after_answer.wait().await;
    assert_eq!(outbox.sent_security(), expected);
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
    assert_eq!(
        reply.json,
        json!({ "success": true, "routineEventTypeCount": 33 })
    );
    assert!(user(&fx, MEMBER).await?.reduce_routine_emails);
    assert!(!user(&fx, OWNER).await?.reduce_routine_emails);
    Ok(())
}

/// Wave 1 handoff (#13890): `admin_send_password_reset_link` refuses before minting
/// a token when email is unconfigured, and rolls back the token if delivery fails.
#[tokio::test]
async fn send_password_reset_link_prechecks_email_and_rolls_back_on_delivery_failure() -> TestResult
{
    let uri = format!("/api/user/{MEMBER}/send-password-reset-link");

    // 1. Unconfigured mailer refuses before minting a token.
    let unconfigured = Fixture::build(CoreDomainConfig::default(), |state| {
        state.account_mailer = Arc::new(UndeliveredAccountMailer);
    })?;
    unconfigured
        .post(&uri)
        .by_master()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE,
        );
    assert_eq!(
        user(&unconfigured, MEMBER).await?.reset_password_token_hash,
        None
    );

    // Same pre-check for a user who already has a password returns the reset-specific wording.
    let mut with_pw = user(&unconfigured, MEMBER).await?;
    with_pw.password_hash = Some("existing-hash".to_string());
    unconfigured.store.insert_user(with_pw);
    unconfigured
        .post(&uri)
        .by_master()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE,
        );
    assert_eq!(
        user(&unconfigured, MEMBER).await?.reset_password_token_hash,
        None
    );

    // 2. Delivery failure after minting rolls back to the prior token state.
    let failing_mailer = Arc::new(InMemoryAccountMailer::new());
    failing_mailer.set_configured(Some(true));
    failing_mailer.set_try_send_error(Some(AccountMailError::DeliveryFailed(
        "SMTP refused connection".to_string(),
    )));
    let fx = Fixture::build(CoreDomainConfig::default(), |state| {
        state.account_mailer = failing_mailer;
    })?;
    let mut member = user(&fx, MEMBER).await?;
    member.password_hash = Some("existing-hash".to_string());
    member.reset_password_token_hash = Some("previous-valid-hash".to_string());
    member.reset_password_expires_at_ms = Some(START_MS as i64 + 60_000);
    fx.store.insert_user(member);

    fx.post(&uri).by_master().send().await?.assert_error(
        StatusCode::BAD_REQUEST,
        "The password reset email was not sent. SMTP refused connection",
    );
    let after = user(&fx, MEMBER).await?;
    assert_eq!(
        after.reset_password_token_hash.as_deref(),
        Some("previous-valid-hash")
    );
    assert_eq!(
        after.reset_password_expires_at_ms,
        Some(START_MS as i64 + 60_000)
    );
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
    assert_eq!(reply.json["data"][0]["projectId"], PROJECT);
    assert_eq!(reply.json["data"][0]["project"]["_id"], PROJECT);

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
