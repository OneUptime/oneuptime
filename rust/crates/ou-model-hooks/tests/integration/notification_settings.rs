//! The priority a person is told of new security cases from (#16822): one of their project's, and
//! only in the setting of that event.

use super::support::{refusal, TestResult, World};
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};
use uuid::Uuid;

const SETTING: &str = "UserNotificationSetting";
const PRIORITY: &str = "SecurityCasePriority";
const CASE_OPENED: &str =
    "Send notification when a security case opens or rises to my chosen priority";
const CASE_ASSIGNED: &str =
    "Send notification when a security case is assigned to me or to a team I am on";
const ANOTHER_EVENT: &str = "Only the New Security Case setting has a priority to choose.";
const NOT_THIS_PROJECT_S: &str = "Choose one of this project's security case priorities.";
const RETIRED: &str = "\"Retired\" is an archived security case priority and can't be picked. Choose another, or unarchive it in Security Events > Settings > Case Priorities.";

async fn priority_in(world: &World, project: Uuid, name: &str) -> TestResult<Uuid> {
    let priority = json!({"projectId": project, "name": name, "color": "#ff0000", "order": 1});
    world.insert(PRIORITY, priority).await
}

async fn setting_of(world: &World, person: Uuid, event: &str) -> TestResult<Uuid> {
    let setting = json!({"userId": person, "eventType": event});
    world.insert(SETTING, setting).await
}

/// The project's own priority, under either of its two names; no other project's, and none that
/// is not there. Nobody chooses an archived one, but a setting that has it keeps it.
#[tokio::test]
async fn a_setting_tells_from_a_priority_of_its_project() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let other_project = world.add_project("Other").await?;
    let high = priority_in(&world, world.project, "High").await?;
    let retired = priority_in(&world, world.project, "Retired").await?;
    let archive = json!({"isArchived": true});
    let as_oneuptime = InteractionProps::root();
    world
        .update(
            PRIORITY,
            &[retired],
            archive,
            &InteractionProps::root_no_hooks(),
        )
        .await?;
    let theirs = priority_in(&world, other_project, "High").await?;
    let missing = Uuid::new_v4();

    let new_setting = |person: Uuid, choice: Value| {
        let mut setting = choice;
        setting["projectId"] = json!(world.project);
        setting["userId"] = json!(person);
        setting["eventType"] = json!(CASE_OPENED);
        setting
    };
    let person = world.add_member("grace").await?;
    let setting = setting_of(&world, person, CASE_OPENED).await?;
    for id in [theirs, missing] {
        for choice in [
            json!({"minimumSecurityCasePriorityId": id}),
            json!({"minimumSecurityCasePriority": {"_id": id}}),
        ] {
            let changed = world
                .update(SETTING, &[setting], choice.clone(), &as_oneuptime)
                .await;
            assert_eq!(refusal(changed), NOT_THIS_PROJECT_S, "{choice}");
            let created = new_setting(world.owner, choice.clone());
            let created = world.create(SETTING, created, &as_oneuptime).await;
            assert_eq!(refusal(created), NOT_THIS_PROJECT_S, "{choice}");
        }
    }
    let stored = |ids: [Uuid; 1]| {
        let world = &world;
        async move {
            let column = "minimumSecurityCasePriorityId";
            world.stored(SETTING, column, &ids).await
        }
    };
    assert_eq!(stored([setting]).await?, [Value::Null]);

    let as_grace = world.as_person(person, "ProjectMember");
    let archived = json!({"minimumSecurityCasePriority": {"_id": retired}});
    let changed = world
        .update(SETTING, &[setting], archived.clone(), &as_grace)
        .await;
    assert_eq!(refusal(changed), RETIRED);
    assert_eq!(stored([setting]).await?, [Value::Null]);
    for (id, choice, by) in [
        (
            high,
            json!({"minimumSecurityCasePriorityId": high}),
            &as_grace,
        ),
        (retired, archived.clone(), &as_oneuptime),
        (retired, archived, &as_grace),
    ] {
        world
            .update(SETTING, &[setting], choice.clone(), by)
            .await?;
        assert_eq!(stored([setting]).await?, [json!(id)]);
        let created = new_setting(world.add_member("ken").await?, choice);
        let created = world.create(SETTING, created, &as_oneuptime).await?;
        assert_eq!(stored([created]).await?, [json!(id)]);
    }
    // Whoever signs in is refused another project's too, whichever check finds it first.
    let choice = json!({"minimumSecurityCasePriorityId": theirs});
    let changed = world.update(SETTING, &[setting], choice, &as_grace).await;
    assert!(changed.is_err(), "{changed:?}");
    assert_eq!(stored([setting]).await?, [json!(retired)]);

    let two = json!({"minimumSecurityCasePriorityId": high, "minimumSecurityCasePriority": {"_id": retired}});
    let changed = world.update(SETTING, &[setting], two, &as_grace).await;
    assert_eq!(
        refusal(changed),
        "Conflicting Minimum Security Case Priority references were provided. minimumSecurityCasePriorityId and minimumSecurityCasePriority are names for the same field and must hold the same value: send only one of them, or the same id in each."
    );
    Ok(())
}

/// A priority lands on the settings the database holds, each of them for the event it was made
/// for: one of another event refuses the whole update.
#[tokio::test]
async fn only_the_setting_of_new_security_cases_has_a_priority() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let high = priority_in(&world, world.project, "High").await?;
    let opened = setting_of(&world, world.owner, CASE_OPENED).await?;
    let assigned = setting_of(&world, world.owner, CASE_ASSIGNED).await?;
    let as_owner = world.as_owner();
    let choice = json!({"minimumSecurityCasePriorityId": high});
    for settings in [vec![assigned], vec![opened, assigned]] {
        let changed = world
            .update(SETTING, &settings, choice.clone(), &as_owner)
            .await;
        assert_eq!(refusal(changed), ANOTHER_EVENT);
    }
    // Not even one that would be another event's by the same update.
    let mut moved = choice.clone();
    moved["eventType"] = json!(CASE_OPENED);
    let changed = world.update(SETTING, &[assigned], moved, &as_owner).await;
    assert_eq!(refusal(changed), ANOTHER_EVENT);
    let person = world.add_member("grace").await?;
    let mut created = choice.clone();
    created["userId"] = json!(person);
    created["eventType"] = json!(CASE_ASSIGNED);
    created["projectId"] = json!(world.project);
    let created = world
        .create(SETTING, created, &InteractionProps::root())
        .await;
    assert_eq!(refusal(created), ANOTHER_EVENT);
    let column = "minimumSecurityCasePriorityId";
    assert_eq!(
        world.stored(SETTING, column, &[opened, assigned]).await?,
        [Value::Null, Value::Null]
    );

    world.update(SETTING, &[opened], choice, &as_owner).await?;
    // Taking a priority back is no choice of one, whatever the setting is of.
    let none = json!({"minimumSecurityCasePriorityId": null, "alertByEmail": false});
    let changed = world
        .update(SETTING, &[opened, assigned], none, &as_owner)
        .await?;
    assert_eq!(changed, 2);
    assert_eq!(
        world
            .stored(SETTING, "alertByEmail", &[opened, assigned])
            .await?,
        [json!(false), json!(false)]
    );
    Ok(())
}
