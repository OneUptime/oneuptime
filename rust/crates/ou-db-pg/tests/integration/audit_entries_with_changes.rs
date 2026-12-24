//! The audit log's entry of a change, queued in the transaction that writes the change, over a real
//! PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a record
//! is changed together with its entry, or not at all (#18868).

use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, InteractionProps, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, ToldChange,
};
use ou_jobs::PgJobQueue;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const QUEUE: &str = "AuditLogWrite";
const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const LEASE: Duration = Duration::from_secs(60);

/// An audit log whose entries hold what they are told before their change is written.
#[derive(Default)]
struct AuditLog {
    /// What it is told once a change is written: how it was made, and the job queued with it.
    recorded: Mutex<Vec<(String, Option<String>)>>,
}

#[async_trait]
impl AuditEmitter for AuditLog {
    async fn emit_audit(&self, _event: AuditEvent) {}

    async fn keeps_entry_of(&self, event: &AuditEvent) -> bool {
        event.table_name == "OnCallDutyPolicy"
    }

    async fn owed_entry(&self, change: &ToldChange, row: Option<&PgRow>) -> Option<JobWithRecord> {
        let only = |row: &PgRow| json!({ "name": row.get("name"), "labels": row.get("labels") });
        let entry = match change {
            ToldChange::Create(_, lists) => json!({ "made": row?["name"], "with": lists }),
            ToldChange::Update(update) => json!({ "was": update.before, "is": update.after }),
            ToldChange::Delete(_, before) => json!({ "gone": only(before) }),
            ToldChange::Made(_) => return None,
        };
        Some(JobWithRecord {
            queue: QUEUE,
            idempotency_key: Uuid::new_v4().to_string(),
            payload: json!({ "entry": entry }),
            held_for: Duration::from_secs(60),
        })
    }

    async fn record(&self, change: ToldChange, owed: Option<JobWithRecord>) {
        if self.keeps_entry_of(change.event()).await {
            let owed = owed.map(|job| job.idempotency_key);
            let operation = change.event().operation.clone();
            self.recorded.lock().push((operation, owed));
        }
    }
}

struct Policies {
    pool: PgPool,
    service: PgService,
    log: Arc<AuditLog>,
    by: InteractionProps,
}

impl Policies {
    async fn new(pool: PgPool) -> TestResult<Self> {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', 'acme')"#,
        )
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        let log = Arc::new(AuditLog::default());
        let config = PgServiceConfig {
            audit_emitter: Some(log.clone()),
            ..PgServiceConfig::default()
        };
        let mut by = InteractionProps::root();
        by.tenant_id = Some(PROJECT.to_string());
        Ok(Self {
            service: PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config),
            pool,
            log,
            by,
        })
    }

    async fn create(&self, table: &str, row: Value) -> TestResult<Uuid> {
        let table = find_table(table).ok_or("no such table")?;
        let row = serde_json::from_value(row)?;
        let created = self.service.create(table, row, &self.by, vec![]).await?;
        Ok(created.record["_id"].as_str().ok_or("no id")?.parse()?)
    }

    async fn update(&self, policy: Uuid, change: &Value) -> TestResult {
        let table = find_table("OnCallDutyPolicy").ok_or("no such table")?;
        let change = serde_json::from_value(change.clone())?;
        self.service
            .update_one_by_id(table, policy, change, None, &self.by)
            .await?;
        Ok(())
    }

    async fn delete(&self, policy: Uuid) -> TestResult {
        let table = find_table("OnCallDutyPolicy").ok_or("no such table")?;
        self.service
            .delete_one_by_id(table, policy, false, &self.by)
            .await?;
        Ok(())
    }

    /// The names of those that are there.
    async fn names(&self) -> TestResult<Vec<String>> {
        let names = sqlx::query_scalar(
            r#"SELECT "name" FROM "OnCallDutyPolicy" WHERE "deletedAt" IS NULL"#,
        );
        Ok(names.fetch_all(&self.pool).await?)
    }

    /// Has the audit log's queue take no job, or take them again.
    async fn queue_takes_entries(&self, does: bool) -> TestResult {
        let sql = if does {
            r#"ALTER TABLE "ou_jobs" DROP CONSTRAINT "no_entries""#
        } else {
            r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "no_entries"
               CHECK ("queue" <> 'AuditLogWrite') NOT VALID"#
        };
        sqlx::query(sql).execute(&self.pool).await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_record_is_changed_together_with_its_entry_or_not_at_all() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let policies = Policies::new(pool.clone()).await?;
    let label = |name: &str| json!({ "projectId": PROJECT, "name": name, "color": "#0000ff" });
    let red = policies.create("Label", label("Red")).await?.to_string();
    let blue = policies.create("Label", label("Blue")).await?.to_string();
    let primary = json!({ "projectId": PROJECT, "name": "Primary", "labels": [red] });
    let secondary = json!({ "name": "Secondary", "labels": [blue] });

    policies.queue_takes_entries(false).await?;
    let refused = policies.create("OnCallDutyPolicy", primary.clone()).await;
    assert!(refused.is_err());
    assert!(policies.names().await?.is_empty());

    policies.queue_takes_entries(true).await?;
    let policy = policies.create("OnCallDutyPolicy", primary).await?;
    policies.queue_takes_entries(false).await?;
    assert!(policies.update(policy, &secondary).await.is_err());
    assert!(policies.delete(policy).await.is_err());
    assert_eq!(policies.names().await?, ["Primary"]);

    policies.queue_takes_entries(true).await?;
    policies.update(policy, &secondary).await?;
    // Written once more as it is, it is changed by nobody.
    policies.update(policy, &secondary).await?;
    policies.delete(policy).await?;
    assert!(policies.names().await?.is_empty());

    let queued: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT "idempotency_key", "payload" -> 'entry' FROM "ou_jobs"
           WHERE "queue" = $1 ORDER BY "id""#,
    )
    .bind(QUEUE)
    .fetch_all(&pool)
    .await?;
    let (jobs, entries): (Vec<String>, Vec<Value>) = queued.into_iter().unzip();
    let (red, blue) = (
        json!([{ "_id": red, "name": "Red" }]),
        json!([{ "_id": blue, "name": "Blue" }]),
    );
    let expected = [
        json!({ "made": "Primary", "with": { "labels": red } }),
        json!({
            "was": { "name": "Primary", "labels": red },
            "is": { "name": "Secondary", "labels": blue },
        }),
        json!({ "gone": { "name": "Secondary", "labels": blue } }),
    ];
    assert_eq!(entries, expected);
    // Each is told once its change is written.
    let told = ["create", "update", "delete"].map(str::to_string);
    let told: Vec<_> = told.into_iter().zip(jobs.into_iter().map(Some)).collect();
    assert_eq!(*policies.log.recorded.lock(), told);
    Ok(())
}

/// A job that is told what it is to do after all runs at once, and does that.
#[tokio::test]
async fn a_job_that_is_told_what_became_of_its_change_goes_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let queue = PgJobQueue::new(pool.clone());
    let job = JobWithRecord {
        queue: QUEUE,
        idempotency_key: "entry".to_string(),
        payload: json!({ "entry": "as it was foreseen" }),
        held_for: Duration::from_secs(60),
    };
    job.queue_until_done_on(&mut *pool.acquire().await?).await?;
    assert!(queue.claim_next(QUEUE, "worker", LEASE).await?.is_none());

    let known = json!({ "entry": "as it is" });
    assert!(job.let_go_with(&pool, &known, 33).await?);
    let claimed = queue.claim_next(QUEUE, "worker", LEASE).await?;
    let claimed = claimed.ok_or("no job is due")?;
    assert_eq!(claimed.payload["entry"], "as it is");
    assert_eq!(claimed.max_attempts, 33);
    // It runs already: there is nothing more to tell it.
    assert!(!job.let_go_with(&pool, &known, 33).await?);
    Ok(())
}
