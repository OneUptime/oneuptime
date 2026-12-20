//! The emails the identity routes send to an address their caller names,
//! counted as Node's `PublicMessageRateLimit` counts them: per client and per
//! address, under Node's keys, refused in Node's words with when to come
//! back, and let through uncounted while the count cannot be kept. The
//! mailboxes, keys, settings and words here are what Node's own code gives.

use crate::common::{user, App, Logs, TestResult, HOST, SECRET};
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::message_limits::{
    mailbox, MessageKind, MessageLimitConfig, MessageLimits, ONE_EMAIL_ADDRESS_MESSAGE,
};
use ou_auth::router::{
    IdentityStore, PrivateResourceConfig, PrivateResourceKind, PrivateUserRecord,
};
use ou_auth::server_sending::ServerEmailConfig;
use ou_auth::sign_up_attempt::{self, SignUpAttemptKind};
use ou_auth::verification_resend::generate_sign_up_resend_token;
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use ou_config::EnvSource;
use ou_security::{
    ClientIpResolver, DistinctRefusal, InMemoryRateLimitStore, ManualClock, RateLimitStore,
    RateLimitStoreError,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

type Answer = (StatusCode, HeaderMap, Value);

/// A moment 100 seconds before a quarter of an hour ends, and 2800 seconds
/// before an hour does.
const NOW_MS: u64 = 1_700_000_000_000;
/// The quarter of an hour, and the hour, of `NOW_MS`: the windows' indexes.
const QUARTER: u64 = 1_888_888;
const HOUR: u64 = 472_222;
const ADA: &str = "ada@example.com";
const EVE: &str = "eve@example.com";
/// What Node counts each address under (`getContactKey`).
const ADA_KEY: &str = concat!("9b62a3a2bce7c868", "f30d60f0818e84d2");
const EVE_KEY: &str = concat!("3f67f2c323b1d1d4", "d0a49dad44d6481d");
const ADA_LOVELACE_AT_GMAIL_KEY: &str = concat!("6e733dcc8bdce759", "7ff542ba35fa97eb");
const STATUS_PAGE: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const DASHBOARD: &str = "1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e";
const FORM: &str = "2c3d4e5f-6a7b-4c8d-ae9f-1a2b3c4d5e6f";

/// The password the accounts here have, made at run time.
fn password() -> String {
    ["Message", "Limit", "Password", "5"].join("-")
}

/// A self-hosted server.
fn self_hosted() -> AuthConfig {
    AuthConfig::new(HOST, HttpProtocol::Https, SECRET)
}

/// OneUptime's cloud (`IsBillingEnabled`).
fn cloud() -> AuthConfig {
    let mut config = self_hosted();
    config.is_billing_enabled = true;
    config
}

/// `(per client, per address)` for every kind, over Node's windows.
fn limits(per_client: u64, per_address: u64) -> MessageLimitConfig {
    MessageLimitConfig {
        client_window_seconds: 900,
        address_window_seconds: 3600,
        limits: MessageKind::ALL
            .into_iter()
            .map(|kind| (kind, (per_client, per_address)))
            .collect(),
        ..MessageLimitConfig::default()
    }
}

/// A store whose counts can be lost, or kept but never taken back.
#[derive(Debug)]
struct Faulty {
    counts: InMemoryRateLimitStore,
    is_counting_down: bool,
}

fn down() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable("unreachable".to_string())
}

impl Faulty {
    /// One that cannot be reached at all.
    fn unreachable() -> Self {
        Self {
            counts: InMemoryRateLimitStore::new(),
            is_counting_down: true,
        }
    }

    /// One that counts, but cannot give a count back.
    fn keeping() -> Self {
        Self {
            counts: InMemoryRateLimitStore::new(),
            is_counting_down: false,
        }
    }
}

#[async_trait]
impl RateLimitStore for Faulty {
    fn now_ms(&self) -> u64 {
        NOW_MS
    }
    async fn get_count(&self, key: &str) -> Result<u64, RateLimitStoreError> {
        match self.is_counting_down {
            true => Err(down()),
            false => self.counts.get_count(key).await,
        }
    }
    async fn increment_by(&self, key: &str, by: u64, ttl: u64) -> Result<u64, RateLimitStoreError> {
        match self.is_counting_down {
            true => Err(down()),
            false => self.counts.increment_by(key, by, ttl).await,
        }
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

/// A server (`config`) whose messages are counted in `store` by `limits`,
/// each client told by the address its `hops` proxies saw.
fn counting_in(
    config: AuthConfig,
    store: Arc<dyn RateLimitStore>,
    limits: MessageLimitConfig,
    hops: usize,
) -> Result<App, Box<dyn std::error::Error>> {
    let resolver = ClientIpResolver::new(hops);
    App::with_message_limits(config, MessageLimits::new(store, limits, resolver))
}

/// A server counting `limits` from [`NOW_MS`] on, and its counts.
fn counting(
    config: AuthConfig,
    limits: MessageLimitConfig,
) -> Result<(App, Arc<InMemoryRateLimitStore>), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualClock::new(NOW_MS));
    let counts = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    Ok((counting_in(config, counts.clone(), limits, 1)?, counts))
}

/// `request`, answered.
async fn answer(app: &App, request: Request<Body>) -> Result<Answer, Box<dyn std::error::Error>> {
    let (status, headers, bytes) = app.send(request).await?;
    let body = match bytes.is_empty() {
        true => Value::Null,
        false => serde_json::from_slice(&bytes)?,
    };
    Ok((status, headers, body))
}

/// `body` posted to `path` as JSON, by way of a proxy that saw `client`.
fn posted(
    path: &str,
    client: &str,
    body: &Value,
) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    Ok(Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", client)
        .body(Body::from(serde_json::to_vec(body)?))?)
}

/// `body` posted to `path` from `client`, as its one proxy saw it.
async fn post_from(
    app: &App,
    path: &str,
    client: &str,
    body: Value,
) -> Result<Answer, Box<dyn std::error::Error>> {
    answer(app, posted(path, client, &body)?).await
}

/// Node's refusal of a message over a limit: `429`, in `error` (the route
/// throws it), saying when to come back.
fn assert_refused(answer: Answer, words: &str, retry_after: &str) -> TestResult {
    let (status, headers, body) = answer;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body, json!({ "error": words }));
    let told = headers.get(header::RETRY_AFTER).map(|v| v.to_str());
    assert_eq!(told.transpose()?, Some(retry_after));
    Ok(())
}

/// The key Node counts `kind`'s messages for `client` under, this quarter.
fn client_count(kind: MessageKind, client: &str) -> String {
    format!("pubmsg:rl:{}:c:{client}:{QUARTER}", kind.as_str())
}

/// The key Node counts `kind`'s messages to the address it hashes to
/// `address` under, this hour.
fn address_count(kind: MessageKind, address: &str) -> String {
    format!("pubmsg:rl:{}:k:{address}:{HOUR}", kind.as_str())
}

/// The routes that email an address their caller names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    ForgotPassword,
    MagicLink,
    SsoSignInLinks,
    UnverifiedSignIn,
    CloudSignUp,
    SelfHostedSignUp,
    SignUpResend,
    StatusPageForgotPassword,
    StatusPageMagicLink,
    DashboardForgotPassword,
    FormForgotPassword,
}

impl Route {
    /// What Node counts its messages as.
    fn kind(self) -> MessageKind {
        match self {
            Self::ForgotPassword => MessageKind::PasswordReset,
            Self::MagicLink => MessageKind::MagicLink,
            Self::SsoSignInLinks => MessageKind::SsoSignInLinks,
            Self::UnverifiedSignIn
            | Self::CloudSignUp
            | Self::SelfHostedSignUp
            | Self::SignUpResend => MessageKind::SignUpEmail,
            Self::StatusPageForgotPassword => MessageKind::StatusPagePasswordReset,
            Self::StatusPageMagicLink => MessageKind::StatusPageMagicLink,
            Self::DashboardForgotPassword | Self::FormForgotPassword => {
                MessageKind::PrivateUserPasswordReset
            }
        }
    }

    /// The server it is on.
    fn server(self) -> AuthConfig {
        match self {
            Self::CloudSignUp | Self::SignUpResend => cloud(),
            _ => self_hosted(),
        }
    }

    /// What it answers a request let through, and how many emails go.
    fn let_through(self) -> (StatusCode, usize) {
        match self {
            Self::SsoSignInLinks | Self::SelfHostedSignUp => (StatusCode::OK, 0),
            Self::UnverifiedSignIn => (StatusCode::BAD_REQUEST, 1),
            _ => (StatusCode::OK, 1),
        }
    }

    /// How many emails it has sent: a private page's, dashboard's or form's reader is sent one
    /// mail of the resource's own, every other route an account mail.
    async fn sent(self, app: &App) -> Result<usize, Box<dyn std::error::Error>> {
        Ok(match self {
            Self::StatusPageForgotPassword
            | Self::StatusPageMagicLink
            | Self::DashboardForgotPassword
            | Self::FormForgotPassword => app.extended_outbox().await?.len(),
            _ => app.outbox().await?.len(),
        })
    }

    /// What a request for `email` needs kept first, and its path and body.
    async fn prepare(
        self,
        app: &App,
        email: &str,
    ) -> Result<(String, Value), Box<dyn std::error::Error>> {
        let data = json!({ "email": email });
        Ok(match self {
            Self::ForgotPassword | Self::MagicLink => {
                // A server that can send email: one that cannot refuses every link.
                sends_email(app);
                app.store.upsert_user(user(email, &password())?).await?;
                let name = match self {
                    Self::ForgotPassword => "forgot-password",
                    _ => "send-magic-link",
                };
                (format!("/api/identity/{name}"), json!({ "data": data }))
            }
            Self::SsoSignInLinks => {
                sends_email(app);
                (
                    "/api/identity/send-sso-sign-in-links".to_string(),
                    json!({ "data": data }),
                )
            }
            Self::UnverifiedSignIn => {
                let mut account = user(email, &password())?;
                account.is_email_verified = false;
                app.store.upsert_user(account).await?;
                let data = json!({ "email": email, "password": password() });
                ("/api/identity/login".to_string(), json!({ "data": data }))
            }
            Self::CloudSignUp | Self::SelfHostedSignUp => {
                let password = json!({ "_type": "HashedString", "value": password() });
                let data = json!({ "email": email, "name": "Ada Lovelace", "password": password });
                ("/api/identity/signup".to_string(), json!({ "data": data }))
            }
            Self::SignUpResend => {
                let mut account = user(email, &password())?;
                account.is_email_verified = false;
                let account = app.store.upsert_user(account).await?;
                let attempt = sign_up_attempt::new_attempt_id();
                let challenges = &*app.state.challenges;
                let kind = SignUpAttemptKind::NewAccount;
                sign_up_attempt::record(challenges, &attempt, &account.id, kind).await?;
                let key = &app.state.config.token_signing_key;
                let issued = Utc::now() - Duration::minutes(10);
                let token = generate_sign_up_resend_token(key, email, &attempt, issued);
                let data = json!({ "resendToken": token });
                let path = "/api/identity/resend-verification-email";
                (path.to_string(), json!({ "data": data }))
            }
            Self::StatusPageForgotPassword | Self::StatusPageMagicLink => {
                let kind = PrivateResourceKind::StatusPage;
                private_user(app, kind, STATUS_PAGE, email).await?;
                let name = match self {
                    Self::StatusPageForgotPassword => "forgot-password",
                    _ => "send-magic-link",
                };
                let data = json!({ "email": email, "statusPageId": STATUS_PAGE });
                (format!("/status-page/{name}"), json!({ "data": data }))
            }
            Self::DashboardForgotPassword => {
                private_user(app, PrivateResourceKind::Dashboard, DASHBOARD, email).await?;
                let path = format!("/api/dashboard/private-user/forgot-password/{DASHBOARD}");
                (path, json!({ "data": data }))
            }
            Self::FormForgotPassword => {
                private_user(app, PrivateResourceKind::Form, FORM, email).await?;
                let path = format!("/api/form/private-user/forgot-password/{FORM}");
                (path, json!({ "data": data }))
            }
        })
    }
}

/// `kind`'s `resource_id`, which signs its visitors in with a password or
/// an emailed link, and its private user at `email`.
async fn private_user(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    email: &str,
) -> TestResult {
    app.store.seed_private_resource(PrivateResourceConfig {
        kind,
        resource_id: resource_id.to_string(),
        project_id: resource_id.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://status.example.com/".to_string(),
        name: "Acme Status".to_string(),
        allow_magic_link_sign_in: true,
    });
    let salt = PasswordHash::generate_salt();
    let user = PrivateUserRecord {
        id: uuid::Uuid::new_v4().to_string(),
        kind,
        resource_id: resource_id.to_string(),
        project_id: resource_id.to_string(),
        email: email.to_string(),
        password_hash: PasswordHash::hash(&password(), &salt, SECRET)?,
        password_salt: Some(salt),
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    app.store.upsert_private_user(user).await?;
    Ok(())
}

/// What Node's `forEmail` gave each of these: the mailbox counted, or
/// `None` where it refused to count it as one.
#[test]
fn an_address_is_counted_as_the_mailbox_node_counts() -> TestResult {
    let longest = format!("{}@{}.com", "a".repeat(64), "b".repeat(185));
    let too_long = format!("{}@{}.com", "a".repeat(64), "b".repeat(186));
    let counted: [(&str, Option<&str>); 32] = [
        ("ada@example.com", Some("ada@example.com")),
        ("  Ada@Example.COM ", Some("ada@example.com")),
        ("ada+news@example.com", Some("ada@example.com")),
        ("+ada@example.com", Some("+ada@example.com")),
        ("ada+@example.com", Some("ada@example.com")),
        ("a.d.a+x+y@example.com", Some("a.d.a@example.com")),
        (
            "Ada.Lovelace+news@GoogleMail.com",
            Some("adalovelace@gmail.com"),
        ),
        ("a.da@gmail.com", Some("ada@gmail.com")),
        ("ada@mail.gmail.com", Some("ada@mail.gmail.com")),
        ("o'brien@example.co.uk", Some("o'brien@example.co.uk")),
        (
            "x!#$%&'*/=?^_`{|}~-@a-b.example",
            Some("x!#$%&'*/=?^_`{|}~-@a-b.example"),
        ),
        ("\u{212A}elvin@example.com", Some("kelvin@example.com")),
        ("\u{FEFF}ada@example.com\u{A0}", Some("ada@example.com")),
        ("ada@example.com, eve@example.com", None),
        ("Ada <ada@example.com>", None),
        ("\"ada lovelace\"@example.com", None),
        ("ada@[127.0.0.1]", None),
        ("ada@localhost", None),
        ("ada@example.com.", None),
        ("ada@-example.com", None),
        ("ada@example-.com", None),
        ("ada..lovelace@example.com", None),
        (".ada@example.com", None),
        ("ada.@example.com", None),
        ("ada@@example.com", None),
        ("a@b@example.com", None),
        ("ada@exa_mple.com", None),
        ("\u{E9}@example.com", None),
        ("\u{85}ada@example.com", None),
        (&longest, Some(&longest)),
        (&too_long, None),
        ("", None),
    ];
    for (email, expected) in counted {
        match (mailbox(email), expected) {
            (Ok(mailbox), Some(expected)) => assert_eq!(mailbox, expected, "{email:?}"),
            (Err(refusal), None) => {
                assert_eq!(refusal.status_code(), StatusCode::BAD_REQUEST);
                assert_eq!(refusal.to_string(), ONE_EMAIL_ADDRESS_MESSAGE);
                assert!(matches!(refusal, AuthError::Thrown { .. }), "{email:?}");
            }
            (counted, expected) => {
                return Err(format!("{email:?}: {counted:?}, where Node gives {expected:?}").into())
            }
        }
    }
    Ok(())
}

/// The limits Node's `parseIntEnvVar` read from these settings.
#[test]
fn the_limits_are_read_as_node_reads_them() -> TestResult {
    let name = |setting: &str| format!("PUBLIC_MESSAGE_RATE_LIMIT_{setting}");
    let settings = [
        ("WINDOW_SECONDS", " 7 "),
        ("PER_CONTACT_WINDOW_SECONDS", "0"),
        ("STATUS_PAGE_PASSWORD_RESETS_PER_IP", "-3"),
        ("STATUS_PAGE_PASSWORD_RESETS_PER_CONTACT", "1.5"),
        ("STATUS_PAGE_MAGIC_LINKS_PER_IP", "9007199254740993"),
        ("STATUS_PAGE_MAGIC_LINKS_PER_CONTACT", "007"),
        ("PRIVATE_USER_PASSWORD_RESETS_PER_IP", "abc"),
        ("PRIVATE_USER_PASSWORD_RESETS_PER_CONTACT", "+5"),
        ("PASSWORD_RESETS_PER_IP", "9007199254740991"),
        ("PASSWORD_RESETS_PER_CONTACT", "-0"),
        ("MAGIC_LINKS_PER_IP", "   "),
        ("MAGIC_LINKS_PER_CONTACT", "2"),
        ("SSO_SIGN_IN_LINKS_PER_IP", "-"),
        ("SSO_SIGN_IN_LINKS_PER_CONTACT", "99999999999999999999"),
        ("SIGN_UP_EMAILS_PER_IP", "\t12"),
        ("SIGN_UP_EMAILS_PER_CONTACT", "\u{663}"),
        ("FORM_FOLLOW_UP_INVITES_PER_IP", "15"),
        ("FORM_FOLLOW_UP_INVITES_PER_CONTACT", "3"),
        ("ENTERPRISE_LICENSE_PAGE_LINKS_PER_IP", "8"),
        ("ENTERPRISE_LICENSE_PAGE_LINKS_PER_CONTACT", "2"),
        ("INVITATIONS_PER_CONTACT_IN_PROJECT", "4"),
        ("INVITATIONS_PER_CONTACT", "0"),
    ];
    let env = EnvSource::from_pairs(settings.map(|(setting, value)| (name(setting), value)));
    let (logs, _guard) = Logs::record();
    let read = MessageLimitConfig::from_env(&env);
    let expected = [
        (MessageKind::StatusPagePasswordReset, (30, 5)),
        (MessageKind::StatusPageMagicLink, (30, 7)),
        (MessageKind::PrivateUserPasswordReset, (30, 5)),
        (MessageKind::PasswordReset, (9_007_199_254_740_991, 5)),
        (MessageKind::MagicLink, (30, 2)),
        (MessageKind::SsoSignInLinks, (30, 5)),
        (MessageKind::SignUpEmail, (12, 5)),
        (MessageKind::FormFollowUpInvite, (15, 3)),
        (MessageKind::EnterpriseLicensePageLink, (8, 2)),
    ];
    let expected = MessageLimitConfig {
        client_window_seconds: 7,
        address_window_seconds: 3600,
        limits: expected.into_iter().collect(),
        invitations_per_address_in_project: 4,
        invitations_per_address: 50,
    };
    assert_eq!(read, expected);
    let warned = logs.text();
    assert!(warned.contains("Invalid environment variable PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS=\"0\" (must be at least 1). Falling back to default 3600."), "{warned}");
    assert!(warned.contains("Invalid environment variable PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_MAGIC_LINKS_PER_IP=\"9007199254740993\" (integer is out of safe range). Falling back to default 30."), "{warned}");
    assert!(warned.contains("Invalid environment variable PUBLIC_MESSAGE_RATE_LIMIT_SSO_SIGN_IN_LINKS_PER_IP=\"-\" (expected an integer >= 1). Falling back to default 30."), "{warned}");
    assert!(warned.contains("Invalid environment variable PUBLIC_MESSAGE_RATE_LIMIT_INVITATIONS_PER_CONTACT=\"0\" (must be at least 1). Falling back to default 50."), "{warned}");
    assert_eq!(warned.matches("Invalid environment variable").count(), 11);
    // Unset, each is Node's default.
    let defaults = [
        (MessageKind::StatusPagePasswordReset, (30, 5)),
        (MessageKind::StatusPageMagicLink, (30, 10)),
        (MessageKind::PrivateUserPasswordReset, (30, 5)),
        (MessageKind::PasswordReset, (30, 5)),
        (MessageKind::MagicLink, (30, 10)),
        (MessageKind::SsoSignInLinks, (30, 5)),
        (MessageKind::SignUpEmail, (60, 5)),
        (MessageKind::FormFollowUpInvite, (60, 10)),
        (MessageKind::EnterpriseLicensePageLink, (20, 5)),
    ];
    let defaults = MessageLimitConfig {
        client_window_seconds: 900,
        address_window_seconds: 3600,
        limits: defaults.into_iter().collect(),
        invitations_per_address_in_project: 10,
        invitations_per_address: 50,
    };
    assert_eq!(MessageLimitConfig::default(), defaults);
    Ok(())
}

/// A kind the limits leave out has Node's: five password resets an hour to
/// one address.
#[tokio::test]
async fn a_kind_left_out_has_nodes_limits() -> TestResult {
    let mut limits = limits(10, 10);
    limits.limits.remove(&MessageKind::PasswordReset);
    let (app, _) = counting(self_hosted(), limits)?;
    let (path, body) = Route::ForgotPassword.prepare(&app, ADA).await?;
    for client in [
        "192.0.2.1",
        "192.0.2.2",
        "192.0.2.3",
        "192.0.2.4",
        "192.0.2.5",
    ] {
        let (status, _, _) = post_from(&app, &path, client, body.clone()).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let refused = post_from(&app, &path, "192.0.2.6", body).await?;
    assert_refused(
        refused,
        MessageKind::PasswordReset.address_refusal(),
        "2800",
    )?;
    Ok(())
}

/// The words Node's `getRefusalMessage` gives each kind: a client refused by
/// its own count, and by the address's.
#[test]
fn each_kind_is_refused_in_nodes_words() {
    let password_resets = (
        "Too many password resets asked for from your network. Please wait a few minutes and try again.",
        "Too many password resets asked for this email address in the last hour. Please use the link in the latest email, or try again later.",
    );
    let links = (
        "Too many sign-in links asked for from your network. Please wait a few minutes and try again.",
        "Too many sign-in links asked for this email address in the last hour. Please use the link in the latest email, or try again later.",
    );
    let sso_links = (
        links.0,
        "Too many sign-in links asked for this email address in the last hour. Please use the links in the latest email, or try again later.",
    );
    let sign_ups = (
        "Too many sign-ups from your network. Please wait a few minutes and try again.",
        "Too many sign-up emails asked for this email address in the last hour. Please use the link in the latest one, or try again later.",
    );
    let form_follow_ups = (
        "Too many people added from your network. Please wait a few minutes and try again.",
        "Too many requests added this email address in the last hour. Please try again later.",
    );
    let license_page_links = (
        "Too many license page links asked for from your network. Please wait a few minutes and try again.",
        "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later.",
    );
    let words = [
        (MessageKind::StatusPagePasswordReset, password_resets),
        (MessageKind::StatusPageMagicLink, links),
        (MessageKind::PrivateUserPasswordReset, password_resets),
        (MessageKind::PasswordReset, password_resets),
        (MessageKind::MagicLink, links),
        (MessageKind::SsoSignInLinks, sso_links),
        (MessageKind::SignUpEmail, sign_ups),
        (MessageKind::FormFollowUpInvite, form_follow_ups),
        (MessageKind::EnterpriseLicensePageLink, license_page_links),
    ];
    for (kind, (client, address)) in words {
        assert_eq!(
            (kind.client_refusal(), kind.address_refusal()),
            (client, address)
        );
    }
}

/// `route` counts its message for the client and the address, under Node's
/// keys, before it sends; a client that has had enough is refused, and the
/// next address it names is not counted.
async fn refuses_a_client_that_has_had_enough(route: Route) -> TestResult {
    let (app, counts) = counting(route.server(), limits(1, 1))?;
    let kind = route.kind();
    let (path, body) = route.prepare(&app, ADA).await?;
    let (status, _, answer) = post_from(&app, &path, "192.0.2.1", body).await?;
    let (let_through, sends) = route.let_through();
    assert_eq!(status, let_through, "{answer}");
    let counted = counts.get_count(&client_count(kind, "192.0.2.1")).await?;
    assert_eq!(counted, 1);
    let counted = counts.get_count(&address_count(kind, ADA_KEY)).await?;
    assert_eq!(counted, 1);
    assert_eq!(route.sent(&app).await?, sends);

    let (path, body) = route.prepare(&app, EVE).await?;
    let refused = post_from(&app, &path, "192.0.2.1", body).await?;
    assert_refused(refused, kind.client_refusal(), "100")?;
    let counted = counts.get_count(&address_count(kind, EVE_KEY)).await?;
    assert_eq!(counted, 0);
    assert_eq!(route.sent(&app).await?, sends);
    Ok(())
}

/// An address that has been sent enough is refused by `route` to every
/// client, and is sent nothing - whether or not it has an account.
async fn refuses_an_address_that_has_had_enough(route: Route) -> TestResult {
    let (app, counts) = counting(route.server(), limits(1, 1))?;
    let kind = route.kind();
    // Another client had the address sent its one message this hour.
    let ttl = 7200;
    counts
        .increment_by(&address_count(kind, ADA_KEY), 1, ttl)
        .await?;
    let (path, body) = route.prepare(&app, ADA).await?;
    let refused = post_from(&app, &path, "192.0.2.2", body).await?;
    assert_refused(refused, kind.address_refusal(), "2800")?;
    assert_eq!(route.sent(&app).await?, 0);
    Ok(())
}

/// `test` run for each route over each store, as `test::route::in_memory`
/// and `test::route::postgres`: each in a database of its own.
macro_rules! for_each_route {
    ($($test:ident),+ $(,)?) => {$(
        mod $test {
            for_each_route!(@routes $test:
                forgot_password => ForgotPassword,
                magic_link => MagicLink,
                sso_sign_in_links => SsoSignInLinks,
                unverified_sign_in => UnverifiedSignIn,
                cloud_sign_up => CloudSignUp,
                self_hosted_sign_up => SelfHostedSignUp,
                sign_up_resend => SignUpResend,
                status_page_forgot_password => StatusPageForgotPassword,
                status_page_magic_link => StatusPageMagicLink,
                dashboard_forgot_password => DashboardForgotPassword,
                form_forgot_password => FormForgotPassword,
            );
        }
    )+};
    (@routes $test:ident: $($name:ident => $route:ident),+ $(,)?) => {
        $(
            async fn $name() -> crate::common::TestResult {
                super::$test(super::Route::$route).await
            }
        )+
        ou_auth::twin_tests!($($name),+);
    };
}

for_each_route!(
    refuses_a_client_that_has_had_enough,
    refuses_an_address_that_has_had_enough,
);

/// One mailbox spelt another way - its case, a `+tag`, Gmail's dots - is
/// counted as the same address.
#[tokio::test]
async fn a_mailbox_spelt_another_way_is_the_same_address() -> TestResult {
    let (app, counts) = counting(self_hosted(), limits(10, 1))?;
    let forgot = "/api/identity/forgot-password";
    let ask = |email: &str| json!({ "data": { "email": email } });
    let first = post_from(
        &app,
        forgot,
        "192.0.2.1",
        ask("Ada.Lovelace+news@GoogleMail.com"),
    );
    let (status, _, answer) = first.await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let again = post_from(&app, forgot, "192.0.2.2", ask("adalovelace@gmail.com")).await?;
    let kind = MessageKind::PasswordReset;
    assert_refused(again, kind.address_refusal(), "2800")?;
    // The refused request keeps its count, over the limit until the hour ends.
    let key = address_count(kind, ADA_LOVELACE_AT_GMAIL_KEY);
    assert_eq!(counts.get_count(&key).await?, 2);
    Ok(())
}

/// Anything but one mailbox is refused before anything is counted.
#[tokio::test]
async fn a_request_naming_more_than_one_mailbox_is_refused_uncounted() -> TestResult {
    let (app, counts) = counting(self_hosted(), limits(10, 10))?;
    let ask = json!({ "data": { "email": "ada@example.com, eve@example.com" } });
    let forgot = "/api/identity/forgot-password";
    let (status, headers, answer) = post_from(&app, forgot, "192.0.2.1", ask).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer, json!({ "error": ONE_EMAIL_ADDRESS_MESSAGE }));
    assert_eq!(headers.get(header::RETRY_AFTER), None);
    let key = client_count(MessageKind::PasswordReset, "192.0.2.1");
    assert_eq!(counts.get_count(&key).await?, 0);
    Ok(())
}

/// While the count cannot be kept, every message goes, uncounted, with a
/// warning a minute for each kind.
#[tokio::test]
async fn messages_go_uncounted_while_the_count_cannot_be_kept() -> TestResult {
    let (logs, _guard) = Logs::record();
    let app = counting_in(
        self_hosted(),
        Arc::new(Faulty::unreachable()),
        limits(1, 1),
        1,
    )?;
    let (path, body) = Route::ForgotPassword.prepare(&app, ADA).await?;
    for sent in 1..=3 {
        let (status, _, _) = post_from(&app, &path, "192.0.2.1", body.clone()).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(app.outbox().await?.len(), sent);
    }
    let warned = logs.text();
    let warning = "PublicMessageRateLimit: counter failed for password-reset from 192.0.2.1";
    assert_eq!(warned.matches(warning).count(), 1, "{warned}");
    Ok(())
}

/// A sign-up that makes no account sends nothing, so the address gets its
/// count back; the client's count stays spent.
async fn a_sign_up_that_makes_no_account_gives_the_address_its_count_back() -> TestResult {
    let (app, counts) = counting(cloud(), limits(10, 1))?;
    let (path, body) = Route::CloudSignUp.prepare(&app, ADA).await?;
    app.store.simulate_account_store_outage(true);
    let (status, _, _) = post_from(&app, &path, "192.0.2.1", body.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(app.outbox().await?.is_empty());
    let kind = MessageKind::SignUpEmail;
    assert_eq!(counts.get_count(&address_count(kind, ADA_KEY)).await?, 0);
    assert_eq!(counts.get_count(&client_count(kind, "192.0.2.1")).await?, 1);
    app.store.simulate_account_store_outage(false);
    let (status, _, _) = post_from(&app, &path, "192.0.2.2", body).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(app.outbox().await?.len(), 1);
    assert_eq!(app.account(ADA).await?.email, ADA);
    Ok(())
}

/// A server that makes the account at once gives the address its count
/// back when the account cannot be made, as the create refuses it.
async fn a_sign_up_refused_at_its_create_gives_the_address_its_count_back() -> TestResult {
    let (app, counts) = counting(self_hosted(), limits(10, 1))?;
    let (path, body) = Route::SelfHostedSignUp.prepare(&app, ADA).await?;
    let mut too_long = body.clone();
    too_long["data"]["name"] = json!("a".repeat(51));
    let (status, _, answer) = post_from(&app, &path, "192.0.2.1", too_long).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let kind = MessageKind::SignUpEmail;
    assert_eq!(counts.get_count(&address_count(kind, ADA_KEY)).await?, 0);
    let (status, _, answer) = post_from(&app, &path, "192.0.2.2", body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.account(ADA).await?.email, ADA);
    Ok(())
}

/// A count that cannot be given back is logged, once a minute, and goes no
/// further; one never counted has nothing to give back.
#[tokio::test]
async fn a_count_that_cannot_be_given_back_is_logged() -> TestResult {
    let (logs, _guard) = Logs::record();
    for store in [Faulty::keeping(), Faulty::unreachable()] {
        let app = counting_in(cloud(), Arc::new(store), limits(10, 10), 1)?;
        app.store.simulate_account_store_outage(true);
        for email in [ADA, EVE] {
            let (path, body) = Route::CloudSignUp.prepare(&app, email).await?;
            let (status, _, _) = post_from(&app, &path, "192.0.2.1", body).await?;
            assert_eq!(status, StatusCode::OK);
        }
        assert!(app.outbox().await?.is_empty());
    }
    let warned = logs.text();
    let warning = "PublicMessageRateLimit: could not give sign-up-email counts back";
    assert_eq!(warned.matches(warning).count(), 1, "{warned}");
    let warning = "PublicMessageRateLimit: counter failed for sign-up-email from 192.0.2.1";
    assert_eq!(warned.matches(warning).count(), 1, "{warned}");
    Ok(())
}

/// A refusal is logged the first time in a window that a count has had
/// enough, saying which count, and no more until the window ends.
#[tokio::test]
async fn the_first_refusal_in_a_window_is_logged() -> TestResult {
    let (logs, _guard) = Logs::record();
    let (app, _) = counting(self_hosted(), limits(1, 1))?;
    let (path, body) = Route::ForgotPassword.prepare(&app, ADA).await?;
    for client in [
        "192.0.2.1",
        "192.0.2.1",
        "192.0.2.1",
        "192.0.2.2",
        "192.0.2.3",
    ] {
        post_from(&app, &path, client, body.clone()).await?;
    }
    let warned = logs.text();
    let by_client =
        "PublicMessageRateLimit: refused password-reset from 192.0.2.1 (client limit)\n";
    assert_eq!(warned.matches(by_client).count(), 1, "{warned}");
    let by_address =
        "PublicMessageRateLimit: refused password-reset from 192.0.2.2 (contact limit, email)\n";
    assert_eq!(warned.matches(by_address).count(), 1, "{warned}");
    assert_eq!(warned.matches("PublicMessageRateLimit: refused").count(), 2);
    Ok(())
}

/// The addresses of one IPv6 /64 are counted together too, with room for
/// ten clients' messages.
#[tokio::test]
async fn an_ipv6_network_is_counted_together() -> TestResult {
    let (logs, _guard) = Logs::record();
    let (app, _) = counting(self_hosted(), limits(1, 100))?;
    let forgot = "/api/identity/forgot-password";
    let ask = json!({ "data": { "email": ADA } });
    for host in 1..=10 {
        let client = format!("2001:db8::{host:x}");
        let (status, _, _) = post_from(&app, forgot, &client, ask.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{client}");
    }
    let refused = post_from(&app, forgot, "2001:db8::b", ask).await?;
    assert_refused(refused, MessageKind::PasswordReset.client_refusal(), "100")?;
    let warned = logs.text();
    let warning = "PublicMessageRateLimit: refused password-reset from 2001:db8::b (client limit of 2001:db8:0:0::/64)";
    assert!(warned.contains(warning), "{warned}");
    Ok(())
}

/// With no proxy trusted, a client is the address that connected.
#[tokio::test]
async fn a_client_is_told_by_the_address_that_connected() -> TestResult {
    let clock = Arc::new(ManualClock::new(NOW_MS));
    let counts = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    let app = counting_in(self_hosted(), counts.clone(), limits(10, 10), 0)?;
    let body = json!({ "data": { "email": ADA } });
    let mut request = posted("/api/identity/forgot-password", "198.51.100.9", &body)?;
    let peer = SocketAddr::from(([192, 0, 2, 7], 50_000));
    request.extensions_mut().insert(ConnectInfo(peer));
    let (status, _, _) = answer(&app, request).await?;
    assert_eq!(status, StatusCode::OK);
    let kind = MessageKind::PasswordReset;
    assert_eq!(counts.get_count(&client_count(kind, "192.0.2.7")).await?, 1);
    assert_eq!(
        counts
            .get_count(&client_count(kind, "198.51.100.9"))
            .await?,
        0
    );
    Ok(())
}

ou_auth::twin_tests!(
    a_sign_up_that_makes_no_account_gives_the_address_its_count_back,
    a_sign_up_refused_at_its_create_gives_the_address_its_count_back,
);

/// A server whose email is set up, so the links it is asked for go out.
fn sends_email(app: &App) {
    app.store.set_server_email_config(Some(ServerEmailConfig {
        email_server_type: Some("Custom SMTP".to_string()),
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_port: Some(587),
        smtp_from_email: Some("noreply@example.com".to_string()),
        smtp_from_name: Some("OneUptime".to_string()),
        ..Default::default()
    }));
}
