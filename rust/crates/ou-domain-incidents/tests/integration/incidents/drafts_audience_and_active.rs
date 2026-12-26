use super::*;

// ============================================================================
// AI drafts: who may ask, in Node's order
// ============================================================================

/// The AI draft routes (`IncidentAPI`, `IncidentEpisodeAPI`, `AlertAPI`) run
/// `requireUserAuthentication` and `refuseWhileOff` before reading the ID, and read the
/// record with the caller's props (`findOneById`): a caller who may write the draft's note but
/// not read the record is refused as the database layer refuses the read.
async fn ai_drafts_read_the_record_with_the_callers_permissions() -> TestResult {
    let w = World::new().await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    w.store.upsert_alert(alert(ALERT_1)).await?;
    w.store
        .upsert_episode(episode(EP_1, EpisodeKind::Incident))
        .await?;
    let anonymous = Caller::anonymous();
    for uri in [
        "/incident/generate-postmortem-from-ai/not-an-id",
        "/incident/generate-note-from-ai/not-an-id",
        "/incident-episode/generate-postmortem-from-ai/not-an-id",
        "/alert/generate-note-from-ai/not-an-id",
    ] {
        assert_eq!(
            w.post(uri, &anonymous, json!({})).await?.0,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }

    let read_alerts = refusal("read", "alerts", "Project Owner, Project Admin, Project Member, Viewer, Alert Admin, Alert Member, Alert Viewer, Read Alert");
    let read_episodes = refusal("read", "incident episodes", "Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident Episode");
    for (permission, uri, expected) in [
        (
            "EditProjectIncident",
            format!("/incident/generate-postmortem-from-ai/{INC_1}"),
            READ_INCIDENTS_REFUSAL.to_string(),
        ),
        (
            "CreateIncidentInternalNote",
            format!("/incident/generate-note-from-ai/{INC_1}"),
            READ_INCIDENTS_REFUSAL.to_string(),
        ),
        (
            "EditIncidentEpisode",
            format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
            read_episodes,
        ),
        (
            "CreateAlertInternalNote",
            format!("/alert/generate-note-from-ai/{ALERT_1}"),
            read_alerts,
        ),
    ] {
        let writer = w.sign_in(LIMITED, &[permission])?;
        assert_refused(
            &w.post(&uri, &writer, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            &expected,
        );
    }

    // While Incidents is off, an ID is not even read.
    w.state
        .server_disabled_products
        .write()
        .insert("Incidents".to_string());
    let (status, body) = w
        .post(
            "/incident/generate-postmortem-from-ai/not-an-id",
            &w.owner()?,
            json!({}),
        )
        .await?;
    assert!(status.is_client_error());
    assert_ne!(body["message"], "Invalid Incident ID");
    Ok(())
}

/// The refusal of a draft, naming who may save it.
fn no_draft(draft: &str, area: &str, granular: &str) -> String {
    refusal(
        "generate",
        draft,
        &format!(
            "Project Owner, Project Admin, Project Member, {area} Admin, {area} Member, {granular}"
        ),
    )
}

/// Who may ask for each draft is named to whoever may not, and a record that is missing,
/// another project's or private to others is "not found".
async fn ai_drafts_answer_who_may_ask_and_what_is_missing() -> TestResult {
    let w = World::new().await?;
    let mut secret = incident(INC_2);
    secret.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_incident(secret).await?;
    let mut secret_alert = alert(ALERT_1);
    secret_alert.privacy = private_to(&[OWNER], &[]);
    w.store.upsert_alert(secret_alert).await?;
    let viewer = w.sign_in(LIMITED, &["IncidentViewer", "AlertViewer"])?;
    for (uri, message) in [
        (
            format!("/incident/generate-postmortem-from-ai/{INC_2}"),
            no_draft(
                "a postmortem for this incident",
                "Incident",
                "Edit Incident",
            ),
        ),
        (
            format!("/incident/generate-note-from-ai/{INC_2}"),
            no_draft(
                "an internal note for this incident",
                "Incident",
                "Create Incident Internal Note",
            ),
        ),
        (
            format!("/incident-episode/generate-postmortem-from-ai/{EP_1}"),
            no_draft(
                "a postmortem for this episode",
                "Incident",
                "Edit Incident Episode",
            ),
        ),
        (
            format!("/alert/generate-note-from-ai/{ALERT_1}"),
            no_draft(
                "a note for this alert",
                "Alert",
                "Create Alert Internal Note",
            ),
        ),
    ] {
        assert_refused(
            &w.post(&uri, &viewer, json!({})).await?,
            StatusCode::BAD_REQUEST,
            &message,
        );
    }

    let writer = w.sign_in(MEMBER, &["ProjectMember"])?;
    let missing = "d9999999-9999-4999-8999-999999999999";
    for (uri, message) in [
        (
            format!("/incident/generate-postmortem-from-ai/{missing}"),
            "Incident not found",
        ),
        (
            format!("/incident/generate-postmortem-from-ai/{INC_2}"),
            "Incident not found",
        ),
        (
            format!("/incident/generate-note-from-ai/{missing}"),
            "Incident not found",
        ),
        (
            format!("/incident/generate-note-from-ai/{INC_2}"),
            "Incident not found",
        ),
        (
            format!("/incident-episode/generate-postmortem-from-ai/{missing}"),
            "Episode not found",
        ),
        (
            format!("/alert/generate-note-from-ai/{missing}"),
            "Alert not found",
        ),
        (
            format!("/alert/generate-note-from-ai/{ALERT_1}"),
            "Alert not found",
        ),
    ] {
        assert_refused(
            &w.post(&uri, &writer, json!({})).await?,
            StatusCode::NOT_FOUND,
            message,
        );
    }
    Ok(())
}

/// A draft asks what saving it asks (#18827): writing the postmortem, or adding that kind of
/// note. Whoever may do that by hand may have it drafted, and nobody else. Node let only a
/// Project Owner, a Project Admin and some custom roles draft.
async fn ai_drafts_ask_what_saving_the_draft_asks() -> TestResult {
    let w = World::new().await?;
    let missing = "d9999999-9999-4999-8999-999999999999";
    for (route, note_type, area, saves, reads, saves_another, not_found) in [
        (
            "/incident/generate-postmortem-from-ai",
            None,
            "Incident",
            "EditProjectIncident",
            "ReadProjectIncident",
            "CreateIncidentInternalNote",
            "Incident not found",
        ),
        (
            "/incident/generate-note-from-ai",
            Some("internal"),
            "Incident",
            "CreateIncidentInternalNote",
            "ReadProjectIncident",
            "CreateIncidentPublicNote",
            "Incident not found",
        ),
        (
            "/incident/generate-note-from-ai",
            Some("public"),
            "Incident",
            "CreateIncidentPublicNote",
            "ReadProjectIncident",
            "CreateIncidentInternalNote",
            "Incident not found",
        ),
        (
            "/incident-episode/generate-postmortem-from-ai",
            None,
            "Incident",
            "EditIncidentEpisode",
            "ReadIncidentEpisode",
            "EditProjectIncident",
            "Episode not found",
        ),
        (
            "/alert/generate-note-from-ai",
            None,
            "Alert",
            "CreateAlertInternalNote",
            "ReadAlert",
            "EditAlert",
            "Alert not found",
        ),
        (
            "/scheduled-maintenance/generate-note-from-ai",
            Some("internal"),
            "ScheduledMaintenance",
            "CreateScheduledMaintenanceInternalNote",
            "ReadProjectScheduledMaintenance",
            "EditProjectScheduledMaintenance",
            "Scheduled Maintenance not found",
        ),
        (
            "/scheduled-maintenance/generate-note-from-ai",
            Some("public"),
            "ScheduledMaintenance",
            "CreateScheduledMaintenancePublicNote",
            "ReadProjectScheduledMaintenance",
            "CreateScheduledMaintenanceInternalNote",
            "Scheduled Maintenance not found",
        ),
    ] {
        let uri = format!("{route}/{missing}");
        let body = json!({ "noteType": note_type });
        let [admin, member, viewer] =
            ["Admin", "Member", "Viewer"].map(|level| format!("{area}{level}"));
        // Past who may ask: the record is looked for, and there is none.
        for roles in [
            vec!["ProjectMember"],
            vec![admin.as_str()],
            vec![member.as_str()],
            vec![saves, reads],
        ] {
            let caller = w.sign_in(LIMITED, &roles)?;
            let answer = w.post(&uri, &caller, body.clone()).await?;
            assert_eq!(
                (answer.0, answer.1["message"].as_str()),
                (StatusCode::NOT_FOUND, Some(not_found)),
                "{uri} {body} {roles:?}"
            );
        }
        for roles in [
            vec!["Viewer"],
            vec![viewer.as_str()],
            vec![saves_another, reads],
            vec!["NetworkAdmin"],
        ] {
            let caller = w.sign_in(LIMITED, &roles)?;
            let (status, answer) = w.post(&uri, &caller, body.clone()).await?;
            let said = answer["message"].as_str().unwrap_or_default();
            assert!(
                status == StatusCode::BAD_REQUEST
                    && said.starts_with("You do not have permission to generate a"),
                "{uri} {body} {roles:?}: {status} {answer}"
            );
        }
    }
    Ok(())
}

// ============================================================================
// `POST /incident/subscriber-audience`: the request
// ============================================================================

/// `IncidentAPI.parseObjectID`: an ID is a string or a serialized `ObjectID`
/// (`{"_type": "ObjectID", "value": ...}`); an object that is not one holds no ID.
async fn subscriber_audience_reads_ids_as_node_does() -> TestResult {
    let w = World::new().await?;
    w.put_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    w.store
        .upsert_monitor(monitor(MON_1, PROJ, &[SP_1]))
        .await?;
    w.store.upsert_incident(incident(INC_1)).await?;
    let owner = w.owner()?;
    let uri = "/incident/subscriber-audience";

    let answer = w
        .post(uri, &owner, json!({ "incidentId": { "value": INC_1 } }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "incidentId must be a valid ID.",
    );
    let answer = w
        .post(uri, &owner, json!({ "monitorIds": [{ "value": MON_1 }] }))
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "monitorIds must be a valid ID.",
    );
    let answer = w
        .post(
            uri,
            &owner,
            json!({ "statusPageIds": [{ "_type": "Name", "value": SP_1 }] }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "statusPageIds must be a valid ID.",
    );

    let (status, _) = w
        .post(
            uri,
            &owner,
            json!({ "incidentId": { "_type": "ObjectID", "value": INC_1 } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "monitorIds": [{ "_type": "ObjectID", "value": MON_1 }] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "hasMonitors": true,
            "isScoped": false,
            "isHiddenFromStatusPages": false,
            "statusPages": [{
                "statusPageId": SP_1,
                "name": "Acme Status",
                "subscriberCounts": { "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 }
            }],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [],
            "selectedStatusPagesNotListingMonitors": []
        })
    );
    Ok(())
}

/// `IncidentAPI.parseSubscriberAudienceRequest`: an incident, or a draft's monitors and
/// status pages, never both and never neither; lists of at most 1000 IDs. A scoped incident
/// reaches only pages that both list its monitors and are in its scope; a Retry of its 'created'
/// notification excludes pages told on creation (only for a real `true`) with reason
/// `AlreadyNotified`; a page with notifications off is excluded with `NotificationsOff`; and a
/// picked page listing none of its monitors is named in `selectedStatusPagesNotListingMonitors`.
async fn subscriber_audience_counts_who_the_pages_tell() -> TestResult {
    let w = World::new().await?;
    let mut sp1 = status_page(SP_1, PROJ, (3, 2, 1));
    sp1.name = "Alpha Status".to_string();
    w.put_status_page(sp1).await?;
    let mut sp2 = status_page(SP_2, PROJ, (1, 0, 0));
    sp2.name = "Beta Unlinked".to_string();
    w.put_status_page(sp2).await?;
    let mut quiet = status_page(SP_3, PROJ, (4, 0, 0));
    quiet.name = "Gamma Quiet".to_string();
    quiet.enable_notifications = false;
    w.put_status_page(quiet).await?;
    w.store
        .upsert_monitor(monitor(MON_1, PROJ, &[SP_1, SP_3]))
        .await?;
    let mut inc = incident(INC_1);
    inc.status_page_ids = vec![SP_1.to_string(), SP_2.to_string(), SP_3.to_string()];
    inc.monitor_ids = vec![MON_1.to_string(), MON_2.to_string()];
    inc.status_pages_notified_on_creation = vec![SP_1.to_string()];
    w.store.upsert_incident(inc).await?;
    let owner = w.owner()?;
    let uri = "/incident/subscriber-audience";

    let answer = w
        .post(
            uri,
            &owner,
            json!({ "incidentId": INC_1, "statusPageIds": [] }),
        )
        .await?;
    assert_refused(
        &answer,
        StatusCode::BAD_REQUEST,
        "Send either incidentId, or monitorIds and statusPageIds - not both.",
    );
    for body in [
        json!({}),
        json!({ "incidentId": null, "monitorIds": null, "statusPageIds": null }),
    ] {
        assert_refused(
            &w.post(uri, &owner, body).await?,
            StatusCode::BAD_REQUEST,
            "Send incidentId, or monitorIds and statusPageIds.",
        );
    }
    let too_many: Vec<String> = (0..1001)
        .map(|i| format!("81111111-1111-4111-8111-{i:012}"))
        .collect();
    for (body, message) in [
        (
            json!({ "monitorIds": "all" }),
            "monitorIds must be a list of IDs.",
        ),
        (
            json!({ "monitorIds": too_many }),
            "monitorIds can list at most 1000 IDs.",
        ),
        (
            json!({ "statusPageIds": [5] }),
            "statusPageIds must be a valid ID.",
        ),
    ] {
        assert_refused(
            &w.post(uri, &owner, body).await?,
            StatusCode::BAD_REQUEST,
            message,
        );
    }
    let answer = w
        .post(
            uri,
            &owner,
            json!({ "incidentId": "d9999999-9999-4999-8999-999999999999" }),
        )
        .await?;
    assert_refused(&answer, StatusCode::NOT_FOUND, "Incident not found");

    let mut told = Vec::new();
    for exclude in [json!(false), json!("yes"), json!(true)] {
        let (status, body) = w
            .post(
                uri,
                &owner,
                json!({ "incidentId": INC_1, "excludeStatusPagesNotifiedOnCreation": exclude }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        told.push(body);
    }
    let before_retry = json!({
        "hasMonitors": true,
        "isScoped": true,
        "isHiddenFromStatusPages": false,
        "statusPages": [{
            "statusPageId": SP_1,
            "name": "Alpha Status",
            "subscriberCounts": { "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 }
        }],
        "hiddenStatusPageCount": 0,
        "excludedStatusPages": [{
            "statusPageId": SP_3,
            "name": "Gamma Quiet",
            "reason": "NotificationsOff"
        }],
        "selectedStatusPagesNotListingMonitors": [{
            "statusPageId": SP_2,
            "name": "Beta Unlinked"
        }]
    });
    let on_retry = json!({
        "hasMonitors": true,
        "isScoped": true,
        "isHiddenFromStatusPages": false,
        "statusPages": [],
        "hiddenStatusPageCount": 0,
        "excludedStatusPages": [
            {
                "statusPageId": SP_1,
                "name": "Alpha Status",
                "reason": "AlreadyNotified"
            },
            {
                "statusPageId": SP_3,
                "name": "Gamma Quiet",
                "reason": "NotificationsOff"
            }
        ],
        "selectedStatusPagesNotListingMonitors": [{
            "statusPageId": SP_2,
            "name": "Beta Unlinked"
        }]
    });
    assert_eq!(told, vec![before_retry.clone(), before_retry, on_retry]);

    // Draft with monitorIds and no statusPageIds (unscoped): reaches SP_1 (notified) and SP_3 (NotificationsOff).
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "monitorIds": [MON_1], "statusPageIds": null }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "hasMonitors": true,
            "isScoped": false,
            "isHiddenFromStatusPages": false,
            "statusPages": [{
                "statusPageId": SP_1,
                "name": "Alpha Status",
                "subscriberCounts": { "email": 3, "sms": 2, "slack": 0, "microsoftTeams": 0, "webhook": 1 }
            }],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [{
                "statusPageId": SP_3,
                "name": "Gamma Quiet",
                "reason": "NotificationsOff"
            }],
            "selectedStatusPagesNotListingMonitors": []
        })
    );

    // Draft with NO monitors and picked status pages: every picked page is named in
    // `selectedStatusPagesNotListingMonitors`.
    let (status, body) = w
        .post(
            uri,
            &owner,
            json!({ "monitorIds": [], "statusPageIds": [SP_2, SP_1] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "hasMonitors": false,
            "isScoped": true,
            "isHiddenFromStatusPages": false,
            "statusPages": [],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [],
            "selectedStatusPagesNotListingMonitors": [
                { "statusPageId": SP_1, "name": "Alpha Status" },
                { "statusPageId": SP_2, "name": "Beta Unlinked" }
            ]
        })
    );
    Ok(())
}

/// Where an event's public notes show: the status pages it is on, when it is shown on status
/// pages at all, and the subscribers of those that send notifications.
async fn public_note_reach_counts_the_events_pages() -> TestResult {
    let w = World::new().await?;
    w.put_status_page(status_page(SP_1, PROJ, (3, 2, 1)))
        .await?;
    w.put_status_page(status_page(SP_2, PROJ, (7, 7, 7)))
        .await?;
    let mut quiet = status_page(SP_3, PROJ, (4, 0, 0));
    quiet.enable_notifications = false;
    w.put_status_page(quiet).await?;
    let pages = vec![SP_1.to_string(), SP_3.to_string()];
    let mut shown = incident(INC_1);
    shown.status_page_ids = pages.clone();
    w.store.upsert_incident(shown).await?;
    let mut hidden = incident(INC_2);
    hidden.status_page_ids = pages.clone();
    hidden.is_visible_on_status_page = false;
    w.store.upsert_incident(hidden).await?;
    let mut shown_episode = episode(EP_1, EpisodeKind::Incident);
    shown_episode.status_page_ids = pages.clone();
    shown_episode.is_visible_on_status_page = true;
    w.store.upsert_episode(shown_episode).await?;
    let mut hidden_episode = episode(EP_2, EpisodeKind::Incident);
    hidden_episode.status_page_ids = pages;
    hidden_episode.is_visible_on_status_page = false;
    w.store.upsert_episode(hidden_episode).await?;
    w.hold(EP_1, INC_1).await?;
    w.hold(EP_2, INC_2).await?;
    let owner = w.owner()?;

    let reach = |visible: bool, count: usize, notified: usize| {
        (
            StatusCode::OK,
            json!({ "isVisibleOnStatusPage": visible, "statusPageCount": count, "notifiedSubscriberCount": notified }),
        )
    };
    for (uri, shown_id, hidden_id) in [
        ("/incident/public-note-reach", INC_1, INC_2),
        ("/incident-episode/public-note-reach", EP_1, EP_2),
    ] {
        assert_eq!(
            w.post(uri, &owner, json!({ "eventId": shown_id })).await?,
            reach(true, 2, 6),
            "{uri}"
        );
        assert_eq!(
            w.post(uri, &owner, json!({ "eventId": hidden_id })).await?,
            reach(false, 0, 0),
            "{uri}"
        );
    }
    Ok(())
}

/// `ActiveIncidentsQuery.narrowToActive`: an incident is active in one of the states its
/// project counts as not resolved (`ResolvedStateUtil.getUnresolvedStateIds`) - not in the
/// resolved state or one after it, and not in a state that is none of the project's.
async fn active_incidents_are_those_in_a_state_not_resolved() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    let state = |n: u32| created.replacen("5111", &format!("511{n}"), 1);
    for (id, state_id) in [
        ("d1111111-1111-4111-8111-111111111111", state(1)),
        ("d2222222-2222-4222-8222-222222222222", state(2)),
        ("d3333333-3333-4333-8333-333333333333", state(3)),
        ("d4444444-4444-4444-8444-444444444444", state(4)),
        (
            "d5555555-5555-4555-8555-555555555555",
            "59999999-0000-4000-8000-000000000000".to_string(),
        ),
    ] {
        let mut inc = incident(id);
        inc.current_incident_state_id = state_id;
        w.store.upsert_incident(inc).await?;
    }
    let mut elsewhere = incident("d7777777-7777-4777-8777-777777777777");
    elsewhere.project_id = OTHER_PROJ.to_string();
    w.store.upsert_incident(elsewhere).await?;
    w.sign_in_to(OWNER, OTHER_PROJ, allow(OWNER_PERMS), &[])?;
    let owner = w.owner()?;

    let (status, body) = w.post("/incident/active/count", &owner, json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "count": 2 })));
    // A project with no states has no incident in a state that is not resolved.
    let (status, body) = w
        .post(
            "/incident/active/count",
            &owner.clone().multi_tenant(),
            json!({}),
        )
        .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "count": 2 })));
    Ok(())
}

/// `BaseAPI.getList`'s page: `skip` and `limit` from the query string, else from the body,
/// read as `parseInt` reads them (no number, or 0: skip 0 and limit 10); a negative one is
/// refused as `PositiveNumber` refuses it, and a limit over 10,000 as `getList` refuses it.
async fn active_incident_pages_are_read_as_node_reads_them() -> TestResult {
    let w = World::new().await?;
    let created = incident_states(&w, PROJ).await?;
    for n in 0..12 {
        let mut inc = incident(&format!("d0000000-0000-4000-8000-{n:012}"));
        inc.current_incident_state_id = created.clone();
        inc.created_at = t0() + chrono::Duration::minutes(n);
        w.store.upsert_incident(inc).await?;
    }
    let owner = w.owner()?;
    let page = |body: &Value| {
        (
            body["skip"].clone(),
            body["limit"].clone(),
            body["count"].clone(),
            body["data"].as_array().map_or(0, Vec::len),
        )
    };

    for (uri, body, expected) in [
        (
            "/incident/active/get-list",
            json!({}),
            (json!(0), json!(10), json!(12), 10),
        ),
        (
            "/incident/active/get-list?skip=10&limit=5",
            json!({ "skip": 1, "limit": 1 }),
            (json!(10), json!(5), json!(12), 2),
        ),
        (
            "/incident/active/get-list",
            json!({ "skip": "3 rows", "limit": 4.9 }),
            (json!(3), json!(4), json!(12), 4),
        ),
        (
            "/incident/active/get-list?skip=&limit=0",
            json!({ "skip": "2" }),
            (json!(2), json!(10), json!(12), 10),
        ),
        (
            "/incident/active/get-list?limit=10000",
            json!({ "skip": true, "limit": [3] }),
            (json!(0), json!(10000), json!(12), 12),
        ),
    ] {
        let (status, answer) = w.post(uri, &owner, body).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(page(&answer), expected, "{uri}");
    }
    let (_, answer) = w
        .post("/incident/active/get-list?limit=1", &owner, json!({}))
        .await?;
    assert_eq!(
        answer["data"][0]["_id"],
        "d0000000-0000-4000-8000-000000000011"
    );

    for (uri, body, message) in [
        (
            "/incident/active/get-list?skip=-1",
            json!({}),
            "positiveNumber cannot be less than 0",
        ),
        (
            "/incident/active/get-list",
            json!({ "limit": " -5" }),
            "positiveNumber cannot be less than 0",
        ),
        (
            "/incident/active/get-list?limit=10001",
            json!({}),
            "Limit should be less than 10000",
        ),
    ] {
        assert_refused(
            &w.post(uri, &owner, body).await?,
            StatusCode::BAD_REQUEST,
            message,
        );
    }
    let answer = w
        .post(
            "/incident/active/get-list?skip=-1",
            &Caller::anonymous(),
            json!({}),
        )
        .await?;
    assert_eq!(answer.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Across projects, `TenantPermission` goes through every project the caller belongs to
/// (`userGlobalAccessPermission.projectIds`) and reads each where that project's own
/// permissions let the caller read incidents, whichever role gives them that.
async fn active_incidents_across_projects_read_each_project_the_caller_belongs_to() -> TestResult {
    let w = World::new().await?;
    let mut open = incident(INC_1);
    open.current_incident_state_id = incident_states(&w, PROJ).await?;
    w.store.upsert_incident(open).await?;
    let across = w
        .sign_in_to(LIMITED, PROJ, allow(&["IncidentViewer"]), &[])?
        .multi_tenant();

    let (status, body) = w.post("/incident/active/count", &across, json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({ "count": 1 })));
    let (status, body) = w
        .post("/incident/active/get-list", &across, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids_of(&body["data"]), vec![INC_1.to_string()]);
    Ok(())
}

/// `TenantPermission` refuses a read across projects, or one naming no project, that reaches
/// no project: with the refusal of the last project it left out, or "Does not have permission
/// to read Incident" for a caller in no project. The master admin is never refused.
async fn active_incidents_refuse_a_read_that_reaches_no_project() -> TestResult {
    let w = World::new().await?;
    let alert_viewer = w.sign_in_to(LIMITED, PROJ, allow(&["AlertViewer"]), &[])?;
    let jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee".to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let in_no_project = Caller::anonymous()
        .with("authorization", &format!("Bearer {jwt}"))
        .multi_tenant();

    for uri in ["/incident/active/get-list", "/incident/active/count"] {
        let across = w
            .post(uri, &alert_viewer.clone().multi_tenant(), json!({}))
            .await?;
        assert_refused(
            &across,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
        let naming_none = w
            .post(
                uri,
                &alert_viewer.clone().without(HEADER_PROJECT_ID),
                json!({}),
            )
            .await?;
        assert_refused(
            &naming_none,
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_INCIDENTS_REFUSAL,
        );
        assert_refused(
            &w.post(uri, &in_no_project, json!({})).await?,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Does not have permission to read Incident",
        );
        let (status, body) = w
            .post(uri, &w.master_admin()?.multi_tenant(), json!({}))
            .await?;
        assert_eq!(
            (status, &body["count"]),
            (StatusCode::OK, &json!(0)),
            "{uri}"
        );
    }
    Ok(())
}

ou_domain_incidents::twin_tests!(
    ai_drafts_read_the_record_with_the_callers_permissions,
    ai_drafts_answer_who_may_ask_and_what_is_missing,
    ai_drafts_ask_what_saving_the_draft_asks,
    subscriber_audience_reads_ids_as_node_does,
    subscriber_audience_counts_who_the_pages_tell,
    public_note_reach_counts_the_events_pages,
    active_incidents_are_those_in_a_state_not_resolved,
    active_incident_pages_are_read_as_node_reads_them,
    active_incidents_across_projects_read_each_project_the_caller_belongs_to,
    active_incidents_refuse_a_read_that_reaches_no_project,
);
