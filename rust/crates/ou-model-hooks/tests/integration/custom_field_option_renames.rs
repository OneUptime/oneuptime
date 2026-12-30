//! A renamed option of a dropdown field is renamed wherever the field's values are kept: on the
//! records and their templates, in saved views and forms, and in the fields that copy it. All of
//! it, or the field keeps its old options (#18014).

use crate::custom_field_renames::{commit_once_waited_for, Records, KINDS};
use crate::support::{refusal, TestResult, World};
use ou_db_pg::DbError;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::collections::BTreeSet;
use uuid::Uuid;

const OPTIONS: &str = "Facility A\nFacility B\nFacility C";
const RENAMED: &str = "Facility Alpha\nFacility B\nFacility C";

/// A dropdown field called "Facility", made by the project's owner.
async fn add_dropdown(world: &World, fields: &str, more: Value) -> Result<Uuid, DbError> {
    let mut field = json!({
        "projectId": world.project, "name": "Facility", "customFieldType": "Dropdown",
        "dropdownOptions": OPTIONS,
    });
    for (column, value) in more.as_object().into_iter().flatten() {
        field[column.as_str()] = value.clone();
    }
    world.create(fields, field, &world.as_owner()).await
}

/// Saves `data` to the fields `ids`, renaming the options of `renames`: pairs of old and new.
async fn rename(
    world: &World,
    fields: &str,
    ids: &[Uuid],
    data: Value,
    renames: &[(&str, &str)],
) -> Result<u64, DbError> {
    let renames: Vec<Value> = renames
        .iter()
        .map(|(from, to)| json!({"from": from, "to": to}))
        .collect();
    let misc = json!({ "renamedDropdownOptions": renames });
    let owner = world.as_owner();
    world.update_with(fields, ids, data, misc, &owner).await
}

async fn rename_facility_a(world: &World, fields: &str, id: Uuid) -> Result<u64, DbError> {
    let data = json!({ "dropdownOptions": RENAMED });
    let renames = [("Facility A", "Facility Alpha")];
    rename(world, fields, &[id], data, &renames).await
}

/// What a saved view keeps of a list that shows the records with `option`.
fn view_of(option: &str) -> Value {
    json!({
        "columns": {"order": ["title"], "hidden": []},
        "facets": {
            "facetSelections": {
                "customField:Facility": ["Facility B", option],
                "customField:Region": ["Facility A"],
            },
            "facetOperators": {"customField:Facility": "is"},
        },
        "query": {"title": "outage", "customFields": {"Facility": option, "Region": "Facility A"}},
    })
}

#[tokio::test]
async fn a_renamed_option_of_any_kind_of_field_is_renamed_on_its_records() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    for (fields, tables, list) in KINDS {
        let facility = add_dropdown(world, fields, json!({})).await?;
        // What a record holds before the rename, and after it.
        let bags = [
            (
                json!({"Facility": "Facility A", "Region": "Facility A"}),
                json!({"Facility": "Facility Alpha", "Region": "Facility A"}),
            ),
            (
                json!({"Facility": ["Facility B", "Facility A"]}),
                json!({"Facility": ["Facility B", "Facility Alpha"]}),
            ),
            (
                json!({"Facility": "Facility B"}),
                json!({"Facility": "Facility B"}),
            ),
            (json!({"Region": "West"}), json!({"Region": "West"})),
            (json!(["Facility A"]), json!(["Facility A"])),
            (Value::Null, Value::Null),
        ];
        let mut held = Vec::new();
        for table in tables {
            for (before, after) in &bags {
                let id = records.add(table, world.project, before).await?;
                held.push((*table, id, after));
            }
            let theirs = records.add(table, records.elsewhere, &bags[0].0).await?;
            held.push((*table, theirs, &bags[0].0));
        }
        // A deleted record is renamed too, should it ever be restored.
        let deleted = format!(
            r#"UPDATE "{}" SET "deletedAt" = now() WHERE "_id" = $1"#,
            tables[0]
        );
        sqlx::query(AssertSqlSafe(deleted))
            .bind(held[0].1)
            .execute(&world.pool)
            .await?;
        let before = view_of("Facility A");
        let after = view_of("Facility Alpha");
        let mut views = Vec::new();
        for (list, project, after) in [
            (list, world.project, &after),
            (list, records.elsewhere, &before),
            (Some("workflows-table"), world.project, &before),
        ] {
            if let Some(list) = list {
                let id = records.save_view(list, project, before.clone()).await?;
                views.push((id, after));
            }
        }

        let already = world.audit.updates().len();
        assert_eq!(rename_facility_a(world, fields, facility).await?, 1);
        for (table, id, after) in held {
            let row = records.untouched(table, id).await?;
            assert_eq!(&row["customFields"], after, "{table}");
        }
        for (id, after) in views {
            let view = records.untouched("TableView", id).await?;
            for (part, expected) in after.as_object().into_iter().flatten() {
                assert_eq!(&view[part.as_str()], expected, "{fields}");
            }
        }
        let field = world.row(fields, facility).await?;
        assert_eq!(field["dropdownOptions"], RENAMED);
        // The field's change is in the audit log; no record it renamed a value of is.
        let logged: BTreeSet<String> = world.audit.updates()[already..]
            .iter()
            .map(|update| update.event.table_name.clone())
            .collect();
        assert_eq!(logged, BTreeSet::from([fields.to_string()]));
    }
    Ok(())
}

#[tokio::test]
async fn renames_are_made_all_at_once_in_a_value_of_any_shape() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let options = "Alpha\nHigh\nLow\nOne\nYes\nUnicode\nC";
    let facility = add_dropdown(
        world,
        "IncidentCustomField",
        json!({"customFieldType": "MultiSelectDropdown", "dropdownOptions": "A\nB\nC\nHigh\nLow"}),
    )
    .await?;
    let shapes = [
        (json!("A"), json!("Alpha")),
        (json!("B"), json!("Alpha")),
        (json!("C"), json!("C")),
        (json!("High"), json!("Low")),
        (json!("Low"), json!("High")),
        (json!("Ünïcödé ✓"), json!("Unicode")),
        (json!(1), json!("One")),
        (json!(1.5), json!(1.5)),
        (json!(true), json!("Yes")),
        (json!(false), json!(false)),
        (json!(""), json!("")),
        (json!("a"), json!("a")),
        // An option merged into one that the list has already is listed once.
        (json!(["A", "B"]), json!(["Alpha"])),
        (json!(["C", "Alpha", "A"]), json!(["C", "Alpha"])),
        (json!(["B", "A", "C"]), json!(["Alpha", "C"])),
        (json!(["Low", "High", "Low"]), json!(["High", "Low"])),
        (json!([1, "1", 2, true]), json!(["One", 2, "Yes"])),
        (
            json!([{"x": "A"}, "A", null]),
            json!([{"x": "A"}, "Alpha", null]),
        ),
        // Nothing in it is renamed: it stays as it is, repeats and all.
        (json!(["C", "C"]), json!(["C", "C"])),
        (json!([]), json!([])),
        (json!({"nested": "A"}), json!({"nested": "A"})),
        (Value::Null, Value::Null),
    ];
    let mut held = Vec::new();
    for (before, after) in &shapes {
        let bag = json!({"Facility": before, "Other": "A"});
        let id = records.add("Incident", world.project, &bag).await?;
        held.push((id, after));
    }
    let renames = [
        (" A ", "Alpha"),
        ("B", "Alpha"),
        ("High", "Low"),
        ("Low", "High"),
        ("1", "One"),
        ("true", "Yes"),
        ("Ünïcödé ✓", "Unicode"),
        ("C", "C"),
    ];
    let data = json!({ "dropdownOptions": options });
    rename(world, "IncidentCustomField", &[facility], data, &renames).await?;
    for (id, after) in held {
        let bag = &world.row("Incident", id).await?["customFields"];
        assert_eq!(bag, &json!({"Facility": after, "Other": "A"}));
    }
    Ok(())
}

#[tokio::test]
async fn forms_go_on_giving_and_asking_for_a_renamed_option() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let facility = add_dropdown(world, "IncidentCustomField", json!({})).await?;
    let another = Uuid::new_v4();
    // A form that asks for `field`, and what else it holds about the option.
    let form = |field: Uuid, option: &str| {
        let asked = |id: &str, on: &str, option: &str| {
            json!({
                "id": id, "source": "Question", "type": "Text", "label": id, "isRequired": false,
                "visibleWhen": {"fieldId": on, "operator": "equals", "value": option},
            })
        };
        json!({
            "fields": [
                {
                    "id": "where", "source": "TargetCustomField", "label": "Where?",
                    "isRequired": false, "customFieldId": field.to_string().to_uppercase(),
                },
                {
                    "id": "own", "source": "Question", "type": "Dropdown", "label": "And here?",
                    "isRequired": false, "dropdownOptions": "Facility A\nElsewhere",
                },
                asked("floor", "where", option),
                asked("reason", "own", "Facility A"),
            ],
            "templates": [
                {"id": "empty", "name": "Empty"},
                {
                    "id": "outage", "name": "Outage",
                    "answers": {"where": option, "own": "Facility A"},
                },
                {"id": "both", "name": "Both", "answers": {"where": ["Facility B", option]}},
            ],
        })
    };
    let mut forms = Vec::new();
    for (project, field, after) in [
        (world.project, facility, "Facility Alpha"),
        (world.project, another, "Facility A"),
        (records.elsewhere, facility, "Facility A"),
    ] {
        let mut row = form(field, "Facility A");
        row["projectId"] = json!(project);
        row["name"] = json!("Report a problem");
        row["shareKey"] = json!(Uuid::new_v4());
        row["targetType"] = json!("Incident");
        row["isEnabled"] = json!(true);
        let id = world.insert("Form", row).await?;
        records.date("Form", id).await?;
        forms.push((id, form(field, after)));
    }
    rename_facility_a(world, "IncidentCustomField", facility).await?;
    for (id, after) in forms {
        let row = records.untouched("Form", id).await?;
        assert_eq!(row["fields"], after["fields"]);
        assert_eq!(row["templates"], after["templates"]);
    }
    Ok(())
}

#[tokio::test]
async fn a_rename_that_cannot_be_right_is_refused() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let fields = "IncidentCustomField";
    let facility = add_dropdown(world, fields, json!({})).await?;
    let more = |name: &str| json!({ "name": name });
    let site = add_dropdown(world, fields, more("Site")).await?;
    let text = json!({"name": "Notes", "customFieldType": "Text", "dropdownOptions": null});
    let text = add_dropdown(world, fields, text).await?;
    let bag = json!({"Facility": "Facility A", "Site": "Facility A", "Notes": "Facility A"});
    let incident = records.add("Incident", world.project, &bag).await?;

    let to_alpha = json!([{"from": "Facility A", "to": "Facility Alpha"}]);
    let too_many: Vec<Value> = (0..501)
        .map(|n| json!({"from": format!("{n}"), "to": "Facility B"}))
        .collect();
    let renamed = json!({ "dropdownOptions": RENAMED });
    let kept = json!({ "dropdownOptions": OPTIONS });
    let entry = r#"Each entry of renamedDropdownOptions must be { "from": <the value records hold>, "to": <the option it becomes> }, both text."#;
    let not_offered = "A value can only be renamed to an option the field offers.";
    let cases = [
        (
            vec![facility],
            &kept,
            to_alpha.clone(),
            format!(r#""Facility Alpha" is not one of the field's options. {not_offered}"#),
        ),
        (
            vec![facility],
            &kept,
            json!([{"from": "a", "to": "x"}, {"from": "b", "to": "Facility B"}, {"from": "c", "to": "y"}]),
            format!(r#""x", "y" are not among the field's options. {not_offered}"#),
        ),
        (
            vec![facility],
            &renamed,
            json!([
                {"from": "Facility A", "to": "Facility Alpha"},
                {"from": " Facility A", "to": "Facility B"},
            ]),
            r#""Facility A" is renamed more than once. A value can become only one option."#.into(),
        ),
        (
            vec![facility],
            &renamed,
            json!([{"from": " ", "to": "Facility Alpha"}]),
            "An option cannot be renamed from or to empty text.".into(),
        ),
        (
            vec![facility],
            &renamed,
            json!({"from": "Facility A", "to": "Facility Alpha"}),
            r#"renamedDropdownOptions must be a list of { "from", "to" } pairs."#.into(),
        ),
        (vec![facility], &renamed, json!(["Facility A"]), entry.into()),
        (vec![facility], &renamed, json!([{"from": 1, "to": "Facility B"}]), entry.into()),
        (
            vec![facility],
            &renamed,
            json!(too_many),
            "One save can rename at most 500 options.".into(),
        ),
        (
            vec![text],
            &renamed,
            to_alpha.clone(),
            "Only a dropdown field has options to rename.".into(),
        ),
        (
            vec![facility],
            &json!({"customFieldType": "Text"}),
            to_alpha.clone(),
            "Only a dropdown field has options to rename.".into(),
        ),
        (
            vec![facility, site],
            &renamed,
            to_alpha,
            "Options can be renamed on one custom field at a time. Update a single field to rename its options.".into(),
        ),
    ];
    let owner = world.as_owner();
    for (ids, data, renames, expected) in cases {
        let misc = json!({ "renamedDropdownOptions": renames });
        let refused = world
            .update_with(fields, &ids, data.clone(), misc, &owner)
            .await;
        assert_eq!(refusal(refused), expected);
        let options = world
            .stored(fields, "dropdownOptions", &[facility, site, text])
            .await?;
        assert_eq!(options, [json!(OPTIONS), json!(OPTIONS), Value::Null]);
        assert_eq!(
            records.untouched("Incident", incident).await?["customFields"],
            bag
        );
    }

    // Without a word on what was renamed, only the list changes.
    world.update(fields, &[facility], renamed, &owner).await?;
    assert_eq!(
        records.untouched("Incident", incident).await?["customFields"],
        bag
    );
    // A value that is no option any more can still be given one, and the list stays.
    rename(
        world,
        fields,
        &[facility],
        json!({"dropdownOptions": RENAMED}),
        &[("Facility A", "Facility B")],
    )
    .await?;
    let now = &records.untouched("Incident", incident).await?["customFields"];
    assert_eq!(now["Facility"], "Facility B");
    Ok(())
}

#[tokio::test]
async fn a_field_whose_records_cannot_follow_keeps_its_options() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let fields = "IncidentCustomField";
    let facility = add_dropdown(world, fields, json!({})).await?;
    let bag = json!({"Facility": "Facility A"});
    let incident = records.add("Incident", world.project, &bag).await?;
    let template = records.add("IncidentTemplate", world.project, &bag).await?;

    // The incidents are renamed first; then their templates cannot be, the saved views or the
    // forms.
    for (table, column) in [
        ("IncidentTemplate", "customFields"),
        ("TableView", "query"),
        ("Form", "templates"),
    ] {
        let rename = rename_facility_a(world, fields, facility);
        let failed = records.without_column(table, column, rename).await?;
        assert_eq!(
            failed,
            Err(DbError::ServiceUnavailable(
                "The field still has its old options: the records and the fields that use them could not be changed with it. Nothing was changed. Please try again."
                    .to_string()
            ))
        );
        assert_eq!(
            world.row(fields, facility).await?["dropdownOptions"],
            OPTIONS
        );
        for (table, id) in [("Incident", incident), ("IncidentTemplate", template)] {
            assert_eq!(records.untouched(table, id).await?["customFields"], bag);
        }
    }

    // It can simply be done again.
    rename_facility_a(world, fields, facility).await?;
    for (table, id) in [("Incident", incident), ("IncidentTemplate", template)] {
        let moved = records.untouched(table, id).await?;
        assert_eq!(moved["customFields"], json!({"Facility": "Facility Alpha"}));
    }
    Ok(())
}

#[tokio::test]
async fn the_fields_that_copy_a_monitors_field_get_its_options() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let of_monitors = "MonitorCustomField";
    let facility = add_dropdown(world, of_monitors, json!({})).await?;
    let copying = |name: &str, options: &str| {
        json!({
            "name": name, "dropdownOptions": options,
            "mapFromResourceType": "Monitor", "mapFromCustomFieldName": "Facility",
        })
    };
    let colored = r##"[{"value":"Facility B","color":"#00ff00"},{"value":"Facility A","color":"#ff0000"},{"value":"Facility C"}]"##;
    let incidents = add_dropdown(
        world,
        "IncidentCustomField",
        copying("Facility", &format!("{OPTIONS}\nFacility Z")),
    )
    .await?;
    let alerts = add_dropdown(world, "AlertCustomField", copying("Site", colored)).await?;
    let events = add_dropdown(
        world,
        "ScheduledMaintenanceCustomField",
        copying("Facility", OPTIONS),
    )
    .await?;
    // It copies nothing.
    let own = add_dropdown(world, "AlertCustomField", json!({})).await?;

    let mut held = Vec::new();
    for (table, before, after) in [
        (
            "Monitor",
            json!({"Facility": "Facility A"}),
            json!({"Facility": "Facility Alpha"}),
        ),
        (
            "MonitorTemplate",
            json!({"Facility": "Facility A"}),
            json!({"Facility": "Facility Alpha"}),
        ),
        (
            "Incident",
            json!({"Facility": "Facility A"}),
            json!({"Facility": "Facility Alpha"}),
        ),
        (
            "IncidentTemplate",
            json!({"Facility": "Facility A"}),
            json!({"Facility": "Facility Alpha"}),
        ),
        (
            "Alert",
            json!({"Site": "Facility A", "Facility": "Facility A"}),
            json!({"Site": "Facility Alpha", "Facility": "Facility A"}),
        ),
        (
            "ScheduledMaintenance",
            json!({"Facility": "Facility A"}),
            json!({"Facility": "Facility Alpha"}),
        ),
    ] {
        held.push((
            table,
            records.add(table, world.project, &before).await?,
            after,
        ));
    }
    let view = records
        .save_view("all-incidents-table", world.project, view_of("Facility A"))
        .await?;

    let already = world.audit.updates().len();
    let data = json!({ "dropdownOptions": "Facility Alpha\nFacility B\nFacility C\nFacility D" });
    let renames = [("Facility A", "Facility Alpha")];
    rename(world, of_monitors, &[facility], data, &renames).await?;

    let options = |fields: &'static str, id: Uuid| async move {
        TestResult::Ok(world.row(fields, id).await?["dropdownOptions"].clone())
    };
    assert_eq!(
        options("IncidentCustomField", incidents).await?,
        "Facility Alpha\nFacility B\nFacility C\nFacility Z\nFacility D"
    );
    let listed = options("AlertCustomField", alerts).await?;
    assert_eq!(
        serde_json::from_str::<Value>(listed.as_str().unwrap_or_default())?,
        json!([
            {"value": "Facility B", "color": "#00ff00"},
            {"value": "Facility Alpha", "color": "#ff0000"},
            {"value": "Facility C"},
            {"value": "Facility D"},
        ])
    );
    assert_eq!(
        options("ScheduledMaintenanceCustomField", events).await?,
        "Facility Alpha\nFacility B\nFacility C\nFacility D"
    );
    assert_eq!(options("AlertCustomField", own).await?, OPTIONS);
    for (table, id, after) in held {
        assert_eq!(
            records.untouched(table, id).await?["customFields"],
            after,
            "{table}"
        );
    }
    let view = records.untouched("TableView", view).await?;
    assert_eq!(view["facets"], view_of("Facility Alpha")["facets"]);
    let logged: BTreeSet<String> = world.audit.updates()[already..]
        .iter()
        .map(|update| update.event.table_name.clone())
        .collect();
    assert_eq!(logged, BTreeSet::from([of_monitors.to_string()]));

    // An option that is new, under a new name of the field.
    let data = json!({"name": "Site", "dropdownOptions": "Facility Alpha\nFacility E"});
    let owner = world.as_owner();
    world.update(of_monitors, &[facility], data, &owner).await?;
    assert_eq!(
        options("IncidentCustomField", incidents).await?,
        "Facility Alpha\nFacility B\nFacility C\nFacility Z\nFacility D\nFacility E"
    );
    Ok(())
}

/// Somebody saves another field of a record at the moment an option is renamed.
#[tokio::test]
async fn what_is_saved_in_another_field_at_the_same_moment_stays() -> TestResult {
    let records = ou_testkit::or_skip!(Records::new().await?);
    let world = &records.world;
    let facility = add_dropdown(world, "ServiceCustomField", json!({})).await?;
    let bag = json!({"Facility": "Facility A", "Region": "West"});
    let service = records.add("Service", world.project, &bag).await?;

    let mut theirs = world.pool.begin().await?;
    sqlx::query(
        r#"UPDATE "Service" SET "customFields" = "customFields" || '{"Region": "East"}'
           WHERE "_id" = $1"#,
    )
    .bind(service)
    .execute(&mut *theirs)
    .await?;
    let (renamed, theirs) = tokio::join!(
        rename_facility_a(world, "ServiceCustomField", facility),
        commit_once_waited_for(&world.pool, theirs)
    );
    theirs?;
    assert_eq!(renamed?, 1);
    let kept = world.stored("Service", "customFields", &[service]).await?;
    assert_eq!(
        kept,
        [json!({"Facility": "Facility Alpha", "Region": "East"})]
    );
    Ok(())
}
