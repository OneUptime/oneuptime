use super::*;
use ou_db_pg::project_reference_table;

type TestResult = Result<(), String>;

fn data(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn each_takeover_is_one_node_leaves_to_its_service() -> TestResult {
    let tables: Vec<&str> = TAKEOVERS.iter().map(|takeover| takeover.table).collect();
    let mut sorted = tables.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted, tables);
    for entry in &TAKEOVERS {
        let table = find_table(entry.table).ok_or(entry.table)?;
        let checked = project_reference_table(entry.table).ok_or(entry.table)?;
        for (columns, is_list) in [(entry.relations, false), (entry.lists, true)] {
            for column in columns {
                let relation = find_relation(table, column).ok_or(*column)?;
                assert_eq!(relation.join_column.is_none(), is_list, "{column}");
                assert!(checked.checked_by_service.contains(column), "{column}");
            }
        }
        assert_eq!(takeover(entry.table), Some(entry));
    }
    assert_eq!(takeover("Label"), None);
    Ok(())
}

#[test]
fn a_relation_or_a_table_oneuptime_lacks_is_a_database_error() -> TestResult {
    let alerts = find_table("Alert").ok_or("Alert")?;
    assert_eq!(target_of(alerts, "alertSeverity"), Ok("AlertSeverity"));
    assert_eq!(
        target_of(alerts, "nope"),
        Err(DbError::Database("Alert has no relation nope.".to_string()))
    );
    assert_eq!(
        table_named("Alert").map(|table| table.table_name),
        Ok("Alert")
    );
    assert_eq!(
        table_named("Nope").err(),
        Some(DbError::Database(
            "Nope is not a table OneUptime has.".to_string()
        ))
    );
    Ok(())
}

#[test]
fn a_takeover_holds_on_the_writes_node_says() {
    let person = InteractionProps::for_user(
        "33333333-3333-4333-8333-333333333333",
        Some("11111111-1111-4111-8111-111111111111"),
    );
    let root = InteractionProps::root();
    let write = |kind, props| ProjectReferenceWrite { kind, props };
    let on = |on: TakenOverOn| {
        [
            (ReferenceWriteKind::Create, &person),
            (ReferenceWriteKind::Create, &root),
            (ReferenceWriteKind::Update, &person),
            (ReferenceWriteKind::Update, &root),
        ]
        .map(|(kind, props)| Takeover::new("Alert", &[], &[], on).applies_to(write(kind, props)))
    };
    assert_eq!(on(TakenOverOn::EveryWrite), [true, true, true, true]);
    assert_eq!(on(TakenOverOn::Creates), [true, true, false, false]);
    assert_eq!(on(TakenOverOn::PersonCreates), [true, false, false, false]);
    let hooks = ServiceReferenceHooks {
        takeover: takeover("MonitorProbe").unwrap_or(&TAKEOVERS[0]),
    };
    let create = write(ReferenceWriteKind::Create, &person);
    let update = write(ReferenceWriteKind::Update, &person);
    assert_eq!(hooks.relations_checked_by_service(create), vec!["probe"]);
    assert!(hooks.relations_checked_by_service(update).is_empty());
    assert!(hooks.lists_checked_by_service(create).is_empty());
    let hooks = ServiceReferenceHooks {
        takeover: takeover("MonitorSecret").unwrap_or(&TAKEOVERS[0]),
    };
    assert_eq!(
        hooks.lists_checked_by_service(update),
        vec!["monitors", "labels"]
    );
    let hooks = ServiceReferenceHooks {
        takeover: takeover("IncidentAlert").unwrap_or(&TAKEOVERS[0]),
    };
    assert!(hooks.lists_checked_by_service(update).is_empty());
}

#[test]
fn ids_are_read_and_refused_as_node_reads_them() {
    assert!(is_uuid("550E8400-e29b-41d4-a716-446655440000"));
    assert!(!is_uuid("550e8400e29b41d4a716446655440000"));
    assert!(!is_uuid("550e8400-e29b-41d4-a716-44665544000g"));
    assert!(!is_uuid("nope"));
    let refusal = |shown: &str| {
        DbError::BadData(format!(
            "Invalid ID format: \"{shown}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
        ))
    };
    assert_eq!(invalid_id_format("nope"), refusal("nope"));
    let (long, faces) = ("x".repeat(81), "\u{1f600}".repeat(41));
    let shown = format!("{}\u{2026}", "x".repeat(80));
    assert_eq!(invalid_id_format(&long), refusal(&shown));
    assert_eq!(invalid_id_format(&long[..80]), refusal(&long[..80]));
    let shown = format!("{}\u{2026}", "\u{1f600}".repeat(40));
    assert_eq!(invalid_id_format(&faces), refusal(&shown));

    let stored: HashSet<String> = ["aa".to_string()].into();
    let named = [
        "AA".to_string(),
        " bb ".to_string(),
        "BB".to_string(),
        String::new(),
    ];
    assert_eq!(introduced_ids(&named, Some(&stored)), vec!["bb"]);
    assert_eq!(introduced_ids(&named, None), vec!["AA", "bb"]);

    let values = [json!([{ "_id": "A" }, "a", null]), json!("b"), Value::Null];
    assert_eq!(slo_ids(&values), vec!["A", "b"]);

    let rows = [
        data(json!({ "projectId": "P", "labels": [{ "_id": "L1" }, { "_id": "L2" }] })),
        data(json!({ "projectId": "p", "labels": [{ "_id": "l2" }] })),
        data(json!({ "projectId": "Q", "labels": [{ "_id": "L1" }] })),
    ];
    let held = held_ids(&rows, "P", &["labels"]);
    assert_eq!(held.get("labels"), Some(&["l2".to_string()].into()));
    assert_eq!(
        held_ids(&rows, "R", &["labels"]).get("labels"),
        Some(&HashSet::new())
    );
    assert_eq!(distinct_projects(&rows), vec!["P", "Q"]);

    let keys = ["probeId", "probe"];
    assert!(refuse_unreadable_ids(
        &data(json!({ "probeId": null, "probe": "" })),
        &keys,
        "Probe"
    )
    .is_ok());
    assert_eq!(
        refuse_unreadable_ids(&data(json!({ "probe": 7 })), &keys, "Probe"),
        Err(DbError::BadData(
            "probe must contain a valid Probe ID.".to_string()
        ))
    );

    let team = "abcdef66-6666-4666-8666-666666666666";
    for written in ou_testkit::spellings_of_an_id(team) {
        let budget = data(json!({ "teamId": null, "team": { "_id": written } }));
        assert_eq!(
            budget_target(&budget, "teamId", "team"),
            Ok(Some(team.to_string())),
            "{written}"
        );
        assert_eq!(budget_target(&budget, "labelId", "label"), Ok(None));
    }
    let budget = data(json!({ "labelId": "nope" }));
    assert!(matches!(
        budget_target(&budget, "labelId", "label"),
        Err(DbError::BadData(_))
    ));
}

#[test]
fn an_update_is_checked_in_the_project_node_checks_it_in() {
    let tenant_id = "11111111-1111-4111-8111-111111111111";
    let person =
        InteractionProps::for_user("33333333-3333-4333-8333-333333333333", Some(tenant_id));
    let mut across = person.clone();
    across.is_multi_tenant_request = true;
    let mut root_in_project = InteractionProps::root();
    root_in_project.tenant_id = Some(tenant_id.to_string());
    let row = data(json!({ "projectId": "P" }));
    let no_project = data(json!({}));
    assert_eq!(
        project_to_check_row_in(&person, &row).as_deref(),
        Some(tenant_id)
    );
    assert_eq!(project_to_check_row_in(&across, &row).as_deref(), Some("P"));
    assert_eq!(
        project_to_check_row_in(&root_in_project, &row).as_deref(),
        Some("P")
    );
    assert_eq!(
        project_to_check_row_in(&root_in_project, &no_project).as_deref(),
        Some(tenant_id)
    );
    assert_eq!(
        project_to_check_row_in(&InteractionProps::root(), &no_project),
        None
    );
    assert_eq!(
        projects_of(std::slice::from_ref(&row), &person),
        vec![tenant_id]
    );
    assert_eq!(projects_of(&[row], &root_in_project), vec!["P"]);
}
