//! What a sign-in answers, as today's clients read it (#13936): Node's
//! account JSON with its `_miscData`, its cookies, and its words for a
//! second step refused. The JSON and the cookies here are what Node's own
//! code gave for these accounts: `BaseModel.toJSON` of
//! `UserResponse.toResponseUser`, `CookieUtil.setUserCookie` through
//! express, and cookie 0.7's `parse`.

use crate::common::{user, App, TestResult, HOST, SECRET};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_auth::crypto_tokens::{
    build_user_session_cookies, generate_backup_codes, generate_totp_code, generate_totp_secret,
    parse_cookie_header, totp_otp_url, UserSessionCookieInput,
};
use ou_auth::passkeys::StoredWebAuthnCredential;
use ou_auth::router::{GlobalAuthSettings, IdentityStore, TotpAuthenticatorRecord, UserRecord};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

const ADA: &str = "6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";
const PICTURE: &str = "7a2c9d3f-4e5b-4c6d-9e7f-8091a2b3c4d5";
const AUTHENTICATOR: &str = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";
const KEY: &str = "2c3d4e5f-6a7b-4c8d-9e0f-1a2b3c4d5e6f";
const WRONG_CODE: &str =
    "That code is not right. Enter the 6-digit code your authenticator app shows now.";
const WRONG_BACKUP_CODE: &str =
    "That backup code is not right, or it was already used. Each backup code works once.";
const AUTHENTICATOR_GONE: &str =
    "This authenticator is no longer set up for your account. Go back and sign in again.";

fn password() -> String {
    ["Sign", "In", "Answer", "7"].join("-")
}

fn credentials(email: &str) -> Value {
    json!({ "data": { "email": email, "password": password() } })
}

fn refused(text: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "message": text }))
}

/// Node's answer for an account that shows all it can.
fn node_full_account() -> Value {
    json!({
        "_id": ADA,
        "name": { "_type": "Name", "value": "Ada Lovelace" },
        "email": { "_type": "Email", "value": "ada@example.com" },
        "isEmailVerified": true,
        "profilePictureId": { "_type": "ObjectID", "value": PICTURE },
        "timezone": "Europe/London",
        "clockFormat": "24",
        "isMasterAdmin": true,
        "enableTwoFactorAuth": true,
    })
}

/// Node's answer for an account that has set nothing it may leave unset.
fn node_sparse_account() -> Value {
    json!({
        "_id": ADA,
        "name": null,
        "email": { "_type": "Email", "value": "ada@example.com" },
        "isEmailVerified": true,
        "profilePictureId": null,
        "timezone": null,
        "clockFormat": null,
        "isMasterAdmin": false,
        "enableTwoFactorAuth": false,
    })
}

/// An answer's account, and its `_miscData`.
fn split(mut answer: Value) -> (Value, Value) {
    let misc = answer
        .as_object_mut()
        .and_then(|fields| fields.remove("_miscData"))
        .unwrap_or_default();
    (answer, misc)
}

fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .map(|fields| fields.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    keys
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(ToString::to_string)
        .collect()
}

async fn sparse_ada(app: &App) -> Result<UserRecord, Box<dyn std::error::Error>> {
    let mut ada = user("ada@example.com", &password())?;
    ada.id = ADA.to_string();
    ada.name = String::new();
    Ok(app.store.upsert_user(ada).await?)
}

/// Ada with all she can show, two-factor sign-in on, an authenticator app,
/// a passkey and two backup codes; the authenticator's secret, and the codes.
async fn full_ada(app: &App) -> Result<(String, Vec<String>), Box<dyn std::error::Error>> {
    app.store.seed_picture(PICTURE);
    let mut ada = user("ada@example.com", &password())?;
    ada.id = ADA.to_string();
    ada.name = "Ada Lovelace".to_string();
    ada.timezone = Some("Europe/London".to_string());
    ada.clock_format = Some("24".to_string());
    ada.profile_pic_id = Some(PICTURE.to_string());
    ada.is_master_admin = true;
    ada.enable_two_factor_auth = true;
    app.store.upsert_user(ada).await?;
    let secret = generate_totp_secret();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: AUTHENTICATOR.to_string(),
            user_id: ADA.to_string(),
            name: "Authenticator app".to_string(),
            otp_url: totp_otp_url(&secret, "ada@example.com"),
            secret: secret.clone(),
            is_verified: true,
        })
        .await?;
    app.store
        .save_webauthn_credential(StoredWebAuthnCredential {
            id: KEY.to_string(),
            user_id: ADA.to_string(),
            credential_id: "c2VjdXJpdHkta2V5".to_string(),
            public_key_cose_b64: "cHVibGljLWtleQ".to_string(),
            counter: 0,
            is_passkey: Some(true),
            name: "Security key".to_string(),
            transports: Vec::new(),
        })
        .await?;
    let codes = generate_backup_codes(ADA, SECRET);
    let hashes: Vec<String> = codes.iter().take(2).map(|(_, hash)| hash.clone()).collect();
    app.store.add_backup_codes(ADA, &hashes).await?;
    let shown = codes.into_iter().take(2).map(|(shown, _)| shown).collect();
    Ok((secret, shown))
}

fn code_now(secret: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(generate_totp_code(
        secret,
        u64::try_from(Utc::now().timestamp())?,
    )?)
}

/// The cookies `CookieUtil.setUserCookie` set, as express wrote them at
/// 09:43:00 on 13 December 2026 for this session (its tokens aside).
#[test]
fn the_session_cookies_are_the_ones_node_sets() -> TestResult {
    let now: DateTime<Utc> = "2026-12-13T09:43:00Z".parse()?;
    let cookies = |name, timezone, is_master_admin, profile_pic_id, protocol| {
        build_user_session_cookies(&UserSessionCookieInput {
            user_id: ADA,
            email: "ada@example.com",
            name,
            timezone,
            is_master_admin,
            profile_pic_id,
            access_token: "access-token",
            access_token_ttl_seconds: 900,
            refresh_token: "refresh-token-value",
            refresh_token_ttl_seconds: 2_592_000,
            sign_out_token: "sign-out-token",
            protocol,
        })
        .iter()
        .map(|cookie| cookie.to_header_value_at(now))
        .collect::<Vec<_>>()
    };
    let session = [
        "user-token=access-token; Max-Age=900; Path=/; Expires=Sun, 13 Dec 2026 09:58:00 GMT; HttpOnly; SameSite=Lax",
        "user-refresh-token=refresh-token-value; Max-Age=2592000; Path=/; Expires=Tue, 12 Jan 2027 09:43:00 GMT; HttpOnly; SameSite=Lax",
        "user-sign-out=sign-out-token; Max-Age=2592000; Path=/identity/logout; Expires=Tue, 12 Jan 2027 09:43:00 GMT; HttpOnly; SameSite=Strict",
        "user-id=6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4; Max-Age=2592000; Path=/; Expires=Tue, 12 Jan 2027 09:43:00 GMT; SameSite=Lax",
        "user-email=ada%40example.com; Max-Age=2592000; Path=/; Expires=Tue, 12 Jan 2027 09:43:00 GMT; SameSite=Lax",
    ];
    let admin = [
        "user-name=Ada%20Lovelace; Max-Age=2592000; Path=/; Expires=Tue, 12 Jan 2027 09:43:00 GMT; SameSite=Lax",
        "user-timezone=Europe%2FLondon; Max-Age=2592000; Path=/; Expires=Tue, 12 Jan 2027 09:43:00 GMT; SameSite=Lax",
        "user-is-master-admin=true; Max-Age=2592000; Path=/; Expires=Tue, 12 Jan 2027 09:43:00 GMT; SameSite=Lax",
        "user-profile-pic-id=7a2c9d3f-4e5b-4c6d-9e7f-8091a2b3c4d5; Max-Age=2592000; Path=/; Expires=Tue, 12 Jan 2027 09:43:00 GMT; SameSite=Lax",
    ];
    let everything = cookies(
        "Ada Lovelace",
        Some("Europe/London"),
        true,
        Some(PICTURE),
        HttpProtocol::Http,
    );
    assert_eq!(everything, [&session[..], &admin[..]].concat());

    // Nothing unset is sent, and the master-admin cookie is taken away.
    let removed =
        "user-is-master-admin=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; SameSite=Lax";
    let nothing = cookies("", None, false, None, HttpProtocol::Http);
    assert_eq!(nothing, [&session[..], &[removed]].concat());

    // Over HTTPS, as express wrote them with `secure`.
    let https = cookies("", None, false, None, HttpProtocol::Https);
    assert_eq!(
        https.first().map(String::as_str),
        Some("user-token=access-token; Max-Age=900; Path=/; Expires=Sun, 13 Dec 2026 09:58:00 GMT; HttpOnly; Secure; SameSite=Lax")
    );
    assert_eq!(
        https.last().map(String::as_str),
        Some("user-is-master-admin=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Secure; SameSite=Lax")
    );
    Ok(())
}

/// A request's cookies, as Node's cookie-parser read them.
#[test]
fn cookies_are_read_as_nodes_cookie_parser_reads_them() {
    let parsed =
        parse_cookie_header("a=%40x; a=second; b=\"quoted\"; c=%E0%A4%A; d=50%; e=Europe%2FLondon");
    let node: BTreeMap<String, String> = [
        ("a", "@x"),
        ("b", "quoted"),
        ("c", "%E0%A4%A"),
        ("d", "50%"),
        ("e", "Europe/London"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    assert_eq!(parsed, node);
}

async fn a_signed_in_account_is_answered_as_node_answers_it() -> TestResult {
    let app = App::with_config(AuthConfig::new(HOST, HttpProtocol::Http, SECRET))?;
    sparse_ada(&app).await?;
    let (status, headers, answer) = app
        .post("/api/identity/login", credentials("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (account, misc) = split(answer);
    assert_eq!(account, node_sparse_account());
    assert_eq!(
        keys(&misc),
        ["accessToken", "refreshToken", "refreshTokenExpiresAt"]
    );
    // `Date.toISOString`: to the millisecond, in UTC, thirty days on.
    let expires = misc["refreshTokenExpiresAt"].as_str().ok_or("expiry")?;
    assert_eq!(expires.len(), "2027-01-12T09:43:00.000Z".len(), "{expires}");
    assert!(expires.ends_with('Z'), "{expires}");
    let expires: DateTime<Utc> = expires.parse()?;
    let from_now = expires - (Utc::now() + Duration::days(30));
    assert!(from_now.num_seconds().abs() < 60, "{expires}");

    let cookies = set_cookies(&headers);
    let names: Vec<&str> = cookies
        .iter()
        .filter_map(|cookie| cookie.split('=').next())
        .collect();
    let node = [
        "user-token",
        "user-refresh-token",
        "user-sign-out",
        "user-id",
        "user-email",
        "user-is-master-admin",
    ];
    assert_eq!(names, node);
    Ok(())
}

async fn a_second_step_is_asked_for_as_node_asks_for_it() -> TestResult {
    let app = App::new()?;
    full_ada(&app).await?;
    let (status, headers, answer) = app
        .post("/api/identity/login", credentials("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (account, misc) = split(answer);
    assert_eq!(account, node_full_account());
    let user_id = json!({ "_type": "ObjectID", "value": ADA });
    let node = json!({
        "totpAuthList": [{ "_id": AUTHENTICATOR, "name": "Authenticator app", "userId": user_id }],
        "webAuthnList": [{ "_id": KEY, "name": "Security key", "isPasskey": true, "userId": user_id }],
        "backupCodeCount": 2,
    });
    assert_eq!(misc, node);
    // No session until the second step.
    assert!(set_cookies(&headers).is_empty());

    // Newest first, as Node's `findBy` lists them.
    let newer_app = Uuid::new_v4().to_string();
    let secret = generate_totp_secret();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: newer_app.clone(),
            user_id: ADA.to_string(),
            name: "Phone".to_string(),
            otp_url: totp_otp_url(&secret, "ada@example.com"),
            secret,
            is_verified: true,
        })
        .await?;
    let newer_key = Uuid::new_v4().to_string();
    app.store
        .save_webauthn_credential(StoredWebAuthnCredential {
            id: newer_key.clone(),
            user_id: ADA.to_string(),
            credential_id: "bmV3ZXIta2V5".to_string(),
            public_key_cose_b64: "cHVibGljLWtleQ".to_string(),
            counter: 0,
            is_passkey: None,
            name: "Desk key".to_string(),
            transports: Vec::new(),
        })
        .await?;
    let (_, _, answer) = app
        .post("/api/identity/login", credentials("ada@example.com"))
        .await?;
    let misc = split(answer).1;
    let ids = |list: &str| -> Vec<Value> {
        misc[list]
            .as_array()
            .map(|items| items.iter().map(|item| item["_id"].clone()).collect())
            .unwrap_or_default()
    };
    assert_eq!(
        ids("totpAuthList"),
        [json!(newer_app), json!(AUTHENTICATOR)]
    );
    assert_eq!(ids("webAuthnList"), [json!(newer_key), json!(KEY)]);
    // What a key was registered as is not known of every one.
    assert_eq!(misc["webAuthnList"][0]["isPasskey"], Value::Null);
    Ok(())
}

/// Node leaves out how many backup codes are left when they cannot be
/// counted: unknown, not none.
async fn backup_codes_that_cannot_be_counted_are_left_out() -> TestResult {
    let app = App::new()?;
    full_ada(&app).await?;
    app.store.simulate_backup_code_outage(true);
    let (status, _, answer) = app
        .post("/api/identity/login", credentials("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let misc = split(answer).1;
    assert_eq!(keys(&misc), ["totpAuthList", "webAuthnList"]);
    Ok(())
}

async fn second_steps_are_refused_in_nodes_words() -> TestResult {
    let app = App::new()?;
    let (secret, backup_codes) = full_ada(&app).await?;
    let step = |code: &str, authenticator: &str| {
        json!({ "data": {
            "email": "ada@example.com",
            "password": password(),
            "code": code,
            "twoFactorAuthId": authenticator,
        } })
    };
    let (status, _, answer) = app
        .post("/api/identity/login", credentials("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let totp = "/api/identity/verify-totp-auth";
    let (status, _, answer) = app.post(totp, step("000000", AUTHENTICATOR)).await?;
    assert_eq!((status, answer), refused(WRONG_CODE));
    let gone = Uuid::new_v4().to_string();
    let (status, _, answer) = app.post(totp, step(&code_now(&secret)?, &gone)).await?;
    assert_eq!((status, answer), refused(AUTHENTICATOR_GONE));
    // Neither the prompt for a second step nor a step refused builds
    // anyone's permissions (`refreshUserAllPermissions`); the step that
    // signs Ada in does.
    assert_eq!(app.refreshed.users(), Vec::<String>::new());
    let (status, _, answer) = app
        .post(totp, step(&code_now(&secret)?, AUTHENTICATOR))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.refreshed.users(), [ADA]);
    let (account, misc) = split(answer);
    assert_eq!(account, node_full_account());
    assert_eq!(
        keys(&misc),
        ["accessToken", "refreshToken", "refreshTokenExpiresAt"]
    );

    let backup = |code: &str| json!({ "data": { "email": "ada@example.com", "password": password(), "backupCode": code } });
    let recovery = "/api/identity/verify-backup-code";
    let (status, _, answer) = app.post(recovery, backup("AAAAA-AAAAA")).await?;
    assert_eq!((status, answer), refused(WRONG_BACKUP_CODE));
    let first = backup_codes.first().ok_or("no backup code")?;
    let (status, _, answer) = app.post(recovery, backup(first)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.refreshed.users(), [ADA, ADA]);
    let (_, misc) = split(answer);
    assert_eq!(
        keys(&misc),
        ["accessToken", "refreshToken", "refreshTokenExpiresAt"]
    );
    Ok(())
}

/// Node asks for a backup code only of an account that has a second step:
/// one that needs none, or has none set up, is told so.
async fn backup_codes_are_asked_only_of_an_account_with_a_second_step() -> TestResult {
    let app = App::new()?;
    let mut ada = sparse_ada(&app).await?;
    let backup = json!({ "data": {
        "email": "ada@example.com",
        "password": password(),
        "backupCode": "AAAAA-AAAAA",
    } });
    let recovery = "/api/identity/verify-backup-code";
    let (status, _, answer) = app.post(recovery, backup.clone()).await?;
    let not_enabled = "Two factor authentication is not enabled for this account.";
    assert_eq!((status, answer), refused(not_enabled));
    ada.enable_two_factor_auth = true;
    app.store.upsert_user(ada).await?;
    let (status, _, answer) = app.post(recovery, backup).await?;
    let not_set_up = "Two factor authentication is not set up for this account.";
    assert_eq!((status, answer), refused(not_set_up));
    Ok(())
}

async fn an_enrolment_is_offered_and_finished_as_node_does() -> TestResult {
    // A server reached over HTTPS offers the phone's passkey prompt too.
    let app = App::new()?;
    let mut ada = sparse_ada(&app).await?;
    ada.enable_two_factor_auth = true;
    app.store.upsert_user(ada).await?;
    let (status, _, answer) = app
        .post("/api/identity/login", credentials("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let pending = app.store.list_totp_authenticators(ADA).await?;
    let pending = pending.first().ok_or("no pending authenticator")?;
    let node = json!({
        "twoFactorEnrolmentRequired": true,
        "twoFactorAuthId": pending.id,
        "twoFactorOtpUrl": pending.otp_url,
        "mobilePasskeyEnrolment": true,
    });
    assert_eq!(split(answer).1, node);

    let enrol = |code: Option<&str>, authenticator: Option<&str>| {
        let mut data = json!({ "email": "ada@example.com", "password": password() });
        data["code"] = json!(code);
        data["twoFactorAuthId"] = json!(authenticator);
        json!({ "data": data })
    };
    let step = "/api/identity/verify-totp-enrolment";
    let right = code_now(&pending.secret)?;
    let (status, _, answer) = app.post(step, enrol(Some(&right), None)).await?;
    assert_eq!((status, answer), refused("Two factor auth id is required."));
    let (status, _, answer) = app.post(step, enrol(None, Some(&pending.id))).await?;
    assert_eq!((status, answer), refused("Code is required."));
    let gone = Uuid::new_v4().to_string();
    let (status, _, answer) = app.post(step, enrol(Some(&right), Some(&gone))).await?;
    assert_eq!((status, answer), refused(AUTHENTICATOR_GONE));
    let wrong = enrol(Some("000000"), Some(&pending.id));
    let (status, _, answer) = app.post(step, wrong).await?;
    assert_eq!((status, answer), refused(WRONG_CODE));
    let (status, _, answer) = app
        .post(step, enrol(Some(&right), Some(&pending.id)))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, misc) = split(answer);
    // The codes it minted, shown once, as `formatForDisplay` shows them.
    let codes = misc["backupCodes"].as_array().ok_or("no backup codes")?;
    assert_eq!(codes.len(), 10, "{misc}");
    for code in codes {
        let code = code.as_str().ok_or("not text")?;
        let (left, right) = code.split_once('-').ok_or(code.to_string())?;
        assert_eq!((left.len(), right.len()), (5, 5), "{code}");
    }
    assert!(misc.get("hasBackupCodes").is_none(), "{misc}");

    // Over HTTP there is no passkey prompt; an account holding backup codes
    // already is told it has some.
    let app = App::with_config(AuthConfig::new(HOST, HttpProtocol::Http, SECRET))?;
    let mut grace = user("grace@example.com", &password())?;
    grace.enable_two_factor_auth = true;
    let grace = app.store.upsert_user(grace).await?;
    let codes = generate_backup_codes(&grace.id, SECRET);
    let hashes: Vec<String> = codes.iter().map(|(_, hash)| hash.clone()).collect();
    app.store.add_backup_codes(&grace.id, &hashes).await?;
    let (_, _, answer) = app
        .post("/api/identity/login", credentials("grace@example.com"))
        .await?;
    let misc = split(answer).1;
    assert_eq!(
        keys(&misc),
        [
            "twoFactorAuthId",
            "twoFactorEnrolmentRequired",
            "twoFactorOtpUrl"
        ]
    );
    let pending = app.store.list_totp_authenticators(&grace.id).await?;
    let pending = pending.first().ok_or("no pending authenticator")?;
    let mut finish = json!({ "data": {
        "email": "grace@example.com",
        "password": password(),
        "twoFactorAuthId": pending.id,
    } });
    finish["data"]["code"] = json!(code_now(&pending.secret)?);
    let (status, _, answer) = app.post(step, finish).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, misc) = split(answer);
    assert_eq!(misc["hasBackupCodes"], json!(true), "{misc}");
    assert!(misc.get("backupCodes").is_none(), "{misc}");
    Ok(())
}

/// A sign-up whose new account must set up a second step first is not
/// signed in: Node tells the page so, for it to send its person to sign in.
async fn a_new_account_that_needs_a_second_step_is_sent_to_sign_in() -> TestResult {
    let app = App::new()?;
    app.store.set_global_settings(GlobalAuthSettings {
        require_two_factor_for_master_admins: true,
        ..GlobalAuthSettings::default()
    });
    let sign_up = json!({ "data": {
        "name": "Ada Lovelace",
        "email": "ada@example.com",
        "password": password(),
    } });
    let (status, headers, answer) = app.post("/api/identity/signup", sign_up).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (account, misc) = split(answer);
    assert_eq!(account["isMasterAdmin"], json!(true), "{account}");
    assert_eq!(misc, json!({ "twoFactorAuthRequired": true }));
    assert!(set_cookies(&headers).is_empty());
    // Not signed in, so its permissions are not built either.
    assert_eq!(app.refreshed.users(), Vec::<String>::new());
    Ok(())
}

async fn refresh(
    app: &App,
    body: Value,
    cookie: Option<&str>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/refresh-token")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let request = request.body(Body::from(serde_json::to_vec(&body)?))?;
    let (status, _, bytes) = app.send(request).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn signed_out(text: &str) -> (StatusCode, Value) {
    (StatusCode::UNAUTHORIZED, json!({ "message": text }))
}

async fn a_session_is_renewed_and_refused_as_node_does() -> TestResult {
    let app = App::new()?;
    let mut ada = sparse_ada(&app).await?;
    let (_, _, answer) = app
        .post("/api/identity/login", credentials("ada@example.com"))
        .await?;
    let first = split(answer).1["refreshToken"]
        .as_str()
        .ok_or("refresh token")?
        .to_string();

    let none = refresh(&app, json!({}), None).await?;
    assert_eq!(
        none,
        signed_out("You are signed out. Please sign in again.")
    );
    let (status, renewed) = refresh(&app, json!({ "refreshToken": first }), None).await?;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    assert_eq!(
        keys(&renewed),
        ["accessToken", "refreshToken", "refreshTokenExpiresAt"]
    );

    // The cookie is read first, as Node reads it.
    let second = renewed["refreshToken"].as_str().ok_or("refresh token")?;
    let cookie = format!("user-refresh-token={second}");
    let (status, renewed) = refresh(&app, json!({ "refreshToken": first }), Some(&cookie)).await?;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    // The first is spent once the one that replaced it has been renewed itself.
    let spent = refresh(&app, json!({ "refreshToken": first }), None).await?;
    assert_eq!(spent, signed_out("Session expired. Please sign in again."));

    let third = renewed["refreshToken"].as_str().ok_or("refresh token")?;
    ada.is_blocked = true;
    app.store.upsert_user(ada).await?;
    let blocked = refresh(&app, json!({ "refreshToken": third }), None).await?;
    let words = "Your account has been blocked. Please contact your administrator.";
    assert_eq!(blocked, signed_out(words));

    // An account removed: Node's tables end its sessions with it, so what
    // is left to renew is a session ended; with no such tables, the account
    // is found gone.
    let mut grace = user("grace@example.com", &password())?;
    grace.id = Uuid::new_v4().to_string();
    let grace = app.store.upsert_user(grace).await?;
    let (_, _, answer) = app
        .post("/api/identity/login", credentials("grace@example.com"))
        .await?;
    let token = split(answer).1["refreshToken"]
        .as_str()
        .ok_or("refresh token")?
        .to_string();
    app.store.remove_user(&grace.id);
    let gone = refresh(&app, json!({ "refreshToken": token }), None).await?;
    let words = if app.store.postgres().is_some() {
        "Session expired. Please sign in again."
    } else {
        "Account no longer exists."
    };
    assert_eq!(gone, signed_out(words));
    Ok(())
}

/// While the server requires single sign-on, a sign-in with a password or
/// with an emailed link is refused in Node's words for it
/// (`SSO_REQUIRED_SIGN_IN_MESSAGE`, a `BadDataException`), and a blocked
/// account in its own (`ExceptionMessages.UserBlocked`). Before, Rust
/// answered 406 "This server requires single sign-on." and "Account is
/// blocked.".
async fn sign_ins_refused_for_sso_or_a_block_say_so_in_nodes_words() -> TestResult {
    let app = App::new()?;
    // A server that can send email: one that cannot refuses the sign-in link.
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
        .upsert_user(user("ada@example.com", &password())?)
        .await?;
    let send = json!({ "data": { "email": "ada@example.com" } });
    app.post("/api/identity/send-magic-link", send).await?;
    let sent = app.outbox().await?;
    let link = sent.first().and_then(|mail| mail.link.clone());
    let link = link.ok_or("no sign-in link")?;
    let token = link.rsplit('/').next().ok_or("no token")?;
    let with_link = json!({ "data": { "magicLinkToken": token } });
    let link_sign_in = "/api/identity/login-with-magic-link";

    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    });
    let sso = "This server requires single sign-on (SSO). Sign in with SSO instead.";
    let password_sign_in = credentials("ada@example.com");
    let (status, _, answer) = app
        .post("/api/identity/login", password_sign_in.clone())
        .await?;
    assert_eq!((status, answer), refused(sso));
    let (status, _, answer) = app.post(link_sign_in, with_link.clone()).await?;
    assert_eq!((status, answer), refused(sso));

    let mut ada = app.account("ada@example.com").await?;
    ada.is_blocked = true;
    app.store.upsert_user(ada).await?;
    let blocked = "Your account has been blocked. Please contact your administrator.";
    let (status, _, answer) = app.post("/api/identity/login", password_sign_in).await?;
    assert_eq!((status, answer), refused(blocked));
    let (status, _, answer) = app.post(link_sign_in, with_link).await?;
    assert_eq!((status, answer), refused(blocked));
    Ok(())
}

ou_auth::twin_tests!(
    sign_ins_refused_for_sso_or_a_block_say_so_in_nodes_words,
    a_signed_in_account_is_answered_as_node_answers_it,
    a_second_step_is_asked_for_as_node_asks_for_it,
    backup_codes_that_cannot_be_counted_are_left_out,
    second_steps_are_refused_in_nodes_words,
    backup_codes_are_asked_only_of_an_account_with_a_second_step,
    an_enrolment_is_offered_and_finished_as_node_does,
    a_new_account_that_needs_a_second_step_is_sent_to_sign_in,
    a_session_is_renewed_and_refused_as_node_does,
);
