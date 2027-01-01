//! Imports of discovered hosts (`NetworkDeviceDiscovery:RunDiscoveryImports`,
//! `NetworkDeviceDiscovery:SweepDiscoveryImports`), as Node's `DiscoveryImportRunner` pins them:
//! asked for by a person, run as them host by host with what came of each kept, picked up again
//! where a worker left one, stopped, tried again, and failed with what it made kept.

use crate::support::{deps, keyless, run_job, AnyError, TestResult};
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, CreateBy, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_core::infra_jobs::discovery_imports::SWEEP_DISCOVERY_IMPORTS;
use ou_domain_core::network_alert_policy_engine::MonitorPlanCheck;
use ou_domain_core::network_controller_device_add::{PersonProps, PgPersonProps};
use ou_domain_core::network_import::model::{ImportRow, ImportStatus};
use ou_domain_core::network_import::runner::{
    Finish, ImportError, ImportRunner, RunnerTiming, STOPPED_TOO_OFTEN, WAITED_TOO_LONG,
};
use ou_domain_core::network_import::start::Asker;
use ou_domain_core::network_import::store;
use ou_model_hooks::ModelHookDeps;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The records' service with the hooks the server's has.
fn service(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
    register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
    ou_domain_core::network_sites::register_network_hooks(&mut hooks)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// A project with an owner who imports, a probe, a Ping template, and a finished scan.
pub(crate) struct Fleet {
    pool: PgPool,
    service: PgService,
    plans: MonitorPlanCheck,
    props: InteractionProps,
    pub(crate) project: Uuid,
    user: Uuid,
    team: Uuid,
    pub(crate) probe: Uuid,
    template: Uuid,
    pub(crate) scan: Uuid,
}

async fn insert_id(
    conn: &mut PgConnection,
    sql: &'static str,
    project: Uuid,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(sql).bind(project).fetch_one(conn).await
}

/// The people who asked for imports, as one run of the job reads them: afresh, so that a
/// permission taken away before the run is not served from what an earlier read kept.
fn person_reader(pool: &PgPool) -> PgPersonProps {
    PgPersonProps::new(pool.clone(), &EnvSource::default(), false)
}

pub(crate) async fn fleet(db: &TestPgDatabase, pool: &PgPool) -> Result<Fleet, AnyError> {
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let mut conn = keyless(db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version")
           VALUES ('Retail', 'retail-' || gen_random_uuid(), 1) RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    let user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" ("email", "name", "slug", "version")
           VALUES ('owner-' || gen_random_uuid() || '@example.com', 'Ada', 'ada-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    let team = insert_id(
        &mut conn,
        r#"INSERT INTO "Team" ("version", "projectId", "name", "slug")
           VALUES (1, $1, 'Owners', 'owners-' || gen_random_uuid()) RETURNING "_id""#,
        project,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', false)"#,
    )
    .bind(project)
    .bind(team)
    .execute(&mut conn)
    .await?;
    let probe = insert_id(
        &mut conn,
        r#"INSERT INTO "Probe" ("version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES (1, $1, 'key-' || gen_random_uuid(), 'Store probe', 'probe-' || gen_random_uuid(), '1.0.0', false)
           RETURNING "_id""#,
        project,
    )
    .await?;
    insert_id(
        &mut conn,
        r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational-' || gen_random_uuid(), '#2ab57d', 1, true) RETURNING "_id""#,
        project,
    )
    .await?;
    let template: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorTemplate" ("version", "projectId", "templateName", "slug", "monitorType",
             "monitorName", "monitorSteps")
           VALUES (1, $1, 'Reachable', 'reachable-' || gen_random_uuid(), 'Ping', 'Ping', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": {
                "id": "s1",
                "monitorDestination": { "_type": "Hostname", "value": "device" },
                "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
            } }
        ] }
    }))
    .fetch_one(&mut conn)
    .await?;
    let scan: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("projectId", "probeId", "name", "cidr", "status",
             "startedAt", "completedAt", "snmpConfigs", "discoveredDevices", "version")
           VALUES ($1, $2, 'Store 12', '10.0.0.0/24', 'Completed', now() - interval '10 minutes',
             now() - interval '5 minutes', $3, $4, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(probe)
    .bind(json!([{ "id": "a", "snmpVersion": "V2c", "snmpCommunityString": "public" }]))
    .bind(json!([
        { "ipAddress": "10.0.0.1", "sysName": "core-1", "sysObjectId": "1.3.6.1.4.1.9.1.1", "snmpReachable": true, "snmpConfigId": "a" },
        { "ipAddress": "10.0.0.2", "sysName": "core-1", "snmpReachable": true, "snmpConfigId": "a" },
        { "ipAddress": "10.0.0.3", "snmpReachable": false },
        { "ipAddress": "10.0.0.4", "sysName": "camera", "snmpReachable": true }
    ]))
    .fetch_one(&mut conn)
    .await?;
    let props = person_reader(pool)
        .props(&user.to_string(), project)
        .await?
        .map_err(|refusal| refusal.message().to_string())?;
    Ok(Fleet {
        service: service(pool)?,
        plans: MonitorPlanCheck::off(),
        pool: pool.clone(),
        props,
        project,
        user,
        team,
        probe,
        template,
        scan,
    })
}

impl Fleet {
    pub(crate) fn asker(&self) -> Asker<'_> {
        Asker {
            service: &self.service,
            pool: &self.pool,
            plans: &self.plans,
            project_id: self.project,
            props: &self.props,
        }
    }

    /// A runner reading the person through `person`.
    fn runner<'a>(&'a self, person: &'a PgPersonProps) -> ImportRunner<'a> {
        ImportRunner {
            service: &self.service,
            pool: &self.pool,
            plans: &self.plans,
            person,
            timing: RunnerTiming {
                flush_every: Duration::ZERO,
                read_person_every: Duration::ZERO,
                ..RunnerTiming::default()
            },
        }
    }

    /// What a person asks of the scan's hosts at `addresses`, each given the Ping monitor.
    pub(crate) fn body(&self, addresses: &[&str]) -> Result<Map<String, Value>, AnyError> {
        let body = json!({
            "scanId": self.scan.to_string(),
            "ipAddresses": addresses,
            "settings": {
                "pollingIntervalInMinutes": 10, "alerting": "MonitorTemplate",
                "monitorTemplateId": self.template.to_string()
            }
        });
        Ok(body.as_object().cloned().ok_or("a body is an object")?)
    }

    /// One run of the project's import job, which reads the people who asked afresh.
    pub(crate) async fn run(&self) -> Result<u64, AnyError> {
        let person = person_reader(&self.pool);
        Ok(self
            .runner(&person)
            .run_project(self.project, &JobDeadline::none())
            .await?)
    }

    /// What came of an import, asked for and run.
    pub(crate) async fn imported(&self, body: &Map<String, Value>) -> Result<Value, AnyError> {
        let asked = self.asker().import_scan(body).await;
        let id = asked.map_err(|err| err.message().to_string())?;
        self.run().await?;
        self.view(id).await
    }

    async fn import(&self, id: Uuid) -> Result<ImportRow, AnyError> {
        Ok(store::read_import(&self.pool, id, true)
            .await?
            .ok_or("the import is there")?)
    }

    /// The import as the dialog reads it, every host listed.
    async fn view(&self, id: Uuid) -> Result<Value, AnyError> {
        Ok(self.import(id).await?.view(Some(self.user), true))
    }

    pub(crate) async fn device(&self, hostname: &str) -> Result<Value, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT to_jsonb(d) FROM "NetworkDevice" d
               WHERE "projectId" = $1 AND "hostname" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project)
        .bind(hostname)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn count(&self, table: &str) -> Result<i64, AnyError> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The person's team holds `roles` and nothing else from here on, each for the whole project
    /// or on the label beside it alone.
    async fn hold(
        &mut self,
        conn: &mut PgConnection,
        roles: &[(&str, Option<Uuid>)],
    ) -> Result<(), AnyError> {
        sqlx::query(r#"DELETE FROM "TeamPermission" WHERE "teamId" = $1"#)
            .bind(self.team)
            .execute(&mut *conn)
            .await?;
        for (role, label) in roles {
            sqlx::query(
                r#"WITH held AS (
                     INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission")
                     VALUES (1, $1, $2, $3, false) RETURNING "_id"
                   )
                   INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                   SELECT "_id", $4 FROM held WHERE $4 IS NOT NULL"#,
            )
            .bind(self.project)
            .bind(self.team)
            .bind(*role)
            .bind(*label)
            .execute(&mut *conn)
            .await?;
        }
        self.props = person_reader(&self.pool)
            .props(&self.user.to_string(), self.project)
            .await?
            .map_err(|refusal| refusal.message().to_string())?;
        Ok(())
    }
}

fn outcomes(view: &Value) -> Vec<(String, String, String)> {
    let text = |result: &Value, key: &str| result[key].as_str().unwrap_or_default().to_string();
    view["results"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|result| {
            (
                text(result, "name"),
                text(result, "device"),
                text(result, "monitor"),
            )
        })
        .collect()
}

fn outcome(name: &str, device: &str, monitor: &str) -> (String, String, String) {
    (name.to_string(), device.to_string(), monitor.to_string())
}

#[tokio::test]
async fn an_import_makes_each_hosts_device_and_monitor_as_the_person_who_asked() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let body = fleet.body(&["10.0.0.1", "10.0.0.2", "10.0.0.3"])?;
    let id = fleet
        .asker()
        .import_scan(&body)
        .await
        .map_err(|err| err.message().to_string())?;
    // Asked for, nothing is made yet: the dialog shows what waits.
    let queued = fleet.view(id).await?;
    assert_eq!(queued["status"], json!("Queued"));
    assert_eq!(queued["progress"]["hosts"], json!(3));
    assert_eq!(queued["progress"]["hostsDone"], json!(0));
    assert_eq!(queued["monitorTemplateName"], json!("Reachable"));
    assert_eq!(fleet.count("NetworkDevice").await?, 0);
    let jobs: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "ou_jobs" WHERE "payload" ->> 'jobName' = 'NetworkDeviceDiscovery:RunDiscoveryImports'
             AND "payload" -> 'data' ->> 'projectId' = $1"#,
    )
    .bind(fleet.project.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(jobs, 1);

    assert_eq!(fleet.run().await?, 1);
    let view = fleet.view(id).await?;
    assert_eq!(view["status"], json!("Completed"), "{view}");
    assert_eq!(view["source"], json!("scan"));
    assert_eq!(view["isMine"], json!(true));
    assert_eq!(view["createdByUserName"], json!("Ada"));
    // Two hosts answer to one name: the second goes by it with its address.
    assert_eq!(
        outcomes(&view),
        [
            outcome("core-1", "Created", "Created"),
            outcome("core-1 (10.0.0.2)", "Created", "Created"),
            outcome("10.0.0.3", "Created", "Created"),
        ]
    );
    assert_eq!(
        view["progress"],
        json!({
            "hosts": 3, "hostsDone": 3, "devicesCreated": 3, "devicesAlreadyAdded": 0,
            "devicesFailed": 0, "devicesNotReached": 0, "monitorsRequested": 3, "monitorsCreated": 3,
            "monitorsAlreadyThere": 0, "monitorsFailed": 0, "monitorsSkipped": 0
        })
    );

    let device = fleet.device("10.0.0.1").await?;
    assert_eq!(device["name"], json!("core-1"));
    assert_eq!(device["discoveredName"], json!("core-1"));
    assert_eq!(device["discoveredNameSource"], json!("system-name"));
    assert_eq!(device["probeId"], json!(fleet.probe.to_string()));
    assert_eq!(device["pollingIntervalInMinutes"], json!(10));
    assert_eq!(device["createdByUserId"], json!(fleet.user.to_string()));
    assert_eq!(device["manufacturer"], json!("Cisco"));
    assert_eq!(
        device["discoveredDetails"]["sysName"]["readBy"]["name"],
        json!("Store 12")
    );
    // Its credentials are the scan's, and no plaintext is stored.
    assert_eq!(device["snmpVersion"], json!("V2c"));
    let community = device["snmpCommunityString"].as_str().unwrap_or_default();
    assert!(!community.is_empty() && community != "public");
    // One that answered ping alone has none.
    let ping_only = fleet.device("10.0.0.3").await?;
    assert_eq!(ping_only["snmpCommunityString"], Value::Null);

    // Each has the template's monitor, checking its own address from the scan's probe.
    let monitor = sqlx::query(
        r#"SELECT m."name", m."monitorType", m."createdByUserId",
                  m."monitorSteps" #>> '{value,monitorStepsInstanceArray,0,value,monitorDestination,value}' AS "address",
                  ARRAY(SELECT p."probeId" FROM "MonitorProbe" p
                        WHERE p."monitorId" = m."_id" AND p."deletedAt" IS NULL) AS "probes"
           FROM "Monitor" m JOIN "NetworkDevice" d ON d."_id" = m."autoProvisionedNetworkDeviceId"
           WHERE d."hostname" = '10.0.0.1' AND d."projectId" = $1"#,
    )
    .bind(fleet.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(monitor.try_get::<String, _>("name")?, "core-1 - Ping");
    assert_eq!(monitor.try_get::<String, _>("address")?, "10.0.0.1");
    assert_eq!(
        monitor.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(fleet.user)
    );
    assert_eq!(monitor.try_get::<Vec<Uuid>, _>("probes")?, [fleet.probe]);

    // Imported again, nothing is made twice.
    let again = fleet
        .asker()
        .import_scan(&body)
        .await
        .map_err(|err| err.message().to_string())?;
    fleet.run().await?;
    let view = fleet.view(again).await?;
    assert_eq!(view["progress"]["devicesAlreadyAdded"], json!(3));
    assert_eq!(view["progress"]["monitorsAlreadyThere"], json!(3));
    assert_eq!(
        (
            fleet.count("NetworkDevice").await?,
            fleet.count("Monitor").await?
        ),
        (3, 3)
    );
    Ok(())
}

/// A device is given the credential that the scan holds, one that looks encrypted too: whoever
/// wrote it there reads back what they wrote, and not what it is the ciphertext of.
#[tokio::test]
async fn an_imported_device_keeps_the_scans_credential_as_it_was_written() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let key = fleet.service.encryption_secret();
    let seen = ou_crypto::encrypt("the password of another", key);
    let stored = ou_crypto::encrypt(&seen, key);
    sqlx::query(r#"UPDATE "NetworkDeviceDiscoveryScan" SET "snmpConfigs" = $2 WHERE "_id" = $1"#)
        .bind(fleet.scan)
        .bind(json!([{ "id": "a", "snmpVersion": "V2c", "snmpCommunityString": stored }]))
        .execute(&pool)
        .await?;
    let view = fleet.imported(&fleet.body(&["10.0.0.1"])?).await?;
    assert_eq!(view["progress"]["devicesCreated"], json!(1), "{view}");
    let device = fleet.device("10.0.0.1").await?;
    let id = device["_id"].as_str().ok_or("the device's id")?.parse()?;
    let table = find_table("NetworkDevice").ok_or("NetworkDevice")?;
    let select = Map::from_iter([("snmpCommunityString".to_string(), json!(true))]);
    let root = InteractionProps::root();
    let read = fleet
        .service
        .find_one_by_id(table, id, Some(&select), &root);
    let device = read.await?.ok_or("no device")?;
    assert_eq!(device["snmpCommunityString"], json!(seen));
    Ok(())
}

/// A monitor that somebody made for one device and then gave another's address is the other's
/// (#17192): an import gives the first a monitor of its own, and the second no other.
#[tokio::test]
async fn an_import_finds_the_monitor_that_was_given_a_devices_address() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let hosts = ["10.0.0.1", "10.0.0.2"];
    let mut devices = fleet.body(&hosts)?;
    devices.insert("settings".to_string(), json!({ "alerting": "None" }));
    fleet.imported(&devices).await?;

    let monitors = find_table("Monitor").ok_or("there is a table of monitors")?;
    let pings = |address: &str| {
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
            { "_type": "MonitorStep", "value": {
                "id": "s1",
                "monitorDestination": { "_type": "IP", "value": address },
                "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
            } }
        ] } })
    };
    let monitor = [
        ("projectId", json!(fleet.project)),
        ("name", json!("Core switch")),
        ("monitorType", json!("Ping")),
        ("monitorSteps", pings(hosts[0])),
    ];
    let monitor = PgRow::from_iter(monitor.map(|(column, value)| (column.to_string(), value)));
    let mut create = CreateBy::new(monitor, InteractionProps::root());
    create
        .misc_data_props
        .insert("probes".to_string(), json!([fleet.probe]));
    let made = fleet.service.create_with(monitors, create).await?.record;
    let id = made
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("it has an id")?;
    let steps = PgRow::from_iter([("monitorSteps".to_string(), pings(hosts[1]))]);
    let edit = UpdateBy::by_id(id.parse()?, steps, InteractionProps::root());
    assert_eq!(fleet.service.update_by(monitors, edit).await?, 1);

    let view = fleet.imported(&fleet.body(&hosts)?).await?;
    assert_eq!(
        outcomes(&view),
        [
            outcome("core-1", "AlreadyAdded", "Created"),
            outcome("core-1 (10.0.0.2)", "AlreadyAdded", "AlreadyThere"),
        ]
    );
    assert_eq!(fleet.count("Monitor").await?, 2);
    Ok(())
}

#[tokio::test]
async fn an_import_goes_on_where_it_stopped_hands_over_and_is_stopped_at_its_next_host(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let body = fleet.body(&["10.0.0.1", "10.0.0.2", "10.0.0.3", "10.0.0.4"])?;
    let ask = || async {
        fleet
            .asker()
            .import_scan(&body)
            .await
            .map_err(|err| AnyError::from(err.message().to_string()))
    };
    let id = ask().await?;
    // Out of time after the first host: what came of it is kept, and the next job goes on.
    let looks = std::sync::atomic::AtomicU32::new(0);
    let after_one = || looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0;
    let person = person_reader(&pool);
    assert_eq!(
        fleet.runner(&person).run_import(id, &after_one).await?,
        Finish::Handover
    );
    let view = fleet.view(id).await?;
    assert_eq!(view["status"], json!("Running"));
    assert_eq!(view["progress"]["hostsDone"], json!(1));
    assert_eq!(fleet.count("NetworkDevice").await?, 1);

    // Picked up again, it goes on from the second; a person stops it there.
    store::request_stop(&pool, id).await?;
    assert_eq!(fleet.view(id).await?["isStopRequested"], json!(true));
    assert_eq!(fleet.run().await?, 1);
    let view = fleet.view(id).await?;
    assert_eq!(view["status"], json!("Stopped"));
    assert_eq!(view["progress"]["devicesCreated"], json!(1));
    assert_eq!(view["progress"]["devicesNotReached"], json!(3));
    assert_eq!(
        view["results"][1]["deviceError"],
        json!("The import was stopped.")
    );
    assert_eq!(fleet.count("NetworkDevice").await?, 1);

    // Retry takes the hosts it did not reach, and those alone.
    let earlier = fleet.import(id).await?;
    let retried = fleet
        .asker()
        .retry(&earlier)
        .await
        .map_err(|err| err.message().to_string())?;
    let view = fleet.view(retried).await?;
    assert_eq!(view["retryOfImportId"], json!(id.to_string()));
    assert_eq!(view["progress"]["hosts"], json!(3));
    fleet.run().await?;
    assert_eq!(
        fleet.view(retried).await?["progress"]["devicesCreated"],
        json!(3)
    );
    let nothing_left = fleet.asker().retry(&fleet.import(retried).await?).await;
    assert!(
        matches!(nothing_left, Err(ImportError::BadData(message)) if message.contains("nothing to try again"))
    );

    // One that waits is stopped at once.
    let waiting = ask().await?;
    fleet
        .asker()
        .stop(&fleet.import(waiting).await?)
        .await
        .map_err(|err| err.message().to_string())?;
    assert_eq!(fleet.import(waiting).await?.status, ImportStatus::Stopped);
    assert_eq!(fleet.run().await?, 0);
    Ok(())
}

#[tokio::test]
async fn an_import_is_run_as_what_its_person_may_do_now() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let body = fleet.body(&["10.0.0.1", "10.0.0.3"])?;
    let id = fleet
        .asker()
        .import_scan(&body)
        .await
        .map_err(|err| err.message().to_string())?;
    let mut conn = keyless(&db).await?;
    // They may make devices and no monitors by the time it runs.
    sqlx::query(
        r#"UPDATE "TeamPermission" SET "permission" = 'CreateNetworkDevice' WHERE "teamId" = $1"#,
    )
    .bind(fleet.team)
    .execute(&mut conn)
    .await?;
    fleet.run().await?;
    let view = fleet.view(id).await?;
    assert_eq!(view["status"], json!("Failed"), "{view}");
    assert!(view["error"]
        .as_str()
        .is_some_and(|error| error.contains("may not create monitors")));
    assert_eq!(fleet.count("NetworkDevice").await?, 0);
    // Asked again as they were when they signed in, to be run as they are.
    fleet
        .asker()
        .import_scan(&body)
        .await
        .map_err(|err| err.message().to_string())?;

    // They left the project.
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1"#)
        .bind(fleet.user)
        .execute(&mut conn)
        .await?;
    fleet.run().await?;
    let failed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "error" FROM "NetworkDeviceDiscoveryImport"
           WHERE "projectId" = $1 AND "status" = 'Failed' ORDER BY "createdAt" DESC"#,
    )
    .bind(fleet.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        failed.first().map(String::as_str),
        Some("The person who asked for this import is no longer a member of the project, so it was stopped. What it created is kept.")
    );
    Ok(())
}

/// A scan's hosts are read by more people than its SNMP credentials, which the devices are made
/// with. Whoever may not read those of this very scan is refused, though their role reads other
/// scans': devices made without them would answer nothing.
#[tokio::test]
async fn an_import_is_refused_to_who_may_not_read_the_credentials_of_its_scan() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut fleet = fleet(&db, &pool).await?;
    let mut conn = keyless(&db).await?;
    let label = insert_id(
        &mut conn,
        r#"INSERT INTO "Label" ("version", "projectId", "name", "slug", "color")
           VALUES (1, $1, 'Stores', 'stores-' || gen_random_uuid(), '#2ab57d') RETURNING "_id""#,
        fleet.project,
    )
    .await?;
    let body_of = |address: &str| -> Result<Map<String, Value>, AnyError> {
        let mut body = fleet.body(&[address])?;
        body.insert("settings".to_string(), json!({ "alerting": "None" }));
        Ok(body)
    };
    let (first, second, third) = (
        body_of("10.0.0.1")?,
        body_of("10.0.0.2")?,
        body_of("10.0.0.4")?,
    );
    let community = |device: &Value| device["snmpCommunityString"].as_str().map(str::len);
    // Asked for by somebody who may read them, and not run yet.
    let waiting = fleet
        .asker()
        .import_scan(&first)
        .await
        .map_err(|err| err.message().to_string())?;

    // No role that reads them; then one on a label that the scan's probe does not carry.
    let (reads, creates) = (("Viewer", None), ("CreateNetworkDevice", None));
    fleet.hold(&mut conn, &[reads, creates]).await?;
    let refused = fleet.asker().import_scan(&first).await;
    let why = match &refused {
        Err(ImportError::NotAuthorized(why)) => why.clone(),
        other => return Err(format!("they were not refused: {other:?}").into()),
    };
    assert!(why.contains("SNMP credentials"), "{why}");
    let on_the_label = [reads, creates, ("NetworkMember", Some(label))];
    fleet.hold(&mut conn, &on_the_label).await?;
    assert_eq!(fleet.asker().import_scan(&first).await, refused);
    let named = fleet.asker().read_scan_hosts(&first).await;
    assert_eq!(named.err(), refused.clone().err());
    // What waited is run by what they may read now, and trying it again is refused too.
    fleet.run().await?;
    let view = fleet.view(waiting).await?;
    assert_eq!(view["status"], json!("Failed"), "{view}");
    assert_eq!(view["error"], json!(why));
    assert_eq!(fleet.count("NetworkDevice").await?, 0);
    let earlier = fleet.import(waiting).await?;
    assert_eq!(fleet.asker().retry(&earlier).await, refused);

    // The probe carries the label: the scan's credentials are theirs to read.
    sqlx::query(r#"INSERT INTO "ProbeLabel" ("probeId", "labelId") VALUES ($1, $2)"#)
        .bind(fleet.probe)
        .bind(label)
        .execute(&mut conn)
        .await?;
    fleet.imported(&first).await?;
    assert!(community(&fleet.device("10.0.0.1").await?) > Some(0));
    // So they are with the role for the whole project, label or not. A scan that has none to read
    // is imported from as ever.
    sqlx::query(r#"DELETE FROM "ProbeLabel" WHERE "probeId" = $1"#)
        .bind(fleet.probe)
        .execute(&mut conn)
        .await?;
    let in_the_project = [reads, creates, ("NetworkMember", None)];
    fleet.hold(&mut conn, &in_the_project).await?;
    fleet.imported(&second).await?;
    assert!(community(&fleet.device("10.0.0.2").await?) > Some(0));
    sqlx::query(r#"UPDATE "NetworkDeviceDiscoveryScan" SET "snmpConfigs" = NULL WHERE "_id" = $1"#)
        .bind(fleet.scan)
        .execute(&mut conn)
        .await?;
    fleet.imported(&third).await?;
    let camera = fleet.device("10.0.0.4").await?;
    assert_eq!(camera["snmpVersion"], json!("V2c"));
    assert_eq!(community(&camera), None);
    Ok(())
}

#[tokio::test]
async fn discovered_devices_are_imported_by_their_rules_names_and_devices_given_monitors(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, &pool).await?;
    let mut conn = keyless(&db).await?;
    let site: Uuid = insert_id(
        &mut conn,
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "name", "slug", "code", "nextRollupDueAt")
           VALUES (1, $1, 'Unit 1216', 'unit-' || gen_random_uuid(), '1216', now()) RETURNING "_id""#,
        fleet.project,
    )
    .await?;
    let switch: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" ("version", "projectId", "name", "slug", "hostname", "probeId", "siteId")
           VALUES (1, $1, 'UN1216-01', 'switch-' || gen_random_uuid(), '10.0.9.1', $2, $3) RETURNING "_id""#,
    )
    .bind(fleet.project)
    .bind(fleet.probe)
    .bind(site)
    .fetch_one(&mut conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceNamingRule" ("version", "projectId", "name", "isEnabled", "priority", "namePattern")
           VALUES (1, $1, 'Units', true, 1, 'UN{site.code}-{nn}')"#,
    )
    .bind(fleet.project)
    .execute(&mut conn)
    .await?;
    let mut endpoints = Vec::new();
    for (mac, ip) in [
        ("aa:bb:cc:00:00:01", Some("10.0.0.21")),
        ("aa:bb:cc:00:00:02", Some("10.0.0.22")),
        ("aa:bb:cc:00:00:03", None),
    ] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "NetworkEndpoint" ("version", "projectId", "macAddress", "ipAddress", "vendor",
                 "siteId", "attachedNetworkDeviceId", "lastSeenAt")
               VALUES (1, $1, $2, $3, 'Zebra', $4, $5, now()) RETURNING "_id""#,
        )
        .bind(fleet.project)
        .bind(mac)
        .bind(ip)
        .bind(site)
        .bind(switch)
        .fetch_one(&mut conn)
        .await?;
        endpoints.push(id.to_string());
    }
    let body = json!({ "endpointIds": endpoints, "settings": { "applyVendorTemplates": false } });
    let id = fleet
        .asker()
        .import_endpoints(body.as_object().ok_or("a body")?)
        .await
        .map_err(|err| err.message().to_string())?;
    fleet.run().await?;
    let view = fleet.view(id).await?;
    assert_eq!(view["source"], json!("discoveredDevices"));
    // The lowest numbers no device has, in the list's order; no address, no device.
    assert_eq!(
        outcomes(&view),
        [
            outcome("UN1216-02", "Created", "NotRequested"),
            outcome("UN1216-03", "Created", "NotRequested"),
        ]
    );
    let device = fleet.device("10.0.0.21").await?;
    for (column, value) in [
        ("ruleAssignedName", json!("UN1216-02")),
        ("discoveredName", json!("10.0.0.21")),
        ("discoveredNameSource", json!("address")),
        ("macAddress", json!("aa:bb:cc:00:00:01")),
        ("isMacAddressLearned", json!(true)),
        ("siteId", json!(site.to_string())),
        ("probeId", json!(fleet.probe.to_string())),
        ("manufacturer", json!("Zebra")),
    ] {
        assert_eq!(device[column], value, "{column}");
    }

    // Devices already there are given the template's monitor; one that is gone is not.
    let ids = [
        switch.to_string(),
        device["_id"].as_str().unwrap_or_default().to_string(),
    ];
    let body = json!({ "deviceIds": ids, "monitorTemplateId": fleet.template.to_string() });
    let id = fleet
        .asker()
        .monitor_devices(body.as_object().ok_or("a body")?)
        .await
        .map_err(|err| err.message().to_string())?;
    sqlx::query(r#"UPDATE "NetworkDevice" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(switch)
        .execute(&mut conn)
        .await?;
    fleet.run().await?;
    let view = fleet.view(id).await?;
    assert_eq!(view["source"], json!("devices"));
    assert_eq!(
        outcomes(&view),
        [
            outcome("UN1216-01", "AlreadyAdded", "Skipped"),
            outcome("UN1216-02", "AlreadyAdded", "Created"),
        ]
    );
    Ok(())
}

/// An import of `project`, `status`, picked up `resumes` times, created and written minutes
/// ago, the first of its two hosts done.
async fn insert_import(
    conn: &mut PgConnection,
    project: Uuid,
    status: &str,
    resumes: i32,
    created_minutes_ago: i32,
    updated_minutes_ago: i32,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDeviceDiscoveryImport" ("projectId", "status", "settings", "hosts",
             "results", "progress", "resumeCount", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, '{"alerting": "None"}'::jsonb,
             '[{"ipAddress": "10.0.0.1"}, {"ipAddress": "10.0.0.2"}]'::jsonb,
             '[{"ipAddress": "10.0.0.1", "name": "core-1", "isPingOnly": false, "device": "Created", "monitor": "NotRequested"},
               {"ipAddress": "10.0.0.2", "name": "core-2", "isPingOnly": false, "device": "Pending", "monitor": "NotRequested"}]'::jsonb,
             '{}'::jsonb, $3, 1, now() - make_interval(mins => $4::int), now() - make_interval(mins => $5::int))
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(status)
    .bind(resumes)
    .bind(created_minutes_ago)
    .bind(updated_minutes_ago)
    .fetch_one(conn)
    .await
}

#[tokio::test]
async fn a_stalled_import_is_picked_up_again_a_few_times_then_failed_with_what_it_made(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let mut conn = keyless(&db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version")
           VALUES ('Network', 'network-' || gen_random_uuid(), 1) RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    // Its worker died ten minutes ago.
    let stalled = insert_import(&mut conn, project, "Running", 0, 15, 10).await?;
    // Still writing: a live import is left alone.
    let live = insert_import(&mut conn, project, "Running", 0, 15, 1).await?;
    // Picked up three times already, and stalled again.
    let doomed = insert_import(&mut conn, project, "Running", 3, 60, 10).await?;
    // Never started, for seven hours; and for ten minutes.
    let forgotten = insert_import(&mut conn, project, "Queued", 0, 7 * 60, 7 * 60).await?;
    let waiting = insert_import(&mut conn, project, "Queued", 0, 10, 10).await?;
    run_job(&deps(&pool), SWEEP_DISCOVERY_IMPORTS).await??;

    let row = |id: Uuid| {
        let pool = pool.clone();
        async move {
            let import = store::read_import(&pool, id, false)
                .await?
                .ok_or("the import is there")?;
            Ok::<_, AnyError>((
                import.status,
                import.resume_count,
                import.error.clone(),
                import.view(None, true),
            ))
        }
    };
    // It stays under way: its job goes on from the host it did not get to.
    let (status, resumes, error, view) = row(stalled).await?;
    assert_eq!((status, resumes, error), (ImportStatus::Running, 1, None));
    assert_eq!(view["progress"]["hostsDone"], json!(1));
    let (status, resumes, ..) = row(live).await?;
    assert_eq!((status, resumes), (ImportStatus::Running, 0));
    let (status, _, error, view) = row(doomed).await?;
    assert_eq!(
        (status, error.as_deref()),
        (ImportStatus::Failed, Some(STOPPED_TOO_OFTEN))
    );
    assert_eq!(view["progress"]["devicesCreated"], json!(1));
    assert_eq!(view["progress"]["devicesNotReached"], json!(1));
    let (status, _, error, _) = row(forgotten).await?;
    assert_eq!(
        (status, error.as_deref()),
        (ImportStatus::Failed, Some(WAITED_TOO_LONG))
    );
    assert_eq!(row(waiting).await?.0, ImportStatus::Queued);
    let queued: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "ou_jobs" WHERE "payload" ->> 'jobName' = 'NetworkDeviceDiscovery:RunDiscoveryImports'
             AND "payload" -> 'data' ->> 'projectId' = $1"#,
    )
    .bind(project.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!(queued, 1, "one job for the project");
    // The one under way goes before those that wait.
    assert_eq!(store::next_import(&pool, project).await?, Some(stalled));
    Ok(())
}
