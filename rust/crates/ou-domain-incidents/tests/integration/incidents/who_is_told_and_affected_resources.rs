use super::*;

// ============================================================================
// `GET /who-is-told/monitor/:monitorId`, `GET /who-is-told/monitor-group/:monitorGroupId`
// ============================================================================

/// An on-call policy of `project_id` with `levels` escalation rules.
async fn policy(w: &World, id: &str, project_id: &str, levels: usize) -> TestResult {
    w.oncall
        .upsert_policy(OnCallPolicyRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: format!("Policy {}", &id[..2]),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    for level in 0..levels {
        w.oncall
            .upsert_escalation_rule(EscalationRuleRecord {
                id: format!("{}{level}", &id[..35]),
                project_id: project_id.to_string(),
                on_call_duty_policy_id: id.to_string(),
                name: format!("Level {level}"),
                order: i32::try_from(level)?,
                escalate_after_in_minutes: 10,
                user_ids: vec![OWNER.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }
    Ok(())
}

const POLICY_1: &str = "61111111-1111-4111-8111-111111111111";
const POLICY_2: &str = "62222222-2222-4222-8222-222222222222";
const POLICY_3: &str = "63333333-3333-4333-8333-333333333333";
const GROUP_1: &str = "64444444-4444-4444-8444-444444444444";

/// Seeds a live `IncidentSeverity` (and optional `MonitorGroup`) in Postgres when running the
/// twin suite against PG, matching a real OneUptime project where default severities exist.
async fn seed_who_is_told_pg_rows(w: &World, group: Option<(&str, &str)>) -> TestResult {
    let Some(pool) = w.store.pg_pool() else {
        return Ok(());
    };
    let proj_uuid = uuid::Uuid::parse_str(PROJ)?;
    let sev_uuid = uuid::Uuid::parse_str(SEV_1)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Twin Project', $2, NOW(), NOW())
           ON CONFLICT ("_id") DO UPDATE SET "deletedAt" = NULL"#,
    )
    .bind(proj_uuid)
    .bind(format!("proj-{}", proj_uuid.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1)
           ON CONFLICT ("_id") DO UPDATE SET "deletedAt" = NULL"#,
    )
    .bind(sev_uuid)
    .bind(proj_uuid)
    .bind(format!("sev-{}", sev_uuid.simple()))
    .execute(pool)
    .await?;
    if let Some((group_id, group_name)) = group {
        let group_uuid = uuid::Uuid::parse_str(group_id)?;
        sqlx::query(
            r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name", "deletedAt" = NULL"#,
        )
        .bind(group_uuid)
        .bind(proj_uuid)
        .bind(group_name)
        .bind(format!("grp-{}", group_uuid.simple()))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// `WhoIsToldService.getForMonitor` reads the monitor with the caller's props: a caller who
/// may not read monitors is refused, and one of no monitor of the project is told so as bad
/// data. Only the project's own policies are read.
async fn who_is_told_reads_the_monitor_as_the_caller() -> TestResult {
    let w = World::new().await?;
    seed_who_is_told_pg_rows(&w, None).await?;
    policy(&w, POLICY_1, PROJ, 2).await?;
    policy(&w, POLICY_2, OTHER_PROJ, 1).await?;
    let mut watched = monitor(MON_1, PROJ, &[SP_1]);
    watched.on_call_policy_ids = vec![
        POLICY_1.to_string(),
        POLICY_2.to_string(),
        POLICY_3.to_string(),
    ];
    w.store.upsert_monitor(watched).await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[]))
        .await?;
    let uri = format!("/who-is-told/monitor/{MON_1}");

    let incident_viewer = w.sign_in(LIMITED, &["ProjectUser", "IncidentViewer"])?;
    assert_refused(
        &w.get(&uri, &incident_viewer).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "monitors", "Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor"),
    );
    let monitor_viewer = w.sign_in(MEMBER, &["ProjectUser", "MonitorViewer"])?;
    for missing in [
        format!("/who-is-told/monitor/{MON_2}"),
        format!("/who-is-told/monitor/{INC_1}"),
    ] {
        assert_refused(
            &w.get(&missing, &monitor_viewer).await?,
            StatusCode::BAD_REQUEST,
            "Monitor not found.",
        );
    }
    assert_refused(
        &w.get("/who-is-told/monitor/not-an-id", &monitor_viewer)
            .await?,
        StatusCode::BAD_REQUEST,
        "Name the monitor by its ID.",
    );

    // MonitorViewer can read the monitor, while policies they cannot read stay hidden (no name leak).
    let (status, viewer_body) = w.get(&uri, &monitor_viewer).await?;
    assert_eq!(status, StatusCode::OK, "{viewer_body}");
    assert_eq!(viewer_body["monitorId"], MON_1);
    assert_eq!(viewer_body["monitorName"], "Checkout API");
    assert_eq!(viewer_body["policies"], json!([]));
    assert_eq!(
        viewer_body["criteria"][0]["events"][0]["policies"][0]["isHidden"],
        json!(true)
    );
    assert_eq!(
        viewer_body["criteria"][0]["events"][0]["policies"][0]["name"],
        json!("")
    );

    let owner = w.owner()?;
    for (query, refreshed) in [
        ("", false),
        ("?refresh=TRUE", true),
        ("?refresh=1", true),
        ("?refresh=no", false),
    ] {
        let (status, body) = w.get(&format!("{uri}{query}"), &owner).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["monitorId"], MON_1);
        assert_eq!(body["monitorName"], "Checkout API");
        assert_eq!(body["refreshed"], refreshed);
        assert_eq!(
            body["policies"],
            json!([{ "policyId": POLICY_1, "policyName": "Policy 61", "levelCount": 2 }])
        );
        assert_eq!(body["statusPageIds"], json!([SP_1]));
        // Full Dashboard WhoIsToldResult contract (`isWhoIsToldResult`):
        assert!(body["criteria"].is_array());
        assert!(body["breaks"].is_array());
        assert!(body["channels"].is_object());
        assert!(body["checkedAt"].is_string());
    }
    Ok(())
}

/// OneUptime AI's `who_is_told` (Node's `WhoIsToldTool`): the monitor a call names - by its id,
/// its name (case aside) or the address a website monitor is named after - and its whole chain
/// as the monitor's page tells it, in the card's words; a monitor that is none of the project's
/// is said to be none.
#[tokio::test]
async fn oneuptime_ai_is_told_who_a_monitor_tells_as_its_page_says_it() -> TestResult {
    const SITE: &str = "83333333-3333-4333-8333-333333333333";
    let w = World::new().await?;
    policy(&w, POLICY_1, PROJ, 2).await?;
    let mut watched = monitor(MON_1, PROJ, &[SP_1]);
    watched.on_call_policy_ids = vec![POLICY_1.to_string()];
    w.store.upsert_monitor(watched).await?;
    let mut site = monitor(SITE, PROJ, &[]);
    site.name = "example.com".to_string();
    w.store.upsert_monitor(site).await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[]))
        .await?;

    let reader: Arc<dyn IncidentsToolReader> =
        Arc::new(IncidentsAiToolReader::new(Arc::clone(&w.state)));
    let project = uuid::Uuid::parse_str(PROJ)?;
    let props = props_of_oneuptime(project);
    let ask = |monitor: &str| {
        let reader = Arc::clone(&reader);
        let props = props.clone();
        let arguments = json!({ "monitor": monitor });
        async move {
            run(Some(reader), project, &props, "who_is_told", &arguments)
                .await
                .ok_or("who_is_told is not one of the reads")?
                .map_err(|error| -> Box<dyn Error> { error.into() })
        }
    };

    // The page's own answer, in the card's words.
    let (status, page) = w
        .get(&format!("/who-is-told/monitor/{MON_1}"), &w.owner()?)
        .await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    let wanted = describe_for_model(&page);
    assert!(
        wanted.starts_with("Who is told when monitor \"Checkout API\" goes down (checked "),
        "{wanted}"
    );
    let criteria = page["criteria"].as_array().map_or(0, Vec::len);
    for named in [
        MON_1,
        &MON_1.to_uppercase(),
        "checkout api",
        "  Checkout API  ",
    ] {
        let outcome = ask(named).await?;
        assert_eq!(outcome.text, wanted, "{named}");
        assert_eq!(outcome.row_count, Some(criteria));
    }
    // A website monitor, by the address it is named after.
    let outcome = ask("https://example.com").await?;
    assert!(
        outcome
            .text
            .starts_with("Who is told when monitor \"example.com\" goes down"),
        "{}",
        outcome.text
    );

    // What is none of the project's monitors is said to be none.
    for named in ["Nope", MON_2, ""] {
        let refused = ask(named).await.err().map(|error| error.to_string());
        assert_eq!(
            refused,
            Some(format!(
                "No monitor named \"{named}\" in this project. Find it with query_monitors and pass its name or id."
            ))
        );
    }
    Ok(())
}

/// `WhoIsToldService.getForMonitorGroup` reads the group with the caller's props, and lists
/// only the group's monitors the caller may read.
async fn who_is_told_for_a_group_lists_the_monitors_the_caller_may_read() -> TestResult {
    let w = World::new().await?;
    seed_who_is_told_pg_rows(&w, Some((GROUP_1, "Core APIs"))).await?;
    let mut grouped = monitor(MON_1, PROJ, &[SP_1]);
    grouped.monitor_group_ids = vec![GROUP_1.to_uppercase()];
    grouped.on_call_policy_ids = vec![POLICY_1.to_string()];
    w.store.upsert_monitor(grouped).await?;
    w.store.upsert_monitor(monitor(MON_2, PROJ, &[])).await?;
    let uri = format!("/who-is-told/monitor-group/{GROUP_1}");

    let incident_viewer = w.sign_in(LIMITED, &["ProjectUser", "IncidentViewer"])?;
    assert_refused(
        &w.get(&uri, &incident_viewer).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "monitor groups", "Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor Group"),
    );
    assert_refused(
        &w.get("/who-is-told/monitor-group/42", &incident_viewer)
            .await?,
        StatusCode::BAD_REQUEST,
        "Name the monitor group by its ID.",
    );

    let group_reader = w.sign_in(MEMBER, &["ProjectUser", "ReadMonitorGroup"])?;
    let (status, body) = w.get(&uri, &group_reader).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["monitorGroupId"], GROUP_1);
    assert_eq!(body["monitorCount"], 1);
    assert_eq!(body["readableMonitorCount"], 0);
    assert_eq!(body["monitors"], json!([]));
    assert!(body["checkedAt"].is_string());

    let (status, body) = w.get(&format!("{uri}?refresh=true"), &w.owner()?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["monitorGroupId"], GROUP_1);
    assert_eq!(body["monitorCount"], 1);
    assert_eq!(body["readableMonitorCount"], 1);
    assert!(body["checkedAt"].is_string());
    assert_eq!(body["monitors"][0]["monitorId"], MON_1);
    assert_eq!(body["monitors"][0]["monitorName"], "Checkout API");
    assert_eq!(body["monitors"][0]["onCallPolicyIds"], json!([POLICY_1]));
    assert_eq!(body["monitors"][0]["statusPageIds"], json!([SP_1]));
    assert!(body["monitors"][0]["breaks"].is_array());
    Ok(())
}

/// `readDraftFromBody` and `WhoIsToldService.getDraftMonitor`: a type that is one of
/// `MonitorType`'s, a saved monitor named by its ID and read with the caller's props, and for a
/// monitor not saved yet, what creating one takes.
async fn who_is_told_drafts_take_what_reading_or_creating_the_monitor_takes() -> TestResult {
    let w = World::new().await?;
    seed_who_is_told_pg_rows(&w, None).await?;
    policy(&w, POLICY_1, PROJ, 1).await?;
    policy(&w, POLICY_2, OTHER_PROJ, 1).await?;
    w.store.upsert_monitor(monitor(MON_1, PROJ, &[])).await?;
    w.store
        .upsert_monitor(monitor(MON_2, OTHER_PROJ, &[]))
        .await?;
    let owner = w.owner()?;
    let draft = |pairs: &[(&str, Value)]| {
        let mut body = json!({
            "monitorType": "API",
            "name": "Checkout",
            "monitorSteps": { "onCallPolicyIds": [POLICY_1, POLICY_2, POLICY_3] },
        });
        for (key, value) in pairs {
            body[*key] = value.clone();
        }
        body
    };
    let assert_draft_ok = |(status, body): (StatusCode, Value), can_read_policies: bool| {
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["monitorType"], "API");
        assert_eq!(body["name"], "Checkout");
        if can_read_policies {
            assert_eq!(
                body["policies"],
                json!([{ "policyId": POLICY_1, "policyName": "Policy 61", "levelCount": 1 }])
            );
        } else {
            assert_eq!(body["policies"], json!([]));
            assert_eq!(
                body["criteria"][0]["events"][0]["policies"][0]["isHidden"],
                json!(true)
            );
            assert_eq!(
                body["criteria"][0]["events"][0]["policies"][0]["name"],
                json!("")
            );
        }
        assert!(body["criteria"].is_array());
        assert!(body["breaks"].is_array());
        assert!(body["channels"].is_object());
        assert!(body["checkedAt"].is_string());
    };

    for monitor_type in [json!("api"), json!(""), json!(7), Value::Null] {
        let answer = w
            .post(
                "/who-is-told/draft",
                &owner,
                draft(&[("monitorType", monitor_type)]),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Send the monitor's type as monitorType.",
        );
    }
    for monitor_id in [
        json!("42"),
        json!(7),
        json!(format!(" {MON_1}")),
        json!(MON_1.replace('-', "")),
    ] {
        let answer = w
            .post(
                "/who-is-told/draft",
                &owner,
                draft(&[("monitorId", monitor_id)]),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Send monitorId as the monitor's ID, or leave it out for a monitor not saved yet.",
        );
    }
    for steps in [Value::Null, json!([POLICY_1])] {
        let answer = w
            .post(
                "/who-is-told/draft",
                &owner,
                draft(&[("monitorSteps", steps)]),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Send the monitor's steps as monitorSteps.",
        );
    }

    // A saved monitor: read as the caller reads it.
    let monitor_viewer = w.sign_in(MEMBER, &["ProjectUser", "MonitorViewer"])?;
    let saved = draft(&[("monitorId", json!(MON_1.to_uppercase()))]);
    assert_draft_ok(
        w.post("/who-is-told/draft", &monitor_viewer, saved.clone())
            .await?,
        false,
    );
    let incident_viewer = w.sign_in(LIMITED, &["ProjectUser", "IncidentViewer"])?;
    assert_refused(
        &w.post("/who-is-told/draft", &incident_viewer, saved).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "monitors", "Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor"),
    );
    let elsewhere = draft(&[("monitorId", json!(MON_2))]);
    assert_refused(
        &w.post("/who-is-told/draft", &monitor_viewer, elsewhere)
            .await?,
        StatusCode::BAD_REQUEST,
        "Monitor not found.",
    );

    // A monitor not saved yet: what creating it takes.
    for unsaved in [
        draft(&[]),
        draft(&[("monitorId", Value::Null)]),
        draft(&[("monitorId", json!(""))]),
    ] {
        assert_draft_ok(w.post("/who-is-told/draft", &owner, unsaved).await?, true);
    }
    assert_refused(
        &w.post("/who-is-told/draft", &monitor_viewer, draft(&[])).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("create", "monitors", "Project Owner, Project Admin, Project Member, Monitor Admin, Monitor Member, Create Monitor"),
    );
    let read_only_key = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    let answer = w
        .post("/who-is-told/draft", &read_only_key, draft(&[]))
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

/// `ServerProductRoutes.refuseWhileOff(Incidents)` comes before `getSignedInProps`: while
/// Incidents is off, a key is told so rather than that only a person may ask.
async fn action_item_routes_wait_while_incidents_is_off() -> TestResult {
    let w = World::new().await?;
    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    w.state
        .server_disabled_products
        .write()
        .insert("Incidents".to_string());
    for uri in [
        "/incident-postmortem-action-item/track-from-postmortem",
        "/incident-postmortem-action-item/start-code-task",
    ] {
        let (status, body) = w.post(uri, &key, json!({ "incidentId": INC_1 })).await?;
        assert!(
            status.is_client_error() && status != StatusCode::UNPROCESSABLE_ENTITY,
            "{uri}: {status} {body}"
        );
        assert_ne!(body["message"], SIGNED_IN_USER_REQUIRED);
    }
    Ok(())
}

/// `IncidentPostmortemActionItemAPI.readId`: each ID is text that is an ID with nothing around
/// it, or the route says which one it needs; the kind is `PullRequest` or `Test`.
async fn action_item_routes_read_ids_as_node_does() -> TestResult {
    let w = World::new().await?;
    let owner = w.owner()?;
    let track = "/incident-postmortem-action-item/track-from-postmortem";
    let start = "/incident-postmortem-action-item/start-code-task";
    let say = |what: &str| format!("Say which {what} you mean: its id is missing or is not an id.");
    let not_ids = [
        Value::Null,
        json!(7),
        json!("42"),
        json!(format!(" {INC_1} ")),
        json!(format!("{{{INC_1}}}")),
        json!(INC_1.replace('-', "")),
    ];
    for id in not_ids {
        let answer = w.post(track, &owner, json!({ "incidentId": id })).await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, &say("incident"));
        let answer = w
            .post(
                start,
                &owner,
                json!({ "kind": "Test", "actionItemId": id, "repositoryId": REPO_1 }),
            )
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, &say("action item"));
        let answer = w
            .post(
                start,
                &owner,
                json!({ "kind": "Test", "actionItemId": ACTION_1, "repositoryId": id }),
            )
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, &say("repository"));
    }
    for kind in [Value::Null, json!("pullrequest"), json!(1)] {
        let answer = w
            .post(
                start,
                &owner,
                json!({ "kind": kind, "actionItemId": ACTION_1, "repositoryId": REPO_1 }),
            )
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "Say what OneUptime AI should write for the action item: PullRequest or Test.",
        );
    }
    Ok(())
}

/// `IncidentVideoCallAPI.getCall` reads the call the path names with the caller's props: an ID
/// as `ObjectID.isValidUUID` reads one, a caller who may read calls (refused otherwise, even
/// one who may start them), and a call of the project whose incident the caller may see.
async fn video_calls_are_read_as_the_caller_reads_them() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let hidden = "c2222222-2222-4222-8222-222222222222";
    w.store
        .upsert_video_call(suggesting_call(hidden, INC_2))
        .await?;
    let elsewhere = "c3333333-3333-4333-8333-333333333333";
    let mut other = suggesting_call(elsewhere, INC_1);
    other.project_id = OTHER_PROJ.to_string();
    w.store.upsert_video_call(other).await?;
    let dismiss = json!({ "decision": "Dismissed" });
    let review = |call: &str| format!("/incident-video-call/{call}/root-cause-suggestion");

    let starter = w.sign_in(LIMITED, &["CreateIncidentVideoCall"])?;
    assert_refused(
        &w.post(&review(CALL_1), &starter, dismiss.clone()).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        &refusal("read", "incident video calls", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Video Call"),
    );
    let member = w.sign_in(MEMBER, &["IncidentMember"])?;
    for id in [
        format!("%20{CALL_1}"),
        CALL_1.replace('-', ""),
        format!("%7B{CALL_1}%7D"),
    ] {
        assert_refused(
            &w.post(&review(&id), &member, dismiss.clone()).await?,
            StatusCode::BAD_REQUEST,
            "A valid video call ID is required.",
        );
    }
    for missing in [hidden, elsewhere, "c9999999-9999-4999-8999-999999999999"] {
        assert_refused(
            &w.post(&review(missing), &member, dismiss.clone()).await?,
            StatusCode::NOT_FOUND,
            "Video call not found.",
        );
    }
    let answer = w
        .post(&review(&CALL_1.to_uppercase()), &member, dismiss)
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Dismissed" })
        )
    );
    Ok(())
}

/// The related-record privacy filters (`applyIncidentRelatedRecordPrivacyFilter` and the
/// alert's and episode's) keep a part to those whose parent is a live record the caller may
/// see: a note or call whose parent is gone is not found, but by a caller who sees every
/// private record (a Project Owner or Admin).
async fn parts_of_a_record_that_is_gone_are_not_found() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_file(file(FILE_1, PROJ)).await?;
    let gone = "d9999999-9999-4999-8999-999999999999";
    let member = w.sign_in(MEMBER, &["IncidentMember", "AlertMember"])?;
    let owner = w.owner()?;

    for (base, kind) in [
        ("incident-public-note", NoteKind::IncidentPublicNote),
        ("incident-internal-note", NoteKind::IncidentInternalNote),
        (
            "incident-episode-public-note",
            NoteKind::IncidentEpisodePublicNote,
        ),
        ("alert-internal-note", NoteKind::AlertInternalNote),
    ] {
        let mut orphan = note(NOTE_1, kind, gone);
        orphan.attachment_ids = vec![FILE_1.to_string()];
        w.store.upsert_note(orphan).await?;
        let uri = format!("/{base}/attachment/{PROJ}/{NOTE_1}/{FILE_1}");
        let answer = w.get(&uri, &member).await?;
        assert_refused(&answer, StatusCode::NOT_FOUND, "Attachment not found");
        let (status, _, bytes) = w.send(Method::GET, &uri, &owner, None).await?;
        assert_eq!(
            (status, bytes.as_slice()),
            (StatusCode::OK, b"%PDF-1.7 timeline".as_slice()),
            "{base}"
        );
    }

    w.store
        .upsert_video_call(suggesting_call(CALL_1, gone))
        .await?;
    let uri = format!("/incident-video-call/{CALL_1}/root-cause-suggestion");
    assert_refused(
        &w.post(&uri, &member, json!({ "decision": "Dismissed" }))
            .await?,
        StatusCode::NOT_FOUND,
        "Video call not found.",
    );
    let answer = w
        .post(&uri, &owner, json!({ "decision": "Dismissed" }))
        .await?;
    assert_eq!(
        answer,
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Dismissed" })
        )
    );
    Ok(())
}

/// Accepting the root cause of a call whose incident is gone: `IncidentService.updateOneById`
/// writes nothing, and `getUnwrittenByIdError` finds no incident to name ("Incident not found.").
async fn accepting_a_root_cause_for_an_incident_that_is_gone_finds_no_incident() -> TestResult {
    let w = World::new().await?;
    w.store
        .upsert_video_call(suggesting_call(
            CALL_1,
            "d9999999-9999-4999-8999-999999999999",
        ))
        .await?;
    let answer = w
        .post(
            &format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            &w.owner()?,
            json!({ "decision": "Accepted", "rootCause": "Pool" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found.");
    let call = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        call.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Suggested)
    );
    Ok(())
}

/// The work on a call's transcript, past who may do it: a transcript must have text, one read
/// from the call's provider is summarized and kept as the provider's, a summary is read again
/// only from a transcript, and a review needs a decision and a root cause OneUptime AI
/// suggested; asking for the suggestion again clears who reviewed it.
async fn call_transcripts_and_reviews_follow_what_the_call_has() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store.upsert_video_call(video_call(CALL_1, INC_1)).await?;
    let member = w.sign_in(MEMBER, &["IncidentMember"])?;
    let call_uri = |tail: &str| format!("/incident-video-call/{CALL_1}/{tail}");

    for text in [json!("  \n "), json!(42), Value::Null] {
        assert_refused(
            &w.post(&call_uri("transcript"), &member, json!({ "text": text })).await?,
            StatusCode::BAD_REQUEST,
            "Add the transcript: upload the file your meeting tool saved (.vtt, .srt or .txt), or paste its text.",
        );
    }
    assert_refused(
        &w.post(&call_uri("call-summary"), &member, json!({}))
            .await?,
        StatusCode::BAD_REQUEST,
        "This call has no transcript to read. Add one first.",
    );
    for decision in [json!("accepted"), json!(1), Value::Null] {
        assert_refused(
            &w.post(
                &call_uri("root-cause-suggestion"),
                &member,
                json!({ "decision": decision }),
            )
            .await?,
            StatusCode::BAD_REQUEST,
            "Decision must be Accepted, Dismissed or Suggested.",
        );
    }
    assert_refused(
        &w.post(
            &call_uri("root-cause-suggestion"),
            &member,
            json!({ "decision": "Dismissed" }),
        )
        .await?,
        StatusCode::BAD_REQUEST,
        "OneUptime AI did not suggest a root cause from this call.",
    );

    w.transcripts.set_response(
        CALL_1.to_uppercase(),
        ProviderTranscriptResult::Found {
            text: "Alice: the database pool ran out\nBob: raising it".to_string(),
            format: "vtt".to_string(),
        },
    );
    let (status, body) = w
        .post(&call_uri("transcript/from-provider"), &member, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "added": true,
            "transcriptSource": "Provider",
            "transcriptInfo": { "format": "vtt", "lineCount": 2 },
            "callSummaryStatus": "Ready",
        })
    );
    let call = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(call.transcript_source.as_deref(), Some("Provider"));
    assert_eq!(
        call.suggested_root_cause.as_deref(),
        Some("Identified from call: Alice: the database pool ran out")
    );
    assert_eq!(
        call.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Suggested)
    );

    let (status, body) = w
        .post(
            &call_uri("root-cause-suggestion"),
            &member,
            json!({ "decision": "Dismissed" }),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Dismissed" })
        )
    );
    let dismissed = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        dismissed
            .root_cause_suggestion_reviewed_by_user_id
            .as_deref(),
        Some(MEMBER)
    );
    let (status, body) = w
        .post(
            &call_uri("root-cause-suggestion"),
            &member,
            json!({ "decision": "Suggested" }),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "rootCauseSuggestionStatus": "Suggested" })
        )
    );
    let suggested = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        suggested.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Suggested)
    );
    assert_eq!(suggested.root_cause_suggestion_reviewed_by_user_id, None);
    assert_eq!(suggested.root_cause_suggestion_reviewed_at, None);
    Ok(())
}

/// `WhoWasToldService` finds no incident (alert) that is none of the project's or is private
/// to others ("Incident not found.", "Alert not found."). What it tells of the others is asked
/// over PostgreSQL (`who_was_told_pg`).
#[tokio::test]
async fn who_was_told_finds_what_the_caller_may_read() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let mut secret_alert = alert("e2222222-2222-4222-8222-222222222222");
    secret_alert.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_alert(secret_alert).await?;
    let member = w.sign_in(MEMBER, &["IncidentViewer", "AlertViewer", "ReadEmailLog"])?;

    for (uri, message) in [
        (
            format!("/who-was-told/incident/{INC_2}"),
            "Incident not found.",
        ),
        (
            format!("/who-was-told/incident/{ALERT_1}"),
            "Incident not found.",
        ),
        (
            "/who-was-told/alert/e2222222-2222-4222-8222-222222222222".to_string(),
            "Alert not found.",
        ),
        (format!("/who-was-told/alert/{INC_1}"), "Alert not found."),
    ] {
        assert_refused(&w.get(&uri, &member).await?, StatusCode::NOT_FOUND, message);
    }

    let uri = format!("/who-was-told/incident/{INC_1}");
    let (status, body) = w.get(&uri, &member).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["recordKind"], "Incident");
    assert_eq!(body["recordId"], INC_1);
    assert!(body["checkedAt"].is_string());
    assert!(body["people"].is_array());
    assert!(body["notPaged"].is_array());
    assert!(body["runs"].is_array());
    Ok(())
}

/// `parseLogsRequest` and `parseRecordsRequest` read `before` and `windowEnd` as dates (text,
/// none when empty) and `kinds` as a list; the logs are those before `before`, the records
/// those at or before `windowEnd`.
async fn ai_activity_reads_its_dates_and_kinds() -> TestResult {
    const AI_1: &str = "c1000000-0000-4000-8000-000000000001";
    const AI_2: &str = "c1000000-0000-4000-8000-000000000002";
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let about = ("triggeredByIncidentId", INC_1);
    let an_hour_ago = t0() - chrono::Duration::hours(1);
    let is_kept = keep_ai_runs(&[
        (AI_1, "Investigation", about, t0()),
        (AI_2, "Investigation", about, an_hour_ago),
    ])
    .await?;
    let owner = w.owner()?;
    let logs = "/ai-activity/incident/logs";
    let records = "/ai-activity/outcomes/records";
    let ask = |extra: (&str, Value)| {
        let mut body = json!({ "part": "rootCauses", "outcome": "confirmed" });
        body[extra.0] = extra.1;
        body
    };

    for before in [
        json!("yesterday"),
        json!(5),
        json!(["2026-01-01T00:00:00Z"]),
    ] {
        let answer = w.post(logs, &owner, json!({ "before": before })).await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "before must be an ISO date.",
        );
        let answer = w.post(records, &owner, ask(("windowEnd", before))).await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            "The windowEnd field must be an ISO date.",
        );
    }
    let answer = w
        .post(logs, &owner, json!({ "kinds": "Investigation" }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "kinds must be a list of: Investigation, Fix, FixTask, Command.",
    );
    if !is_kept {
        return Ok(());
    }

    let at_t0 = t0().to_rfc3339();
    let (_, body) = w
        .post(logs, &owner, json!({ "before": at_t0, "kinds": null }))
        .await?;
    assert_eq!(ids_of(&body["entries"]), vec![AI_2]);
    let (_, body) = w.post(logs, &owner, json!({ "before": "" })).await?;
    assert_eq!(ids_of(&body["entries"]).len(), 2);
    let an_hour_ago = json!(an_hour_ago.to_rfc3339());
    let (_, body) = w
        .post(records, &owner, ask(("windowEnd", an_hour_ago)))
        .await?;
    assert_eq!(ids_of(&body["records"]), vec![AI_2]);
    let (_, body) = w
        .post(records, &owner, ask(("windowEnd", json!(""))))
        .await?;
    assert_eq!(ids_of(&body["records"]).len(), 2);
    Ok(())
}

// ============================================================================
// `POST /affected-resources/search`
// ============================================================================

fn resource(id: &str, kind: &str, name: &str) -> AffectedResourceEntry {
    AffectedResourceEntry {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        kind: kind.to_string(),
        name: name.to_string(),
        subtitle: None,
    }
}

/// `AffectedResourceSearch` reads each kind with the caller's props: readable kinds are returned
/// under `kinds` / `counts` in request order, unreadable kinds go into `unreadableKinds`, and
/// unknown kinds are refused with 400 BadData (#14084).
async fn affected_resources_list_only_kinds_the_caller_may_read() -> TestResult {
    let w = World::new().await?;
    let kinds = [
        "Monitor",
        "Host",
        "NetworkDevice",
        "KubernetesCluster",
        "DockerHost",
        "PodmanHost",
        "ProxmoxCluster",
        "OpenStackCloud",
        "VMwareVCenter",
        "XcpNgPool",
        "CephCluster",
        "StorageArray",
        "DockerSwarmCluster",
        "IoTFleet",
        "DatabaseServer",
        "CloudResource",
        "NetworkSite",
        "Service",
    ];
    for (n, kind) in kinds.iter().enumerate() {
        w.store
            .upsert_affected_resource(resource(
                &format!("a0000000-0000-4000-8000-0000000000{n:02}"),
                kind,
                "Checkout",
            ))
            .await?;
    }

    // Unknown kind is rejected with 400 BadData naming valid kinds.
    let (bad_status, bad_body) = w
        .post(
            "/affected-resources/search",
            &w.owner()?,
            json!({ "search": "Checkout", "kinds": ["Printer"] }),
        )
        .await?;
    assert_eq!(bad_status, StatusCode::BAD_REQUEST, "{bad_body}");

    let all_kinds = json!({
        "search": "Checkout",
        "kinds": kinds,
    });
    let (status, body) = w
        .post("/affected-resources/search", &w.owner()?, all_kinds.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"].as_array().map(Vec::len), Some(18));
    assert_eq!(body["unreadableKinds"], json!([]));

    let reader = w.sign_in(
        MEMBER,
        &["ProjectUser", "ReadHost", "ReadService", "MonitorViewer"],
    )?;
    let (status, body) = w
        .post(
            "/affected-resources/search",
            &reader,
            json!({
                "search": "Checkout",
                "kinds": ["Host", "NetworkDevice", "Service"],
                "countKinds": ["Monitor", "DockerHost"],
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed_kinds: Vec<&str> = body["kinds"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v["kind"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(listed_kinds, vec!["Host", "Service"]);
    assert_eq!(body["counts"], json!([{ "kind": "Monitor", "count": 1 }]));
    assert_eq!(
        body["unreadableKinds"],
        json!(["NetworkDevice", "DockerHost"])
    );
    Ok(())
}

/// The odd cases of the active incidents, as Node reads them: a project listed twice is read
/// once, a private incident the caller may not see is not counted, and a page offset that is
/// no number is none.
async fn active_incidents_read_the_odd_cases_as_node_does() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    for (id, privacy) in [
        (INC_1, PrivacyScope::default()),
        (INC_2, private_to(&[OWNER], &[])),
    ] {
        let mut open = incident(id);
        open.current_incident_state_id = created.clone();
        open.privacy = privacy;
        w.store.upsert_incident(open).await?;
    }
    let across = w
        .sign_in_to(MEMBER, PROJ, allow(&["ProjectUser", "IncidentViewer"]), &[])?
        .multi_tenant();
    w.auth.set_user_global_permissions(
        MEMBER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string(), PROJ.to_uppercase()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let (status, body) = w
        .post("/incident/active/get-list?skip=none", &across, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 1);
    assert_eq!(body["data"][0]["_id"], INC_1);

    Ok(())
}

/// A kind's resources come by name.
async fn a_kind_s_affected_resources_come_by_name() -> TestResult {
    let w = World::new().await?;
    for (id, name) in [
        ("a0000000-0000-4000-8000-000000000001", "Web"),
        ("a0000000-0000-4000-8000-000000000002", "Api"),
    ] {
        w.store
            .upsert_affected_resource(resource(id, "Host", name))
            .await?;
    }
    let (status, body) = w
        .post(
            "/affected-resources/search",
            &w.owner()?,
            json!({ "kinds": ["Host"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kinds"][0]["kind"], "Host");
    assert_eq!(body["kinds"][0]["count"], 2);
    assert_eq!(body["kinds"][0]["matches"][0]["name"], "Api");
    assert_eq!(body["kinds"][0]["matches"][1]["name"], "Web");
    Ok(())
}

/// `GET /who-was-told/incident/:id` joins on-call execution logs, execution timelines and
/// notification logs into the full `WhoWasToldResult` contract expected by Dashboard's
/// `WhoWasToldApi.ts` (#14082). Over PostgreSQL alone: what the caller may read of the runs is
/// asked there.
async fn who_was_told_joins_on_call_execution_logs_into_dashboard_contract() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let pol_id = "61000000-0000-4000-8000-000000000001";
    let rule_id = "62000000-0000-4000-8000-000000000001";
    let run_id = "63000000-0000-4000-8000-000000000001";
    let step_id = "64000000-0000-4000-8000-000000000001";

    w.oncall
        .upsert_policy(OnCallPolicyRecord {
            id: pol_id.to_string(),
            project_id: PROJ.to_string(),
            name: "Primary SRE".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.oncall
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule_id.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: pol_id.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 15,
            user_ids: vec![MEMBER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    w.oncall
        .upsert_execution_log(ExecutionLogRecord {
            id: run_id.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: pol_id.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "Checkout outage".to_string(),
            status: OnCallDutyPolicyStatus::Executing,
            status_message: "Paging Level 1".to_string(),
            last_executed_escalation_rule_order: 1,
            last_executed_escalation_rule_id: Some(rule_id.to_string()),
            last_escalation_rule_executed_at: Some(t0()),
            execute_next_escalation_rule_in_minutes: 15,
            executed_policy_repeats: 0,
            user_notification_event_count: 1,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: t0(),
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: false,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
        })
        .await?;
    w.oncall
        .add_execution_log_timeline(ExecutionLogTimelineRecord {
            id: step_id.to_string(),
            project_id: PROJ.to_string(),
            execution_log_id: run_id.to_string(),
            on_call_duty_policy_id: pol_id.to_string(),
            escalation_rule_id: Some(rule_id.to_string()),
            escalation_rule_order: Some(1),
            alerted_user_id: Some(MEMBER.to_string()),
            team_id: None,
            schedule_id: None,
            is_next_in_rotation: false,
            overrided_by_user_id: None,
            status: "Notification Sent".to_string(),
            status_message: "Paged primary responder".to_string(),
            is_skipped: false,
            created_at: t0(),
        })
        .await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" SET "notificationChannels" = '["Push"]'
           WHERE "_id" = '{step_id}';
           INSERT INTO "WorkspaceNotificationLog" ("version", "projectId", "incidentId",
               "workspaceType", "actionType", "channelName", "status")
           VALUES (1, '{PROJ}', '{INC_1}', 'Slack', 'SendMessage', '#incidents', 'Success');"#
    )))
    .execute(&ou_domain_incidents::testing::pool().ok_or("no database")?)
    .await?;
    let (status, body) = w
        .get(&format!("/who-was-told/incident/{INC_1}"), &w.owner()?)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recordKind"], "Incident");
    assert_eq!(body["recordId"], INC_1);
    assert_eq!(body["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["runs"][0]["policyName"], "Primary SRE");
    assert_eq!(body["people"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["people"][0]["userId"], MEMBER);
    assert_eq!(body["people"][0]["status"], "Told");
    assert_eq!(body["people"][0]["pages"][0]["channels"], json!(["Push"]));
    assert_eq!(body["people"][0]["pages"][0]["levelOrder"], 1);
    assert_eq!(body["people"][0]["pages"][0]["levelName"], "Level 1");
    assert_eq!(body["channels"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["channels"][0]["channel"], "Slack");
    assert_eq!(body["channels"][0]["name"], "#incidents");
    assert_eq!(body["hiddenNotificationCount"], 0);
    assert_eq!(body["hiddenRunCount"], 0);

    // Caller with IncidentViewer only (no ReadWorkspaceNotificationLog, no OnCallViewer):
    // notification and run are hidden and counted instead of exposed.
    let limited = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let (status, body) = w
        .get(&format!("/who-was-told/incident/{INC_1}"), &limited)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["people"], json!([]));
    assert_eq!(body["channels"], json!([]));
    assert_eq!(body["runs"], json!([]));
    assert_eq!(body["hiddenNotificationCount"], 1);
    assert_eq!(body["hiddenRunCount"], 1);
    Ok(())
}

const SEARCH: &str = "/affected-resources/search";
/// A team beside `TEAM_1`.
const TEAM_2: &str = "e6666666-6666-4666-8666-666666666666";
const PRODUCTION: &str = "1a000000-0000-4000-8000-000000000001";
const STAGING: &str = "1a000000-0000-4000-8000-000000000002";

/// The database the test runs over.
fn database(w: &World) -> Result<&sqlx::PgPool, Box<dyn Error>> {
    Ok(w.store
        .pg_pool()
        .ok_or("the search is tested over PostgreSQL")?)
}

/// Adds a resource of `kind` for each of `names`, and answers their IDs in that order.
async fn add_resources(
    w: &World,
    kind: &str,
    names: &[&str],
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut ids = Vec::new();
    for name in names {
        let id = uuid::Uuid::new_v4().to_string();
        w.store
            .upsert_affected_resource(resource(&id, kind, name))
            .await?;
        ids.push(id);
    }
    Ok(ids)
}

/// Adds the hosts `web-production`, `web-staging`, each with its label, and `web-unlabelled`.
async fn add_labelled_hosts(w: &World) -> TestResult {
    let pool = database(w)?;
    let hosts = ["web-production", "web-staging", "web-unlabelled"];
    let ids = add_resources(w, "Host", &hosts).await?;
    for (label, name, host) in [
        (PRODUCTION, "Production", &ids[0]),
        (STAGING, "Staging", &ids[1]),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ($1::uuid, $2::uuid, $3, lower($3), '#16a34a', 1)"#,
        )
        .bind(label)
        .bind(PROJ)
        .bind(name)
        .execute(pool)
        .await?;
        sqlx::query(r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ($1::uuid, $2::uuid)"#)
            .bind(host)
            .bind(label)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// What the picker offers `who` for `body`: the count and the names of its first kind.
async fn offered(
    w: &World,
    who: &Caller,
    body: Value,
) -> Result<(u64, Vec<String>), Box<dyn Error>> {
    let (status, answer) = w.post(SEARCH, who, body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let first = &answer["kinds"][0];
    let count = first["count"].as_u64().ok_or("no kind was read")?;
    let matches = first["matches"].as_array().into_iter().flatten();
    let names = matches.filter_map(|found| Some(found["name"].as_str()?.to_string()));
    Ok((count, names.collect()))
}

/// A permission limited to a label offers the resources that carry it, and counts no other.
async fn a_permission_limited_to_a_label_offers_what_carries_it() -> TestResult {
    let w = World::new().await?;
    add_labelled_hosts(&w).await?;
    let limited = w.sign_in_to(
        LIMITED,
        PROJ,
        vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow("ReadHost").with_labels([PRODUCTION]),
        ],
        &[],
    )?;
    let hosts = json!({ "search": "web", "kinds": ["Host"] });
    assert_eq!(
        offered(&w, &limited, hosts.clone()).await?,
        (1, vec!["web-production".to_string()])
    );
    let (status, counted) = w
        .post(
            SEARCH,
            &limited,
            json!({ "kinds": ["Service"], "countKinds": ["Host"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{counted}");
    assert_eq!(counted["counts"], json!([{ "kind": "Host", "count": 1 }]));
    assert_eq!(counted["unreadableKinds"], json!(["Service"]));
    assert_eq!(offered(&w, &w.owner()?, hosts).await?.0, 3);
    Ok(())
}

/// A block with a label takes away the resources that carry it, of those a permission reaches.
async fn a_block_with_a_label_takes_away_what_carries_it() -> TestResult {
    let w = World::new().await?;
    add_labelled_hosts(&w).await?;
    let blocked = w.sign_in_to(
        LIMITED,
        PROJ,
        vec![
            UserPermission::allow("ProjectUser"),
            UserPermission::allow("ReadHost"),
            UserPermission::block("ReadHost").with_labels([STAGING]),
        ],
        &[],
    )?;
    assert_eq!(
        offered(&w, &blocked, json!({ "search": "web", "kinds": ["Host"] })).await?,
        (
            2,
            vec!["web-production".to_string(), "web-unlabelled".to_string()]
        )
    );
    Ok(())
}

/// A permission limited to Owned offers what the team it was given to owns, and what the person
/// owns, not what another of their teams owns.
async fn an_owned_permission_offers_what_the_team_it_was_given_to_owns() -> TestResult {
    let w = World::new().await?;
    let pool = database(&w)?;
    let services = ["pay-api", "pay-ledger", "pay-reports", "pay-worker"];
    let ids = add_resources(&w, "Service", &services).await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug")
           VALUES ($1::uuid, 1, 'member@example.com', 'member')"#,
    )
    .bind(MEMBER)
    .execute(pool)
    .await?;
    for (team, service) in [(TEAM_1, &ids[0]), (TEAM_2, &ids[2])] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#,
        )
        .bind(team)
        .bind(PROJ)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceOwnerTeam" ("version", "projectId", "teamId", "serviceId")
               VALUES (1, $1::uuid, $2::uuid, $3::uuid)"#,
        )
        .bind(PROJ)
        .bind(team)
        .bind(service)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ServiceOwnerUser" ("version", "projectId", "userId", "serviceId")
           VALUES (1, $1::uuid, $2::uuid, $3::uuid)"#,
    )
    .bind(PROJ)
    .bind(MEMBER)
    .bind(&ids[3])
    .execute(pool)
    .await?;

    let owned = UserPermission::allow("ReadService")
        .with_scope(PermissionScope::Owned)
        .with_team(TEAM_1, Some("Payments"));
    let member = w.sign_in_to(
        MEMBER,
        PROJ,
        vec![UserPermission::allow("ProjectUser"), owned],
        &[TEAM_1, TEAM_2],
    )?;
    assert_eq!(
        offered(
            &w,
            &member,
            json!({ "search": "pay", "kinds": ["Service"] })
        )
        .await?,
        (2, vec!["pay-api".to_string(), "pay-worker".to_string()])
    );
    Ok(())
}

/// A text is looked for in each of a kind's search fields, as it was typed, and a network device
/// is told with its hostname.
async fn a_text_is_found_in_every_search_field_as_typed() -> TestResult {
    let w = World::new().await?;
    let pool = database(&w)?;
    let hosts = ["cache-100%", "cache-1000", "database"];
    let ids = add_resources(&w, "Host", &hosts).await?;
    sqlx::query(r#"UPDATE "Host" SET "hostIpAddresses" = '10.20.30.40' WHERE "_id" = $1::uuid"#)
        .bind(&ids[2])
        .execute(pool)
        .await?;
    let owner = w.owner()?;
    for (typed, found) in [("100%", "cache-100%"), ("10.20.30", "database")] {
        assert_eq!(
            offered(&w, &owner, json!({ "search": typed, "kinds": ["Host"] })).await?,
            (1, vec![found.to_string()]),
            "{typed}"
        );
    }

    let mut switch = resource(MON_1, "NetworkDevice", "core-edge");
    switch.subtitle = Some("edge-01.us-east.example.com".to_string());
    w.store.upsert_affected_resource(switch).await?;
    add_resources(&w, "NetworkDevice", &["us-east-02"]).await?;
    let (status, answer) = w
        .post(
            SEARCH,
            &owner,
            json!({ "search": "US-East", "kinds": ["NetworkDevice"], "limitPerKind": "5" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let matches = &answer["kinds"][0]["matches"];
    assert_eq!(matches[0]["name"], "us-east-02", "{answer}");
    // Its hostname is its name, so there is nothing to tell beside it.
    assert_eq!(matches[0].get("detail"), None, "{answer}");
    assert_eq!(matches[1]["name"], "core-edge", "{answer}");
    assert_eq!(matches[1]["detail"], "edge-01.us-east.example.com");
    Ok(())
}

/// A name is found by the words of it that are typed, in any order, each in whichever of the
/// kind's search fields holds it: a name's parts tell two of them apart (#14304).
async fn a_text_is_found_by_its_words_in_any_order() -> TestResult {
    let w = World::new().await?;
    let pool = database(&w)?;
    let [primary, secondary] = ["Alpha - Team X - Primary", "Alpha - Team X - Secondary"];
    let ids = add_resources(&w, "Host", &[primary, secondary, "Beta - Primary"]).await?;
    sqlx::query(r#"UPDATE "Host" SET "hostIpAddresses" = '10.20.30.40' WHERE "_id" = $1::uuid"#)
        .bind(&ids[1])
        .execute(pool)
        .await?;
    let owner = w.owner()?;
    for (typed, found) in [
        ("alpha primary", vec![primary]),
        ("PRIMARY  alpha", vec![primary]),
        // A dash of the name, typed or not, is no word of it.
        ("alpha primary -", vec![primary]),
        ("team alpha", vec![primary, secondary]),
        ("10.20 alpha", vec![secondary]),
        ("alpha beta", vec![]),
        // Nothing else is typed.
        ("-", vec![primary, secondary, "Beta - Primary"]),
    ] {
        let (count, names) =
            offered(&w, &owner, json!({ "search": typed, "kinds": ["Host"] })).await?;
        assert_eq!(names, found, "{typed}");
        assert_eq!(count, u64::try_from(found.len())?, "{typed}");
    }
    // A text of more words than are looked for is still answered.
    let many = "alpha ".repeat(30);
    let (count, _) = offered(&w, &owner, json!({ "search": many, "kinds": ["Host"] })).await?;
    assert_eq!(count, 2);
    Ok(())
}

/// How many rows the statements in `log` returned, as sqlx tells of each.
fn rows_read(log: &ou_testkit::CapturedLog) -> usize {
    let lines = log.lines();
    let returned = lines.iter().filter_map(|line| {
        let (_, told) = line.split_once(" rows_returned=")?;
        told.split(' ').next()?.parse::<usize>().ok()
    });
    returned.sum()
}

/// A search in a project of some thousand resources reads the ones it offers and how many there
/// are, not the project. The one that is called what was typed leads, however many others match.
async fn a_search_reads_what_it_offers_and_not_the_whole_project() -> TestResult {
    let w = World::new().await?;
    let pool = database(&w)?;
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "version")
           SELECT gen_random_uuid(), $1::uuid, 'access-sw-' || n, 'access-sw-' || n,
               'access-sw-' || n, 1
           FROM generate_series(1001, 4000) n"#,
    )
    .bind(PROJ)
    .execute(pool)
    .await?;
    add_resources(&w, "Host", &["sw", "sw-lab"]).await?;
    let owner = w.owner()?;

    let log = ou_testkit::CapturedLog::default();
    let listening = log.listen();
    let (count, names) = offered(&w, &owner, json!({ "search": "sw", "kinds": ["Host"] })).await?;
    drop(listening);

    assert_eq!(count, 3_002);
    assert_eq!(names.len(), 15);
    assert_eq!(names[..3], ["sw", "sw-lab", "access-sw-1001"]);
    // The count, the first 15 by name, and the two whose name starts with the text.
    let read = rows_read(&log);
    assert!((18..=31).contains(&read), "the search read {read} rows");
    Ok(())
}

/// A kind that cannot be read is left out, so that the person still finds the others; when it is
/// the only one asked for, the search says that it failed.
async fn a_kind_that_cannot_be_read_does_not_hide_the_others() -> TestResult {
    let w = World::new().await?;
    let pool = database(&w)?;
    add_resources(&w, "Host", &["web"]).await?;
    sqlx::query(r#"ALTER TABLE "Service" RENAME TO "ServiceElsewhere""#)
        .execute(pool)
        .await?;
    let owner = w.owner()?;
    let (status, answer) = w
        .post(SEARCH, &owner, json!({ "kinds": ["Service", "Host"] }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["kinds"].as_array().map(Vec::len), Some(1));
    assert_eq!(answer["kinds"][0]["kind"], "Host");
    assert_eq!(answer["unreadableKinds"], json!([]));

    let (status, answer) = w
        .post(SEARCH, &owner, json!({ "kinds": ["Service"] }))
        .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    Ok(())
}

/// Runs tests over Node's tables only: the search for affected resources reads the records
/// themselves, with the permissions of who searches.
macro_rules! postgres_tests {
    ($($name:ident),+ $(,)?) => {$(
        mod $name {
            #[tokio::test]
            async fn postgres() -> ou_domain_incidents::testing::TwinResult {
                ou_domain_incidents::testing::postgres(super::$name()).await
            }
        }
    )+};
}

postgres_tests!(
    a_block_with_a_label_takes_away_what_carries_it,
    a_kind_s_affected_resources_come_by_name,
    a_kind_that_cannot_be_read_does_not_hide_the_others,
    a_permission_limited_to_a_label_offers_what_carries_it,
    a_search_reads_what_it_offers_and_not_the_whole_project,
    a_text_is_found_by_its_words_in_any_order,
    a_text_is_found_in_every_search_field_as_typed,
    affected_resources_list_only_kinds_the_caller_may_read,
    an_owned_permission_offers_what_the_team_it_was_given_to_owns,
);

ou_domain_incidents::twin_tests!(
    who_is_told_reads_the_monitor_as_the_caller,
    who_is_told_for_a_group_lists_the_monitors_the_caller_may_read,
    who_is_told_drafts_take_what_reading_or_creating_the_monitor_takes,
    action_item_routes_wait_while_incidents_is_off,
    action_item_routes_read_ids_as_node_does,
    video_calls_are_read_as_the_caller_reads_them,
    parts_of_a_record_that_is_gone_are_not_found,
    accepting_a_root_cause_for_an_incident_that_is_gone_finds_no_incident,
    call_transcripts_and_reviews_follow_what_the_call_has,
    active_incidents_read_the_odd_cases_as_node_does,
    ai_activity_reads_its_dates_and_kinds,
);

mod who_was_told_joins_on_call_execution_logs_into_dashboard_contract {
    use ou_domain_incidents::testing::{postgres, TwinResult};

    #[tokio::test]
    async fn over_postgres() -> TwinResult {
        postgres(super::who_was_told_joins_on_call_execution_logs_into_dashboard_contract()).await
    }
}
