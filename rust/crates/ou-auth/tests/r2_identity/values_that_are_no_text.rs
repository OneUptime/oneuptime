//! What a sign-in request holds in place of text: nothing, a number, a list, an object, or one of
//! the conditions the API's queries are written with. It is no credential: it finds no account,
//! signs nobody in, sends no email, and is told what is missing. Text is taken as before.

use crate::client_bodies::{password, seed_private_user, seed_two_factor_account};
use crate::common::{
    no_text, sends_email, user, App, Idp, TestResult, HOST, PROJECT, PROVIDER, SECRET,
};
use axum::http::{header, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::account_links::{
    INCOMPLETE_RESET_LINK_MESSAGE, INCOMPLETE_VERIFICATION_LINK_MESSAGE,
    MAGIC_LINK_INVALID_MESSAGE, VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE,
};
use ou_auth::crypto_tokens::{
    generate_backup_codes, generate_totp_code, generate_totp_secret, totp_otp_url,
    SIGN_IN_AUTHENTICATOR_APP_NAME,
};
use ou_auth::router::{
    EmailVerificationTokenRecord, IdentityStore, PrivateResourceKind, TotpAuthenticatorRecord,
};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::HttpProtocol;
use serde_json::{json, Value};

const ADA: &str = "ada@example.com";
const GRACE: &str = "grace@example.com";
const STATUS_PAGE: &str = "3c1d2e4f-5a6b-4c7d-8e9f-0a1b2c3d4e5f";
const DASHBOARD: &str = "9b4d8e0f-1a2c-4d3e-8f5a-6b7c8d9e0f1a";
const FORM: &str = "7e2f9a1b-3c4d-4e5f-8a6b-7c8d9e0f1a2b";
const RESELLER: &str = "6f1e2d3c-4b5a-4968-8776-655443322110";
const TOKEN: &str = "0f8e2c3a-4b5d-4e6f-8a7b-9c0d1e2f3a4b";

/// Sends `path` the `right` body with each of `values` where `field` points. Every one is told
/// `words`, and none is given a session.
async fn refuses(
    app: &App,
    path: &str,
    right: &Value,
    field: &str,
    values: &[Value],
    words: &str,
) -> TestResult {
    for value in values {
        let mut body = right.clone();
        *body.pointer_mut(field).ok_or("no such field")? = value.clone();
        let (status, headers, answer) = app.post(path, body).await?;
        let said = answer["message"].as_str().or(answer["error"].as_str());
        let told = (status, said);
        let expected = (StatusCode::BAD_REQUEST, Some(words));
        assert_eq!(told, expected, "{path}: {field} is {value}");
        assert!(!headers.contains_key(header::SET_COOKIE), "{path}: {value}");
    }
    Ok(())
}

async fn an_address_and_a_password_are_text() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    let password = password();
    app.store.upsert_user(user(ADA, &password)?).await?;
    let before = serde_json::to_value(app.account(ADA).await?)?;
    let right = json!({ "data": { "email": ADA, "password": password } });
    let linked = json!({ "data": { "magicLinkToken": TOKEN } });
    let dummy_assertion = json!({
        "id": "cred-1",
        "rawId": "cred-1",
        "type": "public-key",
        "response": {
            "clientDataJSON": "e30",
            "authenticatorData": "AA",
            "signature": "AA"
        }
    });
    // CBOR map `{ "authData": b"\x00" }` encoded as base64url without padding.
    let dummy_registration = json!({
        "id": "cred-1",
        "rawId": "cred-1",
        "type": "public-key",
        "response": {
            "clientDataJSON": "e30",
            "attestationObject": "oWhhdXRoRGF0YUEA"
        }
    });
    let with_step_fields = |path: &str, mut base: Value| -> Value {
        if let Some(obj) = base.get_mut("data").and_then(Value::as_object_mut) {
            match path {
                "/api/identity/verify-totp-auth" => {
                    obj.insert("code".to_string(), json!("123456"));
                }
                "/api/identity/verify-backup-code" => {
                    obj.insert("backupCode".to_string(), json!("AAAA-BBBB"));
                }
                "/api/identity/verify-totp-enrolment" => {
                    obj.insert("twoFactorAuthId".to_string(), json!(TOKEN));
                    obj.insert("code".to_string(), json!("123456"));
                }
                "/api/identity/verify-webauthn-auth" => {
                    obj.insert("credential".to_string(), dummy_assertion.clone());
                }
                "/api/identity/verify-security-key-enrolment" => {
                    obj.insert("credential".to_string(), dummy_registration.clone());
                }
                _ => {}
            }
        }
        base
    };
    let second_steps = [
        "/api/identity/verify-totp-auth",
        "/api/identity/verify-backup-code",
        "/api/identity/verify-webauthn-auth",
        "/api/identity/security-key-sign-in-options",
        "/api/identity/verify-totp-enrolment",
        "/api/identity/security-key-enrolment-options",
        "/api/identity/verify-security-key-enrolment",
    ];
    for path in second_steps.into_iter().chain(["/api/identity/login"]) {
        let body = with_step_fields(path, right.clone());
        for (field, words) in [
            ("/data/email", "Email is required."),
            ("/data/password", "Password is required."),
        ] {
            refuses(&app, path, &body, field, &no_text(), words).await?;
        }
    }
    // A second step may carry a sign-in link in place of both. `null` is no link at all.
    let links: Vec<Value> = no_text()
        .into_iter()
        .filter(|link| !link.is_null())
        .collect();
    for path in second_steps {
        let body = with_step_fields(path, linked.clone());
        let field = "/data/magicLinkToken";
        refuses(&app, path, &body, field, &links, MAGIC_LINK_INVALID_MESSAGE).await?;
    }

    let account = app.account(ADA).await?;
    assert_eq!(serde_json::to_value(&account)?, before);
    assert!(app.store.list_user_sessions(&account.id).await?.is_empty());
    assert!(app.outbox().await?.is_empty());
    let (status, _, answer) = app.post("/api/identity/login", right).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

async fn a_second_steps_code_is_text() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    let password = password();
    let code_of = |secret: &str| -> Result<String, Box<dyn std::error::Error>> {
        let now = u64::try_from(Utc::now().timestamp())?;
        Ok(generate_totp_code(secret, now)?)
    };
    let secret = generate_totp_secret();
    let authenticator = seed_two_factor_account(&app, ADA, &secret).await?;
    let account = app.account(ADA).await?;
    let codes = generate_backup_codes(&account.id, SECRET);
    let hashes: Vec<String> = codes.iter().map(|(_, hash)| hash.clone()).collect();
    app.store.add_backup_codes(&account.id, &hashes).await?;

    let path = "/api/identity/verify-backup-code";
    let right = json!({ "data": { "email": ADA, "password": password, "backupCode": codes[0].0 } });
    let words = "Backup code is required.";
    refuses(&app, path, &right, "/data/backupCode", &no_text(), words).await?;
    let (status, _, answer) = app.post(path, right).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // The code the app shows now is no code as a number, or in a list.
    let code = code_of(&secret)?;
    let step = |code: Value| {
        let mut data = json!({ "email": ADA, "password": password });
        data["twoFactorAuthId"] = json!(authenticator);
        data["code"] = code;
        json!({ "data": data })
    };
    let path = "/api/identity/verify-totp-auth";
    for value in [json!(code.parse::<u64>()?), json!([code]), Value::Null] {
        let (status, headers, answer) = app.post(path, step(value.clone())).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}: {answer}");
        assert!(!headers.contains_key(header::SET_COOKIE), "{value}");
    }
    let (status, _, answer) = app.post(path, step(json!(code))).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // Somebody who sets their authenticator app up as they sign in.
    let secret = generate_totp_secret();
    let mut account = user(GRACE, &password)?;
    account.enable_two_factor_auth = true;
    let account = app.store.upsert_user(account).await?;
    let waiting = TotpAuthenticatorRecord {
        id: TOKEN.to_string(),
        user_id: account.id.clone(),
        name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
        secret: secret.clone(),
        otp_url: totp_otp_url(&secret, GRACE),
        is_verified: false,
    };
    app.store.save_totp_authenticator(waiting).await?;
    let path = "/api/identity/verify-totp-enrolment";
    let mut right = json!({ "data": { "email": GRACE, "password": password } });
    right["data"]["twoFactorAuthId"] = json!(TOKEN);
    right["data"]["code"] = json!(code_of(&secret)?);
    for (field, words) in [
        ("/data/twoFactorAuthId", "Two factor auth id is required."),
        ("/data/code", "Code is required."),
    ] {
        refuses(&app, path, &right, field, &no_text(), words).await?;
    }
    let apps = app.store.list_totp_authenticators(&account.id).await?;
    assert!(apps.iter().all(|one| !one.is_verified), "{apps:?}");
    right["data"]["code"] = json!(code_of(&secret)?);
    let (status, _, answer) = app.post(path, right).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

async fn a_links_token_is_text() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    sends_email(&app);
    app.store.upsert_user(user(ADA, &password())?).await?;
    let mut unverified = user(GRACE, &password())?;
    unverified.is_email_verified = false;
    let unverified = app.store.upsert_user(unverified).await?;
    let welcome = EmailVerificationTokenRecord {
        token: TOKEN.to_string(),
        user_id: unverified.id,
        email: GRACE.to_string(),
        expires_at: Utc::now() + Duration::hours(1),
        created_at: Utc::now(),
    };
    app.store.save_email_verification_token(welcome).await?;
    // The links that are asked for, each of them live.
    let mut tokens = Vec::new();
    for route in ["send-magic-link", "forgot-password"] {
        let asked = json!({ "data": { "email": ADA } });
        app.post(&format!("/api/identity/{route}"), asked).await?;
        let sent = app.outbox().await?;
        let link = sent.last().and_then(|mail| mail.link.clone());
        let link = link.ok_or("no link")?;
        let token = link.rsplit('/').next().ok_or("no token")?;
        tokens.push(token.to_string());
    }
    let new_password = format!("{}-2", password());
    let sign_in = json!({ "data": { "magicLinkToken": tokens[0] } });
    let reset = json!({ "data": { "resetPasswordToken": tokens[1], "password": new_password } });
    let given = json!({ "password": password() });
    let verify = json!({ "data": { "token": TOKEN }, "miscDataProps": given });
    let links = [
        (
            "/api/identity/login-with-magic-link",
            &sign_in,
            "/data/magicLinkToken",
            MAGIC_LINK_INVALID_MESSAGE,
        ),
        (
            "/api/identity/reset-password",
            &reset,
            "/data/resetPasswordToken",
            INCOMPLETE_RESET_LINK_MESSAGE,
        ),
        (
            "/api/identity/reset-password",
            &reset,
            "/data/password",
            "Password is required.",
        ),
        (
            "/api/identity/verify-email",
            &verify,
            "/data/token",
            INCOMPLETE_VERIFICATION_LINK_MESSAGE,
        ),
    ];
    for (path, right, field, words) in links {
        refuses(&app, path, right, field, &no_text(), words).await?;
    }
    let resend = json!({ "data": { "resendToken": TOKEN, "verificationToken": null } });
    refuses(
        &app,
        "/api/identity/resend-verification-email",
        &resend,
        "/data/resendToken",
        &no_text(),
        VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE,
    )
    .await?;
    // Nothing at all asks for the password; anything else that is no text is no password.
    let no_passwords: Vec<Value> = no_text().into_iter().filter(|v| !v.is_null()).collect();
    refuses(
        &app,
        "/api/identity/verify-email",
        &verify,
        "/miscDataProps/password",
        &no_passwords,
        "Password is required.",
    )
    .await?;
    assert_eq!(app.outbox().await?.len(), 2);
    assert!(!app.account(GRACE).await?.is_email_verified);

    // None of the links is spent by that.
    for (path, right, field, _) in links {
        if field == "/data/password" {
            continue;
        }
        let (status, _, answer) = app.post(path, right.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }
    assert!(app.account(GRACE).await?.is_email_verified);
    Ok(())
}

async fn a_link_is_asked_for_with_text_and_goes_to_the_address_on_file() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    sends_email(&app);
    app.store.upsert_user(user(ADA, &password())?).await?;
    let right = json!({ "data": { "email": ADA } });
    for route in [
        "forgot-password",
        "send-magic-link",
        "send-sso-sign-in-links",
    ] {
        let path = format!("/api/identity/{route}");
        let words = "Email is required.";
        refuses(&app, &path, &right, "/data/email", &no_text(), words).await?;
    }
    assert!(app.outbox().await?.is_empty());
    assert!(app.extended_outbox().await?.is_empty());

    for route in ["forgot-password", "send-magic-link"] {
        let asked = json!({ "data": { "email": "  ADA@Example.COM " } });
        let (status, _, answer) = app.post(&format!("/api/identity/{route}"), asked).await?;
        assert_eq!((status, answer), (StatusCode::OK, json!({})), "{route}");
    }
    let sent = app.outbox().await?;
    let to: Vec<&str> = sent.iter().map(|mail| mail.to.as_str()).collect();
    assert_eq!(to, [ADA, ADA]);
    Ok(())
}

async fn a_private_users_sign_in_is_text() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    let password = password();
    let right = json!({ "data": {
        "statusPageId": STATUS_PAGE,
        "email": ADA,
        "password": password,
        "resetPasswordToken": TOKEN,
        "token": TOKEN,
        "loginCode": TOKEN,
    } });
    let (page, email, word) = (
        ("/data/statusPageId", "Status Page ID is required."),
        ("/data/email", "Email is required."),
        ("/data/password", "Password is required."),
    );
    let reset = ("/data/resetPasswordToken", INCOMPLETE_RESET_LINK_MESSAGE);
    let link = ("/data/token", MAGIC_LINK_INVALID_MESSAGE);
    let code = ("/data/loginCode", "Login Code is required.");
    let mut routes = vec![
        ("/status-page/login".to_string(), vec![page, email, word]),
        (
            "/status-page/forgot-password".to_string(),
            vec![page, email],
        ),
        (
            "/status-page/send-magic-link".to_string(),
            vec![page, email],
        ),
        (
            "/status-page/reset-password".to_string(),
            vec![page, reset, word],
        ),
        (
            format!("/status-page/login-with-magic-link/{STATUS_PAGE}"),
            vec![link],
        ),
        (
            format!("/status-page/exchange-login-code/{STATUS_PAGE}"),
            vec![code],
        ),
    ];
    for (name, id) in [("dashboard", DASHBOARD), ("form", FORM)] {
        for (route, fields) in [
            ("login", vec![email, word]),
            ("forgot-password", vec![email]),
            ("reset-password", vec![reset, word]),
            ("exchange-login-code", vec![code]),
        ] {
            routes.push((format!("/api/{name}/private-user/{route}/{id}"), fields));
        }
    }
    for (kind, id) in [
        (PrivateResourceKind::StatusPage, STATUS_PAGE),
        (PrivateResourceKind::Dashboard, DASHBOARD),
        (PrivateResourceKind::Form, FORM),
    ] {
        seed_private_user(&app, kind, id, &password).await?;
    }
    for (path, fields) in &routes {
        for (field, words) in fields {
            refuses(&app, path, &right, field, &no_text(), words).await?;
        }
    }
    assert!(app.outbox().await?.is_empty());
    assert!(app.extended_outbox().await?.is_empty());

    // Text is taken as before, and a link goes to the address on file, however it was typed.
    let mut typed = right.clone();
    typed["data"]["email"] = json!("  ADA@Example.COM ");
    for (place, id) in [
        ("/status-page", None),
        ("/api/dashboard/private-user", Some(DASHBOARD)),
        ("/api/form/private-user", Some(FORM)),
    ] {
        let at = |route: &str| match id {
            Some(id) => format!("{place}/{route}/{id}"),
            None => format!("{place}/{route}"),
        };
        let (status, _, answer) = app.post(&at("login"), right.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{place}: {answer}");
        let asked = app.post(&at("forgot-password"), typed.clone()).await?;
        assert_eq!(asked.0, StatusCode::OK, "{place}: {}", asked.2);
    }
    let sent = app.extended_outbox().await?;
    let to: Vec<&str> = sent.iter().map(|mail| mail.to.as_str()).collect();
    assert_eq!(to, [ADA, ADA, ADA]);
    Ok(())
}

async fn a_reseller_signs_in_with_text() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    let password = password();
    app.store.seed_reseller(RESELLER, "acme-resale", &password);
    let path = format!("/api/identity/reseller/auth/{RESELLER}");
    let right = json!({ "username": "acme-resale", "password": password });
    let mut bad = no_text();
    bad.extend([json!(""), json!("   "), json!("\t\n")]);
    for (field, words) in [
        ("/username", "Username not found"),
        ("/password", "Password not found"),
    ] {
        refuses(&app, &path, &right, field, &bad, words).await?;
    }
    for non_object in [Value::Null, json!(["unexpected"])] {
        let (status, headers, answer) = app.post(&path, non_object.clone()).await?;
        let said = answer["message"].as_str().or(answer["error"].as_str());
        assert_eq!(
            (status, said),
            (StatusCode::BAD_REQUEST, Some("Username not found")),
            "{path}: {non_object}"
        );
        assert!(!headers.contains_key(header::SET_COOKIE));
    }
    let (status, _, answer) = app.post(&path, right).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["access"].is_string(), "{answer}");
    Ok(())
}

async fn a_body_without_fields_signs_nobody_in() -> TestResult {
    let app = App::new()?.without_attempt_limits()?;
    app.store.upsert_user(user(ADA, &password())?).await?;
    let bodies = [
        Value::Null,
        json!(42),
        json!(ADA),
        json!([{ "email": ADA }]),
        json!({ "data": null }),
        json!({ "data": [ADA] }),
        json!({ "data": { "data": { "email": ADA, "password": password() } } }),
    ];
    for path in [
        "/api/identity/login",
        "/api/identity/login-with-magic-link",
        "/api/identity/forgot-password",
        "/api/identity/reset-password",
        "/api/identity/send-magic-link",
        "/api/identity/verify-email",
        "/api/identity/resend-verification-email",
        "/api/identity/mobile-sso-exchange",
        "/api/identity/mobile-passkey-exchange",
        "/status-page/login",
    ] {
        for body in &bodies {
            let (status, headers, answer) = app.post(path, body.clone()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}: {answer}");
            assert!(!headers.contains_key(header::SET_COOKIE), "{path} {body}");
        }
    }
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

/// A field that a form holds twice is a list, not text.
async fn an_answer_a_form_holds_twice_is_no_answer() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let answer = STANDARD.encode(idp.response(&sp, ADA)?);
    let path = format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}");
    let once = ("SAMLResponse", answer.as_str());
    let (status, headers, _) = app.post_form(&path, &[once, once]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!headers.contains_key(header::SET_COOKIE));
    assert!(app.store.find_user_by_email(ADA).await?.is_none());

    let (status, headers, _) = app.post_form(&path, &[once]).await?;
    assert!(status.is_redirection(), "{status}");
    assert!(headers.contains_key(header::SET_COOKIE));
    Ok(())
}

ou_auth::twin_tests!(
    an_address_and_a_password_are_text,
    a_second_steps_code_is_text,
    a_links_token_is_text,
    a_link_is_asked_for_with_text_and_goes_to_the_address_on_file,
    a_private_users_sign_in_is_text,
    a_reseller_signs_in_with_text,
    a_body_without_fields_signs_nobody_in,
    an_answer_a_form_holds_twice_is_no_answer,
);
