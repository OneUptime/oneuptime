//! The connection tests no probe will answer, as Node's `*ProbeCollectionSqlPostgres` and
//! `ExpireConnectionTests` tests pin them: failed with the reason and the kind's error code,
//! the secrets of one no probe picked up wiped, and every test someone may still answer left
//! as it was.

use crate::support::{deps, keyless, logged_while, renamed_deps, run_job, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_domain_core::infra_jobs::connection_tests::{
    expire_stale_tests, ConnectionTestKind, HOST, KINDS, OPENSTACK, STORAGE_ARRAY, VMWARE, XCP_NG,
};
use ou_domain_core::infra_jobs::error_message;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobKind};
use ou_workers::cron::HandlerError;
use ou_workers::queues::QueueName;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// The columns of `kind`'s table holding what its probe needs to sign in.
fn secret_columns(kind: &ConnectionTestKind) -> &'static [&'static str] {
    match kind.table {
        "HostConnectionTest" => &[
            "password",
            "sshPrivateKey",
            "sshPassphrase",
            "snmpCommunity",
            "snmpV3AuthKey",
            "snmpV3PrivKey",
        ],
        "StorageArrayConnectionTest" => &["password"],
        "VMwareVCenterConnectionTest" => &["vcenterPassword"],
        "XcpNgConnectionTest" => &["openMetricsSecret", "apiToken", "password"],
        _ => &["credentialSecret"],
    }
}

/// The column saying when a probe took a test of `kind`.
fn taken_column(kind: &ConnectionTestKind) -> &'static str {
    if kind.table == "HostConnectionTest" {
        "startedAt"
    } else {
        "claimedAt"
    }
}

/// The other columns a test of `kind` needs, and their values.
fn required_columns(kind: &ConnectionTestKind) -> (&'static str, &'static str) {
    match kind.table {
        "HostConnectionTest" => (r#""protocol", "address""#, "'SSH', '10.0.0.1'"),
        "StorageArrayConnectionTest" => (r#""address", "username""#, "'10.0.0.2', 'monitor'"),
        "VMwareVCenterConnectionTest" => (
            r#""vcenterUrl", "vcenterUsername""#,
            "'https://vcenter.example', 'monitor'",
        ),
        "XcpNgConnectionTest" => (r#""connectionType", "address""#, "'XenApi', '10.0.0.3'"),
        _ => (r#""authUrl""#, "'https://keystone.example/v3'"),
    }
}

/// A test, as of a moment: its status, created `created` seconds before, taken by a probe
/// `taken` seconds before.
#[derive(Debug, Clone, Copy)]
struct Test {
    status: &'static str,
    created: i64,
    taken: Option<i64>,
    deleted: bool,
}

/// A test just asked for.
const ASKED: Test = Test {
    status: "Pending",
    created: 0,
    taken: None,
    deleted: false,
};

/// Writes `test` of `kind` as of `now`, every secret set, and says which it is.
async fn insert_test(
    conn: &mut PgConnection,
    kind: &ConnectionTestKind,
    now: DateTime<Utc>,
    test: Test,
) -> Result<Uuid, sqlx::Error> {
    let secrets = secret_columns(kind);
    let secret_names: String = secrets.iter().map(|c| format!(r#", "{c}""#)).collect();
    let secret_values: String = (0..secrets.len())
        .map(|i| format!(", ${}", i + 6))
        .collect();
    let (required_names, required_values) = required_columns(kind);
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "probeId", "version", "status",
             "createdAt", "updatedAt", "{taken}", "deletedAt"{secret_names}, {required_names})
           VALUES ($1, gen_random_uuid(), gen_random_uuid(), 1, $2, $3, $3, $4, $5{secret_values},
             {required_values})"#,
        table = kind.table,
        taken = taken_column(kind),
    );
    let id = Uuid::new_v4();
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .bind(test.status)
        .bind(now - Duration::seconds(test.created))
        .bind(test.taken.map(|seconds| now - Duration::seconds(seconds)))
        .bind(test.deleted.then_some(now));
    for column in secrets {
        // Made at run time: no secret is written down here.
        query = query.bind(format!("{column}-{}", Uuid::new_v4().simple()));
    }
    query.execute(conn).await?;
    Ok(id)
}

/// A test as the sweep leaves it.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    status: String,
    error_code: Option<String>,
    error_message: Option<String>,
    completed_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
    secrets_left: i64,
}

async fn outcome(
    pool: &PgPool,
    kind: &ConnectionTestKind,
    id: Uuid,
) -> Result<Outcome, sqlx::Error> {
    let secrets_left: String = secret_columns(kind)
        .iter()
        .map(|c| format!(r#"("{c}" IS NOT NULL)::int"#))
        .collect::<Vec<_>>()
        .join(" + ");
    let sql = format!(
        r#"SELECT "status", "errorCode", "errorMessage", "completedAt", "updatedAt",
             ({secrets_left})::bigint FROM "{table}" WHERE "_id" = $1"#,
        table = kind.table
    );
    let (status, error_code, error_message, completed_at, updated_at, secrets_left) =
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(pool)
            .await?;
    Ok(Outcome {
        status,
        error_code,
        error_message,
        completed_at,
        updated_at,
        secrets_left,
    })
}

#[tokio::test]
async fn the_jobs_are_node_s_and_every_kind_s_tests_expire_on_a_server() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &deps(&pool));
    for kind in KINDS {
        // RunCron's options: every minute, not on startup, on the Worker queue with the
        // default time limit.
        let spec = find_job_spec(kind.job_name, false).ok_or("the catalog has the job")?;
        assert!(registry.runs(spec), "{}", kind.job_name);
        assert_eq!(
            spec.kind,
            JobKind::ScheduledCron {
                schedule: "* * * * *",
                dev_schedule: None,
                run_on_startup: false
            }
        );
        assert_eq!(spec.queue, QueueName::Worker);
        assert_eq!(spec.timeout_ms, 300_000);
    }
    // Node writes the not-picked-up reason of every kind but the host's in the
    // installation's own name, and those name the product.
    for kind in [&STORAGE_ARRAY, &VMWARE, &XCP_NG, &OPENSTACK] {
        assert!(kind.branded && kind.not_picked_up_message.contains("OneUptime"));
    }
    assert!(!HOST.branded);
    Ok(())
}

#[tokio::test]
async fn a_test_nobody_picks_up_or_that_never_reports_is_answered_with_why() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    for kind in KINDS {
        let pickup = kind.pickup_timeout_in_seconds;
        let run = kind.run_timeout_in_seconds;
        let not_picked_up = insert_test(
            &mut rows,
            kind,
            now,
            Test {
                created: pickup + 1,
                ..ASKED
            },
        )
        .await?;
        let never_reported = insert_test(
            &mut rows,
            kind,
            now,
            Test {
                status: "Running",
                created: 600,
                taken: Some(run + 1),
                deleted: false,
            },
        )
        .await?;
        let waiting = insert_test(
            &mut rows,
            kind,
            now,
            Test {
                created: pickup - 1,
                ..ASKED
            },
        )
        .await?;
        let running = insert_test(
            &mut rows,
            kind,
            now,
            Test {
                status: "Running",
                created: 600,
                taken: Some(run - 1),
                deleted: false,
            },
        )
        .await?;
        let deleted = insert_test(
            &mut rows,
            kind,
            now,
            Test {
                created: 600,
                deleted: true,
                ..ASKED
            },
        )
        .await?;
        let answered = insert_test(
            &mut rows,
            kind,
            now,
            Test {
                status: "Succeeded",
                created: 600,
                taken: Some(600),
                deleted: false,
            },
        )
        .await?;

        let reason = format!("{} was not picked up.", kind.table);
        assert_eq!(
            expire_stale_tests(&pool, kind, &reason, now).await?,
            2,
            "{}",
            kind.table
        );

        let failed = outcome(&pool, kind, not_picked_up).await?;
        assert_eq!(failed.status, "Failed");
        assert_eq!(failed.error_code.as_deref(), Some(kind.not_picked_up_code));
        assert_eq!(failed.error_message.as_deref(), Some(reason.as_str()));
        assert_eq!(
            failed.completed_at.map(|at| at.timestamp_micros()),
            Some(now.timestamp_micros())
        );
        assert_eq!(failed.secrets_left, 0, "{}", kind.table);

        let failed = outcome(&pool, kind, never_reported).await?;
        assert_eq!(failed.status, "Failed");
        assert_eq!(failed.error_code.as_deref(), Some(kind.not_reported_code));
        assert_eq!(
            failed.error_message.as_deref(),
            Some(kind.not_reported_message)
        );
        assert_eq!(
            failed.completed_at.map(|at| at.timestamp_micros()),
            Some(now.timestamp_micros())
        );
        // A host test a probe took keeps its secrets, as Node's statement leaves them; every
        // other kind wipes them.
        let kept = if kind.table == "HostConnectionTest" {
            6
        } else {
            0
        };
        assert_eq!(failed.secrets_left, kept, "{}", kind.table);

        for (id, status) in [
            (waiting, "Pending"),
            (running, "Running"),
            (deleted, "Pending"),
            (answered, "Succeeded"),
        ] {
            let left = outcome(&pool, kind, id).await?;
            assert_eq!(
                (left.status.as_str(), left.completed_at),
                (status, None),
                "{}",
                kind.table
            );
            assert_eq!(
                left.secrets_left,
                i64::try_from(secret_columns(kind).len())?
            );
        }
        // A second sweep finds nothing more.
        assert_eq!(expire_stale_tests(&pool, kind, &reason, now).await?, 0);
    }
    Ok(())
}

#[tokio::test]
async fn a_host_test_that_fails_is_written_now_and_the_other_kinds_keep_when_they_were_written(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    for kind in KINDS {
        let stale = Test {
            created: 600,
            ..ASKED
        };
        let id = insert_test(&mut rows, kind, now, stale).await?;
        expire_stale_tests(&pool, kind, kind.not_picked_up_message, now).await?;
        let written = outcome(&pool, kind, id).await?.updated_at;
        if kind.table == "HostConnectionTest" {
            assert!(written > now - Duration::seconds(60), "{written}");
        } else {
            assert_eq!(
                written.timestamp_micros(),
                (now - Duration::seconds(600)).timestamp_micros()
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_host_job_fails_the_tests_nobody_will_answer_and_says_nothing() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let stale = insert_test(
        &mut rows,
        &HOST,
        now,
        Test {
            created: 600,
            ..ASKED
        },
    )
    .await?;
    let (ran, lines) = logged_while(run_job(&deps(&pool), HOST.job_name)).await?;
    let ran = ran??;
    assert_eq!(ran.records_processed, 1);
    assert_eq!(
        ran.summary,
        "Host:ExpireConnectionTests: failed 1 test(s) no probe answered."
    );
    assert_eq!(lines, Vec::<String>::new());
    let failed = outcome(&pool, &HOST, stale).await?;
    assert_eq!(
        failed.error_message.as_deref(),
        Some(HOST.not_picked_up_message)
    );
    Ok(())
}

#[tokio::test]
async fn a_host_sweep_that_fails_is_logged_with_the_database_s_words_and_fails_the_run(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(r#"DROP TABLE "HostConnectionTest" CASCADE"#)
        .execute(&pool)
        .await?;
    let (ran, lines) = logged_while(run_job(&deps(&pool), HOST.job_name)).await?;
    let ran = ran?;
    assert!(matches!(ran, Err(HandlerError::Failed(_))), "{ran:?}");
    assert_eq!(
        lines,
        [
            r#"ERROR Host:ExpireConnectionTests cron failed: relation "HostConnectionTest" does not exist"#
        ]
    );
    Ok(())
}

#[tokio::test]
async fn an_error_the_database_did_not_give_is_said_as_it_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    pool.close().await;
    let refused = expire_stale_tests(&pool, &HOST, HOST.not_picked_up_message, Utc::now()).await;
    let Err(err) = refused else {
        return Err(format!("a closed pool answered: {refused:?}").into());
    };
    assert_eq!(error_message(&err), err.to_string());
    Ok(())
}

#[tokio::test]
async fn every_kind_s_job_writes_the_reason_in_the_installation_s_name_where_node_does(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let renamed = renamed_deps(&pool, " Acme Watch ");
    for kind in KINDS {
        let stale = insert_test(
            &mut rows,
            kind,
            Utc::now(),
            Test {
                created: 600,
                ..ASKED
            },
        )
        .await?;
        let (ran, lines) = logged_while(run_job(&renamed, kind.job_name)).await?;
        assert_eq!(ran??.records_processed, 1, "{}", kind.job_name);
        assert_eq!(lines, Vec::<String>::new());
        // The host's reason names no product, and Node leaves it as it is.
        let reason = kind
            .not_picked_up_message
            .replace("OneUptime", "Acme Watch");
        let failed = outcome(&pool, kind, stale).await?;
        assert_eq!(
            failed.error_message.as_deref(),
            Some(reason.as_str()),
            "{}",
            kind.job_name
        );
    }
    Ok(())
}
