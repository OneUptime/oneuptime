//! What an investigation is told of an OpenStack cloud, from a real database: the hypervisor that
//! is down, what goes down with it, where the hosts, the cluster and the services of the incident
//! run, and that nobody is told of more than everyone who may see the incident may see.

use super::openstack_installation::{Installation, TestResult, CLOUD, PROJECT};
use chrono::{DateTime, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, ReadAudience, SqlxPgExecutor};
use ou_domain_core::openstack_investigation::{
    read, InvestigatedRecord, LinkedResource, Reads, Told,
};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The hypervisor's own machine, a guest that everyone may see, and one that is set apart.
const COMPUTE: Uuid = Uuid::from_u128(0x3000_0000_0000_4000_8000_0000_0000_0001);
const WEB: Uuid = Uuid::from_u128(0x3000_0000_0000_4000_8000_0000_0000_0002);
const PAYROLL: Uuid = Uuid::from_u128(0x3000_0000_0000_4000_8000_0000_0000_0003);
const CLUSTER: Uuid = Uuid::from_u128(0x4000_0000_0000_4000_8000_0000_0000_0001);
const CHECKOUT: Uuid = Uuid::from_u128(0x5000_0000_0000_4000_8000_0000_0000_0001);

fn instance(number: u32) -> String {
    format!("a0000000-0000-4000-8000-{number:012}")
}

/// Stands in for the cleaning that the server passes in.
fn clean(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// The labels of the series that the monitor of a hypervisor opens an incident for.
fn series_of_the_hypervisor() -> Map<String, Value> {
    Map::from_iter([
        ("openstack.region.name".to_string(), json!("RegionOne")),
        ("hostname".to_string(), json!("compute-01")),
    ])
}

fn linked<'a>(model: &'a str, id: Uuid, name: &'a str, described: &'a str) -> LinkedResource<'a> {
    LinkedResource {
        model,
        id,
        name,
        described,
    }
}

/// The cloud that every installation has.
fn the_cloud() -> LinkedResource<'static> {
    linked(
        "OpenStackCloud",
        CLOUD,
        "Example Cloud",
        "OpenStack cloud \"Example Cloud\"",
    )
}

impl Installation {
    /// A cloud whose first hypervisor is down, with three instances on it: two are hosts that
    /// OneUptime knows, and one is a node of a Kubernetes cluster.
    async fn with_a_hypervisor_that_is_down(&self) -> TestResult {
        let on_compute_01 = |number: u32, name: &str, status: &str, facts: Value| {
            json!({ "kind": "Instance", "externalId": instance(number), "name": name,
                    "regionName": "RegionOne", "availabilityZone": "az-1",
                    "hypervisorName": "compute-01", "openStackProjectId": "p-web",
                    "status": status, "facts": facts })
        };
        let parts = json!([
            { "kind": "Project", "externalId": "p-web", "name": "web" },
            { "kind": "Hypervisor", "externalId": "RegionOne/compute-01", "name": "compute-01",
              "hypervisorName": "compute-01", "regionName": "RegionOne", "status": "down",
              "instanceCount": 3 },
            { "kind": "Hypervisor", "externalId": "RegionOne/compute-02", "name": "compute-02",
              "hypervisorName": "compute-02", "regionName": "RegionOne", "status": "up" },
            { "kind": "Service", "externalId": "RegionOne/compute/compute-01/nova-compute",
              "name": "nova-compute", "regionName": "RegionOne", "status": "down",
              "facts": { "host": "compute-01" } },
            on_compute_01(1, "web-1", "ACTIVE", json!({})),
            on_compute_01(2, "payroll-1", "ACTIVE", json!({})),
            on_compute_01(3, "shop-node-1", "ERROR",
                json!({ "faultMessage": "No valid host was found." })),
        ]);
        self.add_parts(CLOUD, &parts).await?;
        let host = |id: Uuid, name: &str, host_id: Option<String>| {
            json!({ "_id": id, "name": name, "slug": name, "hostIdentifier": name,
                    "hostId": host_id, "openStackCloudId": CLOUD })
        };
        let hosts = json!([
            host(COMPUTE, "compute-01", None),
            host(WEB, "web-1", Some(instance(1))),
            host(PAYROLL, "payroll-1", Some(instance(2))),
        ]);
        self.add_rows("Host", hosts).await?;
        let cluster = json!([{ "_id": CLUSTER, "name": "shop", "slug": "shop",
                               "clusterIdentifier": "shop" }]);
        self.add_rows("KubernetesCluster", cluster).await?;
        let node = json!([{ "kubernetesClusterId": CLUSTER, "kind": "Node", "name": "node-1",
                            "spec": { "providerID": format!("openstack:///{}", instance(3)) },
                            "lastSeenAt": "2026-12-01T11:59:00Z" }]);
        self.add_rows("KubernetesResource", node).await?;
        let service = json!([{ "_id": CHECKOUT, "name": "Shop checkout", "slug": "checkout",
                               "telemetryServiceName": "checkout" }]);
        self.add_rows("Service", service).await
    }

    /// Payroll's machine is one team's, and some readers of hosts read only their own.
    async fn set_payroll_apart(&self) -> TestResult<ReadAudience> {
        let team = Uuid::from_u128(0x7000_0000_0000_4000_8000_0000_0000_0001);
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
               VALUES ($1, 1, $2, 'Payroll', 'payroll')"#,
        )
        .bind(team)
        .bind(PROJECT)
        .execute(&self.pool)
        .await?;
        let owner = json!([{ "hostId": PAYROLL, "teamId": team }]);
        self.add_rows("HostOwnerTeam", owner).await?;
        Ok(ReadAudience {
            owned_only_permissions: vec!["ReadHost".to_string()],
            ..ReadAudience::of_project(PROJECT)
        })
    }

    /// What the investigation of an incident on `resources` is told at noon of 1 December 2026.
    async fn told(
        &self,
        audience: &ReadAudience,
        resources: &[LinkedResource<'_>],
        series_labels: Option<&Map<String, Value>>,
    ) -> TestResult<Told> {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let reads = Reads {
            service: &service,
            pool: &self.pool,
            clickhouse: None,
            clean,
        };
        let record = InvestigatedRecord {
            project_id: PROJECT,
            audience,
            resources,
            series_labels,
            monitor_steps: &[],
        };
        let at_noon: DateTime<Utc> = "2026-12-01T12:00:00Z".parse()?;
        Ok(read(reads, record, at_noon).await)
    }
}

#[tokio::test]
async fn an_incident_on_a_hypervisor_that_is_down_is_told_what_goes_with_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.with_a_hypervisor_that_is_down().await?;
    let everyone = ReadAudience::of_project(PROJECT);
    let labels = series_of_the_hypervisor();

    let told = here.told(&everyone, &[the_cloud()], Some(&labels)).await?;
    assert_eq!(told.part_id.as_deref(), Some("RegionOne/compute-01"));
    for expected in [
        "What this part takes with it: 3 instances in 1 project.\n- OpenStack project \"web\" (id: p-web): 3 instances\n".to_string(),
        "Beyond the cloud it takes: 3 hosts, 1 Kubernetes node in 1 cluster.".to_string(),
        format!("- Host \"compute-01\" (resourceType: Host, resourceId: {COMPUTE}): this hypervisor's own machine"),
        format!("- Host \"payroll-1\" (resourceType: Host, resourceId: {PAYROLL})"),
        format!("- Kubernetes cluster \"shop\" (resourceType: KubernetesCluster, resourceId: {CLUSTER}): 1 node"),
        // What everything stands on comes first.
        "- Service \"nova-compute\" on \"compute-01\": down.\n- Hypervisor \"compute-01\" on \"RegionOne\": down, holding 3 instances.\n".to_string(),
        format!("- Instance \"shop-node-1\" on \"compute-01\" (id: \"{}\"): status ERROR. It failed with: \"No valid host was found.\"", instance(3)),
        "\"openstack.host\":\"compute-01\"}".to_string(),
    ] {
        assert!(told.text.contains(&expected), "{expected}\nis not in:\n{}", told.text);
    }
    assert!(!told.text.contains("compute-02"), "{}", told.text);
    Ok(())
}

/// A machine that a reader of the incident may not see is neither named nor counted.
#[tokio::test]
async fn a_host_set_apart_from_a_reader_is_not_told_of() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.with_a_hypervisor_that_is_down().await?;
    let mut audience = here.set_payroll_apart().await?;
    let labels = series_of_the_hypervisor();

    let told = here.told(&audience, &[the_cloud()], Some(&labels)).await?;
    let text = &told.text;
    assert!(
        text.contains("Beyond the cloud it takes: 2 hosts, 1 Kubernetes node in 1 cluster."),
        "{text}"
    );
    assert!(!text.contains(&PAYROLL.to_string()), "{text}");

    // Whoever may see an incident on that machine is told of it.
    audience
        .named
        .insert("Host".to_string(), vec![PAYROLL.to_string()]);
    let told = here.told(&audience, &[the_cloud()], Some(&labels)).await?;
    assert!(told.text.contains(&PAYROLL.to_string()), "{}", told.text);
    Ok(())
}

#[tokio::test]
async fn an_incident_on_a_host_or_a_cluster_is_told_where_it_runs() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.with_a_hypervisor_that_is_down().await?;
    let mut audience = ReadAudience::of_project(PROJECT);
    let resources = [
        linked("Host", WEB, "web-1", "Host \"web-1\""),
        linked(
            "KubernetesCluster",
            CLUSTER,
            "shop",
            "Kubernetes cluster \"shop\"",
        ),
    ];

    let told = here.told(&audience, &resources, None).await?;
    let on = |name: &str, number: u32| {
        format!(
            "is OpenStack instance \"{name}\" (id: {}) on hypervisor \"compute-01\" in zone \"az-1\", in project \"web\", of cloud \"Example Cloud\" (resourceType: OpenStackCloud, resourceId: {CLOUD})",
            instance(number)
        )
    };
    assert_eq!(
        told.text,
        format!(
            "\nWhere this infrastructure runs in OpenStack, which the same tools can read as an OpenStack cloud:\n\
             - Host \"web-1\" {}\n\
             - Kubernetes cluster \"shop\", through node \"node-1\", {}\n",
            on("web-1", 1),
            on("shop-node-1", 3)
        )
    );
    assert_eq!(told.part_id, None);

    // A cloud that is somebody's own is told to nobody who may not see it.
    audience.labelled_permissions = vec!["ReadOpenStackCloud".to_string()];
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
           VALUES ('{PAYROLL}', 1, '{PROJECT}', 'Payroll', 'payroll', '#000000');
           INSERT INTO "OpenStackCloudLabel" ("openStackCloudId", "labelId")
           VALUES ('{CLOUD}', '{PAYROLL}');"#
    )))
    .execute(&here.pool)
    .await?;
    let told = here.told(&audience, &resources, None).await?;
    assert_eq!(told, Told::default());
    Ok(())
}

#[tokio::test]
async fn an_incident_on_nothing_of_a_cloud_is_told_nothing_of_one() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.with_a_hypervisor_that_is_down().await?;
    let everyone = ReadAudience::of_project(PROJECT);
    let elsewhere = [
        linked(
            "Service",
            CHECKOUT,
            "Shop checkout",
            "Service \"Shop checkout\"",
        ),
        linked("DockerHost", WEB, "web-1", "Docker host \"web-1\""),
    ];
    for resources in [&elsewhere[..0], &elsewhere[..]] {
        let labels = series_of_the_hypervisor();
        let told = here.told(&everyone, resources, Some(&labels)).await?;
        assert_eq!(told, Told::default());
    }
    Ok(())
}
