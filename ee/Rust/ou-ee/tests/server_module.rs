//! The module `oneuptime-enterprise` hands the server (`server::OneUptimeEnterprise`):
//! Node's `ee/Server/Index.ts` as the Rust server takes it, backed by PostgreSQL,
//! ClickHouse, Valkey, and Stripe.

#[path = "support/access_checks.rs"]
mod access_checks;
#[path = "../../../../rust/crates/ou-app/tests/cluster_key/mod.rs"]
mod cluster_key;
#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/logged.rs"]
mod logged;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use access_checks::AccessChecks;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine;
use chrono::{Duration as ChronoDuration, Utc};
use cluster_key::{answered_amiss, internal_routes, wrong_keys_are_counted_together};
use fake_marketplace::{closed_origin, FakeMarketplace};
use http_body_util::BodyExt;
use logged::Logged;
use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_app::enterprise::{EnterpriseContext, EnterpriseError, EnterpriseModule, EnterpriseMount};
use ou_app::recover_admin::recover_admin;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings};
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::PermissionRefresher;
use ou_domain_core::billing_projects::PlanChanged;
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::marketplace::{
    CloudMarketplaceKind, PgMarketplaceStore, ResolvedMarketplacePurchase, MARKETPLACE_CLAIM_COOKIE,
};
use ou_ee::server::{
    init_outcome, is_billing_enabled, OneUptimeEnterprise, ENTERPRISE_ROUTERS,
    ENTERPRISE_SERVER_MODULE_NAME, SERVER_MODULE_SENTINEL,
};
use ou_ee::workers::enterprise_job_catalog;
use ou_ee::{FaultIsolatedReport, ENTERPRISE_AREAS};
use ou_frontend_host::spa::ProductBranding;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::not_ported::is_not_run;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a context is built from: nothing it names answers, and PostgreSQL
/// refuses every query at once.
struct Parts {
    config: AppConfig,
    env: EnvSource,
    datastores: Datastores,
    database: AppDatabase,
    key: TokenSigningKey,
    auth: Option<Arc<PgAuthResolver>>,
}

impl Parts {
    async fn new(pairs: &[(&str, &str)]) -> Result<Self, Box<dyn std::error::Error>> {
        let mut all_pairs: Vec<(&str, &str)> = pairs.to_vec();
        if !all_pairs.iter().any(|(k, _)| *k == "BLOB_STORE_BACKEND") {
            all_pairs.push(("BLOB_STORE_BACKEND", "memory"));
        }
        let env = EnvSource::from_pairs(all_pairs);
        let config = AppConfig::from_env(&env, Some(AppRole::All), None)?;
        let mut datastores = Datastores::connect(&env, Duration::ZERO).await?;
        let closed = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
        closed.close().await;
        datastores.postgres = closed;
        let database = AppDatabase::new(&env, &datastores)?;
        let key = TokenSigningKey::from_encryption_secret(Some(concat!("ee-server-", "test-key")));
        Ok(Self {
            config,
            env,
            datastores,
            database,
            key,
            auth: None,
        })
    }

    fn context(&self) -> EnterpriseContext<'_> {
        EnterpriseContext {
            config: &self.config,
            env: &self.env,
            datastores: &self.datastores,
            signing_key: &self.key,
            database: &self.database,
            auth: self.auth.as_ref(),
            identity: None,
        }
    }
}

#[tokio::test]
async fn it_is_nodes_enterprise_module_and_readies_every_area() -> TestResult {
    let module = OneUptimeEnterprise::default();
    assert_eq!(module.name(), ENTERPRISE_SERVER_MODULE_NAME);
    assert_eq!(module.name(), "oneuptime-enterprise");
    assert_eq!(module.version(), env!("CARGO_PKG_VERSION"));
    // Before init, branding & help-and-support return None cleanly.
    assert!(module.product_branding().await.is_none());
    assert!(!module.may_show_own_branding());
    assert_eq!(module.help_and_support_settings().await?, None);
    module.forget_help_and_support_settings();

    let parts = Parts::new(&[]).await?;
    assert!(module.audit_log_recorder(&parts.datastores).is_some());
    assert_eq!(module.init(&parts.context()).await, Ok(()));
    // One source of session lengths, for the identity routes and the
    // session checks alike: the provider the SessionLength area read.
    let lengths = module
        .session_lengths(&parts.context())
        .ok_or("no session lengths")?;
    let again = module
        .session_lengths(&parts.context())
        .ok_or("no session lengths the second time")?;
    assert!(Arc::ptr_eq(&lengths, &again));
    // One EnterpriseLicensing adapter shared by GET /api/global-config/license and seat checks.
    let licensing = module
        .licensing(&parts.context())
        .ok_or("no enterprise licensing")?;
    let licensing_again = module
        .licensing(&parts.context())
        .ok_or("no enterprise licensing the second time")?;
    assert!(Arc::ptr_eq(&licensing, &licensing_again));
    // Nothing could be read: a session check that cannot know them refuses.
    assert!(lengths.user_session_lengths().await.is_err());
    // Nor the license, the branding or where people are sent for help: OneUptime's own.
    assert_eq!(module.help_and_support_settings().await?, None);
    assert!(module.product_branding().await.is_none());
    assert!(!module.may_show_own_branding());
    // The marker the image checks find in a binary with the module in it.
    assert_eq!(SERVER_MODULE_SENTINEL, "ONEUPTIME_EE_SERVER_MODULE_v1");
    assert!(format!("{module:?}").contains(SERVER_MODULE_SENTINEL));
    Ok(())
}

#[test]
fn a_failing_area_is_reported_in_nodes_words_and_stops_no_other() {
    let report = FaultIsolatedReport {
        executed_areas: ENTERPRISE_AREAS.to_vec(),
        failures: vec![
            ("License", "the license could not be read".to_string()),
            ("Billing", "Stripe refused".to_string()),
        ],
    };
    assert_eq!(
        init_outcome("init", &report),
        Err(EnterpriseError(
            "Enterprise init failed in 2 area(s): License: the license could not be read; Billing: Stripe refused"
                .to_string()
        ))
    );
    assert_eq!(
        init_outcome("init", &FaultIsolatedReport::default()),
        Ok(())
    );
}

#[tokio::test]
async fn every_router_is_mounted_and_billings_only_with_billing() -> TestResult {
    let module = OneUptimeEnterprise::default();
    let community = Parts::new(&[]).await?;
    let routers = module.routers(&community.context());
    assert_eq!(routers.len(), 12);
    assert!(routers.iter().all(|router| router.router.is_ok()));
    assert!(!routers
        .iter()
        .any(|router| router.name.contains("license server")
            || router.name.contains("marketplaces")
            || router.name.contains("Vercel")));
    assert!(routers.iter().any(|router| router.name.contains("billing")));

    // Exercise with explicit shared PgAuthResolver, signing private key, and Valkey cache.
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let priv_pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        BASE64_STD.encode(pkcs8.as_ref())
    );
    let mut saas = Parts::new(&[
        ("BILLING_ENABLED", "true"),
        ("ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY", &priv_pem),
    ])
    .await?;
    let resolver = Arc::new(PgAuthResolver::with_signing_key(
        saas.datastores.postgres.clone(),
        PgAuthSettings::default(),
        saas.key.active_key().to_string(),
    ));
    saas.auth = Some(resolver);
    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        if let Ok(valkey) = ValkeyCacheBackend::connect(&url).await {
            saas.datastores.cache = Some(Arc::new(valkey));
        }
    }
    let routers = module.routers(&saas.context());
    assert_eq!(routers.len(), ENTERPRISE_ROUTERS.len());
    assert_eq!(routers.len(), 15);
    for (router, spec) in routers.iter().zip(ENTERPRISE_ROUTERS) {
        assert_eq!((router.mount, router.name), (spec.mount, spec.name));
        assert!(
            router.router.is_ok(),
            "router {} was not mounted",
            spec.name
        );
        assert!(ENTERPRISE_AREAS.contains(&spec.area), "{}", spec.area);
    }
    assert_eq!(
        routers
            .iter()
            .filter(|router| router.mount == EnterpriseMount::AdminHealth)
            .count(),
        1
    );
    // Without Valkey, each still mounts, with a cache of this process's own.
    saas.datastores.cache = None;
    let routers = module.routers(&saas.context());
    assert_eq!(routers.len(), ENTERPRISE_ROUTERS.len());
    assert!(routers.iter().all(|router| router.router.is_ok()));

    // BILLING_ENABLED is exactly `true`, as Node reads it.
    let spelled = Parts::new(&[("BILLING_ENABLED", "True")]).await?;
    assert!(!is_billing_enabled(&spelled.env));
    assert_eq!(module.routers(&spelled.context()).len(), 12);
    Ok(())
}

/// The module's routes that only OneUptime's own services call, behind the check of the
/// installation's cluster key as the server's own are (`ou-app`'s `internal_routes`).
const INTERNAL_ROUTES: [&str; 1] = ["POST /api/notification/custom-channel/send"];

#[tokio::test]
async fn an_internal_route_takes_the_installations_own_key_and_no_other(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let own = "an-installations-own-secret";
    // What an installation without a secret of its own derives from its signing key
    // (`Parts::key`), printed by Node's `crypto.createHmac`.
    let derived = "35fbe101d04322da509f1e83f9d9f93677ce104c4494927e4523f7ecb5eddf4f";
    for (secret, key, another) in [
        (own, own, derived),
        ("please-change-this-to-random-value", derived, own),
    ] {
        let parts = Parts::new(&[("ONEUPTIME_SECRET", secret)])
            .await
            .map_err(|error| error.to_string())?;
        let mut routes = Router::new();
        for mounted in OneUptimeEnterprise::default().routers(&parts.context()) {
            routes = routes.merge(mounted.mount.place(mounted.router?));
        }
        let found = internal_routes(&routes, &routes).await?;
        assert_eq!(found, INTERNAL_ROUTES);
        let amiss = answered_amiss(&routes, &INTERNAL_ROUTES, key, another).await?;
        assert_eq!(amiss, Vec::<String>::new());
        wrong_keys_are_counted_together(&routes, &INTERNAL_ROUTES, key).await?;
    }
    Ok(())
}

#[tokio::test]
async fn billing_goes_to_one_stripe_provider_and_only_with_billing() -> TestResult {
    let community = Parts::new(&[]).await?;
    let module = OneUptimeEnterprise::default();
    assert!(module.billing_provider(&community.context()).is_none());

    let key = ["sk_test_", "ee", "_server_module"].concat();
    let saas = Parts::new(&[("BILLING_ENABLED", "true"), ("BILLING_PRIVATE_KEY", &key)]).await?;
    let provider = module
        .billing_provider(&saas.context())
        .ok_or("no billing provider with billing on")?;
    let again = module
        .billing_provider(&saas.context())
        .ok_or("no billing provider the second time")?;
    assert!(Arc::ptr_eq(&provider, &again));
    assert!(!format!("{provider:?}").contains(&key));
    assert!(!format!("{module:?}").contains(&key));

    // Without a key, Stripe's client is still built, as Node's is: Stripe
    // refuses its calls.
    let keyless = Parts::new(&[("BILLING_ENABLED", "true")]).await?;
    assert!(OneUptimeEnterprise::default()
        .billing_provider(&keyless.context())
        .is_some());
    Ok(())
}

/// Core's plan change tells the module's marketplace billing of a marketplace-billed
/// project's new plan (`getProjectBillingHooks`). What it hands over reads the billing
/// settings the module keeps: before they are read, with billing off, nothing is done
/// (`tests/vercel_marketplace.rs` moves a resource's plan with them).
#[tokio::test]
async fn a_marketplace_billed_plan_change_is_told_to_the_modules_billing() -> TestResult {
    let module = OneUptimeEnterprise::default();
    let hooks = module
        .project_billing_hooks()
        .ok_or("no project billing hooks")?;
    for marketplace in ["Vercel", "AWS"] {
        hooks
            .after_marketplace_plan_change(Uuid::new_v4(), marketplace, "price_growth")
            .await;
    }
    Ok(())
}

#[tokio::test]
async fn registers_all_21_enterprise_worker_jobs() -> TestResult {
    let mut parts = Parts::new(&[("BILLING_ENABLED", "true")]).await?;
    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        if let Ok(valkey) = ValkeyCacheBackend::connect(&url).await {
            parts.datastores.cache = Some(Arc::new(valkey));
        }
    }
    let module = OneUptimeEnterprise::default();
    let mut executors = DomainExecutorRegistry::ported_only();
    let deps = ExecutorDeps::new(
        parts.datastores.postgres.clone(),
        parts.database.service(),
        Arc::new(LocalCacheBackend::new(64)),
    );
    module.register_worker_jobs(&mut executors, &deps, &parts.env, &parts.datastores);
    assert_eq!(enterprise_job_catalog().len(), 23);
    // Beside them, the three jobs that tell people what they are owed.
    assert_eq!(executors.extra_jobs().len(), 26);
    // Each is registered, and runs unless the not-ported register says it is
    // not run (#14546): then it is neither scheduled nor taken.
    for spec in enterprise_job_catalog() {
        assert!(
            executors.has_executor(spec),
            "Enterprise job {} was not registered",
            spec.name
        );
        assert_eq!(
            executors.runs(spec),
            !is_not_run(spec.name),
            "Enterprise job {} runs unless it is not ported",
            spec.name
        );
    }
    // And the daily count of Data Observability's watched tables, the community server's job,
    // run with their cost told to Stripe.
    assert!(executors
        .job_overrides()
        .contains(&"DataObservability:CountWatchedTables"));
    assert_eq!(executors.job_overrides().len(), 27);
    Ok(())
}

/// An edition whose every feature is on, which keeps the features it was asked about.
#[derive(Debug, Default)]
struct EveryFeature(Mutex<Vec<String>>);

impl EnterpriseFeatures for EveryFeature {
    fn is_feature_active(&self, feature: &str) -> bool {
        self.0.lock().push(feature.to_string());
        true
    }

    fn is_enterprise_edition(&self) -> bool {
        true
    }
}

/// The emails of the module's jobs are written with this edition's features, as the ones every
/// other job sends are (#16868): the Community Edition's would leave the server's own support
/// address and name out of them.
#[tokio::test]
async fn the_emails_of_the_modules_jobs_ask_this_editions_features() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // A mail server that answers nobody: the email is written, and not taken.
    let mut parts = Parts::new(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Custom SMTP"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "oneuptime@acme.test"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
        ("GLOBAL_EMAIL_SMTP_HOST", "127.0.0.1"),
        ("GLOBAL_EMAIL_SMTP_PORT", "1"),
    ])
    .await?;
    parts.datastores.postgres = pool.clone();
    parts.database = AppDatabase::new(&parts.env, &parts.datastores)?;
    sqlx::raw_sql(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin")
           VALUES (gen_random_uuid(), 1, 'admin@acme.test', 'admin', true);
           UPDATE "GlobalConfig" SET "postgresWraparoundNotificationEnabled" = true,
                                     "postgresWraparoundNotificationThresholdPercent" = 0"#,
    )
    .execute(&pool)
    .await?;

    let module = OneUptimeEnterprise::default();
    assert_eq!(module.init(&parts.context()).await, Ok(()));
    let features = Arc::new(EveryFeature::default());
    let deps = ExecutorDeps::new(
        pool,
        parts.database.service(),
        Arc::new(LocalCacheBackend::new(64)),
    )
    .with_enterprise_features(Arc::clone(&features) as Arc<dyn EnterpriseFeatures>);
    let mut executors = DomainExecutorRegistry::ported_only();
    module.register_worker_jobs(&mut executors, &deps, &parts.env, &parts.datastores);
    let job = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == "InstanceHealth:EvaluatePostgresHealth")
        .ok_or("no health job")?;
    let run = WorkerJobContext::new(job.name, job.queue, json!({}), JobDeadline::none());
    features.0.lock().clear();
    let done = executors.resolve(job).execute(job, &run).await?;
    assert!(done.summary.contains("failed: 1"), "{}", done.summary);
    let asked = features.0.lock().clone();
    assert!(asked.iter().any(|feature| feature == "help-and-support"));
    Ok(())
}

/// The lengths, branding, and help-and-support settings a master admin sets in
/// GlobalConfig: read at boot and forgotten on write.
#[tokio::test]
async fn sessions_branding_and_help_are_read_from_global_config() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut parts = Parts::new(&[("BILLING_ENABLED", "false")]).await?;
    parts.datastores.postgres = pool.clone();
    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        if let Ok(valkey) = ValkeyCacheBackend::connect(&url).await {
            parts.datastores.cache = Some(Arc::new(valkey));
        }
    }

    let set_session = |minutes: i32| {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "sessionLengthInMinutes" = $1 WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .bind(minutes)
        .execute(&pool)
    };
    set_session(600).await?;

    // Minimal valid 1x1 PNG data URL.
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let logo_data_url = format!("data:image/png;base64,{png_b64}");
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "brandingProductName" = 'AcmeStatus',
               "brandingWebsiteUrl" = 'https://acme.example',
               "brandingLogo" = $1,
               "brandingDarkLogo" = $1,
               "brandingFavicon" = $1,
               "helpAndSupport" = '{"supportEmail":"help@acme.example"}'::jsonb
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&logo_data_url)
    .execute(&pool)
    .await?;

    let module = OneUptimeEnterprise::default();
    assert_eq!(module.init(&parts.context()).await, Ok(()));

    // Session lengths read at boot and re-read after forget.
    let lengths = module
        .session_lengths(&parts.context())
        .ok_or("no session lengths")?;
    set_session(120).await?;
    let held = lengths
        .user_session_lengths()
        .await?
        .ok_or("no lengths read at boot")?;
    assert_eq!(held.standard.length_in_minutes, Some(600));
    assert_eq!(held.sso.length_in_minutes, Some(600));
    lengths.forget_user_session_lengths();
    let read = lengths
        .user_session_lengths()
        .await?
        .ok_or("no lengths after the change")?;
    assert_eq!(read.standard.length_in_minutes, Some(120));

    // Help and support cached at boot and re-read after forget.
    let help = module
        .help_and_support_settings()
        .await?
        .ok_or("no help settings")?;
    assert_eq!(help["supportEmail"], "help@acme.example");
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "helpAndSupport" = '{"supportEmail":"new@acme.example"}'::jsonb
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    module.forget_help_and_support_settings();
    let updated_help = module
        .help_and_support_settings()
        .await?
        .ok_or("no updated help settings")?;
    assert_eq!(updated_help["supportEmail"], "new@acme.example");

    // A trial allows no white label: the name, the logo and the emails stay OneUptime's own,
    // whatever is stored (#16862).
    assert!(module.product_branding().await.is_none());
    assert!(module.held_product_branding().is_none());
    assert!(!module.may_show_own_branding());

    // With a signed Ed25519 white-label token trusted by a custom key ring, product_branding()
    // returns the product name and all three asset URLs.
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;
    let now = Utc::now();
    let (_, wl_token) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-wl".to_string(),
            license_key: "wl-key".to_string(),
            company_name: "Acme".to_string(),
            user_limit: Some(50),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseLicenseToken" = $1
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&wl_token)
    .execute(&pool)
    .await?;

    let wl_module = OneUptimeEnterprise::with_license_key_ring(ring.clone());
    assert_eq!(wl_module.init(&parts.context()).await, Ok(()));
    assert!(wl_module.may_show_own_branding());
    assert_eq!(
        wl_module.product_branding().await,
        Some(ProductBranding {
            product_name: Some("AcmeStatus".to_string()),
            website_url: Some("https://acme.example".to_string()),
            logo_url: Some("/api/branding/logo".to_string()),
            is_logo_email_safe: true,
            dark_logo_url: Some("/api/branding/dark-logo".to_string()),
            favicon_url: Some("/api/branding/favicon".to_string()),
        })
    );
    // Text messages, calls and push messages go by the same.
    assert_eq!(
        wl_module.held_product_branding(),
        wl_module.product_branding().await
    );
    assert!(wl_module.help_and_support_settings().await?.is_some());

    // With nothing set, a license that allows a white label still answers a branding: an empty
    // one, by which the Admin Dashboard shows Settings > White Label (#16862).
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "brandingProductName" = NULL,
               "brandingWebsiteUrl" = NULL,
               "brandingLogo" = NULL,
               "brandingDarkLogo" = NULL,
               "brandingFavicon" = NULL
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let empty_wl_module = OneUptimeEnterprise::with_license_key_ring(ring.clone());
    assert_eq!(empty_wl_module.init(&parts.context()).await, Ok(()));
    assert_eq!(
        empty_wl_module.product_branding().await,
        Some(ProductBranding::default())
    );

    // Once the license lapses past its grace, all of it is OneUptime's own again (#14825,
    // #16862).
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "brandingProductName" = 'AcmeStatus',
               "brandingLogo" = $1
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&logo_data_url)
    .execute(&pool)
    .await?;
    let (_, lapsed_token) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-lapsed".to_string(),
            license_key: "lapsed-key".to_string(),
            company_name: "Acme".to_string(),
            user_limit: Some(50),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now - ChronoDuration::days(30)).timestamp(),
            iat: Some((now - ChronoDuration::days(60)).timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "enterpriseLicenseToken" = $1
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(&lapsed_token)
    .execute(&pool)
    .await?;
    let lapsed_module = OneUptimeEnterprise::with_license_key_ring(ring);
    assert_eq!(lapsed_module.init(&parts.context()).await, Ok(()));
    assert_eq!(lapsed_module.help_and_support_settings().await?, None);
    assert!(lapsed_module.product_branding().await.is_none());
    assert!(lapsed_module.held_product_branding().is_none());
    assert!(!lapsed_module.may_show_own_branding());
    Ok(())
}

#[tokio::test]
async fn app_database_with_enterprise_registers_all_hooks_without_collision() -> TestResult {
    let parts = Parts::new(&[("BILLING_ENABLED", "true")]).await?;
    let module: Arc<dyn EnterpriseModule> = Arc::new(OneUptimeEnterprise::default());
    let _db = AppDatabase::with_enterprise(&parts.env, &parts.datastores, Some(&module))?;
    Ok(())
}

/// `oneuptime recover-admin` runs beside the server, and what it does is in the audit log all the
/// same (#13401): it knows as well as the server does whose plan has one.
#[tokio::test]
async fn a_master_admin_let_back_in_is_in_the_audit_log_of_their_project() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    sqlx::query(
        r#"WITH "ada" AS (
               INSERT INTO "User" (version, email, slug, "isMasterAdmin")
               VALUES (1, 'ada@example.com', 'ada', true) RETURNING _id
           ), "shop" AS (
               INSERT INTO "Project" (version, name, slug, "enableAuditLogs", "planName")
               VALUES (1, 'Shop', 'shop', true, 'Enterprise') RETURNING _id
           ), "owners" AS (
               INSERT INTO "Team" (version, "projectId", name, slug)
               SELECT 1, _id, 'Owners', 'owners' FROM "shop" RETURNING _id, "projectId"
           )
           INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           SELECT 1, "owners"."projectId", "owners"._id, "ada"._id, true FROM "owners", "ada""#,
    )
    .execute(&pool)
    .await?;
    let url = url::Url::parse(db.url())?;
    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("BLOB_STORE_BACKEND", "memory"),
        ("DATABASE_HOST", url.host_str().unwrap_or_default()),
        ("DATABASE_PORT", &url.port().unwrap_or(5432).to_string()),
        ("DATABASE_USERNAME", url.username()),
        ("DATABASE_PASSWORD", url.password().unwrap_or_default()),
        ("DATABASE_NAME", url.path().trim_start_matches('/')),
    ]);
    let config = AppConfig::from_env(&env, Some(AppRole::All), None)?;
    let module: Arc<dyn EnterpriseModule> = Arc::new(OneUptimeEnterprise::default());
    recover_admin(&config, &env, Some(module), "ada@example.com").await?;
    let entries: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "entry" FROM "ou_jobs", jsonb_array_elements("payload"::jsonb -> 'data' -> 'rows') "entry"
           WHERE "queue" = 'AuditLogWrite'"#,
    )
    .fetch_all(&pool)
    .await?;
    let said: Vec<[&Value; 3]> = entries
        .iter()
        .map(|entry| ["resourceName", "action", "userType"].map(|name| &entry[name]))
        .collect();
    assert_eq!(said, [["ada@example.com", "Update", "System"]]);
    Ok(())
}

/// The Slack channel the settings name for changes of subscriptions
/// (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`) is told of each, whoever makes it: here a
/// marketplace that suspends a purchase, and a customer who changes the plan (#17389). The one
/// named here is not Slack's, so no message leaves, and the log says so of each. And the server
/// goes by each at once, though its access checks remember a project for a minute (#17594). The
/// one they name for new projects is told of one made for a purchase, which gets the default
/// records the server's own service makes, and lets its buyer in at once (#17643).
#[tokio::test]
async fn whoever_changes_a_subscription_tells_the_channel_the_settings_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (microsoft, entra) = (FakeMarketplace::default(), FakeMarketplace::default());
    let token_url = format!("{}/token", entra.serve().await?);
    let mut parts = Parts::new(&[
        ("BILLING_ENABLED", "true"),
        ("AZURE_MARKETPLACE_TENANT_ID", "tenant-of-the-offer"),
        ("AZURE_MARKETPLACE_CLIENT_ID", "fulfillment-app"),
        ("AZURE_MARKETPLACE_CLIENT_SECRET", "app-secret"),
        ("AZURE_MARKETPLACE_TOKEN_URL", &token_url),
        ("AZURE_MARKETPLACE_API_BASE_URL", &microsoft.serve().await?),
        ("VERCEL_MARKETPLACE_CLIENT_ID", "oac_oneuptime"),
        ("VERCEL_MARKETPLACE_CLIENT_SECRET", "vercel-secret"),
        (
            "NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE",
            "https://chat.example.com/services/T/B/x",
        ),
        (
            "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT",
            "https://chat.example.com/services/T/B/y",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth,price_growth_yearly,22,264,2,14",
        ),
    ])
    .await?;
    parts.datastores.postgres = pool.clone();
    let (access, _) = AccessChecks::over(&pool);
    parts.auth = Some(Arc::clone(&access.0));
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "billingMarketplace",
               "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus")
           VALUES ($1, 1, 'Acme', 'acme', 'Azure', 'active', 'active')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
               (version, marketplace, "externalSubscriptionId", status, "projectId")
           VALUES (1, 'Azure', 'az-sub-1', 'Active', $1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let vercel = closed_origin().await?;
    let module: Arc<dyn EnterpriseModule> =
        Arc::new(OneUptimeEnterprise::with_vercel_at(&vercel, &vercel));
    parts.database = AppDatabase::with_enterprise(&parts.env, &parts.datastores, Some(&module))?;
    let refresher: Arc<dyn PermissionRefresher> = access.0.clone();
    assert!(parts.database.permissions().relay_to(refresher));
    let routers = module.routers(&parts.context());
    let api = routers
        .into_iter()
        .find(|router| router.name.contains("marketplaces"))
        .ok_or("no marketplaces")?;
    let api = api.router.map_err(|_| "not mounted")?;
    let (logged, _guard) = Logged::start();
    let refused_of = |project: Uuid, count: usize| {
        let logged = logged.clone();
        async move {
            for _ in 0..600 {
                if logged.with("Error sending slack message").len() >= count {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let lines = logged.with("Error sending slack message");
            let of_the_project = |line: &String| line.contains(&project.to_string());
            lines.iter().filter(|line| of_the_project(line)).count()
        }
    };
    let refused = |count: usize| refused_of(project, count);

    assert!(!access.are_unpaid(project).await?);
    entra.answer_json(200, json!({ "access_token": "landing-token" }));
    microsoft.answer_json(
        200,
        json!({
            "id": "az-sub-1",
            "subscription": { "id": "az-sub-1", "saasSubscriptionStatus": "Suspended" },
        }),
    );
    let landing = Request::get("/marketplace/azure/landing?token=t").body(Body::empty())?;
    let answer = api.clone().oneshot(landing).await?;
    assert_eq!(answer.status(), StatusCode::SEE_OTHER);
    assert_eq!(refused(1).await, 1);
    assert!(access.are_unpaid(project).await?);

    let paid = r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'active',
                      "paymentProviderMeteredSubscriptionStatus" = 'active'"#;
    sqlx::query(paid).execute(&pool).await?;
    let billing = module.project_billing_hooks().ok_or("no billing hooks")?;
    billing
        .after_plan_change(&PlanChanged {
            project_id: project,
            from_plan_id: None,
            to_plan_id: "price_growth".to_string(),
            subscription_ids_pending_cancellation: vec!["sub_left_open".to_string()],
        })
        .await;
    assert_eq!(refused(3).await, 3);
    assert!(!access.are_unpaid(project).await?);

    let (buyer, session) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, name)
           VALUES ($1, 1, 'ada@acme.test', 'ada', 'Ada')"#,
    )
    .bind(buyer)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSession" (_id, version, "userId", "refreshToken",
               "refreshTokenExpiresAt", "isRevoked")
           VALUES ($1, 1, $2, 'refresh', NOW() + INTERVAL '1 day', false)"#,
    )
    .bind(session)
    .bind(buyer)
    .execute(&pool)
    .await?;
    let signed_in = SessionTokenFields {
        user_id: buyer.to_string(),
        email: "ada@acme.test".to_string(),
        name: "Ada".to_string(),
        timezone: None,
        is_master_admin: false,
        is_global_login: true,
        session_id: session.to_string(),
        signed_in_at_ms: None,
        last_active_at_ms: None,
    };
    let known = access.0.get_user_global_permissions(&signed_in.user_id);
    assert!(known.await?.project_ids.is_empty());
    let token = sign_session_token("secret", &signed_in, Utc::now().timestamp() - 1, 900);
    // Vercel starts what is bought there itself, so it is not asked to.
    let purchase = ResolvedMarketplacePurchase::new("icfg_1/shop");
    let claim = PgMarketplaceStore::new(pool.clone())
        .record_claim(CloudMarketplaceKind::Vercel, &purchase)
        .await?;
    let choice = json!({ "projectName": "Acme Shop", "planId": "price_growth" });
    let complete = Request::post("/marketplace/purchase/complete")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            header::COOKIE,
            format!("{MARKETPLACE_CLAIM_COOKIE}={claim}"),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(choice.to_string()))?;
    let answer = api.oneshot(complete).await?;
    let status = answer.status();
    let answer: Value = serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let bought = answer["projectId"].as_str().ok_or("a project")?;
    let known = access.0.get_user_global_permissions(&signed_in.user_id);
    assert_eq!(known.await?.project_ids, [bought]);
    let bought = Uuid::parse_str(bought)?;
    let of_the_service: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "NetworkSiteType" WHERE "projectId" = $1"#)
            .bind(bought)
            .fetch_one(&pool)
            .await?;
    assert!(of_the_service > 0);
    // Of its purchase, on the channel for subscriptions, and of the project itself.
    assert_eq!(refused_of(bought, 5).await, 2);
    Ok(())
}

/// The files with words in `folder`, without the Enterprise code and what is built, fetched or
/// recorded for a test.
fn written_in(folder: &Path, files: &mut Vec<PathBuf>) -> TestResult {
    const LEFT_OUT: [&str; 11] = [
        "ee",
        "node_modules",
        "target",
        "build",
        "dist",
        "coverage",
        "output",
        "fixtures",
        "playwright-report",
        ".git",
        ".claude",
    ];
    const WORDS: [&str; 20] = [
        "ts", "tsx", "js", "jsx", "json", "ejs", "hbs", "j2", "html", "css", "md", "yml", "yaml",
        "env", "sh", "sql", "tpl", "py", "rs", "toml",
    ];
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        if kind.is_dir() {
            if !LEFT_OUT.contains(&entry.file_name().to_string_lossy().as_ref()) {
                written_in(&path, files)?;
            }
        } else if kind.is_file() {
            let extension = path.extension().unwrap_or_default().to_string_lossy();
            if WORDS.contains(&extension.as_ref()) {
                files.push(path);
            }
        }
    }
    Ok(())
}

/// Only a license that has the option shows it (`ee/README.md`, "White-labelling"). So nothing
/// outside of `ee/` names it but the license server's switch, in the schema and in what is made
/// from it: the rest of the server knows of an installation's own branding.
#[test]
fn the_option_is_named_in_the_enterprise_code_alone() -> TestResult {
    const SCHEMA: [&str; 3] = [
        "packages/Common/Models/DatabaseModels/EnterpriseLicense.ts",
        "packages/SDK/src/generated/InternalModels/EnterpriseLicense.ts",
        "rust/crates/ou-db-pg/baseline/schema.sql",
    ];
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut files = Vec::new();
    written_in(&repository, &mut files)?;
    assert!(files.len() > 10_000, "read {} files", files.len());
    let mut named = Vec::new();
    for file in &files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let text = text.to_ascii_lowercase();
        if ["whitelabel", "white-label", "white_label"]
            .iter()
            .any(|name| text.contains(name))
        {
            let place = file.strip_prefix(&repository)?;
            named.push(place.to_string_lossy().replace('\\', "/"));
        }
    }
    named.sort();
    assert_eq!(named, SCHEMA);
    Ok(())
}
