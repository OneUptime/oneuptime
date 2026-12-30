//! Saves of a workflow's graph (#16819): each is counted on the workflow it is made to, and a
//! save made to a revision replaces nothing saved since. The version history says which of them
//! Ask AI made for somebody (#16836).

use super::support::{refusal, TestResult, World};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, UpdateBy, WriteSource};
use ou_testkit::until_a_statement_waits;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

const WORKFLOW: &str = "Workflow";
/// What the address of a workflow's Incoming Email trigger is found by.
const EMAIL_ADDRESS: &str = "incomingEmailSecretKeyHash";

fn graph(trigger: &str) -> Value {
    json!({
        "nodes": [{
            "id": "start",
            "data": {
                "componentType": "Trigger",
                "nodeType": "Node",
                "metadataId": trigger,
                "arguments": {}
            }
        }],
        "edges": []
    })
}

/// A workflow whose graph was saved `revision` times.
async fn workflow(world: &World, name: &str, revision: i64) -> TestResult<Uuid> {
    let saved =
        json!({"name": name, "slug": name, "graph": graph("webhook"), "graphRevision": revision});
    world.insert(WORKFLOW, saved).await
}

/// Saves `data` to each of `ids`, made to `revision`.
async fn save_to_revision(
    world: &World,
    ids: &[Uuid],
    data: Value,
    revision: Value,
) -> Result<u64, DbError> {
    let rows = json!({"_id": {"_type": "Includes", "value": ids}});
    let object = |value: Value| match value {
        Value::Object(object) => object,
        _ => Map::new(),
    };
    let mut save = UpdateBy::new(object(rows), object(data), world.as_owner());
    save.misc_data_props
        .insert("graphRevision".to_string(), revision);
    let table = find_table(WORKFLOW).ok_or_else(|| DbError::Database(WORKFLOW.to_string()))?;
    world.svc.update_by(table, save).await
}

/// Why a save was not made, where it was in conflict with another.
fn conflict<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::Conflict(sentence)) => sentence,
        other => format!("not refused as a conflict: {other:?}"),
    }
}

/// What the version history tells of each version of a workflow, the first one first: its
/// number, what kind of change it is, who made it, and what made it for them.
async fn versions(world: &World, workflow: Uuid) -> TestResult<Vec<Value>> {
    let versions = sqlx::query_scalar(
        r#"SELECT jsonb_build_array(
                      "versionNumber", "versionType", "createdByUserId", "savedThrough"
                  )
           FROM "WorkflowVersion" WHERE "workflowId" = $1 ORDER BY "versionNumber""#,
    );
    Ok(versions.bind(workflow).fetch_all(&world.pool).await?)
}

#[tokio::test]
async fn each_workflow_counts_the_saves_of_its_own_graph() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let ids = [
        workflow(&world, "page-on-call", 3).await?,
        workflow(&world, "open-a-ticket", 7).await?,
    ];
    let saved = json!({"graph": graph("schedule")});
    let written = world
        .update(WORKFLOW, &ids, saved, &world.as_owner())
        .await?;
    assert_eq!(written, 2);
    assert_eq!(
        world.stored(WORKFLOW, "graphRevision", &ids).await?,
        [json!(4), json!(8)]
    );
    assert_eq!(
        world.stored(WORKFLOW, "triggerId", &ids).await?,
        [json!("schedule"), json!("schedule")]
    );

    // Anything else is no save of the graph.
    let renamed = json!({"name": "Page"});
    world
        .update(WORKFLOW, &ids[..1], renamed, &world.as_owner())
        .await?;
    assert_eq!(
        world.stored(WORKFLOW, "graphRevision", &ids[..1]).await?,
        [json!(4)]
    );
    Ok(())
}

#[tokio::test]
async fn two_saves_that_land_together_count_two() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let id = workflow(&world, "page-on-call", 3).await?;
    let mut other_save = world.pool.begin().await?;
    sqlx::query(r#"UPDATE "Workflow" SET "graphRevision" = "graphRevision" + 1 WHERE "_id" = $1"#)
        .bind(id)
        .execute(&mut *other_save)
        .await?;
    let owner = world.as_owner();
    let ids = [id];
    let save = world.update(WORKFLOW, &ids, json!({"graph": graph("schedule")}), &owner);
    let land = async {
        until_a_statement_waits(&world.pool).await?;
        other_save.commit().await?;
        TestResult::Ok(())
    };
    let (saved, landed) = tokio::join!(save, land);
    landed?;
    assert_eq!(saved?, 1);
    assert_eq!(
        world.stored(WORKFLOW, "graphRevision", &ids).await?,
        [json!(5)]
    );
    Ok(())
}

#[tokio::test]
async fn a_save_made_to_a_revision_replaces_nothing_saved_since() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let ids = [
        workflow(&world, "page-on-call", 3).await?,
        workflow(&world, "open-a-ticket", 3).await?,
    ];
    let one = &ids[..1];
    let saved = || json!({"graph": graph("schedule")});

    let stale = save_to_revision(&world, one, saved(), json!(2)).await;
    assert_eq!(conflict(stale), "Someone else saved this workflow's graph after you read it, so this save was not made: it was made to revision 2, and the workflow is at revision 3 now. Read the workflow again and make your change to its graph, or save without miscDataProps.graphRevision to replace what they saved.");
    for no_revision in [
        json!(-1),
        json!(2.5),
        json!("3 "),
        json!("three"),
        json!([3]),
    ] {
        let given = save_to_revision(&world, one, saved(), no_revision.clone()).await;
        // Spaces around a number do not matter.
        let expected = match no_revision.as_str() {
            Some("3 ") => "not refused as a bad request: Ok(1)".to_string(),
            _ => "miscDataProps.graphRevision is the Graph Revision you read the workflow at: a whole number, 0 or more.".to_string(),
        };
        assert_eq!(refusal(given), expected, "{no_revision}");
    }
    let without_graph = save_to_revision(&world, one, json!({"name": "Page"}), json!(4)).await;
    assert_eq!(refusal(without_graph), "miscDataProps.graphRevision says which graph a save of the graph was made to: send it with the graph.");
    let of_two = save_to_revision(&world, &ids, saved(), json!(4)).await;
    assert_eq!(
        refusal(of_two),
        "A graph saved against a revision is saved to one workflow at a time."
    );
    assert_eq!(save_to_revision(&world, one, saved(), json!(4)).await?, 1);
    assert_eq!(
        world.stored(WORKFLOW, "graphRevision", &ids).await?,
        [json!(5), json!(3)]
    );
    // No revision at all replaces whatever is there.
    assert_eq!(
        save_to_revision(&world, one, saved(), Value::Null).await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_save_held_to_a_revision_is_refused_where_another_lands_first() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    for (name, written_meanwhile, refused) in [
        (
            "graph",
            r#""graphRevision" = "graphRevision" + 1"#,
            "Someone else saved this workflow's graph after you read it, so this save was not made: it was made to revision 3, and the workflow is at revision 4 now. Read the workflow again and make your change to its graph, or save without miscDataProps.graphRevision to replace what they saved.",
        ),
        (
            "name",
            r#""name" = 'Renamed'"#,
            "The workflow changed while its graph was being saved, so this save was not made. Save it again.",
        ),
    ] {
        let id = workflow(&world, name, 3).await?;
        let mut other_write = world.pool.begin().await?;
        let write = format!(
            r#"UPDATE "Workflow" SET {written_meanwhile}, "version" = "version" + 1 WHERE "_id" = $1"#
        );
        sqlx::query(sqlx::AssertSqlSafe(write))
            .bind(id)
            .execute(&mut *other_write)
            .await?;
        let ids = [id];
        let save = save_to_revision(&world, &ids, json!({"graph": graph("schedule")}), json!(3));
        let land = async {
            until_a_statement_waits(&world.pool).await?;
            other_write.commit().await?;
            TestResult::Ok(())
        };
        let (saved, landed) = tokio::join!(save, land);
        landed?;
        assert_eq!(conflict(saved), refused, "{name}");
        assert_eq!(world.row(WORKFLOW, id).await?["graph"], graph("webhook"));
    }

    // Held to nothing by OneUptime itself, whose saves name no revision.
    let id = workflow(&world, "own", 3).await?;
    let own = json!({"graph": graph("schedule")});
    world
        .update(WORKFLOW, &[id], own, &InteractionProps::root())
        .await?;
    assert_eq!(world.row(WORKFLOW, id).await?["graphRevision"], json!(4));
    Ok(())
}

/// Each change Ask AI makes for somebody is a version of its own that names Ask AI beside them,
/// and what they save themselves right before or after it stays apart from it.
#[tokio::test]
async fn the_history_says_which_versions_ask_ai_made_for_somebody() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let ada = world.as_owner();
    let mut ask_ai = world.as_owner();
    ask_ai.write_source = Some(WriteSource::AskAi);

    let new = |name: &str| json!({"name": name, "graph": graph("webhook")});
    let id = world.create(WORKFLOW, new("Page"), &ada).await?;
    for (trigger, props) in [
        ("schedule", &ada),
        ("manual", &ask_ai),
        ("email", &ask_ai),
        ("incident", &ada),
        ("alert", &ada),
    ] {
        let saved = json!({"graph": graph(trigger)});
        world.update(WORKFLOW, &[id], saved, props).await?;
    }
    let owner = world.owner;
    assert_eq!(
        versions(&world, id).await?,
        [
            json!([1, "Created", owner, null]),
            json!([2, "Changed", owner, null]),
            json!([3, "Changed", owner, "AskAi"]),
            json!([4, "Changed", owner, "AskAi"]),
            // Both of her own, one after the other.
            json!([5, "Changed", owner, null]),
        ]
    );

    // One that Ask AI makes for her says so from its first version.
    let made = world.create(WORKFLOW, new("Ticket"), &ask_ai).await?;
    assert_eq!(
        versions(&world, made).await?,
        [json!([1, "Created", owner, "AskAi"])]
    );
    Ok(())
}

/// Two saves that land together claim the same number for their versions. Neither is left out of
/// the history: the one that comes second takes the next number.
#[tokio::test]
async fn a_version_whose_number_another_save_took_gets_the_next() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let ada = world.as_owner();
    let created = json!({"name": "Page", "graph": graph("webhook")});
    let id = world.create(WORKFLOW, created, &ada).await?;
    let mut other_save = world.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO "WorkflowVersion" ("_id", "version", "projectId", "workflowId",
               "versionNumber", "versionType", "graph", "graphFingerprint", "changes",
               "changeCount", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, "projectId", "workflowId", 2, 'Changed', "graph",
                  'of the other save', '[]', 0, NOW(), NOW()
           FROM "WorkflowVersion" WHERE "workflowId" = $1"#,
    )
    .bind(id)
    .execute(&mut *other_save)
    .await?;
    let ids = [id];
    let save = world.update(WORKFLOW, &ids, json!({"graph": graph("schedule")}), &ada);
    let land = async {
        until_a_statement_waits(&world.pool).await?;
        other_save.commit().await?;
        TestResult::Ok(())
    };
    let (saved, landed) = tokio::join!(save, land);
    landed?;
    assert_eq!(saved?, 1);
    let owner = world.owner;
    assert_eq!(
        versions(&world, id).await?,
        [
            json!([1, "Created", owner, null]),
            json!([2, "Changed", null, null]),
            json!([3, "Changed", owner, null]),
        ]
    );
    Ok(())
}

/// The newest hundred versions of a workflow are kept, and no other workflow's go with an old one.
#[tokio::test]
async fn a_workflow_keeps_its_newest_hundred_versions() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let ada = world.as_owner();
    let new = |name: &str| json!({"name": name, "graph": graph("webhook")});
    let often = world.create(WORKFLOW, new("Often"), &ada).await?;
    let once = world.create(WORKFLOW, new("Once"), &ada).await?;
    sqlx::query(
        r#"INSERT INTO "WorkflowVersion" ("_id", "version", "projectId", "workflowId",
               "versionNumber", "versionType", "graph", "graphFingerprint", "changes",
               "changeCount", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, "projectId", "workflowId", number, 'Changed', "graph",
                  'of save ' || number, '[]', 0, NOW(), NOW()
           FROM "WorkflowVersion", generate_series(2, 99) AS number WHERE "workflowId" = $1"#,
    )
    .bind(often)
    .execute(&world.pool)
    .await?;
    let kept = async || -> TestResult<(i64, i32, i32)> {
        let kept = sqlx::query_as(
            r#"SELECT COUNT(*), MIN("versionNumber"), MAX("versionNumber")
               FROM "WorkflowVersion" WHERE "workflowId" = $1"#,
        );
        Ok(kept.bind(often).fetch_one(&world.pool).await?)
    };

    // One person's saves within ten minutes are one version, so two people take turns.
    let mut ask_ai = world.as_owner();
    ask_ai.write_source = Some(WriteSource::AskAi);
    for (trigger, props, newest) in [
        ("schedule", &ada, (100, 1, 100)),
        ("manual", &ask_ai, (100, 2, 101)),
        ("incident", &ada, (100, 3, 102)),
    ] {
        let saved = json!({"graph": graph(trigger)});
        world.update(WORKFLOW, &[often], saved, props).await?;
        assert_eq!(kept().await?, newest, "{trigger}");
    }
    assert_eq!(versions(&world, once).await?.len(), 1);
    Ok(())
}

/// The address belongs to the trigger, not to the page that shows it: a workflow has one as soon
/// as its graph starts with the Incoming Email trigger, and keeps it.
#[tokio::test]
async fn a_workflow_that_an_email_starts_has_an_address_however_it_was_saved() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let ada = world.as_owner();
    let new = |trigger: &str| json!({"name": trigger, "graph": graph(trigger)});
    let by_email = json!({"graph": graph("incoming-email")});

    // Made with the trigger, as the API, an import and a duplicate make one.
    let made = world.create(WORKFLOW, new("incoming-email"), &ada).await?;
    let others = [
        world.create(WORKFLOW, new("webhook"), &ada).await?,
        world.create(WORKFLOW, new("schedule"), &ada).await?,
    ];
    assert_eq!(
        world.stored(WORKFLOW, EMAIL_ADDRESS, &others).await?,
        [Value::Null, Value::Null]
    );

    // Two that get the trigger later, in one save: each has an address of its own.
    world
        .update(WORKFLOW, &others, by_email.clone(), &ada)
        .await?;
    let ids = [made, others[0], others[1]];
    let addresses = world.stored(WORKFLOW, EMAIL_ADDRESS, &ids).await?;
    let own: BTreeSet<&str> = addresses.iter().filter_map(Value::as_str).collect();
    assert_eq!(own.len(), ids.len(), "{addresses:?}");

    // A later save changes none, one that was reset included.
    let reset = json!({"incomingEmailSecretKey": Uuid::new_v4()});
    world.update(WORKFLOW, &ids[..1], reset, &ada).await?;
    let addresses_now = world.stored(WORKFLOW, EMAIL_ADDRESS, &ids).await?;
    assert_ne!(addresses_now[0], addresses[0]);
    assert_eq!(addresses_now[1..], addresses[1..]);
    world.update(WORKFLOW, &ids, by_email, &ada).await?;
    assert_eq!(
        world.stored(WORKFLOW, EMAIL_ADDRESS, &ids).await?,
        addresses_now
    );
    Ok(())
}
