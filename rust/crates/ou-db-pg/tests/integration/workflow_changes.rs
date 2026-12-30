//! What a write leaves for the workflows that wait for it (`WorkflowChange`), with `PgService` over
//! a real PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a
//! job that is written together with it, until they are started, and nothing where none waits.

use async_trait::async_trait;
use ou_db_pg::{
    find_table, install_server_service, make_update, write_found, DbError, FoundRow,
    InteractionProps, OwnUpdate, PgService, PgServiceConfig, RecordingRealtimeEmitter,
    SqlxPgExecutor, WorkflowChange, WorkflowTriggerEmitter, WorkflowTriggerEvent,
    WORKFLOWS_OF_CHANGE_JOB,
};
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ACME: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);

const NONE: [WorkflowChange; 0] = [];

/// What starts workflows: as if one waited for every write, or none for any, and with a while in
/// which it can start none.
#[derive(Default)]
struct Workflows {
    is_nobody_waiting: AtomicBool,
    is_away: AtomicBool,
    started: Mutex<Vec<WorkflowChange>>,
}

impl Workflows {
    /// What it started since it was last asked.
    fn take(&self) -> Vec<WorkflowChange> {
        std::mem::take(&mut *self.started.lock())
    }
}

#[async_trait]
impl WorkflowTriggerEmitter for Workflows {
    async fn emit_workflow(&self, _event: WorkflowTriggerEvent) {}

    async fn emit_change(&self, change: &WorkflowChange) -> Result<(), DbError> {
        if self.is_away.load(Ordering::SeqCst) {
            return Err(DbError::Database("no connection".to_string()));
        }
        self.started.lock().push(change.clone());
        Ok(())
    }

    async fn is_awaited(&self, _event: &WorkflowTriggerEvent) -> bool {
        !self.is_nobody_waiting.load(Ordering::SeqCst)
    }
}

struct World {
    pool: PgPool,
    service: PgService,
    workflows: Arc<Workflows>,
    /// What the pages open on a record are told.
    pages: Arc<RecordingRealtimeEmitter>,
    labels: &'static PgTableDescriptor,
}

impl World {
    async fn new(pool: PgPool) -> TestResult<Self> {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Acme', 'acme')"#,
        )
        .bind(ACME)
        .execute(&pool)
        .await?;
        let workflows = Arc::new(Workflows::default());
        let pages = Arc::new(RecordingRealtimeEmitter::default());
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                workflow_emitter: Some(workflows.clone()),
                realtime_emitter: Some(pages.clone()),
                ..PgServiceConfig::default()
            },
        );
        Ok(Self {
            pool,
            service,
            workflows,
            pages,
            labels: find_table("Label").ok_or("Label")?,
        })
    }

    async fn label(&self, name: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r##"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
                VALUES ($1, 1, $2, $3, $4, '#ffffff')"##,
        )
        .bind(id)
        .bind(ACME)
        .bind(name)
        .bind(format!("label-{id}"))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn update(&self, label: Uuid, written: Value) -> Result<u64, DbError> {
        let written = written.as_object().cloned().unwrap_or_default();
        let root = InteractionProps::root();
        self.service
            .update_one_by_id(self.labels, label, written, None, &root)
            .await
    }

    async fn name_of(&self, label: Uuid) -> TestResult<String> {
        let name = sqlx::query_scalar(r#"SELECT name FROM "Label" WHERE _id = $1"#)
            .bind(label)
            .fetch_one(&self.pool)
            .await?;
        Ok(name)
    }

    /// The changes whose jobs wait, the first queued first.
    async fn waiting(&self) -> TestResult<Vec<WorkflowChange>> {
        let jobs: Vec<Value> = sqlx::query_scalar(
            r#"SELECT payload FROM "ou_jobs"
               WHERE queue = 'RecordCreatedFollowUp' AND status = 'queued' ORDER BY id"#,
        )
        .fetch_all(&self.pool)
        .await?;
        let changes = jobs.iter().map(|job| {
            assert_eq!(job["jobName"], json!(WORKFLOWS_OF_CHANGE_JOB));
            WorkflowChange::deserialize(&job["data"])
        });
        Ok(changes.collect::<Result<_, _>>()?)
    }
}

fn told(change: &WorkflowChange) -> (String, String, Value) {
    let WorkflowTriggerEvent {
        trigger,
        record_id,
        data,
        ..
    } = change.event.clone();
    (trigger, record_id, Value::Object(data))
}

/// While the workflows that wait for a change cannot be started, its job waits with what the change
/// wrote, whatever is written to the record since. Once they are started, no job is left.
#[tokio::test]
async fn a_change_leaves_a_job_until_its_workflows_are_started() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let label = world.label("Staging").await?;

    world.workflows.is_away.store(true, Ordering::SeqCst);
    world.update(label, json!({ "name": "Production" })).await?;
    world.workflows.is_away.store(false, Ordering::SeqCst);
    let changed = json!({ "name": "Live", "description": "What customers use" });
    world.update(label, changed.clone()).await?;

    let started = world.workflows.take();
    let id = label.to_string();
    let update = "on-update".to_string();
    assert_eq!(
        started.iter().map(told).collect::<Vec<_>>(),
        [(update.clone(), id.clone(), changed)]
    );
    let waiting = world.waiting().await?;
    let first = (update, id.clone(), json!({ "name": "Production" }));
    assert_eq!(waiting.iter().map(told).collect::<Vec<_>>(), [first]);
    assert_eq!(waiting[0].event.tenant_id, Some(ACME.to_string()));
    world.service.start_workflows_of_change(&waiting[0]).await?;
    assert_eq!(world.workflows.take(), waiting);

    // A row that holds it all already does not change.
    world.update(label, json!({ "name": "Live" })).await?;
    assert_eq!(world.workflows.take(), NONE);

    // A delete is known by its record.
    world.workflows.is_away.store(true, Ordering::SeqCst);
    let root = InteractionProps::root();
    (world.service)
        .delete_one_by_id(world.labels, label, false, &root)
        .await?;
    let waiting = world.waiting().await?;
    let deleted = waiting.last().ok_or("the delete's job")?;
    assert_eq!(waiting.len(), 2, "{waiting:?}");
    assert_eq!(deleted.id, id);
    assert_eq!(told(deleted).0, "on-delete");
    Ok(())
}

/// A change that no workflow waits for leaves nothing, and asks nothing to start.
#[tokio::test]
async fn a_change_that_nobody_waits_for_leaves_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let label = world.label("Staging").await?;
    let is_nobody_waiting = &world.workflows.is_nobody_waiting;
    is_nobody_waiting.store(true, Ordering::SeqCst);

    world.update(label, json!({ "name": "Production" })).await?;
    assert_eq!(world.name_of(label).await?, "Production");
    let root = InteractionProps::root();
    (world.service)
        .delete_one_by_id(world.labels, label, false, &root)
        .await?;
    assert_eq!(world.workflows.take(), NONE);
    assert_eq!(world.waiting().await?, NONE);
    Ok(())
}

/// The change and its job are written together, or neither is.
#[tokio::test]
async fn a_change_whose_job_cannot_be_written_is_not_made() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let label = world.label("Staging").await?;
    sqlx::query(r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_none" CHECK (FALSE) NOT VALID"#)
        .execute(&world.pool)
        .await?;

    let refused = world.update(label, json!({ "name": "Production" })).await;
    assert!(refused.is_err(), "{refused:?}");
    let refused = make_update(
        Some(&world.service),
        &world.pool,
        renaming(label),
        move |conn| {
            Box::pin(async move {
                let renamed =
                    sqlx::query(r#"UPDATE "Label" SET name = 'Production' WHERE _id = $1"#)
                        .bind(label)
                        .execute(conn)
                        .await?;
                Ok(renamed.rows_affected() > 0)
            })
        },
    );
    assert!(refused.await.is_err());
    assert_eq!(world.name_of(label).await?, "Staging");
    assert_eq!(world.workflows.take(), NONE);

    // Nobody waits for it: it has no job that could stand in its way.
    let is_nobody_waiting = &world.workflows.is_nobody_waiting;
    is_nobody_waiting.store(true, Ordering::SeqCst);
    world.update(label, json!({ "name": "Production" })).await?;
    assert_eq!(world.name_of(label).await?, "Production");
    Ok(())
}

/// A new name for a label, which OneUptime writes with a statement of its own.
fn renaming(label: Uuid) -> OwnUpdate<'static> {
    OwnUpdate {
        table_name: "Label",
        id: label,
        project_id: None,
        columns: &["name"],
        is_bookkeeping: false,
    }
}

/// An update that OneUptime makes with a statement of its own is told of as one through the
/// service is: with what it left in the columns it names, in the row's project, and with its job
/// until the workflows are started. One that changes no row is none.
#[tokio::test]
async fn an_update_with_a_statement_of_its_own_is_told_of_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let label = world.label("Staging").await?;
    let rename = async |update: OwnUpdate<'static>, name: &'static str| {
        let id = update.id;
        make_update(Some(&world.service), &world.pool, update, move |conn| {
            Box::pin(async move {
                let renamed = sqlx::query(
                    r#"UPDATE "Label" SET name = $2
                       WHERE _id = $1 AND name IS DISTINCT FROM $2"#,
                )
                .bind(id)
                .bind(name)
                .execute(conn)
                .await?;
                Ok(renamed.rows_affected() > 0)
            })
        })
        .await
    };

    assert!(rename(renaming(label), "Production").await?);
    let bookkeeping = OwnUpdate {
        project_id: Some(ACME),
        is_bookkeeping: true,
        ..renaming(label)
    };
    assert!(rename(bookkeeping, "Live").await?);
    let started = world.workflows.take();
    let expected = ["Production", "Live"].map(|name| {
        let data = json!({ "name": name });
        ("on-update".to_string(), label.to_string(), data)
    });
    assert_eq!(started.iter().map(told).collect::<Vec<_>>(), expected);
    for (change, is_bookkeeping) in started.iter().zip([false, true]) {
        assert_eq!(change.event.tenant_id, Some(ACME.to_string()));
        assert_eq!(change.event.heard_only_where_watched, is_bookkeeping);
    }
    assert_eq!(world.waiting().await?, NONE);

    // It holds that name already, and the other is no label.
    assert!(!rename(renaming(label), "Live").await?);
    assert!(!rename(renaming(Uuid::new_v4()), "Live").await?);
    assert_eq!(world.workflows.take(), NONE);
    assert_eq!(world.waiting().await?, NONE);

    world.workflows.is_away.store(true, Ordering::SeqCst);
    assert!(rename(renaming(label), "Staging").await?);
    let waiting = world.waiting().await?;
    let [change] = waiting.as_slice() else {
        return Err(format!("one job, not {waiting:?}").into());
    };
    assert_eq!(told(change).2, json!({ "name": "Staging" }));
    Ok(())
}

/// Writes what OneUptime found out about a label: whether it is in use is its name, and when that
/// was looked at last, its description.
async fn find(world: &World, label: Uuid, use_of_it: &str, at: &str) -> Result<bool, sqlx::Error> {
    let row = FoundRow {
        table_name: "Label",
        id: label,
        project_id: ACME,
        news: &["name"],
        moves_with_every_pass: &["description"],
    };
    let statement = sqlx::query(r#"UPDATE "Label" SET name = $2, description = $3 WHERE _id = $1"#)
        .bind(label)
        .bind(use_of_it)
        .bind(at);
    write_found(&world.pool, row, statement).await
}

/// What OneUptime found out about a row is told by what its statement changed there. Where that is
/// only what moves with every pass, it is bookkeeping, and the pages open on the row hear nothing.
#[tokio::test]
async fn what_oneuptime_found_out_is_told_when_it_is_new() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    install_server_service(Arc::new(world.service.clone()));
    let label = world.label("Unused").await?;

    for (use_of_it, at) in [("Used", "9:00"), ("Used", "10:00"), ("Used", "10:00")] {
        assert!(find(&world, label, use_of_it, at).await?);
    }
    let started = world.workflows.take();
    let expected = [
        (json!({ "name": "Used", "description": "9:00" }), false),
        (json!({ "description": "10:00" }), true),
    ];
    assert_eq!(started.len(), expected.len(), "{started:?}");
    for (change, (changed, is_bookkeeping)) in started.iter().zip(expected) {
        let update = ("on-update".to_string(), label.to_string(), changed);
        assert_eq!(told(change), update);
        assert_eq!(change.event.tenant_id, Some(ACME.to_string()));
        assert_eq!(change.event.heard_only_where_watched, is_bookkeeping);
    }
    assert_eq!(world.pages.events().len(), 1);
    assert_eq!(world.waiting().await?, NONE);

    // A label that is gone is not written.
    assert!(!find(&world, Uuid::new_v4(), "Used", "11:00").await?);
    assert_eq!(world.workflows.take(), NONE);
    Ok(())
}

/// What was found out and the job that starts its workflows are written together, or neither is.
/// Where none waits, no job is.
#[tokio::test]
async fn what_oneuptime_found_out_is_written_with_the_job_of_its_workflows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    install_server_service(Arc::new(world.service.clone()));
    let label = world.label("Unused").await?;

    world.workflows.is_away.store(true, Ordering::SeqCst);
    assert!(find(&world, label, "Used", "9:00").await?);
    let waiting = world.waiting().await?;
    let changed = json!({ "name": "Used", "description": "9:00" });
    let update = ("on-update".to_string(), label.to_string(), changed);
    assert_eq!(waiting.iter().map(told).collect::<Vec<_>>(), [update]);

    sqlx::query(r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_none" CHECK (FALSE) NOT VALID"#)
        .execute(&world.pool)
        .await?;
    let refused = find(&world, label, "Unused", "10:00").await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(world.name_of(label).await?, "Used");

    let is_nobody_waiting = &world.workflows.is_nobody_waiting;
    is_nobody_waiting.store(true, Ordering::SeqCst);
    assert!(find(&world, label, "Unused", "10:00").await?);
    assert_eq!(world.name_of(label).await?, "Unused");
    Ok(())
}

/// Regression test for `#21714`: creating a record on a plain table with `workflow_create` (such
/// as `Label`, which has no create follow-up job of its own) queues `WorkflowsOfChange` in the
/// same transaction as the `INSERT` when workflows are listening, takes it back once workflows
/// start inline, leaves it queued when workflows cannot start right away, and rolls back the
/// `INSERT` if the job cannot be written.
#[tokio::test]
async fn a_create_of_a_plain_table_queues_its_workflows_in_the_same_transaction() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool).await?;
    let root = InteractionProps::root();
    let new_label = |name: &str| {
        json!({
            "projectId": ACME.to_string(),
            "name": name,
            "color": "#ff0000",
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    };

    // 1. Normal create: workflows start inline and the transactionally queued job is taken back.
    let first = world
        .service
        .create(world.labels, new_label("Alpha"), &root, Vec::new())
        .await?;
    let first_id = first
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("first _id")?
        .to_string();
    let started = world.workflows.take();
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0].event.trigger, "on-create");
    assert_eq!(started[0].event.record_id, first_id);
    assert_eq!(world.waiting().await?, NONE);

    // 2. When workflows cannot start after commit, the durable WorkflowsOfChange job stays queued.
    world.workflows.is_away.store(true, Ordering::SeqCst);
    let second = world
        .service
        .create(world.labels, new_label("Beta"), &root, Vec::new())
        .await?;
    let second_id = second
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("second _id")?
        .to_string();
    assert_eq!(world.workflows.take(), NONE);
    let waiting = world.waiting().await?;
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0].event.table_name, "Label");
    assert_eq!(waiting[0].event.trigger, "on-create");
    assert_eq!(waiting[0].event.record_id, second_id);

    // 3. The INSERT and its WorkflowsOfChange job are atomic: if ou_jobs rejects the write, the
    // Label row is rolled back too.
    world.workflows.is_away.store(false, Ordering::SeqCst);
    sqlx::query(r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_none" CHECK (FALSE) NOT VALID"#)
        .execute(&world.pool)
        .await?;
    let refused = world
        .service
        .create(world.labels, new_label("Gamma"), &root, Vec::new())
        .await;
    assert!(refused.is_err(), "{refused:?}");
    let gamma_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Label" WHERE name = 'Gamma'"#)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(gamma_count, 0);

    // 4. When nobody waits for the create, no job is queued so the create still succeeds.
    world
        .workflows
        .is_nobody_waiting
        .store(true, Ordering::SeqCst);
    let fourth = world
        .service
        .create(world.labels, new_label("Delta"), &root, Vec::new())
        .await?;
    assert_eq!(fourth.record.get("name"), Some(&json!("Delta")));
    Ok(())
}
