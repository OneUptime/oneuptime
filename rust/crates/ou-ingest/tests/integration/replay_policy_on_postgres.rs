//! Session replay's policies and liveness on Node's own rows: the
//! `RumApplication` an application identifier names, read as Node's
//! `SessionReplayGateCache` reads it, made on first sight as Node's
//! `findOrCreateByAppIdentifier` makes it and read again as soon as it
//! changes; and an application seen alive written as Node's
//! `ResourceHeartbeat` writes it, gated on Valkey across processes.
use crate::logged::Logged;
use async_trait::async_trait;
use fred::prelude::{Builder, KeysInterface};
use ou_billing::SubscriptionPlans;
use ou_cache::generations::dispatch_bump_message;
use ou_cache::testing::ValkeyAway;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_ingest::replay_liveness::{ApplicationLiveness, ReplayMark, RumApplicationLiveness};
use ou_ingest::replay_policy::{
    new_application_view, PgSessionReplayPolicySource, PolicyReadError, ProjectReplay,
    RumApplicationRow, SessionReplayGate, SessionReplayPolicyRefusal,
    SessionReplayPolicyResolution, SessionReplayPolicySource,
};
use ou_ingest::replay_valkey::{ReplayValkey, ValkeyReplay};
use ou_model_hooks::rum_application::replay_gate::REPLAY_SETTINGS_NAMESPACE;
use ou_model_hooks::rum_application::replay_plan::ReplayPlans;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::ttl_cache::ManualClock;
use ou_testkit::TestPgDatabase;
use serde_json::json;
use sqlx::PgPool;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

/// A database with a project that allows replay.
struct Db {
    _db: TestPgDatabase,
    pool: PgPool,
    project_id: String,
}

async fn db() -> Result<Option<Db>, Failure> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isSessionReplayAllowed") VALUES ($1::uuid, 1, 'P', $2, true)"#,
    )
    .bind(&project_id)
    .bind(format!("p-{project_id}"))
    .execute(&pool)
    .await?;
    Ok(Some(Db {
        _db: db,
        pool,
        project_id,
    }))
}

/// The test Valkey's client, for the commands session replay runs.
async fn valkey() -> Result<Option<(Arc<ValkeyCacheBackend>, Arc<dyn ReplayValkey>)>, Failure> {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let backend = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let replay: Arc<dyn ReplayValkey> = Arc::new(ValkeyReplay::new(backend.client().clone()));
    Ok(Some((backend, replay)))
}

/// The service that writes as the Dashboard and the API do, its hooks telling `cache` of what
/// the other servers have to hear.
fn hooked_service(
    pool: &PgPool,
    cache: Option<Arc<ValkeyCacheBackend>>,
) -> Result<PgService, Failure> {
    let mut deps = ModelHookDeps::default().with_postgres(pool.clone());
    if let Some(cache) = cache {
        deps = deps.with_cache(cache);
    }
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// A client that never connected: every command fails, as Node's do
/// while its Valkey is away.
fn unreachable_valkey() -> Result<Arc<dyn ReplayValkey>, Failure> {
    Ok(Arc::new(ValkeyReplay::new(
        Builder::default_centralized().build()?,
    )))
}

/// Inserts an application row as Node's `create` writes one: its id.
async fn insert_app(pool: &PgPool, project_id: &str, identifier: &str) -> Result<String, Failure> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "projectId", name, slug, "appIdentifier", version) VALUES ($1::uuid, $2::uuid, $3, $4, $3, 1)"#,
    )
    .bind(&id)
    .bind(project_id)
    .bind(identifier)
    .bind(format!("s-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn execute(pool: &PgPool, sql: &str, id: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

fn policy_id(resolution: &SessionReplayPolicyResolution) -> Option<String> {
    resolution
        .policy
        .as_ref()
        .map(|policy| policy.rum_application_id.clone())
}

fn refused(refusal: SessionReplayPolicyRefusal) -> SessionReplayPolicyResolution {
    SessionReplayPolicyResolution {
        policy: None,
        refusal: Some(refusal),
        unrecorded: None,
    }
}

#[tokio::test]
async fn an_applications_policy_is_read_from_its_row_as_node_reads_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let (pool, project) = (&db.pool, db.project_id.as_str());
    let source = Arc::new(PgSessionReplayPolicySource::new(pool.clone()));
    let gate = || SessionReplayGate::new(source.clone(), None, ManualClock::new());

    // The identifier whatever its case and spaces; the row's settings and
    // its last change, the recorder's epoch.
    let shop = insert_app(pool, project, "Shop").await?;
    sqlx::query(
        r#"UPDATE "RumApplication" SET "sessionReplaySamplePercentage" = 25, "sessionReplayAllowedOrigins" = '["https://shop.example"]', "sessionReplayMonthlyBudgetInGB" = 3, "sessionReplayRetentionInDays" = 20, "sessionReplayCaptureGeo" = false, "updatedAt" = 'epoch'::timestamptz + interval '1234 milliseconds' WHERE "_id" = $1::uuid"#,
    )
    .bind(&shop)
    .execute(pool)
    .await?;
    let resolution = gate().resolve_policy(project, " SHOP ").await?;
    let policy = resolution.policy.ok_or("no policy")?;
    assert_eq!(policy.rum_application_id, shop);
    assert_eq!(policy.project_id, project);
    assert_eq!(policy.sample_percentage, 25.0);
    assert_eq!(policy.allowed_origins, vec!["https://shop.example"]);
    assert_eq!(policy.monthly_budget_in_gb, Some(3.0));
    assert_eq!(policy.retention_in_days, 30);
    assert!(!policy.capture_geo);
    assert_eq!(policy.config_epoch, 1234);
    // The rest are the columns' defaults.
    assert_eq!(policy.masking_mode, "MaskSensitiveInputsOnly");
    assert_eq!(policy.consent_mode, "NotRequired");
    assert_eq!(policy.capture_trigger, "Always");
    assert!(policy.capture_user_identity);

    // Of two that PostgreSQL does not tell apart, the one that is spelled so, else the oldest:
    // one that came later does not change what a page is told. It takes an `İ` for an `i`.
    let mut later = Vec::new();
    for identifier in ["SHOP", "shop-india", "shop-İndia"] {
        let id = insert_app(pool, project, identifier).await?;
        execute(
            pool,
            r#"UPDATE "RumApplication" SET "createdAt" = clock_timestamp() + interval '1 minute' WHERE "_id" = $1::uuid"#,
            &id,
        )
        .await?;
        later.push(id);
    }
    let asked = gate();
    for (identifier, expected) in [
        ("SHOP", &later[0]),
        ("Shop", &shop),
        ("shop", &shop),
        ("shop-india", &later[1]),
        ("Shop-India", &later[1]),
        ("shop-İndia", &later[2]),
    ] {
        let found = policy_id(&asked.resolve_policy(project, identifier).await?);
        assert_eq!(found.as_ref(), Some(expected), "{identifier}");
    }
    // A deleted one is not read.
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#,
        &later[0],
    )
    .await?;
    assert_eq!(
        policy_id(&gate().resolve_policy(project, "SHOP").await?),
        Some(shop.clone())
    );

    // One switched off.
    let off = insert_app(pool, project, "off").await?;
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "isSessionReplayEnabled" = false WHERE "_id" = $1::uuid"#,
        &off,
    )
    .await?;
    assert_eq!(
        gate().resolve_policy(project, "off").await?,
        refused(SessionReplayPolicyRefusal::ApplicationNotEnabled)
    );
    // No identifier, no project.
    assert_eq!(
        gate().resolve_policy(project, "  ").await?,
        refused(SessionReplayPolicyRefusal::IdentifierMissing)
    );
    assert_eq!(
        gate()
            .resolve_policy(&Uuid::new_v4().to_string(), "shop")
            .await?,
        refused(SessionReplayPolicyRefusal::ProjectNotAllowed)
    );
    // A project that does not allow replay: refused, and nothing is made.
    sqlx::query(r#"UPDATE "Project" SET "isSessionReplayAllowed" = false WHERE "_id" = $1::uuid"#)
        .bind(project)
        .execute(pool)
        .await?;
    for identifier in ["shop", "never-seen"] {
        assert_eq!(
            gate().resolve_policy(project, identifier).await?,
            refused(SessionReplayPolicyRefusal::ProjectNotAllowed)
        );
    }
    assert!(source
        .find_application(project, "never-seen")
        .await?
        .is_none());
    Ok(())
}

/// What a save takes and stores is what the recorders are told: the ends of every range, each
/// kind of signal, and the pages and properties of the policy's lists.
#[tokio::test]
async fn settings_that_were_saved_reach_the_recorders_as_they_were_saved() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let (pool, project) = (&db.pool, db.project_id.as_str());
    let service = hooked_service(pool, None)?;
    let table = find_table("RumApplication").ok_or("no such table")?;
    let signals = [
        ("Pay clicked", "click", "#pay"),
        ("Pay tapped", "tap", "pay-*"),
        ("Failed", "page", "*/failed"),
        ("Paid", "event", "paid"),
        ("Broken", "error", "TypeError"),
    ]
    .map(|(name, trigger, matched)| {
        json!({ "name": name, "trigger": trigger, "match": matched, "isFrustration": false })
    });
    // The least and the most of each number.
    let ranges = [
        ([3, 300, 5], 500, 100, [2, 10]),
        ([10, 5000, 200], 10_000, 5000, [10, 600]),
    ];
    for (index, (rage, dead_ms, error_ms, refresh)) in ranges.into_iter().enumerate() {
        let settings = json!({
            "rageClick": { "isEnabled": false, "clickCount": rage[0], "windowMs": rage[1], "radiusPx": rage[2], "ignoreSelectors": [".stepper"] },
            "deadClick": { "isEnabled": true, "timeoutMs": dead_ms, "ignoreSelectors": ["a > b"] },
            "errorClick": { "isEnabled": false, "windowMs": error_ms },
            "refreshRage": { "isEnabled": true, "reloadCount": refresh[0], "windowSeconds": refresh[1] },
            "customSignals": signals,
        });
        let name = format!("shop-{index}");
        let row = json!({
            "projectId": project, "name": name, "appIdentifier": name,
            "sessionReplayFrustrationSignals": settings,
            "sessionReplayRecordOnlyPages": [" /shop* "],
            "sessionReplayNeverRecordPages": ["/admin*", "*/account"],
            "sessionReplayReadableEventProperties": ["step"],
            "productAnalyticsUserPropertyKeys": ["plan"],
        });
        let row = row.as_object().cloned().unwrap_or_default();
        service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        let source = Arc::new(PgSessionReplayPolicySource::new(pool.clone()));
        let gate = SessionReplayGate::new(source, None, ManualClock::new());
        let policy = gate.resolve_policy(project, &name).await?.policy;
        let policy = policy.ok_or("no policy")?;
        assert_eq!(serde_json::to_value(&policy.frustration_signals)?, settings);
        assert_eq!(policy.custom_signal_ids.len(), signals.len());
        assert_eq!(policy.page_rules.record_only, ["/shop*"]);
        assert_eq!(policy.page_rules.never_record, ["/admin*", "*/account"]);
        assert_eq!(policy.readable_event_property_keys, ["step"]);
        assert_eq!(policy.product_analytics_user_property_keys, ["plan"]);
        assert!(policy.is_product_analytics_enabled);
    }
    Ok(())
}

#[tokio::test]
async fn an_application_first_seen_is_made_as_node_makes_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let (pool, project) = (&db.pool, db.project_id.as_str());
    let source = Arc::new(PgSessionReplayPolicySource::new(pool.clone()));
    let gate = SessionReplayGate::new(source.clone(), None, ManualClock::new());

    let resolution = gate.resolve_policy(project, " My Shop App ").await?;
    let id = policy_id(&resolution).ok_or("not made")?;
    let row: (String, String, String, Option<String>, bool, bool, i32, Option<String>) = sqlx::query_as(
        r#"SELECT name, slug, "appIdentifier", "otelCollectorStatus", "lastSeenAt" IS NOT NULL, "isProductAnalyticsEnabled", version, "createdByActorType" FROM "RumApplication" WHERE "_id" = $1::uuid"#,
    )
    .bind(&id)
    .fetch_one(pool)
    .await?;
    let (name, slug, identifier, status, seen, analytics, version, actor) = row;
    assert_eq!(
        (
            name.as_str(),
            identifier.as_str(),
            status.as_deref(),
            seen,
            analytics,
            version,
            actor.as_deref()
        ),
        (
            "My Shop App",
            "My Shop App",
            Some("connected"),
            true,
            true,
            1,
            Some("System")
        )
    );
    // `Slug.getSlug`: the name's slug, and ten random digits.
    let suffix = slug
        .strip_prefix("my-shop-app-")
        .ok_or("not the name's slug")?;
    assert!(
        suffix.len() == 10 && suffix.bytes().all(|b| b.is_ascii_digit()),
        "{slug}"
    );
    // Its policy's columns are what the in-memory rows make.
    let made = source
        .find_application(project, "my shop app")
        .await?
        .ok_or("not found")?;
    assert_eq!(made.view, new_application_view());

    // Making it again finds it.
    source.create_application(project, "MY SHOP APP").await?;
    let count: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "RumApplication" WHERE "projectId" = $1::uuid"#)
            .bind(project)
            .fetch_one(pool)
            .await?;
    assert_eq!(count, 1);

    // What the row cannot hold is not made: the read fails, as Node's does.
    assert!(gate
        .resolve_policy(project, &"x".repeat(101))
        .await
        .is_err());
    assert!(gate
        .resolve_policy(project, &"x".repeat(100))
        .await?
        .policy
        .is_some());
    // Nor one deleted: its identifier is still taken.
    let gone = insert_app(pool, project, "gone").await?;
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#,
        &gone,
    )
    .await?;
    let failed = gate.resolve_policy(project, "gone").await;
    assert_eq!(
        failed.err().map(|err| err.to_string()),
        Some("Failed to create or find RUM application: gone".to_string())
    );

    // A database that cannot be read.
    let closed = PgPool::connect_lazy(db._db.url())?;
    closed.close().await;
    let unreadable = SessionReplayGate::new(
        Arc::new(PgSessionReplayPolicySource::new(closed)),
        None,
        ManualClock::new(),
    );
    assert!(unreadable.resolve_policy(project, "shop").await.is_err());
    Ok(())
}

/// A policy is kept a minute. A server that hears of no change still asks every second which
/// generation the project's settings are of, and the server that saves a change writes a new one.
#[tokio::test]
async fn a_policy_is_kept_a_minute_and_a_change_elsewhere_felt_within_a_second() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let Some((backend, _)) = valkey().await? else {
        return Ok(());
    };
    let (pool, project) = (&db.pool, db.project_id.as_str());
    let clock = ManualClock::new();
    let source = Arc::new(PgSessionReplayPolicySource::new(pool.clone()));
    let gate = SessionReplayGate::new(source.clone(), Some(backend.clone()), clock.clone());
    assert!(
        format!("{gate:?}").starts_with("SessionReplayGate { source: PgSessionReplayPolicySource")
    );
    let shop = insert_app(pool, project, "shop").await?;
    let sample = |resolution: &SessionReplayPolicyResolution| {
        resolution
            .policy
            .as_ref()
            .map(|policy| policy.sample_percentage)
    };
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(100.0)
    );

    // A change that nobody is told of is read once the minute is up.
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "sessionReplaySamplePercentage" = 50 WHERE "_id" = $1::uuid"#,
        &shop,
    )
    .await?;
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(100.0)
    );
    clock.advance(Duration::from_millis(60_001));
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(50.0)
    );

    // One that another server saved, once the second is up.
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "sessionReplaySamplePercentage" = 25 WHERE "_id" = $1::uuid"#,
        &shop,
    )
    .await?;
    let generation = format!("{REPLAY_SETTINGS_NAMESPACE}-{project}");
    let kept_for = Duration::from_secs(300);
    backend
        .set(&generation, "saved elsewhere".to_string(), kept_for)
        .await?;
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(50.0)
    );
    clock.advance(Duration::from_millis(1_001));
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(25.0)
    );
    backend.delete(&generation).await?;

    // While Valkey does not answer, a server goes by the rows it reads.
    let alone = SessionReplayGate::new(source, Some(Arc::new(ValkeyAway)), clock);
    assert_eq!(
        sample(&alone.resolve_policy(project, "shop").await?),
        Some(25.0)
    );
    Ok(())
}

/// Whether a project's sessions are recorded follows the plan it is on (#20436), from one minute
/// to the next. One whose plan opens no recording, or cannot be told, is not recorded, and what
/// is counted of its events goes on by the application's settings. A server without billing knows
/// no plans.
#[tokio::test]
async fn recording_begins_and_stops_with_the_plan() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let (pool, project) = (&db.pool, db.project_id.as_str());
    let plans = SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,99,990,3,14",
        ),
    ]);
    let source = PgSessionReplayPolicySource::new(pool.clone());
    let billed = source.clone().on_plans(ReplayPlans::sold(plans));
    let clock = ManualClock::new();
    let gate = SessionReplayGate::new(Arc::new(billed), None, clock.clone());
    let shop = insert_app(pool, project, "shop").await?;
    let move_to = |plan: Option<&'static str>| {
        sqlx::query(r#"UPDATE "Project" SET "paymentProviderPlanId" = $1 WHERE "_id" = $2::uuid"#)
            .bind(plan)
            .bind(project)
            .execute(pool)
    };
    let events_of = |resolution: &SessionReplayPolicyResolution| {
        let policy = resolution.events_policy();
        policy.map(|policy| policy.rum_application_id.clone())
    };
    for (plan, is_recorded) in [
        (Some("price_free_m"), false),
        (Some("price_growth_m"), true),
        (Some("price_free_y"), false),
        (Some("price_growth_y"), true),
        (Some("price_no_longer_sold"), false),
        (Some("price_scale_y"), true),
        (Some(""), false),
        (Some("price_scale_m"), true),
        (None, false),
    ] {
        move_to(plan).await?;
        clock.advance(Duration::from_millis(60_001));
        let resolution = gate.resolve_policy(project, "shop").await?;
        let refusal = (!is_recorded).then_some(SessionReplayPolicyRefusal::PlanNotIncluded);
        assert_eq!(resolution.refusal, refusal, "{plan:?}");
        let recorded = is_recorded.then(|| shop.clone());
        assert_eq!(policy_id(&resolution), recorded, "{plan:?}");
        assert_eq!(events_of(&resolution), Some(shop.clone()), "{plan:?}");
        let without_billing = SessionReplayGate::new(Arc::new(source.clone()), None, clock.clone());
        let resolution = without_billing.resolve_policy(project, "shop").await?;
        assert_eq!(policy_id(&resolution), Some(shop.clone()), "{plan:?}");
    }

    // The project's own switch ends its events too, on every plan.
    execute(
        pool,
        r#"UPDATE "Project" SET "isSessionReplayAllowed" = false WHERE "_id" = $1::uuid"#,
        project,
    )
    .await?;
    clock.advance(Duration::from_millis(60_001));
    let off = gate.resolve_policy(project, "shop").await?;
    assert_eq!(off, refused(SessionReplayPolicyRefusal::ProjectNotAllowed));
    Ok(())
}

/// What each server says to a recorder of `application` that runs: nothing, or why it stops.
async fn refusals(
    servers: &[SessionReplayGate; 2],
    project: &str,
    application: &str,
) -> Result<[Option<SessionReplayPolicyRefusal>; 2], PolicyReadError> {
    let mut said = [None; 2];
    for (server, said) in servers.iter().zip(&mut said) {
        let resolution = server.resolve_running_policy(project, application).await?;
        assert_eq!(resolution.policy.is_none(), resolution.refusal.is_some());
        *said = resolution.refusal;
    }
    Ok(said)
}

/// Whoever switches the recording off for an application, or deletes it, stops the recorders of
/// that one, and whoever switches it off for the project stops all of them: at once, on every
/// server that keeps the policies, and as soon again when it is switched on (#20649).
#[tokio::test]
async fn a_replay_switch_stops_what_it_is_for_at_once_and_nothing_else() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let Some((backend, _)) = valkey().await? else {
        return Ok(());
    };
    let (pool, project) = (&db.pool, db.project_id.as_str());
    insert_app(pool, project, "shop").await?;
    let office = insert_app(pool, project, "office").await?;
    let source = Arc::new(PgSessionReplayPolicySource::new(pool.clone()));
    // Its clock stands still: nothing that is kept runs out.
    let clock = ManualClock::new();
    let server = || SessionReplayGate::new(source.clone(), Some(backend.clone()), clock.clone());
    let servers = [server(), server()];
    let service = hooked_service(pool, Some(backend.clone()))?;
    let root = InteractionProps::root();
    for application in ["shop", "office"] {
        assert_eq!(refusals(&servers, project, application).await?, [None; 2]);
    }

    let of_office = ("RumApplication", office.as_str(), "isSessionReplayEnabled");
    let of_project = ("Project", project, "isSessionReplayAllowed");
    let itself = Some(SessionReplayPolicyRefusal::ApplicationNotEnabled);
    let its_project = Some(SessionReplayPolicyRefusal::ProjectNotAllowed);
    for ((table, id, switch), is_on, in_shop, in_office) in [
        (of_office, false, None, itself),
        (of_office, true, None, None),
        (of_project, false, its_project, its_project),
        (of_project, true, None, None),
    ] {
        let table = find_table(table).ok_or("no such table")?;
        let data = json!({ switch: is_on });
        let data = data.as_object().cloned().unwrap_or_default();
        let update = UpdateBy::by_id(Uuid::parse_str(id)?, data, root.clone());
        assert_eq!(service.update_by(table, update).await?, 1);
        for (application, expected) in [("shop", in_shop), ("office", in_office)] {
            assert_eq!(
                refusals(&servers, project, application).await?,
                [expected; 2],
                "{application}: {switch} {is_on}"
            );
        }
    }

    let table = find_table("RumApplication").ok_or("no such table")?;
    let delete = DeleteBy::by_id(Uuid::parse_str(&office)?, root);
    assert_eq!(service.delete_by(table, delete).await?, 1);
    let unknown = Some(SessionReplayPolicyRefusal::ApplicationUnknown);
    assert_eq!(refusals(&servers, project, "office").await?, [unknown; 2]);
    assert_eq!(refusals(&servers, project, "shop").await?, [None; 2]);
    // The pages that were open did not bring it back. The next one that opens makes it anew, and
    // every server takes what it sends at once.
    let [first, second] = &servers;
    let made = policy_id(&first.resolve_policy(project, "office").await?);
    assert!(
        made.as_ref().is_some_and(|made| *made != office),
        "{made:?}"
    );
    let on_the_other = second.resolve_running_policy(project, "office").await?;
    assert_eq!(policy_id(&on_the_other), made);
    Ok(())
}

/// A policy whose row changes while it is read is not kept: the next chunk reads it again.
#[tokio::test]
async fn a_policy_read_while_it_changed_is_not_kept() -> TestResult {
    #[derive(Debug)]
    struct Changing(AtomicU32);

    #[async_trait]
    impl SessionReplayPolicySource for Changing {
        async fn project_replay(&self, _: &str) -> Result<Option<ProjectReplay>, PolicyReadError> {
            Ok(Some(ProjectReplay {
                is_allowed: true,
                is_in_plan: true,
            }))
        }

        async fn find_application(
            &self,
            project: &str,
            _: &str,
        ) -> Result<Option<RumApplicationRow>, PolicyReadError> {
            let read = self.0.fetch_add(1, Ordering::SeqCst);
            let mut view = new_application_view();
            view.insert("isSessionReplayEnabled".to_string(), json!(read > 0));
            if read == 0 {
                // It is switched on once this read has it as it was.
                let change = json!([REPLAY_SETTINGS_NAMESPACE, project, "change"]);
                assert!(dispatch_bump_message(&change.to_string()));
            }
            Ok(Some(RumApplicationRow {
                id: "shop".to_string(),
                view,
                updated_at_ms: None,
            }))
        }

        async fn create_application(&self, _: &str, _: &str) -> Result<(), PolicyReadError> {
            Ok(())
        }
    }

    let source = Arc::new(Changing(AtomicU32::new(0)));
    let gate = SessionReplayGate::new(source.clone(), None, ManualClock::new());
    let project = Uuid::new_v4().to_string();
    for is_on in [false, true, true] {
        let resolved = gate.resolve_policy(&project, "shop").await?;
        assert_eq!(resolved.policy.is_some(), is_on);
    }
    assert_eq!(source.0.load(Ordering::SeqCst), 2);
    Ok(())
}

/// The application's liveness as its row has it: last seen, and its
/// collector's status.
async fn liveness_of(pool: &PgPool, id: &str) -> Result<(bool, Option<String>), Failure> {
    Ok(sqlx::query_as(
        r#"SELECT "lastSeenAt" IS NOT NULL, "otelCollectorStatus" FROM "RumApplication" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

async fn forget_seen(pool: &PgPool, id: &str) -> TestResult {
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "lastSeenAt" = NULL, "otelCollectorStatus" = 'disconnected' WHERE "_id" = $1::uuid"#,
        id,
    )
    .await
}

#[tokio::test]
async fn an_application_seen_alive_is_written_as_node_writes_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let Some((backend, valkey)) = valkey().await? else {
        return Ok(());
    };
    let pool = &db.pool;
    let id = insert_app(pool, &db.project_id, "shop").await?;
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "updatedAt" = 'epoch'::timestamptz WHERE "_id" = $1::uuid"#,
        &id,
    )
    .await?;
    assert_eq!(liveness_of(pool, &id).await?, (false, None));
    let clock = ManualClock::new();
    let liveness = RumApplicationLiveness::new(pool.clone(), Some(valkey.clone()), clock.clone());
    assert_eq!(
        format!("{liveness:?}"),
        "RumApplicationLiveness { valkey: Some(ValkeyReplay { .. }), .. }"
    );

    // Written, with the row's last change, and the gate held a minute or so.
    liveness.update_last_seen(&id).await?;
    assert_eq!(
        liveness_of(pool, &id).await?,
        (true, Some("connected".to_string()))
    );
    let changed: bool = sqlx::query_scalar(
        r#"SELECT "updatedAt" > 'epoch'::timestamptz FROM "RumApplication" WHERE "_id" = $1::uuid"#,
    )
    .bind(&id)
    .fetch_one(pool)
    .await?;
    assert!(changed);
    let gate = format!("rum-application-last-seen-{id}");
    let ttl: i64 = backend.client().ttl(&gate).await?;
    assert!((1..=75).contains(&ttl), "{ttl}");

    // Not again for a minute by this process, nor by another while the
    // gate is held.
    forget_seen(pool, &id).await?;
    liveness.update_last_seen(&id).await?;
    let other = RumApplicationLiveness::new(pool.clone(), Some(valkey.clone()), clock.clone());
    other.update_last_seen(&id).await?;
    assert_eq!(
        liveness_of(pool, &id).await?,
        (false, Some("disconnected".to_string()))
    );
    // Once both have lapsed, written again.
    let _: u64 = backend.client().del(&gate).await?;
    clock.advance(Duration::from_millis(60_001));
    liveness.update_last_seen(&id).await?;
    assert_eq!(
        liveness_of(pool, &id).await?,
        (true, Some("connected".to_string()))
    );

    // Two at once in one process: one write.
    let _: u64 = backend.client().del(&gate).await?;
    clock.advance(Duration::from_millis(60_001));
    let (first, second) = tokio::join!(
        liveness.update_last_seen(&id),
        liveness.update_last_seen(&id)
    );
    first?;
    second?;

    // Without Valkey, or with one away, every sighting is written.
    for valkey in [None, Some(unreachable_valkey()?)] {
        let ungated = RumApplicationLiveness::new(pool.clone(), valkey, clock.clone());
        for _ in 0..2 {
            forget_seen(pool, &id).await?;
            ungated.update_last_seen(&id).await?;
            assert_eq!(
                liveness_of(pool, &id).await?,
                (true, Some("connected".to_string()))
            );
        }
    }

    // A row another writer holds is passed over, and not remembered.
    let ungated = RumApplicationLiveness::new(pool.clone(), None, clock.clone());
    forget_seen(pool, &id).await?;
    let mut held = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "RumApplication" WHERE "_id" = $1::uuid FOR UPDATE"#)
        .bind(&id)
        .execute(&mut *held)
        .await?;
    ungated.update_last_seen(&id).await?;
    held.rollback().await?;
    assert_eq!(
        liveness_of(pool, &id).await?,
        (false, Some("disconnected".to_string()))
    );
    ungated.update_last_seen(&id).await?;
    assert_eq!(
        liveness_of(pool, &id).await?,
        (true, Some("connected".to_string()))
    );

    // A write that fails: tried again, the gate let go, and the failure said.
    let _: u64 = backend.client().del(&gate).await?;
    let closed = PgPool::connect_lazy(db._db.url())?;
    closed.close().await;
    let failing = RumApplicationLiveness::new(closed, Some(valkey), clock);
    let (logged, _guard) = Logged::start();
    assert!(failing.update_last_seen(&id).await.is_err());
    let left: Option<String> = backend.client().get(&gate).await?;
    assert_eq!(left, None);
    assert_eq!(
        logged
            .with(&format!(
                "ResourceHeartbeat: metadata write failed for rum application {id}, falling back to a liveness-only update: "
            ))
            .len(),
        1
    );
    Ok(())
}

/// Whether the application's row has a time in `column`.
async fn is_marked(pool: &PgPool, column: &str, id: &str) -> Result<bool, Failure> {
    let sql =
        format!(r#"SELECT "{column}" IS NOT NULL FROM "RumApplication" WHERE "_id" = $1::uuid"#);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await?)
}

async fn unmark(pool: &PgPool, column: &str, id: &str) -> TestResult {
    let sql = format!(r#"UPDATE "RumApplication" SET "{column}" = NULL WHERE "_id" = $1::uuid"#);
    execute(pool, &sql, id).await
}

/// When an application's last chunk was stored, and when one was refused for a used-up budget
/// (#17216): each at most once a minute, whatever the number of servers, and no change of the
/// application's settings, which would have every recorder fetch them again.
#[tokio::test]
async fn what_became_of_an_applications_chunks_is_written_as_node_writes_it() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let Some((backend, valkey)) = valkey().await? else {
        return Ok(());
    };
    let pool = &db.pool;
    let id = insert_app(pool, &db.project_id, "shop").await?;
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "updatedAt" = 'epoch'::timestamptz WHERE "_id" = $1::uuid"#,
        &id,
    )
    .await?;
    let clock = ManualClock::new();
    let server = |pool: &PgPool, valkey: Option<&Arc<dyn ReplayValkey>>| {
        RumApplicationLiveness::new(pool.clone(), valkey.cloned(), clock.clone())
    };
    for (mark, column, gate, seconds) in [
        (
            ReplayMark::ChunkStored,
            "sessionReplayLastChunkReceivedAt",
            "rum-application-replay-chunk-received",
            60,
        ),
        (
            ReplayMark::BudgetUsedUp,
            "sessionReplayBudgetExceededAt",
            "rum-application-replay-budget-exceeded",
            300,
        ),
    ] {
        let gate = format!("{gate}-{id}");
        let first = server(pool, Some(&valkey));
        first.mark_replay(&id, mark).await?;
        assert!(is_marked(pool, column, &id).await?);
        let ttl: i64 = backend.client().ttl(&gate).await?;
        assert!((seconds - 5..=seconds).contains(&ttl), "{ttl}");

        // Not again while the gate is held, by this server or another.
        unmark(pool, column, &id).await?;
        first.mark_replay(&id, mark).await?;
        server(pool, Some(&valkey)).mark_replay(&id, mark).await?;
        clock.advance(Duration::from_millis(60_001));
        first.mark_replay(&id, mark).await?;
        assert!(!is_marked(pool, column, &id).await?);
        // Again once it has lapsed.
        let _: u64 = backend.client().del(&gate).await?;
        clock.advance(Duration::from_millis(60_001));
        first.mark_replay(&id, mark).await?;
        assert!(is_marked(pool, column, &id).await?);

        // One that cannot be written keeps no other from being written.
        let _: u64 = backend.client().del(&gate).await?;
        let closed = PgPool::connect_lazy(db._db.url())?;
        closed.close().await;
        let failing = server(&closed, Some(&valkey));
        assert!(failing.mark_replay(&id, mark).await.is_err());
        let held: Option<String> = backend.client().get(&gate).await?;
        assert_eq!(held, None);

        // Without Valkey, or with one away, each is written: an old time is worse.
        let away = unreachable_valkey()?;
        for valkey in [None, Some(&away)] {
            let ungated = server(pool, valkey);
            for _ in 0..2 {
                unmark(pool, column, &id).await?;
                ungated.mark_replay(&id, mark).await?;
                assert!(is_marked(pool, column, &id).await?);
            }
        }
    }
    let settings_changed: bool = sqlx::query_scalar(
        r#"SELECT "updatedAt" > 'epoch'::timestamptz FROM "RumApplication" WHERE "_id" = $1::uuid"#,
    )
    .bind(&id)
    .fetch_one(pool)
    .await?;
    assert!(!settings_changed);
    Ok(())
}
