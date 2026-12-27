//! The React frontends, served as Node's Frontend feature set serves them.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderValue, Method, Uri};
use axum::response::Response;
use http_body_util::BodyExt;
use ou_app::docs_site_links::AppDocsSiteLinks;
use ou_app::enterprise::EnterpriseError;
use ou_app::frontend::env::{
    FrontendEnvironment, HELP_AND_SUPPORT_ENVIRONMENT_KEY, PRODUCT_BRANDING_ENVIRONMENT_KEY,
};
use ou_app::frontend::page::{Page, PageVariant, Slot, FORM_DOMAIN_PAGE_FILE};
use ou_app::frontend::{
    is_sign_in_page_path, FirstAccount, Frontend, FrontendHost, FrontendSettings, PublicPages,
    NOINDEX_ROBOTS_DIRECTIVE, REGISTER_PAGE_PATH,
};
use ou_app::licensing::{
    server_features, EnterpriseLicenseFeatures, EnterpriseLicenseSnapshot, EnterpriseLicenseStatus,
    EnterpriseLicensing, LicensingRelay, SeatUsage,
};
use ou_config::EnvSource;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_frontend_host::site_links::DocsSiteLinksReader;
use ou_frontend_host::spa::{
    InMemoryFrontendResolver, ProductBranding, FRONTEND_ENVIRONMENT_CACHE_CONTROL,
};
use ou_frontend_host::testing::rows;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, MailTransports, OutgoingEmail,
};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_security::ClientIpResolver;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

use crate::support::{
    admin_access, image, insert_unchecked, unreachable_pool, write, TestResult, PLACEHOLDER,
};

#[test]
fn the_pages_and_frontends_are_named_as_node_names_them() {
    let files: Vec<String> = PageVariant::ALL
        .iter()
        .map(|variant| variant.file())
        .collect();
    assert_eq!(
        files,
        [
            "index.html",
            "index.gtm.html",
            "index.noindex.html",
            "index.gtm.noindex.html",
            "index.bootstrap.html",
            "index.gtm.bootstrap.html",
            "index.noindex.bootstrap.html",
            "index.gtm.noindex.bootstrap.html",
        ]
    );
    assert_eq!(FORM_DOMAIN_PAGE_FILE, "index.form.html");
    for path in [
        "/accounts",
        "/accounts/",
        "/accounts/login",
        "/accounts/login/",
    ] {
        assert!(is_sign_in_page_path(path), "{path}");
    }
    for path in ["/", "/accounts/register", "/dashboard"] {
        assert!(!is_sign_in_page_path(path), "{path}");
    }
    let named: Vec<(&str, &str)> = Frontend::ALL
        .iter()
        .map(|frontend| (frontend.route_prefix(), frontend.folder()))
        .collect();
    assert_eq!(
        named,
        vec![
            ("/accounts", "Accounts"),
            ("/dashboard", "Dashboard"),
            ("/admin", "AdminDashboard"),
            ("/status-page", "StatusPage"),
            ("/public-dashboard", "PublicDashboard"),
        ]
    );
    assert_eq!(Page::read(Path::new("/nonexistent/index.html")), None);
}

/// A test's error, as `ou_frontend_host::testing` gives it.
fn plain<T>(result: Result<T, Box<dyn std::error::Error>>) -> TestResult<T> {
    result.map_err(|error| error.to_string().into())
}

async fn add_project(pool: &PgPool) -> TestResult {
    insert_unchecked(
        pool,
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'First', 'first')"#,
    )
    .await
}

#[tokio::test]
async fn a_server_waits_for_its_first_account_until_it_has_one() -> TestResult {
    assert!(
        !FirstAccount::new(unreachable_pool()?, false)
            .is_waiting()
            .await
    );
    assert!(
        !FirstAccount::new(unreachable_pool()?, true)
            .is_waiting()
            .await
    );
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let first = FirstAccount::new(pool.clone(), false);
    assert!(first.is_waiting().await);
    assert!(!FirstAccount::new(pool.clone(), true).is_waiting().await);
    // Rows deleted are no account.
    let project = plain(rows::project(&pool, "Deleted").await)?;
    plain(rows::soft_delete(&pool, "Project", &project).await)?;
    let person = plain(rows::user(&pool, false, false).await)?;
    plain(rows::soft_delete(&pool, "User", &person).await)?;
    assert!(first.is_waiting().await);
    // A table that cannot be read: the usual sign-in page, and asked again.
    sqlx::query(r#"ALTER TABLE "User" RENAME TO "UserAway""#)
        .execute(&pool)
        .await?;
    assert!(!first.is_waiting().await);
    sqlx::query(r#"ALTER TABLE "UserAway" RENAME TO "User""#)
        .execute(&pool)
        .await?;
    assert!(first.is_waiting().await);
    // A project alone is an account. Once there has been one the server waits no more, though
    // the account goes.
    let project = plain(rows::project(&pool, "First").await)?;
    assert!(!first.is_waiting().await);
    plain(rows::soft_delete(&pool, "Project", &project).await)?;
    assert!(!first.is_waiting().await);
    assert!(FirstAccount::new(pool, false).is_waiting().await);
    Ok(())
}

/// An Enterprise build's module, as far as the frontends are concerned.
#[derive(Debug)]
struct EnterpriseBuild;

impl ou_app::EnterpriseModule for EnterpriseBuild {
    fn name(&self) -> &str {
        "test-enterprise"
    }

    fn version(&self) -> &str {
        "0.0.0"
    }
}

#[tokio::test]
async fn the_frontends_are_told_the_edition_the_server_runs() -> TestResult {
    let pairs = [
        ("VAPID_PUBLIC_KEY", "configured-public"),
        ("VAPID_PRIVATE_KEY", concat!("configured-", "private")),
    ];
    let env = EnvSource::from_pairs(pairs);
    let told = |env: &EnvSource, edition: &ou_app::Edition| {
        let frontend = FrontendEnvironment::new(env, &[], unreachable_pool()?);
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(frontend.with_edition(env, edition))
    };
    let module: std::sync::Arc<dyn ou_app::EnterpriseModule> = std::sync::Arc::new(EnterpriseBuild);
    let enterprise = ou_app::edition::decide(&env, Some(module))?;
    let script = told(&env, &enterprise)?.script_for(false).await;
    assert!(
        script.contains(r#""IS_ENTERPRISE_EDITION":"true""#),
        "{script}"
    );
    assert!(script.contains(r#""ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED":"false""#));

    // A Community server whose environment asks for the Enterprise Edition
    // (Node's boot refuses it; the frontends are told all the same).
    let community = ou_app::edition::decide(&env, None)?;
    let asking =
        EnvSource::from_pairs(pairs.into_iter().chain([("IS_ENTERPRISE_EDITION", "true")]));
    let script = told(&asking, &community)?.script_for(false).await;
    assert!(script.contains(r#""IS_ENTERPRISE_EDITION":"false""#));
    assert!(script.contains(r#""ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED":"true""#));
    Ok(())
}

#[tokio::test]
async fn the_environment_carries_the_stored_browser_push_key() -> TestResult {
    let names = vec![
        "VAPID_PUBLIC_KEY".to_string(),
        "VAPID_PRIVATE_KEY".to_string(),
        "HOST".to_string(),
    ];
    let configured = FrontendEnvironment::new(
        &EnvSource::from_pairs([
            ("VAPID_PUBLIC_KEY", "configured-public"),
            ("VAPID_PRIVATE_KEY", concat!("configured-", "private")),
            ("HOST", "localhost"),
        ]),
        &names,
        unreachable_pool()?,
    );
    assert!(configured
        .script_for(false)
        .await
        .contains("configured-public"));
    let unread = FrontendEnvironment::new(&EnvSource::new(), &names, unreachable_pool()?);
    assert!(!unread
        .inline_script_for(false)
        .await
        .contains("VAPID_PUBLIC_KEY"));

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let secret_env = EnvSource::from_pairs([("ENCRYPTION_SECRET", "vapid-test-secret")]);
    // On an empty database with no VAPID env vars, FrontendEnvironment auto-generates
    // and persists the installation's InstanceVapidKey row (encrypted at rest) so env.js
    // and Web Push workers always share the same key pair (#14453).
    let auto_first = FrontendEnvironment::new(&secret_env, &names, pool.clone());
    let vars_first = auto_first.variables().await;
    let generated_pub = vars_first
        .get("VAPID_PUBLIC_KEY")
        .and_then(|v| v.as_str())
        .ok_or("expected auto-generated VAPID_PUBLIC_KEY")?
        .to_string();
    assert!(!generated_pub.is_empty());
    let (db_pub, db_priv): (String, String) = sqlx::query_as(
        r#"SELECT "publicKey", "privateKey" FROM "InstanceVapidKey"
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'::uuid"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(db_pub, generated_pub);
    assert!(
        db_priv.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX),
        "privateKey must be encrypted at rest when ENCRYPTION_SECRET is set"
    );
    let first_script = auto_first.inline_script_for(false).await;
    assert!(first_script.contains(&generated_pub));
    assert!(!first_script.contains(&db_priv));

    // A second FrontendEnvironment instance reads back the exact same persisted public key.
    let auto_second = FrontendEnvironment::new(&secret_env, &names, pool.clone());
    let second_script = auto_second.inline_script_for(false).await;
    assert!(second_script.contains(&generated_pub));
    assert!(!second_script.contains(&db_priv));

    // Replacing the stored row with an explicit valid VAPID pair returns that public key
    // and never exposes its private key.
    let fresh_pair = ou_notifications::push_support::generate_vapid_key_pair()?;
    let encrypted_fresh_priv = ou_crypto::encrypt(&fresh_pair.private_key, "vapid-test-secret");
    sqlx::query(
        r#"UPDATE "InstanceVapidKey"
           SET "publicKey" = $1, "privateKey" = $2
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'::uuid"#,
    )
    .bind(&fresh_pair.public_key)
    .bind(&encrypted_fresh_priv)
    .execute(&pool)
    .await?;
    let stored = FrontendEnvironment::new(&secret_env, &names, pool);
    let script = stored.inline_script_for(false).await;
    assert!(script.contains(&fresh_pair.public_key));
    assert!(!script.contains(&fresh_pair.private_key));
    assert!(!script.contains(&encrypted_fresh_priv));
    Ok(())
}

/// What a page carries in a `<script>` is JSON as `Common/Utils/InlineScriptJson.ts` escapes it:
/// no setting's `</script>` or `<!--` ends or hides anything of the page. env.js is a script of
/// its own and holds the setting as it is.
#[tokio::test]
async fn a_setting_in_a_pages_script_is_escaped() -> TestResult {
    let setting = "</script><script>alert(1)</script> & <!-- \u{2028}\u{2029}";
    let pairs = [
        ("STATUS_PAGE_CNAME_RECORD", setting),
        ("VAPID_PUBLIC_KEY", "public"),
        ("VAPID_PRIVATE_KEY", concat!("not-", "shown")),
    ];
    let environment = FrontendEnvironment::new(
        &EnvSource::from_pairs(pairs),
        &pairs.map(|(name, _)| name.to_string()),
        unreachable_pool()?,
    );
    let in_a_page = environment.inline_script_for(false).await;
    let escaped = concat!(
        r#""STATUS_PAGE_CNAME_RECORD":"\u003c/script\u003e\u003cscript\u003ealert(1)\u003c/script\u003e "#,
        r#"\u0026 \u003c!-- \u2028\u2029""#,
    );
    assert!(in_a_page.contains(escaped), "{in_a_page}");
    assert!(
        !in_a_page.contains(['<', '>', '&', '\u{2028}', '\u{2029}']),
        "{in_a_page}"
    );
    let env_js = environment.script_for(false).await;
    let plain = format!("\"STATUS_PAGE_CNAME_RECORD\":{}", json!(setting));
    assert!(env_js.contains(&plain), "{env_js}");
    Ok(())
}

/// What a frontend answered.
struct Sent {
    status: u16,
    headers: HeaderMap,
    body: String,
}

impl Sent {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }
}

async fn sent(response: Option<Response>) -> TestResult<Option<Sent>> {
    let Some(response) = response else {
        return Ok(None);
    };
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await?.to_bytes();
    Ok(Some(Sent {
        status,
        headers,
        body: String::from_utf8_lossy(&body).to_string(),
    }))
}

async fn ask(host: &FrontendHost, method: Method, uri: &str, on: &str) -> TestResult<Option<Sent>> {
    let mut headers = HeaderMap::new();
    headers.insert("host", HeaderValue::from_str(on)?);
    let uri: Uri = uri.parse()?;
    sent(host.answer(&method, &uri, &headers, None).await).await
}

/// Where a test's frontends read pages from when they know none.
fn no_public_pages() -> PublicPages {
    PublicPages {
        resolver: Arc::new(InMemoryFrontendResolver::default()),
        client_ip: ClientIpResolver::default(),
    }
}

fn host(root: &Path, pool: PgPool, billing: bool) -> FrontendHost {
    FrontendHost::new(
        FrontendSettings {
            app_root: root.join("app"),
            host: "oneuptime.example.com".into(),
            billing_enabled: billing,
            tag_manager: billing,
        },
        FrontendEnvironment::new(
            &EnvSource::from_pairs([("HOST", "oneuptime.example.com")]),
            &["HOST".to_string()],
            pool.clone(),
        ),
        FirstAccount::new(pool.clone(), billing),
        admin_access(pool),
        no_public_pages(),
    )
}

#[tokio::test]
async fn each_frontend_is_served_as_node_serves_it() -> TestResult {
    let files = image()?;
    let root = files.path();
    // A page without the environment's placeholder is sent as it is.
    write(
        root,
        "app/FeatureSet/PublicDashboard/views/index.html",
        "<html>no environment</html>",
    )?;
    // And the Dashboard's holds a marker it has no value for.
    write(
        root,
        "app/FeatureSet/Dashboard/views/index.html",
        format!(
            "<html><head><title>Dashboard</title><script>{PLACEHOLDER}</script></head><body>{}</body></html>",
            Slot::Title.marker()
        ),
    )?;
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let frontends = host(root, pool.clone(), false);
    assert!(frontends.missing_pages().is_empty());
    let own = "oneuptime.example.com";
    let other = "status.customer.com";

    let first = ask(
        &frontends,
        Method::GET,
        "/accounts/login?next=%2Fdashboard",
        own,
    )
    .await?
    .ok_or("answered")?;
    assert_eq!(
        (first.status, first.header("location")),
        (302, "/accounts/register?next=%2Fdashboard")
    );
    let bare = ask(&frontends, Method::GET, "/accounts", own)
        .await?
        .ok_or("answered")?;
    assert_eq!(bare.header("location"), REGISTER_PAGE_PATH);
    add_project(&pool).await?;
    let sign_in = ask(&frontends, Method::GET, "/accounts/login", own)
        .await?
        .ok_or("answered")?;
    assert_eq!(sign_in.status, 200);
    assert!(
        sign_in.body.contains("<title>Accounts</title>") && !sign_in.body.contains(PLACEHOLDER)
    );
    assert!(sign_in.body.contains("window.process.env"));
    assert!(sign_in.header("cache-control").contains("no-store"));

    let bundle = ask(
        &frontends,
        Method::GET,
        "/accounts/dist/Index-ABCD1234.js",
        other,
    )
    .await?
    .ok_or("answered")?;
    assert_eq!(
        (bundle.status, bundle.header("cache-control")),
        (200, "public, max-age=31536000, immutable")
    );
    let env_js = ask(&frontends, Method::GET, "/dashboard/env.js", own)
        .await?
        .ok_or("answered")?;
    assert_eq!(
        (env_js.status, env_js.header("content-type")),
        (200, "text/javascript")
    );
    assert_eq!(
        (
            env_js.header("cache-control"),
            env_js.header("pragma"),
            env_js.header("expires")
        ),
        (FRONTEND_ENVIRONMENT_CACHE_CONTROL, "no-cache", "0")
    );
    let missing = ask(
        &frontends,
        Method::GET,
        "/dashboard/dist/Missing-ABCD1234.js",
        own,
    )
    .await?
    .ok_or("answered")?;
    assert_eq!(
        (missing.status, missing.header("cache-control")),
        (404, "no-store")
    );
    let dashboard = ask(&frontends, Method::GET, "/dashboard/project/1", own)
        .await?
        .ok_or("answered")?;
    assert!(dashboard.body.contains("<title>Dashboard</title>"));
    // A marker a page has no value for is written as nothing.
    assert!(dashboard.body.ends_with("<body></body></html>"));
    // Another host is a page's own: here, of no page there is.
    let elsewhere = ask(&frontends, Method::GET, "/dashboard/project/1", other)
        .await?
        .ok_or("answered")?;
    assert_eq!(elsewhere.status, 404);
    assert!(elsewhere.body.contains("StatusPage noindex"));
    assert_eq!(
        ask(&frontends, Method::POST, "/dashboard", own)
            .await?
            .map(|s| s.status),
        None
    );
    let admin = ask(&frontends, Method::HEAD, "/admin", own)
        .await?
        .ok_or("answered")?;
    assert_eq!(admin.status, 200);

    let status_page = ask(&frontends, Method::GET, "/status-page/abc", other)
        .await?
        .ok_or("answered")?;
    assert_eq!(status_page.status, 404);
    assert!(status_page.body.contains("StatusPage noindex"));
    assert_eq!(status_page.header("x-robots-tag"), NOINDEX_ROBOTS_DIRECTIVE);
    assert!(!status_page.header("content-security-policy").is_empty());
    // An image without the dashboard's noindex page sends the one it has.
    let public = ask(&frontends, Method::GET, "/public-dashboard/abc", other)
        .await?
        .ok_or("answered")?;
    assert_eq!(
        (
            public.status,
            public.body.as_str(),
            public.header("cache-control")
        ),
        (404, "<html>no environment</html>", "")
    );

    let manifest = ask(&frontends, Method::GET, "/manifest.json", own)
        .await?
        .ok_or("answered")?;
    assert_eq!(
        (manifest.status, manifest.header("cache-control")),
        (200, "public, max-age=0")
    );
    let root_page = ask(&frontends, Method::GET, "/home/anything", own)
        .await?
        .ok_or("answered")?;
    assert!(root_page.body.contains("<title>Dashboard</title>"));
    for path in ["/accountsx", "/home/anything"] {
        let elsewhere = ask(&frontends, Method::GET, path, other)
            .await?
            .ok_or("answered")?;
        assert_eq!(elsewhere.status, 404, "{path}");
    }
    assert_eq!(
        ask(&frontends, Method::GET, "/api/unknown", own)
            .await?
            .map(|s| s.status),
        None
    );
    assert_eq!(
        ask(&frontends, Method::GET, "/status-page-api/anything", other)
            .await?
            .map(|s| s.status),
        None
    );

    // With billing, Tag Manager's pages are sent and the root is the website's.
    let hosted = host(root, pool.clone(), true);
    let tagged = ask(&hosted, Method::GET, "/accounts/login", own)
        .await?
        .ok_or("answered")?;
    assert!(tagged.body.contains("<title>Accounts gtm</title>"));
    let tagged_status = ask(&hosted, Method::GET, "/status-page/abc", own)
        .await?
        .ok_or("answered")?;
    assert!(tagged_status.body.contains("StatusPage noindex"));
    assert_eq!(
        ask(&hosted, Method::GET, "/manifest.json", own)
            .await?
            .map(|s| s.status),
        None
    );

    // An image without the pages serves none, and says which are missing.
    let empty = tempfile::tempdir()?;
    let bare_host = host(empty.path(), pool, false);
    assert_eq!(bare_host.missing_pages().len(), 5);
    assert_eq!(
        ask(&bare_host, Method::GET, "/accounts/register", own)
            .await?
            .map(|s| s.status),
        None
    );
    assert_eq!(
        ask(&bare_host, Method::GET, "/somewhere", own)
            .await?
            .map(|s| s.status),
        None
    );
    Ok(())
}

/// An Enterprise build whose installation shows itself as `branding` says; `None` where its
/// license does not allow it.
#[derive(Debug)]
struct BrandedEnterpriseBuild {
    branding: Option<ProductBranding>,
}

#[async_trait]
impl ou_app::EnterpriseModule for BrandedEnterpriseBuild {
    fn name(&self) -> &str {
        "branded-enterprise"
    }

    fn version(&self) -> &str {
        "1.0.0"
    }

    async fn product_branding(&self) -> Option<ProductBranding> {
        self.branding.clone()
    }

    async fn help_and_support_settings(&self) -> Result<Option<Value>, EnterpriseError> {
        Ok(Some(json!({
            "supportEmail": { "choice": "email", "value": "help@acme.test" },
            "chat": { "choice": "link", "value": "https://secret-slack-invite.acme.test" },
            "helpLink": { "choice": "link", "value": "https://docs.acme.test/help" },
            "requestDemo": { "choice": "hidden", "value": null },
            "mobileApp": { "choice": "default", "value": null },
            "gitHub": { "choice": "hidden", "value": null },
            "inviteMessage": { "choice": "text", "value": "Ask IT" }
        })))
    }
}

#[tokio::test]
async fn enterprise_branding_and_help_and_support_are_carried_in_frontend_env() -> TestResult {
    let pairs = [
        ("VAPID_PUBLIC_KEY", "configured-public"),
        ("VAPID_PRIVATE_KEY", concat!("configured-", "private")),
    ];
    let env = EnvSource::from_pairs(pairs);
    let module: Arc<dyn ou_app::EnterpriseModule> = Arc::new(BrandedEnterpriseBuild {
        branding: Some(ProductBranding {
            product_name: Some("Acme Status".to_string()),
            favicon_url: Some("/api/branding/favicon?v=1".to_string()),
            logo_url: Some("/api/branding/logo?v=1".to_string()),
            ..ProductBranding::default()
        }),
    });
    let enterprise = ou_app::edition::decide(&env, Some(module))?;
    let frontend =
        FrontendEnvironment::new(&env, &[], unreachable_pool()?).with_edition(&env, &enterprise);

    // Non-Dashboard/Accounts frontends receive PRODUCT_BRANDING, never HELP_AND_SUPPORT.
    let public_vars = frontend.variables().await;
    let branding_raw = public_vars
        .get(PRODUCT_BRANDING_ENVIRONMENT_KEY)
        .and_then(Value::as_str)
        .ok_or("PRODUCT_BRANDING missing")?;
    let branding: Value = serde_json::from_str(branding_raw)?;
    assert_eq!(
        branding,
        json!({
            "productName": "Acme Status",
            "faviconUrl": "/api/branding/favicon?v=1",
            "logoUrl": "/api/branding/logo?v=1",
        })
    );
    assert!(!public_vars.contains_key(HELP_AND_SUPPORT_ENVIRONMENT_KEY));

    // Dashboard & Accounts carry HELP_AND_SUPPORT, omitting default items,
    // inviteMessage, and non-public link values (e.g. chat invite URL).
    let app_vars = frontend.variables_for(true).await;
    let help_raw = app_vars
        .get(HELP_AND_SUPPORT_ENVIRONMENT_KEY)
        .and_then(Value::as_str)
        .ok_or("HELP_AND_SUPPORT missing")?;
    let help: Value = serde_json::from_str(help_raw)?;
    assert_eq!(
        help,
        json!({
            "supportEmail": { "choice": "email", "value": "help@acme.test" },
            "chat": { "choice": "link" },
            "helpLink": { "choice": "link", "value": "https://docs.acme.test/help" },
            "requestDemo": { "choice": "hidden" },
            "gitHub": { "choice": "hidden" },
        })
    );
    assert!(!help_raw.contains("secret-slack-invite"));

    // Community / OSS builds omit both keys.
    let community = ou_app::edition::decide(&env, None)?;
    let oss_env =
        FrontendEnvironment::new(&env, &[], unreachable_pool()?).with_edition(&env, &community);
    let oss_vars = oss_env.variables_for(true).await;
    assert!(!oss_vars.contains_key(PRODUCT_BRANDING_ENVIRONMENT_KEY));
    assert!(!oss_vars.contains_key(HELP_AND_SUPPORT_ENVIRONMENT_KEY));
    Ok(())
}

/// What env.js carries as PRODUCT_BRANDING where the Enterprise module says `branding`.
async fn branding_in_env_js(branding: Option<ProductBranding>) -> TestResult<Option<String>> {
    let env = EnvSource::from_pairs([
        ("VAPID_PUBLIC_KEY", "configured-public"),
        ("VAPID_PRIVATE_KEY", concat!("configured-", "private")),
    ]);
    let module: Arc<dyn ou_app::EnterpriseModule> = Arc::new(BrandedEnterpriseBuild { branding });
    let edition = ou_app::edition::decide(&env, Some(module))?;
    let frontend =
        FrontendEnvironment::new(&env, &[], unreachable_pool()?).with_edition(&env, &edition);
    let script = frontend.script_for(false).await;
    let variables = frontend.variables().await;
    let carried = variables.get(PRODUCT_BRANDING_ENVIRONMENT_KEY);
    assert_eq!(
        script.contains(PRODUCT_BRANDING_ENVIRONMENT_KEY),
        carried.is_some()
    );
    Ok(carried.and_then(Value::as_str).map(str::to_string))
}

/// `FrontendEnvironmentProductBranding.test.ts`: the key says that the installation may brand
/// itself, which is what shows the White Label page in the Admin Dashboard, where a first name
/// and logo are set.
#[tokio::test]
async fn env_js_says_that_the_installation_may_brand_itself_before_anything_is_set() -> TestResult {
    assert_eq!(branding_in_env_js(None).await?, None);
    assert_eq!(
        branding_in_env_js(Some(ProductBranding::default()))
            .await?
            .as_deref(),
        Some("{}")
    );

    let text = |value: &str| Some(value.to_string());
    let whole = branding_in_env_js(Some(ProductBranding {
        product_name: text("Acme \"Cloud\" & Co"),
        website_url: text("https://acme.example"),
        logo_url: text("/api/branding/logo?v=1"),
        dark_logo_url: text("/api/branding/dark-logo?v=1"),
        favicon_url: text("/api/branding/favicon?v=1"),
        is_logo_email_safe: true,
    }))
    .await?
    .ok_or("no branding")?;
    assert_eq!(
        serde_json::from_str::<Value>(&whole)?,
        json!({
            "productName": "Acme \"Cloud\" & Co",
            "websiteUrl": "https://acme.example",
            "logoUrl": "/api/branding/logo?v=1",
            "darkLogoUrl": "/api/branding/dark-logo?v=1",
            "faviconUrl": "/api/branding/favicon?v=1",
            "isLogoEmailSafe": true,
        })
    );

    // Whether an email may carry the logo is said only of a logo, and what a page may not
    // show is not sent to one.
    let without_logo = branding_in_env_js(Some(ProductBranding {
        product_name: text("Acme'; alert(1); //"),
        website_url: text("javascript:alert(1)"),
        logo_url: text("https://elsewhere.example/logo.png"),
        is_logo_email_safe: true,
        ..ProductBranding::default()
    }))
    .await?
    .ok_or("no branding")?;
    assert_eq!(
        serde_json::from_str::<Value>(&without_logo)?,
        json!({ "productName": "Acme'; alert(1); //" })
    );
    Ok(())
}

#[derive(Debug)]
struct SwitchableLicensing {
    snapshot: Mutex<EnterpriseLicenseSnapshot>,
}

impl SwitchableLicensing {
    fn new(snapshot: EnterpriseLicenseSnapshot) -> Self {
        Self {
            snapshot: Mutex::new(snapshot),
        }
    }

    fn set(&self, snapshot: EnterpriseLicenseSnapshot) {
        *self.snapshot.lock() = snapshot;
    }
}

#[async_trait]
impl EnterpriseLicensing for SwitchableLicensing {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        Ok(self.snapshot.lock().clone())
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        Some(self.snapshot.lock().clone())
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        Ok(None)
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        Ok(())
    }
}

#[derive(Debug, Default)]
struct CapturedMail(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct CapturingTransport(Arc<CapturedMail>);

#[async_trait]
impl MailTransport for CapturingTransport {
    fn provider_name(&self) -> &'static str {
        "Capturing"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for CapturingTransport {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CapturingTransport(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CapturingTransport(Arc::clone(&self.0)))
    }
}

/// Help & Support custom links and support address apply ONLY while
/// `EnterpriseFeature.HelpAndSupport` is active, reverting to OneUptime's defaults in `env.js`,
/// docs links, and account emails once an Enterprise license lapses past grace (and on Community
/// Edition) (`#14825`).
#[tokio::test]
async fn help_and_support_falls_back_to_defaults_when_enterprise_license_lapses() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    // Seed GlobalConfig with SMTP settings + custom Help and Support supportEmail.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "createdAt", "updatedAt")
           VALUES ($1, 1, NOW(), NOW()) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP',
               "smtpHost" = 'smtp.example.test',
               "smtpPort" = 587,
               "smtpFromEmail" = 'alerts@acme.test',
               "smtpFromName" = 'OneUptime',
               "helpAndSupport" = '{"supportEmail":{"choice":"email","value":"help@acme.test"}}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let active_snapshot = EnterpriseLicenseSnapshot {
        status: EnterpriseLicenseStatus::Valid,
        features: EnterpriseLicenseFeatures::All,
        grace_ends_at: Some(chrono::Utc::now() + chrono::Duration::days(30)),
        ..EnterpriseLicenseSnapshot::missing(None)
    };
    let lapsed_snapshot = EnterpriseLicenseSnapshot {
        status: EnterpriseLicenseStatus::Expired,
        features: EnterpriseLicenseFeatures::All,
        grace_ends_at: Some(chrono::Utc::now() - chrono::Duration::days(1)),
        ..EnterpriseLicenseSnapshot::missing(None)
    };
    let licensing = Arc::new(SwitchableLicensing::new(active_snapshot.clone()));
    let relay = LicensingRelay::new();
    relay.set(Arc::clone(&licensing) as Arc<dyn EnterpriseLicensing>);
    let enterprise_features = server_features(true, false, relay);

    let env = EnvSource::from_pairs([
        ("VAPID_PUBLIC_KEY", "configured-public"),
        ("VAPID_PRIVATE_KEY", concat!("configured-", "private")),
    ]);
    let module: Arc<dyn ou_app::EnterpriseModule> =
        Arc::new(BrandedEnterpriseBuild { branding: None });
    let enterprise = ou_app::edition::decide(&env, Some(Arc::clone(&module)))?;

    // 1. Frontend env.js: active license carries custom HELP_AND_SUPPORT; lapsed drops it.
    let frontend = FrontendEnvironment::new(&env, &[], pool.clone())
        .with_edition(&env, &enterprise)
        .with_enterprise_features(Arc::clone(&enterprise_features));
    assert!(frontend
        .variables_for(true)
        .await
        .contains_key(HELP_AND_SUPPORT_ENVIRONMENT_KEY));

    // 2. Docs site links: active hides GitHub and uses custom helpLink; lapsed restores defaults.
    let docs_links =
        AppDocsSiteLinks::new(Some(module), Arc::new(InMemoryFrontendResolver::default()))
            .with_enterprise_features(Arc::clone(&enterprise_features));
    let active_docs = docs_links
        .links(&HeaderMap::new())
        .await
        .ok_or("expected docs links")?;
    assert!(!active_docs.is_github_shown);
    assert_eq!(
        active_docs.support_url.as_deref(),
        Some("https://docs.acme.test/help")
    );

    // 3. Account email: active license renders the custom support email address.
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let outbox = Arc::new(CapturedMail::default());
    let mail = MailService::new(
        Arc::new(
            PgEmailStore::new(Arc::clone(&pg_service))
                .with_enterprise_features(Arc::clone(&enterprise_features)),
        ),
        Arc::new(CapturingTransport(Arc::clone(&outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.test/admin".to_string(),
    );
    async fn send_account_email(mailer: &MailService) -> Result<(), EmailSendError> {
        let mut vars = Map::new();
        vars.insert("signInUrl".to_string(), json!("https://acme.test/accounts"));
        let email = OutgoingEmail {
            to_email: "ada@acme.test".to_string(),
            envelope: EmailEnvelope {
                subject: "Welcome".to_string(),
                is_subject_literal: true,
                template_type: Some("SignupAccountReadyEmail.hbs".to_string()),
                vars,
                body: Some(String::new()),
                language: None,
            },
            ..OutgoingEmail::default()
        };
        mailer.send(&email, &EmailSendOptions::default()).await
    }

    send_account_email(&mail).await?;
    let active_body = outbox
        .0
        .lock()
        .last()
        .map(|m| m.html.clone())
        .ok_or("missing active account email")?;
    assert!(
        active_body.contains("help@acme.test"),
        "expected custom support email when license active, got: {active_body}"
    );

    // Now the Enterprise license lapses past grace.
    licensing.set(lapsed_snapshot);

    assert!(
        !frontend
            .variables_for(true)
            .await
            .contains_key(HELP_AND_SUPPORT_ENVIRONMENT_KEY),
        "lapsed license must not emit custom HELP_AND_SUPPORT in env.js"
    );
    let lapsed_docs = docs_links
        .links(&HeaderMap::new())
        .await
        .ok_or("expected lapsed docs links")?;
    assert!(lapsed_docs.is_github_shown);
    assert_eq!(lapsed_docs.support_url.as_deref(), Some("/support"));

    // Account email must immediately drop the custom support address (even within cache TTL).
    send_account_email(&mail).await?;
    let lapsed_body = outbox
        .0
        .lock()
        .last()
        .map(|m| m.html.clone())
        .ok_or("missing lapsed account email")?;
    assert!(
        !lapsed_body.contains("help@acme.test"),
        "lapsed license must revert account email support address to defaults, got: {lapsed_body}"
    );

    // Renewing restores custom support address immediately.
    licensing.set(active_snapshot);
    send_account_email(&mail).await?;
    let renewed_body = outbox
        .0
        .lock()
        .last()
        .map(|m| m.html.clone())
        .ok_or("missing renewed account email")?;
    assert!(renewed_body.contains("help@acme.test"));

    // Community Edition never reads GlobalConfig.helpAndSupport even when populated.
    let community_outbox = Arc::new(CapturedMail::default());
    let community_mail = MailService::new(
        Arc::new(PgEmailStore::new(pg_service)),
        Arc::new(CapturingTransport(Arc::clone(&community_outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.test/admin".to_string(),
    );
    send_account_email(&community_mail).await?;
    let community_body = community_outbox
        .0
        .lock()
        .last()
        .map(|m| m.html.clone())
        .ok_or("missing community email")?;
    assert!(!community_body.contains("help@acme.test"));

    Ok(())
}
