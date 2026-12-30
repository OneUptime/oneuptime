//! What a probe, a Runner, an AI agent and a host are called after OneUptime itself was away
//! (#17766). They were silent for all that time as far as OneUptime knows, so none of them is
//! called offline before it is known when OneUptime was receiving. One that is offline in truth is
//! called so by the next run.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_model_hooks::resource_rules::testing::seed;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use super::fixtures::{deps, has_been_up, run_job, run_job_failing, TestResult};

/// What is watched: its table, the job that calls it offline, its row for the project `$1` that
/// was last heard from at `$2`, and the column that says whether it is.
const WATCHED: [(&str, &str, &str, &str); 4] = [
    (
        "Probe",
        "Probe:UpdateConnectionStatus",
        r#"INSERT INTO "Probe" (version, "projectId", key, name, slug, "probeVersion", "connectionStatus", "lastAlive", "isGlobalProbe")
           VALUES (1, $1, 'key', 'Edge', 'edge', '1.0.0', 'connected', $2, FALSE)"#,
        "connectionStatus",
    ),
    (
        "Runner",
        "Runner:UpdateLiveStatus",
        r#"INSERT INTO "Runner" (version, "projectId", key, name, slug, "connectionStatus", "lastAlive", "isGlobalRunner")
           VALUES (1, $1, 'key', 'Edge', 'edge', 'connected', $2, FALSE)"#,
        "connectionStatus",
    ),
    (
        "AIAgent",
        "AIAgent:UpdateConnectionStatus",
        r#"INSERT INTO "AIAgent" (version, "projectId", key, name, slug, "aiAgentVersion", "connectionStatus", "lastAlive", "isGlobalAIAgent")
           VALUES (1, $1, 'key', 'Edge', 'edge', '1.0.0', 'connected', $2, FALSE)"#,
        "connectionStatus",
    ),
    (
        "Host",
        "Host:CleanupStaleHosts",
        r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier", "otelCollectorStatus", "lastSeenAt")
           VALUES (1, $1, 'edge', 'edge', 'edge', 'connected', $2)"#,
        "otelCollectorStatus",
    ),
];

/// A server and one of each that is watched, all of them last heard from at the same time.
struct Watched {
    _database: TestPgDatabase,
    pool: PgPool,
    deps: ExecutorDeps,
}

impl Watched {
    async fn last_heard_from(
        at: DateTime<Utc>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let (deps, _cache) = deps(&pool, Vec::new());
        has_been_up(&deps).await?;
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Watched', 'watched') RETURNING _id"#,
        )
        .fetch_one(&pool)
        .await?;
        for (.., row, _) in WATCHED {
            sqlx::query(row)
                .bind(project)
                .bind(at)
                .execute(&pool)
                .await?;
        }
        Ok(Some(Self {
            _database: database,
            pool,
            deps,
        }))
    }

    /// OneUptime was receiving in these stretches, each given by the minutes before now.
    async fn received(&self, stretches: &[(i64, i64)]) -> Result<(), sqlx::Error> {
        received(&self.pool, stretches).await
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), sqlx::Error> {
        let rename = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(AssertSqlSafe(rename))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Those that are called offline.
    async fn offline(&self) -> Result<Vec<&'static str>, sqlx::Error> {
        let mut offline = Vec::new();
        for (table, _, _, column) in WATCHED {
            let status = format!(r#"SELECT "{column}" FROM "{table}""#);
            let status: String = sqlx::query_scalar(AssertSqlSafe(status))
                .fetch_one(&self.pool)
                .await?;
            if status == "disconnected" {
                offline.push(table);
            }
        }
        Ok(offline)
    }

    async fn look(&self) -> TestResult {
        for (_, job, ..) in WATCHED {
            run_job(&self.deps, job, JobDeadline::none()).await?;
        }
        Ok(())
    }
}

const ALL: [&str; 4] = ["Probe", "Runner", "AIAgent", "Host"];

/// OneUptime was receiving in these stretches, each given by the minutes before now.
async fn received(pool: &PgPool, stretches: &[(i64, i64)]) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    for (from, to) in stretches {
        sqlx::query(
            r#"INSERT INTO "InstanceReceivingPeriod" (version, "startedAt", "lastReceivingAt")
               VALUES (1, $1, $2)"#,
        )
        .bind(now - Duration::minutes(*from))
        .bind(now - Duration::minutes(*to))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// All are offline in truth. While the record of when OneUptime was receiving cannot be read,
/// nobody knows that, and the runs that look say so by failing. The next ones find them.
#[tokio::test]
async fn nothing_is_called_offline_until_it_is_known_when_oneuptime_was_receiving() -> TestResult {
    let hour_ago = Utc::now() - Duration::hours(1);
    let Some(watched) = Watched::last_heard_from(hour_ago).await? else {
        return Ok(());
    };
    watched.received(&[(120, 0)]).await?;
    for table in ["InstanceReceivingPeriod", "InstanceIngestLossPeriod"] {
        watched.rename(table, "Away").await?;
        for (_, job, ..) in WATCHED {
            let failure = run_job_failing(&watched.deps, job).await?.to_string();
            assert!(failure.contains(table), "{job}: {failure}");
        }
        assert!(watched.offline().await?.is_empty(), "{table}");
        watched.rename("Away", table).await?;
    }

    watched.look().await?;
    assert_eq!(watched.offline().await?, ALL);
    Ok(())
}

/// OneUptime was away for thirty hours and has been back for three minutes. Nothing it watches is
/// called offline for that time. What still does not report is, once it was silent for as long as
/// it may be.
#[tokio::test]
async fn an_absence_of_more_than_a_day_is_nobodys_silence() -> TestResult {
    let left = 30 * 60;
    let left_at = Utc::now() - Duration::minutes(left);
    let Some(watched) = Watched::last_heard_from(left_at).await? else {
        return Ok(());
    };
    watched.received(&[(left + 600, left), (3, 0)]).await?;
    watched.look().await?;
    assert!(watched.offline().await?.is_empty());

    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(&watched.pool)
        .await?;
    watched.received(&[(left + 600, left), (20, 0)]).await?;
    watched.look().await?;
    assert_eq!(watched.offline().await?, ALL);
    Ok(())
}

/// The jobs run as soon as the server starts, before it has said that it receives again. That can
/// take a while where ClickHouse starts more slowly.
#[tokio::test]
async fn a_server_that_starts_after_hours_calls_nothing_offline_at_once() -> TestResult {
    let left_at = Utc::now() - Duration::hours(5);
    let Some(watched) = Watched::last_heard_from(left_at).await? else {
        return Ok(());
    };
    watched.received(&[(600, 300)]).await?;
    watched.look().await?;
    assert!(watched.offline().await?.is_empty());
    Ok(())
}

/// Telemetry waits in a queue that is behind, so a host may have reported long since. Probes,
/// Runners and AI agents are written down as they report: their silence is theirs.
#[tokio::test]
async fn a_queue_that_is_behind_explains_the_silence_of_hosts_only() -> TestResult {
    let now = Utc::now();
    let half_an_hour_ago = now - Duration::minutes(30);
    let Some(watched) = Watched::last_heard_from(half_an_hour_ago).await? else {
        return Ok(());
    };
    watched.received(&[(120, 0)]).await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "created_at")
           VALUES ('Telemetry', '{}'::jsonb, 'queued', $1)"#,
    )
    .bind(half_an_hour_ago)
    .execute(&watched.pool)
    .await?;
    watched.look().await?;
    assert_eq!(watched.offline().await?, ["Probe", "Runner", "AIAgent"]);

    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&watched.pool)
        .await?;
    watched.look().await?;
    assert_eq!(watched.offline().await?, ALL);
    Ok(())
}

/// What a probe reads of each kind, and the job that calls it disconnected.
const READ_BY_PROBES: [(&str, &str); 4] = [
    ("Host", "Host:CleanupStaleHosts"),
    ("VMwareVCenter", "VMware:CleanupStaleResources"),
    ("XcpNgPool", "XcpNg:CleanupStaleResources"),
    ("OpenStackCloud", "OpenStack:CleanupStaleResources"),
];

/// Of each kind one that is read every minute, one that is read every half an hour and one that
/// has an agent. For two hours each reading comes, and then no more do. The one that is read less
/// often is connected all that time, also a minute before its reading, and it is not called
/// disconnected while one reading alone is missing.
#[tokio::test]
async fn what_a_probe_reads_is_connected_until_its_readings_are_missing() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (deps, _cache) = deps(&pool, Vec::new());
    received(&pool, &[(300, 0)]).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Watched', 'watched') RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let project = project.to_string();
    for (table, _) in READ_BY_PROBES {
        for (name, read_every) in [
            ("agent", None),
            ("minutely", Some(1)),
            ("half-hourly", Some(30)),
        ] {
            let method = if read_every.is_some() {
                "Probe"
            } else {
                "Agent"
            };
            let mut row = json!({ "name": name, "collectionMethod": method });
            if table == "XcpNgPool" {
                let connection = json!({
                    "name": name, "address": "https://xo.example.com",
                    "connectionType": "XenOrchestra",
                    "collectionIntervalInMinutes": read_every.unwrap_or(60),
                });
                let connection = seed(&pool, &project, "XcpNgConnection", connection).await?;
                row["poolIdentifier"] = json!(name);
                row["xcpNgConnectionId"] = json!(connection);
            } else {
                row["collectionIntervalInMinutes"] = json!(read_every.unwrap_or(60));
            }
            if table == "Host" {
                row["hostIdentifier"] = json!(name);
            }
            seed(&pool, &project, table, row).await?;
        }
    }

    let minutes = |minutes: i64| Utc::now() - Duration::minutes(minutes);
    let looks: [(i64, &[&str]); 7] = [
        (0, &[]),
        (10, &[]),
        (20, &["agent", "minutely"]),
        (29, &["agent", "minutely"]),
        // The next reading is missing, which the one after it may make up for.
        (45, &["agent", "minutely"]),
        (60, &["agent", "minutely"]),
        // And the one after it.
        (70, &["agent", "half-hourly", "minutely"]),
    ];
    for (last_reading, disconnected) in looks {
        for (table, job) in READ_BY_PROBES {
            let read = format!(
                r#"UPDATE "{table}" SET "otelCollectorStatus" = 'connected', "lastSeenAt" = $1"#
            );
            sqlx::query(AssertSqlSafe(read))
                .bind(minutes(last_reading))
                .execute(&pool)
                .await?;
            run_job(&deps, job, JobDeadline::none()).await?;
            let called = format!(
                r#"SELECT COALESCE(jsonb_agg("name" ORDER BY "name"), '[]') FROM "{table}"
                   WHERE "otelCollectorStatus" = 'disconnected'"#
            );
            let called: Value = sqlx::query_scalar(AssertSqlSafe(called))
                .fetch_one(&pool)
                .await?;
            assert_eq!(
                called,
                json!(disconnected),
                "{table} {last_reading} minutes after its last reading"
            );
        }
    }
    Ok(())
}
