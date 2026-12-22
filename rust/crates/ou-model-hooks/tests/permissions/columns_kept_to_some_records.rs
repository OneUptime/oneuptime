//! A column its reader reads on fewer of the records than a list shows - the address a monitor
//! takes email at, for a Viewer who may edit only some monitors - is left out of the others, and
//! not read there another way (Node's `OwnedScopePermission.getColumnsKeptToOwners` and
//! `AccessControlPermission.getColumnsKeptToLabels`): a filter on it matches only the records it
//! is read on, a count by it counts only those, and the list is not put in its order. Each scene
//! shows what is answered, and the same requests of somebody who reads the column everywhere.

use crate::support::{Answer, Member, TestResult, World};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

const LIST: &str = "monitor/get-list";

/// The address a monitor takes email at: read only by those who may edit monitors.
const ADDRESS: &str = "incomingEmailCustomLocalPart";

/// A monitor "payments" carrying `label` and a monitor "search" carrying none, each taking email
/// at its name's desk: the id of "payments".
async fn monitors(world: &World, label: Uuid) -> TestResult<Uuid> {
    let status = world
        .row(
            "MonitorStatus",
            json!({
                "projectId": world.project, "name": "Operational", "slug": "operational",
                "color": "#00ff00", "priority": 1,
            }),
        )
        .await?;
    let mut ids = Vec::new();
    for name in ["payments", "search"] {
        let id = world
            .row(
                "Monitor",
                json!({
                    "projectId": world.project, "name": name, "slug": name,
                    "monitorType": "Manual", "currentMonitorStatusId": status,
                    ADDRESS: format!("{name}-desk"),
                }),
            )
            .await?;
        ids.push(id);
    }
    let payments = ids.first().copied().ok_or("no monitor")?;
    world
        .link("MonitorLabel", ("monitorId", payments), ("labelId", label))
        .await?;
    Ok(payments)
}

/// The monitors `who` lists by `query`, in the order `sort` asks for, with their addresses.
async fn listed(world: &World, who: &Member, query: Value, sort: Value) -> TestResult<Answer> {
    let body = json!({ "query": query, "select": { "name": true, ADDRESS: true }, "sort": sort });
    world.ask(who, Method::POST, LIST, body).await
}

/// Each listed monitor's name, with its address where the list shows it.
fn names_and_addresses(answer: &Answer) -> Vec<(String, Option<String>)> {
    assert_eq!(answer.status, StatusCode::OK, "{answer:?}");
    let rows = answer.body["data"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    rows.iter()
        .map(|row| {
            let name = row["name"].as_str().unwrap_or_default().to_string();
            (name, row[ADDRESS].as_str().map(str::to_string))
        })
        .collect()
}

fn names(answer: &Answer) -> Vec<String> {
    let listed = names_and_addresses(answer);
    listed.into_iter().map(|(name, _)| name).collect()
}

fn assert_refused(answer: &Answer, message: &str) {
    assert_eq!(
        (answer.status, answer.message()),
        (StatusCode::UNPROCESSABLE_ENTITY, message)
    );
}

fn by_name() -> Value {
    json!({ "name": "ASC" })
}

fn by_address() -> Value {
    json!({ ADDRESS: "DESC" })
}

fn at(desk: &str) -> Value {
    json!({ ADDRESS: desk })
}

/// What `who` is shown, finds and may order by of the address, when they read it on "payments"
/// alone: `refusal` answers an order by it.
async fn assert_read_on_payments_alone(world: &World, who: &Member, refusal: &str) -> TestResult {
    let shown = listed(world, who, json!({}), by_name()).await?;
    assert_eq!(
        names_and_addresses(&shown),
        vec![
            ("payments".to_string(), Some("payments-desk".to_string())),
            ("search".to_string(), None),
        ]
    );
    // A match on the address finds only the monitor it is read on.
    let found = listed(world, who, at("payments-desk"), by_name()).await?;
    assert_eq!(names(&found), ["payments"]);
    let not_found = listed(world, who, at("search-desk"), by_name()).await?;
    assert_eq!(names(&not_found), Vec::<String>::new());
    let searched = json!({ ADDRESS: { "_type": "Search", "value": "search" } });
    let not_found = listed(world, who, searched, by_name()).await?;
    assert_eq!(names(&not_found), Vec::<String>::new());
    // Nor is the list put in its order.
    let ordered = listed(world, who, json!({}), by_address()).await?;
    assert_refused(&ordered, refusal);
    Ok(())
}

/// What somebody who reads the address of every monitor finds and orders by.
async fn assert_read_on_every_monitor(world: &World, who: &Member) -> TestResult {
    let found = listed(world, who, at("search-desk"), by_name()).await?;
    assert_eq!(names(&found), ["search"]);
    let every = listed(world, who, json!({}), by_address()).await?;
    assert_eq!(
        names_and_addresses(&every),
        vec![
            ("search".to_string(), Some("search-desk".to_string())),
            ("payments".to_string(), Some("payments-desk".to_string())),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_column_read_only_on_some_labels_is_matched_and_ordered_on_no_other_record() -> TestResult
{
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let payments = world.label("payments").await?;
    monitors(&world, payments).await?;
    // A Viewer of every monitor, who may edit only the ones carrying the label.
    let viewer = world.member(&["Viewer"]).await?;
    world
        .grant_on_label(&viewer, "EditProjectMonitor", payments)
        .await?;
    assert_read_on_payments_alone(
        &world,
        &viewer,
        "Your access lets you read the Incoming Email Custom Address only of the Monitors carrying some labels, so you cannot sort Monitors by it.",
    )
    .await?;

    // Somebody who reads and edits only the labelled monitors lists no other: their order stands.
    let labelled = world.member(&[]).await?;
    for permission in ["ReadProjectMonitor", "EditProjectMonitor"] {
        world
            .grant_on_label(&labelled, permission, payments)
            .await?;
    }
    let theirs = listed(&world, &labelled, json!({}), by_address()).await?;
    assert_eq!(
        names_and_addresses(&theirs),
        vec![("payments".to_string(), Some("payments-desk".to_string()))]
    );

    let admin = world.member(&["ProjectAdmin"]).await?;
    assert_read_on_every_monitor(&world, &admin).await
}

#[tokio::test]
async fn a_column_read_only_on_owned_records_is_matched_and_ordered_on_no_other_record(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let payments = world.label("payments").await?;
    let owned = monitors(&world, payments).await?;
    // A Viewer of every monitor, who may edit only the ones their team owns.
    let viewer = world.member(&["Viewer"]).await?;
    world.grant_owned(&viewer, "EditProjectMonitor").await?;
    world
        .row(
            "MonitorOwnerTeam",
            json!({ "projectId": world.project, "monitorId": owned, "teamId": viewer.team }),
        )
        .await?;
    assert_read_on_payments_alone(
        &world,
        &viewer,
        "Your access lets you read the Incoming Email Custom Address only of the Monitors you or your teams own, so you cannot sort or filter Monitors by it.",
    )
    .await?;

    let editor = world.member(&["Viewer", "EditProjectMonitor"]).await?;
    assert_read_on_every_monitor(&world, &editor).await
}

/// The versions `who` counts the probes by, each with its count.
async fn counted_versions(world: &World, who: &Member) -> TestResult<Vec<(String, u64)>> {
    let body = json!({ "query": {}, "groupBy": ["reportedVersion"] });
    let answer = world
        .ask(who, Method::POST, "probe/count-by-group", body)
        .await?;
    assert_eq!(answer.status, StatusCode::OK, "{answer:?}");
    let groups = answer.body["groups"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut counted: Vec<(String, u64)> = groups
        .iter()
        .map(|group| {
            let version = group["values"]["reportedVersion"]
                .as_str()
                .unwrap_or_default();
            (
                version.to_string(),
                group["count"].as_u64().unwrap_or_default(),
            )
        })
        .collect();
    counted.sort();
    Ok(counted)
}

#[tokio::test]
async fn a_count_by_a_column_read_only_on_some_labels_counts_no_other_record() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let eu = world.label("eu").await?;
    for (name, version) in [("eu", "1.0"), ("us", "2.0")] {
        let probe = world
            .row(
                "Probe",
                json!({
                    "projectId": world.project, "name": name, "slug": name, "key": name,
                    "probeVersion": version, "reportedVersion": version,
                }),
            )
            .await?;
        if name == "eu" {
            world
                .link("ProbeLabel", ("probeId", probe), ("labelId", eu))
                .await?;
        }
    }
    // A reader of every probe, as the reader of monitors they run, who reads the version only of
    // the probes carrying the label.
    let reader = world.member(&["ReadProjectMonitor"]).await?;
    world
        .grant_on_label(&reader, "ReadProjectProbe", eu)
        .await?;
    assert_eq!(
        counted_versions(&world, &reader).await?,
        [("1.0".to_string(), 1)]
    );
    let every = world
        .member(&["ReadProjectMonitor", "ReadProjectProbe"])
        .await?;
    assert_eq!(
        counted_versions(&world, &every).await?,
        [("1.0".to_string(), 1), ("2.0".to_string(), 1)]
    );
    Ok(())
}
