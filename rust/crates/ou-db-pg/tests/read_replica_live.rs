//! Which reads PostgreSQL's read replica serves, with `PgService` over two real databases
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): the primary, and
//! one that stands in for its replica and holds other rows, so an answer says who gave it. (It
//! streams from no primary and is no standby, so it counts as no distance behind, as a promoted
//! standby does.) The marks of recent writes are shared in Valkey (`OU_TEST_VALKEY_URL`) where a
//! test says so, as two servers share them.

use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_pg::read_replica::LAG_QUERY;
use ou_db_pg::{
    InteractionProps, MarkingRealtimeEmitter, PgService, PgServiceConfig, ReadReplicaRouter,
    ReadReplicaRouting, ReadReplicaStats, RealtimeEvent, RecordingRealtimeEmitter, ReplicaReads,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const READER: &str = "44444444-4444-4444-8444-444444444444";
const WRITER: &str = "55555555-5555-4555-8555-555555555555";
const EMAIL: &str = "66666666-6666-4666-8666-666666666666";

/// How long a write keeps reads on the primary in these tests.
const WINDOW: Duration = Duration::from_secs(4);

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

/// The project `project`, `labels` labels of it, and the email log entry [`EMAIL`] saying
/// `subject`.
async fn seed(pool: &PgPool, project: &str, labels: usize, subject: Option<&str>) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', $2)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(pool)
    .await?;
    for n in 0..labels {
        sqlx::query(
            r#"INSERT INTO "Label" (version, "projectId", name, slug, color)
               VALUES (1, $1::uuid, $2, $2, '#0000ff')"#,
        )
        .bind(project)
        .bind(format!("label-{n}"))
        .execute(pool)
        .await?;
    }
    if let Some(subject) = subject {
        sqlx::query(
            r#"INSERT INTO "EmailLog" (_id, version, "projectId", subject, status)
               VALUES ($1::uuid, 1, $2::uuid, $3, 'Success')"#,
        )
        .bind(EMAIL)
        .bind(project)
        .bind(subject)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// The owner `id` of `project`, asking for what the replica may serve, as the API asks.
fn owner_of(id: &str, project: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(id, Some(project));
    props.user_tenant_access_permission.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props.use_read_replica = true;
    props
}

fn owner(id: &str) -> InteractionProps {
    owner_of(id, PROJECT)
}

/// A server whose primary is `primary` and whose replica is `replica`: its service, what
/// became of its reads, and its router.
struct Server {
    service: PgService,
    stats: Arc<ReadReplicaStats>,
    router: Arc<ReadReplicaRouter>,
}

/// The server, its marks in `marks`.
fn server_with_marks(primary: &PgPool, replica: PgPool, marks: Arc<dyn CacheBackend>) -> Server {
    let stats = Arc::new(ReadReplicaStats::default());
    let replica = ReplicaReads::new(replica, Arc::clone(&stats));
    let router = Arc::new(
        ReadReplicaRouter::new(true)
            .with_marks(marks)
            .with_window(WINDOW)
            .with_stats(Arc::clone(&stats)),
    );
    let config = PgServiceConfig {
        replica_router: Arc::clone(&router),
        ..PgServiceConfig::default()
    };
    let executor = SqlxPgExecutor::new(primary.clone(), Some(replica));
    Server {
        service: PgService::new(Arc::new(executor), config),
        stats,
        router,
    }
}

/// The server, its marks in this process.
fn service(primary: &PgPool, replica: PgPool) -> (PgService, Arc<ReadReplicaStats>) {
    let server = server_with_marks(primary, replica, Arc::new(LocalCacheBackend::new(100)));
    (server.service, server.stats)
}

async fn count(service: &PgService, name: &str, props: &InteractionProps) -> TestResult<u64> {
    let counted = service
        .count_by(table(name)?, Map::new(), None, props, false)
        .await?;
    Ok(counted.count)
}

async fn email_subject(service: &PgService, props: &InteractionProps) -> TestResult<Value> {
    let select = json!({ "subject": true });
    let found = service
        .find_one_by_id(
            table("EmailLog")?,
            Uuid::parse_str(EMAIL)?,
            select.as_object(),
            props,
        )
        .await?
        .ok_or("no email log entry")?;
    Ok(found["subject"].clone())
}

/// A label `name` of `project`, written by `props` as the API writes: its reads, of a write,
/// never asked of the replica.
async fn add_label(
    service: &PgService,
    project: &str,
    name: &str,
    props: &InteractionProps,
) -> TestResult<Uuid> {
    let mut props = props.clone();
    props.use_read_replica = false;
    let data = json!({ "projectId": project, "name": name, "color": "#ff0000" });
    let created = service
        .create(
            table("Label")?,
            data.as_object().cloned().ok_or("an object")?,
            &props,
            Vec::new(),
        )
        .await?;
    Ok(Uuid::parse_str(
        created.record["_id"].as_str().ok_or("no id")?,
    )?)
}

#[tokio::test]
async fn counts_and_append_only_tables_are_read_from_the_replica_until_someone_writes() -> TestResult
{
    let (_primary_db, primary) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_replica_db, replica) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&primary, PROJECT, 2, Some("on the primary")).await?;
    seed(&replica, PROJECT, 5, Some("on the replica")).await?;
    let (service, stats) = service(&primary, replica);
    let reader = owner(READER);

    // A count of any table, and a record of one that only grows.
    assert_eq!(count(&service, "Label", &reader).await?, 5);
    assert_eq!(email_subject(&service, &reader).await?, "on the replica");
    // The page of a table people edit is the primary's, whatever the caller asks.
    let page = service
        .find_by(
            table("Label")?,
            Map::new(),
            json!({ "name": true }).as_object(),
            None,
            0,
            10,
            &reader,
            false,
        )
        .await?;
    assert_eq!(page.rows.len(), 2);
    // So is a count no one asked the replica for: a job's, or a hook's.
    let mut unasked = reader.clone();
    unasked.use_read_replica = false;
    assert_eq!(count(&service, "Label", &unasked).await?, 2);

    // A colleague adds a label: the labels are counted on the primary for a while, by anyone.
    add_label(&service, PROJECT, "New", &owner(WRITER)).await?;
    assert_eq!(count(&service, "Label", &reader).await?, 3);
    // The reader's other reads stay the replica's, and the writer's are the primary's.
    assert_eq!(email_subject(&service, &reader).await?, "on the replica");
    let writer = owner(WRITER);
    assert_eq!(email_subject(&service, &writer).await?, "on the primary");
    tokio::time::sleep(WINDOW + Duration::from_millis(100)).await;
    assert_eq!(count(&service, "Label", &reader).await?, 5);

    assert_eq!(
        stats.routing(),
        ReadReplicaRouting {
            served_by_replica: 4,
            kept_on_primary_for_writes: 2,
            ..ReadReplicaRouting::default()
        }
    );
    assert_eq!(stats.fallbacks().count, 0);
    Ok(())
}

#[tokio::test]
async fn a_jobs_write_keeps_the_reads_of_its_rows_project_on_the_primary() -> TestResult {
    let (_primary_db, primary) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_replica_db, replica) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&primary, PROJECT, 1, None).await?;
    seed(&replica, PROJECT, 5, None).await?;
    let (service, _stats) = service(&primary, replica);
    let reader = owner(READER);
    let label = add_label(&service, PROJECT, "By the API", &owner(WRITER)).await?;
    tokio::time::sleep(WINDOW + Duration::from_millis(100)).await;
    assert_eq!(count(&service, "Label", &reader).await?, 5);

    // A job writes as OneUptime, in no project and as no one: the project of the row it
    // changes is marked, read before the write.
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let patch = json!({ "name": "Renamed by a job" });
    service
        .update_one_by_id(
            table("Label")?,
            label,
            patch.as_object().cloned().ok_or("an object")?,
            None,
            &root,
        )
        .await?;
    assert_eq!(count(&service, "Label", &reader).await?, 2);
    tokio::time::sleep(WINDOW + Duration::from_millis(100)).await;

    // And of a row it deletes.
    service
        .delete_one_by_id(table("Label")?, label, false, &root)
        .await?;
    assert_eq!(count(&service, "Label", &reader).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_write_through_another_server_keeps_the_reads_of_this_one_on_the_primary() -> TestResult {
    let Some(valkey) = valkey_url()? else {
        return Ok(());
    };
    let (_primary_db, primary) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_replica_db, replica) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // A project and people of this run's own, so that its marks are its own.
    let project = Uuid::new_v4().to_string();
    let (reader_id, writer_id) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    seed(&primary, &project, 2, None).await?;
    seed(&replica, &project, 5, None).await?;
    let marks: Arc<dyn CacheBackend> = Arc::new(ValkeyCacheBackend::connect(&valkey).await?);
    // Two servers, one Valkey: one writes, the other reads.
    let writes = server_with_marks(&primary, replica.clone(), Arc::clone(&marks));
    let reads = server_with_marks(&primary, replica, Arc::clone(&marks));
    let reader = owner_of(&reader_id, &project);
    assert_eq!(count(&reads.service, "Label", &reader).await?, 5);

    let writer = owner_of(&writer_id, &project);
    add_label(&writes.service, &project, "New", &writer).await?;
    assert_eq!(count(&reads.service, "Label", &reader).await?, 3);
    assert_eq!(reads.stats.routing().kept_on_primary_for_writes, 1);
    // The writer's own reads too, on the other server, whatever they read.
    assert!(!reads.router.may_read_from_replica(&writer, "Monitor").await);

    for key in [
        format!("read-replica:wrote:actor:user:{writer_id}"),
        format!("read-replica:wrote:table:{project}:Label"),
    ] {
        assert!(marks.get(&key).await?.is_some(), "{key}");
        marks.delete(&key).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_change_told_round_the_service_keeps_its_tables_reads_on_the_primary() -> TestResult {
    let (_primary_db, primary) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_replica_db, replica) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&primary, PROJECT, 2, None).await?;
    seed(&replica, PROJECT, 5, None).await?;
    let server = server_with_marks(&primary, replica, Arc::new(LocalCacheBackend::new(100)));
    let service = &server.service;
    let reader = owner(READER);
    assert_eq!(count(service, "Label", &reader).await?, 5);

    // A job writes a row with SQL of its own, and tells the pages open on its table.
    let told = Arc::new(RecordingRealtimeEmitter::default());
    let emitter = MarkingRealtimeEmitter::wrap(told.clone(), Arc::clone(&server.router));
    let event = RealtimeEvent {
        table_name: "Label".to_string(),
        event_type: "create".to_string(),
        record_id: Uuid::new_v4().to_string(),
        tenant_id: Some(PROJECT.to_string()),
    };
    emitter.emit_realtime(event.clone()).await;
    assert_eq!(told.events(), [event]);
    assert_eq!(count(service, "Label", &reader).await?, 2);

    // Without a replica, nothing is marked: the emitter is the one it wraps.
    let plain = MarkingRealtimeEmitter::wrap(told.clone(), Arc::new(ReadReplicaRouter::new(false)));
    assert!(Arc::ptr_eq(
        &plain,
        &(told as Arc<dyn ou_db_pg::RealtimeEventEmitter>)
    ));
    Ok(())
}

#[tokio::test]
async fn a_record_the_replica_does_not_have_yet_is_read_from_the_primary() -> TestResult {
    let (_primary_db, primary) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_replica_db, replica) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&primary, PROJECT, 0, Some("on the primary")).await?;
    seed(&replica, PROJECT, 0, None).await?;
    let (service, stats) = service(&primary, replica);
    assert_eq!(
        email_subject(&service, &owner(READER)).await?,
        "on the primary"
    );
    // The replica was asked, and had no such record.
    assert_eq!(stats.routing().served_by_replica, 1);
    Ok(())
}

#[tokio::test]
async fn a_replica_that_is_down_costs_one_read_its_wait_and_no_read_its_answer() -> TestResult {
    let (_primary_db, primary) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&primary, PROJECT, 2, Some("on the primary")).await?;
    // Nothing listens on port 1.
    let wait = Duration::from_millis(700);
    let down = PgPoolOptions::new()
        .acquire_timeout(wait)
        .connect_lazy("postgres://reader:s3cret@127.0.0.1:1/oneuptimedb")?;
    let (service, stats) = service(&primary, down);
    let reader = owner(READER);
    assert_eq!(count(&service, "Label", &reader).await?, 2);
    let fallbacks = stats.fallbacks();
    assert_eq!(fallbacks.count, 1);
    assert!(fallbacks.last_at.is_some());
    assert!(fallbacks.last_error.is_some_and(|e| !e.contains("s3cret")));
    // The next reads leave the replica alone, and are not held up; each is a fallback.
    let started = Instant::now();
    for _ in 0..5 {
        assert_eq!(count(&service, "Label", &reader).await?, 2);
    }
    assert_eq!(email_subject(&service, &reader).await?, "on the primary");
    assert!(
        started.elapsed() < wait * 5,
        "each read waited for the replica: {:?}",
        started.elapsed()
    );
    assert_eq!(stats.fallbacks().count, 7);
    assert_eq!(stats.routing().served_by_replica, 0);
    Ok(())
}

#[tokio::test]
async fn a_read_the_primary_would_refuse_too_is_not_tried_again() -> TestResult {
    let (_primary_db, primary) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_replica_db, replica) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&primary, PROJECT, 1, None).await?;
    // The replica lacks the table: an error of the read's own, not a replica that is down.
    sqlx::query(r#"DROP TABLE "Label" CASCADE"#)
        .execute(&replica)
        .await?;
    let (service, stats) = service(&primary, replica);
    let refused = count(&service, "Label", &owner(READER)).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(stats.fallbacks().count, 0);
    Ok(())
}

#[tokio::test]
async fn a_server_that_is_no_standby_is_no_distance_behind() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let lag: Option<i64> = sqlx::query_scalar(LAG_QUERY).fetch_one(&pool).await?;
    assert_eq!(lag, Some(0));
    let replica = ReplicaReads::new(pool, Arc::default());
    assert!(replica.connection().await.is_some());
    replica.ping().await?;
    Ok(())
}

/// The Valkey to test against, from `OU_TEST_VALKEY_URL`, or `None` (after saying so) when
/// there is none, unless `OU_TEST_REQUIRE_SERVICES=1`.
fn valkey_url() -> TestResult<Option<String>> {
    match std::env::var(ou_testkit::VALKEY_URL_VAR) {
        Ok(url) if !url.trim().is_empty() => Ok(Some(url)),
        _ if ou_testkit::services_required() => {
            Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into())
        }
        _ => {
            println!("skipped: set OU_TEST_VALKEY_URL to run it against a real Valkey");
            Ok(None)
        }
    }
}
