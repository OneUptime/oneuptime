//! Changes of many monitors at once: an auto import rule's are moved to another monitor
//! template, or a template's are unlinked to delete it. They are asked for and read through the
//! routes that the Dashboard calls and run by the job, on PostgreSQL with the hooks the server
//! has.

use super::leaving_a_project_pg::{Person, Scene, Server, TestResult, SECRET};
use super::openstack_status_pages_pg::{can_make_monitors, every_hook, service_with};
use axum::http::{Method, StatusCode};
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PermissionRefreshRelay, PgService};
use ou_domain_core::monitors_probes::{
    AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE, DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE,
    TEMPLATE_CHANGE_NOT_FOUND_MESSAGE,
};
use ou_domain_core::network_alert_policy_engine::MonitorPlanCheck;
use ou_domain_core::network_import::auto_import::AutoImporter;
use ou_domain_core::network_import::rule_monitors::RuleMonitors;
use ou_domain_core::network_rules::{
    register_network_rule_hooks, TEMPLATE_USED_BY_ALERT_POLICY_MESSAGE,
};
use ou_testkit::or_skip;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{register_executors, ExecutorDeps};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

const MOVE_JOB: &str = "MonitorTemplate:RunTemplateChanges";

/// A project whose rule "Cameras" gives the devices at 10.0.2.0/24 a monitor made from
/// "Device Health", and that has a template "Camera Health" as well.
pub(super) struct Acme {
    pub(super) scene: Scene,
    service: Arc<PgService>,
    pub(super) owner: Person,
    probe: Uuid,
    device_health: Uuid,
    camera_health: Uuid,
    pub(super) cameras: Uuid,
}

impl Acme {
    pub(super) async fn start(pool: PgPool) -> TestResult<Self> {
        let mut hooks = every_hook(&pool, SECRET)?;
        register_network_rule_hooks(&mut hooks)?;
        let service = service_with(&pool, SECRET, hooks);
        let server = Server {
            records: Some((Arc::clone(&service), PermissionRefreshRelay::new())),
            ..Server::default()
        };
        let scene = Scene::start_on(pool, server).await?;
        can_make_monitors(&scene.pool, scene.project).await?;
        let owners = scene.team("ProjectOwner").await?;
        let (owner, _) = scene.person(false, &[owners]).await?;
        let probe = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key",
                   "probeVersion")
               VALUES ($1, 1, $2, 'Store Probe', 'store-probe', $1::text, '1.0.0')"#,
        )
        .bind(probe)
        .bind(scene.project)
        .execute(&scene.pool)
        .await?;
        let mut acme = Self {
            scene,
            service,
            owner,
            probe,
            device_health: Uuid::nil(),
            camera_health: Uuid::nil(),
            cameras: Uuid::nil(),
        };
        acme.device_health = acme
            .template("Device Health", "SNMP Device Is Online")
            .await?;
        acme.camera_health = acme
            .template("Camera Health", "Device Is Reachable (ICMP)")
            .await?;
        acme.cameras = acme
            .rule("Cameras", "10.0.2.0/24", Some(acme.device_health))
            .await?;
        Ok(acme)
    }

    /// A template for the monitors of devices, with one criteria: that this is not so.
    async fn template(&self, name: &str, check_on: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let criteria = json!({
            "id": Uuid::new_v4(),
            "name": "Down",
            "description": "",
            "filterCondition": "All",
            "filters": [{ "checkOn": check_on, "filterType": "False" }],
            "incidents": [],
            "alerts": [],
            "changeMonitorStatus": false,
            "createIncidents": false,
            "createAlerts": false,
        });
        let step = json!({
            "id": Uuid::new_v4(),
            "networkDeviceMonitor": { "networkDeviceId": "" },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [
                    { "_type": "MonitorCriteriaInstance", "value": criteria },
                ],
            } },
        });
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug",
                   "monitorType", "monitoringInterval", "monitorSteps")
               VALUES ($1, 1, $2, $3, $1::text, 'Network Device', '* * * * *', $4)"#,
        )
        .bind(id)
        .bind(self.scene.project)
        .bind(name)
        .bind(json!({ "_type": "MonitorSteps", "value": {
            "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
        } }))
        .execute(&self.scene.pool)
        .await?;
        Ok(id)
    }

    /// A rule that imports the devices at `addresses` and gives them a monitor of `template`,
    /// or that vetoes them when it has none.
    async fn rule(&self, name: &str, addresses: &str, template: Option<Uuid>) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule" ("_id", "version", "projectId", "name",
                   "isEnabled", "isExclusion", "includePingOnlyHosts", "ipMatchTarget",
                   "monitorTemplateId")
               VALUES ($1, 1, $2, $3, TRUE, $4, FALSE, $5, $6)"#,
        )
        .bind(id)
        .bind(self.scene.project)
        .bind(name)
        .bind(template.is_none())
        .bind(addresses)
        .bind(template)
        .execute(&self.scene.pool)
        .await?;
        Ok(id)
    }

    /// A scan finds devices at these addresses, and the project's rules import them.
    async fn finds(&self, addresses: &[&str]) -> TestResult {
        let scan = Uuid::new_v4();
        let hosts: Vec<Value> = addresses
            .iter()
            .map(|address| {
                json!({
                    "ipAddress": address,
                    "sysName": format!("device-{address}"),
                    "snmpReachable": true,
                    "pingReachable": true,
                })
            })
            .collect();
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "version", "projectId", "probeId",
                   "cidr", "status", "completedAt", "discoveredDevices")
               VALUES ($1, 1, $2, $3, '10.0.0.0/16', 'Completed', NOW(), $4)"#,
        )
        .bind(scan)
        .bind(self.scene.project)
        .bind(self.probe)
        .bind(json!(hosts))
        .execute(&self.scene.pool)
        .await?;
        let plans = MonitorPlanCheck::off();
        let importer = AutoImporter {
            service: &self.service,
            pool: &self.scene.pool,
            plans: &plans,
        };
        let imported = importer
            .process_scan(scan, &mut HashMap::new(), Utc::now())
            .await?
            .ok_or("nothing was imported")?;
        assert_eq!(imported.device_failure_reasons, [""; 0]);
        assert_eq!(imported.monitor_failure_reasons, [""; 0]);
        Ok(())
    }

    /// Somebody gives the rule "Camera Health" in its form and has its monitors moved: the
    /// change that is queued.
    async fn asks_to_move(&self, who: &Person) -> TestResult<String> {
        self.starts(
            who,
            json!({
                "monitorTemplateId": self.camera_health,
                "autoImportRuleId": self.cameras,
                "settings": { "kind": "link", "applyTemplateSettings": true },
            }),
        )
        .await
    }

    /// Somebody unlinks the monitors of "Device Health" to delete it.
    async fn asks_to_delete_the_template(&self, who: &Person) -> TestResult<String> {
        self.starts(
            who,
            json!({
                "monitorTemplateId": self.device_health,
                "allLinkedToTemplate": true,
                "settings": { "kind": "unlink", "deleteTemplateWhenDone": true },
            }),
        )
        .await
    }

    pub(super) async fn starts(&self, who: &Person, asked: Value) -> TestResult<String> {
        let uri = "/api/monitor-template-change/start";
        let (status, answer) = self.scene.ask(who, Method::POST, uri, Some(asked)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer["change"]["id"]
            .as_str()
            .ok_or("no change")?
            .to_string())
    }

    /// The job runs the change to its end, and whoever asked for it reads what came of it.
    pub(super) async fn runs(&self, who: &Person, change: &str) -> TestResult<Value> {
        let change = self.runs_and_shows(who, change).await?;
        assert_eq!(change["status"], "Completed", "{change}");
        Ok(change)
    }

    /// The job runs the change, and `who` reads what came of it.
    async fn runs_and_shows(&self, who: &Person, change: &str) -> TestResult<Value> {
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(self.scene.pool.clone(), Arc::clone(&self.service), cache)
            .with_auto_import_rules(Arc::new(RuleMonitors::new(self.scene.pool.clone())));
        let mut jobs = DomainExecutorRegistry::ported_only();
        register_executors(&mut jobs, &deps);
        let job = find_job_spec(MOVE_JOB, false).ok_or("no such job")?;
        let payload = json!({ "jobName": MOVE_JOB, "data": {
            "projectId": self.scene.project,
            "monitorTemplateChangeId": change,
        } });
        let run = WorkerJobContext::new(job.name, job.queue, payload, JobDeadline::none());
        jobs.resolve(job)
            .execute(job, &run)
            .await
            .map_err(|error| format!("{error:?}"))?;
        let uri = format!("/api/monitor-template-change/change/{change}");
        let (status, answer) = self.scene.ask(who, Method::GET, &uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer["change"].clone())
    }

    /// The devices whose monitors are linked to `template`, and those whose monitors check
    /// what it checks: a device by its address.
    async fn devices_on(&self, template: Uuid) -> TestResult<(Vec<String>, Vec<String>)> {
        const CHECKED: &str = r#"#>'{value,monitorStepsInstanceArray,0,value,monitorCriteria,value,monitorCriteriaInstanceArray,0,value,filters}'"#;
        let devices_whose = |condition: String| {
            sqlx::AssertSqlSafe(format!(
                r#"SELECT d."hostname" FROM "Monitor" m
                   JOIN "NetworkDevice" d ON d."_id" = m."autoProvisionedNetworkDeviceId"
                   JOIN "MonitorTemplate" t ON t."_id" = $1
                   WHERE {condition} ORDER BY d."hostname""#
            ))
        };
        let linked = devices_whose(r#"m."monitorTemplateId" = t."_id""#.to_string());
        let alike = devices_whose(format!(
            r#"m."monitorSteps"{CHECKED} = t."monitorSteps"{CHECKED}"#
        ));
        Ok((
            sqlx::query_scalar(linked)
                .bind(template)
                .fetch_all(&self.scene.pool)
                .await?,
            sqlx::query_scalar(alike)
                .bind(template)
                .fetch_all(&self.scene.pool)
                .await?,
        ))
    }

    /// The rule gets this template, or none, without its monitors.
    async fn gives_the_rule(&self, template: Option<Uuid>) -> TestResult {
        sqlx::query(
            r#"UPDATE "NetworkDeviceAutoImportRule" SET "monitorTemplateId" = $1 WHERE "_id" = $2"#,
        )
        .bind(template)
        .bind(self.cameras)
        .execute(&self.scene.pool)
        .await?;
        Ok(())
    }

    /// The monitor that the device at `address` has from `template`, called `name` from now on.
    async fn calls_the_monitor(
        &self,
        name: &str,
        (address, template): (&str, Uuid),
    ) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"UPDATE "Monitor" m SET "name" = $1 FROM "NetworkDevice" d
               WHERE d."_id" = m."autoProvisionedNetworkDeviceId" AND d."hostname" = $2
                 AND m."monitorTemplateId" = $3
               RETURNING m."_id""#,
        )
        .bind(name)
        .bind(address)
        .bind(template)
        .fetch_one(&self.scene.pool)
        .await?)
    }

    async fn is_there(&self, template: Uuid) -> TestResult<bool> {
        Ok(sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "MonitorTemplate" WHERE "_id" = $1)"#,
        )
        .bind(template)
        .fetch_one(&self.scene.pool)
        .await?)
    }

    async fn template_of_the_rule(&self) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"SELECT "monitorTemplateId" FROM "NetworkDeviceAutoImportRule" WHERE "_id" = $1"#,
        )
        .bind(self.cameras)
        .fetch_one(&self.scene.pool)
        .await?)
    }

    /// A label of the project.
    pub(super) async fn label(&self) -> TestResult<Uuid> {
        let label = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, 'Mine', 'mine', '#3b82f6')"#,
        )
        .bind(label)
        .bind(self.scene.project)
        .execute(&self.scene.pool)
        .await?;
        Ok(label)
    }

    /// A label of the project, which "Device Health" carries.
    async fn label_of_device_health(&self) -> TestResult<Uuid> {
        let label = self.label().await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(self.device_health)
        .bind(label)
        .execute(&self.scene.pool)
        .await?;
        Ok(label)
    }

    /// A team that holds `permission` for what carries `label`.
    pub(super) async fn team_for(&self, label: Uuid, permission: &str) -> TestResult<Uuid> {
        let team = self.scene.team(permission).await?;
        sqlx::query(
            r#"WITH "held" AS (
                   UPDATE "TeamPermission" SET "scope" = 'Labels' WHERE "teamId" = $1
                   RETURNING "_id"
               )
               INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
               SELECT "_id", $2 FROM "held""#,
        )
        .bind(team)
        .bind(label)
        .execute(&self.scene.pool)
        .await?;
        Ok(team)
    }

    /// Somebody who may edit the rules, and who works with the monitors and templates that carry
    /// their label: the monitor of the device at `address`, and "Device Health".
    async fn somebody_for_the_monitor_of(&self, address: &str) -> TestResult<Person> {
        let label = self.label_of_device_health().await?;
        let labelled = sqlx::query(
            r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId")
               SELECT m."_id", $1 FROM "Monitor" m
               JOIN "NetworkDevice" d ON d."_id" = m."autoProvisionedNetworkDeviceId"
               WHERE d."hostname" = $2"#,
        )
        .bind(label)
        .bind(address)
        .execute(&self.scene.pool)
        .await?;
        assert_eq!(labelled.rows_affected(), 1);

        let mut teams = Vec::new();
        for held in [
            "ReadNetworkDeviceAutoImportRule",
            "EditNetworkDeviceAutoImportRule",
            "ReadMonitorTemplate",
        ] {
            teams.push(self.scene.team(held).await?);
        }
        for held in [
            "ReadProjectMonitor",
            "EditProjectMonitor",
            "DeleteMonitorTemplate",
        ] {
            teams.push(self.team_for(label, held).await?);
        }
        Ok(self.scene.person(false, &teams).await?.0)
    }
}

/// The lines of a change about monitors that it did not move.
pub(super) fn not_moved(change: &Value) -> Vec<Value> {
    let mut lines = change["lines"].as_array().cloned().unwrap_or_default();
    lines.retain(|line| line["outcome"] != "changed");
    lines
}

/// Why a monitor stays on its template when its device has another one of the new template, which
/// is named to whoever may read it.
fn device_has_one_already(name: Option<&str>) -> String {
    let named = name.map(|name| format!(": {name}")).unwrap_or_default();
    format!(
        "The device this monitor was made for already has a monitor linked to this template{named}. \
         Delete one of the two, or link this one to another template."
    )
}

/// What a change says became of its rule.
fn said_of_the_rule(change: &Value) -> Value {
    said(
        change,
        [
            "isAutoImportRulePointed",
            "autoImportRuleMonitorsLeftCount",
            "autoImportRuleError",
        ],
    )
}

/// What a change says became of a template that was to be deleted.
fn said_of_the_template(change: &Value) -> Value {
    said(
        change,
        [
            "isTemplateDeleted",
            "templateStillLinkedCount",
            "templateDeleteError",
        ],
    )
}

fn said(change: &Value, keys: [&str; 3]) -> Value {
    keys.into_iter()
        .filter_map(|key| Some((key.to_string(), change.get(key)?.clone())))
        .collect()
}

#[tokio::test]
async fn a_moved_rule_uses_the_template_and_the_change_says_so() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1", "10.0.2.2"]).await?;

    let change = acme.asks_to_move(&acme.owner).await?;
    let change = acme.runs(&acme.owner, &change).await?;
    assert_eq!(change["progress"]["changed"], 2, "{change}");
    assert_eq!(
        said_of_the_rule(&change),
        json!({ "isAutoImportRulePointed": true })
    );
    assert_eq!(acme.template_of_the_rule().await?, acme.camera_health);
    Ok(())
}

#[tokio::test]
async fn a_change_says_how_many_monitors_keep_the_rule_on_its_old_template() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1", "10.0.2.2"]).await?;
    let somebody = acme.somebody_for_the_monitor_of("10.0.2.1").await?;

    let change = acme.asks_to_move(&somebody).await?;
    let change = acme.runs(&somebody, &change).await?;
    assert_eq!(change["progress"]["total"], 1, "{change}");
    assert_eq!(change["progress"]["changed"], 1, "{change}");
    assert_eq!(
        said_of_the_rule(&change),
        json!({ "isAutoImportRulePointed": false, "autoImportRuleMonitorsLeftCount": 1 })
    );
    assert_eq!(acme.template_of_the_rule().await?, acme.device_health);
    Ok(())
}

#[tokio::test]
async fn a_change_says_why_its_rule_could_not_get_the_template() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1"]).await?;

    let change = acme.asks_to_move(&acme.owner).await?;
    // Before the monitors are moved, somebody gives the template to an alert policy.
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "version", "projectId", "name", "isEnabled",
               "monitorTemplateId", "scope")
           VALUES ($1, 1, $2, 'Every Camera', TRUE, $3, '{}')"#,
    )
    .bind(Uuid::new_v4())
    .bind(acme.scene.project)
    .bind(acme.camera_health)
    .execute(&acme.scene.pool)
    .await?;
    let change = acme.runs(&acme.owner, &change).await?;
    assert_eq!(change["progress"]["changed"], 1, "{change}");
    assert_eq!(
        said_of_the_rule(&change),
        json!({
            "isAutoImportRulePointed": false,
            "autoImportRuleError": TEMPLATE_USED_BY_ALERT_POLICY_MESSAGE,
        })
    );
    assert_eq!(acme.template_of_the_rule().await?, acme.device_health);
    Ok(())
}

/// Every monitor below was made for a device from the template that the rule uses, or is linked
/// to it. Only the first two are the rule's own.
#[tokio::test]
async fn a_move_takes_along_the_monitors_of_the_rule_s_own_devices_alone() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let pool = &acme.scene.pool;
    let own = ["10.0.2.1", "10.0.2.2"];
    let vetoed = "10.0.2.9";
    let of_another_template = "10.0.2.5";
    acme.finds(&[own[0], own[1], vetoed, of_another_template])
        .await?;
    acme.rule("No Spare Cameras", vetoed, None).await?;
    let another = acme
        .template("Interfaces", "SNMP Walk Is Succeeding")
        .await?;
    sqlx::query(
        r#"UPDATE "Monitor" m SET "createdFromMonitorTemplateId" = $1 FROM "NetworkDevice" d
           WHERE d."_id" = m."autoProvisionedNetworkDeviceId" AND d."hostname" = $2"#,
    )
    .bind(another)
    .bind(of_another_template)
    .execute(pool)
    .await?;
    let of_another_rule = "10.0.1.1";
    acme.rule("Switches", "10.0.1.0/24", Some(acme.device_health))
        .await?;
    acme.finds(&[of_another_rule]).await?;
    // The scan that found this one was deleted since.
    let not_found_any_more = "10.0.2.7";
    acme.finds(&[not_found_any_more]).await?;
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryScan" SET "deletedAt" = NOW()
           WHERE "discoveredDevices"::text LIKE '%' || $1 || '"%'"#,
    )
    .bind(not_found_any_more)
    .execute(pool)
    .await?;
    let others = [
        of_another_rule,
        of_another_template,
        not_found_any_more,
        vetoed,
    ]
    .map(str::to_string)
    .to_vec();

    let uri = format!(
        "/api/monitor-template-change/auto-import-rule/{}/monitors",
        acme.cameras
    );
    let (status, form) = acme.scene.ask(&acme.owner, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{form}");

    let change = acme.asks_to_move(&acme.owner).await?;
    let change = acme.runs(&acme.owner, &change).await?;
    let own = own.map(str::to_string).to_vec();
    assert_eq!(
        acme.devices_on(acme.camera_health).await?,
        (own.clone(), own)
    );
    assert_eq!(
        acme.devices_on(acme.device_health).await?,
        (others.clone(), others)
    );
    // The number in the rule's form was that of the monitors that moved.
    assert_eq!(form["count"], 2, "{form}");
    assert_eq!(
        said_of_the_rule(&change),
        json!({ "isAutoImportRulePointed": true })
    );
    Ok(())
}

/// A rule is read by its template: a role limited to a label asks about those of the templates
/// that carry it.
#[tokio::test]
async fn the_monitors_of_a_rule_are_told_to_who_reads_the_rule() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let doors = acme
        .rule("Doors", "10.0.3.0/24", Some(acme.camera_health))
        .await?;
    let label = acme.label_of_device_health().await?;
    let rules = acme.team_for(label, "ReadNetworkDeviceAutoImportRule");
    let teams = [rules.await?, acme.scene.team("ReadProjectMonitor").await?];
    let (somebody, _) = acme.scene.person(false, &teams).await?;
    for (who, rule, is_read) in [
        (&acme.owner, acme.cameras, true),
        (&acme.owner, doors, true),
        (&somebody, acme.cameras, true),
        (&somebody, doors, false),
    ] {
        let uri = format!("/api/monitor-template-change/auto-import-rule/{rule}/monitors");
        let (status, form) = acme.scene.ask(who, Method::GET, &uri, None).await?;
        let (expected, count, message) = if is_read {
            (StatusCode::OK, json!(0), Value::Null)
        } else {
            let refusal = json!(AUTO_IMPORT_RULE_NOT_FOUND_MESSAGE);
            (StatusCode::BAD_REQUEST, Value::Null, refusal)
        };
        assert_eq!(status, expected, "{form}");
        assert_eq!((&form["count"], &form["message"]), (&count, &message));
    }
    Ok(())
}

/// Whoever stops a change is answered as whoever reads it: with the lines of the monitors that
/// they may read. A change of a template that they may not read is not there for them.
#[tokio::test]
async fn a_stopped_change_is_told_as_it_is_read() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1", "10.0.2.2"]).await?;
    acme.gives_the_rule(None).await?;
    let somebody = acme.somebody_for_the_monitor_of("10.0.2.1").await?;
    let monitors = [
        acme.scene.team("ReadProjectMonitor").await?,
        acme.scene.team("EditProjectMonitor").await?,
    ];
    let (of_the_monitors, _) = acme.scene.person(false, &monitors).await?;
    let change = acme.asks_to_delete_the_template(&acme.owner).await?;
    let read = format!("/api/monitor-template-change/change/{change}");
    let stop = format!("{read}/stop");

    let stopped = acme.scene.ask(&of_the_monitors, Method::POST, &stop, None);
    let (status, answer) = stopped.await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["message"], TEMPLATE_CHANGE_NOT_FOUND_MESSAGE);
    let (_, answer) = acme
        .scene
        .ask(&acme.owner, Method::GET, &read, None)
        .await?;
    assert_eq!(answer["change"]["status"], "Queued", "{answer}");

    let stopped = acme.scene.ask(&somebody, Method::POST, &stop, None);
    let (status, told) = stopped.await?;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(told["change"]["status"], "Stopped", "{told}");
    let lines = |answer: &Value| answer["change"]["lines"].as_array().map(Vec::len);
    assert_eq!(lines(&told), Some(1), "{told}");
    let (_, read_by_them) = acme.scene.ask(&somebody, Method::GET, &read, None).await?;
    assert_eq!(told["change"]["lines"], read_by_them["change"]["lines"]);
    let (_, answer) = acme
        .scene
        .ask(&acme.owner, Method::GET, &read, None)
        .await?;
    assert_eq!(lines(&answer), Some(2), "{answer}");
    Ok(())
}

/// Somebody who is blocked keeps their teams, and what they asked for before does not go on: the
/// monitors stay as they are, and the change says why.
#[tokio::test]
async fn a_change_that_waits_ends_when_whoever_asked_for_it_is_blocked() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1", "10.0.2.2"]).await?;
    let admins = acme.scene.team("ProjectAdmin").await?;
    let (somebody, _) = acme.scene.person(false, &[admins]).await?;

    let change = acme.asks_to_move(&somebody).await?;
    sqlx::query(r#"UPDATE "User" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(somebody.id)
        .execute(&acme.scene.pool)
        .await?;
    let change = acme.runs_and_shows(&acme.owner, &change).await?;
    assert_eq!(change["status"], "Failed", "{change}");
    assert_eq!(
        change["error"],
        "The person who asked for this change is blocked in OneUptime, so it was stopped. \
         What it changed is kept."
    );
    assert_eq!(change["progress"]["notReached"], 2, "{change}");
    let none = Vec::<String>::new();
    assert_eq!(
        acme.devices_on(acme.camera_health).await?,
        (none.clone(), none)
    );
    Ok(())
}

#[tokio::test]
async fn a_monitor_that_the_rule_makes_meanwhile_is_moved_too() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1"]).await?;

    let change = acme.asks_to_move(&acme.owner).await?;
    acme.finds(&["10.0.2.2"]).await?;
    let change = acme.runs(&acme.owner, &change).await?;
    let both = ["10.0.2.1", "10.0.2.2"].map(str::to_string).to_vec();
    assert_eq!(
        acme.devices_on(acme.camera_health).await?,
        (both.clone(), both)
    );
    assert_eq!(change["progress"]["total"], 2, "{change}");
    assert_eq!(
        said_of_the_rule(&change),
        json!({ "isAutoImportRulePointed": true })
    );
    Ok(())
}

#[tokio::test]
async fn a_change_says_how_many_monitors_kept_the_template_it_was_to_delete() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1", "10.0.2.2"]).await?;
    acme.gives_the_rule(None).await?;
    let somebody = acme.somebody_for_the_monitor_of("10.0.2.1").await?;

    let change = acme.asks_to_delete_the_template(&somebody).await?;
    let change = acme.runs(&somebody, &change).await?;
    assert_eq!(change["progress"]["changed"], 1, "{change}");
    assert_eq!(
        said_of_the_template(&change),
        json!({ "isTemplateDeleted": false, "templateStillLinkedCount": 1 })
    );
    assert!(acme.is_there(acme.device_health).await?);

    // Whoever may change the other monitor has the template deleted.
    let change = acme.asks_to_delete_the_template(&acme.owner).await?;
    let change = acme.runs(&acme.owner, &change).await?;
    assert_eq!(change["progress"]["changed"], 1, "{change}");
    assert_eq!(
        said_of_the_template(&change),
        json!({ "isTemplateDeleted": true })
    );
    assert!(!acme.is_there(acme.device_health).await?);
    Ok(())
}

#[tokio::test]
async fn a_change_says_why_its_template_could_not_be_deleted() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1"]).await?;
    acme.gives_the_rule(None).await?;

    let change = acme.asks_to_delete_the_template(&acme.owner).await?;
    // Before the monitors are unlinked, somebody gives the template to the rule again.
    acme.gives_the_rule(Some(acme.device_health)).await?;
    let change = acme.runs(&acme.owner, &change).await?;
    assert_eq!(change["progress"]["changed"], 1, "{change}");
    assert_eq!(
        said_of_the_template(&change),
        json!({
            "isTemplateDeleted": false,
            "templateDeleteError": "Device Health is used by 1 network device auto-import rule \
                (Cameras). Clear it from that rule before deleting this template, or devices they \
                import will have no monitor.",
        })
    );
    assert!(acme.is_there(acme.device_health).await?);
    Ok(())
}

#[tokio::test]
async fn a_template_that_the_person_may_not_delete_any_more_is_kept_with_that_reason() -> TestResult
{
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.finds(&["10.0.2.1"]).await?;
    acme.gives_the_rule(None).await?;
    let somebody = acme.somebody_for_the_monitor_of("10.0.2.1").await?;

    let change = acme.asks_to_delete_the_template(&somebody).await?;
    // Before the monitors are unlinked, the template loses the label.
    sqlx::query(r#"DELETE FROM "MonitorTemplateLabel""#)
        .execute(&acme.scene.pool)
        .await?;
    let change = acme.runs(&somebody, &change).await?;
    assert_eq!(change["progress"]["changed"], 1, "{change}");
    assert_eq!(
        said_of_the_template(&change),
        json!({
            "isTemplateDeleted": false,
            "templateDeleteError": DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE,
        })
    );
    assert!(acme.is_there(acme.device_health).await?);
    Ok(())
}

/// The rule gets another template and its monitors are not moved, so the next scan gives a device a
/// monitor of that template too. When the old monitors are moved later, that device's stays, and
/// the change names the one in its way (#18712).
#[tokio::test]
async fn a_move_leaves_out_a_monitor_whose_device_has_one_of_the_new_template() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let (gate, yard) = ("10.0.2.1", "10.0.2.2");
    acme.finds(&[gate, yard]).await?;
    let somebody = acme.somebody_for_the_monitor_of(gate).await?;
    acme.gives_the_rule(Some(acme.camera_health)).await?;
    acme.finds(&[gate]).await?;
    let old = acme
        .calls_the_monitor("Gate", (gate, acme.device_health))
        .await?;
    acme.calls_the_monitor("Gate Camera", (gate, acme.camera_health))
        .await?;
    let other = acme
        .calls_the_monitor("Yard", (yard, acme.device_health))
        .await?;
    let left_out = |reason: String| json!({ "monitorId": old, "monitorName": "Gate", "outcome": "skipped", "reason": reason });
    let move_of = |monitors: Vec<Uuid>| {
        json!({
            "monitorTemplateId": acme.camera_health,
            "monitorIds": monitors,
            "settings": { "kind": "link", "applyTemplateSettings": true },
        })
    };

    let change = acme.starts(&acme.owner, move_of(vec![old, other])).await?;
    let done = acme.runs(&acme.owner, &change).await?;
    assert_eq!(done["progress"]["changed"], 1, "{done}");
    let named = device_has_one_already(Some("Gate Camera"));
    assert_eq!(not_moved(&done), [left_out(named.clone())]);
    // It would be the same again, so there is nothing to retry.
    let retry = format!("/api/monitor-template-change/change/{change}/retry");
    let (status, answer) = acme
        .scene
        .ask(&acme.owner, Method::POST, &retry, None)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        "Nothing in this change failed or was left out, so there is nothing to retry."
    );

    // Whoever may not read the one in the way is not told its name, in a move or on the
    // monitor's page.
    let unnamed = device_has_one_already(None);
    let change = acme.starts(&somebody, move_of(vec![old])).await?;
    let done = acme.runs(&somebody, &change).await?;
    assert_eq!(not_moved(&done), [left_out(unnamed.clone())]);
    let link = format!(
        "/api/monitor-template/{}/link-monitor/{old}",
        acme.camera_health
    );
    for (who, refusal) in [(&acme.owner, named), (&somebody, unnamed)] {
        let (status, answer) = acme.scene.ask(who, Method::POST, &link, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], refusal);
    }
    Ok(())
}

#[tokio::test]
async fn of_two_monitors_of_a_device_a_move_takes_the_first_and_names_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let gate = "10.0.2.1";
    acme.finds(&[gate]).await?;
    acme.gives_the_rule(Some(acme.camera_health)).await?;
    acme.finds(&[gate]).await?;
    let first = acme
        .calls_the_monitor("Gate", (gate, acme.device_health))
        .await?;
    let second = acme
        .calls_the_monitor("Gate Camera", (gate, acme.camera_health))
        .await?;
    let everything = acme.template("Everything", "SNMP Device Is Online").await?;

    let asked = json!({
        "monitorTemplateId": everything,
        "monitorIds": [first, second],
        "settings": { "kind": "link", "applyTemplateSettings": true },
    });
    let change = acme.starts(&acme.owner, asked).await?;
    let change = acme.runs(&acme.owner, &change).await?;
    assert_eq!(change["progress"]["changed"], 1, "{change}");
    assert_eq!(
        not_moved(&change),
        [json!({
            "monitorId": second,
            "monitorName": "Gate Camera",
            "outcome": "skipped",
            "reason": device_has_one_already(Some("Gate")),
        })]
    );
    Ok(())
}

#[tokio::test]
async fn exclusion_rule_reports_zero_monitors_and_non_editor_cannot_move_rule_monitors(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let exclusion_rule = acme.rule("Skip Lab", "10.0.9.0/24", None).await?;

    // Exclusion rule has no template, so auto-import-monitors returns count=0 & isMoveRunning=false.
    let uri = format!("/api/monitor-template-change/auto-import-rule/{exclusion_rule}/monitors");
    let (status, answer) = acme.scene.ask(&acme.owner, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["count"], json!(0));
    assert_eq!(answer["isMoveRunning"], json!(false));

    // A non-root caller who can edit templates and monitors, and read rules, but cannot edit
    // the auto-import rule is refused when starting a move of that rule's monitors.
    let mut limited_teams = Vec::new();
    for perm in [
        "ReadProjectMonitor",
        "EditProjectMonitor",
        "ReadMonitorTemplate",
        "EditMonitorTemplate",
        "ReadNetworkDeviceAutoImportRule",
    ] {
        limited_teams.push(acme.scene.team(perm).await?);
    }
    let (limited, _) = acme.scene.person(false, &limited_teams).await?;
    let (status, answer) = acme
        .scene
        .ask(
            &limited,
            Method::POST,
            "/api/monitor-template-change/start",
            Some(json!({
                "monitorTemplateId": acme.camera_health,
                "autoImportRuleId": acme.cameras,
                "settings": { "kind": "link", "applyTemplateSettings": true },
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(
        answer
            .to_string()
            .contains("may not edit auto import rules"),
        "{answer}"
    );
    Ok(())
}
