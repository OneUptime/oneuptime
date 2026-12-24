//! The network device a monitor is of follows the probes it runs on (Node's
//! `MonitorTieOnProbeChange`), on PostgreSQL with the hooks the server has. Two sites each have
//! a device at 10.0.0.5: which of the two a monitor of that address checks, its probes say.

use super::leaving_a_project_pg::TestResult;
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnUpdate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The hooks of a monitor, which hear of each change of its device as its open pages, its
/// workflows and the audit log do.
#[derive(Default)]
struct Heard {
    changed: Mutex<Vec<Uuid>>,
    /// What somebody else does, once, after a monitor's device is worked out and before it is
    /// written.
    meanwhile: Mutex<Option<String>>,
}

#[async_trait]
impl ModelHooks for Heard {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let meanwhile = update_by
            .data
            .contains_key("networkDeviceId")
            .then(|| self.meanwhile.lock().take());
        if let (Some(pool), Some(sql)) = (ctx.service.primary_pool(), meanwhile.flatten()) {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(pool)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if on_update.update_by.data.contains_key("networkDeviceId") {
            self.changed.lock().extend(updated_ids);
        }
        Ok(())
    }
}

/// A project whose sites each have a device at 10.0.0.5.
struct Network {
    service: PgService,
    pool: PgPool,
    project: Uuid,
    heard: Arc<Heard>,
}

/// A site, by the probe that looks into it and the device it polls there.
#[derive(Clone, Copy)]
struct Site {
    probe: Uuid,
    device: Uuid,
}

fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
    Ok(find_table(name).ok_or("there is no such table")?)
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn id_of(row: &PgRow) -> TestResult<Uuid> {
    let id = row.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("the row has no id")?)?)
}

/// The steps of a monitor that pings `address`.
fn ping(address: &str) -> Value {
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": {
            "id": Uuid::new_v4(),
            "monitorDestination": { "_type": "IP", "value": address },
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [] },
            },
        } },
    ] } })
}

impl Network {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new().with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &deps)?;
        register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
        let heard = Arc::new(Heard::default());
        hooks.register_additional("Monitor", heard.clone())?;
        let (project, status) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(project)
        .bind(format!("acme-{}", project.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', 1, true)"#,
        )
        .bind(status)
        .bind(project)
        .bind(format!("operational-{}", status.simple()))
        .execute(&pool)
        .await?;
        Ok(Self {
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig {
                    hooks,
                    ..PgServiceConfig::default()
                },
            ),
            pool,
            project,
            heard,
        })
    }

    /// A site with a probe of its own, which polls the site's device at 10.0.0.5.
    async fn site(&self, name: &str) -> TestResult<Site> {
        let (site, probe, device) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus", "isGlobalProbe")
               VALUES ($1, 1, $2, $3, $4, $4, '1.0.0', 'connected', false)"#,
        )
        .bind(probe)
        .bind(self.project)
        .bind(name)
        .bind(format!("probe-{}", probe.simple()))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "probeId")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(site)
        .bind(self.project)
        .bind(name)
        .bind(format!("site-{}", site.simple()))
        .bind(probe)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "probeId")
               VALUES ($1, 1, $2, $3, $4, '10.0.0.5', $5, $6)"#,
        )
        .bind(device)
        .bind(self.project)
        .bind(format!("{name}'s switch"))
        .bind(format!("device-{}", device.simple()))
        .bind(site)
        .bind(probe)
        .execute(&self.pool)
        .await?;
        Ok(Site { probe, device })
    }

    /// A new monitor that pings `address` from `probes`, as its form makes one.
    async fn monitor(&self, address: &str, probes: &[Uuid]) -> TestResult<PgRow> {
        let monitor = row(json!({
            "projectId": self.project, "name": "Ping", "monitorType": "Ping",
            "monitorSteps": ping(address),
        }));
        let mut create = CreateBy::new(monitor, InteractionProps::root());
        create
            .misc_data_props
            .insert("probes".to_string(), json!(probes));
        let made = self.service.create_with(table("Monitor")?, create).await?;
        self.heard.changed.lock().clear();
        Ok(made.record)
    }

    async fn add_probe(&self, monitor: Uuid, probe: Uuid) -> TestResult<Uuid> {
        let added = json!({
            "projectId": self.project, "monitorId": monitor, "probeId": probe, "isEnabled": true,
        });
        let root = InteractionProps::root();
        let added = self
            .service
            .create(table("MonitorProbe")?, row(added), &root, Vec::new())
            .await?;
        id_of(&added.record)
    }

    async fn change_probe(&self, monitor_probe: Uuid, change: Value) -> TestResult {
        let change = UpdateBy::by_id(monitor_probe, row(change), InteractionProps::root());
        let changed = self
            .service
            .update_by(table("MonitorProbe")?, change)
            .await?;
        assert_eq!(changed, 1);
        Ok(())
    }

    async fn take_probe_off(&self, monitor_probe: Uuid) -> TestResult {
        let delete = DeleteBy::by_id(monitor_probe, InteractionProps::root());
        let deleted = self
            .service
            .delete_by(table("MonitorProbe")?, delete)
            .await?;
        assert_eq!(deleted, 1);
        Ok(())
    }

    /// The device a monitor is tied to, and who tied it or took the tie off.
    async fn tie(&self, monitor: Uuid) -> TestResult<(Option<Uuid>, Option<String>)> {
        Ok(sqlx::query_as(
            r#"SELECT "networkDeviceId", "networkDeviceTieSource" FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What a monitor's feed says of its network device, oldest first.
    async fn feed(&self, monitor: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "MonitorFeed"
               WHERE "monitorId" = $1 AND "feedInfoInMarkdown" LIKE '%network device%'
               ORDER BY "createdAt""#,
        )
        .bind(monitor)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn automatic(device: Option<Uuid>) -> (Option<Uuid>, Option<String>) {
    (device, Some("Automatic".to_string()))
}

/// Tied to the device its first probe sees, moved to the one another probe sees, and untied
/// once no probe sees any. Its feed says each change and why, and each is an update of the
/// monitor like any other.
#[tokio::test]
async fn a_monitors_device_follows_its_probes() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);
    let monitor = id_of(&network.monitor("10.0.0.5", &[]).await?)?;
    assert_eq!(network.tie(monitor).await?, (None, None));

    let monitor_probe = network.add_probe(monitor, north.probe).await?;
    assert_eq!(network.tie(monitor).await?, automatic(Some(north.device)));
    network
        .change_probe(monitor_probe, json!({ "probeId": south.probe }))
        .await?;
    assert_eq!(network.tie(monitor).await?, automatic(Some(south.device)));
    network.take_probe_off(monitor_probe).await?;
    assert_eq!(network.tie(monitor).await?, automatic(None));

    let feed = network.feed(monitor).await?;
    let said = [
        ("Tied this monitor to", "North"),
        ("Moved this monitor from", "South"),
        ("Untied this monitor from", "South"),
    ];
    assert_eq!(feed.len(), said.len(), "{feed:?}");
    for (line, (what, site)) in feed.iter().zip(said) {
        assert!(line.contains(what) && line.contains(site), "{line}");
    }
    assert_eq!(*network.heard.changed.lock(), [monitor; 3]);
    Ok(())
}

/// A probe that is switched off is the monitor's still, and a tie somebody made, or took off,
/// is theirs whatever the probes see.
#[tokio::test]
async fn a_persons_tie_and_a_probe_switched_off_change_nothing() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);

    let monitor = id_of(&network.monitor("10.0.0.5", &[]).await?)?;
    let monitor_probe = network.add_probe(monitor, north.probe).await?;
    network
        .change_probe(monitor_probe, json!({ "isEnabled": false }))
        .await?;
    assert_eq!(network.tie(monitor).await?, automatic(Some(north.device)));
    // Another change of its probes looks at the one that is off as well: two devices it is.
    let second = network.add_probe(monitor, south.probe).await?;
    assert_eq!(network.tie(monitor).await?, automatic(None));
    network.take_probe_off(second).await?;
    assert_eq!(network.tie(monitor).await?, automatic(Some(north.device)));

    for picked in [Some(south.device), None] {
        let monitor = id_of(&network.monitor("10.0.0.5", &[]).await?)?;
        sqlx::query(
            r#"UPDATE "Monitor" SET "networkDeviceId" = $2, "networkDeviceTieSource" = 'Person'
               WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .bind(picked)
        .execute(&network.pool)
        .await?;
        network.add_probe(monitor, north.probe).await?;
        let theirs = (picked, Some("Person".to_string()));
        assert_eq!(network.tie(monitor).await?, theirs);
        assert!(network.feed(monitor).await?.is_empty());
    }
    Ok(())
}

/// A new monitor is of the device that all the probes it is made with see at its address, from
/// the start: nothing on its feed says that its probes changed.
#[tokio::test]
async fn a_new_monitor_is_of_the_device_its_probes_see() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);
    for (address, probes, device) in [
        ("10.0.0.5", vec![south.probe], Some(south.device)),
        ("10.0.0.5", vec![north.probe, south.probe], None),
        ("10.0.0.6", vec![north.probe], None),
    ] {
        let made = network.monitor(address, &probes).await?;
        let monitor = id_of(&made)?;
        let (tied_to, tied_by) = network.tie(monitor).await?;
        assert_eq!(tied_to, device, "{address} from {} probes", probes.len());
        assert_eq!(tied_by.as_deref(), device.map(|_| "Automatic"));
        assert_eq!(
            made.get("networkDeviceId").and_then(Value::as_str),
            device.map(|device| device.to_string()).as_deref(),
            "the answer to its create says so"
        );
        assert!(network.feed(monitor).await?.is_empty());
    }
    Ok(())
}

/// What somebody does while a monitor's device is being worked out counts too. Another probe,
/// whose own change found no device to take off yet, is seen before this one is done; and a
/// person's pick is never written over.
#[tokio::test]
async fn what_happens_meanwhile_is_not_lost() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);
    let project = network.project;

    let monitor = id_of(&network.monitor("10.0.0.5", &[]).await?)?;
    *network.heard.meanwhile.lock() = Some(format!(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "monitorId", "probeId", "isEnabled")
           VALUES (gen_random_uuid(), 1, '{project}', '{monitor}', '{}', true)"#,
        south.probe
    ));
    network.add_probe(monitor, north.probe).await?;
    assert_eq!(network.tie(monitor).await?, automatic(None));

    let monitor = id_of(&network.monitor("10.0.0.5", &[]).await?)?;
    *network.heard.meanwhile.lock() = Some(format!(
        r#"UPDATE "Monitor" SET "networkDeviceId" = '{}', "networkDeviceTieSource" = 'Person'
           WHERE "_id" = '{monitor}'"#,
        south.device
    ));
    network.add_probe(monitor, north.probe).await?;
    let theirs = (Some(south.device), Some("Person".to_string()));
    assert_eq!(network.tie(monitor).await?, theirs);
    Ok(())
}
