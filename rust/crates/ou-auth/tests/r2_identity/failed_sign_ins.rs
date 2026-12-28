//! Failed sign-ins to existing accounts, into the audit log (Node's `FailedSignInAuditLog`,
//! issue #6788): a wrong password, a wrong code, a blocked account and a refused single sign-on
//! each leave an entry for the account, after the answer - and the answer says nothing about
//! whether there is an account. Past the bound, attempts are counted into the next entry.

use crate::common::{user, App, Idp, TestResult, HOST, PROJECT, SECRET};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use ou_auth::crypto_tokens::{
    generate_totp_code, generate_totp_secret, totp_code_step, totp_otp_url,
};
use ou_auth::failed_sign_ins::FailedSignIns;
use ou_auth::passkeys::FailingChallengeStore;
use ou_auth::router::{IdentityStore, TotpAuthenticatorRecord};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_cache::LocalCacheBackend;
use ou_db_pg::session_audit::{SignInFailureAuditEvent, SignInFailureReason};
use ou_db_pg::RecordingAuditEmitter;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const ADA: &str = "ada@example.com";

fn password() -> String {
    ["Correct", "Horse", "Battery", "1"].join("-")
}

/// A server whose failed sign-ins are recorded in `recorder`'s audit log.
fn recorded_by(recorder: &Arc<RecordingAuditEmitter>) -> Result<App, Box<dyn std::error::Error>> {
    with_audit_log(App::new()?, recorder)
}

fn with_audit_log(
    app: App,
    recorder: &Arc<RecordingAuditEmitter>,
) -> Result<App, Box<dyn std::error::Error>> {
    let failed = FailedSignIns::new(recorder.clone(), Arc::new(LocalCacheBackend::new(100)));
    app.changed(|state| state.with_failed_sign_ins(failed))
}

/// What the audit log holds, once the work after the answers is done.
async fn recorded(
    app: &App,
    recorder: &RecordingAuditEmitter,
) -> Result<Vec<SignInFailureAuditEvent>, Box<dyn std::error::Error>> {
    app.outbox().await?;
    Ok(recorder.sign_in_failures())
}

fn reasons(events: &[SignInFailureAuditEvent]) -> Vec<(SignInFailureReason, Option<&str>)> {
    events
        .iter()
        .map(|event| (event.reason, event.sign_in_method.as_deref()))
        .collect()
}

async fn a_wrong_password_is_recorded_for_the_account_and_answered_as_for_no_account() -> TestResult
{
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let app = recorded_by(&recorder)?;
    let ada = app.store.upsert_user(user(ADA, &password())?).await?;
    let attempt =
        |email: &str| json!({ "data": { "email": email, "password": "Not-Her-Password-1" } });
    let for_ada = app.post("/api/identity/login", attempt(ADA)).await?;
    let for_nobody = app
        .post("/api/identity/login", attempt("nobody@example.com"))
        .await?;
    // The same answer, whether or not the address has an account.
    assert_eq!(for_ada.0, StatusCode::BAD_REQUEST);
    assert_eq!((for_ada.0, &for_ada.2), (for_nobody.0, &for_nobody.2));

    let events = recorded(&app, &recorder).await?;
    assert_eq!(
        reasons(&events),
        [(SignInFailureReason::WrongPassword, Some("Password"))]
    );
    let event = &events[0];
    assert_eq!(event.user_id.to_string(), ada.id);
    assert_eq!(event.failed_attempts, 1);
    assert_eq!(event.first_failed_at, None);
    // Nothing the person typed.
    assert!(!format!("{event:?}").contains("Not-Her-Password-1"));
    Ok(())
}

async fn a_blocked_account_is_recorded_once_its_password_is_proved() -> TestResult {
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let app = recorded_by(&recorder)?;
    let mut ada = user(ADA, &password())?;
    ada.is_blocked = true;
    app.store.upsert_user(ada).await?;
    let body = json!({ "data": { "email": ADA, "password": password() } });
    let (status, _, _) = app.post("/api/identity/login", body).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reasons(&recorded(&app, &recorder).await?),
        [(SignInFailureReason::AccountBlocked, Some("Password"))]
    );
    Ok(())
}

/// Ada, who signs in with an authenticator app: the app's secret.
async fn ada_with_an_app(app: &App) -> Result<String, Box<dyn std::error::Error>> {
    let mut ada = user(ADA, &password())?;
    ada.enable_two_factor_auth = true;
    let ada = app.store.upsert_user(ada).await?;
    let secret = generate_totp_secret();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: Uuid::new_v4().to_string(),
            user_id: ada.id.clone(),
            name: "Phone".to_string(),
            otp_url: totp_otp_url(&secret, ADA),
            secret: secret.clone(),
            is_verified: true,
        })
        .await?;
    Ok(secret)
}

async fn wrong_codes_at_the_second_step_are_recorded() -> TestResult {
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let app = recorded_by(&recorder)?;
    let secret = ada_with_an_app(&app).await?;
    let now = u64::try_from(Utc::now().timestamp())?;
    let wrong = (0..1_000)
        .map(|n| format!("{n:06}"))
        .find(|code| totp_code_step(&secret, code, now).is_none())
        .ok_or("every code is right")?;
    let with = |field: &str, code: &str| json!({ "data": { "email": ADA, "password": password(), field: code } });
    let (status, _, _) = app
        .post("/api/identity/verify-totp-auth", with("code", &wrong))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = app
        .post(
            "/api/identity/verify-backup-code",
            with("backupCode", "NOT-A-CODE"),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reasons(&recorded(&app, &recorder).await?),
        [
            (
                SignInFailureReason::WrongAuthenticatorCode,
                Some("Password")
            ),
            (SignInFailureReason::WrongBackupCode, Some("Password")),
        ]
    );
    Ok(())
}

/// While used codes cannot be kept no code signs in, and that is no failure
/// of whoever entered it.
async fn a_code_that_cannot_be_marked_as_used_signs_nobody_in_and_is_not_recorded() -> TestResult {
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let app = App::with_challenges(config, Arc::new(FailingChallengeStore))?;
    let app = with_audit_log(app, &recorder)?;
    let secret = ada_with_an_app(&app).await?;
    let code = generate_totp_code(&secret, u64::try_from(Utc::now().timestamp())?)?;
    let step = json!({ "data": { "email": ADA, "password": password(), "code": code } });
    let (status, headers, answer) = app.post("/api/identity/verify-totp-auth", step).await?;
    let message = "Unable to sign you in right now. Please try again shortly.";
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answer, json!({ "message": message }));
    assert!(!headers.contains_key(header::SET_COOKIE));
    assert_eq!(reasons(&recorded(&app, &recorder).await?), []);
    Ok(())
}

async fn attempts_past_the_bound_are_counted_into_the_next_entry() -> TestResult {
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let app = recorded_by(&recorder)?;
    app.store.upsert_user(user(ADA, &password())?).await?;
    // Twelve attempts, six from each of two clients: neither reaches the login limit (ten an
    // account from one client), and the account is counted wherever its attempts come from.
    let body = json!({ "data": { "email": ADA, "password": "Not-Her-Password-1" } });
    for client in ["203.0.113.1", "203.0.113.2"].iter().cycle().take(12) {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/identity/login")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", *client)
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let (status, _, _) = app.send(request).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "from {client}");
    }
    // Ten of an hour are recorded one by one; the rest wait for the account's next entry.
    let events = recorded(&app, &recorder).await?;
    assert_eq!(events.len(), 10);
    assert!(events.iter().all(|event| event.failed_attempts == 1));
    Ok(())
}

async fn a_refused_single_sign_on_names_the_projects_provider() -> TestResult {
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let app = recorded_by(&recorder)?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let mut blocked = user("blocked@example.com", "Blocked-Password-1")?;
    blocked.is_blocked = true;
    let blocked = app.store.upsert_user(blocked).await?;
    let (status, _, _) = app.saml_sign_in(&idp, "blocked@example.com").await?;
    assert_eq!(status, StatusCode::OK);
    // An address with no account signs nobody in, and leaves nothing.
    app.saml_sign_in(&idp, "nobody@example.com").await?;

    let events = recorded(&app, &recorder).await?;
    assert_eq!(
        reasons(&events),
        [(
            SignInFailureReason::AccountBlocked,
            Some("SAML single sign-on")
        )]
    );
    let event = &events[0];
    assert_eq!(event.user_id.to_string(), blocked.id);
    assert_eq!(event.sso_project_id, Uuid::parse_str(PROJECT).ok());
    assert!(event.sso_provider.is_some());
    Ok(())
}

async fn without_an_audit_log_nothing_is_counted() -> TestResult {
    let app = App::new()?;
    app.store.upsert_user(user(ADA, &password())?).await?;
    let body = json!({ "data": { "email": ADA, "password": "Not-Her-Password-1" } });
    let (status, _, _) = app.post("/api/identity/login", body).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(app.state.failed_sign_ins.is_none());
    Ok(())
}

ou_auth::twin_tests!(
    a_wrong_password_is_recorded_for_the_account_and_answered_as_for_no_account,
    a_blocked_account_is_recorded_once_its_password_is_proved,
    wrong_codes_at_the_second_step_are_recorded,
    a_code_that_cannot_be_marked_as_used_signs_nobody_in_and_is_not_recorded,
    attempts_past_the_bound_are_counted_into_the_next_entry,
    a_refused_single_sign_on_names_the_projects_provider,
    without_an_audit_log_nothing_is_counted,
);
