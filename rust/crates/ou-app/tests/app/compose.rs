//! The composed server role: its datastores, its boot, and the routers of its
//! feature sets, at Node's paths, behind Node's middleware.

use std::time::Duration;

use axum::http::Method;
use ou_app::features::{runtime_info, Routes};
use ou_app::keys::token_signing_key;
use ou_app::{AppError, AppFiles, BootPolicy, BootStep, ServerInputs};
use ou_auth::crypto_tokens::{JsonWebToken, UserSessionClaims};
use ou_auth::store::{IdentityStore, UserRecord};
use ou_config::EnvSource;
use ou_frontend_host::spa::NOT_A_MASTER_ADMIN_MESSAGE;
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_ingest::probe_ingest::MISSING_PROBE_ID_OR_KEY_MESSAGE;
use ou_runtime::RuntimeState;
use serde_json::{json, Value};

use crate::support::{
    compose, config, get, identity_store, image, mounted, post_json, request, send, write,
    Services, TestResult, LIMIT,
};

const CLUSTER: &str = concat!("compose-test-", "cluster-key");

#[test]
fn the_image_s_files_are_where_node_keeps_them() {
    let default = AppFiles::from_env(&EnvSource::new());
    assert_eq!(
        default.root,
        std::path::PathBuf::from(AppFiles::DEFAULT_ROOT)
    );
    let custom = AppFiles::from_env(&EnvSource::from_pairs([(
        "ONEUPTIME_FILES_ROOT",
        "/srv/files",
    )]));
    assert_eq!(custom.app(), std::path::PathBuf::from("/srv/files/app"));
    assert_eq!(
        custom.common(),
        std::path::PathBuf::from("/srv/files/Common")
    );
}

fn names(list: &Value, key: &str) -> Vec<String> {
    list[key]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|entry| entry["router"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_all_role_mounts_what_has_real_stores() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let files = image()?;
    let env = services.env(&[
        ("HOST", "oneuptime.example.com"),
        ("ONEUPTIME_SECRET", CLUSTER),
        ("APP_VERSION", "9.9.9"),
    ]);
    let ran = BootStep::new("the database migrations", || async {
        Ok("nothing to do".to_string())
    });
    let server = compose(&env, files.path(), vec![ran]).await?;
    let mounts = mounted(&server).await?;
    assert!(mounts.mounted.len() >= 9);
    let router = &server.router;
    tokio::time::timeout(LIMIT, async {
        loop {
            if let Ok(ready) = get(router, "/status/ready", &[]).await {
                if ready.status == 200 {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;

    let info = get(router, "/api/runtime-info", &[]).await?.json()?;
    assert_eq!(info["role"], "all");
    assert_eq!(info["routesMounted"], true);
    let mounted_names = names(&info, "mounted");
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_app::ingress")));
    assert!(mounted_names
        .iter()
        .any(|name| name.starts_with("ou_auth::router")));
    assert!(names(&info, "notMounted")
        .iter()
        .any(|name| name.starts_with("ou_base_api")));

    let own = [("host", "oneuptime.example.com")];
    let accounts = get(router, "/accounts/register", &own).await?;
    assert_eq!(accounts.status, 200);

    // The workers' queue size is read at the path a probe posts its own to.
    let queue = get(router, "/metrics/queue-size", &own).await?;
    assert_eq!(queue.status, 200, "{}", queue.body);
    let probe = post_json(router, "/metrics/queue-size", &json!({}), &own).await?;
    assert_eq!(probe.status, 400, "{}", probe.body);
    assert_eq!(probe.json()?["message"], MISSING_PROBE_ID_OR_KEY_MESSAGE);

    // The Admin Dashboard's page is refused to a member who is signed in,
    // their session read from the database with the installation's key.
    let store = identity_store(pool.clone());
    let member = "0d3c1e2f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    store
        .upsert_user(UserRecord {
            id: member.into(),
            email: "member@example.com".into(),
            name: "Member".into(),
            timezone: None,
            clock_format: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let session = store.create_session(member, true, None, None).await?.id;
    let claims = UserSessionClaims {
        user_id: member.into(),
        email: "member@example.com".into(),
        name: "Member".into(),
        timezone: None,
        is_master_admin: false,
        is_global_login: true,
        session_id: session,
        signed_in_at: None,
        last_active_at: None,
    };
    let key = token_signing_key(&pool, &env).await?;
    let token = JsonWebToken::sign_user_login_token(&key, &claims, 900, None)?;
    let cookie = format!("user-token={token}");
    let signed_in = [own[0], ("cookie", cookie.as_str())];
    let refused = get(router, "/admin/users", &signed_in).await?;
    assert_eq!(refused.status, 422);
    assert_eq!(
        refused.json()?,
        json!({ "message": NOT_A_MASTER_ADMIN_MESSAGE })
    );
    assert_eq!(get(router, "/admin/users", &own).await?.status, 200);
    assert_eq!(accounts.header("x-content-type-options"), "nosniff");
    let unknown = get(router, "/api/nothing-here", &own).await?;
    assert_eq!(unknown.status, 404);
    assert_eq!(
        unknown.header("cache-control"),
        "no-store, no-cache, must-revalidate"
    );
    let patched = send(router, request(Method::PATCH, "/status/database", &own)?).await?;
    assert_eq!(patched.status, 405);
    let unknown_method = send(router, request(Method::PATCH, "/accounts/register", &own)?).await?;
    assert_eq!(unknown_method.status, 404);
    let font = get(
        router,
        "/oneuptime-assets/fonts/inter/inter-latin.0123456789.woff2",
        &[],
    )
    .await?;
    assert_eq!(font.status, 200);
    // A docs address without its language is sent to the English page.
    let docs = get(router, "/docs/introduction/getting-started", &own).await?;
    assert_eq!(docs.status, 301);
    let english = get(router, "/docs/en/introduction/getting-started", &own).await?;
    assert_eq!(english.status, 200);
    let reference = get(router, "/reference", &own).await?;
    assert_ne!(reference.status, 404);
    let spec = get(router, "/api/openapi/spec", &own).await?;
    assert_eq!(spec.status, 200);
    let queue = get(router, "/worker/metrics/queue-size", &[]).await?;
    assert_eq!(queue.json()?, json!({"queueSize": 0}));
    let install = get(router, "/install/nothing", &[]).await?;
    assert_eq!(install.status, 404);
    let identity = post_json(router, "/api/identity/login", &json!({}), &own).await?;
    assert_ne!(identity.status, 404);
    let wire = encode_cluster_key_header_value(CLUSTER)?;
    let certificates = post_json(
        router,
        "/api/ingress/certificates",
        &json!({"set": "primary-host"}),
        &[(CLUSTER_KEY_HEADER, wire.as_str())],
    )
    .await?;
    assert_eq!(certificates.status, 200);
    assert!(
        certificates.body.ends_with("\"count\":0}\n"),
        "{}",
        certificates.body
    );
    for path in [
        "/status/database",
        "/status/global-cache",
        "/status/analytics-database",
    ] {
        assert_eq!(get(router, path, &[]).await?.status, 200, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn what_lacks_a_store_or_a_file_is_not_mounted() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // No Valkey, a HOST no passkey can be named for, an image without the docs' sidebar,
    // and billing on (the cloud's Tag Manager setting is read).
    let without_valkey: Vec<(String, String)> = services
        .pairs
        .iter()
        .filter(|(name, _)| !name.starts_with("VALKEY_"))
        .cloned()
        .chain([
            ("HOST".to_string(), "localhost".to_string()),
            ("BILLING_ENABLED".to_string(), "true".to_string()),
        ])
        .collect();
    let empty = tempfile::tempdir()?;
    let server = compose(
        &EnvSource::from_pairs(without_valkey),
        empty.path(),
        Vec::new(),
    )
    .await?;
    let mounts = mounted(&server).await?;
    let lacking: Vec<&str> = mounts.not_mounted.iter().map(|n| n.lacks).collect();
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the passkey")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("a Valkey (VALKEY_HOST): the wrong cluster keys")));
    assert!(lacking
        .iter()
        .any(|lacks| lacks.starts_with("the docs' sidebar")));

    let files = image()?;
    write(files.path(), "app/FeatureSet/Docs/nav.json", "not json")?;
    let bad_host = services.env(&[("HOST", "exa mple.com")]);
    let server = compose(&bad_host, files.path(), Vec::new()).await?;
    let mounts = mounted(&server).await?;
    assert!(mounts
        .not_mounted
        .iter()
        .any(|n| n.lacks == "a HOST a passkey's relying party can be named for"));

    // A worker mounts no frontend: what no route takes is Node's 404.
    let worker = compose(
        &services.env(&[("APP_ROLE", "worker")]),
        files.path(),
        Vec::new(),
    )
    .await?;
    let mounts = mounted(&worker).await?;
    assert!(mounts
        .mounted
        .iter()
        .all(|m| !m.router.starts_with("ou_app::frontend")));
    let unrouted = get(&worker.router, "/dashboard", &[]).await?;
    assert_eq!(unrouted.status, 404);
    assert_eq!(
        unrouted.json()?,
        json!({"message": "Page not found - /dashboard"})
    );
    Ok(())
}

#[tokio::test]
async fn the_routes_wait_for_the_installation_s_key() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    // A database without Node's tables: the signing key cannot be kept yet.
    let Some(admin) = ou_testkit::service_url("OU_TEST_PG_URL")? else {
        return Ok(());
    };
    let bare = ou_testkit::TestPgDatabase::create_on(&admin, None).await?;
    let mut pairs = services.pairs.clone();
    pairs.retain(|(name, _)| !name.starts_with("DATABASE_"));
    pairs.extend(crate::support::postgres_pairs(bare.url())?);
    pairs.push((
        "ENCRYPTION_SECRET".into(),
        "please-change-this-to-random-value".into(),
    ));
    let files = image()?;
    let server = compose(&EnvSource::from_pairs(pairs), files.path(), Vec::new()).await?;
    assert!(server
        .routes
        .mounted_within(Duration::from_millis(300))
        .await
        .is_none());
    let router = &server.router;
    let info = get(router, "/api/runtime-info", &[]).await?.json()?;
    assert_eq!(info["routesMounted"], false);
    let ready = get(router, "/status/ready", &[]).await?;
    assert_eq!(ready.status, 503);
    let page = get(router, "/accounts", &[]).await?;
    assert_eq!(page.status, 503);
    Ok(())
}

#[tokio::test]
async fn routes_not_mounted_yet_answer_503() -> TestResult {
    let env = EnvSource::new();
    let routes = Routes::default();
    assert!(routes.mounts().is_none());
    let early = get(&routes.router(), "/anything", &[]).await?;
    assert_eq!(
        (early.status.as_u16(), early.header("retry-after")),
        (503, "5")
    );
    let info = get(
        &runtime_info(routes, &config(&env)?),
        "/api/runtime-info",
        &[],
    )
    .await?
    .json()?;
    assert_eq!(info["routesMounted"], false);
    assert_eq!(info["mounted"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_datastore_the_role_cannot_use_stops_it() -> TestResult {
    let env = EnvSource::from_pairs([("VALKEY_HOST", "valkey.internal"), ("VALKEY_DB", "300")]);
    let config = config(&env)?;
    let inputs = ServerInputs {
        config: &config,
        env: &env,
        env_names: Vec::new(),
        runtime: RuntimeState::new("app", "OneUptime", "1.0.0", "abc"),
        files: AppFiles::from_env(&env),
        boot_steps: Vec::new(),
        boot_policy: BootPolicy::default(),
        datastore_wait: Duration::from_millis(10),
        health_interval: Duration::from_secs(5),
    };
    assert!(format!("{inputs:?}").contains("ServerInputs"));
    let refused = ou_app::compose(inputs).await;
    assert!(matches!(refused, Err(AppError::Datastore(message)) if message.starts_with("Valkey")));
    Ok(())
}
