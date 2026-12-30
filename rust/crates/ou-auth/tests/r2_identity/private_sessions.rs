//! What the session of a private status page's, dashboard's or form's user keeps (#19451): the
//! address, the browser and device, and how its person signed in, for each way in, and from
//! where it was renewed last. The audit log's entries about a status page's reader say it.

use crate::common::{App, Idp, TestResult, HOST, SECRET};
use crate::oidc_callbacks::provider;
use crate::private_answers::{
    cookies_of, exchange_code, refresh, route, seed, sign_in, DASHBOARD, FORM, PRIVATE_USER,
    STATUS_PAGE,
};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method, Request, StatusCode};
use axum::middleware::map_request;
use chrono::{Duration, Utc};
use http::HeaderMap;
use ou_auth::account_links::hash_link_token;
use ou_auth::attempt_limits::AttemptLimits;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::{
    IdentityStore, PrivateResourceKind, PrivateSsoBinding, PrivateSsoMethod, PrivateUserLink,
};
use ou_auth::testing::TwinResult;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_config::EnvSource;
use ou_db_pg::session_audit::{SessionAuditAction, SessionAuditEvent};
use ou_db_pg::RecordingAuditEmitter;
use ou_security::{
    ClientIpResolver, IdentityRateLimit, IdentityRateLimitConfig, InMemoryRateLimitStore,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const CHROME_ON_MACOS: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
const FIREFOX_ON_LINUX: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:132.0) Gecko/20100101 Firefox/132.0";

/// What a visitor's requests say of where they are, as the proxy passes them on.
pub type Whereabouts = &'static [(&'static str, &'static str)];

pub const AT_HOME: Whereabouts = &[
    ("x-forwarded-for", "203.0.113.7"),
    ("user-agent", CHROME_ON_MACOS),
    ("cf-ipcountry", "PT"),
    ("cf-ipcity", "Lisbon"),
    ("x-device-name", "Ada's laptop"),
    ("x-device-type", "laptop"),
    ("x-device-os", "macOS 15"),
    ("x-device-browser", "Chrome"),
];
pub const AT_WORK: Whereabouts = &[
    ("x-forwarded-for", "198.51.100.9"),
    ("user-agent", FIREFOX_ON_LINUX),
];

/// A server over a database, behind one proxy that names the visitor's place, whose sign-ins
/// `recorder` is handed for the audit log.
pub fn server(recorder: &Arc<RecordingAuditEmitter>) -> Result<App, Box<dyn std::error::Error>> {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.environment = EnvSource::from_pairs([
        ("TRUSTED_GEO_COUNTRY_HEADER", "CF-IPCountry"),
        ("TRUSTED_GEO_CITY_HEADER", "CF-IPCity"),
    ]);
    let app = App::with_config(config.clone())?;
    let pool = app.store.postgres().ok_or("no database")?.pool().clone();
    let store = PgIdentityStore::new(pool, &config).with_audit_log(recorder.clone());
    let limits = AttemptLimits::new(
        Arc::new(IdentityRateLimit::new(
            Arc::new(InMemoryRateLimitStore::new()),
            IdentityRateLimitConfig::default(),
        )),
        ClientIpResolver::new(1),
    );
    app.changed(move |mut state| {
        state.store = Arc::new(store);
        state.with_attempt_limits(limits)
    })
}

/// `app` as a visitor reaches it from `whereabouts`.
pub fn visited(app: &App, whereabouts: Whereabouts) -> App {
    let sent = map_request(move |mut request: Request<Body>| async move {
        for &(name, value) in whereabouts {
            request
                .headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
        request
    });
    App {
        router: app.router.clone().layer(sent),
        state: app.state.clone(),
        store: app.store.clone(),
        mailer: app.mailer.clone(),
        refreshed: app.refreshed.clone(),
    }
}

/// What the newest session of `kind` keeps of its person.
async fn kept(pool: &PgPool, kind: PrivateResourceKind) -> Result<Value, sqlx::Error> {
    let sessions = match kind {
        PrivateResourceKind::StatusPage => "StatusPagePrivateUserSession",
        PrivateResourceKind::Dashboard => "DashboardPrivateUserSession",
        PrivateResourceKind::Form => "FormPrivateUserSession",
    };
    let sql = format!(
        r#"SELECT jsonb_build_object('address', "ipAddress", 'browser', "userAgent",
             'device', jsonb_build_array("deviceName", "deviceType", "deviceOS", "deviceBrowser"),
             'signIn', "additionalInfo")
           FROM "{sessions}" ORDER BY "createdAt" DESC LIMIT 1"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(pool)
        .await
}

/// What a session keeps of somebody who signed in at home, as `sign_in` says.
fn from_home(mut sign_in: Value) -> Value {
    sign_in["signInDevice"] = json!("Chrome 130 on macOS");
    sign_in["signInLocation"] = json!("Lisbon, Portugal");
    json!({
        "address": "203.0.113.7",
        "browser": CHROME_ON_MACOS,
        "device": ["Ada's laptop", "laptop", "macOS 15", "Chrome"],
        "signIn": sign_in,
    })
}

/// A login code of `resource_id`, as its OpenID Connect provider's callback makes one.
async fn openid_connect_code(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let provider_id = Uuid::new_v4().to_string();
    app.store
        .seed_oidc_provider(provider(&provider_id, Some(resource_id)));
    // The next read of the store writes the provider.
    app.store
        .find_private_user_by_id(kind, PRIVATE_USER)
        .await?;
    let code = Uuid::new_v4().to_string();
    let made = json!({
        "userId": PRIVATE_USER,
        "ssoBinding": PrivateSsoBinding { method: PrivateSsoMethod::Oidc, provider_id },
        "ssoProviderName": "IdP",
        "issuedAt": Utc::now().to_rfc3339(),
    });
    let key = format!("private-login-code-{kind:?}-{resource_id}-{code}");
    let five_minutes = std::time::Duration::from_secs(300);
    app.state
        .challenges
        .set(&key, made.to_string(), five_minutes)
        .await?;
    Ok(code)
}

async fn each_way_in_and_the_renewal_say_from_where() -> TestResult {
    let app = server(&Arc::default())?;
    let pool = app.store.postgres().ok_or("no database")?.pool();
    let (at_home, at_work) = (visited(&app, AT_HOME), visited(&app, AT_WORK));
    let idp = Idp::new()?;
    for (kind, resource_id) in [
        (PrivateResourceKind::StatusPage, STATUS_PAGE),
        (PrivateResourceKind::Dashboard, DASHBOARD),
        (PrivateResourceKind::Form, FORM),
    ] {
        seed(&app, &idp, kind, resource_id).await?;

        let (status, headers, answer) = sign_in(&at_home, kind, resource_id).await?;
        assert_eq!(status, StatusCode::OK, "{kind:?} {answer}");
        let with_a_password = from_home(json!({ "signInMethod": "Password" }));
        assert_eq!(kept(pool, kind).await?, with_a_password, "{kind:?}");

        // Renewed elsewhere, it was used from there last. How its person signed in stays, and
        // so does a device the renewal does not name.
        let cookies = cookies_of(&headers);
        let (status, _, answer) = refresh(&at_work, kind, resource_id, &cookies).await?;
        assert_eq!(status, StatusCode::OK, "{kind:?} {answer}");
        let mut renewed = with_a_password;
        renewed["address"] = json!("198.51.100.9");
        renewed["browser"] = json!(FIREFOX_ON_LINUX);
        assert_eq!(kept(pool, kind).await?, renewed, "{kind:?}");

        let (status, _, answer) = exchange_code(&at_home, &idp, kind, resource_id).await?;
        assert_eq!(status, StatusCode::OK, "{kind:?} {answer}");
        let with_saml = from_home(json!({
            "signInMethod": "SAML single sign-on",
            "ssoProviderName": "Project IdP",
        }));
        assert_eq!(kept(pool, kind).await?, with_saml, "{kind:?}");

        let code = openid_connect_code(&app, kind, resource_id).await?;
        let exchange = route(kind, "exchange-login-code", resource_id);
        let (status, _, answer) = at_home
            .post(&exchange, json!({ "loginCode": code }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{kind:?} {answer}");
        let with_openid_connect = from_home(json!({
            "signInMethod": "OpenID Connect single sign-on",
            "ssoProviderName": "IdP",
        }));
        assert_eq!(kept(pool, kind).await?, with_openid_connect, "{kind:?}");
    }

    let sql = r#"UPDATE "StatusPage" SET "enableMagicLinkLogin" = true"#;
    sqlx::query(sql).execute(pool).await?;
    let kind = PrivateResourceKind::StatusPage;
    let token = Uuid::new_v4().to_string();
    let (hash, soon) = (
        hash_link_token(&token, SECRET),
        Utc::now() + Duration::minutes(5),
    );
    app.store
        .keep_private_user_link(kind, PRIVATE_USER, PrivateUserLink::SignIn, &hash, soon)
        .await?
        .ok_or("nobody to send the link to")?;
    let link = format!("/status-page/login-with-magic-link/{STATUS_PAGE}");
    let (status, _, answer) = at_home.post(&link, json!({ "token": token })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let with_a_link = from_home(json!({ "signInMethod": "Sign-in link" }));
    assert_eq!(kept(pool, kind).await?, with_a_link);
    Ok(())
}

/// What an entry says of how and from where a reader signed in, and of the address it is about.
fn told(event: &SessionAuditEvent) -> [Option<&str>; 5] {
    [
        event.sign_in_method.as_deref(),
        event.sso_provider.as_deref(),
        event.device.as_deref(),
        event.location.as_deref(),
        event.ip_address.as_deref(),
    ]
}

/// Signs the reader whose browser holds `headers`' cookies out of the status page.
async fn sign_out(app: &App, headers: &HeaderMap) -> TestResult {
    let request = Request::builder()
        .method(Method::POST)
        .uri(route(
            PrivateResourceKind::StatusPage,
            "logout",
            STATUS_PAGE,
        ))
        .header(header::COOKIE, cookies_of(headers))
        .body(Body::empty())?;
    let (status, _, _) = app.send(request).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

async fn the_audit_log_says_how_and_from_where_a_reader_signed_in_and_out() -> TestResult {
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let app = server(&recorder)?;
    let (at_home, at_work) = (visited(&app, AT_HOME), visited(&app, AT_WORK));
    let (idp, kind) = (Idp::new()?, PrivateResourceKind::StatusPage);
    seed(&app, &idp, kind, STATUS_PAGE).await?;

    let (_, signed_in, _) = sign_in(&at_home, kind, STATUS_PAGE).await?;
    let (_, renewed, _) = refresh(&at_work, kind, STATUS_PAGE, &cookies_of(&signed_in)).await?;
    // Last used at work, and signed out of at home.
    sign_out(&at_home, &renewed).await?;
    let (_, signed_in, _) = exchange_code(&at_work, &idp, kind, STATUS_PAGE).await?;
    sign_out(&at_home, &signed_in).await?;

    let password = [
        Some("Password"),
        None,
        Some("Chrome 130 on macOS"),
        Some("Lisbon, Portugal"),
        Some("203.0.113.7"),
    ];
    let single_sign_on = |address| {
        [
            Some("SAML single sign-on"),
            Some("Project IdP"),
            Some("Firefox 132 on Linux"),
            None,
            Some(address),
        ]
    };
    let events = recorder.session_events();
    let entries: Vec<_> = events
        .iter()
        .map(|event| (event.action, told(event)))
        .collect();
    assert_eq!(
        entries,
        [
            (SessionAuditAction::SignIn, password),
            (SessionAuditAction::SignOut, password),
            (SessionAuditAction::SignIn, single_sign_on("198.51.100.9")),
            (SessionAuditAction::SignOut, single_sign_on("203.0.113.7")),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_private_session_keeps_how_and_from_where_its_person_signed_in() -> TwinResult {
    ou_auth::testing::postgres(each_way_in_and_the_renewal_say_from_where()).await
}

#[tokio::test]
async fn a_readers_entries_in_the_audit_log_say_how_and_from_where() -> TwinResult {
    ou_auth::testing::postgres(the_audit_log_says_how_and_from_where_a_reader_signed_in_and_out())
        .await
}
