//! A step of incident.io that pages one rotation of a schedule pages that
//! rotation in OneUptime too, not everybody on call in the schedule.

use ou_domain_platform::tool_import::types::{
    ImportedPolicyLevel, ImportedRestriction, ImportedRotation, NoteCode, ToolImportAction,
    ToolImportResourceKind as Kind, ToolImportSnapshot,
};

use crate::tool_import_world::{
    key, level, people_only, policy, rotation, rule, schedule, strings, ImportWorld, TestResult,
};

/// A level that pages only the rotations `names` of the schedule Platform.
fn level_of(names: &[&str]) -> ImportedPolicyLevel {
    let mut level = level(5.0, &[], &["s-platform"]);
    let keys = names
        .iter()
        .map(|name| format!("r-{}", name.to_lowercase()));
    level
        .rotation_keys_by_schedule
        .insert("s-platform".to_string(), keys.collect());
    level
}

fn on_call_from(name: &str, person: &str, from: &str, to: &str) -> ImportedRotation {
    let mut rotation = rotation(name, &[person]);
    rotation.restriction = Some(ImportedRestriction::Daily {
        start_time: from.to_string(),
        end_time: to.to_string(),
    });
    rotation
}

/// Primary and Secondary, both on call round the clock, and a path that pages
/// the first, then the second, then the whole schedule.
fn two_at_once() -> ToolImportSnapshot {
    let mut snapshot = people_only();
    snapshot.schedules.push(schedule(
        "Platform",
        vec![
            rotation("Primary", &["Ann", "Bob"]),
            rotation("Secondary", &["Cat"]),
        ],
    ));
    snapshot.policies.push(policy(
        "Urgent",
        vec![
            level_of(&["Primary"]),
            level_of(&["Secondary"]),
            level(10.0, &[], &["s-platform"]),
        ],
    ));
    snapshot
}

#[tokio::test]
async fn a_step_for_one_rotation_pages_only_the_schedule_it_became() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let (plan, _) = w.import(&two_at_once()).await?;
    let urgent = plan
        .items
        .iter()
        .find(|item| item.key == key(Kind::OnCallPolicy, "p-urgent"))
        .ok_or("the policy in the preview")?;
    assert_eq!(urgent.notes, Vec::new());
    assert_eq!(
        w.rules("Urgent").await?,
        vec![
            rule(5, &[], &["Platform"]),
            rule(5, &[], &["Platform (Secondary)"]),
            rule(10, &[], &["Platform", "Platform (Secondary)"]),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_path_brought_over_later_finds_the_rotations_by_their_layers() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let snapshot = two_at_once();
    let (run_id, _) = w.read(&snapshot).await?;
    w.start(&run_id, &[key(Kind::OnCallSchedule, "s-platform")])
        .await?;
    w.work(&run_id).await?;

    let (plan, _) = w.import(&snapshot).await?;
    let actions: Vec<ToolImportAction> = plan
        .items
        .iter()
        .filter(|item| item.kind != Kind::Person)
        .map(|item| item.action)
        .collect();
    assert_eq!(
        actions,
        vec![ToolImportAction::AlreadyImported, ToolImportAction::Create]
    );
    assert_eq!(
        w.rules("Urgent").await?,
        vec![
            rule(5, &[], &["Platform"]),
            rule(5, &[], &["Platform (Secondary)"]),
            rule(10, &[], &["Platform", "Platform (Secondary)"]),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_rotation_nobody_of_came_over_does_not_have_the_others_paged() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = two_at_once();
    // Cat is not a person OneUptime can bring over.
    for person in &mut snapshot.people {
        if person.source_id == "Cat" {
            person.email = None;
        }
    }
    w.import(&snapshot).await?;
    let paged: Vec<Vec<String>> = w
        .rules("Urgent")
        .await?
        .into_iter()
        .map(|rule| rule.schedules)
        .collect();
    assert_eq!(
        paged,
        vec![
            strings(&["Platform"]),
            strings(&["Platform (Secondary)"]),
            strings(&["Platform", "Platform (Secondary)"]),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_rotation_that_shares_its_schedule_is_said_to() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    snapshot.schedules.push(schedule(
        "Platform",
        vec![
            on_call_from("Day", "Ann", "08:00", "20:00"),
            on_call_from("Night", "Bob", "20:00", "08:00"),
        ],
    ));
    snapshot
        .policies
        .push(policy("Urgent", vec![level_of(&["Night"])]));
    let (plan, report) = w.import(&snapshot).await?;
    let policy_key = key(Kind::OnCallPolicy, "p-urgent");
    let previewed = plan
        .items
        .iter()
        .find(|item| item.key == policy_key)
        .map(|item| item.notes.clone())
        .ok_or("the policy in the preview")?;
    let reported = report
        .items
        .iter()
        .find(|item| item.key == policy_key)
        .map(|item| item.notes.clone())
        .ok_or("the policy in the report")?;
    assert_eq!(previewed, reported);
    let said: Vec<_> = previewed
        .iter()
        .map(|note| (note.code, note.values.clone().unwrap_or_default()))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].0, NoteCode::PolicyOneRotation);
    assert_eq!(said[0].1["rotation"], "Night");
    assert_eq!(said[0].1["schedule"], "Platform");
    assert_eq!(w.rules("Urgent").await?, vec![rule(5, &[], &["Platform"])]);
    Ok(())
}
