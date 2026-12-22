//! What a schema migration run does in its turn before it applies the
//! migrations it found pending (`run_schema_migrations_then`), against a real
//! PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): the Node release's `beforeApplying`, which
//! takes the backup an upgrade takes first (#12908).

use ou_db_pg::{
    run_schema_migrations_then, Baseline, MigrationOptions, PgError, SendFuture, SqlMigration,
    SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
};
use ou_testkit::TestPgDatabase;
use sqlx::{Connection, PgConnection, PgPool};
use std::sync::{Mutex, PoisonError};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A baseline shaped like the Node release's, small enough for an empty
/// database: the tables the runner reads and seeds.
const SCHEMA: &str = r#"
CREATE EXTENSION IF NOT EXISTS "uuid-ossp" WITH SCHEMA public;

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
    "smtpFromName" character varying(100)
);
"#;

const TYPEORM: &str = "1717605043663\tInitialMigration1717605043663\n";
const DATA: &str = "AddDefaultGlobalConfig\n";
const CONFIG: &str =
    r#"{"_id": "00000000-0000-0000-0000-000000000000", "version": 1, "smtpFromName": "OneUptime"}"#;

/// A migration of this release that makes the table `table`.
fn making(timestamp: i64, name: &str, table: &str) -> SqlMigration {
    SqlMigration {
        timestamp,
        name: name.to_string(),
        sql: format!("CREATE TABLE public.{table} (id integer)"),
        non_transactional: false,
    }
}

fn first() -> SqlMigration {
    making(1_900_000_000_101, "AddFirst1900000000101", "ou_test_first")
}

fn second() -> SqlMigration {
    making(
        1_900_000_000_102,
        "AddSecond1900000000102",
        "ou_test_second",
    )
}

fn third() -> SqlMigration {
    making(1_900_000_000_103, "AddThird1900000000103", "ou_test_third")
}

fn names(migrations: &[SqlMigration]) -> Vec<String> {
    migrations.iter().map(|m| m.name.clone()).collect()
}

/// What a call of the hook saw: the migrations it was handed, whether
/// another session could take the schema migration lock, and whether the
/// first migration's table, and the baseline's, were there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    pending: Vec<String>,
    lock_was_free: bool,
    first_applied: bool,
    baseline_there: bool,
}

/// Looks from a session of its own, so the run's lock is someone else's.
async fn look(url: &str, pending: Vec<String>) -> Result<Seen, sqlx::Error> {
    let mut other = PgConnection::connect(url).await?;
    let lock_was_free: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(SCHEMA_MIGRATION_ADVISORY_LOCK_ID)
        .fetch_one(&mut other)
        .await?;
    if lock_was_free {
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(SCHEMA_MIGRATION_ADVISORY_LOCK_ID)
            .execute(&mut other)
            .await?;
    }
    let first_applied: bool =
        sqlx::query_scalar("SELECT to_regclass('public.ou_test_first') IS NOT NULL")
            .fetch_one(&mut other)
            .await?;
    let baseline_there: bool =
        sqlx::query_scalar("SELECT to_regclass('public.\"GlobalConfig\"') IS NOT NULL")
            .fetch_one(&mut other)
            .await?;
    other.close().await?;
    Ok(Seen {
        pending,
        lock_was_free,
        first_applied,
        baseline_there,
    })
}

/// The hook: looks, keeps what it saw, and answers `refusal` (none: goes on).
fn observing<'a>(
    url: &'a str,
    seen: &'a Mutex<Vec<Seen>>,
    refusal: Option<&'a str>,
    pending: Vec<String>,
) -> SendFuture<'a, Result<(), String>> {
    Box::pin(async move {
        let saw = look(url, pending).await.map_err(|err| err.to_string())?;
        seen.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(saw);
        match refusal {
            Some(refusal) => Err(refusal.to_string()),
            None => Ok(()),
        }
    })
}

fn taken(seen: &Mutex<Vec<Seen>>) -> Vec<Seen> {
    std::mem::take(&mut *seen.lock().unwrap_or_else(PoisonError::into_inner))
}

async fn applied(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT name::text FROM public.ou_schema_migrations ORDER BY name")
        .fetch_all(pool)
        .await
}

#[tokio::test]
async fn it_runs_in_the_runs_turn_once_migrations_are_pending_and_before_the_first() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_baseline_pool().await?);
    let baseline = Baseline::embedded()?;
    let seen = Mutex::new(Vec::new());
    let hook = |pending| observing(db.url(), &seen, None, pending);

    let two = [first(), second()];
    let report =
        run_schema_migrations_then(&pool, baseline, &two, MigrationOptions::default(), &hook)
            .await?;
    assert_eq!(report.applied, names(&two));
    assert_eq!(
        taken(&seen),
        vec![Seen {
            pending: names(&two),
            // The run held the lock, and had applied nothing yet.
            lock_was_free: false,
            first_applied: false,
            baseline_there: true,
        }]
    );

    // Only what is still pending is handed over.
    let three = [first(), second(), third()];
    let report =
        run_schema_migrations_then(&pool, baseline, &three, MigrationOptions::default(), &hook)
            .await?;
    assert_eq!(report.applied, names(&[third()]));
    assert_eq!(
        taken(&seen),
        vec![Seen {
            pending: names(&[third()]),
            lock_was_free: false,
            first_applied: true,
            baseline_there: true,
        }]
    );

    // Nothing pending: it is not run.
    let report =
        run_schema_migrations_then(&pool, baseline, &three, MigrationOptions::default(), &hook)
            .await?;
    assert!(report.applied.is_empty());
    assert_eq!(taken(&seen), Vec::new());
    assert_eq!(applied(&pool).await?, {
        let mut all = names(&three);
        all.sort();
        all
    });
    Ok(())
}

#[tokio::test]
async fn what_it_refuses_stops_the_run_with_none_applied_and_the_lock_let_go() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_baseline_pool().await?);
    let baseline = Baseline::embedded()?;
    let seen = Mutex::new(Vec::new());
    let refusal = "No migration ran: the backup an upgrade takes before its migrations did not succeed, as it failed: Disk full.";
    let hook = |pending| observing(db.url(), &seen, Some(refusal), pending);

    let two = [first(), second()];
    let outcome =
        run_schema_migrations_then(&pool, baseline, &two, MigrationOptions::default(), &hook).await;
    match outcome {
        Err(PgError::BeforeApplying(said)) => assert_eq!(said, refusal),
        other => return Err(format!("expected the refusal, got {other:?}").into()),
    }
    // The run's error says it in its own words, as the migrate job prints it.
    assert_eq!(
        PgError::BeforeApplying(refusal.to_string()).to_string(),
        refusal
    );
    assert_eq!(taken(&seen).len(), 1);
    assert!(applied(&pool).await?.is_empty());
    let seen_after = look(db.url(), Vec::new()).await?;
    assert!(!seen_after.first_applied);
    assert!(seen_after.lock_was_free);
    Ok(())
}

#[tokio::test]
async fn a_new_database_has_the_baseline_before_it_runs() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let pool = db.connect().await?;
    let baseline = Baseline::parse(SCHEMA, TYPEORM, DATA, CONFIG)?;
    let seen = Mutex::new(Vec::new());
    let hook = |pending| observing(db.url(), &seen, None, pending);

    let one = [first()];
    let report =
        run_schema_migrations_then(&pool, &baseline, &one, MigrationOptions::default(), &hook)
            .await?;
    assert!(report.baseline_applied);
    assert_eq!(report.applied, names(&one));
    assert_eq!(
        taken(&seen),
        vec![Seen {
            pending: names(&one),
            lock_was_free: false,
            first_applied: false,
            baseline_there: true,
        }]
    );
    Ok(())
}
