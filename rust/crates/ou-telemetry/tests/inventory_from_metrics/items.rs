//! The items of Inventory that telemetry tells of: each is the one Node registered, found by its
//! key, with the custom fields people filled in.

use crate::harness::{harness, harness_of, nanos, text, Harness, TestResult};
use chrono::Utc;
use ou_db_pg::query::column_expr_sql;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// The project whose items `node_inventory_items.json` holds, as Node's own functions made them.
const NODE_S_PROJECT: &str = "5b8d1c1e-0d62-4a4e-9a52-0d1f1a4b7c11";

const VCENTER: (&str, &str) = ("vmware.vcenter.name", "VC-1");

#[derive(Deserialize)]
struct Node {
    resources: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    resource: Value,
    entities: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    r#type: String,
    key: String,
    identity: Value,
    /// What Node called the item; none of what it made no item of.
    name: Option<String>,
}

/// Resources of these attributes, each with one reading.
fn readings<'a>(resources: impl IntoIterator<Item = &'a Value>) -> Vec<Value> {
    let point = json!({ "timeUnixNano": nanos(Utc::now()), "asDouble": 1.0 });
    let metric = json!({ "name": "up", "gauge": { "dataPoints": [point] } });
    resources
        .into_iter()
        .map(|attributes| {
            json!({
                "resource": { "attributes": attributes },
                "scopeMetrics": [{ "metrics": [metric] }],
            })
        })
        .collect()
}

impl Harness {
    /// One reading of a resource, after every fence has opened again.
    async fn report(&mut self, resource: &[(&str, &str)]) -> TestResult {
        self.restart()?;
        self.metrics(readings([&crate::harness::attributes(resource)]))
            .await
    }

    /// An item as Node wrote it, last seen three hours ago. A person called it `name` or left
    /// the name Node gave it, and filled in its owner.
    async fn item_of_node(&self, item: &Item, name: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "InventoryItem"
                   ("version", "projectId", "entityType", "entityKey", "displayName",
                    "identifyingAttributes", "source", "firstSeenAt", "lastSeenAt",
                    "coarseLastSeenAt", "customFields")
               VALUES (1, $1::uuid, $2, $3, $4, $5, 'discovered', NOW() - INTERVAL '90 days',
                       NOW() - INTERVAL '3 hours', NOW() - INTERVAL '3 hours', $6)"#,
        )
        .bind(&self.project_id)
        .bind(&item.r#type)
        .bind(&item.key)
        .bind(name)
        .bind(&item.identity)
        .bind(json!({ "Owner": format!("owner of {}", item.key) }))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The items of the kinds that begin with `kinds`: `columns` of each.
    async fn items(&self, kinds: &str, columns: &str) -> Result<Vec<Value>, sqlx::Error> {
        self.rows(&format!(
            r#"SELECT {columns} FROM "InventoryItem" AS i
               WHERE i."projectId" = $1 AND i."entityType" LIKE '{kinds}%' AND i."deletedAt" IS NULL
               ORDER BY i."entityType", i."displayName", i."entityKey""#
        ))
        .await
    }
}

#[tokio::test]
async fn an_item_node_registered_is_the_same_item_after_the_update() -> TestResult {
    let h = ou_testkit::or_skip!(harness_of(NODE_S_PROJECT).await?);
    let node: Node = serde_json::from_str(include_str!("../fixtures/node_inventory_items.json"))?;
    let mut registered = BTreeSet::new();
    for item in node.resources.iter().flat_map(|case| &case.entities) {
        if item.name.is_some() && registered.insert((item.r#type.clone(), item.key.clone())) {
            h.item_of_node(item, "Named by hand").await?;
        }
    }
    assert!(registered.len() > 60, "{}", registered.len());

    h.metrics(readings(node.resources.iter().map(|case| &case.resource)))
        .await?;

    let items = h
        .items(
            "",
            r#"i."entityType", i."entityKey", i."displayName", i."customFields" ->> 'Owner' AS "owner",
               i."lastSeenAt" > NOW() - INTERVAL '1 hour' AS "seen""#,
        )
        .await?;
    let found: BTreeSet<(String, String)> = items
        .iter()
        .map(|item| {
            let of = |column: &str| text(item, column).to_string();
            (of("entityType"), of("entityKey"))
        })
        .collect();
    assert_eq!(found, registered);
    for item in &items {
        assert_eq!(item["seen"], true, "{item}");
        assert_eq!(text(item, "displayName"), "Named by hand", "{item}");
        let owner = format!("owner of {}", text(item, "entityKey"));
        assert_eq!(text(item, "owner"), owner, "{item}");
    }
    Ok(())
}

#[tokio::test]
async fn two_vsphere_objects_of_one_name_in_two_datacenters_are_two_items() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    for (datacenter, machine) in [("DC-North", "5029-north"), ("DC-South", "5029-south")] {
        let datacenter = ("vcenter.datacenter.name", datacenter);
        let host = [
            VCENTER,
            datacenter,
            ("vcenter.cluster.name", "Prod"),
            ("vcenter.host.name", "ESX-1"),
        ];
        h.report(&host[..3]).await?;
        h.report(&host).await?;
        h.report(&[
            VCENTER,
            datacenter,
            ("vcenter.datastore.name", "vsanDatastore"),
        ])
        .await?;
        let machine = [("vcenter.vm.id", machine), ("vcenter.vm.name", "Web-01")];
        h.report(&[&host[..], &machine[..]].concat()).await?;
    }

    // What the filters read, and the line under the name.
    let [datacenter, cluster, host] = ["placementDatacenter", "placementCluster", "placementHost"]
        .map(|column| column_expr_sql("InventoryItem", column, "i"));
    let columns = format!(
        r#"i."entityType" AS "kind", i."displayName" AS "name", {} AS "datacenter",
           {} AS "cluster", {} AS "host",
           i."descriptiveAttributes" ->> 'vcenter.datacenter.name' AS "line""#,
        datacenter?, cluster?, host?
    );
    let mut expected = Vec::new();
    for (kind, name, cluster, host) in [
        ("vmware.cluster", "Prod", Value::Null, Value::Null),
        (
            "vmware.datastore",
            "vsanDatastore",
            Value::Null,
            Value::Null,
        ),
        ("vmware.host", "ESX-1", json!("Prod"), Value::Null),
        ("vmware.vm", "Web-01", json!("Prod"), json!("ESX-1")),
    ] {
        for datacenter in ["DC-North", "DC-South"] {
            expected.push(json!({
                "kind": kind, "name": name, "datacenter": datacenter, "cluster": cluster,
                "host": host, "line": datacenter,
            }));
        }
    }
    let mut items = h.items("vmware.", &columns).await?;
    items.retain(|item| text(item, "kind") != "vmware.vcenter");
    items.sort_by_key(|item| {
        let of = |column: &str| text(item, column).to_string();
        (of("kind"), of("datacenter"))
    });
    assert_eq!(items, expected);
    Ok(())
}

/// The receiver's own attributes do not say of which vCenter they are: what comes without its
/// name is no item, and without its datacenter only what is known without one.
#[tokio::test]
async fn a_vsphere_object_is_an_item_only_when_all_it_is_known_by_is_told() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let objects = [
        ("vcenter.cluster.name", "Prod"),
        ("vcenter.host.name", "ESX-1"),
        ("vcenter.datastore.name", "ds-1"),
        ("vcenter.vm.id", "5029-1"),
        ("vcenter.vm.name", "Web-01"),
    ];
    let datacenter = ("vcenter.datacenter.name", "DC-North");
    h.report(&[&[datacenter][..], &objects[..]].concat())
        .await?;
    assert_eq!(h.items("vmware.", "1").await?.len(), 0);

    h.report(&[&[VCENTER][..], &objects[..]].concat()).await?;
    assert_eq!(
        h.items(
            "vmware.",
            r#"i."entityType" AS "kind", i."displayName" AS "name""#
        )
        .await?,
        [
            json!({ "kind": "vmware.vcenter", "name": "VC-1" }),
            json!({ "kind": "vmware.vm", "name": "Web-01" }),
        ]
    );
    Ok(())
}

/// A template goes by its name, also when its item was called by its id or its vCenter before;
/// a machine by the name it has now; and what a person called an item stays.
#[tokio::test]
async fn an_item_goes_by_the_name_its_source_gives_it() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let names = async |h: &Harness| -> Result<Vec<String>, sqlx::Error> {
        let items = h.items("vmware.vm", r#"i."displayName" AS "name""#).await?;
        Ok(items
            .iter()
            .map(|item| text(item, "name").to_string())
            .collect())
    };
    let call = async |h: &Harness, name: &str| {
        sqlx::query(
            r#"UPDATE "InventoryItem" SET "displayName" = $1 WHERE "entityType" = 'vmware.vm'"#,
        )
        .bind(name)
        .execute(&h.pool)
        .await
    };
    let template = [
        VCENTER,
        ("vcenter.vm_template.id", "5029ABCD-1"),
        ("vcenter.vm_template.name", "Ubuntu-24.04-Golden"),
    ];
    h.report(&template).await?;
    assert_eq!(names(&h).await?, ["Ubuntu-24.04-Golden"]);
    for before in ["5029abcd-1", "vc-1", ""] {
        call(&h, before).await?;
        h.report(&template).await?;
        assert_eq!(names(&h).await?, ["Ubuntu-24.04-Golden"], "{before:?}");
    }

    // It is made a machine, and renamed.
    for name in ["Web-01", "Web-02"] {
        let machine = [
            VCENTER,
            ("vcenter.vm.id", "5029abcd-1"),
            ("vcenter.vm.name", name),
        ];
        h.report(&machine).await?;
        assert_eq!(names(&h).await?, [name]);
    }
    call(&h, "Billing").await?;
    h.report(&template).await?;
    assert_eq!(names(&h).await?, ["Billing"]);
    Ok(())
}

/// OneUptime archives an item that people wrote on when its telemetry stops. It is back in the
/// list as soon as there is telemetry of it again. One that a person archived stays archived.
#[tokio::test]
async fn an_item_oneuptime_archived_is_back_when_it_is_reported_again() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let clusters = ["archived-by-oneuptime", "archived-by-a-person"];
    for name in clusters {
        h.report(&[("k8s.cluster.name", name)]).await?;
    }
    sqlx::query(
        r#"UPDATE "InventoryItem"
           SET "customFields" = '{"Owner": "Ada"}', "isArchived" = TRUE, "archivedAt" = NOW(),
               "autoArchivedAt" = CASE "displayName" WHEN 'archived-by-a-person'
                                  THEN NOW() - INTERVAL '1 day' ELSE NOW() END"#,
    )
    .execute(&h.pool)
    .await?;

    for name in clusters {
        h.report(&[("k8s.cluster.name", name)]).await?;
    }
    let columns = r#"i."displayName" AS "name", i."isArchived", i."archivedAt" IS NULL AS "isListed",
                     i."customFields" ->> 'Owner' AS "owner""#;
    let item = |name: &str, is_archived: bool| json!({ "name": name, "isArchived": is_archived, "isListed": !is_archived, "owner": "Ada" });
    assert_eq!(
        h.items("k8s.cluster", columns).await?,
        [item(clusters[1], true), item(clusters[0], false)]
    );
    Ok(())
}

/// Labels two agents set on what they both report are joined, and those Node kept without
/// their value are told in full.
#[tokio::test]
async fn labels_of_two_resources_that_report_one_item_are_joined() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    let cluster = ("k8s.cluster.name", "prod");
    let labels = async |h: &Harness| -> Result<Vec<Value>, sqlx::Error> {
        let items = h.items("k8s.cluster", r#"i."labels""#).await?;
        Ok(items
            .into_iter()
            .map(|item| item["labels"].clone())
            .collect())
    };
    // Both in one window of the item.
    let of = |label| crate::harness::attributes(&[cluster, label]);
    let team = ("oneuptime.label.team", "payments");
    h.metrics(readings([&of(team), &of(("oneuptime.label.env", "prod"))]))
        .await?;
    assert_eq!(labels(&h).await?, [json!(["env:prod", "team:payments"])]);

    sqlx::query(r#"UPDATE "InventoryItem" SET "labels" = '["env", "team", "Core"]'"#)
        .execute(&h.pool)
        .await?;
    h.report(&[cluster]).await?;
    assert_eq!(labels(&h).await?, [json!(["env", "team", "Core"])]);
    h.report(&[cluster, team]).await?;
    assert_eq!(labels(&h).await?, [json!(["Core", "env", "team:payments"])]);
    Ok(())
}

/// A live migration takes a guest to another node: it is the same item, on the other node.
#[tokio::test]
async fn a_guest_that_moves_to_another_node_stays_one_item() -> TestResult {
    let mut h = ou_testkit::or_skip!(harness().await?);
    for node in ["pve-1", "pve-2"] {
        h.report(&[
            ("proxmox.cluster.name", "PVE-Prod"),
            ("proxmox.node.name", node),
            ("proxmox.guest.vmid", "100"),
            ("proxmox.guest.name", "Web-01"),
        ])
        .await?;
    }
    assert_eq!(
        h.items(
            "proxmox.",
            r#"i."entityType" AS "kind", i."displayName" AS "name""#
        )
        .await?,
        [
            json!({ "kind": "proxmox.cluster", "name": "PVE-Prod" }),
            json!({ "kind": "proxmox.guest", "name": "Web-01" }),
            json!({ "kind": "proxmox.node", "name": "pve-1" }),
            json!({ "kind": "proxmox.node", "name": "pve-2" }),
        ]
    );
    Ok(())
}
