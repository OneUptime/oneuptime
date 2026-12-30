//! Issue #22009: a network site's health counts the monitors at the site, so it is worked out again
//! when one comes to the site, leaves it, or counts there otherwise than before. On PostgreSQL with
//! the hooks the server has.

use super::leaving_a_project_pg::TestResult;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_core::network_sites::register_network_hooks;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// A project whose region has two stores, a switch in the first.
struct World {
    _db: ou_testkit::TestPgDatabase,
    service: PgService,
    pool: PgPool,
    project: Uuid,
    stores: [Uuid; 2],
    switch: Uuid,
}

fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
    Ok(find_table(name).ok_or("there is no such table")?)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

impl World {
    /// `None` where there is no database to test on.
    async fn open() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new().with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &deps)?;
        register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
        register_network_hooks(&mut hooks)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let project = project(&pool, "Acme").await?;
        let region = site(&pool, project, "Region", None).await?;
        let stores = [
            site(&pool, project, "Store 1", Some(region)).await?,
            site(&pool, project, "Store 2", Some(region)).await?,
        ];
        let switch = sqlx::query_scalar(
            r#"INSERT INTO "NetworkDevice" ("version", "projectId", "name", "slug", "hostname", "siteId")
               VALUES (1, $1, 'Switch', 'switch-' || gen_random_uuid(), '10.0.0.5', $2)
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(stores[0])
        .fetch_one(&pool)
        .await?;
        Ok(Some(Self {
            _db: db,
            service,
            pool,
            project,
            stores,
            switch,
        }))
    }

    /// A new monitor of a website, with `more` of it.
    async fn monitor(&self, more: Value) -> Result<Uuid, DbError> {
        let mut monitor = object(json!({
            "projectId": self.project, "name": "Shop", "monitorType": "Manual",
        }));
        monitor.extend(object(more));
        let table = find_table("Monitor").ok_or_else(|| DbError::Database("Monitor".into()))?;
        let create = CreateBy::new(monitor, InteractionProps::root());
        let made = self.service.create_with(table, create).await?.record;
        made.get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::Database("the monitor has no id".to_string()))
    }

    async fn update(&self, name: &str, id: Uuid, change: Value) -> TestResult {
        let change = UpdateBy::by_id(id, object(change), InteractionProps::root());
        assert_eq!(self.service.update_by(table(name)?, change).await?, 1);
        Ok(())
    }

    /// The sites whose rollup is due, each due a year from now again afterwards.
    async fn due(&self) -> TestResult<Vec<String>> {
        let mut due: Vec<String> = sqlx::query_scalar(
            r#"UPDATE "NetworkSite" SET "nextRollupDueAt" = now() + interval '1 year'
               WHERE "nextRollupDueAt" <= now() RETURNING "name""#,
        )
        .fetch_all(&self.pool)
        .await?;
        due.sort();
        Ok(due)
    }
}

async fn project(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug")
           VALUES (1, $1, 'project-' || gen_random_uuid()) RETURNING "_id""#,
    )
    .bind(name)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority",
             "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational-' || gen_random_uuid(), '#22c55e', 1, true)"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    Ok(project)
}

/// A site that is due a year from now.
async fn site(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    parent: Option<Uuid>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "name", "slug", "parentSiteId",
             "nextRollupDueAt")
           VALUES (1, $1, $2, 'site-' || gen_random_uuid(), $3, now() + interval '1 year')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(parent)
    .fetch_one(pool)
    .await
}

const FIRST: &[&str] = &["Region", "Store 1"];
const BOTH: &[&str] = &["Region", "Store 1", "Store 2"];
const NONE: &[&str] = &[];

#[tokio::test]
async fn a_site_is_rolled_up_when_a_monitor_there_comes_goes_or_counts_otherwise() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let [first, second] = world.stores;
    world.monitor(json!({})).await?;
    assert_eq!(world.due().await?, NONE, "made at no site");
    let monitor = world.monitor(json!({ "siteId": first })).await?;
    assert_eq!(world.due().await?, FIRST, "made at a site");

    for (change, due) in [
        // What a rollup does not read.
        (json!({ "name": "Shop front" }), NONE),
        (json!({ "disableActiveMonitoring": true }), FIRST),
        (json!({ "disableActiveMonitoring": false }), FIRST),
        (json!({ "isArchived": true }), FIRST),
        (json!({ "isArchived": false }), FIRST),
        (json!({ "networkDeviceId": world.switch }), FIRST),
        // The site it left, and the one it came to; a form names the record.
        (json!({ "siteId": second }), BOTH),
        (json!({ "site": { "_id": first } }), BOTH),
        (json!({ "siteId": null }), FIRST),
        (json!({ "disableActiveMonitoring": true }), NONE),
        (json!({ "site": first }), FIRST),
    ] {
        world.update("Monitor", monitor, change.clone()).await?;
        assert_eq!(world.due().await?, due, "{change}");
    }

    // The device at the site has its status from the monitor now: one of the two counts.
    let its_monitor = json!({ "monitorId": monitor });
    world
        .update("NetworkDevice", world.switch, its_monitor)
        .await?;
    assert_eq!(world.due().await?, FIRST, "the device's monitor");

    let delete = DeleteBy::by_id(monitor, InteractionProps::root());
    assert_eq!(world.service.delete_by(table("Monitor")?, delete).await?, 1);
    assert_eq!(world.due().await?, FIRST, "deleted");
    Ok(())
}

#[tokio::test]
async fn a_monitor_is_at_a_site_of_its_own_project() -> TestResult {
    let world = ou_testkit::or_skip!(World::open().await?);
    let globex = project(&world.pool, "Globex").await?;
    let of_another = site(&world.pool, globex, "Their store", None).await?;
    for at in [
        json!({ "siteId": of_another }),
        json!({ "site": of_another }),
    ] {
        let refused = world.monitor(at.clone()).await;
        assert!(
            matches!(&refused, Err(DbError::BadData(why)) if why.contains("not in this project")),
            "{at}: {refused:?}"
        );
    }

    // A site that is deleted leaves its monitors where they are, at no site.
    let monitor = world.monitor(json!({ "siteId": world.stores[1] })).await?;
    sqlx::query(r#"DELETE FROM "NetworkSite" WHERE "_id" = $1"#)
        .bind(world.stores[1])
        .execute(&world.pool)
        .await?;
    let its_site: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "siteId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(its_site, None);
    Ok(())
}
