//! What an OpenStack cloud and the pages of the other products say of each other, through the
//! routes and a real database: where a host, a Kubernetes node and a service run, which Kubernetes
//! cluster a Magnum cluster is, and which Ceph cluster a Cinder pool is on.
//!
//! `openstack_links.json` holds what these pages are answered. The Dashboard's own test
//! (`RustOpenStackPagesGuard.test.ts`) holds the names in it to the types the pages read them as.

use super::openstack_installation::{Installation, TestResult, CLOUD, OPERATOR, OWNER, PROJECT};
use chrono::Utc;
use ou_db_pg::testing::fresh_pool;
use ou_telemetry::inventory::openstack::{CloudSnapshot, OpenStackInventory};
use ou_telemetry::inventory::snapshot::Reading;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_testkit::or_skip;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Somebody who may read hosts, services and Kubernetes clusters, and no cloud.
const DEVELOPER: &str = "11000000-0000-4000-8000-000000000003";
/// Somebody who may change a cloud, and read no Ceph cluster.
const CLOUD_ADMIN: &str = "11000000-0000-4000-8000-000000000004";
/// A second cloud of the project, which holds a copy of an instance of the first.
const COPY: Uuid = Uuid::from_u128(0x20000000_0000_4000_8000_000000000002);

#[derive(Deserialize)]
struct Fixture {
    /// Where things run, which Kubernetes cluster a Magnum cluster is, and what the failure of a
    /// host takes with it.
    places: Vec<Asked>,
    /// The Ceph cluster of a Cinder pool.
    ceph: Vec<Asked>,
}

/// What a page asks, and what it is answered.
#[derive(Deserialize)]
struct Asked {
    /// The route, and what it is asked about.
    path: String,
    body: Value,
    answer: Value,
}

fn fixture() -> TestResult<Fixture> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/openstack_links.json"
    ))?)
}

/// The ID of the row that a test numbers.
fn id(table: u32, number: u32) -> String {
    Uuid::from_u128(
        (u128::from(table) << 96) | 0x0000_0000_4000_8000_0000_0000_0000 | u128::from(number),
    )
    .to_string()
}
const HOST: u32 = 0x30000000;
const KUBERNETES: u32 = 0x40000000;
const SERVICE: u32 = 0x50000000;
const CEPH: u32 = 0x60000000;
const INSTANCE: u32 = 0xa0000000;

fn instance(number: u32) -> String {
    id(INSTANCE, number)
}

impl Installation {
    async fn hold(&self, asked: Vec<Asked>) -> TestResult {
        let mut wrong = Vec::new();
        for one in asked {
            let (status, answer) = self.ask_of(OWNER, &one.path, one.body.clone()).await?;
            if status != 200 || answer != one.answer {
                wrong.push(format!(
                    "{} {}\n  is: {status} {answer}\n  not {}",
                    one.path, one.body, one.answer
                ));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        Ok(())
    }

    /// The inventory of the two clouds.
    async fn add_clouds(&self) -> TestResult {
        self.add_cloud(COPY, "Copied Cloud").await?;
        let hypervisor = |region: &str, name: &str| {
            json!({ "kind": "Hypervisor", "externalId": format!("{region}/{name}"), "name": name,
                    "hypervisorName": name, "regionName": region, "availabilityZone": "az-1",
                    "status": "up" })
        };
        let server = |number: u32, name: &str, region: &str, host: &str| {
            json!({ "kind": "Instance", "externalId": instance(number), "name": name,
                    "regionName": region, "availabilityZone": "az-1", "hypervisorName": host,
                    "openStackProjectId": "project-web", "status": "ACTIVE" })
        };
        let magnum = |name: &str, stack: &str| {
            json!([
                { "kind": "Stack", "externalId": format!("stack-of-{name}"), "name": stack,
                  "regionName": "RegionOne", "status": "CREATE_COMPLETE" },
                { "kind": "ContainerCluster", "externalId": format!("magnum-{name}"), "name": name,
                  "regionName": "RegionOne", "status": "UPDATE_COMPLETE",
                  "facts": { "stackId": format!("stack-of-{name}"), "masterCount": 1,
                             "nodeCount": 2 } }
            ])
        };
        let parts = json!([
            { "kind": "Project", "externalId": "project-web", "name": "web" },
            hypervisor("RegionOne", "compute-01"),
            hypervisor("RegionOne", "compute-02.dc1.example.com"),
            // One name in two regions, and one that two machines answer to.
            hypervisor("RegionOne", "compute-03"),
            hypervisor("RegionTwo", "compute-03"),
            hypervisor("RegionOne", "compute-04"),
            server(1, "web-1", "RegionOne", "compute-01"),
            server(2, "db-1", "RegionTwo", "compute-03"),
            server(3, "restored", "RegionOne", "compute-01"),
            server(11, "shop-x7-master-0", "RegionOne", "compute-01"),
            server(12, "shop-x7-node-0", "RegionOne", "compute-01"),
            server(13, "shop-x7-node-1", "RegionOne", "compute-02.dc1.example.com"),
            server(21, "stock-y8-master-0", "RegionOne", "compute-01"),
            server(22, "stock-y8-node-0", "RegionOne", "compute-01"),
        ]);
        self.add_parts(CLOUD, &parts).await?;
        self.add_parts(CLOUD, &magnum("shop", "shop-x7")).await?;
        self.add_parts(CLOUD, &magnum("stock", "stock-y8")).await?;
        self.add_parts(
            COPY,
            &json!([server(3, "restored", "RegionOne", "compute-09")]),
        )
        .await
    }

    /// Hosts, as their agents report them, and what ingest linked to a cloud.
    async fn add_hosts(&self) -> TestResult {
        let host = |number: u32, identifier: &str, host_id: Option<String>, cloud: Option<Uuid>| {
            json!({ "_id": id(HOST, number), "name": format!("Host {number}"),
                    "slug": format!("host-{number}"), "hostIdentifier": identifier,
                    "hostId": host_id, "openStackCloudId": cloud })
        };
        let rows = json!([
            // A guest that is called something else than its instance.
            host(
                1,
                "app-server-17",
                Some(instance(1).to_uppercase()),
                Some(CLOUD)
            ),
            host(2, "db.example.com", Some(instance(2)), Some(CLOUD)),
            host(3, "restored", Some(instance(3)), Some(CLOUD)),
            // Machines of hypervisors, by a longer and by a shorter name than Nova's.
            host(4, "compute-01.dc1.example.com", None, Some(CLOUD)),
            host(5, "Compute-02", None, Some(CLOUD)),
            host(6, "compute-03", None, Some(CLOUD)),
            host(7, "compute-04.a.example.com", None, Some(CLOUD)),
            host(8, "compute-04.b.example.com", None, Some(CLOUD)),
            host(9, "laptop", Some(instance(1)), None),
        ]);
        self.add_rows("Host", rows).await
    }

    /// Kubernetes clusters: one that Magnum built, one of many machines and one of a few more.
    async fn add_kubernetes(&self) -> TestResult {
        let cluster = |number: u32, identifier: &str| {
            json!({ "_id": id(KUBERNETES, number), "name": format!("{identifier} cluster"),
                    "slug": format!("kubernetes-{number}"), "clusterIdentifier": identifier })
        };
        let node = |cluster: u32, name: &str, spec: Value| {
            json!({ "kubernetesClusterId": id(KUBERNETES, cluster), "kind": "Node", "name": name,
                    "spec": spec, "lastSeenAt": "2026-12-01T11:59:00Z" })
        };
        let on =
            |number: u32| json!({ "providerID": format!("openstack:///{}", instance(number)) });
        self.add_rows(
            "KubernetesCluster",
            json!([
                cluster(1, "Shop"),
                cluster(2, "Office"),
                cluster(3, "Office-2")
            ]),
        )
        .await?;
        self.add_rows(
            "KubernetesResource",
            json!([
                node(1, "shop-master", on(11)),
                node(1, "shop-node-a", on(12)),
                node(
                    1,
                    "shop-node-b",
                    json!({ "providerID": format!("openstack://RegionOne/{}", instance(13)) })
                ),
                node(1, "joined-by-hand", json!({})),
                node(2, "office-web", on(1)),
                node(2, "office-restored", on(3)),
                node(2, "office-stock", on(21)),
                node(3, "office-2-stock", on(22)),
            ]),
        )
        .await
    }

    /// Services, and what their telemetry says they run on.
    async fn add_services(&self) -> TestResult {
        let service = |number: u32, name: &str, telemetry_name: Option<&str>| {
            json!({ "_id": id(SERVICE, number), "name": name, "slug": format!("service-{number}"),
                    "telemetryServiceName": telemetry_name })
        };
        self.add_rows(
            "Service",
            json!([
                // Renamed since it was first reported.
                service(1, "Shop checkout", Some("Checkout")),
                service(2, "billing", None),
                // Two instances have its name in their own.
                service(3, "stock", None),
            ]),
        )
        .await?;
        let item = |key: &str, of: &str, says: Value, also: Value| {
            json!({ "entityKey": key, "entityType": of, "displayName": key,
                    "source": "discovered", "identifyingAttributes": says,
                    "descriptiveAttributes": also })
        };
        let host =
            |key: &str, name: &str| item(key, "host", json!({ "host.name": name }), json!({}));
        let node = |key: &str, cluster: &str, name: &str| {
            let says = json!({ "k8s.cluster.name": cluster, "k8s.node.name": name });
            item(key, "k8s.node", says, json!({}))
        };
        self.add_rows(
            "InventoryItem",
            json!([
                item(
                    "checkout",
                    "service",
                    json!({ "service.name": "checkout" }),
                    json!({})
                ),
                item(
                    "billing",
                    "service",
                    json!({ "service.name": "billing" }),
                    json!({})
                ),
                host("app", "app-server-17"),
                host("metal", "compute-01.dc1.example.com"),
                host("left", "compute-02"),
                // A host that OneUptime does not know but for this service's own words.
                item(
                    "quiet",
                    "host",
                    json!({ "host.name": "quiet.example.com" }),
                    json!({ "host.id": instance(2) })
                ),
                item(
                    "pod-1",
                    "k8s.pod",
                    json!({ "k8s.pod.name": "checkout-1" }),
                    json!({})
                ),
                item(
                    "pod-2",
                    "k8s.pod",
                    json!({ "k8s.pod.name": "checkout-2" }),
                    json!({})
                ),
                item(
                    "pod-3",
                    "k8s.pod",
                    json!({ "k8s.pod.name": "checkout-3" }),
                    json!({})
                ),
                node("node-a", "shop", "shop-node-a"),
                node("node-b", "shop", "shop-node-b"),
                node("node-web", "office", "office-web"),
            ]),
        )
        .await?;
        let on = |from: &str, to: &str, how: &str, at: &str| {
            json!({ "fromEntityKey": from, "toEntityKey": to, "relationshipType": how,
                    "lastSeenAt": at })
        };
        let now = "2026-12-01T11:30:00Z";
        self.add_rows(
            "InventoryItemRelationship",
            json!([
                on("checkout", "app", "hosted-on", now),
                on("checkout", "metal", "hosted-on", "2026-11-30T12:30:00Z"),
                // It left this host the day before yesterday.
                on("checkout", "left", "hosted-on", "2026-11-30T11:30:00Z"),
                on("checkout", "pod-1", "runs-on", now),
                on("pod-1", "node-a", "runs-on", now),
                // The node of this pod is the instance that is `app-server-17` too.
                on("checkout", "pod-2", "runs-on", now),
                on("pod-2", "node-web", "runs-on", now),
                // And this pod is gone for two hours.
                on("checkout", "pod-3", "runs-on", "2026-12-01T10:00:00Z"),
                on("pod-3", "node-b", "runs-on", now),
                on("billing", "quiet", "hosted-on", now),
            ]),
        )
        .await
    }
}

/// Where a host, a node and a service run is said where something but a likeness of names says it,
/// and never on a guess; and so is which Kubernetes cluster a Magnum cluster is, from both ends.
#[tokio::test]
async fn where_something_runs_is_said_from_what_it_says_itself_and_not_on_a_guess() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.add_clouds().await?;
    here.add_hosts().await?;
    here.add_kubernetes().await?;
    here.add_services().await?;
    here.hold(fixture()?.places).await
}

/// A link names both of its ends, so who may not read one of them is told of none.
#[tokio::test]
async fn a_link_is_told_to_who_may_read_both_of_its_ends() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.add_person(
        DEVELOPER,
        &["ReadHost", "ReadService", "ReadKubernetesCluster"],
    );
    here.add_clouds().await?;
    here.add_hosts().await?;
    here.add_kubernetes().await?;
    here.add_services().await?;

    // The product's page is there, and says nothing of a cloud that its reader may not see.
    let shop = id(KUBERNETES, 1);
    for (path, body, answer) in [
        (
            format!("placement-of-host/{}", id(HOST, 1)),
            json!({}),
            json!({ "placement": null }),
        ),
        (
            format!("placement-of-service/{}", id(SERVICE, 1)),
            json!({}),
            json!({ "placements": [] }),
        ),
        (
            format!("placement-of-kubernetes-node/{shop}"),
            json!({ "nodeName": "shop-node-a" }),
            json!({ "placement": null }),
        ),
        (
            format!("magnum-cluster-of-kubernetes-cluster/{shop}"),
            json!({}),
            json!({ "link": null }),
        ),
    ] {
        assert_eq!(
            here.ask_of(DEVELOPER, &path, body).await?,
            (200, answer),
            "{path}"
        );
    }
    // And the cloud's page says nothing of what is not its reader's to see.
    let machine = json!({ "machineName": "compute-01" });
    assert_eq!(
        here.ask_as(OPERATOR, "host-of-machine", machine).await?,
        (200, json!({ "host": null }))
    );
    let magnum = json!({ "externalId": "magnum-shop" });
    assert_eq!(
        here.ask_as(OPERATOR, "kubernetes-cluster-of-magnum-cluster", magnum)
            .await?,
        (200, json!({ "link": null }))
    );
    for route in ["placement-of-host", "placement-of-service"] {
        let path = format!("{route}/{}", id(HOST, 1));
        let (status, refusal) = here.ask_of(OPERATOR, &path, json!({})).await?;
        assert!((400..500).contains(&status), "{route}: {status} {refusal}");
    }
    Ok(())
}

#[tokio::test]
async fn what_is_not_there_or_not_named_is_said() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.add_kubernetes().await?;
    let nobody = id(HOST, 99);
    for (path, body, status, message) in [
        (
            format!("placement-of-host/{nobody}"),
            json!({}),
            404,
            "Host not found",
        ),
        (
            format!("placement-of-service/{nobody}"),
            json!({}),
            404,
            "Service not found",
        ),
        (
            format!("placement-of-kubernetes-node/{nobody}"),
            json!({ "nodeName": "a" }),
            404,
            "Kubernetes cluster not found",
        ),
        (
            format!("placement-of-kubernetes-node/{}", id(KUBERNETES, 1)),
            json!({}),
            400,
            "nodeName is required",
        ),
        (
            format!("host-of-machine/{CLOUD}"),
            json!({}),
            400,
            "machineName is required",
        ),
        (
            format!("reach-of-instance/{CLOUD}"),
            json!({}),
            400,
            "instanceId is required",
        ),
        (
            format!("kubernetes-cluster-of-magnum-cluster/{CLOUD}"),
            json!({}),
            400,
            "externalId is required",
        ),
        (
            format!("storage-pool-ceph/{CLOUD}"),
            json!({ "externalId": "no-such-pool" }),
            404,
            "That pool is not in this cloud's inventory",
        ),
        (
            format!("storage-pool-ceph-confirm/{CLOUD}"),
            json!({ "externalId": "no-such-pool" }),
            400,
            "Choose a Ceph cluster, or say it isn't on Ceph",
        ),
        (
            format!("storage-pool-ceph-confirm/{CLOUD}"),
            json!({ "externalId": "no-such-pool", "isNotCeph": true }),
            404,
            "That pool or that Ceph cluster is not in this project",
        ),
        (
            format!("storage-pool-ceph-confirm/{CLOUD}"),
            json!({ "externalId": "no-such-pool", "forget": true }),
            404,
            "That pool is not in this project",
        ),
    ] {
        let (answered, refusal) = here.ask_of(OWNER, &path, body).await?;
        assert_eq!(answered, status, "{path}: {refusal}");
        assert!(refusal.to_string().contains(message), "{path}: {refusal}");
    }
    Ok(())
}

impl Installation {
    /// Two Ceph clusters, of which one is not heard from, and the Cinder pools of a cloud.
    async fn add_ceph(&self) -> TestResult {
        self.add_rows(
            "CephCluster",
            json!([
                { "_id": id(CEPH, 1), "name": "ceph-a", "slug": "ceph-a",
                  "fsid": "0b7e4f2a-3c1d-4e5f-8a9b-1c2d3e4f5a6b", "healthStatus": 2,
                  "capacityUsedPercent": 81.5, "lastSeenAt": "2026-12-01T11:50:00Z" },
                { "_id": id(CEPH, 2), "name": "ceph-b", "slug": "ceph-b", "healthStatus": 2,
                  "capacityUsedPercent": 12.5, "lastSeenAt": "2026-12-01T11:40:00Z" }
            ]),
        )
        .await?;
        let ceph_pool = |cluster: u32, name: &str| {
            json!({ "cephClusterId": id(CEPH, cluster), "kind": "Pool", "name": name,
                    "externalId": name, "lastSeenAt": "2026-12-01T11:50:00Z" })
        };
        self.add_rows(
            "CephResource",
            json!([
                ceph_pool(1, "volumes"),
                ceph_pool(1, "images"),
                ceph_pool(2, "ssd"),
                ceph_pool(2, "images"),
            ]),
        )
        .await?;
        let pool = |name: &str, facts: Value| {
            json!({ "kind": "StoragePool", "externalId": name, "name": format!("host@rbd#{name}"),
                    "regionName": "RegionOne", "status": "up", "facts": facts,
                    "diskCapacityBytes": 1000, "diskAllocatedBytes": 100 })
        };
        let parts = json!([
            // Its driver names the cluster.
            pool(
                "volumes",
                json!({ "cephFsid": "0B7E4F2A-3C1D-4E5F-8A9B-1C2D3E4F5A6B",
                                    "cephPool": "volumes" })
            ),
            pool("ssd", json!({ "backend": "rbd" })),
            // Both clusters have a pool of this name.
            pool("images", json!({})),
        ]);
        self.add_parts(CLOUD, &parts).await
    }

    async fn state_of(&self, pool: &str) -> TestResult<(Value, Value)> {
        let page = self
            .ask("storage-pool-ceph", json!({ "externalId": pool }))
            .await?;
        Ok((
            page["link"]["state"].clone(),
            page["link"]["clusterId"].clone(),
        ))
    }
}

/// A pool's page says which Ceph cluster it is on and how sure that is, and keeps what somebody
/// answers until they take it back.
#[tokio::test]
async fn a_pool_s_ceph_cluster_is_suggested_chosen_and_taken_back() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    let on = |cluster: u32| json!(id(CEPH, cluster));
    here.add_parts(
        CLOUD,
        &json!([{ "kind": "StoragePool", "externalId": "lvm", "name": "host@lvm#lvm" }]),
    )
    .await?;
    assert_eq!(
        here.state_of("lvm").await?,
        (json!("no-clusters"), Value::Null)
    );

    here.add_ceph().await?;
    here.hold(fixture()?.ceph).await?;
    assert_eq!(here.state_of("ssd").await?, (json!("suggested"), on(2)));

    let confirm = "storage-pool-ceph-confirm";
    for (answer, state, cluster) in [
        (json!({ "cephClusterId": id(CEPH, 1) }), "confirmed", on(1)),
        (json!({ "isNotCeph": true }), "not-ceph", Value::Null),
        (json!({ "cephClusterId": id(CEPH, 2) }), "confirmed", on(2)),
        (json!({ "forget": true }), "suggested", on(2)),
    ] {
        let mut body = answer.clone();
        body["externalId"] = json!("ssd");
        assert_eq!(here.ask(confirm, body).await?, json!({}), "{answer}");
        assert_eq!(
            here.state_of("ssd").await?,
            (json!(state), cluster),
            "{answer}"
        );
    }
    // What the collection said of the pool is still there, and nothing else is.
    let facts: Value =
        sqlx::query_scalar(r#"SELECT "facts" FROM "OpenStackResource" WHERE "externalId" = 'ssd'"#)
            .fetch_one(&here.pool)
            .await?;
    assert_eq!(facts, json!({ "backend": "rbd" }));

    // A cluster of another project is none.
    let elsewhere = json!({ "externalId": "ssd", "cephClusterId": id(CEPH, 99) });
    let (status, refusal) = here.ask_as(OWNER, confirm, elsewhere).await?;
    assert_eq!(status, 404, "{refusal}");
    // One that is deleted is no answer any more: the pool asks again.
    let chosen = json!({ "externalId": "volumes", "cephClusterId": id(CEPH, 2) });
    here.ask(confirm, chosen).await?;
    assert_eq!(here.state_of("volumes").await?, (json!("confirmed"), on(2)));
    sqlx::query(r#"UPDATE "CephCluster" SET "deletedAt" = NOW() WHERE name = 'ceph-b'"#)
        .execute(&here.pool)
        .await?;
    assert_eq!(here.state_of("volumes").await?, (json!("from-fsid"), on(1)));
    Ok(())
}

/// The next reading of a pool brings what Cinder says of it, and leaves what somebody said.
#[tokio::test]
async fn a_new_collection_of_a_pool_keeps_what_somebody_chose() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.add_ceph().await?;
    let part = json!({ "kind": "StoragePool", "externalId": "RegionOne/host@rbd#volumes",
                       "name": "host@rbd#volumes", "regionName": "RegionOne" });
    here.add_parts(CLOUD, &json!([part])).await?;
    let page = "RegionOne/host@rbd#volumes";
    let chosen = json!({ "externalId": page, "cephClusterId": id(CEPH, 2) });
    here.ask("storage-pool-ceph-confirm", chosen).await?;

    let labels = [
        ("openstack.region.name", "RegionOne"),
        ("name", "host@rbd#volumes"),
        ("ceph_fsid", "0b7e4f2a-3c1d-4e5f-8a9b-1c2d3e4f5a6b"),
        ("ceph_pool", "volumes"),
    ]
    .map(|(key, value)| KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    });
    let mut cloud = CloudSnapshot::default();
    cloud.observe(&Reading {
        scope: "",
        metric: "openstack_cinder_pool_capacity_total_gb",
        value: 100.0,
        observed_at: Utc::now(),
        is_stale: false,
        labels: &labels,
    });
    OpenStackInventory {
        clouds: BTreeMap::from([(CLOUD.to_string(), cloud)]),
    }
    .flush(&here.pool, &PROJECT.to_string())
    .await;

    let fsid: Option<String> = sqlx::query_scalar(
        r#"SELECT "facts"->>'cephFsid' FROM "OpenStackResource" WHERE "externalId" = $1"#,
    )
    .bind(page)
    .fetch_one(&here.pool)
    .await?;
    assert!(fsid.is_some(), "the collection was not written");
    let chosen = (json!("confirmed"), json!(id(CEPH, 2)));
    assert_eq!(here.state_of(page).await?, chosen);
    // Without it, the pool is on the cluster that Cinder names.
    let forget = json!({ "externalId": page, "forget": true });
    here.ask("storage-pool-ceph-confirm", forget).await?;
    let named = (json!("from-fsid"), json!(id(CEPH, 1)));
    assert_eq!(here.state_of(page).await?, named);
    Ok(())
}

/// A Ceph cluster's trouble is the trouble of the pools that are on it, for those who may read
/// that cluster.
#[tokio::test]
async fn a_pool_on_a_ceph_cluster_in_trouble_needs_attention() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    here.add_person(
        CLOUD_ADMIN,
        &[
            "ReadOpenStackCloud",
            "EditOpenStackCloud",
            "ReadOpenStackResource",
        ],
    );
    here.add_ceph().await?;
    here.ask(
        "storage-pool-ceph-confirm",
        json!({ "externalId": "images", "cephClusterId": id(CEPH, 2) }),
    )
    .await?;
    let status_of = |page: &Value| -> Vec<(Value, Value)> {
        page["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| {
                (
                    row["externalId"].clone(),
                    row["facts"]["cephStatus"].clone(),
                )
            })
            .collect()
    };
    let owner = here.ask("needs-attention", json!({})).await?;
    let of = |cluster: u32, name: &str, health: Value| json!({ "clusterId": id(CEPH, cluster), "clusterName": name, "healthStatus": health });
    assert_eq!(
        status_of(&owner),
        [
            // Nothing is known of how this one is now.
            (json!("images"), of(2, "ceph-b", Value::Null)),
            (json!("volumes"), of(1, "ceph-a", json!(2))),
        ]
    );

    let (_, admin) = here
        .ask_as(CLOUD_ADMIN, "needs-attention", json!({}))
        .await?;
    assert_eq!(
        status_of(&admin),
        [
            (json!("images"), Value::Null),
            (json!("volumes"), Value::Null)
        ]
    );
    let page = json!({ "externalId": "volumes" });
    let (_, admin) = here.ask_as(CLOUD_ADMIN, "storage-pool-ceph", page).await?;
    assert_eq!(
        admin,
        json!({
            "link": { "state": "no-clusters", "clusterId": null, "clusterName": null,
                      "cephPoolName": null },
            "clusters": [], "health": null, "capacityUsedPercent": null,
        })
    );
    // Who may not read a cluster cannot choose it, and can say that a pool is on none.
    let confirm = "storage-pool-ceph-confirm";
    let choose = json!({ "externalId": "ssd", "cephClusterId": id(CEPH, 2) });
    assert_eq!(here.ask_as(CLOUD_ADMIN, confirm, choose).await?.0, 404);
    let none = json!({ "externalId": "ssd", "isNotCeph": true });
    assert_eq!(
        here.ask_as(CLOUD_ADMIN, confirm, none.clone()).await?.0,
        200
    );
    // It takes the right to change the cloud.
    let (status, refusal) = here.ask_as(OPERATOR, confirm, none).await?;
    assert!((400..500).contains(&status), "{status} {refusal}");
    Ok(())
}
