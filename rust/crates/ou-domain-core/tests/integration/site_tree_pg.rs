//! Changes of a project's tree of network sites at the same moment (#20018): one is made after the
//! other, and is checked against what that one left.

use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::register_delete_and_media_hooks;
use ou_domain_core::network_sites::register_network_hooks;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::NetworkInventoryStore;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SITE: &str = "NetworkSite";
const TYPE: &str = "NetworkSiteType";

/// Less than a change waits for the one before it, and more than one takes.
const SOON: Duration = Duration::from_secs(8);

/// The network sites of a project, written as its pages write them.
struct Sites {
    pool: PgPool,
    service: PgService,
    project: Uuid,
    /// An alert severity: a write that names it can be stopped halfway.
    severity: Uuid,
}

impl Sites {
    async fn of_a_new_project(pool: &PgPool) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        register_delete_and_media_hooks(&mut hooks)?;
        register_network_hooks(&mut hooks)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let (project, severity) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Stores', $1::text)"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r##"INSERT INTO "AlertSeverity"
                  ("_id", "version", "projectId", "name", "slug", "color", "order")
                VALUES ($1, 1, $2, 'Critical', $1::text, '#ef4444', 1)"##,
        )
        .bind(severity)
        .bind(project)
        .execute(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            service: PgService::new(executor, config),
            project,
            severity,
        })
    }

    async fn create(&self, table: &str, name: &str, more: Value) -> Result<Uuid, DbError> {
        let missing = || DbError::NotFound(table.to_string());
        let mut data = more.as_object().cloned().unwrap_or_default();
        data.insert("projectId".to_string(), json!(self.project));
        data.insert("name".to_string(), json!(name));
        let created = self
            .service
            .create(
                find_table(table).ok_or_else(missing)?,
                data,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        let id = id.and_then(|id| Uuid::parse_str(id).ok());
        id.ok_or_else(missing)
    }

    async fn update(&self, table: &str, id: Uuid, data: Value) -> Result<(), DbError> {
        let table = find_table(table).ok_or_else(|| DbError::NotFound(table.to_string()))?;
        let data = data.as_object().cloned().unwrap_or_default();
        let update_by = UpdateBy::by_id(id, data, InteractionProps::root());
        self.service.update_by(table, update_by).await.map(|_| ())
    }

    async fn delete(&self, table: &str, id: Uuid) -> Result<(), DbError> {
        let table = find_table(table).ok_or_else(|| DbError::NotFound(table.to_string()))?;
        let delete_by = DeleteBy::by_id(id, InteractionProps::root());
        self.service.delete_by(table, delete_by).await.map(|_| ())
    }

    /// The sites from the top of the tree down to `site`, as its path and its depth say.
    async fn path_of(&self, site: Uuid) -> TestResult<Vec<Uuid>> {
        let (path, depth): (String, i32) = sqlx::query_as(
            r#"SELECT "materializedPath", "depth" FROM "NetworkSite" WHERE "_id" = $1"#,
        )
        .bind(site)
        .fetch_one(&self.pool)
        .await?;
        let ids = path.split('/').filter(|id| !id.is_empty());
        let ids = ids.map(Uuid::parse_str).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(usize::try_from(depth)? + 1, ids.len(), "{path}");
        Ok(ids)
    }

    /// Makes both changes. `first` names the alert severity and is stopped by that once it was
    /// checked, before it is saved: only then `second` starts, and has to wait for it. `meanwhile`
    /// is done while they wait.
    async fn one_after_the_other<A, B>(
        &self,
        first: impl Future<Output = A>,
        second: impl Future<Output = B>,
        meanwhile: impl Future<Output = TestResult>,
    ) -> TestResult<(A, B)> {
        let mut held = self.pool.begin().await?;
        sqlx::query(r#"SELECT 1 FROM "AlertSeverity" WHERE "_id" = $1 FOR UPDATE"#)
            .bind(self.severity)
            .execute(&mut *held)
            .await?;
        let (mut first, mut second) = (Box::pin(first), Box::pin(second));
        tokio::select! {
            _ = &mut first => return Err("the first change was not stopped".into()),
            stopped = until_a_write_is_stopped(&self.pool) => stopped?,
        }
        let early = timeout(Duration::from_millis(600), &mut second).await;
        assert!(early.is_err(), "the second change did not wait");
        timeout(SOON, meanwhile).await??;
        held.commit().await?;
        Ok(tokio::join!(first, second))
    }
}

/// Waits until a write waits for another one's lock, half a minute at most: a busy machine takes
/// long to get there.
pub(super) async fn until_a_write_is_stopped(pool: &PgPool) -> TestResult {
    for _ in 0..1_200 {
        let stopped: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if stopped > 0 {
            return Ok(());
        }
        sleep(Duration::from_millis(25)).await;
    }
    Err("no write was stopped".into())
}

/// The words in which a change was refused.
fn refusal<T: std::fmt::Debug>(answer: Result<T, DbError>) -> TestResult<String> {
    match answer {
        Err(DbError::BadData(words)) => Ok(words),
        other => Err(format!("this was not refused: {other:?}").into()),
    }
}

async fn nothing() -> TestResult {
    Ok(())
}

/// A site that is created below another, or moved there, while that one moves: it ends up where
/// that one does.
#[tokio::test]
async fn a_site_saved_below_one_that_moves_goes_along() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let sites = Sites::of_a_new_project(&pool).await?;
    let region = sites.create(TYPE, "Region", json!({})).await?;
    let store = json!({ "parentNetworkSiteTypeId": region });
    let store = sites.create(TYPE, "Store", store).await?;
    let a_region = json!({ "networkSiteTypeId": region });
    let north = sites.create(SITE, "North", a_region.clone()).await?;
    let south = sites.create(SITE, "South", a_region).await?;
    let a_store = json!({ "networkSiteTypeId": store, "parentSiteId": north });
    let harbour = sites.create(SITE, "Harbour", a_store.clone()).await?;
    let station = sites.create(SITE, "Station", a_store).await?;

    let kiosk = json!({
        "networkSiteTypeId": store, "parentSiteId": harbour, "alertSeverityId": sites.severity
    });
    let (kiosk, moved) = sites
        .one_after_the_other(
            sites.create(SITE, "Kiosk", kiosk),
            sites.update(SITE, harbour, json!({ "parentSiteId": south })),
            nothing(),
        )
        .await?;
    moved?;
    let kiosk = kiosk?;
    assert_eq!(sites.path_of(kiosk).await?, [south, harbour, kiosk]);

    let below = json!({ "parentSiteId": harbour, "alertSeverityId": sites.severity });
    let (put_below, moved) = sites
        .one_after_the_other(
            sites.update(SITE, station, below),
            sites.update(SITE, harbour, json!({ "parentSiteId": null })),
            nothing(),
        )
        .await?;
    put_below?;
    moved?;
    assert_eq!(sites.path_of(station).await?, [harbour, station]);
    assert_eq!(sites.path_of(kiosk).await?, [harbour, kiosk]);
    Ok(())
}

/// Of two moves that would put two sites below each other, the second is refused.
#[tokio::test]
async fn two_sites_never_come_to_lie_below_each_other() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let sites = Sites::of_a_new_project(&pool).await?;
    let campus = json!({ "networkSiteTypeId": sites.create(TYPE, "Campus", json!({})).await? });
    let east = sites.create(SITE, "East", campus.clone()).await?;
    let west = sites.create(SITE, "West", campus).await?;

    let below_west = json!({ "parentSiteId": west, "alertSeverityId": sites.severity });
    let (first, second) = sites
        .one_after_the_other(
            sites.update(SITE, east, below_west),
            sites.update(SITE, west, json!({ "parentSiteId": east })),
            nothing(),
        )
        .await?;
    first?;
    assert_eq!(
        refusal(second)?,
        "Cannot move a site under itself or one of its own descendants."
    );
    assert_eq!(sites.path_of(east).await?, [west, east]);
    assert_eq!(sites.path_of(west).await?, [west]);
    Ok(())
}

/// The types of the sites, and what is deleted, are checked against a site that is just being
/// saved too.
#[tokio::test]
async fn a_site_being_saved_counts_for_what_comes_after_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let sites = Sites::of_a_new_project(&pool).await?;
    let store = PgCoreStore::new(pool.clone());
    for (change, words) in [
        (
            "the type above is put below",
            "This site type's parent cannot be changed because an existing site is already placed under a site that the move would push below it. Move that site first, then change the type.",
        ),
        (
            "the type above has no more sites below it",
            "A Network Site Type whose sites have child sites cannot be made unit-level.",
        ),
        (
            "the type is deleted",
            "A Network Site Type cannot be deleted while Network Sites use it.",
        ),
        (
            "the site above is deleted",
            "A network site with child sites cannot be deleted. Move or delete its child sites first.",
        ),
        ("the site above is deleted as an empty one", "0 deleted"),
    ] {
        let name_above = format!("Above, {change}");
        let type_above = sites.create(TYPE, &name_above, json!({})).await?;
        let site_type = sites.create(TYPE, change, json!({})).await?;
        let above = json!({ "networkSiteTypeId": type_above });
        let above = sites.create(SITE, &name_above, above).await?;
        let site = json!({
            "networkSiteTypeId": site_type, "parentSiteId": above,
            "alertSeverityId": sites.severity
        });
        let then = async {
            match change {
                "the type above is put below" => {
                    let below = json!({ "parentNetworkSiteTypeId": site_type });
                    sites.update(TYPE, type_above, below).await
                }
                "the type above has no more sites below it" => {
                    let unit_level = json!({ "isUnitLevel": true });
                    sites.update(TYPE, type_above, unit_level).await
                }
                "the type is deleted" => sites.delete(TYPE, site_type).await,
                "the site above is deleted" => sites.delete(SITE, above).await,
                _ => {
                    let project = sites.project.to_string();
                    let empty = [above.to_string()];
                    match store.delete_empty_network_sites(&project, &empty).await {
                        Ok(deleted) => {
                            Err(DbError::BadData(format!("{} deleted", deleted.len())))
                        }
                        Err(error) => Err(DbError::Database(error.to_string())),
                    }
                }
            }
        };
        let site = sites.create(SITE, change, site);
        let (site, then) = sites.one_after_the_other(site, then, nothing()).await?;
        let site = site?;
        assert_eq!(refusal(then)?, words, "{change}");
        assert_eq!(sites.path_of(site).await?, [above, site], "{change}");
    }
    Ok(())
}

/// Only a change of the tree waits for another one, and only for one of its own project. One that
/// was refused is waited for no longer.
#[tokio::test]
async fn nothing_else_waits_for_a_change_of_the_tree() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let sites = Sites::of_a_new_project(&pool).await?;
    let others = Sites::of_a_new_project(&pool).await?;
    let campus = sites.create(TYPE, "Campus", json!({})).await?;
    let of_type = json!({ "networkSiteTypeId": campus });
    let east = sites.create(SITE, "East", of_type.clone()).await?;
    let west = sites.create(SITE, "West", of_type.clone()).await?;

    let below_west = json!({ "parentSiteId": west, "alertSeverityId": sites.severity });
    let meanwhile = async {
        let settings = json!({ "name": "West Coast", "healthRollupPolicy": "PercentThreshold" });
        sites.update(SITE, west, settings).await?;
        let renamed = json!({ "name": "Site", "description": "Several buildings" });
        sites.update(TYPE, campus, renamed).await?;
        let campus = others.create(TYPE, "Campus", json!({})).await?;
        let campus = json!({ "networkSiteTypeId": campus });
        let site = others.create(SITE, "Elsewhere", campus).await?;
        others.delete(SITE, site).await?;
        TestResult::<()>::Ok(())
    };
    let (moved, created) = sites
        .one_after_the_other(
            sites.update(SITE, east, below_west),
            sites.create(SITE, "North", of_type.clone()),
            meanwhile,
        )
        .await?;
    moved?;
    created?;

    // Refused as the tree is checked, and after that.
    let below_itself = json!({ "parentSiteId": west });
    refusal(sites.update(SITE, west, below_itself).await)?;
    let too_long = "Long ".repeat(30);
    refusal(sites.create(SITE, &too_long, of_type.clone()).await)?;
    timeout(SOON, sites.create(SITE, "South", of_type)).await??;
    timeout(SOON, sites.delete(SITE, east)).await??;
    Ok(())
}
