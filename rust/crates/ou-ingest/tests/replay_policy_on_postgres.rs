//! Session replay's policies and liveness on Node's own rows: the
//! `RumApplication` an application identifier names, read as Node's
//! `SessionReplayGateCache` reads it and made on first sight as Node's
//! `findOrCreateByAppIdentifier` makes it; the project's kill key on
//! Valkey; and an application seen alive written as Node's
//! `ResourceHeartbeat` writes it, gated on Valkey across processes.

mod logged;

use fred::prelude::{Builder, Expiration, KeysInterface};
use logged::Logged;
use ou_cache::ValkeyCacheBackend;
use ou_ingest::replay_liveness::{ApplicationLiveness, RumApplicationLiveness};
use ou_ingest::replay_policy::{
    kill_key, new_application_view, PgSessionReplayPolicySource, SessionReplayGate,
    SessionReplayPolicyRefusal, SessionReplayPolicyResolution, SessionReplayPolicySource,
};
use ou_ingest::replay_valkey::{ReplayValkey, ValkeyReplay};
use ou_telemetry::ttl_cache::ManualClock;
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;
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

    // Of two that differ in case, the newest.
    let newer = insert_app(pool, project, "SHOP").await?;
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "createdAt" = now() + interval '1 minute' WHERE "_id" = $1::uuid"#,
        &newer,
    )
    .await?;
    assert_eq!(
        policy_id(&gate().resolve_policy(project, "shop").await?),
        Some(newer.clone())
    );
    // A deleted one is not read.
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#,
        &newer,
    )
    .await?;
    assert_eq!(
        policy_id(&gate().resolve_policy(project, "shop").await?),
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

#[tokio::test]
async fn a_policy_is_kept_a_minute_and_a_kill_key_felt_within_five_seconds() -> TestResult {
    let Some(db) = db().await? else {
        return Ok(());
    };
    let Some((backend, valkey)) = valkey().await? else {
        return Ok(());
    };
    let (pool, project) = (&db.pool, db.project_id.as_str());
    let clock = ManualClock::new();
    let source = Arc::new(PgSessionReplayPolicySource::new(pool.clone()));
    let gate = SessionReplayGate::new(source.clone(), Some(valkey), clock.clone());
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

    // A change is read once the minute is up.
    execute(
        pool,
        r#"UPDATE "RumApplication" SET "sessionReplaySamplePercentage" = 50 WHERE "_id" = $1::uuid"#,
        &shop,
    )
    .await?;
    assert_eq!(
        sample(&gate.resolve_policy(project, "SHOP").await?),
        Some(100.0)
    );
    clock.advance(Duration::from_millis(60_001));
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(50.0)
    );

    // The project's kill key, read at most every five seconds.
    let key = kill_key(project);
    let _: Option<String> = backend
        .client()
        .set(&key, "1", Some(Expiration::EX(300)), None, false)
        .await?;
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(50.0)
    );
    clock.advance(Duration::from_millis(5_001));
    assert_eq!(
        gate.resolve_policy(project, "shop").await?,
        refused(SessionReplayPolicyRefusal::ProjectKilled)
    );
    let _: u64 = backend.client().del(&key).await?;
    assert_eq!(
        gate.resolve_policy(project, "shop").await?,
        refused(SessionReplayPolicyRefusal::ProjectKilled)
    );
    clock.advance(Duration::from_millis(5_001));
    assert_eq!(
        sample(&gate.resolve_policy(project, "shop").await?),
        Some(50.0)
    );

    // A kill key that cannot be read kills nothing.
    let unread = SessionReplayGate::new(source, Some(unreachable_valkey()?), clock.clone());
    assert_eq!(
        sample(&unread.resolve_policy(project, "shop").await?),
        Some(50.0)
    );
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
