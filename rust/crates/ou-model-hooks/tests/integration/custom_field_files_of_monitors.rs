//! A file that a field copies from a monitor is held as any other: as the file itself says it is,
//! left out where it does not fit, and deleted once neither the monitor nor a record holds it
//! (#18602).

use crate::copied_monitor_fields::attach;
use crate::custom_field_renames::Records;
use crate::support::{TestResult, World};
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Uploads a text file to `project` that holds its own name.
async fn upload(world: &World, project: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" (_id, version, "projectId", name, "fileType", slug, file)
           VALUES ($1, 1, $2, $3, 'text/plain', $4, $5)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(id.to_string())
    .bind(name.as_bytes())
    .execute(&world.pool)
    .await?;
    Ok(id)
}

/// The file `id` that [`upload`] stored, as a field holds it.
fn held(id: Uuid, name: &str) -> Value {
    json!({ "fileId": id, "name": name, "fileType": "text/plain", "size": name.len() })
}

async fn is_there(pool: &PgPool, file: Uuid) -> TestResult<bool> {
    let is_there = sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "File" WHERE _id = $1)"#);
    Ok(is_there.bind(file).fetch_one(pool).await?)
}

#[tokio::test]
async fn a_monitors_file_reaches_its_events_and_is_deleted_once_none_holds_it() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let (project, pool) = (world.project, &world.pool);
    let owner = world.as_owner();
    let first = upload(world, project, "first.txt").await?;
    let second = upload(world, project, "second.txt").await?;
    let by_hand = upload(world, project, "by hand.txt").await?;
    let theirs = upload(world, records.elsewhere, "theirs.txt").await?;
    let runbook = json!({ "name": "Runbook", "customFieldType": "File" });
    world.insert("MonitorCustomField", runbook).await?;
    let from_the_monitor = json!({
        "mapFromResourceType": "Monitor", "mapFromCustomFieldName": "Runbook",
    });
    let mut copied = from_the_monitor.clone();
    copied["name"] = json!("Monitor's runbook");
    copied["customFieldType"] = json!("File");
    let events = "ScheduledMaintenance";
    let event_fields = "ScheduledMaintenanceCustomField";
    world.insert(event_fields, copied).await?;
    let plan = json!({ "name": "Plan", "customFieldType": "File" });
    let plan = world.insert(event_fields, plan).await?;

    let monitor = records.add("Monitor", project, &json!({})).await?;
    let sent = json!({ "customFields": { "Runbook": first } });
    world.update("Monitor", &[monitor], sent, &owner).await?;
    let event = records.add(events, project, &json!({})).await?;
    let sent = json!({ "monitors": [monitor], "customFields": { "Plan": by_hand } });
    world.update(events, &[event], sent, &owner).await?;
    let fields = world.stored(events, "customFields", &[event]).await?;
    assert_eq!(
        fields,
        [json!({
            "Monitor's runbook": held(first, "first.txt"),
            "Plan": held(by_hand, "by hand.txt"),
        })]
    );

    // The monitor's file is replaced, on its events too.
    let sent = json!({ "customFields": { "Runbook": second } });
    world.update("Monitor", &[monitor], sent, &owner).await?;
    let fields = world.stored(events, "customFields", &[event]).await?;
    assert_eq!(
        fields,
        [json!({
            "Monitor's runbook": held(second, "second.txt"),
            "Plan": held(by_hand, "by hand.txt"),
        })]
    );
    assert!(!is_there(pool, first).await?);

    // A field that begins to copy the monitor's lets go of what it held.
    world
        .update(event_fields, &[plan], from_the_monitor, &owner)
        .await?;
    let fields = world.stored(events, "customFields", &[event]).await?;
    assert_eq!(fields[0]["Plan"], held(second, "second.txt"));
    assert!(!is_there(pool, by_hand).await?);

    // An event keeps the file of a monitor that holds it no longer.
    let sent = json!({ "customFields": {} });
    world.update("Monitor", &[monitor], sent, &owner).await?;
    assert_eq!(
        world.stored(events, "customFields", &[event]).await?,
        fields
    );
    assert!(is_there(pool, second).await?);

    // An event is made without a file that it does not take.
    let not_ours = json!({ "Runbook": held(theirs, "theirs.txt") });
    let monitor = records.add("Monitor", project, &not_ours).await?;
    let scheduled = json!({
        "name": "Scheduled", "slug": "scheduled", "color": "#000000", "order": 2,
        "isScheduledState": true,
    });
    world.insert("ScheduledMaintenanceState", scheduled).await?;
    for props in [owner, InteractionProps::root()] {
        let row = json!({
            "projectId": project,
            "title": "Router upgrade",
            "startsAt": "2026-03-01T00:00:00.000Z",
            "endsAt": "2026-03-01T02:00:00.000Z",
            "monitors": [monitor],
            "customFields": { "Reason": "Firmware" },
        });
        let event = world.create(events, row, &props).await?;
        let fields = world.stored(events, "customFields", &[event]).await?;
        assert_eq!(fields, [json!({ "Reason": "Firmware" })]);
    }
    Ok(())
}

/// Several incidents changed at once, or one of their monitors, get the files of all their
/// monitors, without one that they do not take (#20826).
#[tokio::test]
async fn the_files_of_several_monitors_reach_incidents_that_are_changed_together() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let (project, owner) = (world.project, world.as_owner());
    let first = upload(world, project, "first.txt").await?;
    let second = upload(world, project, "second.txt").await?;
    let shared = upload(world, project, "shared.txt").await?;
    let theirs = upload(world, records.elsewhere, "theirs.txt").await?;
    let mut runbooks = json!({ "name": "Runbooks", "customFieldType": "MultipleFiles" });
    world.insert("MonitorCustomField", runbooks.clone()).await?;
    runbooks["mapFromResourceType"] = json!("Monitor");
    runbooks["mapFromCustomFieldName"] = json!("Runbooks");
    world.insert("IncidentCustomField", runbooks).await?;

    let of_the_api = [held(shared, "shared.txt"), held(theirs, "theirs.txt")];
    let api = json!({ "Runbooks": of_the_api });
    let api = records.add("Monitor", project, &api).await?;
    let shop = json!({ "Runbooks": [held(first, "first.txt")] });
    let shop = records.add("Monitor", project, &shop).await?;
    let of_both = records.add("Incident", project, &json!({})).await?;
    let of_one = records.add("Incident", project, &json!({})).await?;
    for (incident, monitor) in [(of_both, shop), (of_both, api), (of_one, api)] {
        attach(&records, "Incident", incident, monitor).await?;
    }
    let incidents = [of_both, of_one];

    let sent = json!({ "customFields": { "Site": "Cork" } });
    world.update("Incident", &incidents, sent, &owner).await?;
    let fields = world.stored("Incident", "customFields", &incidents).await?;
    let shared_file = held(shared, "shared.txt");
    assert_eq!(
        fields,
        [
            json!({ "Site": "Cork", "Runbooks": [held(first, "first.txt"), shared_file] }),
            json!({ "Site": "Cork", "Runbooks": [shared_file] }),
        ]
    );

    let sent = json!({ "customFields": { "Runbooks": [shared, second] } });
    world.update("Monitor", &[shop], sent, &owner).await?;
    let fields = world.stored("Incident", "customFields", &incidents).await?;
    assert_eq!(
        fields,
        [
            json!({ "Site": "Cork", "Runbooks": [held(second, "second.txt"), shared_file] }),
            json!({ "Site": "Cork", "Runbooks": [shared_file] }),
        ]
    );
    assert!(!is_there(&world.pool, first).await?);
    assert!(is_there(&world.pool, theirs).await?);
    Ok(())
}
