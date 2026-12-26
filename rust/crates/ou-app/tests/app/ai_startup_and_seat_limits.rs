//! Startup wiring verification for the docs Ask AI reads (`#16084`)
//! and Enterprise seat-limit enforcement through `ModelHookDeps` & `CoreDomainState` (`#16133`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::docs_tool_reads::{installed_docs_tool_reader, DocsToolReader};
use ou_app::core_domain;
use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_app::edition;
use ou_app::licensing::{EnterpriseLicenseSnapshot, EnterpriseLicensing, SeatUsage};
use ou_app::mcp_docs;
use ou_auth::AuthError;
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_config::AppConfig;
use ou_db_pg::{find_table, DbError, InteractionProps};
use serde_json::{json, Map};
use uuid::Uuid;

use crate::support::{write, Services, TestResult};

const SEAT_LIMIT_MSG: &str =
    "Your OneUptime Enterprise license allows up to 5 users and all 5 seats are in use.";

#[derive(Debug)]
struct SeatExhaustedLicensing;

#[async_trait]
impl EnterpriseLicensing for SeatExhaustedLicensing {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        Ok(EnterpriseLicenseSnapshot::missing(None))
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        None
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        Ok(Some(SeatUsage {
            is_enforced: true,
            user_limit: Some(5),
            seats_in_use: 5,
            seats_remaining: Some(0),
            has_seat_for_new_user: false,
            seats_used_by_other_instances: 0,
        }))
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        Err(DbError::BadData(SEAT_LIMIT_MSG.to_string()))
    }
}

#[tokio::test]
async fn ask_ai_reads_the_docs_of_the_image_it_runs_from() -> TestResult {
    // An image without docs installs none, and says so.
    mcp_docs::install_for_ask_ai(tempfile::tempdir()?.path());
    let app_dir = tempfile::tempdir()?;
    write(
        app_dir.path(),
        "FeatureSet/Docs/nav.json",
        json!([{
            "section": "Notifications",
            "title": "Notifications",
            "links": [
                { "title": "Notification Methods", "url": "/docs/notifications/notification-methods", "isGuide": false },
            ],
        }])
        .to_string(),
    )?;
    write(
        app_dir.path(),
        "FeatureSet/Docs/Content/en/notifications/notification-methods.md",
        "# Notification Methods\n\nAdd your phone number for SMS notifications and voice calls.\n\n## SMS Setup\n\nVerify your mobile number in User Settings.\n",
    )?;
    write(
        app_dir.path(),
        "FeatureSet/Docs/Locales/en.json",
        json!({ "navGroups": { "Notifications": "Notifications" }, "navLinks": { "Notification Methods": "Notification Methods" } }).to_string(),
    )?;

    mcp_docs::install_for_ask_ai(app_dir.path());
    let docs_reader: Arc<dyn DocsToolReader> =
        installed_docs_tool_reader().ok_or("DocsToolReader should be installed")?;
    let hits = docs_reader
        .search(
            "How do I add a phone number for SMS notifications?",
            "en",
            5,
        )
        .await;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].page, "notifications/notification-methods");
    let page = docs_reader
        .read_page("notifications/notification-methods", "en")
        .await
        .ok_or("expected notifications/notification-methods page")?;
    assert!(page.markdown.contains("SMS notifications"));
    Ok(())
}

#[tokio::test]
async fn model_hook_deps_and_core_domain_enforce_enterprise_seat_limit_via_licensing_relay(
) -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[]);
    let app_config = AppConfig::from_env(&env, None, None)?;
    let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let edition = edition::decide(&env, None)?;
    let auth = Arc::new(InMemoryAuthResolver::new("seat-limit-secret"));
    let cache = Arc::new(LocalCacheBackend::new(100));
    let core = core_domain::state(
        &app_config,
        &env,
        &datastores,
        &database,
        &edition,
        auth,
        cache,
    );

    let user_table = find_table("User").ok_or("User table")?;

    // 1. Before Enterprise licensing is installed (Community Edition), seat checks pass and
    // User creation succeeds through PgService hooks.
    core.seat_limit_checker
        .assert_seat_available_for_new_user()
        .await?;
    let first_email = format!("seat-ok-{}@example.test", Uuid::new_v4());
    let mut first_user = Map::new();
    first_user.insert("email".to_string(), json!(first_email));
    let created = database
        .service()
        .create(
            user_table,
            first_user,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert!(created.record.get("_id").is_some());

    // 2. Install an EnterpriseLicensing provider reporting all seats exhausted.
    database.set_licensing(Arc::new(SeatExhaustedLicensing));

    // 2a. CoreDomainState's seat_limit_checker now refuses with AuthError::BadData.
    let core_err = core
        .seat_limit_checker
        .assert_seat_available_for_new_user()
        .await
        .err()
        .ok_or("CoreDomainState seat_limit_checker must refuse when seats are full")?;
    match core_err {
        AuthError::BadData(msg) => assert_eq!(msg, SEAT_LIMIT_MSG),
        other => return Err(format!("expected AuthError::BadData, got {other:?}").into()),
    }

    // 2b. PgService's ModelHookDeps (AccountWriteHooks::on_before_create) refuses creating a
    // new User row with DbError::BadData and inserts 0 rows in Postgres.
    let blocked_email = format!("seat-blocked-{}@example.test", Uuid::new_v4());
    let mut blocked_user = Map::new();
    blocked_user.insert("email".to_string(), json!(blocked_email));
    let hook_err = database
        .service()
        .create(
            user_table,
            blocked_user,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .err()
        .ok_or("ModelHookDeps must refuse User creation when Enterprise seats are full")?;
    match hook_err {
        DbError::BadData(msg) => assert_eq!(msg, SEAT_LIMIT_MSG),
        other => return Err(format!("expected DbError::BadData, got {other:?}").into()),
    }

    let inserted_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "User" WHERE "email" = $1"#)
            .bind(&blocked_email)
            .fetch_one(&datastores.postgres)
            .await?;
    assert_eq!(inserted_count, 0, "blocked user must not be persisted");
    Ok(())
}
