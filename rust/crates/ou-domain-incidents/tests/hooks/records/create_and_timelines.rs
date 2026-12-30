use super::*;
use ou_db_pg::UpdateBy;
use ou_runtime::app_metrics::notification::TRIGGER_COUNT;
use serde_json::Map;

/// `IncidentService`'s and `AlertService`'s `onCreateSuccess`: each record that notifies people
/// is counted for whoever runs OneUptime (`notification.trigger.count`): one a person created as
/// `manual`, and one OneUptime created as `automatic`, with the type of the monitor that raised
/// it. The counts are this process's, and nextest runs each test in a process of its own.
#[tokio::test]
async fn each_incident_and_alert_created_is_counted_by_who_created_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let (status, monitor) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version")
           VALUES ($1, $2::uuid, 'Operational', 'operational-trigger', '#16a34a', 1, true, 1)"#,
    )
    .bind(status)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
           VALUES ($1, $2::uuid, 'Checkout API', 'checkout-api-trigger', 'Incoming Request', $3, 1)"#,
    )
    .bind(monitor)
    .bind(PROJECT)
    .bind(status)
    .execute(&pool)
    .await?;

    create(
        &service,
        "Incident",
        json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY}),
        &member(USER_A),
    )
    .await?;
    create(
        &service,
        "Alert",
        json!({
            "projectId": PROJECT,
            "title": "Checkout is slow",
            "alertSeverityId": ALERT_SEVERITY,
            "monitorId": monitor.to_string(),
            "isCreatedAutomatically": true,
        }),
        &InteractionProps::root(),
    )
    .await?;

    assert_eq!(
        TRIGGER_COUNT.sum_of(&[
            ("notification.trigger.type", "incident"),
            ("notification.trigger.source", "manual"),
        ]),
        1.0
    );
    assert_eq!(
        TRIGGER_COUNT.sum_of(&[
            ("notification.trigger.type", "alert"),
            ("notification.trigger.source", "automatic"),
            ("monitor.type", "Incoming Request"),
        ]),
        1.0
    );
    Ok(())
}

/// `IncidentService.onBeforeCreate` and `onCreateSuccess`: a new incident starts in its
/// project's created state, numbered among the project's incidents from where they start - one
/// number each, however many are created at once - with its first state timeline row, its
/// owners' "Created" notification let go once the owners are in.
#[tokio::test]
async fn an_incident_starts_in_its_projects_created_state_with_the_next_number() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);

    let created = create(
        &service,
        "Incident",
        json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY}),
        &ada,
    )
    .await?;
    let incident = id(&created);
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["incidentNumber"], json!(40));
    assert_eq!(created["incidentNumberWithPrefix"], json!("INC-40"));
    assert_eq!(created["holdsMonitors"], json!(true));
    assert_eq!(created["isScopedToStatusPages"], json!(false));
    assert_eq!(created["postmortemStatusId"], json!(NOT_STARTED));
    assert_eq!(
        created["subscriberNotificationStatusOnIncidentCreated"],
        json!("Pending")
    );
    let declared_at = at(created["declaredAt"].as_str().unwrap_or_default())?;

    // The owners are in, so the "Created" notification is theirs to be sent.
    let told = column(
        &pool,
        "Incident",
        "isOwnerNotifiedOfResourceCreation",
        &incident,
    );
    assert_eq!(told.await?.as_deref(), Some("false"));
    let held = column(&pool, "Incident", "createdNotificationHeldAt", &incident);
    assert_eq!(held.await?, None);

    // Its first state, from when it was declared: its subscriber notice belongs to the incident's
    // created notification, so the first timeline row is Skipped with that reason (#21654).
    let first_skipped = "Notification already sent when the incident was created. So, incident state change notification is skipped.";
    let timeline = incident_timeline(&pool, &incident).await?;
    assert_eq!(
        timeline,
        [(
            CREATED.to_string(),
            Some(true),
            Some("Skipped".to_string()),
            Some(first_skipped.to_string()),
            declared_at,
            None
        )]
    );

    // One number each, however many are created at once.
    let third = json!({"title": "Search is slow", "incidentSeverityId": SEVERITY});
    let (second, third, fourth) = tokio::try_join!(
        create(&service, "Incident", third.clone(), &ada),
        create(&service, "Incident", third.clone(), &ada),
        create(&service, "Incident", third, &ada),
    )?;
    let mut numbers: Vec<i64> = [second, third, fourth]
        .iter()
        .filter_map(|incident| incident["incidentNumber"].as_i64())
        .collect();
    numbers.sort_unstable();
    assert_eq!(numbers, [41, 42, 43]);
    Ok(())
}

/// `AlertService.onBeforeCreate` and `onCreateSuccess`: a new alert starts in the state its
/// create names, else its project's created state, numbered among the project's alerts, with
/// its first state timeline row.
#[tokio::test]
async fn an_alert_starts_in_the_state_it_names_or_its_projects_created_state() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let alert = |state: Option<&str>| {
        let mut data = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
        if let Some(state) = state {
            data["currentAlertStateId"] = json!(state);
        }
        data
    };

    let first = create(&service, "Alert", alert(None), &ada).await?;
    assert_eq!(first["currentAlertStateId"], json!(ALERT_CREATED));
    assert_eq!(first["alertNumber"], json!(1));
    assert_eq!(first["alertNumberWithPrefix"], json!("#1"));
    let second = create(&service, "Alert", alert(Some(ALERT_ACKNOWLEDGED)), &ada).await?;
    assert_eq!(second["currentAlertStateId"], json!(ALERT_ACKNOWLEDGED));
    assert_eq!(second["alertNumberWithPrefix"], json!("#2"));

    // Numbers that are to start where the project is past already go on, and a prefix without a
    // character is none.
    sqlx::query(
        r#"UPDATE "Project" SET "alertNumbersStartAt" = 2, "alertNumberPrefix" = ''
           WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let third = create(&service, "Alert", alert(None), &ada).await?;
    assert_eq!(third["alertNumberWithPrefix"], json!("#3"));

    for (alert, state) in [
        (id(&first), ALERT_CREATED),
        (id(&second), ALERT_ACKNOWLEDGED),
    ] {
        let timeline = alert_timeline(&pool, &alert).await?;
        let states: Vec<(&str, Option<bool>, bool)> = timeline
            .iter()
            .map(|(state, told, _, ends_at)| (state.as_str(), *told, ends_at.is_none()))
            .collect();
        assert_eq!(states, [(state, Some(true), true)]);
        let told = column(&pool, "Alert", "isOwnerNotifiedOfAlertCreation", &alert);
        assert_eq!(told.await?.as_deref(), Some("false"));
        let current = column(&pool, "Alert", "currentAlertStateId", &alert);
        assert_eq!(current.await?.as_deref(), Some(state));
    }
    Ok(())
}

/// `IncidentStateTimelineService`: a row moves its incident on to its state - never to the
/// state it is in, nor back up its project's list - and fits between the rows either side of
/// when it starts, telling status page subscribers as it says. One whose state was over already
/// tells nobody, and says so.
#[tokio::test]
async fn a_timeline_row_moves_its_incident_on_never_back_or_to_where_it_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let declared = json!({
        "title": "Checkout is down",
        "incidentSeverityId": SEVERITY,
        "declaredAt": "2026-01-01T10:00:00.000Z",
    });
    let incident = id(&create(&service, "Incident", declared, &ada).await?);
    let state_of = || column(&pool, "Incident", "currentIncidentStateId", &incident);
    let row_at = |state: &str, starts_at: &str| json!({"incidentId": incident, "incidentStateId": state, "startsAt": starts_at});
    let timelines = "IncidentStateTimeline";

    // Acknowledged: the incident moves on, and its first state ends.
    let acknowledged = row_at(ACKNOWLEDGED, "2026-01-01T12:00:00.000Z");
    create(&service, timelines, acknowledged, &ada).await?;
    assert_eq!(state_of().await?.as_deref(), Some(ACKNOWLEDGED));

    // Never to the state it is in, nor back up the list.
    let again = row_at(ACKNOWLEDGED, "2026-01-01T13:00:00.000Z");
    assert_eq!(
        refusal(create(&service, timelines, again, &ada).await),
        "Incident state cannot be same as previous state."
    );
    let back = row_at(INVESTIGATING, "2026-01-01T13:00:00.000Z");
    assert_eq!(
        refusal(create(&service, timelines, back, &ada).await),
        "Incident cannot transition to Investigating state from Acknowledged state because Investigating is before Acknowledged in the order of incident states."
    );

    // A row from before the last fits between the two either side; the incident stays where
    // the last row has it.
    let between = row_at(INVESTIGATING, "2026-01-01T11:00:00.000Z");
    create(&service, timelines, between, &ada).await?;
    assert_eq!(state_of().await?.as_deref(), Some(ACKNOWLEDGED));
    let next_is_the_same = row_at(INVESTIGATING, "2026-01-01T10:30:00.000Z");
    assert_eq!(
        refusal(create(&service, timelines, next_is_the_same, &ada).await),
        "Incident state cannot be same as next state."
    );

    // Resolved, telling no status page subscriber.
    let mut resolved = row_at(RESOLVED, "2026-01-01T14:00:00.000Z");
    resolved["shouldStatusPageSubscribersBeNotified"] = json!(false);
    create(&service, timelines, resolved, &ada).await?;
    assert_eq!(state_of().await?.as_deref(), Some(RESOLVED));

    let first_skipped = "Notification already sent when the incident was created. So, incident state change notification is skipped.";
    let skipped = "Notifications skipped as subscribers are not to be notified for this incident state change.";
    let was_over = "Notifications skipped as this state was over already when it was added to the timeline. Subscribers are told when the current state changes.";
    let pending = Some("Pending".to_string());
    let timeline = incident_timeline(&pool, &incident).await?;
    assert_eq!(
        timeline,
        [
            (
                CREATED.to_string(),
                Some(true),
                Some("Skipped".to_string()),
                Some(first_skipped.to_string()),
                at("2026-01-01T10:00:00Z")?,
                Some(at("2026-01-01T11:00:00Z")?)
            ),
            (
                INVESTIGATING.to_string(),
                Some(true),
                Some("Skipped".to_string()),
                Some(was_over.to_string()),
                at("2026-01-01T11:00:00Z")?,
                Some(at("2026-01-01T12:00:00Z")?)
            ),
            (
                ACKNOWLEDGED.to_string(),
                Some(false),
                pending,
                None,
                at("2026-01-01T12:00:00Z")?,
                Some(at("2026-01-01T14:00:00Z")?)
            ),
            (
                RESOLVED.to_string(),
                Some(false),
                Some("Skipped".to_string()),
                Some(skipped.to_string()),
                at("2026-01-01T14:00:00Z")?,
                None
            ),
        ]
    );

    // A row names its incident and its state.
    let no_incident = json!({"incidentStateId": RESOLVED});
    assert_eq!(
        refusal(create(&service, timelines, no_incident, &ada).await),
        "incidentId is null"
    );
    let no_state = json!({"incidentId": incident});
    assert_eq!(
        refusal(create(&service, timelines, no_state, &ada).await),
        "incidentStateId is null"
    );
    Ok(())
}

/// `AlertStateTimelineService`: a row moves its alert on, never to the state it is in nor back.
#[tokio::test]
async fn a_timeline_row_moves_its_alert_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    let data = json!({"title": "Disk full", "alertSeverityId": ALERT_SEVERITY});
    let alert = id(&create(&service, "Alert", data, &ada).await?);
    let timelines = "AlertStateTimeline";
    let row_in = |state: &str| json!({"alertId": alert, "alertStateId": state});

    create(&service, timelines, row_in(ALERT_ACKNOWLEDGED), &ada).await?;
    let current = column(&pool, "Alert", "currentAlertStateId", &alert);
    assert_eq!(current.await?.as_deref(), Some(ALERT_ACKNOWLEDGED));
    let timeline = alert_timeline(&pool, &alert).await?;
    let ends: Vec<(&str, Option<DateTime<Utc>>)> = timeline
        .iter()
        .map(|(state, _, _, ends_at)| (state.as_str(), *ends_at))
        .collect();
    let acknowledged_at = timeline.get(1).map(|(_, _, starts_at, _)| *starts_at);
    assert_eq!(
        ends,
        [(ALERT_CREATED, acknowledged_at), (ALERT_ACKNOWLEDGED, None)]
    );

    assert_eq!(
        refusal(create(&service, timelines, row_in(ALERT_ACKNOWLEDGED), &ada).await),
        "Alert state cannot be same as previous state."
    );
    assert_eq!(
        refusal(create(&service, timelines, row_in(ALERT_CREATED), &ada).await),
        "Alert cannot transition to Identified state from Acknowledged state because Identified is before Acknowledged in the order of alert states."
    );
    let no_alert = json!({"alertStateId": ALERT_CREATED});
    assert_eq!(
        refusal(create(&service, timelines, no_alert, &ada).await),
        "alertId is null"
    );
    assert_eq!(
        refusal(create(&service, timelines, json!({"alertId": alert}), &ada).await),
        "alertStateId is null"
    );
    Ok(())
}

/// `IncidentService.onBeforeCreate`: an incident created from a template starts in the
/// template's state, with what the template fills in where the create says nothing itself;
/// a template the project has no such state for, or no template at all, gives no state.
#[tokio::test]
async fn a_template_fills_in_what_the_incident_does_not_say() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let root = InteractionProps::root();
    let from = |template: &str, data: Value| {
        let mut data = data;
        data["projectId"] = json!(PROJECT);
        data["createdIncidentTemplateId"] = json!(template);
        data
    };

    let own = json!({"title": "Replica lag", "customFields": {"tier": "2"}});
    let created = create(&service, "Incident", from(TEMPLATE, own), &root).await?;
    let incident = id(&created);
    assert_eq!(created["currentIncidentStateId"], json!(INVESTIGATING));
    assert_eq!(created["incidentSeverityId"], json!(SEVERITY));
    assert_eq!(created["title"], json!("Replica lag"));
    assert_eq!(created["description"], json!("Primary is unreachable"));
    assert_eq!(
        created["customFields"],
        json!({"region": "eu", "tier": "2"})
    );
    // Scoped to its template's status pages, which are none.
    assert_eq!(created["isScopedToStatusPages"], json!(true));
    for (join_table, list_column, listed) in [
        ("IncidentLabel", "labelId", LABEL),
        ("IncidentOnCallDutyPolicy", "onCallDutyPolicyId", POLICY),
    ] {
        let sql = format!(
            r#"SELECT "{list_column}"::text FROM "{join_table}" WHERE "incidentId" = $1::uuid"#
        );
        let ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&incident)
            .fetch_all(&pool)
            .await?;
        assert_eq!(ids, [listed]);
    }
    let timeline = incident_timeline(&pool, &incident).await?;
    let states: Vec<&str> = timeline.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(states, [INVESTIGATING]);

    // The template's title and severity, where the create has none: a severity sent blank is
    // none.
    let blank = json!({"incidentSeverityId": {"_type": "ObjectID", "value": ""}});
    let titled = create(&service, "Incident", from(TEMPLATE, blank), &root).await?;
    assert_eq!(titled["title"], json!("Database down"));
    assert_eq!(titled["incidentSeverityId"], json!(SEVERITY));

    // A state of another project, or no template, starts nowhere but the created state.
    let odd = json!({"incidentSeverityId": SEVERITY});
    let created = create(&service, "Incident", from(ODD_TEMPLATE, odd), &root).await?;
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["title"], json!("Odd start"));
    let missing = json!({"title": "Unknown", "incidentSeverityId": SEVERITY});
    let created = create(&service, "Incident", from(MISSING_TEMPLATE, missing), &root).await?;
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["isScopedToStatusPages"], json!(false));
    // A monitor's criteria name their incident by an id of their own, which names no
    // template.
    let criteria = json!({"title": "Checkout is down", "incidentSeverityId": SEVERITY});
    let created = create(&service, "Incident", from("t-loop", criteria), &root).await?;
    assert_eq!(created["currentIncidentStateId"], json!(CREATED));
    assert_eq!(created["createdIncidentTemplateId"], json!("t-loop"));
    Ok(())
}

/// `IncidentDeclaredByHandStart`: an open incident a person declares names an on-call policy
/// where the project requires one, and starts acknowledged where the project says so.
#[tokio::test]
async fn an_incident_declared_by_hand_starts_as_its_project_says() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let declare = |data: Value, declared_by_hand: Value| {
        let mut data = data;
        data["title"] = json!("Checkout is down");
        data["incidentSeverityId"] = json!(SEVERITY);
        create_with_misc(
            &service,
            "Incident",
            data,
            json!({ "declaredByHand": declared_by_hand }),
            member(USER_A),
        )
    };
    let switch = |column: &str, on: bool| {
        let sql = format!(r#"UPDATE "Project" SET "{column}" = $1 WHERE "_id" = $2::uuid"#);
        let pool = pool.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(on)
                .bind(PROJECT)
                .execute(&pool)
                .await
        }
    };

    switch("requireOnCallPolicyWhenDeclaringIncident", true).await?;
    assert_eq!(
        refusal(declare(json!({}), json!(true)).await),
        MISSING_ON_CALL_POLICY_MESSAGE
    );
    let with_policy = declare(
        json!({"onCallDutyPolicies": [{"_id": POLICY}]}),
        json!(true),
    );
    assert_eq!(with_policy.await?["currentIncidentStateId"], json!(CREATED));
    let acknowledged = declare(json!({"currentIncidentStateId": ACKNOWLEDGED}), json!(true));
    assert_eq!(
        acknowledged.await?["currentIncidentStateId"],
        json!(ACKNOWLEDGED)
    );
    let by_a_monitor = declare(json!({}), Value::Null);
    assert_eq!(
        by_a_monitor.await?["currentIncidentStateId"],
        json!(CREATED)
    );
    assert_eq!(
        refusal(declare(json!({}), json!("yes")).await),
        "declaredByHand must be true or false."
    );

    switch("requireOnCallPolicyWhenDeclaringIncident", false).await?;
    switch("startIncidentsDeclaredByHandAcknowledged", true).await?;
    let created = declare(json!({}), json!(true)).await?;
    assert_eq!(created["currentIncidentStateId"], json!(ACKNOWLEDGED));
    let timeline = incident_timeline(&pool, &id(&created)).await?;
    let states: Vec<&str> = timeline.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(states, [ACKNOWLEDGED]);
    let with_policy = declare(
        json!({"onCallDutyPolicies": [{"_id": POLICY}]}),
        json!(true),
    );
    assert_eq!(with_policy.await?["currentIncidentStateId"], json!(CREATED));
    // Resolved from the start, it holds none of its monitors.
    let resolved = declare(json!({"currentIncidentStateId": RESOLVED}), json!(false)).await?;
    assert_eq!(resolved["holdsMonitors"], json!(false));
    Ok(())
}

/// `IncidentService.onBeforeCreate`: a private incident is on no status page and tells no
/// subscriber, and an incident is scoped to each status page it names once.
#[tokio::test]
async fn a_private_incident_tells_no_status_page_subscriber() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);

    let private = json!({
        "title": "Payroll leak",
        "incidentSeverityId": SEVERITY,
        "isPrivate": true,
        "isVisibleOnStatusPage": true,
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
        "statusPages": [{"_id": STATUS_PAGE}, STATUS_PAGE.to_uppercase()],
    });
    let created = create(&service, "Incident", private, &ada).await?;
    let incident = id(&created);
    assert_eq!(created["isVisibleOnStatusPage"], json!(false));
    assert_eq!(
        created["shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"],
        json!(false)
    );
    assert_eq!(
        created["subscriberNotificationStatusOnIncidentCreated"],
        json!("Skipped")
    );
    assert_eq!(
        created["subscriberNotificationStatusMessage"],
        json!("Notifications skipped as subscribers are not to be notified for this incident.")
    );
    assert_eq!(created["isScopedToStatusPages"], json!(true));
    let pages: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentStatusPage" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_all(&pool)
    .await?;
    assert_eq!(pages, [STATUS_PAGE]);
    let timeline = incident_timeline(&pool, &incident).await?;
    let first = timeline.first().map(|row| (row.2.clone(), row.3.clone()));
    assert_eq!(
        first,
        Some((
            Some("Skipped".to_string()),
            Some("Notifications skipped as subscribers are not to be notified for this incident state change.".to_string())
        ))
    );

    let public = json!({
        "title": "Checkout is down",
        "incidentSeverityId": SEVERITY,
        "isPrivate": "no",
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
    });
    let created = create(&service, "Incident", public, &ada).await?;
    assert_eq!(created["isVisibleOnStatusPage"], json!(true));
    assert_eq!(
        created["subscriberNotificationStatusOnIncidentCreated"],
        json!("Pending")
    );
    Ok(())
}

/// `IncidentService.getStartingPostmortemStatusId`: an incident's postmortem starts completed
/// once it is published, a draft once it has a note, else not started - unless the create
/// picks a status.
#[tokio::test]
async fn an_incidents_postmortem_starts_where_its_note_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let ada = member(USER_A);
    for (postmortem, status) in [
        (json!({}), NOT_STARTED),
        (json!({"postmortemNote": "Disk filled up"}), DRAFT),
        (
            json!({"postmortemNote": "Disk filled up", "showPostmortemOnStatusPage": true}),
            COMPLETED,
        ),
        (
            json!({"postmortemNote": " \r\n ", "showPostmortemOnStatusPage": true}),
            NOT_STARTED,
        ),
        (json!({"postmortemStatusId": DRAFT}), DRAFT),
    ] {
        let mut data = postmortem.clone();
        data["title"] = json!("Checkout is down");
        data["incidentSeverityId"] = json!(SEVERITY);
        let created = create(&service, "Incident", data, &ada).await?;
        assert_eq!(created["postmortemStatusId"], json!(status), "{postmortem}");
    }
    Ok(())
}

/// Regression test for #16424 (`R2-T7-07` / `IncidentService.movePostmortemStatusAfterUpdate`):
/// updating `postmortemNote` or `showPostmortemOnStatusPage` automatically advances
/// `postmortemStatusId` (`Not Started` -> `Draft` -> `Completed`), never moves backwards or
/// overrides `Done` / explicit `postmortemStatusId` updates.
#[tokio::test]
async fn an_incidents_postmortem_status_advances_automatically_on_update() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    // Seed a custom "Not Needed" status below Completed (order 4) to verify Done statuses stay put.
    let not_needed = "11111111-1111-4111-8111-111111111144";
    sqlx::query(
        r#"INSERT INTO "IncidentPostmortemStatus"
           ("_id", version, "projectId", name, slug, color, "order",
            "isNotStartedStatus", "isDraftStatus", "isCompletedStatus", "isArchived")
           VALUES ($1::uuid, 1, $2::uuid, 'Not Needed', 'not-needed', '#cccccc', 4,
                   false, false, false, false)"#,
    )
    .bind(not_needed)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let service = records(&pool)?;
    let ada = member(USER_A);
    let incident_table = find_table("Incident").ok_or("Incident table missing")?;

    let read_status = |pool: PgPool, incident_id: String| async move {
        let status: Option<String> = sqlx::query_scalar(
            r#"SELECT "postmortemStatusId"::text FROM "Incident" WHERE "_id" = $1::uuid"#,
        )
        .bind(&incident_id)
        .fetch_one(&pool)
        .await?;
        Ok::<_, sqlx::Error>(status)
    };
    let update_incident = |incident_id: &str, patch: Value| {
        let query = Map::from_iter([("_id".to_string(), json!(incident_id))]);
        let data = patch.as_object().cloned().unwrap_or_default();
        service.update_by(incident_table, UpdateBy::new(query, data, ada.clone()))
    };

    // 1. Not Started -> whitespace-only note stays Not Started -> real note advances to Draft
    //    -> publish advances to Completed -> clearing note / unpublishing never moves backwards.
    let created = create(
        &service,
        "Incident",
        json!({ "title": "API outage", "incidentSeverityId": SEVERITY }),
        &ada,
    )
    .await?;
    let inc1 = id(&created);
    assert_eq!(
        read_status(pool.clone(), inc1.clone()).await?.as_deref(),
        Some(NOT_STARTED)
    );

    update_incident(&inc1, json!({ "postmortemNote": "   \r\n  " })).await?;
    assert_eq!(
        read_status(pool.clone(), inc1.clone()).await?.as_deref(),
        Some(NOT_STARTED)
    );

    update_incident(
        &inc1,
        json!({ "postmortemNote": "Initial draft of root cause." }),
    )
    .await?;
    assert_eq!(
        read_status(pool.clone(), inc1.clone()).await?.as_deref(),
        Some(DRAFT)
    );

    update_incident(&inc1, json!({ "showPostmortemOnStatusPage": true })).await?;
    assert_eq!(
        read_status(pool.clone(), inc1.clone()).await?.as_deref(),
        Some(COMPLETED)
    );

    update_incident(
        &inc1,
        json!({ "showPostmortemOnStatusPage": false, "postmortemNote": "" }),
    )
    .await?;
    assert_eq!(
        read_status(pool.clone(), inc1.clone()).await?.as_deref(),
        Some(COMPLETED)
    );

    // 2. Not Started -> writing note AND publishing together advances directly to Completed.
    let created2 = create(
        &service,
        "Incident",
        json!({ "title": "DB failover", "incidentSeverityId": SEVERITY }),
        &ada,
    )
    .await?;
    let inc2 = id(&created2);
    update_incident(
        &inc2,
        json!({ "postmortemNote": "Final report.", "showPostmortemOnStatusPage": true }),
    )
    .await?;
    assert_eq!(
        read_status(pool.clone(), inc2.clone()).await?.as_deref(),
        Some(COMPLETED)
    );

    // 3. Explicit postmortemStatusId override in the same update is preserved (never clobbered).
    let created3 = create(
        &service,
        "Incident",
        json!({ "title": "Cache blip", "incidentSeverityId": SEVERITY }),
        &ada,
    )
    .await?;
    let inc3 = id(&created3);
    update_incident(
        &inc3,
        json!({
            "postmortemNote": "Published but kept in Draft explicitly.",
            "showPostmortemOnStatusPage": true,
            "postmortemStatusId": DRAFT,
        }),
    )
    .await?;
    assert_eq!(
        read_status(pool.clone(), inc3.clone()).await?.as_deref(),
        Some(DRAFT)
    );

    // 4. Done status below Completed ("Not Needed") is never overwritten when publishing.
    let created4 = create(
        &service,
        "Incident",
        json!({
            "title": "False alarm",
            "incidentSeverityId": SEVERITY,
            "postmortemStatusId": not_needed,
        }),
        &ada,
    )
    .await?;
    let inc4 = id(&created4);
    update_incident(
        &inc4,
        json!({ "postmortemNote": "Brief summary", "showPostmortemOnStatusPage": true }),
    )
    .await?;
    assert_eq!(
        read_status(pool.clone(), inc4.clone()).await?.as_deref(),
        Some(not_needed)
    );

    Ok(())
}

/// `IncidentService.onCreateSuccess`: the roles a monitor's criteria give, and the owners a
/// create names, are added - each once, to members of the project, of the project's teams -
/// and told of it as OneUptime's own write asks.
#[tokio::test]
async fn a_monitor_hands_over_roles_and_owners_with_the_incident_it_opens() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = records(&pool)?;
    let role = |user: &str, role: &str| json!({"userId": user, "roleId": role});
    let misc = json!({
        "monitorCreateAdditions": {
            "monitorName": "Checkout",
            "memberRoles": [
                role(USER_A, ROLE),
                role(USER_A, ROLE),
                role(USER_B, ROLE),
                role("not-an-id", ROLE),
                role(USER_A, ELSEWHERE_ROLE),
            ],
        },
        "ownerUsers": [{"_type": "ObjectID", "value": USER_A}, USER_B, USER_A],
        "ownerTeams": [{"_type": "ObjectID", "value": TEAM}, ELSEWHERE_TEAM],
        "notifyOwners": true,
    });
    let data = json!({
        "projectId": PROJECT,
        "title": "Checkout is down",
        "incidentSeverityId": SEVERITY,
        "isOwnerNotifiedOfResourceCreation": true,
    });
    let root = InteractionProps::root();
    let created = create_with_misc(&service, "Incident", data, misc, root).await?;
    let incident = id(&created);

    let members: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_all(&pool)
    .await?;
    assert_eq!(members, [(USER_A.to_string(), ROLE.to_string())]);
    for (owner_table, owner_column, owner) in [
        ("IncidentOwnerUser", "userId", USER_A),
        ("IncidentOwnerTeam", "teamId", TEAM),
    ] {
        let sql = format!(
            r#"SELECT "{owner_column}"::text, "isOwnerNotified" FROM "{owner_table}" WHERE "incidentId" = $1::uuid"#
        );
        let owners: Vec<(String, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&incident)
            .fetch_all(&pool)
            .await?;
        // Told of it by the notification job, as OneUptime's write asked.
        assert_eq!(owners, [(owner.to_string(), false)], "{owner_table}");
    }
    // Told already, it held no "Created" notification to let go.
    let told = column(
        &pool,
        "Incident",
        "isOwnerNotifiedOfResourceCreation",
        &incident,
    );
    assert_eq!(told.await?.as_deref(), Some("true"));

    // A monitor with no name hands over its roles all the same.
    let misc = json!({"monitorCreateAdditions": {"memberRoles": [role(USER_A, ROLE)]}});
    let data =
        json!({"projectId": PROJECT, "title": "Checkout is slow", "incidentSeverityId": SEVERITY});
    let root = InteractionProps::root();
    let created = create_with_misc(&service, "Incident", data, misc, root).await?;
    let members: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "userId"::text, "incidentRoleId"::text FROM "IncidentMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(id(&created))
    .fetch_all(&pool)
    .await?;
    assert_eq!(members, [(USER_A.to_string(), ROLE.to_string())]);
    Ok(())
}
