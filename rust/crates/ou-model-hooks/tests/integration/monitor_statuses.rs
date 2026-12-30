//! What a change of a project's monitor statuses brings with it (#16823): its network sites
//! roll up again, and a status only deleted monitors are in can be deleted.

use super::support::{TestResult, World};
use chrono::{DateTime, Utc};
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};
use uuid::Uuid;

const STATUS: &str = "MonitorStatus";
const SITE: &str = "NetworkSite";

/// When a site no change marks is due.
const LATER: &str = "2035-01-01T00:00:00Z";

fn status(name: &str, priority: i32) -> Value {
    json!({
        "name": name,
        "slug": name,
        "color": "#eab308",
        "priority": priority,
        "isOperationalState": name == "Operational",
        "isOfflineState": name == "Offline",
    })
}

/// A status as `project` has it, stored with no hook run.
async fn add_status(world: &World, project: Uuid, name: &str, priority: i32) -> TestResult<Uuid> {
    let mut status = status(name, priority);
    status["projectId"] = json!(project);
    world.insert(STATUS, status).await
}

/// A monitor of `project` in `status`, deleted or not.
async fn add_monitor(
    world: &World,
    project: Uuid,
    status: Uuid,
    is_deleted: bool,
) -> TestResult<Uuid> {
    let name = format!("monitor-{}", Uuid::new_v4().simple());
    let monitor = json!({
        "projectId": project,
        "name": name,
        "slug": name,
        "monitorType": "Manual",
        "currentMonitorStatusId": status,
    });
    let monitor = world.insert("Monitor", monitor).await?;
    if is_deleted {
        sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(monitor)
            .execute(&world.pool)
            .await?;
    }
    Ok(monitor)
}

/// A network site of `project` that is due years from now.
async fn add_site(world: &World, project: Uuid) -> TestResult<Uuid> {
    let site = json!({"projectId": project, "name": "HQ", "slug": "hq", "nextRollupDueAt": LATER});
    world.insert(SITE, site).await
}

/// Which of `sites` were made due, each due years from now again afterwards.
async fn made_due(world: &World, sites: &[Uuid]) -> TestResult<Vec<bool>> {
    let mut made_due = Vec::new();
    for due_at in world.stored(SITE, "nextRollupDueAt", sites).await? {
        let due_at: DateTime<Utc> = due_at.as_str().ok_or("a site is due at no time")?.parse()?;
        made_due.push(due_at <= Utc::now());
    }
    let later = json!({"nextRollupDueAt": LATER});
    let props = InteractionProps::root_no_hooks();
    world.update(SITE, sites, later, &props).await?;
    Ok(made_due)
}

#[tokio::test]
async fn the_network_sites_of_a_project_are_due_when_its_monitor_statuses_change() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (own, owner) = (world.project, world.as_owner());
    let other = world.add_project("Globex").await?;
    add_status(&world, own, "Operational", 1).await?;
    let degraded = add_status(&world, own, "Degraded", 2).await?;
    let offline = add_status(&world, own, "Offline", 3).await?;
    let of_other = add_status(&world, other, "Degraded", 5).await?;
    let sites = [add_site(&world, own).await?, add_site(&world, other).await?];

    let slow = world.create(STATUS, status("Slow", 2), &owner).await?;
    assert_eq!(made_due(&world, &sites).await?, [true, false], "created");

    // What a site's rollup does not read of a status, and what stays as it is.
    let renamed = json!({"name": "Slower", "color": "#f97316"});
    world.update(STATUS, &[slow], renamed, &owner).await?;
    let stored = world.row(STATUS, slow).await?;
    let same = json!({"priority": stored["priority"], "isOfflineState": false});
    world.update(STATUS, &[slow], same, &owner).await?;
    assert_eq!(made_due(&world, &sites).await?, [false, false], "renamed");

    // One update of both projects' statuses changes only the one that had another priority.
    let root = InteractionProps::root_no_hooks();
    let fifth = || json!({"priority": 5});
    world
        .update(STATUS, &[degraded], json!({"priority": 4}), &root)
        .await?;
    let both = [degraded, of_other];
    let changed = world
        .update(STATUS, &both, fifth(), &InteractionProps::root())
        .await?;
    assert_eq!(changed, 2);
    assert_eq!(made_due(&world, &sites).await?, [true, false], "changed");

    world
        .move_in_list(STATUS, degraded, offline, &owner)
        .await?;
    assert_eq!(made_due(&world, &sites).await?, [true, false], "moved");

    world.delete(STATUS, &[slow], &owner).await?;
    assert_eq!(made_due(&world, &sites).await?, [true, false], "deleted");
    Ok(())
}

#[tokio::test]
async fn a_status_only_deleted_monitors_are_in_can_be_deleted() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (own, owner) = (world.project, world.as_owner());
    let other = world.add_project("Globex").await?;
    // Operational as well, older than the other one and lower in the list.
    let mut spare = status("Spare", 4);
    spare["isOperationalState"] = json!(true);
    world.insert(STATUS, spare).await?;
    let slow = add_status(&world, own, "Slow", 1).await?;
    let operational = add_status(&world, own, "Operational", 2).await?;
    let degraded = add_status(&world, own, "Degraded", 3).await?;
    // A project whose statuses are none of them the operational one.
    let of_other = add_status(&world, other, "Degraded", 1).await?;
    let left_of_other = add_status(&world, other, "Unknown", 2).await?;

    let gone = add_monitor(&world, own, degraded, true).await?;
    let gone_of_other = add_monitor(&world, other, of_other, true).await?;
    let elsewhere = add_monitor(&world, own, slow, true).await?;
    let removed = world
        .delete(STATUS, &[degraded, of_other], &InteractionProps::root())
        .await?;
    assert_eq!(removed, 2);
    assert_eq!(
        world
            .stored(
                "Monitor",
                "currentMonitorStatusId",
                &[gone, gone_of_other, elsewhere]
            )
            .await?,
        [json!(operational), json!(left_of_other), json!(slow)]
    );

    // One a monitor of the project is in now is not.
    let watched = add_monitor(&world, own, slow, false).await?;
    let given = world.delete(STATUS, &[slow], &owner).await;
    assert!(given.is_err(), "{given:?}");
    assert_eq!(
        world
            .stored("Monitor", "currentMonitorStatusId", &[watched])
            .await?,
        [json!(slow)]
    );
    Ok(())
}
