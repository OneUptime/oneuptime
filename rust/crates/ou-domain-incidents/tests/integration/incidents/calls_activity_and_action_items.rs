use super::*;

// ============================================================================
// `IncidentVideoCallAPI`
// ============================================================================

const WORK_ON_CALLS_REFUSAL: &str = "You do not have permission to work on this incident's calls. Ask for the Incident Member role, or the Create Incident Video Call permission.";

/// Adding, reading from the provider, removing, reading again and dismissing are work on
/// the incident's calls (`IncidentVideoCallAPI.assertCanWorkOnCalls`): a read-only
/// credential and a caller who may not start the incident's calls are refused before
/// the call is read, and the call is read before the transcript text is.
async fn video_call_work_takes_the_permission_to_start_calls() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let viewer = w.sign_in(LIMITED, &["IncidentViewer"])?;
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    let work = [
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/transcript"),
            json!({ "text": "Alice: it is the pool." }),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/transcript/from-provider"),
            json!({}),
        ),
        (
            Method::DELETE,
            format!("/incident-video-call/{CALL_1}/transcript"),
            json!({}),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/call-summary"),
            json!({}),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            json!({ "decision": "Dismissed" }),
        ),
        (
            Method::POST,
            format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            json!({ "decision": "Suggested" }),
        ),
    ];
    for (method, uri, body) in &work {
        let answer = w
            .call(method.clone(), uri, &viewer, Some(body.clone()))
            .await?;
        assert_refused(
            &answer,
            StatusCode::UNPROCESSABLE_ENTITY,
            WORK_ON_CALLS_REFUSAL,
        );
        let answer = w
            .call(method.clone(), uri, &read_only, Some(body.clone()))
            .await?;
        assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    }

    let caller = w.sign_in(
        MEMBER,
        &[
            "ReadProjectIncident",
            "CreateIncidentVideoCall",
            "ReadIncidentVideoCall",
        ],
    )?;
    let answer = w
        .post(
            "/incident-video-call/not-a-call/transcript",
            &caller,
            json!({}),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "A valid video call ID is required.",
    );
    let (status, body) = w
        .post(
            &format!("/incident-video-call/{CALL_1}/root-cause-suggestion"),
            &caller,
            json!({ "decision": "Dismissed" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "rootCauseSuggestionStatus": "Dismissed" }));
    Ok(())
}

/// Accepting a call's root cause edits the incident (`reviewRootCauseSuggestion`): the
/// text is checked first ("Write the root cause to save.", at most 50,000 JavaScript
/// characters as sent), then `IncidentService.updateOneById` refuses a caller who may not
/// update incidents; anyone who may (an Incident Member included) saves it.
async fn accepting_a_call_root_cause_takes_the_permission_to_update_incidents() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .upsert_video_call(suggesting_call(CALL_1, INC_1))
        .await?;
    let uri = format!("/incident-video-call/{CALL_1}/root-cause-suggestion");
    let call_reader = w.sign_in(LIMITED, &["ReadProjectIncident", "ReadIncidentVideoCall"])?;

    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": "   " }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "Write the root cause to save.",
    );
    let too_long = "The root cause is too long: it can be up to 50,000 characters.";
    let padded = format!("{}  ", "a".repeat(49_999));
    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": padded }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, too_long);
    let emoji = "\u{1F600}".repeat(25_001);
    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": emoji }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, too_long);
    let answer = w
        .post(
            &uri,
            &call_reader,
            json!({ "decision": "Accepted", "rootCause": "Pool" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("update", "incidents", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Edit Incident"));
    let read_only = w.api_key(KEY_1, &["ProjectOwner"], true)?;
    let answer = w
        .post(
            &uri,
            &read_only,
            json!({ "decision": "Accepted", "rootCause": "Pool" }),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY);

    let incident_member = w.sign_in(MEMBER, &["IncidentMember"])?;
    let (status, body) = w
        .post(
            &uri,
            &incident_member,
            json!({ "decision": "Accepted", "rootCause": "  Database pool exhaustion  " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "rootCauseSuggestionStatus": "Accepted" }));
    let saved = w.store.get_incident(INC_1).await?.ok_or("incident")?;
    assert_eq!(
        saved.root_cause.as_deref(),
        Some("Database pool exhaustion")
    );
    let call = w.store.get_video_call(CALL_1).await?.ok_or("call")?;
    assert_eq!(
        call.root_cause_suggestion_status,
        Some(RootCauseSuggestionStatus::Accepted)
    );
    assert_eq!(
        call.root_cause_suggestion_reviewed_by_user_id.as_deref(),
        Some(MEMBER)
    );
    assert_eq!(call.root_cause_suggestion_reviewed_at, Some(t0()));
    Ok(())
}

// ============================================================================
// `WhoWasToldAPI`
// ============================================================================

/// `WhoWasToldService` reads the incident (alert) with the caller's props: a member who may
/// not read the table is refused as the database layer refuses a read.
async fn who_was_told_takes_the_permission_to_read_the_record() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;

    let uri = format!("/who-was-told/incident/{INC_1}");
    assert_refused(
        &w.get(&uri, &alert_viewer).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        READ_INCIDENTS_REFUSAL,
    );
    assert_eq!(w.get(&uri, &incident_viewer).await?.0, StatusCode::OK);

    let uri = format!("/who-was-told/alert/{ALERT_1}");
    assert_refused(&w.get(&uri, &incident_viewer).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", "alerts", "Project Owner, Project Admin, Project Member, Viewer, Alert Admin, Alert Member, Alert Viewer, Read Alert"));
    assert_eq!(w.get(&uri, &alert_viewer).await?.0, StatusCode::OK);
    Ok(())
}

// ============================================================================
// `IncidentAlertAiActivityAPI`
// ============================================================================

/// `parseLogsRequest` and `parseRecordsRequest` check a request against Node's lists:
/// the log kinds (`INCIDENT_ALERT_AI_LOG_KINDS`), the parts and each part's outcomes
/// (`AI_OUTCOMES_PARTS`, `AI_OUTCOMES_PART_OUTCOMES`), and `skip` as a JavaScript whole
/// number from 0 to `AI_OUTCOMES_SCAN_LIMIT` (5000).
async fn ai_activity_requests_name_kinds_parts_and_outcomes_as_node_does() -> TestResult {
    const AI_1: &str = "c1000000-0000-4000-8000-000000000001";
    const AI_2: &str = "c1000000-0000-4000-8000-000000000002";
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store
        .add_ai_activity_log(ai_log(
            AI_1,
            ("incident", INC_1),
            "Investigation",
            "confirmed",
            t0(),
        ))
        .await?;
    w.store
        .add_ai_activity_log(ai_log(
            AI_2,
            ("incident", INC_1),
            "FixTask",
            "verified",
            t0() - chrono::Duration::hours(1),
        ))
        .await?;
    let owner = w.owner()?;

    let answer = w
        .post(
            "/ai-activity/incident/logs",
            &owner,
            json!({ "kinds": ["investigation"] }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "kinds must be a list of: Investigation, Fix, FixTask, Command.",
    );
    let (status, body) = w
        .post(
            "/ai-activity/incident/logs",
            &owner,
            json!({ "kinds": ["FixTask", "Command"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of(&body["entries"]), vec![AI_2]);
    assert_eq!(body["hiddenKinds"], json!([]));
    assert_eq!(body["nextBefore"], Value::Null);

    let uri = "/ai-activity/outcomes/records";
    let answer = w
        .post(
            uri,
            &owner,
            json!({ "part": "investigations", "outcome": "confirmed" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "The part must be one of: pages, remediationFixes, pullRequestFixes, rootCauses, dataSecurityAnalyses, dataSecurityChanges, dataSecurityProposals, issueVerdicts, leaks.");
    for (part, outcome) in [
        ("rootCauses", "confirmedRootCause"),
        ("pages", "confirmed"),
        ("leaks", ""),
    ] {
        let answer = w
            .post(uri, &owner, json!({ "part": part, "outcome": outcome }))
            .await?;
        assert_refused(
            &answer,
            StatusCode::BAD_REQUEST,
            &format!("The outcome must be one of the outcomes of {part}, as the page counts them."),
        );
    }
    // The Data Security parts are read from Node's tables through the app's database service:
    // `tests/ai_outcomes_pg.rs` asks them.
    for (part, outcome) in [
        ("pages", "holding"),
        ("remediationFixes", "skipped"),
        ("pullRequestFixes", "awaitingDeploy"),
        ("rootCauses", "wrong"),
    ] {
        let (status, body) = w
            .post(uri, &owner, json!({ "part": part, "outcome": outcome }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{part}");
        assert_eq!(
            body,
            json!({ "part": part, "outcome": outcome, "total": 0, "records": [], "nextSkip": null })
        );
    }

    let not_a_skip = "The skip field must be a whole number from 0 to 5000.";
    for skip in [json!(5001), json!(2.5), json!(-1), json!("1")] {
        let answer = w
            .post(
                uri,
                &owner,
                json!({ "part": "rootCauses", "outcome": "confirmed", "skip": skip }),
            )
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, not_a_skip);
    }
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "part": "rootCauses", "outcome": "confirmed", "skip": 0.0 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of(&body["records"]), vec![AI_1]);
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "part": "rootCauses", "outcome": "confirmed", "skip": 5000 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["records"], json!([]));
    Ok(())
}

/// Node's AI readers read with the caller's props: the logs and insights of incidents
/// (alerts) take a permission to read them (`IncidentAlertAiLogsReader.assertCanReadSubjects`),
/// and every entry, count and record is about an incident or alert the caller may read.
async fn ai_activity_follows_the_callers_read_access() -> TestResult {
    const AI_1: &str = "c1000000-0000-4000-8000-000000000001";
    const AI_2: &str = "c1000000-0000-4000-8000-000000000002";
    const AI_3: &str = "c1000000-0000-4000-8000-000000000003";
    const AI_4: &str = "c1000000-0000-4000-8000-000000000004";
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    let hours = chrono::Duration::hours;
    for (id, subject, created_at) in [
        (AI_1, ("incident", INC_1), t0()),
        (AI_2, ("incident", INC_2), t0() - hours(1)),
        (AI_3, ("alert", ALERT_1), t0() - hours(2)),
        (
            AI_4,
            ("incident", "d9999999-9999-4999-8999-999999999999"),
            t0() - hours(3),
        ),
    ] {
        w.store
            .add_ai_activity_log(ai_log(
                id,
                subject,
                "Investigation",
                "confirmed",
                created_at,
            ))
            .await?;
    }
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    let incident_viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    let read_alerts = refusal("read", "alerts", "Project Owner, Project Admin, Project Member, Viewer, Alert Admin, Alert Member, Alert Viewer, Read Alert");

    for uri in [
        "/ai-activity/incident/logs",
        "/ai-activity/incident/insights",
    ] {
        assert_refused(
            &w.post(uri, &alert_viewer, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
    }
    for uri in ["/ai-activity/alert/logs", "/ai-activity/alert/insights"] {
        assert_refused(
            &w.post(uri, &incident_viewer, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            &read_alerts,
        );
    }

    let records = json!({ "part": "rootCauses", "outcome": "confirmed" });
    let (_, logs) = w
        .post("/ai-activity/incident/logs", &incident_viewer, json!({}))
        .await?;
    assert_eq!(ids_of(&logs["entries"]), vec![AI_1]);
    assert_eq!(logs["hiddenKinds"], json!(["Fix", "Command"]));
    let (_, insights) = w
        .post(
            "/ai-activity/incident/insights",
            &incident_viewer,
            json!({}),
        )
        .await?;
    assert_eq!(insights["totals"]["investigations"], 1);
    assert_eq!(insights["fixesHidden"], true);
    let (_, outcomes) = w
        .post("/ai-activity/outcomes", &incident_viewer, json!({}))
        .await?;
    assert_eq!(outcomes["rootCauses"]["confirmed"], 1);
    assert_eq!(outcomes["models"], Value::Null);
    assert_eq!(outcomes["remediationFixes"], Value::Null);
    let (_, listed) = w
        .post(
            "/ai-activity/outcomes/records",
            &incident_viewer,
            records.clone(),
        )
        .await?;
    assert_eq!(ids_of(&listed["records"]), vec![AI_1]);
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["nextSkip"], Value::Null);

    let (_, logs) = w
        .post("/ai-activity/alert/logs", &alert_viewer, json!({}))
        .await?;
    assert_eq!(ids_of(&logs["entries"]), vec![AI_3]);
    let (_, listed) = w
        .post(
            "/ai-activity/outcomes/records",
            &alert_viewer,
            records.clone(),
        )
        .await?;
    assert_eq!(ids_of(&listed["records"]), vec![AI_3]);

    let owner = w.owner()?;
    let (_, logs) = w
        .post("/ai-activity/incident/logs", &owner, json!({}))
        .await?;
    assert_eq!(ids_of(&logs["entries"]), vec![AI_1, AI_2]);
    assert_eq!(logs["hiddenKinds"], json!([]));
    let (_, listed) = w
        .post("/ai-activity/outcomes/records", &owner, records)
        .await?;
    assert_eq!(ids_of(&listed["records"]), vec![AI_1, AI_2, AI_3]);
    assert_eq!(listed["total"], 3);
    let (_, outcomes) = w.post("/ai-activity/outcomes", &owner, json!({})).await?;
    assert_eq!(outcomes["rootCauses"]["confirmed"], 3);
    assert_eq!(outcomes["rootCauses"]["completed"], 3);
    assert_eq!(
        outcomes["models"]["rootCauses"],
        json!([{ "modelName": "gpt-4o", "value": 3, "total": 3 }])
    );
    assert_eq!(outcomes["weeks"].as_array().map(Vec::len), Some(12));
    Ok(())
}

// ============================================================================
// `IncidentPostmortemActionItemAPI`
// ============================================================================

/// `trackFromPostmortemNote`: a person tracks them (`CommonAPI.assertAuthenticatedUser`);
/// the incident is read with their props (the database layer's refusal, then "The incident
/// was not found, or you cannot read it. ..."); each new item is created with their props,
/// a checked one as done.
async fn tracking_postmortem_action_items_reads_and_creates_as_the_caller() -> TestResult {
    let w = World::new().await?;
    let mut inc = incident(INC_1);
    inc.postmortem_note = "## Action items\n- [ ] Add alerts\n  - [ ] Nested detail ignored\n* [ ] Add a runbook\n- [x] Rotate keys\n* [X] Page the DB team\n- [ ]   \nSee the timeline.".to_string();
    w.store.upsert_incident(inc).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    let uri = "/incident-postmortem-action-item/track-from-postmortem";
    let body = json!({ "incidentId": INC_1 });
    let not_found = "The incident was not found, or you cannot read it. Open the incident again, then track its action items.";

    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    assert_refused(
        &w.post(uri, &key, body.clone()).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        SIGNED_IN_USER_REQUIRED,
    );
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    assert_refused(
        &w.post(uri, &alert_viewer, body.clone()).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        READ_INCIDENTS_REFUSAL,
    );
    let viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    for missing in [INC_2, "d9999999-9999-4999-8999-999999999999"] {
        let answer = w
            .post(uri, &viewer, json!({ "incidentId": missing }))
            .await?;
        assert_refused(&answer, StatusCode::BAD_REQUEST, not_found);
    }
    let answer = w.post(uri, &viewer, body.clone()).await?;
    assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &refusal("create", "postmortem action items", "Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Postmortem Action Item"));
    assert!(w.store.list_action_items(INC_1).await?.is_empty());

    let tracker = w.sign_in(
        MEMBER,
        &["IncidentViewer", "CreateIncidentPostmortemActionItem"],
    )?;
    let (status, tracked) = w.post(uri, &tracker, body.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tracked, json!({ "trackedCount": 4, "listedCount": 4 }));
    let mut items: Vec<(String, bool)> = w
        .store
        .list_action_items(INC_1)
        .await?
        .into_iter()
        .map(|item| (item.title, item.is_completed))
        .collect();
    items.sort();
    assert_eq!(
        items,
        vec![
            ("Add a runbook".to_string(), false),
            ("Add alerts".to_string(), false),
            ("Page the DB team".to_string(), true),
            ("Rotate keys".to_string(), true),
        ]
    );

    // Nothing new to create: a reader may ask again.
    let (status, tracked) = w.post(uri, &viewer, body).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tracked, json!({ "trackedCount": 0, "listedCount": 4 }));
    Ok(())
}

/// `PostmortemActionItemCodeTasks.start`: a person asks; the item is read with their props
/// ("The action item was not found, or you cannot read it. ..."); asking takes permission
/// to edit it; a closed item is refused; the project's AI switch is asked; and what they
/// add is at most 3000 characters.
async fn starting_an_action_item_code_task_follows_node() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    w.store
        .upsert_action_item(action_item(ACTION_1, INC_1, "Add alerts"))
        .await?;
    w.store
        .upsert_action_item(action_item(ACTION_2, INC_2, "Rotate keys"))
        .await?;
    let uri = "/incident-postmortem-action-item/start-code-task";
    let ask =
        |item: &str| json!({ "kind": "PullRequest", "actionItemId": item, "repositoryId": REPO_1 });
    let not_found = "The action item was not found, or you cannot read it. Open the postmortem again, then ask again.";

    let key = w.api_key(KEY_1, &["ProjectOwner"], false)?;
    assert_refused(
        &w.post(uri, &key, ask(ACTION_1)).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        SIGNED_IN_USER_REQUIRED,
    );
    let alert_viewer = w.sign_in(LIMITED, &["AlertViewer"])?;
    assert_refused(&w.post(uri, &alert_viewer, ask(ACTION_1)).await?, StatusCode::UNPROCESSABLE_ENTITY, &refusal("read", "postmortem action items", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Postmortem Action Item"));
    let viewer = w.sign_in(MEMBER, &["IncidentViewer"])?;
    for missing in [ACTION_2, "59999999-9999-4999-8999-999999999999"] {
        assert_refused(
            &w.post(uri, &viewer, ask(missing)).await?,
            StatusCode::BAD_REQUEST,
            not_found,
        );
    }
    assert_refused(&w.post(uri, &viewer, ask(ACTION_1)).await?, StatusCode::UNPROCESSABLE_ENTITY, "Asking OneUptime AI to write an action item's pull request takes permission to edit the action item. Ask a Project Admin for the Edit Postmortem Action Item permission.");

    if let Some(pool) = w.store.pg_pool() {
        sqlx::query(
            r#"INSERT INTO "CodeRepository"
               ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
                "organizationName", "repositoryName", "gitHubAppInstallationId")
               VALUES ($1::uuid, 1, $2::uuid, 'Backend', 'backend-test', 'GitHub', 'acme', 'backend', '99999')"#,
        )
        .bind(REPO_1)
        .bind(PROJ)
        .execute(pool)
        .await?;
    }

    // Without EditCodeRepository, asking AI to work in the repository is refused (#16598).
    let no_repo_edit = w.sign_in(
        MEMBER,
        &[
            "IncidentViewer",
            "EditIncidentPostmortemActionItem",
            "ReadCodeRepository",
        ],
    )?;
    assert_refused(
        &w.post(uri, &no_repo_edit, ask(ACTION_1)).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        ou_ai::code_task::CODE_TASK_ASK_REFUSED_MESSAGE,
    );

    let editor = w.sign_in(
        MEMBER,
        &[
            "IncidentViewer",
            "EditIncidentPostmortemActionItem",
            "ReadCodeRepository",
            "EditCodeRepository",
        ],
    )?;
    let too_long = json!({ "kind": "Test", "actionItemId": ACTION_1, "repositoryId": REPO_1, "instructions": format!("  {}  ", "a".repeat(3001)) });
    let answer = w.post(uri, &editor, too_long).await?;
    assert_refused(&answer, StatusCode::BAD_REQUEST, "What you add for OneUptime AI can be at most 3000 characters. Shorten it, and put the rest in the action item's description.");
    let just_fits = json!({ "kind": "Test", "actionItemId": ACTION_1, "repositoryId": REPO_1, "instructions": format!("  {}  ", "a".repeat(3000)) });
    let (status, started) = w.post(uri, &editor, just_fits).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(started["taskId"]
        .as_str()
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()));

    let closed =
        "This action item is closed. Reopen it first, then ask OneUptime AI for its pull request.";
    if let Some(pool) = w.store.pg_pool() {
        for status in ["Done", "WontDo", "Open"] {
            sqlx::query(
                r#"UPDATE "IncidentPostmortemActionItem" SET "status" = $2 WHERE "_id" = $1::uuid"#,
            )
            .bind(ACTION_1)
            .bind(status)
            .execute(pool)
            .await?;
            let answer = w.post(uri, &editor, ask(ACTION_1)).await?;
            if status == "Open" {
                assert_eq!(answer.0, StatusCode::OK);
            } else {
                assert_refused(&answer, StatusCode::BAD_REQUEST, closed);
            }
        }
    }

    let mut project = ProjectRecord::new(PROJ, "Acme");
    project.enable_ai = false;
    w.store.upsert_project(project).await?;
    assert_refused(
        &w.post(uri, &editor, ask(ACTION_1)).await?,
        StatusCode::BAD_REQUEST,
        AI_DISABLED,
    );
    let mut done = action_item(ACTION_1, INC_1, "Add alerts");
    done.is_completed = true;
    w.store.upsert_action_item(done).await?;
    assert_refused(
        &w.post(uri, &editor, ask(ACTION_1)).await?,
        StatusCode::BAD_REQUEST,
        closed,
    );
    Ok(())
}

ou_domain_incidents::twin_tests!(
    video_call_work_takes_the_permission_to_start_calls,
    accepting_a_call_root_cause_takes_the_permission_to_update_incidents,
    tracking_postmortem_action_items_reads_and_creates_as_the_caller,
    starting_an_action_item_code_task_follows_node,
    who_was_told_takes_the_permission_to_read_the_record,
    ai_activity_requests_name_kinds_parts_and_outcomes_as_node_does,
    ai_activity_follows_the_callers_read_access,
);
