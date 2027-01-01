use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn state(id: &str, order: Option<i32>, flags: [bool; 3]) -> StateDefinition {
    let [is_created_state, is_acknowledged_state, is_resolved_state] = flags;
    StateDefinition {
        id: id.to_string(),
        project_id: "p".to_string(),
        name: id.to_string(),
        order,
        is_created_state,
        is_acknowledged_state,
        is_resolved_state,
    }
}

/// A refusal with `message`, as a result's error is compared.
fn refused(message: &str) -> Option<DbError> {
    Some(DbError::BadData(message.to_string()))
}

#[test]
fn a_record_starts_where_its_state_stands_in_the_projects_list() {
    let states = [
        state("c", Some(1), [true, false, false]),
        state("i", Some(2), [false, false, false]),
        state("a", Some(3), [false, true, false]),
        state("r", Some(4), [false, false, true]),
    ];
    assert_eq!(starting_stage(&states, "c"), Some(StartingStage::Open));
    assert_eq!(starting_stage(&states, "i"), Some(StartingStage::Open));
    assert_eq!(
        starting_stage(&states, "a"),
        Some(StartingStage::Acknowledged)
    );
    assert_eq!(
        starting_stage(&states, " R "),
        Some(StartingStage::Resolved)
    );
    assert_eq!(starting_stage(&states, "x"), None);
    assert_eq!(starting_stage(&states, " "), None);
    assert_eq!(
        acknowledged_start(&states),
        Some(("a".to_string(), StartingStage::Acknowledged))
    );
    assert_eq!(acknowledged_start(&states[..2]), None);
    // Of two states flagged acknowledged, the one higher up the list.
    let flagged_twice = [
        state("c", Some(1), [true, false, false]),
        state("later", Some(3), [false, true, false]),
        state("sooner", Some(2), [false, true, false]),
    ];
    assert_eq!(
        acknowledged_start(&flagged_twice),
        Some(("sooner".to_string(), StartingStage::Acknowledged))
    );
}

#[test]
fn a_picked_state_is_one_of_the_projects() {
    let states = [
        state("c", Some(1), [true, false, false]),
        state("a", Some(2), [false, true, false]),
    ];
    assert_eq!(
        picked_start(&states, "a".to_string()).ok(),
        Some(("a".to_string(), StartingStage::Acknowledged))
    );
    assert_eq!(
        picked_start(&states, "elsewhere".to_string()).err(),
        refused(INVALID_INCIDENT_STATE_MESSAGE)
    );
}

#[test]
fn a_postmortem_starts_completed_once_published_a_draft_once_written_else_not_started() {
    let status = |id: &str, order: i64, flag: &str| {
        let mut status = row(json!({"_id": id, "order": order}));
        status.insert(flag.to_string(), json!(true));
        status
    };
    let statuses = [
        status("later", 2, "isNotStartedStatus"),
        status("not-started", 1, "isNotStartedStatus"),
        status("draft", 3, "isDraftStatus"),
        status("completed", 4, "isCompletedStatus"),
    ];
    let written = |note: &str, published: bool| {
        row(json!({"postmortemNote": note, "showPostmortemOnStatusPage": published}))
    };
    let start = |statuses: &[PgRow], data: &PgRow| postmortem_status_among(statuses, data);
    let nothing = row(json!({}));
    assert_eq!(start(&statuses, &nothing).as_deref(), Some("not-started"));
    let blank = written(" \r\n ", true);
    assert_eq!(start(&statuses, &blank).as_deref(), Some("not-started"));
    let note = written("The disk filled up", false);
    assert_eq!(start(&statuses, &note).as_deref(), Some("draft"));
    let published = written("The disk filled up", true);
    assert_eq!(start(&statuses, &published).as_deref(), Some("completed"));
    // A project with no draft or completed status starts it not started.
    let unflagged = &statuses[..2];
    assert_eq!(start(unflagged, &note).as_deref(), Some("not-started"));
    assert_eq!(start(unflagged, &published).as_deref(), Some("not-started"));
    assert_eq!(start(&[], &nothing), None);
}

#[test]
fn a_timeline_row_starts_when_its_create_says_or_now() {
    assert_eq!(
        timeline_starts_at(Some(&json!("2026-03-01T10:00:00+02:00"))),
        json!("2026-03-01T08:00:00.000Z")
    );
    // A moment that can't be read is kept, for the write to refuse.
    assert_eq!(timeline_starts_at(Some(&json!("soon"))), json!("soon"));
    for unsaid in [None, Some(&json!("")), Some(&Value::Null)] {
        let now = timeline_starts_at(unsaid);
        let now = now.as_str().map(DateTime::parse_from_rfc3339);
        assert!(matches!(now, Some(Ok(_))));
    }
}

#[test]
fn the_first_flagged_row_is_the_highest_up_the_list() {
    let rows = [
        (Some(2), "b", true),
        (None, "a", true),
        (Some(1), "z", true),
        (Some(1), "y", true),
        (Some(0), "w", false),
    ];
    let place = |row: &(Option<i32>, &str, bool)| (row.0, row.1.to_string());
    let first = first_flagged(&rows, |row| row.2, place);
    assert_eq!(first.map(|row| row.1), Some("y"));
    let unplaced = first_flagged(&rows[1..2], |row| row.2, place);
    assert_eq!(unplaced.map(|row| row.1), Some("a"));
    assert_eq!(first_flagged(&rows[4..], |row| row.2, place), None);
}

#[test]
fn ids_and_places_are_read_as_node_reads_them() {
    assert_eq!(id_text(&Value::Null), "");
    assert_eq!(
        id_text(&json!({"_type": "ObjectID", "value": "abc"})),
        "abc"
    );
    assert_eq!(id_text(&json!({"_type": "ObjectID"})), "");
    assert_eq!(id_text(&json!("abc")), "abc");
    assert_eq!(id_text(&json!(5)), "5");
    assert_eq!(id_text(&json!({"_id": "abc"})), "[object Object]");
    assert_eq!(list_order(&json!(3)), Some(3));
    assert_eq!(list_order(&json!("3")), None);
    assert_eq!(list_order(&json!(1_i64 << 40)), None);
}

#[test]
fn a_synthetic_monitors_screenshots_are_left_out_of_a_state_change_log() {
    let mut deep = json!({"syntheticMonitorResponse": [{"screenshots": {"a": "png"}}]});
    for _ in 0..SCREENSHOTS_MAX_DEPTH {
        deep = json!([deep]);
    }
    let mut data = row(json!({"log": {
        "responses": [{"syntheticMonitorResponse": [
            {"screenshots": {"a": "png"}, "logs": "ok"},
            {"screenshots": {}},
            "not a run",
        ]}],
        "customCodeMonitorResponse": {"screenshots": {"b": "png"}},
        "deep": deep.clone(),
    }}));
    leave_out_screenshots(&mut data, "log");
    assert_eq!(
        data["log"],
        json!({
            "responses": [{"syntheticMonitorResponse": [
                {"logs": "ok", "areScreenshotsOmitted": true},
                {"screenshots": {}},
                "not a run",
            ]}],
            "customCodeMonitorResponse": {"screenshots": {"b": "png"}},
            "deep": deep,
        })
    );
    // A log with none, deeper than Node looks, or no object, is kept as it is.
    for log in [json!({"deep": deep}), json!({"runs": []}), json!("text")] {
        let mut data = row(json!({ "log": log.clone() }));
        leave_out_screenshots(&mut data, "log");
        assert_eq!(data["log"], log);
    }
    let mut data = row(json!({}));
    leave_out_screenshots(&mut data, "log");
    assert!(data.is_empty());
}

#[test]
fn a_created_notification_waits_for_the_owners_unless_they_are_told() {
    let column = INCIDENT.owner_notified_column;
    for told in [json!(false), Value::Null] {
        let mut data = row(json!({ column: told }));
        hold_created_notification(&mut data, column);
        assert_eq!(data[column], json!(true));
        assert!(data["createdNotificationHeldAt"].is_string());
    }
    let mut data = row(json!({ column: true, "createdNotificationHeldAt": "then" }));
    hold_created_notification(&mut data, column);
    assert_eq!(data, row(json!({ column: true })));
}

#[test]
fn a_record_joins_an_episode_through_its_members_only() {
    let member = InteractionProps::for_user("u", Some("p"));
    let mut root_in_project = InteractionProps::root();
    root_in_project.tenant_id = Some("p".to_string());
    let episode = row(json!({"incidentEpisodeId": "e"}));
    for props in [member.clone(), root_in_project] {
        let create = CreateBy::new(episode.clone(), props);
        assert_eq!(
            refuse_episode_written(&INCIDENT, &create.data, &create.props).err(),
            refused(INCIDENT.episode_refusal)
        );
    }
    let create = CreateBy::new(row(json!({"alertEpisode": {"_id": "e"}})), member.clone());
    assert_eq!(
        refuse_episode_written(&ALERT, &create.data, &create.props).err(),
        refused(ALERT.episode_refusal)
    );
    for (data, props) in [
        (episode, InteractionProps::root()),
        (row(json!({})), member),
    ] {
        let create = CreateBy::new(data, props);
        assert!(refuse_episode_written(&INCIDENT, &create.data, &create.props).is_ok());
    }
}

#[test]
fn a_create_is_made_in_a_project() -> TestResult {
    let named = row(json!({"projectId": "named"}));
    let create = CreateBy::new(named.clone(), InteractionProps::for_user("u", Some("p")));
    assert_eq!(project_of_create(&INCIDENT, &create)?, "p");
    let create = CreateBy::new(named.clone(), InteractionProps::root());
    assert_eq!(project_of_create(&INCIDENT, &create)?, "named");
    let create = CreateBy::new(row(json!({})), InteractionProps::root());
    assert_eq!(
        project_of_create(&INCIDENT, &create).err(),
        refused("ProjectId required to create incident.")
    );
    let create = CreateBy::new(named, InteractionProps::for_user("u", None::<String>));
    assert_eq!(
        project_of_create(&ALERT, &create).err(),
        refused("ProjectId required to create alert.")
    );
    Ok(())
}

#[test]
fn an_incident_is_declared_by_hand_or_not() -> TestResult {
    assert!(!declared_by_hand(None)?);
    assert!(!declared_by_hand(Some(&Value::Null))?);
    assert!(declared_by_hand(Some(&json!(true)))?);
    assert!(!declared_by_hand(Some(&json!(false)))?);
    assert_eq!(
        declared_by_hand(Some(&json!("yes"))).err(),
        refused("declaredByHand must be true or false.")
    );
    Ok(())
}

#[test]
fn a_template_fills_in_what_the_create_leaves_out() -> TestResult {
    let template = row(json!({
        "_id": "t",
        "incidentSeverityId": "sev",
        "changeMonitorStatusToId": "down",
        "title": "Database down",
        "description": 7,
        "isScopedToStatusPages": true,
        "customFields": {"region": "eu"},
        "labels": [{"_id": "l1"}, {"_id": ""}, {"name": "no id"}],
        "monitors": [{"_id": "m1"}],
        "statusPages": [],
    }));
    let mut data = row(json!({"monitors": [], "customFields": {"tier": "2"}}));
    let scoped_to_nothing = apply_template(&mut data, &template)?;
    assert!(scoped_to_nothing);
    assert_eq!(
        data,
        row(json!({
            "incidentSeverityId": "sev",
            "changeMonitorStatusToId": "down",
            "title": "Database down",
            "labels": [{"_id": "l1"}],
            "monitors": [],
            "customFields": {"region": "eu", "tier": "2"},
        }))
    );
    // What the create says itself stays; a template with nothing to give gives nothing.
    let mut data = row(json!({
        "incidentSeverity": {"_id": "own"},
        "changeMonitorStatusTo": {"_id": "up"},
        "title": "Own",
    }));
    let kept = data.clone();
    assert!(!apply_template(
        &mut data,
        &row(json!({"isScopedToStatusPages": false}))
    )?);
    assert_eq!(data, kept);
    let pages = row(json!({"statusPages": [{"_id": "sp"}], "isScopedToStatusPages": true}));
    let mut data = row(json!({}));
    assert!(!apply_template(&mut data, &pages)?);
    assert_eq!(data["statusPages"], json!([{"_id": "sp"}]));
    // A severity named twice over, differently, is refused as Node refuses it.
    let mut data = row(json!({"incidentSeverityId": "a", "incidentSeverity": {"_id": "b"}}));
    assert!(apply_template(&mut data, &template).is_err());
    Ok(())
}

#[test]
fn a_templates_custom_fields_go_under_the_creates_own() {
    let template = json!({"region": "eu", "tier": "1"});
    assert_eq!(merged_custom_fields(None, None), None);
    assert_eq!(merged_custom_fields(Some(&json!({})), None), None);
    assert_eq!(merged_custom_fields(Some(&json!("eu")), None), None);
    assert_eq!(
        merged_custom_fields(Some(&template), None),
        Some(template.clone())
    );
    assert_eq!(
        merged_custom_fields(Some(&template), Some(&Value::Null)),
        Some(template.clone())
    );
    assert_eq!(
        merged_custom_fields(Some(&template), Some(&json!({"tier": "2"}))),
        Some(json!({"region": "eu", "tier": "2"}))
    );
    assert_eq!(
        merged_custom_fields(Some(&template), Some(&json!([1]))),
        None
    );
}

#[test]
fn an_incident_is_scoped_to_each_status_page_it_names_once() {
    let mut data = row(json!({
        "statusPages": [
            "SP1",
            {"_id": " sp1 "},
            {"id": "sp2"},
            {"_type": "ObjectID", "value": "SP3"},
            {"_id": null, "id": "sp4"},
            {"_type": "ObjectID", "value": ""},
            {"_id": {"_type": "ObjectID", "value": "sp5"}},
            {"_id": 6},
            "",
            " ",
            null,
            0,
            ["sp7"],
        ],
        "statusPagesNotifiedOnCreation": ["sp1"],
    }));
    scope_to_status_pages(&mut data, false, false);
    assert_eq!(
        data,
        row(json!({
            "statusPages": [
                {"_id": "sp1"}, {"_id": "sp2"}, {"_id": "sp3"}, {"_id": "sp4"},
                {"_id": "sp5"}, {"_id": "sp7"},
            ],
            "isScopedToStatusPages": true,
        }))
    );
    let mut data = row(json!({"statusPages": {"_id": "SP"}, "statusPagesNotifiedOnCreation": []}));
    scope_to_status_pages(&mut data, true, false);
    assert_eq!(data["statusPages"], json!([{"_id": "sp"}]));
    assert_eq!(data["statusPagesNotifiedOnCreation"], json!([]));
    for (pages, scoped_to_nothing, scoped) in [
        (json!(null), false, false),
        (json!([]), true, true),
        (json!(["[object Object]"]), false, false),
    ] {
        let mut data = row(json!({ "statusPages": pages }));
        scope_to_status_pages(&mut data, true, scoped_to_nothing);
        assert_eq!(data["isScopedToStatusPages"], json!(scoped));
    }
    let mut data = row(json!({}));
    scope_to_status_pages(&mut data, true, false);
    assert_eq!(data, row(json!({"isScopedToStatusPages": false})));
}

#[test]
fn on_call_policies_are_counted_once_each() {
    assert_eq!(count_on_call_policies(None), 0);
    assert_eq!(count_on_call_policies(Some(&json!({"_id": "p"}))), 0);
    let policies = json!([
        "P1",
        " p1 ",
        {"_id": "p2"},
        {"id": "P2"},
        {"value": "p3", "_type": "ObjectID"},
        {"_id": null, "id": "p4"},
        {"_id": {"_type": "ObjectID", "value": "p5"}},
        {"value": "ignored", "_id": "p6"},
        {"_id": 7},
        {},
        "",
        8,
    ]);
    assert_eq!(count_on_call_policies(Some(&policies)), 6);
}

#[test]
fn status_page_subscribers_are_told_as_the_switch_says() {
    let skipped = "Skipped for this test.";
    let decided = |data: Value, is_told_by_note: bool| {
        let mut data = row(data);
        decide_subscribers(&mut data, "notify", "status", skipped, is_told_by_note);
        data
    };
    let decide = |data: Value| decided(data, false);
    assert_eq!(
        decide(json!({"notify": false})),
        row(
            json!({"notify": false, "status": "Skipped", "subscriberNotificationStatusMessage": skipped})
        )
    );
    assert_eq!(
        decide(json!({"notify": true})),
        row(json!({"notify": true, "status": "Pending"}))
    );
    assert_eq!(
        decide(json!({"notify": "yes"})),
        row(json!({"notify": "yes"}))
    );

    // Its public note is the one message they get, when they are told at all.
    assert_eq!(
        decided(json!({"notify": true}), true),
        row(json!({
            "notify": true,
            "status": "Success",
            "subscriberNotificationStatusMessage": "Subscribers are notified by the public note posted with this state change, so they get one message instead of two.",
        }))
    );
    for says in [json!({"notify": false}), json!({})] {
        assert_eq!(decided(says.clone(), true), decided(says, false));
    }
}

#[test]
fn subscribers_are_not_told_of_a_state_that_was_over_when_it_was_added() {
    let status_of = |line: Value, is_told_by_note: bool| {
        let mut line = row(line);
        decide_subscribers_of_line(&mut line, "Switched off.", is_told_by_note);
        let said = |column: &str| line.get(column).and_then(Value::as_str).map(str::to_string);
        (
            said("subscriberNotificationStatus"),
            said("subscriberNotificationStatusMessage"),
        )
    };
    let said = |status: &str, why: &str| (Some(status.to_string()), Some(why.to_string()));
    let ended = "2026-12-26T10:30:00.000Z";
    let was_over = said("Skipped", SUBSCRIBERS_SKIPPED_ON_PAST_STATE_MESSAGE);
    for switch in [json!(true), Value::Null] {
        let line = json!({ "endsAt": ended, "shouldStatusPageSubscribersBeNotified": switch });
        assert_eq!(status_of(line, false), was_over, "{switch}");
    }
    assert_eq!(status_of(json!({ "endsAt": ended }), true), was_over);

    // Its author's own choice, and the note that goes to them with it, are said as ever.
    let line =
        |switch: bool| json!({ "endsAt": ended, "shouldStatusPageSubscribersBeNotified": switch });
    assert_eq!(
        status_of(line(false), false),
        said("Skipped", "Switched off.")
    );
    assert_eq!(
        status_of(line(true), true),
        said("Success", SUBSCRIBERS_TOLD_BY_NOTE_MESSAGE)
    );

    // One that is the current state is told as its switch says.
    let line = json!({ "endsAt": null, "shouldStatusPageSubscribersBeNotified": true });
    assert_eq!(status_of(line, false), (Some("Pending".to_string()), None));
}

#[test]
fn a_write_with_an_api_key_by_no_person_is_made_for_the_key() {
    let mut by = InteractionProps::for_user("u", Some("p"));
    by.api_key_id = Some("k".to_string());
    let mut props = InteractionProps::root();
    written_by_api_key(&mut props, &by);
    assert_eq!(props, InteractionProps::root());
    by.user_id = None;
    for (name, named) in [
        (None, "API key"),
        (Some(" \t"), "API key"),
        (Some(" CI "), "CI"),
    ] {
        by.api_key_name = name.map(str::to_string);
        let mut props = InteractionProps::root();
        written_by_api_key(&mut props, &by);
        assert_eq!(props.api_key_id.as_deref(), Some("k"));
        assert_eq!(props.api_key_name.as_deref(), Some(named));
    }
    by.api_key_name = Some("k".repeat(150));
    let mut props = InteractionProps::root();
    written_by_api_key(&mut props, &by);
    assert_eq!(props.api_key_name.map(|name| name.len()), Some(100));
}

#[test]
fn a_postmortem_note_that_reads_the_same_is_no_change() {
    let stored = row(json!({"postmortemNote": "## Summary\n\nThe disk filled up."}));
    let changes = |written: Value| is_postmortem_note_changed(&stored, &row(written));
    for same in [
        json!({"postmortemNote": "## Summary\n\nThe disk filled up."}),
        json!({"postmortemNote": "## Summary\r\n\r\nThe disk filled up.\r\n"}),
        json!({"postmortemNote": "## Summary\r\rThe disk filled up."}),
        // The mark some editors save in front of a file is white space to Node.
        json!({"postmortemNote": "\u{feff}\n## Summary\n\nThe disk filled up. "}),
        // The note is not written.
        json!({"showPostmortemOnStatusPage": true}),
    ] {
        assert!(!changes(same.clone()), "{same}");
    }
    for changed in [
        json!({"postmortemNote": "## Summary\nThe disk filled up."}),
        json!({"postmortemNote": ""}),
        json!({"postmortemNote": null}),
    ] {
        assert!(changes(changed.clone()), "{changed}");
    }
    // An empty note is no note.
    let none = row(json!({"postmortemNote": null}));
    let blank = row(json!({"postmortemNote": " \r\n "}));
    assert!(!is_postmortem_note_changed(&none, &blank));
}

#[test]
fn owners_are_named_once_each() {
    let ids = json!(["a", {"_type": "ObjectID", "value": "b"}, "a", "", null, "A"]);
    assert_eq!(unique_ids(Some(&ids)), ["a", "b", "A"]);
    assert!(unique_ids(Some(&json!("a"))).is_empty());
    assert!(unique_ids(None).is_empty());
}

#[test]
fn the_first_state_row_carries_what_the_record_was_created_with() {
    let incident = row(json!({
        "_id": "i",
        "projectId": "p",
        "currentIncidentStateId": "s",
        "declaredAt": "2026-12-01T10:00:00.000Z",
        "createdStateLog": {"reason": "down"},
        "rootCause": "",
    }));
    assert_eq!(
        first_state_row(Record::Incident, &incident, true),
        row(json!({
            "incidentId": "i",
            "incidentStateId": "s",
            "projectId": "p",
            "isOwnerNotified": true,
            "shouldStatusPageSubscribersBeNotified": true,
            "subscriberNotificationStatus": "Skipped",
            "subscriberNotificationStatusMessage": INCIDENT_FIRST_STATE_SKIPPED_MESSAGE,
            "startsAt": "2026-12-01T10:00:00.000Z",
            "stateChangeLog": {"reason": "down"},
        }))
    );
    let mut quiet = incident.clone();
    quiet.insert(NOTIFIES_SUBSCRIBERS_ON_CREATE.to_string(), json!(false));
    quiet.insert("rootCause".to_string(), json!("Disk full"));
    let later = first_state_row(Record::Incident, &quiet, false);
    assert_eq!(later["shouldStatusPageSubscribersBeNotified"], json!(false));
    assert_eq!(later["subscriberNotificationStatus"], json!("Skipped"));
    assert_eq!(
        later["subscriberNotificationStatusMessage"],
        json!(SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE)
    );
    assert_eq!(later["rootCause"], json!("Disk full"));
    assert!(!later.contains_key("startsAt"));
    // One that is private until its project's privacy rules are read keeps its switch, and has
    // told nobody yet.
    let mut private = incident.clone();
    private.insert(NOTIFIES_SUBSCRIBERS_ON_CREATE.to_string(), json!(true));
    private.insert("isPrivate".to_string(), json!(true));
    let unread = first_state_row(Record::Incident, &private, true);
    assert_eq!(
        unread["shouldStatusPageSubscribersBeNotified"],
        json!(false)
    );
    assert_eq!(
        unread["subscriberNotificationStatusMessage"],
        json!(SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE)
    );
    let alert = row(json!({"_id": "a", "projectId": "p", "currentAlertStateId": "s"}));
    assert_eq!(
        first_state_row(Record::Alert, &alert, true),
        row(json!({
            "alertId": "a",
            "alertStateId": "s",
            "projectId": "p",
            "isOwnerNotified": true,
        }))
    );
}

#[test]
fn a_number_is_written_as_counted_and_with_its_prefix() {
    let mut data = row(json!({}));
    write_number(&mut data, &INCIDENT, 41, Some("INC-"));
    write_number(&mut data, &ALERT, 7, None);
    assert_eq!(
        data,
        row(json!({
            "incidentNumber": 41,
            "incidentNumberWithPrefix": "INC-41",
            "alertNumber": 7,
            "alertNumberWithPrefix": "#7",
        }))
    );
    assert_eq!(
        Some(no_next_number("alertCounter", "p")),
        refused("OneUptime could not read the next number (alertCounter) of project p, so none was taken. Try again.")
    );
}

#[tokio::test]
async fn a_number_is_taken_only_from_a_project_postgresql_finds() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let gone = "c0c0c0c0-9999-4999-8999-999999999999";
    assert_eq!(
        take_next_number(Some(&pool), &ALERT, gone).await.err(),
        Some(no_next_number("alertCounter", gone))
    );
    // An id PostgreSQL can't read is refused as its refusals are told.
    let unreadable = take_next_number(Some(&pool), &INCIDENT, "not-a-project").await;
    assert!(matches!(unreadable, Err(DbError::BadData(_))));
    Ok(())
}

#[test]
fn a_step_that_fails_is_logged_and_gone_on_from() {
    assert_eq!(or_logged(Err::<i32, _>("it broke"), 7, "A step failed"), 7);
    assert_eq!(or_logged(Ok::<_, String>(3), 7, "A step failed"), 3);
}

#[test]
fn incident_status_page_scope_update_helpers_preserve_hidden_and_detect_added() -> TestResult {
    let readable: HashSet<String> = ["sp1".to_string()].into_iter().collect();
    let same_hidden = vec![
        vec!["sp1".to_string(), "sp2".to_string()],
        vec!["sp2".to_string()],
    ];
    assert_eq!(
        resolve_hidden_status_pages(&same_hidden, &readable)?,
        vec!["sp2".to_string()]
    );

    let diff_hidden = vec![
        vec!["sp1".to_string(), "sp2".to_string()],
        vec!["sp1".to_string(), "sp3".to_string()],
    ];
    assert_eq!(
        resolve_hidden_status_pages(&diff_hidden, &readable).err(),
        refused(DIFFERENT_HIDDEN_STATUS_PAGES_MESSAGE)
    );

    assert_eq!(
        added_status_page_ids(
            &[vec!["sp1".to_string(), "sp2".to_string()]],
            &["sp2".to_string(), "sp3".to_string()]
        ),
        vec!["sp3".to_string()]
    );
    assert!(added_status_page_ids(
        &[vec!["sp1".to_string(), "sp2".to_string()]],
        &["sp2".to_string()]
    )
    .is_empty());
    Ok(())
}
