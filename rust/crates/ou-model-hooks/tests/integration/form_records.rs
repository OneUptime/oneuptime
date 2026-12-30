//! A form names its project's own records, in its settings and in its questions (#17079): any
//! other is refused as the form is saved, and one deleted since keeps nobody from changing it.

use super::support::{refusal, TestResult, World};
use ou_db_pg::{find_table, InteractionProps};
use ou_model_hooks::form::{get_default_form_fields, FormTargetType};
use serde_json::{json, Value};
use uuid::Uuid;

const FORM: &str = "Form";
const NOT_OFFERED: &str = "A question offers a record that does not belong to this project. Choose from the project's own.";

/// The settings that name records, by what the form creates: what a refusal calls each, and the
/// table it names a record of.
const SETTINGS: [(&str, &str, &str, &str); 17] = [
    (
        "Incident",
        "incidentSeverityId",
        "Severity",
        "IncidentSeverity",
    ),
    (
        "Incident",
        "incidentTemplateId",
        "Incident Template",
        "IncidentTemplate",
    ),
    ("Incident", "monitorIds", "Monitors", "Monitor"),
    ("Incident", "labelIds", "Labels", "Label"),
    (
        "Incident",
        "onCallDutyPolicyIds",
        "On-Call Policies",
        "OnCallDutyPolicy",
    ),
    ("Incident", "ownerTeamIds", "Owner Teams", "Team"),
    (
        "Incident",
        "triggerWorkflowId",
        "Trigger Workflow",
        "Workflow",
    ),
    ("Alert", "alertSeverityId", "Severity", "AlertSeverity"),
    ("Alert", "alertStateId", "Initial State", "AlertState"),
    ("Alert", "monitorId", "Monitor", "Monitor"),
    ("Alert", "labelIds", "Labels", "Label"),
    (
        "Alert",
        "onCallDutyPolicyIds",
        "On-Call Policies",
        "OnCallDutyPolicy",
    ),
    ("Alert", "ownerTeamIds", "Owner Teams", "Team"),
    ("ScheduledMaintenance", "monitorIds", "Monitors", "Monitor"),
    (
        "ScheduledMaintenance",
        "statusPageIds",
        "Status Pages",
        "StatusPage",
    ),
    (
        "ScheduledMaintenance",
        "ownerTeamIds",
        "Owner Teams",
        "Team",
    ),
    (
        "ScheduledMaintenance",
        "triggerWorkflowId",
        "Trigger Workflow",
        "Workflow",
    ),
];

/// A record of `table` in `project`, with the columns the table cannot do without.
async fn record(world: &World, table: &str, project: Uuid) -> TestResult<Uuid> {
    let name = format!("{table}-{}", Uuid::new_v4().simple());
    let mut row = json!({"projectId": project});
    let of_table = find_table(table).ok_or("no such table")?;
    for (column, value) in [
        ("name", json!(name)),
        ("slug", json!(name)),
        ("templateName", json!(name)),
        ("templateDescription", json!(name)),
        ("title", json!(name)),
        ("color", json!("#2ab57d")),
        ("order", json!(1)),
        ("priority", json!(1)),
        ("monitorType", json!("Manual")),
    ] {
        if of_table.find_column(column).is_some() {
            row[column] = value;
        }
    }
    if table == "Monitor" {
        let status = Box::pin(record(world, "MonitorStatus", project)).await?;
        row["currentMonitorStatusId"] = json!(status);
    }
    world.insert(table, row).await
}

/// A setting that names these records: a list, or the first of them.
fn setting(key: &str, ids: &[Uuid]) -> Value {
    let named = if key.ends_with("Ids") {
        json!(ids)
    } else {
        json!(ids.first())
    };
    json!({ key: named })
}

fn form(creates: &str, settings: Value) -> Value {
    let name = format!("Ask us {}", Uuid::new_v4());
    json!({"name": name, "targetType": creates, "targetSettings": settings})
}

#[tokio::test]
async fn a_forms_settings_name_only_records_of_its_project() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let elsewhere = world.add_project("Elsewhere").await?;
    for (creates, key, called, table) in SETTINGS {
        let ours = record(&world, table, world.project).await?;
        let theirs = record(&world, table, elsewhere).await?;
        let saved = form(creates, setting(key, &[ours]));
        let saved = world.create(FORM, saved, &owner).await?;
        for id in [theirs, Uuid::new_v4()] {
            let why = format!("This form references records that are not in this project: {called} \"{id}\". Please pick values from this project and try again.");
            let named = setting(key, &[id]);
            let created = world
                .create(FORM, form(creates, named.clone()), &owner)
                .await;
            assert_eq!(refusal(created), why);
            let edit = json!({"targetSettings": named});
            let edited = world.update(FORM, &[saved], edit, &owner).await;
            assert_eq!(refusal(edited), why);
        }
        let stored = world.row(FORM, saved).await?;
        assert_eq!(stored["targetSettings"], setting(key, &[ours]));
    }

    let stranger = world.add_user("eve").await?;
    for creates in ["Incident", "Alert", "ScheduledMaintenance"] {
        let ours = setting("ownerUserIds", &[world.owner]);
        let saved = world.create(FORM, form(creates, ours), &owner).await?;
        let both = setting("ownerUserIds", &[world.owner, stranger]);
        let why = "Owner Users: every owner must be a member of this project.";
        let created = world
            .create(FORM, form(creates, both.clone()), &owner)
            .await;
        assert_eq!(refusal(created), why);
        let edit = json!({"targetSettings": both});
        let edited = world.update(FORM, &[saved], edit, &owner).await;
        assert_eq!(refusal(edited), why);
    }
    Ok(())
}

/// The questions a form of this kind starts with, and one more.
fn asking(creates: &str, more: &Value) -> TestResult<Value> {
    let target = FormTargetType::parse(creates).ok_or("no such target")?;
    let mut questions = get_default_form_fields(target);
    let list = questions.as_array_mut().ok_or("no questions")?;
    list.push(more.clone());
    Ok(questions)
}

fn offering(field: &str, ids: &[Uuid]) -> Value {
    json!({
        "id": "pick",
        "label": "What is it about?",
        "source": "TargetField",
        "targetField": field,
        "isRequired": false,
        "allowedOptionIds": ids,
    })
}

fn filling_in(custom_field: Uuid) -> Value {
    json!({
        "id": "tier",
        "label": "Tier",
        "source": "TargetCustomField",
        "customFieldId": custom_field,
        "isRequired": false,
    })
}

#[tokio::test]
async fn a_forms_questions_offer_and_fill_in_only_what_its_project_has() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let elsewhere = world.add_project("Elsewhere").await?;
    for (creates, field, table) in [
        ("Incident", "incidentSeverityId", "IncidentSeverity"),
        ("Incident", "monitors", "Monitor"),
        ("Incident", "labels", "Label"),
        ("Alert", "alertSeverityId", "AlertSeverity"),
        ("Alert", "monitor", "Monitor"),
        ("ScheduledMaintenance", "statusPages", "StatusPage"),
        ("Incident", "", "IncidentCustomField"),
        ("Alert", "", "AlertCustomField"),
        (
            "ScheduledMaintenance",
            "",
            "ScheduledMaintenanceCustomField",
        ),
    ] {
        let ours = record(&world, table, world.project).await?;
        let theirs = record(&world, table, elsewhere).await?;
        let is_custom_field = field.is_empty();
        let question = |id: Uuid| {
            if is_custom_field {
                filling_in(id)
            } else {
                offering(field, &[ours, id])
            }
        };
        let mut saved = form(creates, json!({}));
        saved["fields"] = asking(creates, &question(ours))?;
        let saved = world.create(FORM, saved, &owner).await?;
        for id in [theirs, Uuid::new_v4()] {
            let why = if is_custom_field {
                format!("A question is linked to a custom field this project does not have ({id}).")
            } else {
                NOT_OFFERED.to_string()
            };
            let mut other = form(creates, json!({}));
            other["fields"] = asking(creates, &question(id))?;
            let edit = json!({"fields": other["fields"]});
            assert_eq!(refusal(world.create(FORM, other, &owner).await), why);
            let edited = world.update(FORM, &[saved], edit, &owner).await;
            assert_eq!(refusal(edited), why);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_form_that_names_a_record_deleted_since_can_still_be_changed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let monitor = record(&world, "Monitor", world.project).await?;
    let label = record(&world, "Label", world.project).await?;
    let field = record(&world, "IncidentCustomField", world.project).await?;
    let left = world.add_user("ida").await?;
    let settings = |monitors: &[Uuid]| json!({"monitorIds": monitors, "ownerUserIds": [left]});
    let questions = |labels: &[Uuid]| -> TestResult<Value> {
        let mut questions = asking("Incident", &offering("labels", labels))?;
        let list = questions.as_array_mut().ok_or("no questions")?;
        list.push(filling_in(field));
        Ok(questions)
    };
    let mut saved = form("Incident", settings(&[monitor]));
    saved["fields"] = questions(&[label])?;
    saved["shareKey"] = json!(Uuid::new_v4());
    let saved = world.insert(FORM, saved).await?;
    let root = InteractionProps::root_no_hooks();
    for (table, id) in [
        ("Monitor", monitor),
        ("Label", label),
        ("IncidentCustomField", field),
    ] {
        world.delete(table, &[id], &root).await?;
    }

    let edit = json!({
        "name": "Ask the team",
        "targetSettings": settings(&[monitor]),
        "fields": questions(&[label])?,
    });
    world.update(FORM, &[saved], edit, &owner).await?;
    assert_eq!(world.row(FORM, saved).await?["name"], "Ask the team");

    // Only what the form held: another record is looked for as always.
    let unknown = Uuid::new_v4();
    let edit = json!({"targetSettings": settings(&[monitor, unknown])});
    let edited = world.update(FORM, &[saved], edit, &owner).await;
    assert_eq!(
        refusal(edited),
        format!("This form references records that are not in this project: Monitors \"{unknown}\". Please pick values from this project and try again.")
    );
    let edit = json!({"fields": questions(&[label, unknown])?});
    let edited = world.update(FORM, &[saved], edit, &owner).await;
    assert_eq!(refusal(edited), NOT_OFFERED);

    // A record of another project is refused though the form held it.
    let elsewhere = world.add_project("Elsewhere").await?;
    let theirs = record(&world, "Monitor", elsewhere).await?;
    let mut from_before = form("Incident", settings(&[theirs]));
    from_before["shareKey"] = json!(Uuid::new_v4());
    let from_before = world.insert(FORM, from_before).await?;
    let edit = json!({"targetSettings": settings(&[theirs])});
    let edited = world.update(FORM, &[from_before], edit, &owner).await;
    assert!(refusal(edited).contains(&format!("Monitors \"{theirs}\"")));
    Ok(())
}
