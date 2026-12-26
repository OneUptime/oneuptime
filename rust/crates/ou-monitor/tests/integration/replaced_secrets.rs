//! What is kept of a check that comes in once a monitor secret was replaced, or given to its
//! monitor.

use crate::complete_monitoring::{
    attach_probe, build_evaluator_and_store, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use chrono::Utc;
use ou_cache::testing::each_server_cache;
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_store::PgProbeStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const ENCRYPTED_WITH: &str = "the-secret-of-a-test-server";
const EARLIER: &str = "an-earlier-one-4242";
const LATER: &str = "a-later-one-4711";
const STEP: &str = "step";

/// A project with a probe, and the two halves of a server that share a cache: one hands the
/// monitors to the probe, and the other takes its checks in.
struct Server {
    pool: PgPool,
    seeded: SeededProject,
    statuses: Arc<InMemoryCoreStore>,
    handing_out: PgProbeStore,
    taking_in: PgMonitorEvaluator,
    probe: Uuid,
}

impl Server {
    async fn with(pool: &PgPool, cache: &Arc<dyn ServerCache>) -> TestResult<Self> {
        let seeded = seed_project_fixture(pool).await?;
        let probe = seed_probe_row(pool, seeded.project_id, "Berlin", "connected", false).await?;
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, PgServiceConfig::default()));
        let handing_out = PgProbeStore::new(pool.clone(), service, ENCRYPTED_WITH, None);
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (taking_in, statuses) = build_evaluator_and_store(pool, lock)?;
        let taking_in = taking_in.with_cache(cache.clone());
        Ok(Self {
            pool: pool.clone(),
            seeded,
            statuses,
            handing_out: handing_out.with_cache(Arc::clone(cache)),
            taking_in: taking_in.with_secret_values_hidden(KeySecrets::new(ENCRYPTED_WITH, None)),
            probe,
        })
    }

    async fn secret(&self, value: &str, access: &str) -> TestResult<Uuid> {
        let secret = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorSecret" ("_id", "version", "projectId", "name",
                   "monitorAccess", "secretType", "secretValue")
               VALUES ($1, 1, $2, 'ApiKey', $3, 'Text', $4)"#,
        )
        .bind(secret)
        .bind(self.seeded.project_id)
        .bind(access)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(secret)
    }

    async fn replace(&self, secret: Uuid, value: &str) -> TestResult {
        sqlx::query(r#"UPDATE "MonitorSecret" SET "secretValue" = $2 WHERE "_id" = $1"#)
            .bind(secret)
            .bind(value)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The steps of a monitor that asks example.com for `asked`.
    fn steps_asking_for(&self, asked: &str) -> Value {
        let address = format!("https://example.com/?q={asked}");
        let destination = json!({ "_type": "URL", "value": address });
        let is_offline = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
        let destination = Some(("monitorDestination", destination));
        single_criteria_steps(STEP, "down", &self.seeded, is_offline, destination)
    }

    async fn monitor(&self, steps: &Value) -> TestResult<Uuid> {
        let (pool, seeded) = (&self.pool, &self.seeded);
        let steps = steps.clone();
        let monitor = seed_monitor(pool, &self.statuses, seeded, "API", steps, None, true).await?;
        attach_probe(pool, seeded.project_id, monitor, self.probe, true).await?;
        Ok(monitor)
    }

    /// Hands the probe `monitor`, and answers which address it is to ask.
    async fn hand_out(&self, monitor: Uuid) -> TestResult<String> {
        sqlx::query(
            r#"UPDATE "MonitorProbe" SET "nextPingAt" = now() - INTERVAL '2 minutes'
               WHERE "monitorId" = $1"#,
        )
        .bind(monitor)
        .execute(&self.pool)
        .await?;
        let probe = self.probe.to_string();
        let claim = self.handing_out.claim_monitors(&probe, 10, None).await?;
        Ok(asked_address(&claim.monitors)?.to_string())
    }

    /// What is kept of a check of `monitor` that was answered with `answer`.
    async fn kept_of(&self, monitor: Uuid, answer: &str) -> TestResult<String> {
        let check = json!({
            "monitorId": monitor, "probeId": self.probe, "monitorStepId": STEP,
            "isOnline": true, "responseCode": 200, "responseBody": answer,
        });
        self.taking_in
            .evaluate_probe_response(&check, Utc::now())
            .await?;
        let log: Value = sqlx::query_scalar(
            r#"SELECT "lastMonitoringLog" FROM "MonitorProbe" WHERE "monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&self.pool)
        .await?;
        let kept = log[STEP]["responseBody"].as_str();
        Ok(kept.ok_or("the answer was not kept")?.to_string())
    }
}

/// The address that the first step of what a probe was handed asks.
fn asked_address(handed_out: &[Value]) -> TestResult<&str> {
    let step = "/monitorSteps/value/monitorStepsInstanceArray/0/value/monitorDestination/value";
    let [monitor] = handed_out else {
        return Err(format!("{} were handed out", handed_out.len()).into());
    };
    let address = monitor.pointer(step).and_then(Value::as_str);
    Ok(address.ok_or("it asks no address")?)
}

#[tokio::test]
async fn a_check_is_kept_without_the_value_it_was_made_with_once_the_secret_has_another(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        let server = Server::with(&pool, &cache).await?;
        let secret = server.secret(EARLIER, "All Monitors").await?;
        let steps = server.steps_asking_for("{{monitorSecrets.ApiKey}}");
        let monitor = server.monitor(&steps).await?;
        let asked = server.hand_out(monitor).await?;
        assert_eq!(asked, format!("https://example.com/?q={EARLIER}"));
        let both = format!("{EARLIER} and {LATER}");
        let without_the_earlier = format!("[REDACTED] and {LATER}");
        let kept = server.kept_of(monitor, &both).await?;
        assert_eq!(kept, without_the_earlier);

        server.replace(secret, LATER).await?;
        let kept = server.kept_of(monitor, &both).await?;
        assert_eq!(kept, "[REDACTED] and [REDACTED]");

        // The step names no secret any more, and a check comes in that was made before that.
        let update = r#"UPDATE "Monitor" SET "monitorSteps" = $2, "updatedAt" = now()
                        WHERE "_id" = $1"#;
        sqlx::query(update)
            .bind(monitor)
            .bind(server.steps_asking_for("nothing"))
            .execute(&pool)
            .await?;
        let kept = server.kept_of(monitor, &both).await?;
        assert_eq!(kept, without_the_earlier);
    }
    Ok(())
}

#[tokio::test]
async fn a_secret_that_a_monitor_was_just_given_is_hidden_in_its_next_check() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        let server = Server::with(&pool, &cache).await?;
        let secret = server.secret(EARLIER, "Specific Monitors").await?;
        let steps = server.steps_asking_for("{{monitorSecrets.ApiKey}}");
        let monitor = server.monitor(&steps).await?;
        // It is no secret of this monitor yet.
        assert_eq!(server.kept_of(monitor, EARLIER).await?, EARLIER);
        sqlx::query(
            r#"INSERT INTO "MonitorSecretMonitor" ("monitorSecretId", "monitorId")
               VALUES ($1, $2)"#,
        )
        .bind(secret)
        .bind(monitor)
        .execute(&pool)
        .await?;
        assert_eq!(server.kept_of(monitor, EARLIER).await?, "[REDACTED]");
    }
    Ok(())
}

#[tokio::test]
async fn a_monitor_test_is_kept_without_the_value_it_ran_with_once_the_secret_has_another(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    for cache in each_server_cache().await? {
        let server = Server::with(&pool, &cache).await?;
        let secret = server.secret(EARLIER, "All Monitors").await?;
        let steps = server.steps_asking_for("{{monitorSecrets.ApiKey}}");
        let (test, project) = (Uuid::new_v4(), server.seeded.project_id);
        sqlx::query(
            r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "probeId", "monitorType",
                   "monitorSteps", "isInQueue")
               VALUES ($1, 1, $2, $3, 'API', $4, true)"#,
        )
        .bind(test)
        .bind(project)
        .bind(server.probe)
        .bind(&steps)
        .execute(&pool)
        .await?;
        let probe = server.probe.to_string();
        let handed_out = server.handing_out.claim_monitor_tests(&probe, 10).await?;
        let asked = asked_address(&handed_out)?;
        assert_eq!(asked, format!("https://example.com/?q={EARLIER}"));

        server.replace(secret, LATER).await?;
        let check = json!({ "responseBody": format!("{EARLIER} and {LATER}") });
        let ids = (test, server.probe);
        let kept = server
            .taking_in
            .hide_monitor_test_secret_values(ids, project, None, &steps, &check)
            .await?;
        assert_eq!(kept["responseBody"], "[REDACTED] and [REDACTED]");
    }
    Ok(())
}
