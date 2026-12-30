//! The network device a monitor is of follows the probes it runs on (Node's
//! `MonitorTieOnProbeChange`) and the address it checks (`MonitorDeviceLink`), on PostgreSQL
//! with the hooks the server has. Two sites each have a device at 10.0.0.5: which of the two a
//! monitor of that address checks, its probes say.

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
    id: Uuid,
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

/// The steps of a monitor that pings each of `hosts`.
fn ping(hosts: &[&str]) -> Value {
    let step = |host: &&str| {
        json!({ "_type": "MonitorStep", "value": {
            "id": Uuid::new_v4(),
            "monitorDestination": { "_type": "Hostname", "value": host },
            "monitorCriteria": {
                "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] },
            },
        } })
    };
    let steps: Vec<Value> = hosts.iter().map(step).collect();
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": steps } })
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
        let (site, probe) = (Uuid::new_v4(), Uuid::new_v4());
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
        let mut site = Site {
            id: site,
            probe,
            device: Uuid::nil(),
        };
        site.device = self
            .device(site, "10.0.0.5", &format!("{name}'s switch"))
            .await?;
        Ok(site)
    }

    /// A device at `address` in `site`, which the site's probe polls.
    async fn device(&self, site: Site, address: &str, name: &str) -> TestResult<Uuid> {
        let device = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "siteId", "probeId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(device)
        .bind(self.project)
        .bind(name)
        .bind(format!("device-{}", device.simple()))
        .bind(address)
        .bind(site.id)
        .bind(site.probe)
        .execute(&self.pool)
        .await?;
        Ok(device)
    }

    /// The monitor edited to ping `hosts`, as its form saves its steps.
    async fn readdress(&self, monitor: Uuid, hosts: &[&str]) -> TestResult {
        let change = UpdateBy::by_id(
            monitor,
            row(json!({ "monitorSteps": ping(hosts) })),
            InteractionProps::root(),
        );
        let changed = self.service.update_by(table("Monitor")?, change).await?;
        assert_eq!(changed, 1);
        Ok(())
    }

    /// Ties the monitor as stored: a person's pick, or one made for the device.
    async fn tied(&self, monitor: Uuid, tie: &str, device: Uuid) -> TestResult {
        let statement = format!(r#"UPDATE "Monitor" SET {tie} WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(monitor)
            .bind(device)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// A new monitor that pings `address` from `probes`, as its form makes one.
    async fn monitor(&self, address: &str, probes: &[Uuid]) -> TestResult<PgRow> {
        let monitor = row(json!({
            "projectId": self.project, "name": "Ping", "monitorType": "Ping",
            "monitorSteps": ping(&[address]),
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

/// A monitor that is given another address goes to the device its probes see there: of two sites
/// that both have one at the address, the one its probe is in. Its feed says nothing of it, as no
/// probe of it changed.
#[tokio::test]
async fn a_monitor_given_another_address_goes_to_the_device_there() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);
    let mut new_switches = Vec::new();
    for site in [north, south] {
        new_switches.push(network.device(site, "10.0.0.6", "New switch").await?);
    }

    for (site, new_switch) in [north, south].into_iter().zip(new_switches) {
        let monitor = id_of(&network.monitor("10.0.0.5", &[site.probe]).await?)?;
        assert_eq!(network.tie(monitor).await?, automatic(Some(site.device)));
        network.readdress(monitor, &["10.0.0.6"]).await?;
        assert_eq!(network.tie(monitor).await?, automatic(Some(new_switch)));
        assert_eq!(*network.heard.changed.lock(), [monitor]);
        // Other steps at the same address, however it is written: the tie is not touched.
        network.readdress(monitor, &["10.0.0.6:22"]).await?;
        assert_eq!(*network.heard.changed.lock(), [monitor]);
        assert_eq!(network.tie(monitor).await?, automatic(Some(new_switch)));
        assert!(network.feed(monitor).await?.is_empty());
    }
    Ok(())
}

/// With no device at the new address, or more than one its probes cannot tell apart, or two
/// addresses, a monitor is of none.
#[tokio::test]
async fn a_monitor_given_an_address_of_no_one_device_is_of_none() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);
    let alone = network.device(north, "10.0.0.7", "Alone").await?;
    let cases: [(&[&str], &str); 3] = [
        (&["10.0.0.9"], "no device is there"),
        (&["10.0.0.5"], "both sites have one there"),
        (&["10.0.0.7", "10.0.0.9"], "it checks two"),
    ];
    for (hosts, why) in cases {
        let monitor = network
            .monitor("10.0.0.7", &[north.probe, south.probe])
            .await?;
        let monitor = id_of(&monitor)?;
        assert_eq!(network.tie(monitor).await?, automatic(Some(alone)));
        network.readdress(monitor, hosts).await?;
        assert_eq!(network.tie(monitor).await?, automatic(None), "{why}");
    }
    Ok(())
}

/// A tie that somebody made to a device at another address is theirs, and a monitor that an
/// import, a rule or an alert policy made is its device's: neither follows the address. One that
/// somebody made to the device at the address does.
#[tokio::test]
async fn a_tie_that_was_never_the_addresss_stays() -> TestResult {
    const PICKED: &str = r#""networkDeviceId" = $2, "networkDeviceTieSource" = 'Person'"#;
    const MADE_FOR_IT: &str = r#""networkDeviceId" = $2, "autoProvisionedNetworkDeviceId" = $2"#;
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);
    let moved_to = network.device(north, "10.0.0.6", "New switch").await?;
    for (tie, tied_to, afterwards) in [
        (PICKED, south.device, moved_to),
        (MADE_FOR_IT, north.device, north.device),
    ] {
        let monitor = id_of(&network.monitor("10.0.0.5", &[north.probe]).await?)?;
        network.tied(monitor, tie, tied_to).await?;
        network.readdress(monitor, &["10.0.0.6"]).await?;
        assert_eq!(network.tie(monitor).await?.0, Some(afterwards), "{tie}");
    }

    // The device by its second interface, which is no device's address.
    let monitor = id_of(&network.monitor("192.0.2.1", &[north.probe]).await?)?;
    network.tied(monitor, PICKED, north.device).await?;
    network.readdress(monitor, &["10.0.0.6"]).await?;
    let theirs = (Some(north.device), Some("Person".to_string()));
    assert_eq!(network.tie(monitor).await?, theirs);
    Ok(())
}

/// REGRESSION (#21774 #3): A monitor OneUptime made for a network device
/// (`autoProvisionedNetworkDeviceId`) cannot be tied to another device on update or create.
#[tokio::test]
async fn an_auto_provisioned_monitors_network_device_cannot_be_changed() -> TestResult {
    const EXPECTED_ERROR: &str = "An import, an auto import rule or an alert policy made this monitor for its network device, so it is that device's already. Its Network Device cannot be changed.";
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let network = Network::on(pool).await?;
    let (north, south) = (network.site("North").await?, network.site("South").await?);

    // 1. Update refusal: monitor auto-provisioned for north.device cannot be tied to south.device.
    let monitor = id_of(&network.monitor("10.0.0.5", &[north.probe]).await?)?;
    network
        .tied(
            monitor,
            r#""networkDeviceId" = NULL, "networkDeviceTieSource" = NULL, "autoProvisionedNetworkDeviceId" = $2"#,
            north.device,
        )
        .await?;
    let err = network
        .service
        .update_by(
            table("Monitor")?,
            UpdateBy::by_id(
                monitor,
                row(json!({ "networkDeviceId": south.device })),
                InteractionProps::root(),
            ),
        )
        .await
        .err()
        .ok_or("updating networkDeviceId on auto-provisioned monitor must fail")?;
    assert!(
        matches!(&err, ou_db_pg::DbError::BadData(msg) if msg == EXPECTED_ERROR),
        "unexpected error: {err:?}"
    );
    assert_eq!(network.tie(monitor).await?, (None, None));

    // 2. Create refusal: monitor created with both autoProvisionedNetworkDeviceId and networkDeviceId.
    let template = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType")
           VALUES ($1, 1, $2, 'Device Ping', $3, 'Ping')"#,
    )
    .bind(template)
    .bind(network.project)
    .bind(format!("device-ping-{}", template.simple()))
    .execute(&network.pool)
    .await?;
    let create_data = row(json!({
        "projectId": network.project,
        "name": "Dual-device monitor",
        "monitorType": "Ping",
        "monitorTemplateId": template,
        "monitorSteps": ping(&["10.0.0.5"]),
        "autoProvisionedNetworkDeviceId": north.device,
        "networkDeviceId": south.device,
    }));
    let create_props = InteractionProps {
        tenant_id: Some(network.project.to_string()),
        ..InteractionProps::root()
    };
    let create_err = network
        .service
        .create_with(table("Monitor")?, CreateBy::new(create_data, create_props))
        .await
        .err()
        .ok_or("creating monitor with both autoProvisionedNetworkDeviceId and networkDeviceId must fail")?;
    assert!(
        matches!(&create_err, ou_db_pg::DbError::BadData(msg) if msg == EXPECTED_ERROR),
        "unexpected create error: {create_err:?}"
    );
    Ok(())
}
