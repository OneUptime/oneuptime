//! What the pages of an OpenStack cloud are answered, through the routes and a real database.
//!
//! `openstack_pages.json` holds the inventory of a cloud, with a row at each line that the rules
//! draw and one just before it, and what its pages are answered. The Dashboard's own test
//! (`RustOpenStackPagesGuard.test.ts`) reads the same file: it judges the rows by the rules of
//! the pages, and holds the names in the answers to the types the pages read them as.

use super::openstack_installation::{
    parts_of, Installation, TestResult, CLOUD, OPERATOR, OWNER, PROJECT,
};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::openstack_reach::{alert_context, blast_radius, ReachPart};
use ou_testkit::or_skip;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Deserialize)]
struct Fixture {
    /// The parts of the cloud: the columns of their rows, how many minutes ago their status
    /// `changed` and they were `seen`, and whether they are answered as what may need `attention`:
    /// "yes", "no", or "wide" for one that is, and that the page then finds nothing wrong with.
    inventory: Value,
    pages: Vec<Page>,
}

/// One page of the cloud, and what it is answered.
#[derive(Deserialize)]
struct Page {
    route: String,
    body: Value,
    answer: Value,
}

fn fixture() -> TestResult<Fixture> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/openstack_pages.json"
    ))?)
}

/// How many of `rows` are of this kind.
fn count_of(rows: &Value, kind: &str) -> usize {
    parts_of(rows).iter().filter(|(of, _)| of == kind).count()
}

#[tokio::test]
async fn the_pages_of_a_cloud_are_answered_with_the_names_the_dashboard_reads() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    let fixture = fixture()?;
    here.add_parts(CLOUD, &fixture.inventory).await?;
    let mut wrong = Vec::new();
    for page in fixture.pages {
        let answer = here.ask(&page.route, page.body.clone()).await?;
        if answer != page.answer {
            wrong.push(format!(
                "{} {}\n  is: {answer}\n  not {}",
                page.route, page.body, page.answer
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Every kind has its rule: a part at its line is answered, and neither the one just before it nor
/// one that somebody has disabled, stopped or put into maintenance.
#[tokio::test]
async fn what_may_need_somebody_is_answered_and_nothing_else() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    let fixture = fixture()?;
    here.add_parts(CLOUD, &fixture.inventory).await?;

    let answer = here.ask("needs-attention", json!({})).await?;
    let rows = answer["rows"].as_array().ok_or("no rows")?;
    let judged_together = ["Service", "Hypervisor", "ControlPlane"];
    let expected: Value = fixture
        .inventory
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| {
            matches!(part["attention"].as_str(), Some("yes" | "wide"))
                || judged_together.iter().any(|kind| part["kind"] == *kind)
        })
        .cloned()
        .collect();
    assert_eq!(parts_of(&answer["rows"]), parts_of(&expected));
    assert_eq!(rows.len(), parts_of(&expected).len(), "each part once");
    for (kind, total) in answer["totalsByKind"].as_object().ok_or("no totals")? {
        assert_eq!(*total, json!(count_of(&expected, kind)), "{kind}");
    }

    // A page tells how long something is stuck, and whether two amphorae say they are the master.
    let row = |id: &str| {
        rows.iter()
            .find(|row| row["externalId"] == id)
            .ok_or(format!("{id} is not answered"))
    };
    assert_eq!(
        row("instance-04")?["stateChangedAt"],
        "2026-12-01T11:00:00.000Z"
    );
    assert_eq!(row("balancer-04")?["facts"]["masterAmphoraCount"], 2);
    assert_eq!(row("balancer-01")?["facts"]["masterAmphoraCount"], 0);
    Ok(())
}

/// Two regions have parts of one name. They stand in one order, however their rows are stored.
#[tokio::test]
async fn parts_of_one_name_keep_their_places() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    let parts: Value = ["RegionTwo", "RegionThree", "RegionOne"]
        .iter()
        .map(|region| {
            json!({ "kind": "Api", "externalId": format!("{region}/object-store"),
                    "name": "object-store", "regionName": region, "status": "down" })
        })
        .collect();
    here.add_parts(CLOUD, &parts).await?;

    let answer = here.ask("needs-attention", json!({})).await?;
    let rows = answer["rows"].as_array().ok_or("no rows")?;
    let regions: Vec<&Value> = rows.iter().map(|row| &row["regionName"]).collect();
    assert_eq!(regions, ["RegionOne", "RegionThree", "RegionTwo"]);
    Ok(())
}

/// A cloud of more parts than a map can draw: what stands and what fails is read, and the rest is
/// counted.
#[tokio::test]
async fn a_large_cloud_is_answered_with_what_fails_and_how_much_there_is() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    let parts = json!([
        { "kind": "Hypervisor", "externalId": "RegionOne/compute-01", "name": "compute-01",
          "hypervisorName": "compute-01", "regionName": "RegionOne", "status": "down" },
        { "kind": "Hypervisor", "externalId": "RegionOne/compute-02", "name": "compute-02",
          "hypervisorName": "compute-02", "regionName": "RegionOne", "status": "up" },
        // Another host, which happens to have the name of the one that is down.
        { "kind": "Hypervisor", "externalId": "RegionTwo/compute-01", "name": "compute-01",
          "hypervisorName": "compute-01", "regionName": "RegionTwo", "status": "up" },
        { "kind": "Project", "externalId": "project-web", "name": "web" },
        { "kind": "Volume", "externalId": "volume-of-a-lost-instance", "regionName": "RegionOne",
          "status": "in-use", "facts": { "attachedToInstance": "RegionOne/compute-01/1" } },
        { "kind": "Volume", "externalId": "volume-of-a-healthy-one", "regionName": "RegionOne",
          "status": "in-use", "facts": { "attachedToInstance": "RegionOne/compute-02/1" } },
        { "kind": "Service", "externalId": "scheduler-1", "name": "nova-scheduler",
          "regionName": "RegionOne", "status": "up", "facts": { "family": "compute" } },
        { "kind": "Service", "externalId": "worker-down", "name": "nova-compute",
          "regionName": "RegionOne", "status": "down",
          "facts": { "family": "compute", "host": "compute-01" } },
        { "kind": "Service", "externalId": "worker-disabled", "name": "nova-compute",
          "regionName": "RegionOne", "status": "up", "adminState": "disabled",
          "facts": { "family": "compute", "host": "compute-03" } }
    ]);
    here.add_parts(CLOUD, &parts).await?;
    for (region, host, status, count) in [
        ("RegionOne", "compute-01", "ACTIVE", 3),
        ("RegionOne", "compute-02", "ACTIVE", 4_900),
        ("RegionOne", "compute-02", "ERROR", 105),
        ("RegionTwo", "compute-01", "ACTIVE", 7),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource" ("_id", version, "projectId", "openStackCloudId",
                 "kind", "externalId", "name", "regionName", "hypervisorName",
                 "openStackProjectId", "status", "lastSeenAt")
               SELECT gen_random_uuid(), 1, $1, $2, 'Instance',
                 $3 || '/' || $4 || CASE WHEN $5 = 'ERROR' THEN '/failed-' ELSE '/' END || number,
                 'web', $3, $4, 'project-web', $5, NOW()
               FROM generate_series(1, $6) AS number"#,
        )
        .bind(PROJECT)
        .bind(CLOUD)
        .bind(region)
        .bind(host)
        .bind(status)
        .bind(count)
        .execute(&here.pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OpenStackResource" ("_id", version, "projectId", "openStackCloudId",
             "kind", "externalId", "name", "regionName", "status", "facts", "lastSeenAt")
           SELECT gen_random_uuid(), 1, $1, $2, 'Service', 'worker-' || number, 'nova-compute',
             'RegionOne', 'up',
             jsonb_build_object('family', 'compute', 'host', 'machine-' || number), NOW()
           FROM generate_series(1, 1003) AS number"#,
    )
    .bind(PROJECT)
    .bind(CLOUD)
    .execute(&here.pool)
    .await?;

    let healthy_workers = |count: i64| {
        json!([{ "kind": "Service", "regionName": "RegionOne", "name": "nova-compute",
                 "family": "compute", "state": "up", "count": count }])
    };
    let attention = here.ask("needs-attention", json!({})).await?;
    assert_eq!(count_of(&attention["rows"], "Instance"), 100);
    assert_eq!(attention["totalsByKind"]["Instance"], 105);
    assert_eq!(count_of(&attention["rows"], "Service"), 3);
    assert_eq!(attention["totalsByKind"]["Service"], 1_006);
    assert_eq!(attention["leftOut"], healthy_workers(1_003));

    // A search finds the ones that nothing is wrong with too.
    let found = here
        .ask("services", json!({ "search": " MACHINE-100 " }))
        .await?;
    let found_ids = parts_of(&found["workers"]);
    assert!(found_ids.contains(&("Service".to_string(), "worker-100".to_string())));
    assert_eq!(found_ids.len(), 3 + 5, "{found_ids:?}");
    assert_eq!(found["leftOut"], healthy_workers(1_003 - 5));

    let map = here.ask("topology", json!({})).await?;
    assert_eq!(map["isSummarized"], true);
    assert_eq!(map["totalsByKind"]["Instance"], 5_015);
    assert_eq!(count_of(&map["rows"], "Hypervisor"), 3);
    assert_eq!(count_of(&map["rows"], "Service"), 3);
    let drawn = parts_of(&map["rows"]);
    let instances = |of: &str| {
        drawn
            .iter()
            .filter(|(kind, id)| kind == "Instance" && id.starts_with(of))
            .count()
    };
    assert_eq!(instances("RegionOne/compute-02/failed-"), 105);
    assert_eq!(instances("RegionOne/compute-01/"), 3, "of the lost host");
    assert_eq!(instances(""), 105 + 3, "and no other");
    let volumes: Vec<&str> = drawn
        .iter()
        .filter(|(kind, _)| kind == "Volume")
        .map(|(_, id)| id.as_str())
        .collect();
    assert_eq!(volumes, ["volume-of-a-lost-instance"]);
    assert_eq!(
        map["instancesByHost"],
        json!([
            { "regionName": "RegionOne", "hypervisorName": "compute-01", "instanceCount": 3 },
            { "regionName": "RegionOne", "hypervisorName": "compute-02", "instanceCount": 5_005 },
            { "regionName": "RegionTwo", "hypervisorName": "compute-01", "instanceCount": 7 },
        ])
    );
    assert_eq!(map["projectNames"], json!({ "project-web": "web" }));

    // One region of it is small enough to be drawn whole.
    let region = here
        .ask("topology", json!({ "regionName": "RegionTwo" }))
        .await?;
    assert_eq!(region["isSummarized"], false);
    assert_eq!(count_of(&region["rows"], "Instance"), 7);
    assert_eq!(count_of(&region["rows"], "Hypervisor"), 1);
    Ok(())
}

/// The part of a page's radius that is of the cloud, without what is beyond it.
fn of_the_cloud(radius: &Value) -> Value {
    let mut radius = radius.clone();
    if let Some(radius) = radius.as_object_mut() {
        radius.remove("acrossProducts");
        // Only a notice asks for every one of them.
        radius.remove("everyProject");
    }
    radius
}

/// What a part's page says it takes with it is what the description of an alert on it says.
#[tokio::test]
async fn a_failed_part_s_page_says_what_an_alert_on_it_says() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    let fixture = fixture()?;
    here.add_parts(CLOUD, &fixture.inventory).await?;
    let labels = |labels: Value| match labels {
        Value::Object(labels) => labels,
        _ => Map::new(),
    };
    const REGION: &str = "openstack.region.name";
    let pool_name = "controller-01@ceph#volumes";
    for (kind, id, series, metric, reaches) in [
        (
            "Hypervisor",
            "RegionOne/compute-02",
            json!({ REGION: "RegionOne", "hostname": "compute-02" }),
            "openstack_nova_vcpus_used",
            json!({ "instanceCount": 1, "projectCount": 1 }),
        ),
        (
            "StoragePool",
            "RegionOne/controller-01@ceph#volumes",
            json!({ REGION: "RegionOne", "name": pool_name }),
            "openstack_cinder_pool_capacity_free_gb",
            json!({ "volumeCount": 4, "instanceCount": 1, "projectCount": 2 }),
        ),
        (
            "Service",
            "RegionOne/network/controller-01/neutron-l3-agent",
            json!({ REGION: "RegionOne", "service": "neutron-l3-agent",
                    "hostname": "controller-01" }),
            "openstack_neutron_agent_state",
            json!({ "routerCount": 1, "floatingIpCount": 1, "projectCount": 1 }),
        ),
        (
            "Router",
            "router-02",
            json!({ "router_id": "router-02" }),
            "openstack_neutron_router",
            json!({ "routerCount": 0, "floatingIpCount": 1, "projectCount": 1 }),
        ),
        (
            "Api",
            "RegionOne/compute",
            json!({ REGION: "RegionOne" }),
            "openstack_nova_up",
            json!({ "instanceCount": 6, "projectCount": 2 }),
        ),
    ] {
        let page = here
            .ask("blast-radius", json!({ "kind": kind, "externalId": id }))
            .await?;
        for (name, count) in reaches.as_object().into_iter().flatten() {
            assert_eq!(page[name], *count, "{kind} {name}: {page}");
        }
        assert_eq!(page["isKnown"], true, "{kind}");
        let alert = alert_context(
            &here.pool,
            PROJECT,
            CLOUD,
            Some(&labels(series)),
            &[metric.to_string()],
        )
        .await?;
        let part = alert.part.as_ref().ok_or(format!("no part: {kind}"))?;
        assert_eq!((part.kind.as_str(), part.external_id.as_str()), (kind, id));
        let radius = serde_json::to_value(&alert.radius)?;
        assert_eq!(of_the_cloud(&page), of_the_cloud(&radius), "{kind}");
    }

    // No series names a bare metal node. What is planned for one is told by the same rule.
    let node = ReachPart {
        kind: "BareMetalNode".to_string(),
        external_id: Some("node-06".to_string()),
        region_name: Some("RegionOne".to_string()),
        ..ReachPart::default()
    };
    let page = here
        .ask(
            "blast-radius",
            json!({ "kind": "BareMetalNode", "externalId": "node-06" }),
        )
        .await?;
    let radius = blast_radius(&here.pool, PROJECT, CLOUD, &node, false).await?;
    assert_eq!(page["instanceCount"], 1);
    assert_eq!(of_the_cloud(&page), serde_json::to_value(radius)?);
    Ok(())
}

/// Every kind of part has a page, which says so where nobody knows what the part takes with it.
/// What it reaches beyond the cloud is told to those who may read that.
#[tokio::test]
async fn a_failed_part_s_page_says_what_is_known_and_what_its_reader_may_see() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    let fixture = fixture()?;
    here.add_parts(CLOUD, &fixture.inventory).await?;

    let mut unknown = BTreeSet::new();
    let mut asked = BTreeSet::new();
    for (kind, id) in parts_of(&fixture.inventory) {
        if !asked.insert(kind.clone()) {
            continue;
        }
        let page = here
            .ask("blast-radius", json!({ "kind": kind, "externalId": id }))
            .await?;
        if page["isKnown"] == false {
            unknown.insert(kind);
        }
    }
    assert_eq!(asked.len(), 31, "{asked:?}");
    assert!(unknown.contains("Instance") && unknown.contains("Image"));
    assert!(!unknown.contains("Router") && !unknown.contains("Api"));

    for (body, status, message) in [
        (
            json!({ "kind": "Router", "externalId": "router-99" }),
            404,
            "That part is not in this cloud's inventory",
        ),
        (
            json!({ "kind": "Planet", "externalId": "router-01" }),
            400,
            "kind and externalId are required",
        ),
        (
            json!({ "kind": "Router" }),
            400,
            "kind and externalId are required",
        ),
    ] {
        let (answered, refusal) = here.ask_as(OWNER, "blast-radius", body).await?;
        assert_eq!(answered, status, "{refusal}");
        assert!(refusal.to_string().contains(message), "{refusal}");
    }

    // This host is one hypervisor of the cloud, and not one of the two that are called compute-02.
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier",
             "openStackCloudId")
           VALUES ($1, 1, $2, 'compute-01.example.com', 'compute-01', 'compute-01.example.com', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(CLOUD)
    .execute(&here.pool)
    .await?;
    let part = json!({ "kind": "Hypervisor", "externalId": "RegionOne/compute-01" });
    let (_, owner) = here.ask_as(OWNER, "blast-radius", part.clone()).await?;
    assert_eq!(owner["acrossProducts"]["hostCount"], 1, "{owner}");
    assert_eq!(
        owner["acrossProducts"]["hosts"][0]["name"],
        "compute-01.example.com"
    );
    let (_, operator) = here.ask_as(OPERATOR, "blast-radius", part).await?;
    assert_eq!(operator["instanceCount"], 4, "{operator}");
    assert_eq!(operator["acrossProducts"]["hostCount"], 0);
    assert_eq!(operator["acrossProducts"]["hosts"], json!([]));
    Ok(())
}

/// A request that says nothing sensible is told what is wrong with it.
#[tokio::test]
async fn a_request_that_cannot_be_answered_says_why() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let here = Installation::new(pool).await?;
    for (route, body, message) in [
        (
            "topology",
            json!({ "regionName": ["RegionOne"] }),
            "regionName must be a string",
        ),
        (
            "rows",
            json!({ "kind": "Planet" }),
            "That is not a kind of OpenStack resource",
        ),
        (
            "counts",
            json!({ "kind": "Instance", "by": "status" }),
            "That kind can not be counted by that",
        ),
        (
            "project-summaries",
            json!({ "projectIds": "project-web" }),
            "projectIds must be a list of IDs",
        ),
        ("project-overview", json!({}), "projectId is required"),
        ("domain-projects", json!({}), "domainId is required"),
        (
            "bare-metal-failed-nodes",
            json!({}),
            "Name the resource class to list the failed nodes of",
        ),
    ] {
        let (status, refusal) = here.ask_as(OWNER, route, body).await?;
        assert_eq!(status, 400, "{route}: {refusal}");
        assert!(refusal.to_string().contains(message), "{route}: {refusal}");
    }
    Ok(())
}
