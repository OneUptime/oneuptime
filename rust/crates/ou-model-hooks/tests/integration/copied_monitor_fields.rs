//! What a custom field of an alert, an incident or a maintenance event copies of its monitors: the
//! same on every record, whatever was changed, and beside what somebody saved, never over it
//! (#20826).

use crate::custom_field_renames::{commit_once_waited_for, Records};
use crate::support::TestResult;
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// The records that copy fields of their monitors, and the tables of their fields.
const KINDS: [(&str, &str); 3] = [
    ("Alert", "AlertCustomField"),
    ("Incident", "IncidentCustomField"),
    ("ScheduledMaintenance", "ScheduledMaintenanceCustomField"),
];

/// Gives the record `id` of `table` the monitor `monitor` too.
pub async fn attach(records: &Records, table: &str, id: Uuid, monitor: Uuid) -> TestResult {
    let attach = match table {
        "Alert" => r#"UPDATE "Alert" SET "monitorId" = $2 WHERE "_id" = $1"#,
        "Incident" => {
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#
        }
        _ => {
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
               VALUES ($1, $2)"#
        }
    };
    let attach = sqlx::query(attach).bind(id).bind(monitor);
    attach.execute(&records.world.pool).await?;
    Ok(())
}

/// The field "Tier" of `project`'s records, which copies the monitors' "Tier".
fn tier_of_the_monitors(project: Uuid) -> Value {
    json!({
        "projectId": project, "name": "Tier", "customFieldType": "Text",
        "mapFromResourceType": "Monitor", "mapFromCustomFieldName": "Tier",
    })
}

/// Records whose project keeps a "Tier" of its monitors.
async fn records_with_tiers() -> TestResult<Option<Records>> {
    let Some(records) = Records::new().await? else {
        return Ok(None);
    };
    let tier = json!({"name": "Tier", "customFieldType": "Text"});
    records.world.insert("MonitorCustomField", tier).await?;
    Ok(Some(records))
}

#[tokio::test]
async fn what_somebody_saves_while_a_new_field_is_filled_in_stays() -> TestResult {
    let records = ou_testkit::or_skip!(records_with_tiers().await?);
    let world = &records.world;
    let (project, owner) = (world.project, world.as_owner());
    let monitor = json!({"Tier": "Gold"});
    let monitor = records.add("Monitor", project, &monitor).await?;
    for (table, fields) in KINDS {
        let site = json!({"Site": "Dublin"});
        let record = records.add(table, project, &site).await?;
        attach(&records, table, record, monitor).await?;

        // Saved, and not through yet when the new field's value is to be written beside it.
        let mut saved = world.pool.begin().await?;
        let save = format!(r#"UPDATE "{table}" SET "customFields" = $2 WHERE "_id" = $1"#);
        sqlx::query(AssertSqlSafe(save))
            .bind(record)
            .bind(json!({"Site": "Cork"}))
            .execute(&mut *saved)
            .await?;
        let (field, saved) = tokio::join!(
            world.create(fields, tier_of_the_monitors(project), &owner),
            commit_once_waited_for(&world.pool, saved)
        );
        saved?;
        field?;

        // Nobody changed the record by it.
        let row = records.untouched(table, record).await?;
        let kept = json!({"Site": "Cork", "Tier": "Gold"});
        assert_eq!(row["customFields"], kept, "{table}");
    }
    Ok(())
}

/// Ten thousand alerts were made at one moment, as many as a change fills in, and one a day before.
#[tokio::test]
async fn a_new_field_is_filled_in_on_the_newest_ten_thousand_records() -> TestResult {
    let records = ou_testkit::or_skip!(records_with_tiers().await?);
    let world = &records.world;
    let monitor = json!({"Tier": "Gold"});
    let monitor = records.add("Monitor", world.project, &monitor).await?;
    let oldest = records.add("Alert", world.project, &json!({})).await?;
    attach(&records, "Alert", oldest, monitor).await?;
    for write in [
        r#"INSERT INTO "Alert"
           SELECT "copy".* FROM "Alert" AS "alert", generate_series(1, 10000) AS "number",
             jsonb_populate_record("alert", jsonb_build_object(
               '_id', gen_random_uuid(), 'alertNumber', "number")) AS "copy"
           WHERE "alert"."_id" = $1"#,
        r#"UPDATE "Alert" SET "createdAt" = "createdAt" - interval '1 day' WHERE "_id" = $1"#,
    ] {
        sqlx::query(write).bind(oldest).execute(&world.pool).await?;
    }

    let field = tier_of_the_monitors(world.project);
    world
        .create("AlertCustomField", field, &world.as_owner())
        .await?;
    let filled_in: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Alert" AS "alert", "Alert" AS "oldest"
           WHERE "oldest"."_id" = $1 AND "alert"."customFields" = '{"Tier": "Gold"}'
             AND "alert"."updatedAt" = "oldest"."updatedAt""#,
    )
    .bind(oldest)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(filled_in, 10_000);
    let oldest = world.stored("Alert", "customFields", &[oldest]).await?;
    assert_eq!(oldest, [json!({})]);
    Ok(())
}

#[tokio::test]
async fn a_record_copies_what_its_monitors_hold_whoever_is_changed() -> TestResult {
    let records = ou_testkit::or_skip!(records_with_tiers().await?);
    let world = &records.world;
    let (project, owner, root) = (world.project, world.as_owner(), InteractionProps::root());
    for (table, fields) in KINDS {
        world.insert(fields, tier_of_the_monitors(project)).await?;
        let mut monitors = Vec::new();
        for held in [
            json!({"Tier": "Gold"}),
            json!({"Tier": "Silver"}),
            json!({}),
        ] {
            monitors.push(records.add("Monitor", project, &held).await?);
        }
        let [gold, silver, none] = monitors[..] else {
            return Err("there are three monitors".into());
        };
        let first = records.add(table, project, &json!({})).await?;
        let second = records.add(table, project, &json!({})).await?;
        attach(&records, table, first, gold).await?;
        attach(&records, table, second, silver).await?;
        let tiers = async || -> TestResult<Vec<Value>> {
            let both = [first, second];
            let stored = world.stored(table, "customFields", &both).await?;
            Ok(stored.iter().map(|fields| fields["Tier"].clone()).collect())
        };

        // One write gives both the same custom fields, and each copies its own monitor's.
        let sent = json!({"customFields": {"Site": "Cork", "Tier": "Bronze"}});
        world.update(table, &[first, second], sent, &owner).await?;
        assert_eq!(tiers().await?, ["Gold", "Silver"], "{table}");
        let sent = json!({"customFields": {"Site": "Dublin"}});
        world.update(table, &[second], sent, &owner).await?;
        assert_eq!(tiers().await?, ["Gold", "Silver"], "{table}");

        // A monitor's new value reaches the records it is on.
        let sent = json!({"customFields": {"Tier": "Platinum"}});
        world.update("Monitor", &[gold], sent, &owner).await?;
        assert_eq!(tiers().await?, ["Platinum", "Silver"], "{table}");

        // Another monitor counts as it is, not as the write says, and one that holds nothing, or
        // none at all, clears nothing.
        let as_sent = json!({"_id": silver, "customFields": {"Tier": "Bronze"}});
        let changes = match table {
            "Alert" => [
                json!({"monitor": as_sent}),
                json!({"monitorId": none}),
                json!({"monitorId": null}),
            ],
            _ => [
                json!({"monitors": [as_sent]}),
                json!({"monitors": [none]}),
                json!({"monitors": []}),
            ],
        };
        for change in changes {
            world.update(table, &[first], change, &root).await?;
            assert_eq!(tiers().await?, ["Silver", "Silver"], "{table}");
        }
        let site = world.stored(table, "customFields", &[first]).await?;
        assert_eq!(site[0]["Site"], "Cork", "{table}");
    }
    Ok(())
}
