//! A step that is left out of a policy leaves its wait: whoever comes after it
//! is paged as long after the first page as in the tool.

use ou_domain_platform::tool_import::types::{
    NoteCode, ToolImportNote, ToolImportResourceKind as Kind,
};
use serde_json::Value;

use crate::tool_import_world::{
    key, level, people_only, policy, rotation, rule, schedule, ImportWorld, TestResult,
};

/// What the notes say that the first step waits in the tool.
fn notes_of_a_first_wait(notes: &[ToolImportNote]) -> Vec<Value> {
    notes
        .iter()
        .filter(|note| note.code == NoteCode::PolicyFirstStepWaits)
        .filter_map(|note| Some(note.values.as_ref()?.get("minutes")?.clone()))
        .collect()
}

#[tokio::test]
async fn whoever_comes_after_a_step_that_is_left_out_is_paged_no_earlier() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    // Cat is not a person OneUptime can bring over.
    for person in &mut snapshot.people {
        if person.source_id == "Cat" {
            person.email = None;
        }
    }
    snapshot.policies = vec![
        policy(
            "Webhook",
            vec![
                level(5.0, &["Ann"], &[]),
                level(10.0, &[], &[]),
                level(7.0, &["Bob"], &[]),
            ],
        ),
        policy(
            "Absent",
            vec![
                level(5.0, &["Ann"], &[]),
                level(10.0, &["Cat"], &[]),
                level(7.0, &["Bob"], &[]),
            ],
        ),
        policy(
            "Last",
            vec![
                level(5.0, &["Ann"], &[]),
                level(10.0, &["Bob"], &[]),
                level(20.0, &["Cat"], &[]),
            ],
        ),
    ];
    let (plan, report) = w.import(&snapshot).await?;
    for name in ["Webhook", "Absent"] {
        assert_eq!(
            w.rules(name).await?,
            vec![rule(15, &["Ann"], &[]), rule(7, &["Bob"], &[])],
            "{name}"
        );
    }
    assert_eq!(
        w.rules("Last").await?,
        vec![rule(5, &["Ann"], &[]), rule(30, &["Bob"], &[])]
    );
    for notes in (plan.items.iter().map(|item| &item.notes))
        .chain(report.items.iter().map(|item| &item.notes))
    {
        assert_eq!(notes_of_a_first_wait(notes), Vec::<Value>::new());
    }
    Ok(())
}

#[tokio::test]
async fn a_policy_whose_first_steps_are_left_out_says_how_long_they_waited() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    snapshot
        .schedules
        .push(schedule("Night", vec![rotation("Night", &["Cat"])]));
    let mut again = policy(
        "Again",
        vec![
            level(5.0, &[], &[]),
            level(10.0, &["Ann"], &[]),
            level(3.0, &["Bob"], &[]),
        ],
    );
    again.repeat_times = 2;
    let unticked = policy(
        "Unticked",
        vec![
            level(5.0, &[], &[]),
            level(20.0, &[], &["s-night"]),
            level(10.0, &["Ann"], &[]),
        ],
    );
    snapshot.policies = vec![again, unticked];
    let policies = ["p-again", "p-unticked"].map(|id| key(Kind::OnCallPolicy, id));

    let (run_id, plan) = w.read(&snapshot).await?;
    w.start(&run_id, &policies).await?;
    let report = w.work(&run_id).await?;

    // When the policy starts again, the tool waits for its first step again.
    assert_eq!(
        w.rules("Again").await?,
        vec![rule(10, &["Ann"], &[]), rule(8, &["Bob"], &[])]
    );
    assert_eq!(w.rules("Unticked").await?, vec![rule(10, &["Ann"], &[])]);

    let mut said = Vec::new();
    for policy in &policies {
        let previewed = plan.items.iter().find(|item| item.key == *policy);
        let reported = report.items.iter().find(|item| item.key == *policy);
        said.push((
            notes_of_a_first_wait(&previewed.ok_or("in the preview")?.notes),
            notes_of_a_first_wait(&reported.ok_or("in the report")?.notes),
        ));
    }
    // The preview offered the schedule of the second one; it was not ticked.
    assert_eq!(
        said,
        vec![
            (vec![Value::from(5)], vec![Value::from(5)]),
            (vec![Value::from(5)], vec![Value::from(25)]),
        ]
    );
    Ok(())
}
