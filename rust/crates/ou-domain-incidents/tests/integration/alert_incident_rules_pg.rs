//! What the rules that declare incidents from alerts make of them (#17461). The alerts of one
//! group are one incident; any other gets an incident, and a page, of its own. A declaration that
//! fails is tried again, and one that the server held back is made once it opens incidents by itself
//! again (#20674). The incident has the severity its alert's stands for, and every resource and
//! objective of it. Alerts are created here through the service every write runs through.

use crate::grouping_rule_episodes_pg::{
    create, execute, on_a_deep_stack, seed, service, service_holding_incidents_back,
};
use crate::rule_patterns_pg::{a_project, row};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{find_relation, InteractionProps, PgService};
use ou_domain_incidents::domain_jobs::declare_incidents_when_wait_is_up;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// From here on the database refuses new rows of `table`: those for which `only` holds.
pub(crate) async fn refuse_rows(pool: &PgPool, table: &str, only: &str) -> TestResult {
    for sql in [
        r#"CREATE OR REPLACE FUNCTION is_busy() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'the database is busy'; END $$"#
            .to_string(),
        format!(
            r#"CREATE TRIGGER is_busy BEFORE INSERT ON "{table}"
               FOR EACH ROW WHEN ({only}) EXECUTE FUNCTION is_busy()"#
        ),
    ] {
        execute(pool, &sql).await?;
    }
    Ok(())
}

/// A project with one rule that declares incidents, and one that pages for each.
struct World {
    pool: PgPool,
    service: Arc<PgService>,
    settings: EnvSource,
    rows: HashMap<&'static str, Uuid>,
    rule: String,
}

impl World {
    /// The rule puts all the alerts it matches into one open incident, unless `rule` says more.
    async fn new(pool: &PgPool, rule: Value) -> TestResult<Self> {
        let service = Arc::new(service(pool, &Arc::default(), &Arc::default())?);
        let rows = a_project(pool).await?;
        let on_call = json!({ "projectId": rows["Project"], "name": "Incidents", "isEnabled": true,
            "onCallDutyPolicies": [rows["OnCallDutyPolicy"]] });
        create(&service, "IncidentOnCallRule", on_call).await?;
        let mut declares = json!({ "projectId": rows["Project"], "name": "Outages", "order": 1,
            "isEnabled": true, "groupAlertsIntoExistingIncident": true });
        for (column, value) in rule.as_object().into_iter().flatten() {
            declares[column] = value.clone();
        }
        let rule = create(&service, "AlertIncidentRule", declares).await?;
        Ok(Self {
            pool: pool.clone(),
            service,
            settings: EnvSource::new(),
            rows,
            rule,
        })
    }

    async fn add(&self, table: &'static str, columns: Value) -> TestResult<Uuid> {
        row(&self.pool, table, self.rows.get("Project"), columns).await
    }

    async fn monitor(&self, columns: Value) -> TestResult<Uuid> {
        let mut monitor = json!({ "monitorType": "Website",
            "currentMonitorStatusId": self.rows["MonitorStatus"] });
        for (column, value) in columns.as_object().into_iter().flatten() {
            monitor[column] = value.clone();
        }
        self.add("Monitor", monitor).await
    }

    /// A monitor that is linked to `resource` in its table `list`, in `column`.
    async fn monitor_of(&self, list: &str, column: &str, resource: Uuid) -> TestResult<Uuid> {
        let monitor = self.monitor(json!({})).await?;
        execute(
            &self.pool,
            &format!(
                r#"INSERT INTO "{list}" ("monitorId", "{column}") VALUES ('{monitor}', '{resource}')"#
            ),
        )
        .await?;
        Ok(monitor)
    }

    async fn alert(&self, columns: Value) -> TestResult<String> {
        let mut alert = json!({ "projectId": self.rows["Project"], "title": "It is down",
            "alertSeverityId": self.rows["AlertSeverity"] });
        for (column, value) in columns.as_object().into_iter().flatten() {
            alert[column] = value.clone();
        }
        create(&self.service, "Alert", alert).await
    }

    async fn incident_of(&self, alert: &str) -> TestResult<Option<Uuid>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "incidentId" FROM "IncidentAlert"
               WHERE "alertId" = $1::uuid AND "deletedAt" IS NULL"#,
        )
        .bind(alert)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The number of the incident each of the alerts is in, counted from the first alert's; none
    /// for one in no incident.
    async fn incidents_of(&self, alerts: &[String]) -> TestResult<Vec<Option<usize>>> {
        let mut seen: Vec<Uuid> = Vec::new();
        let mut numbers = Vec::new();
        for alert in alerts {
            let incident = self.incident_of(alert).await?;
            if let Some(incident) = incident.filter(|incident| !seen.contains(incident)) {
                seen.push(incident);
            }
            numbers.push(incident.and_then(|id| seen.iter().position(|known| *known == id)));
        }
        Ok(numbers)
    }

    /// The name of the severity of the incident an alert is in.
    async fn severity_of(&self, alert: &str) -> TestResult<String> {
        Ok(sqlx::query_scalar(
            r#"SELECT severity."name" FROM "IncidentAlert" link
               JOIN "Incident" incident ON incident."_id" = link."incidentId"
               JOIN "IncidentSeverity" severity ON severity."_id" = incident."incidentSeverityId"
               WHERE link."alertId" = $1::uuid"#,
        )
        .bind(alert)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn count(&self, table: &str, only: &str) -> TestResult<i64> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1 AND {only}"#
        )))
        .bind(self.rows["Project"])
        .fetch_one(&self.pool)
        .await?)
    }

    /// How many incidents there are, and how often they paged.
    async fn incidents_and_pages(&self) -> TestResult<(i64, i64)> {
        let pages = r#""triggeredByIncidentId" IS NOT NULL"#;
        Ok((
            self.count("Incident", "TRUE").await?,
            self.count("OnCallDutyPolicyExecutionLog", pages).await?,
        ))
    }

    /// Runs the job that declares when a rule's wait is up, and answers what it declared.
    async fn run_job(&self) -> TestResult<u64> {
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(self.pool.clone(), Arc::clone(&self.service), cache)
            .with_env(self.settings.clone());
        Ok(declare_incidents_when_wait_is_up(&deps, &JobDeadline::none()).await?)
    }

    /// In how many minutes an alert is checked again.
    async fn next_check(&self, alert: &str) -> TestResult<Option<i64>> {
        let at: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "nextIncidentRuleCheckAt" FROM "Alert" WHERE "_id" = $1::uuid"#,
        )
        .bind(alert)
        .fetch_one(&self.pool)
        .await?;
        let seconds = at.map(|at| (at - Utc::now()).num_seconds());
        Ok(seconds.map(|seconds| (seconds + 30) / 60))
    }

    /// Has the time come at which an alert is to be checked again.
    async fn wait(&self, alert: &str) -> TestResult {
        execute(
            &self.pool,
            &format!(
                r#"UPDATE "Alert" SET "nextIncidentRuleCheckAt" = now() - INTERVAL '1 second'
                   WHERE "_id" = '{alert}' AND "nextIncidentRuleCheckAt" IS NOT NULL"#
            ),
        )
        .await
    }
}

fn numbers<const N: usize>(incidents: [usize; N]) -> [Option<usize>; N] {
    incidents.map(Some)
}

#[test]
fn alerts_of_one_resource_are_one_incident_and_any_other_pages_again_pg() -> TestResult {
    on_a_deep_stack(alerts_of_one_resource)
}

async fn alerts_of_one_resource() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool, json!({ "groupByAffectedResource": true })).await?;
    let device = |name: &str| json!({ "hostname": name });
    let switch = world.add("NetworkDevice", device("switch")).await?;
    let router = world.add("NetworkDevice", device("router")).await?;
    let database = json!({ "databaseIdentifier": "orders", "dbSystem": "postgresql" });
    let database = world.add("DatabaseServer", database).await?;
    let bucket = json!({ "resourceIdentifier": "backups" });
    let bucket = world.add("CloudResource", bucket).await?;

    let watches = |device: Uuid| json!({ "networkDeviceId": device });
    let ping = world.monitor(watches(switch)).await?;
    let traffic = world.monitor(watches(switch)).await?;
    let uplink = world.monitor(watches(router)).await?;
    let (shop, blog) = (world.monitor(json!({})), world.monitor(json!({})));
    let (shop, blog) = (shop.await?, blog.await?);
    let orders = world
        .monitor_of("MonitorDatabaseServer", "databaseServerId", database)
        .await?;
    let backups = world
        .monitor_of("MonitorCloudResource", "cloudResourceId", bucket)
        .await?;

    let mut alerts = Vec::new();
    for alert in [
        json!({ "monitorId": ping }),
        json!({ "monitorId": uplink }),
        json!({ "monitorId": traffic }),
        json!({ "monitorId": shop }),
        json!({ "monitorId": blog }),
        json!({ "monitorId": shop }),
        json!({ "databaseServers": [{ "_id": database }] }),
        json!({ "monitorId": orders }),
        json!({ "monitorId": backups }),
        json!({ "cloudResources": [{ "_id": bucket }] }),
    ] {
        alerts.push(world.alert(alert).await?);
    }
    // The switch's two monitors, the shop's alerts, the database's and the bucket's.
    assert_eq!(
        world.incidents_of(&alerts).await?,
        numbers([0, 1, 0, 2, 3, 2, 4, 4, 5, 5])
    );
    assert_eq!(world.incidents_and_pages().await?, (6, 6));
    Ok(())
}

#[test]
fn a_private_alert_and_a_public_one_are_never_in_one_incident_pg() -> TestResult {
    on_a_deep_stack(a_private_alert_and_a_public_one)
}

async fn a_private_alert_and_a_public_one() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    for first_is_private in [false, true] {
        let world = World::new(&pool, json!({})).await?;
        let mut alerts = Vec::new();
        for is_private in [
            first_is_private,
            !first_is_private,
            first_is_private,
            !first_is_private,
        ] {
            let alert = json!({ "isPrivate": is_private });
            alerts.push(world.alert(alert).await?);
        }
        assert_eq!(
            world.incidents_of(&alerts).await?,
            numbers([0, 1, 0, 1]),
            "private first: {first_is_private}"
        );
        assert_eq!(world.incidents_and_pages().await?, (2, 2));
        let mixed: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentAlert" link
               JOIN "Incident" incident ON incident."_id" = link."incidentId"
               JOIN "Alert" alert ON alert."_id" = link."alertId"
               WHERE incident."isPrivate" IS DISTINCT FROM alert."isPrivate""#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(mixed, 0);
    }
    Ok(())
}

#[test]
fn a_declaration_that_fails_is_tried_again_and_made_once_pg() -> TestResult {
    on_a_deep_stack(a_declaration_that_fails)
}

async fn a_declaration_that_fails() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool, json!({})).await?;
    refuse_rows(&pool, "Incident", "TRUE").await?;
    let alert = world.alert(json!({})).await?;
    assert_eq!(world.incidents_and_pages().await?, (0, 0));
    assert_eq!(world.next_check(&alert).await?, Some(5));
    // The job leaves it alone until then, and it fails once more.
    assert_eq!(world.run_job().await?, 0);
    assert_eq!(world.next_check(&alert).await?, Some(5));
    world.wait(&alert).await?;
    assert_eq!(world.run_job().await?, 0);
    assert_eq!(world.next_check(&alert).await?, Some(5));

    execute(&pool, r#"DROP TRIGGER is_busy ON "Incident""#).await?;
    world.wait(&alert).await?;
    assert_eq!(world.run_job().await?, 1);
    assert!(world.incident_of(&alert).await?.is_some());
    assert_eq!(world.incidents_and_pages().await?, (1, 1));
    assert_eq!(world.next_check(&alert).await?, None);
    assert_eq!(world.run_job().await?, 0);
    assert_eq!(world.incidents_and_pages().await?, (1, 1));
    Ok(())
}

/// While the server opens no incidents by itself, an alert still joins one that is open. Any other
/// waits, and is in an incident once the server opens them again.
#[test]
fn an_alert_has_its_incident_once_the_server_opens_them_again_pg() -> TestResult {
    on_a_deep_stack(an_incident_that_is_held_back)
}

async fn an_incident_that_is_held_back() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let mut world = World::new(&pool, json!({ "groupByAffectedResource": true })).await?;
    let (shop, blog) = (world.monitor(json!({})), world.monitor(json!({})));
    let (shop, blog) = (shop.await?, blog.await?);
    let mut alerts = vec![world.alert(json!({ "monitorId": shop })).await?];

    let usual = Arc::clone(&world.service);
    world.service = Arc::new(service_holding_incidents_back(&pool)?);
    world.settings = EnvSource::from_pairs([("DISABLE_AUTOMATIC_INCIDENT_CREATION", "true")]);
    for monitor in [shop, blog, blog] {
        alerts.push(world.alert(json!({ "monitorId": monitor })).await?);
    }
    for _ in 0..2 {
        assert_eq!(
            world.incidents_of(&alerts).await?,
            [Some(0), Some(0), None, None]
        );
        for (alert, next) in alerts.iter().zip([None, None, Some(15), Some(15)]) {
            assert_eq!(world.next_check(alert).await?, next);
            world.wait(alert).await?;
        }
        assert_eq!(world.run_job().await?, 0);
    }
    assert_eq!(world.incidents_and_pages().await?, (1, 1));

    world.service = usual;
    world.settings = EnvSource::new();
    assert_eq!(world.run_job().await?, 0);
    for alert in &alerts {
        world.wait(alert).await?;
    }
    assert_eq!(world.run_job().await?, 2);
    assert_eq!(world.incidents_of(&alerts).await?, numbers([0, 0, 1, 1]));
    assert_eq!(world.incidents_and_pages().await?, (2, 2));
    Ok(())
}

/// The incident is there and has paged, though the alert cannot be linked to it: it is not
/// declared again (#17513).
#[test]
fn an_incident_whose_alert_cannot_be_linked_is_declared_once_pg() -> TestResult {
    on_a_deep_stack(an_incident_whose_alert_cannot_be_linked)
}

async fn an_incident_whose_alert_cannot_be_linked() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool, json!({ "groupAlertsIntoExistingIncident": false })).await?;
    refuse_rows(&pool, "IncidentAlert", "TRUE").await?;
    let alert = world.alert(json!({})).await?;
    assert_eq!(world.incident_of(&alert).await?, None);
    assert_eq!(world.incidents_and_pages().await?, (1, 1));
    assert_eq!(world.next_check(&alert).await?, None);
    assert_eq!(world.run_job().await?, 0);
    assert_eq!(world.incidents_and_pages().await?, (1, 1));
    Ok(())
}

#[test]
fn an_incident_has_the_severity_its_alerts_stands_for_pg() -> TestResult {
    on_a_deep_stack(an_incident_has_the_severity)
}

async fn an_incident_has_the_severity() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let each_its_own = json!({ "groupAlertsIntoExistingIncident": false });
    let world = World::new(&pool, each_its_own).await?;
    // Four for alerts, and three for incidents that are not archived. Each list has its first one.
    let severity = |name: &str, order: i32, is_archived: bool| json!({ "name": name, "order": order, "color": "#ff0000", "isArchived": is_archived });
    let alerts = [
        ("High", severity("High", 2, false)),
        ("Medium", severity("Medium", 3, false)),
        ("Info", severity("Info", 4, false)),
    ];
    let mut of_alerts = HashMap::from([("AlertSeverity", world.rows["AlertSeverity"])]);
    for (name, columns) in alerts {
        of_alerts.insert(name, world.add("AlertSeverity", columns).await?);
    }
    let old = world
        .add("IncidentSeverity", severity("Old", 2, true))
        .await?;
    for columns in [
        severity(" MEDIUM ", 3, false),
        severity("Minor", 4, false),
        severity("Info", 5, true),
    ] {
        world.add("IncidentSeverity", columns).await?;
    }
    for (alert, incident) in [
        ("AlertSeverity", "IncidentSeverity"),
        // Of the same place in the list, which an archived one has none in.
        ("High", " MEDIUM "),
        // Of the same name.
        ("Medium", " MEDIUM "),
        // Past the end of the list: the least severe.
        ("Info", "Minor"),
    ] {
        let columns = json!({ "alertSeverityId": of_alerts[alert] });
        let declared = world.alert(columns).await?;
        assert_eq!(world.severity_of(&declared).await?, incident, "{alert}");
    }
    // An alert that waited for its rule, and whose severity is gone: the least severe too.
    let gone = json!({ "color": "#ff0000", "order": 5, "deletedAt": Utc::now() });
    let gone = world.add("AlertSeverity", gone).await?;
    let waited = json!({ "title": "It is down", "alertSeverityId": gone,
        "currentAlertStateId": world.rows["AlertState"],
        "nextIncidentRuleCheckAt": Utc::now() - Duration::minutes(1) });
    let waited = world.add("Alert", waited).await?.to_string();
    assert_eq!(world.run_job().await?, 1);
    assert_eq!(world.severity_of(&waited).await?, "Minor");

    // The one the rule names, archived or not, as long as the project has it.
    execute(
        &pool,
        &format!(
            r#"UPDATE "AlertIncidentRule" SET "incidentSeverityId" = '{old}' WHERE "_id" = '{}'"#,
            world.rule
        ),
    )
    .await?;
    let alert = world.alert(json!({})).await?;
    assert_eq!(world.severity_of(&alert).await?, "Old");
    Ok(())
}

#[test]
fn an_incident_has_every_resource_and_objective_of_its_alert_pg() -> TestResult {
    on_a_deep_stack(an_incident_has_every_resource)
}

async fn an_incident_has_every_resource() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool, json!({})).await?;
    let (alerts, incidents) = (
        find_table("Alert").ok_or("no table")?,
        find_table("Incident").ok_or("no table")?,
    );
    // The clusters and the hosts of what runs on them.
    let named = |column: &str| json!({ column: "one" });
    let cluster = world
        .add("KubernetesCluster", named("clusterIdentifier"))
        .await?;
    let docker = world.add("DockerHost", named("hostIdentifier")).await?;
    let podman = world.add("PodmanHost", named("hostIdentifier")).await?;
    let seen = |more: Value| {
        let mut columns = json!({ "lastSeenAt": Utc::now() });
        for (column, value) in more.as_object().into_iter().flatten() {
            columns[column] = value.clone();
        }
        columns
    };
    let mut lists = Map::new();
    for relation in alerts.relations() {
        let list = relation.property_name;
        let is_a_list = relation.relation_type == "many-to-many";
        // Its policies page for the alert, never for the incident.
        if !is_a_list || list == "onCallDutyPolicies" || find_relation(incidents, list).is_none() {
            continue;
        }
        let one = match relation.target_table {
            "Label" => world.rows["Label"],
            "KubernetesCluster" => cluster,
            "DockerHost" => docker,
            "PodmanHost" => podman,
            table => {
                let columns = match table {
                    "Host" => named("hostIdentifier"),
                    "NetworkDevice" => named("hostname"),
                    "XcpNgPool" => named("poolIdentifier"),
                    "CloudResource" => named("resourceIdentifier"),
                    "DatabaseServer" => {
                        json!({ "databaseIdentifier": "one", "dbSystem": "postgresql" })
                    }
                    "ServiceLevelObjective" => json!({ "targetPercentage": 99 }),
                    "KubernetesResource" => {
                        seen(json!({ "kind": "Pod", "kubernetesClusterId": cluster }))
                    }
                    "KubernetesContainer" => {
                        seen(json!({ "podName": "one", "kubernetesClusterId": cluster }))
                    }
                    "DockerResource" => seen(json!({ "kind": "Image", "dockerHostId": docker })),
                    "PodmanResource" => seen(json!({ "kind": "Image", "podmanHostId": podman })),
                    _ => json!({}),
                };
                world.add(table, columns).await?
            }
        };
        lists.insert(list.to_string(), json!([{ "_id": one }]));
    }
    assert!(lists.len() > 20, "{lists:?}");

    let alert = world.alert(Value::Object(lists.clone())).await?;
    let incident = world.incident_of(&alert).await?.ok_or("no incident")?;
    let mut select: Map<String, Value> = lists
        .keys()
        .map(|list| (list.clone(), json!({ "_id": true })))
        .collect();
    select.insert("_id".to_string(), json!(true));
    let root = InteractionProps::root();
    let mut found = world
        .service
        .find_one_by_id(incidents, incident, Some(&select), &root)
        .await?
        .ok_or("no incident")?;
    found.remove("_id");
    assert_eq!(found, lists);
    Ok(())
}

#[test]
fn an_incident_another_server_declared_takes_the_next_alert_pg() -> TestResult {
    on_a_deep_stack(an_incident_another_server_declared)
}

async fn an_incident_another_server_declared() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let by_resource = || json!({ "groupByAffectedResource": true });
    // The key an open incident has, from what the alert is on and the rule, and whether the alert
    // joins it.
    type Key = fn(host: Uuid, rule: &str) -> String;
    let cases: [(Value, bool, Key, bool); 6] = [
        // The Node server's.
        (json!({}), false, |_, _| "default".to_string(), true),
        (
            by_resource(),
            true,
            |host, _| format!("resources:Host:{host}"),
            true,
        ),
        // Those of an earlier version of this server.
        (json!({}), false, |_, rule| format!("rule:{rule}"), true),
        (by_resource(), true, |host, _| format!("host:{host}"), true),
        // It put all that is on no resource together, which are outages of their own.
        (
            by_resource(),
            false,
            |_, rule| format!("rule:{rule}"),
            false,
        ),
        (json!({}), false, |_, _| "another".to_string(), false),
    ];
    for (rule, is_on_host, key, joins) in cases {
        let world = World::new(&pool, rule).await?;
        let host = json!({ "hostIdentifier": "one" });
        let host = world.add("Host", host).await?;
        let key = key(host, &world.rule);
        let open = json!({ "title": "It is down", "alertIncidentRuleId": world.rule,
            "currentIncidentStateId": world.rows["IncidentState"],
            "incidentSeverityId": world.rows["IncidentSeverity"],
            "alertIncidentGroupingKey": key,
            "lastAlertLinkedAt": Utc::now() - Duration::minutes(10) });
        let open = world.add("Incident", open).await?;
        let alert = if is_on_host {
            json!({ "hosts": [{ "_id": host }] })
        } else {
            json!({})
        };
        let alert = world.alert(alert).await?;
        let incident = world.incident_of(&alert).await?.ok_or("no incident")?;
        assert_eq!(incident == open, joins, "{key}");
        let expected = if joins { (1, 0) } else { (2, 1) };
        assert_eq!(world.incidents_and_pages().await?, expected, "{key}");
    }
    Ok(())
}
