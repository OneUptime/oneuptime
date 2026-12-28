//! A new record starts in the first of the states that a new one can start in, as its project's
//! list shows them, and not in the one that was made first (#20960).

use super::support::{TestResult, World};
use serde_json::{json, Value};

/// A state of a project at `number` of its list, with the `flag` of those a new record starts in.
fn state(name: &str, column: &str, number: i32, flag: &str) -> Value {
    json!({ "name": name, "slug": name, "color": "#22c55e", column: number, flag: true })
}

#[tokio::test]
async fn a_new_record_starts_in_the_first_state_of_the_list_and_not_in_the_oldest() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let monitor = json!({ "name": "Checkout", "monitorType": "Manual" });
    let event = json!({
        "title": "Move to the new database",
        "startsAt": "2035-01-01T00:00:00Z",
        "endsAt": "2035-01-01T02:00:00Z",
    });
    for (states, number, flag, records, starts_in, record) in [
        (
            "MonitorStatus",
            "priority",
            "isOperationalState",
            "Monitor",
            "currentMonitorStatusId",
            monitor,
        ),
        (
            "ScheduledMaintenanceState",
            "order",
            "isScheduledState",
            "ScheduledMaintenance",
            "currentScheduledMaintenanceStateId",
            event,
        ),
    ] {
        // The older of the two stands lower in the list.
        world
            .insert(states, state("lower", number, 2, flag))
            .await?;
        let first = world
            .insert(states, state("first", number, 1, flag))
            .await?;

        let record = world.create(records, record, &owner).await?;

        let given = world.stored(records, starts_in, &[record]).await?;
        assert_eq!(given, [json!(first)], "{records}");
    }
    Ok(())
}
