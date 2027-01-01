//! The credential routes' attempt limits, counted as Node's
//! `IdentityRateLimit` middleware counts them: in the route's own bucket,
//! per account from a client and per client, before the route reads
//! anything.

use crate::common::{user, App, NoFetcher, Refreshed, TestResult, HOST, SECRET};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use ou_auth::account_mail::InMemoryAccountMailer;
use ou_auth::attempt_limits::AttemptLimits;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::router::{build_identity_router, IdentityAppState, IdentityStore};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_security::{
    ClientIpResolver, DistinctRefusal, IdentityBucketConfig, IdentityRateLimit,
    IdentityRateLimitBucket as Bucket, IdentityRateLimitConfig, InMemoryRateLimitStore,
    ManualClock, RateLimitStore, RateLimitStoreError,
};
use serde_json::{json, Value};
use std::sync::Arc;

type Answer = (StatusCode, HeaderMap, Vec<u8>);

/// A moment 100 seconds before a 15-minute window ends.
const NOW_MS: u64 = 1_700_000_000_000;

/// The buckets the identity routes count in, each allowing one more
/// attempt than the last, so a route counting in the wrong one is caught.
const BUCKETS: [Bucket; 13] = [
    Bucket::Login,
    Bucket::StatusPageLogin,
    Bucket::DashboardPrivateUserLogin,
    Bucket::FormPrivateUserLogin,
    Bucket::TwoFactor,
    Bucket::BackupCode,
    Bucket::SignUp,
    Bucket::Passkey,
    Bucket::MobileSsoExchange,
    Bucket::RefreshToken,
    Bucket::MagicLink,
    Bucket::SignUpInvitation,
    Bucket::VerificationEmailResend,
];

/// A store that cannot be reached.
#[derive(Debug)]
struct Unreachable;

fn down() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable("unreachable".to_string())
}

#[async_trait]
impl RateLimitStore for Unreachable {
    fn now_ms(&self) -> u64 {
        NOW_MS
    }
    async fn get_count(&self, _: &str) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }
    async fn increment_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }
    async fn decrement_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }
    async fn check_and_add_distinct(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(down())
    }
    async fn claim_once(&self, _: &str, _: &str, _: u64) -> Result<bool, RateLimitStoreError> {
        Err(down())
    }
}

/// Limits of `(bucket, per account from a client, per client)`, each over
/// a 15-minute window.
fn limits(buckets: impl IntoIterator<Item = (Bucket, u64, u64)>) -> IdentityRateLimitConfig {
    let buckets = buckets
        .into_iter()
        .map(|(bucket, per_account_limit, per_ip_limit)| {
            let config = IdentityBucketConfig {
                window_seconds: 900,
                per_account_limit,
                per_ip_limit,
            };
            (bucket, config)
        })
        .collect();
    IdentityRateLimitConfig { buckets }
}

/// How many attempts `bucket` allows a client in [`BUCKETS`]' limits.
fn allowance(bucket: Bucket) -> u64 {
    let position = BUCKETS.iter().position(|b| *b == bucket).unwrap_or(0);
    u64::try_from(position).unwrap_or(0) + 1
}

/// A server whose attempts are counted in `store` by `config`, a client
/// told by the address its one proxy saw.
fn counting_in(
    store: Arc<dyn RateLimitStore>,
    config: IdentityRateLimitConfig,
) -> Result<App, Box<dyn std::error::Error>> {
    let server = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let accounts = ou_auth::testing::store(&server);
    let mailer = Arc::new(InMemoryAccountMailer::new());
    let counts = Arc::new(IdentityRateLimit::new(store, config));
    let refreshed = Arc::new(Refreshed::new(accounts.clone()));
    let state = IdentityAppState::new(
        server,
        accounts.clone(),
        Arc::new(InMemoryChallengeStore::new()),
        Arc::new(NoFetcher),
    )?
    .with_mailer(mailer.clone())
    .with_attempt_limits(AttemptLimits::new(counts, ClientIpResolver::new(1)))
    .with_permission_refresher(refreshed.clone());
    let state = Arc::new(state);
    Ok(App {
        router: build_identity_router(state.clone()),
        state,
        store: accounts,
        mailer,
        refreshed,
    })
}

/// A server counting `config`'s attempts from [`NOW_MS`] on.
fn counting(config: IdentityRateLimitConfig) -> Result<App, Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualClock::new(NOW_MS));
    counting_in(Arc::new(InMemoryRateLimitStore::with_clock(clock)), config)
}

/// An attempt at `uri` from `client`, with `body` of `content_type`.
async fn attempt_with(
    app: &App,
    uri: &str,
    client: &str,
    content_type: &str,
    body: impl Into<Body>,
) -> Result<Answer, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, content_type)
        .header("x-forwarded-for", client)
        .body(body.into())?;
    app.send(request).await
}

/// An attempt at `uri` from `client`, posting `body` as JSON.
async fn attempt(
    app: &App,
    uri: &str,
    client: &str,
    body: Value,
) -> Result<Answer, Box<dyn std::error::Error>> {
    let body = serde_json::to_vec(&body)?;
    attempt_with(app, uri, client, "application/json", body).await
}

/// Whether `answer` is Node's refusal of an attempt over `bucket`'s limit:
/// 429, told to come back when the window ends.
fn is_over_limit(answer: &Answer, bucket: Bucket) -> Result<bool, Box<dyn std::error::Error>> {
    let (status, headers, body) = answer;
    let retry_after = headers.get(header::RETRY_AFTER).map(|v| v.to_str());
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let message = bucket.refusal_messages().0;
    Ok(*status == StatusCode::TOO_MANY_REQUESTS
        && retry_after.transpose()? == Some("100")
        && body == json!({ "message": message }))
}

async fn each_credential_route_counts_its_attempts_in_nodes_bucket() -> TestResult {
    let app = counting(limits(BUCKETS.iter().map(|b| {
        let allowed = allowance(*b);
        (*b, allowed, allowed)
    })))?;
    let id = "6f1e2d3c-4b5a-4968-8776-655443322110";
    let routes = [
        ("/api/identity/login".to_string(), Bucket::Login),
        (format!("/api/identity/reseller/auth/{id}"), Bucket::Login),
        ("/status-page/login".to_string(), Bucket::StatusPageLogin),
        (
            format!("/api/dashboard/private-user/login/{id}"),
            Bucket::DashboardPrivateUserLogin,
        ),
        (
            format!("/api/form/private-user/login/{id}"),
            Bucket::FormPrivateUserLogin,
        ),
        (
            "/api/identity/verify-totp-auth".to_string(),
            Bucket::TwoFactor,
        ),
        (
            "/api/identity/verify-webauthn-auth".to_string(),
            Bucket::TwoFactor,
        ),
        (
            "/api/identity/security-key-sign-in-options".to_string(),
            Bucket::TwoFactor,
        ),
        (
            "/api/identity/verify-totp-enrolment".to_string(),
            Bucket::TwoFactor,
        ),
        (
            "/api/identity/security-key-enrolment-options".to_string(),
            Bucket::TwoFactor,
        ),
        (
            "/api/identity/verify-security-key-enrolment".to_string(),
            Bucket::TwoFactor,
        ),
        (
            "/api/identity/verify-backup-code".to_string(),
            Bucket::BackupCode,
        ),
        ("/api/identity/signup".to_string(), Bucket::SignUp),
        (
            "/api/identity/mobile-passkey-enrolment-options".to_string(),
            Bucket::Passkey,
        ),
        (
            "/api/identity/passkey-login-options".to_string(),
            Bucket::Passkey,
        ),
        ("/api/identity/passkey-login".to_string(), Bucket::Passkey),
        (
            "/api/identity/mobile-passkey-exchange".to_string(),
            Bucket::Passkey,
        ),
        (
            "/api/identity/mobile-sso-exchange".to_string(),
            Bucket::MobileSsoExchange,
        ),
        (
            "/api/identity/refresh-token".to_string(),
            Bucket::RefreshToken,
        ),
        (
            "/api/identity/login-with-magic-link".to_string(),
            Bucket::MagicLink,
        ),
        (
            "/api/identity/sign-up-invitation".to_string(),
            Bucket::SignUpInvitation,
        ),
        (
            "/api/identity/sign-up-invitation/sso".to_string(),
            Bucket::SignUpInvitation,
        ),
        (
            "/api/identity/invitation-sso-sign-in".to_string(),
            Bucket::SignUpInvitation,
        ),
        (
            "/api/identity/resend-verification-email".to_string(),
            Bucket::VerificationEmailResend,
        ),
    ];
    for (index, (route, bucket)) in routes.iter().enumerate() {
        let client = format!("198.51.100.{}", index + 1);
        for _ in 0..allowance(*bucket) {
            let answer = attempt(&app, route, &client, json!({})).await?;
            assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS, "{route}");
        }
        let answer = attempt(&app, route, &client, json!({})).await?;
        assert!(is_over_limit(&answer, *bucket)?, "{route}: {answer:?}");
    }

    // A route mounted twice counts the same attempts at both.
    let client = "198.51.100.200";
    let answer = attempt(&app, "/api/identity/login", client, json!({})).await?;
    assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    let answer = attempt(&app, "/login", client, json!({})).await?;
    assert!(is_over_limit(&answer, Bucket::Login)?, "{answer:?}");
    for _ in 0..allowance(Bucket::StatusPageLogin) {
        let answer = attempt(&app, "/api/identity/status-page/login", client, json!({})).await?;
        assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    }
    let answer = attempt(&app, "/status-page/login", client, json!({})).await?;
    assert!(
        is_over_limit(&answer, Bucket::StatusPageLogin)?,
        "{answer:?}"
    );

    // A route Node does not limit this way is not counted.
    for _ in 0..3 {
        let answer = attempt(&app, "/api/identity/forgot-password", client, json!({})).await?;
        assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    }
    Ok(())
}

async fn an_account_is_counted_from_each_client_and_a_client_across_accounts() -> TestResult {
    let app = counting(limits([(Bucket::Login, 2, 4)]))?;
    let login = "/api/identity/login";
    let (first, second) = ("203.0.113.1", "203.0.113.2");
    let as_text = json!({ "data": { "email": "ada@example.com" } });
    let as_email =
        json!({ "data": { "email": { "_type": "Email", "value": " Ada@Example.COM " } } });

    for _ in 0..2 {
        let answer = attempt(&app, login, first, as_text.clone()).await?;
        assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    }
    // The account's third attempt from the client, however its address is
    // written, is one too many.
    let answer = attempt(&app, login, first, as_email.clone()).await?;
    assert!(is_over_limit(&answer, Bucket::Login)?, "{answer:?}");
    // From another client, the account has its allowance.
    let answer = attempt(&app, login, second, as_email).await?;
    assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);

    // The client's fourth attempt goes on, for another account; its fifth
    // is refused whoever it names, the top-level address read as well.
    let answer = attempt(&app, login, first, json!({ "email": "bob@example.com" })).await?;
    assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    let answer = attempt(&app, login, first, json!({ "email": "cy@example.com" })).await?;
    assert!(is_over_limit(&answer, Bucket::Login)?, "{answer:?}");

    // The addresses of one IPv6 /64 share ten times a client's allowance.
    let app = counting(limits([(Bucket::Login, 1, 1)]))?;
    for host in 1..=10 {
        let client = format!("2001:db8::{host:x}");
        let answer = attempt(&app, login, &client, as_text.clone()).await?;
        assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS, "{client}");
    }
    let answer = attempt(&app, login, "2001:db8::b", as_text.clone()).await?;
    assert!(is_over_limit(&answer, Bucket::Login)?, "{answer:?}");
    let answer = attempt(&app, login, "2001:db8::c", as_text).await?;
    assert!(is_over_limit(&answer, Bucket::Login)?, "{answer:?}");
    Ok(())
}

async fn every_attempt_is_refused_while_the_count_cannot_be_kept() -> TestResult {
    let app = counting_in(Arc::new(Unreachable), limits([]))?;
    let routes = [
        ("/api/identity/login", Bucket::Login),
        ("/api/identity/login", Bucket::Login),
        ("/api/identity/signup", Bucket::SignUp),
        ("/api/identity/refresh-token", Bucket::RefreshToken),
        (
            "/api/identity/resend-verification-email",
            Bucket::VerificationEmailResend,
        ),
    ];
    for (route, bucket) in routes {
        let (status, headers, body) = attempt(&app, route, "192.0.2.1", json!({})).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{route}");
        assert_eq!(headers.get(header::RETRY_AFTER), None, "{route}");
        let message = bucket.refusal_messages().1;
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(body, json!({ "message": message }), "{route}");
    }
    Ok(())
}

async fn a_body_express_would_refuse_is_not_counted() -> TestResult {
    let app = counting(limits([(Bucket::Login, 1, 5)]))?;
    let login = "/api/identity/login";
    let client = "192.0.2.7";
    let json = "application/json";

    // JSON that does not parse, or whose top level is no object or array,
    // which Express's strict parser refuses before the limit sees it.
    for refused in ["{", "\"ada@example.com\"", "42"] {
        let answer = attempt_with(&app, login, client, json, refused).await?;
        assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    }
    // A body over what the route takes is refused as the route refuses it.
    let oversized = vec![b' '; 2 * 1024 * 1024 + 1];
    let answer = attempt_with(&app, login, client, json, oversized).await?;
    assert_eq!(answer.0, StatusCode::PAYLOAD_TOO_LARGE);

    // An empty body names no account, and counts: had any of those been
    // counted, under no account too, the first would be refused.
    let answer = attempt_with(&app, login, client, json, Body::empty()).await?;
    assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    let answer = attempt_with(&app, login, client, json, Body::empty()).await?;
    assert!(is_over_limit(&answer, Bucket::Login)?, "{answer:?}");

    // A form's fields are read as Express's form parser reads them.
    let other = "192.0.2.8";
    let form = "application/x-www-form-urlencoded";
    let answer = attempt_with(&app, login, other, form, "email=ada%40example.com").await?;
    assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    let answer = attempt(&app, login, other, json!({ "email": "bob@example.com" })).await?;
    assert_ne!(answer.0, StatusCode::TOO_MANY_REQUESTS);
    let answer = attempt(&app, login, other, json!({ "email": "ada@example.com" })).await?;
    assert!(is_over_limit(&answer, Bucket::Login)?, "{answer:?}");
    Ok(())
}

/// Whatever a body says it is, an attempt counts for the account whose password the route tries:
/// what the route reads as JSON, the count does not read as a form.
async fn an_attempt_counts_for_the_account_that_the_route_tries() -> TestResult {
    let app = counting(limits([(Bucket::Login, 1, 1000)]))?;
    let login = "/api/identity/login";
    let client = "192.0.2.7";
    let right = ["Correct", "Horse", "Battery", "1"].join("-");
    let types = [
        "application/json",
        "application/json; charset=utf-8",
        "Application/JSON;charset=utf-8",
        "application/vnd.api+json",
        "application/json+x",
        "application/x-www-form-urlencoded+json",
        "application/x-www-form-urlencoded+json; charset=utf-8",
    ];
    for (number, content_type) in types.into_iter().enumerate() {
        let tried = format!("ada{number}@example.com");
        app.store.upsert_user(user(&tried, &right)?).await?;
        let wrong = |named: &str| {
            let body = json!({
                "email": tried, "password": "Wrong-Horse-1", "note": format!("&email={named}&"),
            });
            serde_json::to_vec(&body)
        };
        let answer = attempt_with(&app, login, client, content_type, wrong("bob@x.example")?);
        let (status, _, body) = answer.await?;
        let body = String::from_utf8(body)?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{content_type}: {body}");
        assert!(body.contains("password"), "{content_type}: {body}");
        let answer = attempt_with(&app, login, client, content_type, wrong("cy@x.example")?);
        let answer = answer.await?;
        assert!(
            is_over_limit(&answer, Bucket::Login)?,
            "{content_type}: {answer:?}"
        );
    }
    Ok(())
}

/// However its address is typed, an account has one count: whatever blank the route cuts off, the
/// count does too.
async fn an_account_has_one_count_however_its_address_is_typed() -> TestResult {
    let app = counting(limits([(Bucket::Login, 2, 1000)]))?;
    let (login, client) = ("/api/identity/login", "192.0.2.7");
    let right = ["Correct", "Horse", "Battery", "1"].join("-");
    for (number, blank) in [" ", "\t", "\u{a0}", "\u{85}"].into_iter().enumerate() {
        let address = format!("ada{number}@example.com");
        app.store.upsert_user(user(&address, &right)?).await?;
        let typed = format!("{blank}{address}{blank}");
        let tries = |email: &str, password: &str| json!({ "email": email, "password": password });
        let (status, ..) = attempt(&app, login, client, tries(&typed, &right)).await?;
        assert_eq!(status, StatusCode::OK, "{typed:?}");
        let (status, ..) = attempt(&app, login, client, tries(&address, "Wrong-Horse-1")).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{typed:?}");
        let answer = attempt(&app, login, client, tries(&typed, "Wrong-Horse-2")).await?;
        assert!(
            is_over_limit(&answer, Bucket::Login)?,
            "{typed:?}: {answer:?}"
        );
    }
    Ok(())
}

ou_auth::twin_tests!(
    each_credential_route_counts_its_attempts_in_nodes_bucket,
    an_attempt_counts_for_the_account_that_the_route_tries,
    an_account_has_one_count_however_its_address_is_typed,
    an_account_is_counted_from_each_client_and_a_client_across_accounts,
    every_attempt_is_refused_while_the_count_cannot_be_kept,
    a_body_express_would_refuse_is_not_counted,
);
