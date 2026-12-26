//! `OpenStackResource`, the cloud's counts, what a large cloud keeps, and what the instances
//! use, from the OpenStack exporter and the exporters beside it.

use crate::harness::{
    attributes, harness, minutes_ago, nanos, on_each_server, resource_metrics, says, text, Harness,
    Reading, TestResult,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_telemetry::inventory::openstack;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceStore};
use serde_json::{json, Value};
use uuid::Uuid;

const CLOUD: [(&str, &str); 1] = [("openstack.cloud.name", "lab")];
const REGION: (&str, &str) = ("openstack.region.name", "RegionOne");
const PLACEMENT_TOTAL: &str = "openstack_placement_resource_total";
const PLACEMENT_RESERVED: &str = "openstack_placement_resource_reserved";
const PLACEMENT_RATIO: &str = "openstack_placement_resource_allocation_ratio";

const CLOUD_SQL: &str = r#"SELECT "_id", "otelCollectorStatus", "regionCount", "availabilityZoneCount",
      "hypervisorCount", "instanceCount", "activeInstanceCount", "volumeCount", "networkCount",
      "routerCount", "floatingIpCount", "projectCount", "serviceCount", "downServiceCount",
      "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes", "memoryAllocatedBytes",
      "storageCapacityBytes", "storageUsedBytes"
    FROM "OpenStackCloud" WHERE "projectId" = $1"#;

impl Harness {
    /// One part of the cloud, by its kind and its id.
    async fn part(
        &self,
        kind: &str,
        external_id: &str,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        self.row(&format!(
            r#"SELECT * FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "kind" = '{kind}' AND "externalId" = '{external_id}'"#
        ))
        .await
    }

    /// The cloud's readings, taken at `at`.
    async fn cloud_at(&self, at: DateTime<Utc>, readings: &[Reading<'_>]) -> TestResult {
        self.metrics(vec![resource_metrics(&CLOUD, readings, at)])
            .await
    }
}

/// `at` as a row's JSON says it, to the second.
fn second(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)[..19].to_string()
}

#[tokio::test]
async fn a_cloud_s_parts_are_listed_and_counted() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let vcpu = [REGION, ("hostname", "compute1"), ("resourcetype", "VCPU")];
    let memory = [
        REGION,
        ("hostname", "compute1"),
        ("resourcetype", "MEMORY_MB"),
    ];
    let pool = [REGION, ("name", "ctl1@ceph#volumes")];
    let readings: &[Reading<'_>] = &[
        (
            "openstack_nova_up",
            1.0,
            &[REGION, ("refresh_cycle_minutes", "2")],
        ),
        ("openstack_neutron_up", 0.0, &[REGION]),
        (
            "openstack_nova_agent_state",
            1.0,
            &[
                REGION,
                ("hostname", "compute1.lab.example"),
                ("service", "nova-compute"),
                ("zone", "az1"),
                ("adminState", "enabled"),
            ],
        ),
        (
            "openstack_neutron_agent_state",
            0.0,
            &[
                REGION,
                ("hostname", "net1"),
                ("service", "neutron-l3-agent"),
                ("id", "agent-1"),
                ("adminState", "up"),
            ],
        ),
        (PLACEMENT_TOTAL, 16.0, &vcpu),
        (PLACEMENT_RESERVED, 0.0, &vcpu),
        (PLACEMENT_RATIO, 4.0, &vcpu),
        ("openstack_placement_resource_usage", 6.0, &vcpu),
        (PLACEMENT_TOTAL, 1024.0, &memory),
        (PLACEMENT_RESERVED, 512.0, &memory),
        (PLACEMENT_RATIO, 1.0, &memory),
        ("openstack_placement_resource_usage", 256.0, &memory),
        (
            "openstack_nova_server_status",
            0.0,
            &[
                REGION,
                ("uuid", "i-1"),
                ("name", "web-1"),
                ("status", "ACTIVE"),
                ("tenant_id", "p1"),
                ("hypervisor_hostname", "compute1"),
                ("flavor_id", "f1"),
                ("team", "web"),
            ],
        ),
        (
            "openstack_nova_server_status",
            0.0,
            &[
                REGION,
                ("uuid", "i-2"),
                ("status", "ERROR"),
                ("tenant_id", "p1"),
            ],
        ),
        (
            "openstack_cinder_volume_gb",
            2.0,
            &[
                REGION,
                ("id", "v-1"),
                ("status", "in-use"),
                ("server_id", "i-1"),
            ],
        ),
        ("openstack_cinder_pool_capacity_total_gb", 100.0, &pool),
        ("openstack_cinder_pool_capacity_free_gb", 40.0, &pool),
        (
            "openstack_neutron_network",
            1.0,
            &[REGION, ("id", "n-1"), ("name", "private")],
        ),
        (
            "openstack_neutron_router",
            1.0,
            &[REGION, ("id", "r-1"), ("status", "ACTIVE")],
        ),
        (
            "openstack_neutron_floating_ip",
            1.0,
            &[REGION, ("id", "fip-1")],
        ),
        (
            "openstack_identity_project_info",
            1.0,
            &[("id", "p1"), ("name", "shop"), ("enabled", "true")],
        ),
    ];
    h.scrape(&CLOUD, readings).await?;

    let cloud = h.row(CLOUD_SQL).await?;
    says(
        &cloud,
        &json!({
            "otelCollectorStatus": "connected", "regionCount": 1, "availabilityZoneCount": 1,
            "hypervisorCount": 1, "instanceCount": 2, "activeInstanceCount": 1, "volumeCount": 1,
            "networkCount": 1, "routerCount": 1, "floatingIpCount": 1, "projectCount": 1,
            "serviceCount": 2, "downServiceCount": 1, "vcpuCapacity": 64, "vcpuAllocated": 6,
            "memoryCapacityBytes": 536_870_912, "memoryAllocatedBytes": 268_435_456,
            "storageCapacityBytes": 107_374_182_400_i64, "storageUsedBytes": 64_424_509_440_i64,
        }),
    );
    let host = h.part("Hypervisor", "RegionOne/compute1").await?;
    says(
        &host,
        &json!({
            "openStackCloudId": text(&cloud, "_id"), "name": "compute1", "regionName": "RegionOne",
            "availabilityZone": "az1", "hypervisorName": "compute1", "status": "up",
            "adminState": "enabled", "vcpuCapacity": 64, "vcpuAllocated": 6,
        }),
    );
    let instance = h.part("Instance", "i-1").await?;
    says(
        &instance,
        &json!({
            "name": "web-1", "status": "ACTIVE", "openStackProjectId": "p1",
            "hypervisorName": "compute1",
            "facts": { "flavorId": "f1", "labels": { "team": "web" } },
        }),
    );
    says(
        &h.part("Api", "RegionOne/network").await?,
        &json!({ "name": "network", "status": "down" }),
    );
    Ok(())
}

#[tokio::test]
async fn a_row_says_when_it_changed_and_lets_go_of_what_is_no_longer_so() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let volume =
        |status: &'static str| [REGION, ("id", "v-1"), ("name", "data"), ("status", status)];
    let attached = [&volume("in-use")[..], &[("server_id", "i-1")]].concat();
    let metric = "openstack_cinder_volume_gb";
    let (first, second_read, third) = (minutes_ago(20), minutes_ago(10), minutes_ago(9));
    h.cloud_at(first, &[(metric, 2.0, &attached)]).await?;
    let row = h.part("Volume", "v-1").await?;
    says(&row["facts"], &json!({ "attachedToInstance": "i-1" }));
    assert!(text(&row, "stateChangedAt").starts_with(&second(first)));

    h.cloud_at(second_read, &[(metric, 2.0, &volume("available"))])
        .await?;
    let row = h.part("Volume", "v-1").await?;
    says(&row, &json!({ "status": "available", "name": "data" }));
    says(&row["facts"], &json!({ "attachedToInstance": null }));
    assert!(text(&row, "stateChangedAt").starts_with(&second(second_read)));

    // One that has not changed is left as it was for a while.
    h.cloud_at(third, &[(metric, 2.0, &volume("available"))])
        .await?;
    let row = h.part("Volume", "v-1").await?;
    assert!(text(&row, "lastSeenAt").starts_with(&second(second_read)));
    // And a batch that comes late writes nothing over a newer one.
    h.cloud_at(first, &[(metric, 2.0, &attached)]).await?;
    says(
        &h.part("Volume", "v-1").await?,
        &json!({ "status": "available" }),
    );
    Ok(())
}

#[tokio::test]
async fn a_service_s_answer_keeps_when_it_answered_before() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (first, next) = (minutes_ago(4), minutes_ago(2));
    let cycle = [REGION, ("refresh_cycle_minutes", "2")];
    h.cloud_at(first, &[("openstack_nova_up", 1.0, &cycle)])
        .await?;
    h.cloud_at(next, &[("openstack_nova_up", 1.0, &cycle)])
        .await?;
    let row = h.part("Api", "RegionOne/compute").await?;
    says(&row["facts"], &json!({ "previousRefreshCycleMinutes": 2 }));
    assert!(text(&row["facts"], "vouchedAt").starts_with(&second(next)));
    assert!(text(&row["facts"], "previousVouchedAt").starts_with(&second(first)));

    // The exporter itself is what fails now.
    let scrape = [REGION, ("openstack_service", "compute")];
    h.cloud_at(Utc::now(), &[("up", 0.0, &scrape)]).await?;
    let row = h.part("Api", "RegionOne/compute").await?;
    says(&row, &json!({ "status": "down" }));
    says(&row["facts"], &json!({ "scrapeFailed": true }));
    Ok(())
}

#[tokio::test]
async fn a_hypervisor_is_put_right_by_what_other_batches_said() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let vcpu = [REGION, ("hostname", "compute1"), ("resourcetype", "VCPU")];
    h.cloud_at(
        minutes_ago(6),
        &[
            (PLACEMENT_RESERVED, 2.0, &vcpu),
            (PLACEMENT_RATIO, 4.0, &vcpu),
        ],
    )
    .await?;
    // Its other half, and its nova-compute, come in batches of their own.
    h.cloud_at(minutes_ago(5), &[(PLACEMENT_TOTAL, 16.0, &vcpu)])
        .await?;
    h.cloud_at(
        minutes_ago(4),
        &[(
            "openstack_nova_agent_state",
            0.0,
            &[
                REGION,
                ("hostname", "compute1.lab.example"),
                ("service", "nova-compute"),
                ("zone", "az1"),
                ("adminState", "disabled"),
                ("disabledReason", "replacing a disk"),
            ],
        )],
    )
    .await?;
    let host = h.part("Hypervisor", "RegionOne/compute1").await?;
    says(
        &host,
        &json!({
            "vcpuCapacity": 56, "status": "down", "adminState": "disabled",
            "disabledReason": "replacing a disk", "availabilityZone": "az1",
        }),
    );
    Ok(())
}

#[tokio::test]
async fn a_router_lets_go_of_the_agents_it_had_and_a_cluster_finds_its_project() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let router = [REGION, ("id", "r-1"), ("status", "ACTIVE")];
    let agent = [
        REGION,
        ("router_id", "r-1"),
        ("l3_agent_id", "agent-1"),
        ("agent_host", "net1"),
        ("agent_alive", "true"),
    ];
    let (named, carried) = (
        "openstack_neutron_router",
        "openstack_neutron_l3_agent_of_router",
    );
    h.cloud_at(
        minutes_ago(30),
        &[(named, 1.0, &router), (carried, 1.0, &agent)],
    )
    .await?;
    // Read without agents too soon after, as one batch may hold only the routers.
    h.cloud_at(minutes_ago(25), &[(named, 1.0, &router)])
        .await?;
    let facts = h.part("Router", "r-1").await?["facts"].clone();
    says(
        &facts["l3Agents"]["agent-1"],
        &json!({ "host": "net1", "isAlive": true }),
    );
    h.cloud_at(minutes_ago(5), &[(named, 1.0, &router)]).await?;
    let facts = h.part("Router", "r-1").await?["facts"].clone();
    assert_eq!(facts.get("l3Agents"), None);
    assert_eq!(facts.get("l3AgentsReportedAt"), None);

    h.cloud_at(
        minutes_ago(3),
        &[(
            "openstack_container_infra_cluster_status",
            1.0,
            &[REGION, ("uuid", "mc-1"), ("stack_id", "st-1")],
        )],
    )
    .await?;
    h.cloud_at(
        minutes_ago(2),
        &[(
            "openstack_heat_stack_status",
            1.0,
            &[REGION, ("id", "st-1"), ("project_id", "p1")],
        )],
    )
    .await?;
    says(
        &h.part("ContainerCluster", "mc-1").await?,
        &json!({ "openStackProjectId": "p1" }),
    );
    Ok(())
}

#[tokio::test]
async fn a_service_the_cloud_may_not_run_is_followed_once_it_answered() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let scrape = [REGION, ("openstack_service", "orchestration")];
    let (up, samples, seconds) = ("up", "scrape_samples_scraped", "scrape_duration_seconds");
    let parts = r#"SELECT * FROM "OpenStackResource" WHERE "projectId" = $1"#;
    h.cloud_at(minutes_ago(9), &[(up, 0.0, &scrape)]).await?;
    assert!(h.rows(parts).await?.is_empty());

    h.cloud_at(minutes_ago(8), &[("openstack_heat_up", 1.0, &[REGION])])
        .await?;
    let empty_at = minutes_ago(7);
    let empty: [Reading<'_>; 3] = [
        (up, 1.0, &scrape),
        (samples, 0.0, &scrape),
        (seconds, 2.5, &scrape),
    ];
    h.cloud_at(empty_at, &empty).await?;
    let nova_at = minutes_ago(7);
    let nova: [Reading<'_>; 1] = [("openstack_nova_up", 1.0, &[REGION])];
    h.cloud_at(nova_at, &nova).await?;
    h.cloud_at(minutes_ago(6), &empty).await?;
    h.cloud_at(minutes_ago(5), &nova).await?;
    let facts = h.part("Api", "RegionOne/orchestration").await?["facts"].clone();
    says(
        &facts,
        &json!({ "collectionSeconds": 2.5, "scrapeFailed": false }),
    );
    assert!(text(&facts, "emptyAnswerSince").starts_with(&second(empty_at)));
    assert!(text(&facts, "coreAnsweredAt").starts_with(&second(nova_at)));

    let failed_at = minutes_ago(5);
    h.cloud_at(failed_at, &[(up, 0.0, &scrape)]).await?;
    let row = h.part("Api", "RegionOne/orchestration").await?;
    says(&row, &json!({ "status": "down" }));
    assert!(text(&row, "stateChangedAt").starts_with(&second(failed_at)));

    h.cloud_at(
        minutes_ago(4),
        &[(up, 1.0, &scrape), (samples, 12.0, &scrape)],
    )
    .await?;
    let facts = h.part("Api", "RegionOne/orchestration").await?["facts"].clone();
    says(
        &facts,
        &json!({ "emptyAnswerSince": null, "coreAnsweredAt": null, "scrapeFailed": false }),
    );
    Ok(())
}

/// The project a stored row is of, by its labels.
fn label<'a>(row: &'a Value, key: &str) -> &'a str {
    text(&row["attributes"], key)
}

#[tokio::test]
async fn a_large_cloud_keeps_its_chosen_projects_series_and_counts_the_rest() -> TestResult {
    on_each_server(a_large_cloud_s_series).await
}

async fn a_large_cloud_s_series(h: Harness) -> TestResult {
    let cloud_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version", "instanceCount", "instanceMetricsOptions")
           VALUES ($1, $2::uuid, 'lab', $1::text, 1, 6000, '{"mode": "selected", "projectIds": ["p1"]}')"#,
    )
    .bind(cloud_id)
    .bind(&h.project_id)
    .execute(&h.pool)
    .await?;
    let server = |id: &'static str, project: &'static str, status: &'static str| {
        [
            REGION,
            ("uuid", id),
            ("tenant_id", project),
            ("status", status),
        ]
    };
    let status = "openstack_nova_server_status";
    let readings: &[Reading<'_>] = &[
        (status, 0.0, &server("i-1", "p1", "ACTIVE")),
        (status, 0.0, &server("i-2", "p2", "ACTIVE")),
        (status, 0.0, &server("i-3", "p2", "ERROR")),
        (
            "openstack_nova_server_local_gb",
            20.0,
            &server("i-1", "p1", "ACTIVE"),
        ),
        (
            "openstack_nova_running_vms",
            3.0,
            &[REGION, ("hostname", "compute1")],
        ),
    ];
    h.scrape(&CLOUD, readings).await?;
    // Every instance is listed, whatever is kept of its series.
    says(&h.row(CLOUD_SQL).await?, &json!({ "instanceCount": 3 }));
    let stored = h.stored("MetricItemV3").await?;
    let mut servers: Vec<&str> = stored
        .iter()
        .filter(|row| text(row, "name") == status)
        .map(|row| label(row, "uuid"))
        .collect();
    servers.sort_unstable();
    assert_eq!(servers, ["i-1", "i-3"]);
    let is_stored = |name: &str| stored.iter().any(|row| text(row, "name") == name);
    assert!(!is_stored("openstack_nova_server_local_gb"));
    assert!(is_stored("openstack_nova_running_vms"));

    let mut counts: Vec<(String, String, Value)> = stored
        .iter()
        .filter(|row| text(row, "name").starts_with("openstack_nova_instances_by_"))
        .map(|row| {
            assert_eq!(text(row, "primaryEntityId"), cloud_id.to_string());
            let of = format!("{}{}", label(row, "status"), label(row, "tenant_id"));
            (text(row, "name").to_string(), of, row["value"].clone())
        })
        .collect();
    counts.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let said: Vec<(&str, &str, Option<f64>)> = counts
        .iter()
        .map(|(name, of, value)| (name.as_str(), of.as_str(), value.as_f64()))
        .collect();
    assert_eq!(
        said,
        [
            ("openstack_nova_instances_by_project", "p1", Some(1.0)),
            ("openstack_nova_instances_by_project", "p2", Some(2.0)),
            ("openstack_nova_instances_by_status", "ACTIVE", Some(2.0)),
            ("openstack_nova_instances_by_status", "ERROR", Some(1.0)),
        ]
    );
    Ok(())
}

const LISTED_INSTANCE: &str = "0a1b2c3d-0000-4000-8000-000000000001";

impl Harness {
    /// The cloud's hypervisor of 16 cores runs one instance of 4.
    async fn one_instance_is_listed(&self) -> TestResult {
        let instance = [
            REGION,
            ("uuid", LISTED_INSTANCE),
            ("tenant_id", "p1"),
            ("status", "ACTIVE"),
            ("hypervisor_hostname", "compute1"),
            ("flavor_id", "f1"),
        ];
        let vcpu = [REGION, ("hostname", "compute1"), ("resourcetype", "VCPU")];
        let listed: &[Reading<'_>] = &[
            ("openstack_nova_server_status", 0.0, &instance),
            (
                "openstack_nova_flavor",
                1.0,
                &[REGION, ("id", "f1"), ("vcpus", "4")],
            ),
            (PLACEMENT_TOTAL, 16.0, &vcpu),
        ];
        self.cloud_at(minutes_ago(5), listed).await?;
        openstack::instances::clear_memory();
        Ok(())
    }

    /// The hypervisor's libvirt exporter is read at `at`: the instance has used `seconds` of CPU.
    async fn libvirt_read(&self, at: DateTime<Utc>, seconds: f64) -> TestResult {
        let exporter = ("openstack_exporter_host", "compute1");
        let domain = ("domain", "instance-00000001");
        let named = [exporter, domain, ("instance_id", LISTED_INSTANCE)];
        let cpu = [exporter, domain];
        self.metrics(vec![json!({
            "resource": { "attributes": attributes(&CLOUD) },
            "scopeMetrics": [{ "scope": { "name": "libvirt" }, "metrics": [
                { "name": "libvirt_domain_openstack_info", "gauge": { "dataPoints": [{
                    "timeUnixNano": nanos(at), "asDouble": 1.0, "attributes": attributes(&named),
                }] } },
                { "name": "libvirt_domain_info_cpu_time_seconds_total", "sum": {
                    "aggregationTemporality": 2, "isMonotonic": true, "dataPoints": [{
                        "timeUnixNano": nanos(at), "asDouble": seconds, "attributes": attributes(&cpu),
                    }],
                } },
            ] }],
        })])
        .await
    }
}

#[tokio::test]
async fn what_the_instances_use_is_worked_out_between_two_reads() -> TestResult {
    on_each_server(what_instances_use).await
}

async fn what_instances_use(h: Harness) -> TestResult {
    h.one_instance_is_listed().await?;
    let (first, next) = (minutes_ago(2), minutes_ago(1));
    h.libvirt_read(first, 100.0).await?;
    h.libvirt_read(next, 220.0).await?;

    let stored = h.stored("MetricItemV3").await?;
    let elapsed = (next.timestamp_millis() - first.timestamp_millis()) as f64 / 1000.0;
    let cores = 120.0 / elapsed;
    for (name, expected) in [
        ("openstack.instance.cpu.usage", cores),
        ("openstack.instance.cpu.utilization", cores / 4.0 * 100.0),
        (
            "openstack.hypervisor.instances.cpu.utilization",
            cores / 16.0 * 100.0,
        ),
        ("openstack.hypervisor.instances.reporting", 1.0),
    ] {
        let newest = stored
            .iter()
            .rev()
            .find(|row| text(row, "name") == name)
            .ok_or_else(|| format!("{name} was not stored"))?;
        let value = newest["value"].as_f64().unwrap_or(f64::NAN);
        assert!(
            (value - expected).abs() < 0.01,
            "{name}: {value}, not {expected}"
        );
        assert_eq!(label(newest, "hostname"), "compute1");
        assert_eq!(label(newest, "openstack.instance.source"), "libvirt");
        if name.starts_with("openstack.instance.") {
            assert_eq!(label(newest, "openstack.instance.id"), LISTED_INSTANCE);
            assert_eq!(label(newest, "openstack.project.id"), "p1");
        }
    }
    // The exporter's own series are stored as they came.
    assert!(stored
        .iter()
        .any(|row| text(row, "name") == "libvirt_domain_info_cpu_time_seconds_total"));
    Ok(())
}

#[tokio::test]
async fn a_cloud_that_keeps_no_instance_stores_none_of_their_series() -> TestResult {
    on_each_server(a_cloud_that_keeps_no_instance).await
}

async fn a_cloud_that_keeps_no_instance(h: Harness) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("projectId", "name", "slug", "version", "instanceMetricsOptions")
           VALUES ($1::uuid, 'lab', $1, 1, '{"mode": "off"}')"#,
    )
    .bind(&h.project_id)
    .execute(&h.pool)
    .await?;
    h.one_instance_is_listed().await?;
    h.libvirt_read(minutes_ago(2), 100.0).await?;
    h.libvirt_read(minutes_ago(1), 220.0).await?;

    let stored = h.stored("MetricItemV3").await?;
    let of_an_instance: Vec<&str> = stored
        .iter()
        .map(|row| text(row, "name"))
        .filter(|name| name.starts_with("openstack.instance.") || name.starts_with("libvirt_"))
        .collect();
    assert_eq!(of_an_instance, Vec::<&str>::new());
    // What they use of the hypervisor together is still known.
    assert!(stored
        .iter()
        .any(|row| text(row, "name") == "openstack.hypervisor.instances.cpu.utilization"));
    Ok(())
}

/// A host's link to the OpenStack cloud it is a part of (`tryLinkHostToOpenStack`).
const LINKED_HOSTS: &str = r#"SELECT LOWER("hostIdentifier") AS "host", "openStackCloudId"::text AS "cloud"
    FROM "Host" WHERE "projectId" = $1 ORDER BY LOWER("hostIdentifier")"#;

const HOST_CPU: [Reading<'static>; 1] = [("system.cpu.utilization", 0.5, &[("state", "user")])];

const INSTANCE_ID: &str = "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b";

impl Harness {
    /// A cloud called `cloud` with a hypervisor of each of `hypervisors` and an instance of
    /// each of `instances`.
    async fn cloud_of(&self, cloud: &str, hypervisors: &[&str], instances: &[&str]) -> TestResult {
        let vcpu: Vec<[(&str, &str); 3]> = hypervisors
            .iter()
            .map(|name| [REGION, ("hostname", *name), ("resourcetype", "VCPU")])
            .collect();
        let servers: Vec<[(&str, &str); 4]> = instances
            .iter()
            .map(|id| {
                [
                    REGION,
                    ("uuid", *id),
                    ("status", "ACTIVE"),
                    ("tenant_id", "p1"),
                ]
            })
            .collect();
        let mut readings: Vec<Reading<'_>> = vcpu
            .iter()
            .map(|labels| (PLACEMENT_TOTAL, 16.0, &labels[..]))
            .collect();
        readings.extend(
            servers
                .iter()
                .map(|labels| ("openstack_nova_server_status", 0.0, &labels[..])),
        );
        self.scrape(&[("openstack.cloud.name", cloud)], &readings)
            .await
    }

    /// The id of the project's cloud called `name`.
    async fn cloud_id(&self, name: &str) -> Result<String, Box<dyn std::error::Error>> {
        let cloud = self
            .row(&format!(
                r#"SELECT "_id"::text AS "id" FROM "OpenStackCloud"
                   WHERE "projectId" = $1 AND "name" = '{name}'"#
            ))
            .await?;
        Ok(text(&cloud, "id").to_string())
    }
}

#[tokio::test]
async fn a_host_that_is_a_hypervisor_or_an_instance_is_linked_to_its_cloud() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.cloud_of("lab", &["compute1"], &[INSTANCE_ID]).await?;
    let lab = h.cloud_id("lab").await?;

    // The hypervisor's agent reports its full name; the guest's says which instance it is in
    // its host.id, of any case; a host that is no part of the cloud is linked to nothing.
    h.scrape(&[("host.name", "compute1.lab.example")], &HOST_CPU)
        .await?;
    let upper = INSTANCE_ID.to_uppercase();
    h.scrape(
        &[("host.name", "web-1"), ("host.id", upper.as_str())],
        &HOST_CPU,
    )
    .await?;
    h.scrape(&[("host.name", "db-1")], &HOST_CPU).await?;
    assert_eq!(
        h.rows(LINKED_HOSTS).await?,
        vec![
            json!({"host": "compute1.lab.example", "cloud": lab}),
            json!({"host": "db-1", "cloud": null}),
            json!({"host": "web-1", "cloud": lab}),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_host_is_never_linked_to_a_cloud_on_a_guess() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let other_instance = "9a8b7c6d-5e4f-4a3b-9c2d-1e0f9a8b7c6d";
    // compute1 is a hypervisor of two clouds, and so is the instance compute2's host.id names.
    h.cloud_of(
        "lab",
        &["compute1", "compute2", "compute3"],
        &[other_instance],
    )
    .await?;
    h.cloud_of("dr", &["compute1"], &[other_instance]).await?;
    let lab = h.cloud_id("lab").await?;

    h.scrape(&[("host.name", "compute1")], &HOST_CPU).await?;
    // A UUID two clouds hold says this host is an instance, only not which: its name, that of
    // the one hypervisor called compute2, settles nothing.
    h.scrape(
        &[("host.name", "compute2"), ("host.id", other_instance)],
        &HOST_CPU,
    )
    .await?;
    // So that host is no rival of compute2.lab.example for the machine compute2 is.
    h.scrape(&[("host.name", "compute2.lab.example")], &HOST_CPU)
        .await?;
    // Two hosts could be the machine compute3 is, so the hypervisor is neither of them: one
    // added by hand before the other reports.
    sqlx::query(
        r#"INSERT INTO "Host" ("projectId", "name", "slug", "hostIdentifier", "version")
           VALUES ($1::uuid, 'compute3.lab.example', 'compute3-lab-example', 'compute3.lab.example', 1)"#,
    )
    .bind(&h.project_id)
    .execute(&h.pool)
    .await?;
    h.scrape(&[("host.name", "compute3")], &HOST_CPU).await?;
    assert_eq!(
        h.rows(LINKED_HOSTS).await?,
        vec![
            json!({"host": "compute1", "cloud": null}),
            json!({"host": "compute2", "cloud": null}),
            json!({"host": "compute2.lab.example", "cloud": lab}),
            json!({"host": "compute3", "cloud": null}),
            json!({"host": "compute3.lab.example", "cloud": null}),
        ]
    );

    // Once one of the two is archived, the machine has one host left, linked on its next
    // look; a link set already, as a person chose it, is never changed.
    let store = PgTelemetryServiceStore::new(h.pool.clone());
    let host_id = |name: &'static str| {
        let h = &h;
        async move {
            let row = h
                .row(&format!(
                    r#"SELECT "_id"::text AS "id" FROM "Host"
                       WHERE "projectId" = $1 AND "hostIdentifier" = '{name}'"#
                ))
                .await?;
            Ok::<String, Box<dyn std::error::Error>>(text(&row, "id").to_string())
        }
    };
    sqlx::query(r#"UPDATE "Host" SET "isArchived" = true WHERE "hostIdentifier" = 'compute3'"#)
        .execute(&h.pool)
        .await?;
    let compute3 = host_id("compute3.lab.example").await?;
    assert!(
        store
            .link_host_to_openstack(&h.project_id, &compute3, "compute3.lab.example", None)
            .await?
    );
    let compute1 = host_id("compute1").await?;
    sqlx::query(r#"UPDATE "Host" SET "openStackCloudId" = $1::uuid WHERE "_id" = $2::uuid"#)
        .bind(&lab)
        .bind(&compute1)
        .execute(&h.pool)
        .await?;
    assert!(
        store
            .link_host_to_openstack(&h.project_id, &compute1, "compute1", None)
            .await?
    );
    assert_eq!(
        h.rows(LINKED_HOSTS).await?,
        vec![
            json!({"host": "compute1", "cloud": lab}),
            json!({"host": "compute2", "cloud": null}),
            json!({"host": "compute2.lab.example", "cloud": lab}),
            json!({"host": "compute3", "cloud": null}),
            json!({"host": "compute3.lab.example", "cloud": lab}),
        ]
    );

    // A host that is gone is linked to nothing.
    sqlx::query(r#"UPDATE "Host" SET "deletedAt" = NOW(), "openStackCloudId" = NULL"#)
        .execute(&h.pool)
        .await?;
    assert!(
        !store
            .link_host_to_openstack(&h.project_id, &compute3, "compute3.lab.example", None)
            .await?
    );
    Ok(())
}

/// The edges Topology draws to a cloud's parts: (from, to, how).
const OPENSTACK_EDGES: &str = r#"SELECT f."entityType" AS "from", t."entityType" AS "to",
        r."relationshipType" AS "how"
    FROM "InventoryItemRelationship" AS r
    JOIN "InventoryItem" AS f ON f."projectId" = r."projectId" AND f."entityKey" = r."fromEntityKey"
    JOIN "InventoryItem" AS t ON t."projectId" = r."projectId" AND t."entityKey" = r."toEntityKey"
    WHERE r."projectId" = $1 AND t."entityType" LIKE 'openstack.%' AND r."deletedAt" IS NULL
    ORDER BY 1, 2, 3"#;

#[tokio::test]
async fn a_linked_host_s_services_are_drawn_under_its_instance() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.cloud_of("lab", &["compute1"], &[INSTANCE_ID]).await?;

    // The guest's own agent: linked, and its instance drawn in its cloud.
    h.scrape(
        &[("host.name", "web-1"), ("host.id", INSTANCE_ID)],
        &HOST_CPU,
    )
    .await?;
    assert_eq!(
        h.rows(OPENSTACK_EDGES).await?,
        vec![json!({"from": "openstack.instance", "to": "openstack.cloud", "how": "member-of"})]
    );

    // A service that runs on it, as its own telemetry says: on the host's next window, the
    // service is drawn on the instance too.
    h.scrape(
        &[("service.name", "checkout"), ("host.name", "web-1")],
        &HOST_CPU,
    )
    .await?;
    let host = h
        .row(r#"SELECT "_id"::text AS "id" FROM "Host" WHERE "projectId" = $1"#)
        .await?;
    PgTelemetryServiceStore::new(h.pool.clone())
        .place_host_in_topology(&h.project_id, text(&host, "id"), "web-1")
        .await?;
    assert_eq!(
        h.rows(OPENSTACK_EDGES).await?,
        vec![
            json!({"from": "openstack.instance", "to": "openstack.cloud", "how": "member-of"}),
            json!({"from": "service", "to": "openstack.instance", "how": "hosted-on"}),
        ]
    );
    Ok(())
}
