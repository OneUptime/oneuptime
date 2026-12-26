//! The schema and data migration runners against a real PostgreSQL
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use async_trait::async_trait;
use ou_db_pg::baseline::inspect_database;
use ou_db_pg::migration_lock::{acquire_advisory_lock, release_advisory_lock};
use ou_db_pg::migration_lock_wait::LockWaits;
use ou_db_pg::migration_progress::{MigrationProgress, DATA_MIGRATION};
use ou_db_pg::{
    plan_schema_migrations, run_data_migrations, run_data_migrations_with, run_release_migrations,
    run_schema_migrations, run_schema_migrations_with, AdvisoryLockPolicy, Baseline, BaselineStep,
    DatabaseState, MigrationOptions, PgDataMigration, PgError, SqlMigration, StatementLockPolicy,
    DATA_MIGRATION_ADVISORY_LOCK_ID, SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
};
use ou_testkit::TestPgDatabase;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool, Row};
use std::str::FromStr;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A baseline shaped like the Node release's: the tables the runner seeds,
/// a function whose body holds semicolons, and a trigger.
const SCHEMA: &str = r#"
CREATE EXTENSION IF NOT EXISTS "uuid-ossp" WITH SCHEMA public;

CREATE FUNCTION public.touch() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  NEW."updatedAt" := now();
  RETURN NEW;
END;
$$;

CREATE TABLE public.migrations (
    id integer NOT NULL,
    "timestamp" bigint NOT NULL,
    name character varying NOT NULL
);

CREATE SEQUENCE public.migrations_id_seq
    AS integer START WITH 1 INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1;

ALTER SEQUENCE public.migrations_id_seq OWNED BY public.migrations.id;

ALTER TABLE ONLY public.migrations ALTER COLUMN id SET DEFAULT nextval('public.migrations_id_seq'::regclass);

CREATE TABLE public."DataMigrations" (
    _id uuid DEFAULT public.uuid_generate_v4() NOT NULL,
    "createdAt" timestamp with time zone DEFAULT now() NOT NULL,
    version integer NOT NULL,
    name character varying(100) NOT NULL,
    executed boolean DEFAULT true NOT NULL,
    "executedAt" timestamp with time zone NOT NULL,
    "createdByActorType" character varying(100)
);

CREATE TABLE public."GlobalConfig" (
    _id uuid NOT NULL,
    "createdAt" timestamp with time zone DEFAULT now() NOT NULL,
    "updatedAt" timestamp with time zone DEFAULT now() NOT NULL,
    version integer NOT NULL,
    "instanceId" uuid,
    "smtpFromName" character varying(100),
    "retentionInDays" integer
);

CREATE TRIGGER touch BEFORE UPDATE ON public."GlobalConfig" FOR EACH ROW EXECUTE FUNCTION public.touch();
"#;

/// Fails until the table `ou_test_go_ahead` exists: an interruption.
const GATE: &str = "DO $$ BEGIN IF to_regclass('public.ou_test_go_ahead') IS NULL THEN RAISE EXCEPTION 'interrupted on purpose'; END IF; END $$;";

const TYPEORM: &str = "1717605043663\tInitialMigration1717605043663\n1717678334852\tMigrationName1717678334852\n1717839110671\tMigrationName1717839110671\n";
const DATA: &str =
    "AddDefaultGlobalConfig\nUpdateGlobalConfigFromEnv\nCustomUnportedBaselineMigration\n";
const CONFIG: &str = r#"{"_id": "00000000-0000-0000-0000-000000000000", "version": 2, "smtpFromName": "OneUptime", "retentionInDays": 90}"#;

fn tiny() -> Result<Baseline, PgError> {
    Baseline::parse(SCHEMA, TYPEORM, DATA, CONFIG)
}

fn gated() -> Result<Baseline, PgError> {
    Baseline::parse(&format!("{SCHEMA}\n{GATE}"), TYPEORM, DATA, CONFIG)
}

fn options(chunk_statements: usize) -> MigrationOptions {
    MigrationOptions {
        chunk_statements,
        ..MigrationOptions::default()
    }
}

fn migration(timestamp: i64, name: &str, sql: &str, non_transactional: bool) -> SqlMigration {
    SqlMigration {
        timestamp,
        name: name.to_string(),
        sql: sql.to_string(),
        non_transactional,
    }
}

async fn empty_database() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    match TestPgDatabase::create_empty().await? {
        Some(db) => {
            let pool = db.connect().await?;
            Ok(Some((db, pool)))
        }
        None => Ok(None),
    }
}

async fn names(pool: &PgPool, sql: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
}

#[tokio::test]
async fn an_empty_database_gets_the_baseline_and_its_rows() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(empty_database().await?);
    let baseline = tiny()?;
    let first = migration(
        1_900_000_000_001,
        "AddMarker1900000000001",
        r#"ALTER TABLE public."GlobalConfig" ADD COLUMN IF NOT EXISTS "rustMarker" character varying(32) DEFAULT 'ok'; COMMENT ON COLUMN public."GlobalConfig"."rustMarker" IS 'a; b';"#,
        false,
    );
    let second = migration(
        1_900_000_000_002,
        "AddMarkerIndex1900000000002",
        r#"CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_rust_marker" ON public."GlobalConfig" ("rustMarker");"#,
        true,
    );

    let plan = plan_schema_migrations(&pool, &baseline, std::slice::from_ref(&first)).await?;
    assert_eq!(
        plan.baseline,
        BaselineStep::Apply {
            from_statement: 0,
            statements: baseline.statements().len()
        }
    );
    assert_eq!(plan.pending, vec![first.name.clone()]);

    let report = run_schema_migrations_with(
        &pool,
        &baseline,
        &[first.clone(), second.clone()],
        options(2),
    )
    .await?;
    assert!(report.baseline_applied);
    assert_eq!(report.baseline_resumed_from_statement, 0);
    assert!(!report.existing_database);
    assert_eq!(
        report.applied,
        vec![first.name.clone(), second.name.clone()]
    );
    assert_eq!(report.lock_wait_ms, 0);

    // `migrations` as TypeORM leaves it: ids from 1, in order, and the sequence after them.
    let rows = sqlx::query("SELECT id, \"timestamp\", name FROM public.migrations ORDER BY id")
        .fetch_all(&pool)
        .await?;
    assert_eq!(rows.len(), 3);
    for (index, (row, expected)) in rows.iter().zip(baseline.typeorm_migrations()).enumerate() {
        assert_eq!(row.try_get::<i32, _>("id")?, i32::try_from(index + 1)?);
        assert_eq!(row.try_get::<i64, _>("timestamp")?, expected.timestamp);
        assert_eq!(row.try_get::<String, _>("name")?, expected.name);
    }
    let next: i32 = sqlx::query_scalar("SELECT nextval('public.migrations_id_seq')::integer")
        .fetch_one(&pool)
        .await?;
    assert_eq!(next, 4);

    // `DataMigrations` as the Node release records them, in order.
    let data = sqlx::query(
        "SELECT name, version, executed, \"createdByActorType\" FROM public.\"DataMigrations\" ORDER BY \"executedAt\"",
    )
    .fetch_all(&pool)
    .await?;
    let data_names: Vec<String> = data
        .iter()
        .map(|row| row.try_get::<String, _>("name"))
        .collect::<Result<_, _>>()?;
    assert_eq!(data_names, baseline.data_migrations());
    for row in &data {
        assert_eq!(row.try_get::<i32, _>("version")?, 1);
        assert!(row.try_get::<bool, _>("executed")?);
        assert_eq!(row.try_get::<String, _>("createdByActorType")?, "System");
    }

    // One GlobalConfig row: the template, with an instance id of its own.
    let config = sqlx::query(
        "SELECT _id::text AS id, version, \"instanceId\" IS NOT NULL AS has_instance, \"smtpFromName\", \"retentionInDays\", \"rustMarker\" FROM public.\"GlobalConfig\"",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(config.len(), 1);
    assert_eq!(
        config[0].try_get::<String, _>("id")?,
        "00000000-0000-0000-0000-000000000000"
    );
    assert_eq!(config[0].try_get::<i32, _>("version")?, 2);
    assert!(config[0].try_get::<bool, _>("has_instance")?);
    assert_eq!(config[0].try_get::<String, _>("smtpFromName")?, "OneUptime");
    assert_eq!(config[0].try_get::<i32, _>("retentionInDays")?, 90);
    assert_eq!(config[0].try_get::<String, _>("rustMarker")?, "ok");

    // The function body with semicolons in it works.
    sqlx::query("UPDATE public.\"GlobalConfig\" SET \"updatedAt\" = 'epoch'")
        .execute(&pool)
        .await?;
    let touched: bool = sqlx::query_scalar(
        "SELECT \"updatedAt\" > 'epoch'::timestamptz FROM public.\"GlobalConfig\"",
    )
    .fetch_one(&pool)
    .await?;
    assert!(touched);

    // Done: no progress table, this release's migrations recorded apart from TypeORM's.
    let progress: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ou_baseline_progress') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(!progress);
    assert_eq!(
        names(
            &pool,
            "SELECT name::text FROM public.ou_schema_migrations ORDER BY \"timestamp\""
        )
        .await?,
        vec![first.name.clone(), second.name.clone()]
    );

    // Again: nothing to do.
    let again = run_schema_migrations_with(
        &pool,
        &baseline,
        &[first.clone(), second.clone()],
        options(2),
    )
    .await?;
    assert!(!again.baseline_applied);
    assert!(again.existing_database);
    assert!(again.applied.is_empty());
    assert!(again.newer_typeorm_migrations.is_empty());
    let plan = plan_schema_migrations(&pool, &baseline, &[first.clone(), second.clone()]).await?;
    assert_eq!(
        plan.baseline,
        BaselineStep::AlreadyApplied {
            newer_typeorm_migrations: Vec::new()
        }
    );
    assert!(plan.pending.is_empty());

    // A later release's migration.
    let third = migration(
        1_900_000_000_003,
        "AddAnotherMarker1900000000003",
        r#"ALTER TABLE public."GlobalConfig" ADD COLUMN IF NOT EXISTS "rustMarker2" integer;"#,
        false,
    );
    let plan = plan_schema_migrations(&pool, &baseline, &[first.clone(), third.clone()]).await?;
    assert_eq!(plan.pending, vec![third.name.clone()]);
    let later = run_schema_migrations_with(
        &pool,
        &baseline,
        &[first, second, third.clone()],
        options(2),
    )
    .await?;
    assert_eq!(later.applied, vec![third.name]);
    Ok(())
}

#[tokio::test]
async fn an_interrupted_run_is_taken_up_where_it_stopped() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(empty_database().await?);
    let baseline = gated()?;
    let gate = baseline.statements().len() - 1;

    let stopped = run_schema_migrations_with(&pool, &baseline, &[], options(2)).await;
    assert!(matches!(
        &stopped,
        Err(PgError::BaselineStatement { index, reason, .. })
            if *index == gate && reason.contains("interrupted on purpose")
    ));

    // The chunks before the failing one are there; the failing one rolled back.
    let done = gate / 2 * 2;
    let mut conn = PgConnection::connect(_db.url()).await?;
    assert_eq!(
        inspect_database(&mut conn).await?,
        DatabaseState::Interrupted {
            next_statement: done,
            fingerprints: vec![baseline.fingerprint().to_string()],
        }
    );
    conn.close().await?;
    let plan = plan_schema_migrations(&pool, &baseline, &[]).await?;
    assert_eq!(
        plan.baseline,
        BaselineStep::Apply {
            from_statement: done,
            statements: baseline.statements().len()
        }
    );

    // Another release's baseline does not take it up.
    assert!(matches!(
        run_schema_migrations_with(&pool, &tiny()?, &[], options(2)).await,
        Err(PgError::BaselineChanged { found, .. }) if found == baseline.fingerprint()
    ));

    sqlx::query("CREATE TABLE public.ou_test_go_ahead (id integer)")
        .execute(&pool)
        .await?;
    let resumed = run_schema_migrations_with(&pool, &baseline, &[], options(2)).await?;
    assert!(resumed.baseline_applied);
    assert_eq!(resumed.baseline_resumed_from_statement, done);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.migrations")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 3);
    Ok(())
}

#[tokio::test]
async fn a_run_stopped_before_its_first_chunk_starts_over() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(empty_database().await?);
    // A progress table and nothing else: stopped right after making it.
    sqlx::query(
        "CREATE TABLE public.ou_baseline_progress (next_statement integer PRIMARY KEY, fingerprint text NOT NULL, \"appliedAt\" timestamp with time zone NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await?;
    let report = run_schema_migrations_with(&pool, &tiny()?, &[], options(100)).await?;
    assert!(report.baseline_applied);
    assert_eq!(report.baseline_resumed_from_statement, 0);
    Ok(())
}

#[tokio::test]
async fn databases_of_something_else_are_left_alone() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(empty_database().await?);
    // This release's own tables do not count.
    sqlx::query("CREATE TABLE public.ou_jobs (id bigint)")
        .execute(&pool)
        .await?;
    let plan = plan_schema_migrations(&pool, &tiny()?, &[]).await?;
    assert!(matches!(
        plan.baseline,
        BaselineStep::Apply {
            from_statement: 0,
            ..
        }
    ));

    sqlx::query("CREATE TABLE public.orders (id bigint)")
        .execute(&pool)
        .await?;
    assert!(matches!(
        run_schema_migrations_with(&pool, &tiny()?, &[], options(2)).await,
        Err(PgError::NotOneUptimeDatabase { relations }) if relations == ["orders"]
    ));
    assert!(matches!(
        plan_schema_migrations(&pool, &tiny()?, &[]).await,
        Err(PgError::NotOneUptimeDatabase { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn an_existing_database_must_hold_the_whole_baseline() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(empty_database().await?);
    let baseline = tiny()?;
    run_schema_migrations_with(&pool, &baseline, &[], options(4)).await?;

    // An older release migrated it.
    sqlx::query("DELETE FROM public.migrations WHERE name = 'MigrationName1717839110671'")
        .execute(&pool)
        .await?;
    assert!(matches!(
        run_schema_migrations_with(&pool, &baseline, &[], options(4)).await,
        Err(PgError::BehindBaseline { missing: 1, first_missing }) if first_missing == "MigrationName1717839110671"
    ));
    sqlx::query("INSERT INTO public.migrations (\"timestamp\", name) VALUES (1717839110671, 'MigrationName1717839110671')")
        .execute(&pool)
        .await?;

    // Its data migrations did not all run; ones run by this release itself
    // are not required ahead of time.
    sqlx::query("DELETE FROM public.\"DataMigrations\" WHERE name IN ('CustomUnportedBaselineMigration', 'UpdateGlobalConfigFromEnv')")
        .execute(&pool)
        .await?;
    assert!(matches!(
        run_schema_migrations_with(&pool, &baseline, &[], options(4)).await,
        Err(PgError::DataMigrationsBehind { missing }) if missing == ["CustomUnportedBaselineMigration"]
    ));
    sqlx::query("INSERT INTO public.\"DataMigrations\" (version, name, executed, \"executedAt\") VALUES (1, 'CustomUnportedBaselineMigration', true, now())")
        .execute(&pool)
        .await?;

    // A newer release migrated it.
    sqlx::query("INSERT INTO public.migrations (\"timestamp\", name) VALUES (1900000000000, 'FromTheFuture1900000000000')")
        .execute(&pool)
        .await?;
    let report = run_schema_migrations_with(&pool, &baseline, &[], options(4)).await?;
    assert!(report.existing_database);
    assert_eq!(
        report.newer_typeorm_migrations,
        vec!["FromTheFuture1900000000000".to_string()]
    );

    // Only the Node release has migrated it: this release's own migrations
    // are all still to come.
    sqlx::query("DROP TABLE public.ou_schema_migrations")
        .execute(&pool)
        .await?;
    let later = SqlMigration {
        timestamp: 1_900_000_000_001,
        name: "AddRustColumn1900000000001".to_string(),
        sql: "ALTER TABLE public.\"GlobalConfig\" ADD COLUMN \"rustOnly\" integer".to_string(),
        non_transactional: false,
    };
    let plan = plan_schema_migrations(&pool, &baseline, std::slice::from_ref(&later)).await?;
    assert_eq!(plan.pending, vec![later.name.clone()]);

    // No DataMigrations table at all: from before data migrations were recorded.
    // Both `AddDefaultGlobalConfig` and `UpdateGlobalConfigFromEnv` are run by
    // this release itself, leaving only the unported baseline migration missing.
    sqlx::query("DROP TABLE public.\"DataMigrations\"")
        .execute(&pool)
        .await?;
    assert!(matches!(
        run_schema_migrations_with(&pool, &baseline, &[], options(4)).await,
        Err(PgError::DataMigrationsBehind { missing }) if missing == ["CustomUnportedBaselineMigration"]
    ));
    Ok(())
}

#[tokio::test]
async fn a_failing_migration_names_its_statement_and_is_not_recorded() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(empty_database().await?);
    let baseline = tiny()?;
    let partial = migration(
        1_900_000_000_010,
        "HalfWorks1900000000010",
        r#"ALTER TABLE public."GlobalConfig" ADD COLUMN "halfWorks" integer; SELECT * FROM public.no_such_table;"#,
        false,
    );
    assert!(matches!(
        run_schema_migrations_with(&pool, &baseline, &[partial], options(8)).await,
        Err(PgError::MigrationStatement { migration, statement, .. })
            if migration == "HalfWorks1900000000010" && statement.contains("no_such_table")
    ));
    // Its transaction rolled back.
    let column: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = 'GlobalConfig' AND column_name = 'halfWorks')",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!column);

    let outside = migration(
        1_900_000_000_011,
        "OutsideFails1900000000011",
        "CREATE INDEX CONCURRENTLY IF NOT EXISTS \"IDX_missing\" ON public.no_such_table (id);",
        true,
    );
    assert!(matches!(
        run_schema_migrations_with(&pool, &baseline, &[outside], options(8)).await,
        Err(PgError::MigrationStatement { migration, .. }) if migration == "OutsideFails1900000000011"
    ));
    assert!(
        names(&pool, "SELECT name::text FROM public.ou_schema_migrations")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn migrations_take_turns_with_other_processes() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(empty_database().await?);
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    let baseline = tiny()?;

    // Another process holds the lock for the whole wait.
    let mut holder = PgConnection::connect(db.url()).await?;
    acquire_advisory_lock(
        &mut holder,
        SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
        AdvisoryLockPolicy::default(),
    )
    .await?;
    let short = MigrationOptions {
        chunk_statements: 8,
        lock_policy: AdvisoryLockPolicy {
            wait_timeout: Duration::from_millis(600),
            poll_interval: Duration::from_millis(50),
            log_interval: Duration::from_millis(100),
        },
        ..MigrationOptions::default()
    };
    match run_schema_migrations_with(&pool, &baseline, &[], short).await {
        Err(PgError::LockTimeout(timeout)) => {
            assert_eq!(timeout.lock_id, SCHEMA_MIGRATION_ADVISORY_LOCK_ID);
            assert!(timeout.waited >= Duration::from_millis(600));
            assert!(timeout
                .holder
                .as_deref()
                .is_some_and(|holder| holder.starts_with("Postgres session ")));
        }
        other => return Err(format!("expected a lock timeout, got {other:?}").into()),
    }

    // It finishes while this one waits.
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        release_advisory_lock(&mut holder, SCHEMA_MIGRATION_ADVISORY_LOCK_ID).await;
        holder.close().await
    });
    let patient = MigrationOptions {
        lock_policy: AdvisoryLockPolicy {
            wait_timeout: Duration::from_secs(30),
            ..short.lock_policy
        },
        ..short
    };
    let report = run_schema_migrations_with(&pool, &baseline, &[], patient).await?;
    assert!(report.baseline_applied);
    assert!(report.lock_wait_ms >= 1);
    release.await??;

    // Whoever waits for an upgrade reads that it waits, whatever the log level is.
    let mut waits = log.lines();
    waits.retain(|line| line.contains(" the lock"));
    assert!(waits.len() >= 2, "{waits:?}");
    let is_marked = |line: &String| line.contains(" operator_notice=true");
    assert!(waits.iter().all(is_marked), "{waits:?}");
    Ok(())
}

struct Seed;

#[async_trait]
impl PgDataMigration for Seed {
    fn name(&self) -> &str {
        "SeedRustTestRow"
    }

    async fn migrate(&self, pool: &PgPool) -> Result<(), String> {
        sqlx::query("UPDATE public.\"GlobalConfig\" SET \"retentionInDays\" = 30")
            .execute(pool)
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

struct Failing;

#[async_trait]
impl PgDataMigration for Failing {
    fn name(&self) -> &str {
        "AlwaysFails"
    }

    async fn migrate(&self, _pool: &PgPool) -> Result<(), String> {
        Err("simulated data migration failure".to_string())
    }
}

#[tokio::test]
async fn data_migrations_run_once_and_are_recorded_as_the_node_release_records_them() -> TestResult
{
    ou_testkit::trace_everything();
    let (db, pool) = ou_testkit::or_skip!(empty_database().await?);
    run_schema_migrations_with(&pool, &tiny()?, &[], options(8)).await?;

    assert_eq!(
        run_data_migrations(&pool, &[&Seed]).await?,
        vec!["SeedRustTestRow".to_string()]
    );
    let row = sqlx::query(
        "SELECT version, executed, \"createdByActorType\" FROM public.\"DataMigrations\" WHERE name = 'SeedRustTestRow'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert!(row.try_get::<bool, _>("executed")?);
    assert_eq!(row.try_get::<String, _>("createdByActorType")?, "System");
    let retention: i32 =
        sqlx::query_scalar("SELECT \"retentionInDays\" FROM public.\"GlobalConfig\"")
            .fetch_one(&pool)
            .await?;
    assert_eq!(retention, 30);

    // Once only.
    assert!(run_data_migrations(&pool, &[&Seed]).await?.is_empty());
    assert!(matches!(
        run_data_migrations(&pool, &[&Failing]).await,
        Err(PgError::DataMigrationFailed { name, reason })
            if name == "AlwaysFails" && reason.contains("simulated")
    ));

    // Another process runs data migrations for the whole wait.
    let mut holder = PgConnection::connect(db.url()).await?;
    acquire_advisory_lock(
        &mut holder,
        DATA_MIGRATION_ADVISORY_LOCK_ID,
        AdvisoryLockPolicy::default(),
    )
    .await?;
    let short = AdvisoryLockPolicy {
        wait_timeout: Duration::from_millis(200),
        poll_interval: Duration::from_millis(50),
        log_interval: Duration::from_millis(100),
    };
    assert!(matches!(
        run_data_migrations_with(&pool, &[&Seed], short).await,
        Err(PgError::LockTimeout(_))
    ));
    release_advisory_lock(&mut holder, DATA_MIGRATION_ADVISORY_LOCK_ID).await;
    holder.close().await?;
    Ok(())
}

#[tokio::test]
async fn the_real_baseline_is_the_node_release_s_database() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_baseline_pool().await?);
    let baseline = Baseline::embedded()?;

    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_catalog.pg_tables WHERE schemaname = 'public' AND tablename NOT LIKE 'ou\\_%'",
    )
    .fetch_one(&pool)
    .await?;
    let created = baseline
        .statements()
        .iter()
        .filter(|s| s.starts_with("CREATE TABLE "))
        .count();
    assert_eq!(usize::try_from(tables)?, created);

    let typeorm = names(
        &pool,
        "SELECT name::text FROM public.migrations ORDER BY id",
    )
    .await?;
    let expected: Vec<String> = baseline
        .typeorm_migrations()
        .iter()
        .map(|m| m.name.clone())
        .collect();
    assert_eq!(typeorm, expected);
    let data = names(
        &pool,
        "SELECT name::text FROM public.\"DataMigrations\" ORDER BY \"executedAt\"",
    )
    .await?;
    assert_eq!(data, baseline.data_migrations());

    // The GlobalConfig row is the Node release's, but for its instance id and timestamps.
    let row: serde_json::Value = sqlx::query_scalar(
        "SELECT to_jsonb(g) - 'instanceId' - 'createdAt' - 'updatedAt' FROM public.\"GlobalConfig\" g",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(&row, baseline.global_config());

    // Run again, as every deploy does: nothing to do.
    let report = run_schema_migrations(&pool, &[]).await?;
    assert!(report.existing_database);
    assert!(!report.baseline_applied);
    assert!(report.newer_typeorm_migrations.is_empty());
    Ok(())
}

/// Options whose migration statements wait `lock_ms` for a lock, and whose
/// migrations are tried again for `retry_ms`.
fn lock_waits(lock_ms: u64, retry_ms: u64) -> MigrationOptions {
    MigrationOptions {
        statement_lock: StatementLockPolicy {
            lock_timeout: Some(Duration::from_millis(lock_ms)),
            retry_for: Duration::from_millis(retry_ms),
            first_retry: Duration::from_millis(100),
            longest_retry: Duration::from_millis(200),
        },
        ..options(64)
    }
}

#[tokio::test]
async fn a_migration_waits_for_a_lock_no_longer_than_the_lock_timeout_and_is_tried_again(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(empty_database().await?);
    let baseline = tiny()?;
    run_schema_migrations_with(&pool, &baseline, &[], options(64)).await?;
    let alter = migration(
        1_900_000_000_101,
        "AddLockedColumn1900000000101",
        r#"ALTER TABLE public."GlobalConfig" ADD COLUMN IF NOT EXISTS "lockedColumn" integer;"#,
        false,
    );

    // A transaction that reads the table holds a lock the ALTER must wait for.
    let mut reader = PgConnection::connect(db.url()).await?;
    sqlx::query("BEGIN").execute(&mut reader).await?;
    sqlx::query(r#"SELECT count(*) FROM public."GlobalConfig""#)
        .execute(&mut reader)
        .await?;

    // It never lets go: tried for half a second, the run fails, saying why.
    let started = std::time::Instant::now();
    let refused = run_schema_migrations_with(
        &pool,
        &baseline,
        std::slice::from_ref(&alter),
        lock_waits(150, 500),
    )
    .await;
    let elapsed = started.elapsed();
    let Err(PgError::MigrationStatement {
        migration, reason, ..
    }) = refused
    else {
        return Err(format!("expected a lock refusal, got {refused:?}").into());
    };
    assert_eq!(migration, alter.name);
    assert!(
        reason.contains("DATABASE_MIGRATION_LOCK_TIMEOUT_MS"),
        "{reason}"
    );
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    let applied = names(&pool, "SELECT name::text FROM public.ou_schema_migrations").await?;
    assert!(!applied.contains(&alter.name));

    // It lets go a moment later: a later try gets the lock, and the run goes on.
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        sqlx::query("COMMIT").execute(&mut reader).await?;
        Ok::<(), sqlx::Error>(())
    });
    let report = run_schema_migrations_with(
        &pool,
        &baseline,
        std::slice::from_ref(&alter),
        lock_waits(150, 10_000),
    )
    .await?;
    release.await??;
    assert_eq!(report.applied, vec![alter.name.clone()]);
    Ok(())
}

/// A migration that cannot go on names the session that holds it up, whether it waits in a
/// transaction, which is rolled back and tried again, or outside one (#18170).
#[tokio::test]
async fn a_migration_that_waits_for_a_lock_says_which_session_holds_it() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(empty_database().await?);
    let baseline = tiny()?;
    run_schema_migrations_with(&pool, &baseline, &[], options(64)).await?;
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    let often = MigrationOptions {
        heartbeat: Duration::from_millis(100),
        ..lock_waits(400, 30_000)
    };
    let in_a_transaction = migration(
        1_900_000_000_201,
        "AddHeldColumn1900000000201",
        r#"ALTER TABLE public."GlobalConfig" ADD COLUMN IF NOT EXISTS "heldColumn" integer;"#,
        false,
    );
    let outside_one = migration(
        1_900_000_000_202,
        "AddHeldIndex1900000000202",
        r#"CREATE INDEX CONCURRENTLY IF NOT EXISTS "held_index" ON public."GlobalConfig" ("heldColumn")"#,
        true,
    );
    for held in [in_a_transaction, outside_one] {
        let mut holder = PgConnection::connect(db.url()).await?;
        for statement in [
            "SET application_name = 'nightly report'",
            "BEGIN",
            r#"LOCK TABLE public."GlobalConfig" IN ROW EXCLUSIVE MODE"#,
        ] {
            sqlx::query(statement).execute(&mut holder).await?;
        }
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut holder)
            .await?;
        let holds = format!(
            "held by pid {pid} (\"nightly report\", idle in transaction, in a transaction open "
        );
        let still = format!("Still applying schema migration {} (1 of 1), ", held.name);
        let waits = format!(" so far: waiting for a lock {holds}");
        let rolled_back = format!("Schema migration {} rolled back: ", held.name);
        let is_rolled_back = !held.non_transactional;
        let has_said_all = |lines: &[String]| {
            let is_said = |words: [&str; 2]| {
                let has = |line: &String| words.iter().all(|word| line.contains(word));
                lines.iter().any(has)
            };
            is_said([&still, &waits]) && (!is_rolled_back || is_said([&rolled_back, &holds]))
        };

        // It lets go once the log has named it.
        let run = run_schema_migrations_with(&pool, &baseline, std::slice::from_ref(&held), often);
        let release = async {
            for _ in 0..400 {
                if has_said_all(&log.lines()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            sqlx::query("COMMIT").execute(&mut holder).await
        };
        let (report, released) = tokio::join!(run, release);
        released?;
        assert_eq!(report?.applied, vec![held.name.clone()]);
        assert!(has_said_all(&log.lines()), "{:?}", log.lines());
    }

    // One that only takes long says that nobody holds it up.
    let long = migration(
        1_900_000_000_203,
        "TakesLong1900000000203",
        "SELECT pg_sleep(0.8)",
        false,
    );
    run_schema_migrations_with(&pool, &baseline, &[long], often).await?;
    let said = log.lines();
    let runs = " so far: running, not waiting for a lock.";
    let is_said = |line: &String| line.contains("TakesLong1900000000203") && line.contains(runs);
    assert!(said.iter().any(is_said), "{said:?}");
    Ok(())
}

/// A data migration writes through the pool, whose statements give a lock up by themselves.
#[tokio::test]
async fn a_data_migration_says_how_long_its_statements_wait_for_a_lock() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    let mut said = Vec::new();
    for lock_timeout in ["3s", "0"] {
        let options =
            PgConnectOptions::from_str(db.url())?.options([("lock_timeout", lock_timeout)]);
        let pool = PgPoolOptions::new().connect_with(options).await?;
        let waits = LockWaits::of_pool(&pool).await;
        let often = Duration::from_millis(40);
        let progress = MigrationProgress::start(DATA_MIGRATION, "MoveThings", 1, 2, &waits, often);
        tokio::time::sleep(Duration::from_millis(90)).await;
        progress.finished();
        let mut lines = log.lines();
        lines.retain(|line| line.contains("Still applying data migration MoveThings (1 of 2), "));
        said.push(lines.last().cloned().unwrap_or_default());
        pool.close().await;
    }
    let limit =
        " so far: not held up by a lock: none of its statements waits more than 3s for one.";
    assert!(said[0].contains(limit), "{said:?}");
    // Without a limit there is nothing to say of locks.
    assert!(said[1].contains(" so far. "), "{said:?}");
    Ok(())
}

/// Migrations reach a database out of the order of their times: one that was written earlier can
/// come with a later release. A database that has those after it still gets it, and it alone.
#[tokio::test]
async fn a_database_with_later_migrations_still_gets_the_one_it_lacks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    run_release_migrations(&pool).await?;
    for statement in [
        r#"ALTER TABLE public."Monitor" DROP COLUMN "noProbeCanCheckReason""#,
        "DELETE FROM public.ou_schema_migrations WHERE name = 'AddMonitorNoProbeCanCheckReason'",
    ] {
        sqlx::query(statement).execute(&pool).await?;
    }
    let later = names(
        &pool,
        "SELECT name::text FROM public.ou_schema_migrations WHERE \"timestamp\" > 1809355169340",
    )
    .await?;
    assert!(!later.is_empty());

    let applied = run_release_migrations(&pool).await?;
    assert_eq!(applied, ["AddMonitorNoProbeCanCheckReason"]);
    sqlx::query(r#"SELECT "noProbeCanCheckReason" FROM public."Monitor""#)
        .fetch_optional(&pool)
        .await?;
    Ok(())
}
