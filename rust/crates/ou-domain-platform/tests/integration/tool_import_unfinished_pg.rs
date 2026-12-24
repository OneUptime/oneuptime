//! What an import could not finish is finished by the next one (#18618): it adds what is missing,
//! makes nothing twice, and a policy that came over in the meantime pages the finished schedule.

use ou_domain_platform::tool_import::types::{
    ImportedRestriction, ImportedRotation, ImportedService, ImportedTeam, NoteCode, ToolImportNote,
    ToolImportOutcome, ToolImportPlan, ToolImportReport, ToolImportReportItem,
    ToolImportResourceKind as Kind, ToolImportSnapshot,
};
use sqlx::PgPool;

use crate::tool_import_world::{
    key, level, people_only, policy, rotation, rule, schedule, strings, ImportWorld, TestResult,
};

const SCHEDULE: &str = "OnCallDutyPolicySchedule";
const LAYER: &str = "OnCallDutyPolicyScheduleLayer";

/// A rotation that is on call from `from` to `to` every day.
fn during(from: &str, to: &str, rotation: ImportedRotation) -> ImportedRotation {
    ImportedRotation {
        restriction: Some(ImportedRestriction::Daily {
            start_time: from.to_string(),
            end_time: to.to_string(),
        }),
        ..rotation
    }
}

/// People, and the schedule "Platform" with a layer for the day and one for the night.
fn day_and_night(day: &[&str], night: &[&str]) -> ToolImportSnapshot {
    let mut snapshot = people_only();
    let rotations = vec![
        during("09:00", "21:00", rotation("Day", day)),
        during("21:00", "09:00", rotation("Night", night)),
    ];
    snapshot.schedules = vec![schedule("Platform", rotations)];
    snapshot
}

/// A schedule with its layers, as [`ImportWorld::schedules`] tells it.
fn has(name: &str, layers: &[&str]) -> (String, Vec<String>) {
    (name.to_string(), strings(layers))
}

/// What the report says of one item.
fn said_of<'r>(
    report: &'r ToolImportReport,
    kind: Kind,
    source_id: &str,
) -> Result<&'r ToolImportReportItem, String> {
    let wanted = key(kind, source_id);
    (report.items.iter())
        .find(|item| item.key == wanted)
        .ok_or(format!("the report says nothing of {wanted}"))
}

fn says(notes: &[ToolImportNote], code: NoteCode) -> bool {
    notes.iter().any(|note| note.code == code)
}

/// The keys of what the preview goes on with. All of it is ticked.
fn gone_on_with(plan: &ToolImportPlan) -> Vec<&str> {
    (plan.items.iter())
        .filter(|item| says(&item.notes, NoteCode::UnfinishedIsCompleted))
        .filter(|item| item.is_selected_by_default)
        .map(|item| item.key.as_str())
        .collect()
}

/// Reads the tool once more: nothing is left to bring over.
async fn nothing_is_left(w: &ImportWorld, snapshot: &ToolImportSnapshot) -> TestResult {
    let (_, plan) = w.read(snapshot).await?;
    let offered: Vec<&str> = (plan.items.iter())
        .filter(|item| item.is_selectable)
        .map(|item| item.key.as_str())
        .collect();
    assert_eq!(offered, Vec::<&str>::new());
    Ok(())
}

async fn names(pool: &PgPool, query: &'static str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(query).fetch_all(pool).await
}

#[tokio::test]
async fn a_layer_that_was_refused_is_added_to_the_same_schedule() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = day_and_night(&["Ann", "Bob"], &["Cat", "Dan"]);
    snapshot.policies = vec![policy("Urgent", vec![level(5.0, &[], &["s-platform"])])];
    w.refuse(LAYER, r#"NEW."name" = 'Night'"#).await?;
    let mut made = Vec::new();
    // The second import cannot finish it either.
    for expected in [Vec::new(), vec!["OnCallSchedule:s-platform"]] {
        let (plan, report) = w.import(&snapshot).await?;
        assert_eq!(gone_on_with(&plan), expected);
        let failed = said_of(&report, Kind::OnCallSchedule, "s-platform")?;
        assert_eq!(failed.outcome, ToolImportOutcome::Failed);
        assert_eq!(failed.record_ids.len(), 1);
        made.extend(failed.record_ids.clone());
        assert_eq!(w.schedules().await?, [has("Platform", &["Day: Ann, Bob"])]);
        assert_eq!(w.rules("Urgent").await?, [rule(5, &[], &["Platform"])]);
        // The policy came over with the first one: whoever is on call in it is paged.
        let urgent = said_of(&report, Kind::OnCallPolicy, "p-urgent")?;
        let is_first = expected.is_empty();
        assert_eq!(says(&urgent.notes, NoteCode::ScheduleUnfinished), is_first);
    }

    w.refuse_nothing().await?;
    let (plan, report) = w.import(&snapshot).await?;
    assert_eq!(gone_on_with(&plan), ["OnCallSchedule:s-platform"]);
    let finished = said_of(&report, Kind::OnCallSchedule, "s-platform")?;
    assert_eq!(finished.outcome, ToolImportOutcome::Created);
    made.extend(finished.record_ids.clone());
    made.dedup();
    assert_eq!(made.len(), 1, "one schedule all the time");
    assert_eq!(
        w.schedules().await?,
        [has("Platform", &["Day: Ann, Bob", "Night: Cat, Dan"])]
    );
    assert_eq!(w.rules("Urgent").await?, [rule(5, &[], &["Platform"])]);
    nothing_is_left(&w, &snapshot).await
}

#[tokio::test]
async fn the_second_schedule_that_one_becomes_is_made_and_paged() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    // On call at the same hours, so each has a schedule of its own.
    let rotations = vec![
        rotation("Primary", &["Ann"]),
        rotation("Secondary", &["Bob"]),
    ];
    snapshot.schedules = vec![schedule("Platform", rotations)];
    snapshot.policies = vec![policy("Urgent", vec![level(5.0, &[], &["s-platform"])])];
    w.refuse(SCHEDULE, r#"NEW."name" LIKE '%Secondary%'"#)
        .await?;
    let (_, report) = w.import(&snapshot).await?;
    let failed = said_of(&report, Kind::OnCallSchedule, "s-platform")?;
    assert_eq!(failed.outcome, ToolImportOutcome::Failed);
    let first = has("Platform", &["Primary: Ann"]);
    assert_eq!(w.schedules().await?, std::slice::from_ref(&first));
    assert_eq!(w.rules("Urgent").await?, [rule(5, &[], &["Platform"])]);

    w.refuse_nothing().await?;
    let (plan, report) = w.import(&snapshot).await?;
    assert_eq!(
        gone_on_with(&plan),
        ["OnCallSchedule:s-platform", "OnCallPolicy:p-urgent"]
    );
    let finished = said_of(&report, Kind::OnCallSchedule, "s-platform")?;
    assert_eq!(finished.outcome, ToolImportOutcome::Created);
    assert_eq!(finished.record_ids.len(), 2);
    assert_eq!(finished.record_ids.first(), failed.record_ids.first());
    let second = has("Platform (Secondary)", &["Secondary: Bob"]);
    assert_eq!(w.schedules().await?, [first, second]);
    let both = rule(5, &[], &["Platform", "Platform (Secondary)"]);
    assert_eq!(w.rules("Urgent").await?, [both]);
    nothing_is_left(&w, &snapshot).await
}

#[tokio::test]
async fn a_level_that_was_refused_is_added_where_it_belongs() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    // The second level pages nobody, so its time goes to the one before it.
    let levels = vec![
        level(5.0, &["Ann"], &[]),
        level(10.0, &[], &[]),
        level(7.0, &["Bob"], &[]),
        level(3.0, &["Cat"], &[]),
    ];
    snapshot.policies = vec![policy("Urgent", levels.clone()), policy("Tuned", levels)];
    let table = "OnCallDutyPolicyEscalationRule";
    w.refuse(table, r#"NEW."escalateAfterInMinutes" = 7"#)
        .await?;
    let (_, report) = w.import(&snapshot).await?;
    for (id, name) in [("p-urgent", "Urgent"), ("p-tuned", "Tuned")] {
        let failed = said_of(&report, Kind::OnCallPolicy, id)?;
        assert_eq!(failed.outcome, ToolImportOutcome::Failed);
        assert_eq!(failed.record_ids.len(), 1);
        assert_eq!(w.rules(name).await?, [rule(15, &["Ann"], &[])]);
    }

    // Somebody has the first level of one of them wait longer.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyEscalationRule" SET "escalateAfterInMinutes" = 30
            WHERE "onCallDutyPolicyId" =
                  (SELECT "_id" FROM "OnCallDutyPolicy" WHERE "name" = 'Tuned')"#,
    )
    .execute(&w.pool)
    .await?;
    w.refuse_nothing().await?;
    let (plan, _) = w.import(&snapshot).await?;
    let mut offered = gone_on_with(&plan);
    offered.sort_unstable();
    assert_eq!(offered, ["OnCallPolicy:p-tuned", "OnCallPolicy:p-urgent"]);
    for (name, first_wait) in [("Urgent", 15), ("Tuned", 30)] {
        assert_eq!(
            w.rules(name).await?,
            [
                rule(first_wait, &["Ann"], &[]),
                rule(7, &["Bob"], &[]),
                rule(3, &["Cat"], &[]),
            ],
            "{name}"
        );
    }
    nothing_is_left(&w, &snapshot).await
}

#[tokio::test]
async fn a_policy_pages_the_schedule_that_could_not_come_over_before_it() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    snapshot.schedules = vec![schedule("Platform", vec![rotation("Primary", &["Ann"])])];
    let levels = vec![level(5.0, &["Bob"], &[]), level(10.0, &[], &["s-platform"])];
    snapshot.policies = vec![policy("Urgent", levels)];
    w.refuse(SCHEDULE, "TRUE").await?;
    let (_, report) = w.import(&snapshot).await?;
    let failed = said_of(&report, Kind::OnCallSchedule, "s-platform")?;
    assert_eq!(failed.outcome, ToolImportOutcome::Failed);
    assert_eq!(failed.record_ids, Vec::<String>::new());
    // The time of the level that is left out goes to the one before it.
    assert_eq!(w.rules("Urgent").await?, [rule(15, &["Bob"], &[])]);

    w.refuse_nothing().await?;
    let (plan, _) = w.import(&snapshot).await?;
    assert_eq!(gone_on_with(&plan), ["OnCallPolicy:p-urgent"]);
    assert_eq!(
        w.rules("Urgent").await?,
        [rule(5, &["Bob"], &[]), rule(10, &[], &["Platform"])]
    );
    nothing_is_left(&w, &snapshot).await
}

/// Versions before this one took a schedule that they could not finish for one that did not come
/// over at all, and the policy for finished.
#[tokio::test]
async fn a_policy_that_lacks_a_schedule_of_an_older_import_gets_it_and_stays_as_it_is() -> TestResult
{
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = day_and_night(&["Ann"], &["Bob"]);
    let levels = vec![level(5.0, &["Cat"], &["s-platform"])];
    snapshot.policies = vec![policy("Urgent", levels)];
    w.refuse(LAYER, r#"NEW."name" = 'Night'"#).await?;
    w.import(&snapshot).await?;
    for change in [
        r#"DELETE FROM "OnCallDutyPolicyEscalationRuleSchedule""#,
        r#"UPDATE "OnCallDutyPolicyEscalationRule" SET "escalateAfterInMinutes" = 30"#,
    ] {
        sqlx::query(change).execute(&w.pool).await?;
    }
    assert_eq!(w.rules("Urgent").await?, [rule(30, &["Cat"], &[])]);

    w.refuse_nothing().await?;
    let (plan, _) = w.import(&snapshot).await?;
    assert_eq!(
        gone_on_with(&plan),
        ["OnCallSchedule:s-platform", "OnCallPolicy:p-urgent"]
    );
    assert_eq!(
        w.schedules().await?,
        [has("Platform", &["Day: Ann", "Night: Bob"])]
    );
    assert_eq!(
        w.rules("Urgent").await?,
        [rule(30, &["Cat"], &["Platform"])]
    );
    nothing_is_left(&w, &snapshot).await
}

#[tokio::test]
async fn whoever_comes_over_later_takes_the_turn_that_is_theirs() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let whole = day_and_night(&["Ann", "Bob", "Cat"], &["Dan"]);
    let mut without_bob = whole.clone();
    for person in &mut without_bob.people {
        if person.source_id == "Bob" {
            person.email = None;
        }
    }
    w.refuse(LAYER, r#"NEW."name" = 'Night'"#).await?;
    w.import(&without_bob).await?;
    assert_eq!(w.schedules().await?, [has("Platform", &["Day: Ann, Cat"])]);

    w.refuse_nothing().await?;
    w.import(&whole).await?;
    assert_eq!(
        w.schedules().await?,
        [has("Platform", &["Day: Ann, Bob, Cat", "Night: Dan"])]
    );
    nothing_is_left(&w, &whole).await
}

#[tokio::test]
async fn an_unfinished_schedule_that_is_left_unticked_is_paged_as_it_is() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = day_and_night(&["Ann"], &["Bob"]);
    w.refuse(LAYER, r#"NEW."name" = 'Night'"#).await?;
    w.import(&snapshot).await?;
    w.refuse_nothing().await?;

    snapshot.policies = vec![policy("Urgent", vec![level(5.0, &[], &["s-platform"])])];
    let (run_id, _) = w.read(&snapshot).await?;
    w.start(&run_id, &[key(Kind::OnCallPolicy, "p-urgent")])
        .await?;
    let report = w.work(&run_id).await?;
    let urgent = said_of(&report, Kind::OnCallPolicy, "p-urgent")?;
    assert_eq!(urgent.outcome, ToolImportOutcome::Created);
    assert!(says(&urgent.notes, NoteCode::ScheduleUnfinished));
    assert_eq!(w.rules("Urgent").await?, [rule(5, &[], &["Platform"])]);
    assert_eq!(w.schedules().await?, [has("Platform", &["Day: Ann"])]);
    Ok(())
}

#[tokio::test]
async fn a_team_gets_the_member_and_a_service_the_owner_that_was_refused() -> TestResult {
    let Some(w) = ImportWorld::new().await? else {
        return Ok(());
    };
    let mut snapshot = people_only();
    snapshot.teams = vec![ImportedTeam {
        source_id: "t-ops".to_string(),
        name: "Ops".to_string(),
        description: None,
        member_source_ids: strings(&["Ann", "Bob"]),
        notes: Vec::new(),
    }];
    snapshot.services = vec![ImportedService {
        source_id: "v-checkout".to_string(),
        name: "Checkout".to_string(),
        description: None,
        owner_team_source_ids: strings(&["t-ops"]),
        is_enabled: None,
        notes: Vec::new(),
    }];
    let members = r#"SELECT t."name" || ': ' || u."name" FROM "TeamMember" m
                       JOIN "Team" t ON t."_id" = m."teamId"
                       JOIN "User" u ON u."_id" = m."userId"
                      WHERE t."name" LIKE 'Ops%' ORDER BY 1"#;
    let owners = r#"SELECT v."name" || ': ' || t."name" FROM "Service" v
                      LEFT JOIN "ServiceOwnerTeam" o ON o."serviceId" = v."_id"
                      LEFT JOIN "Team" t ON t."_id" = o."teamId"
                     ORDER BY 1"#;
    let bob = names(
        &w.pool,
        r#"SELECT "_id"::text FROM "User" WHERE "name" = 'Bob'"#,
    )
    .await?;
    let bob = bob.first().ok_or("Bob is in the project")?;
    w.refuse("TeamMember", &format!(r#"NEW."userId" = '{bob}'"#))
        .await?;
    w.refuse("ServiceOwnerTeam", "TRUE").await?;
    let (_, report) = w.import(&snapshot).await?;
    let team = said_of(&report, Kind::Team, "t-ops")?;
    assert!(says(&team.notes, NoteCode::PartNotAdded));
    assert_eq!(names(&w.pool, members).await?, ["Ops: Ann"]);

    w.refuse_nothing().await?;
    let (plan, report) = w.import(&snapshot).await?;
    assert_eq!(gone_on_with(&plan), ["Team:t-ops", "Service:v-checkout"]);
    assert_eq!(
        said_of(&report, Kind::Team, "t-ops")?.record_ids,
        team.record_ids
    );
    assert_eq!(names(&w.pool, members).await?, ["Ops: Ann", "Ops: Bob"]);
    assert_eq!(names(&w.pool, owners).await?, ["Checkout: Ops"]);
    nothing_is_left(&w, &snapshot).await
}
