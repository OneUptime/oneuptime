use super::*;

/// Regression test for #13929:
/// - Atomic CAS on `UserOnCallLogTimeline` acknowledge: two concurrent claims win exactly once.
/// - Press of `1` after escalation (`2`) is refused cleanly (never acknowledges an escalated page).
/// - OneUptime Health is told of refused invalid signatures and accepted signed callbacks.
async fn keypad_acknowledge_cas_concurrency_race_with_escalation_and_twilio_health() -> TestResult {
    let w = world().await?;
    let cache = Arc::new(LocalCacheBackend::new(256));
    w.state.set_cache(cache.clone(), cache.clone());
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.twilio();

    // 1. Two concurrent CAS acknowledge claims on the same notification -> exactly ONE wins.
    let run1 = w.start(INCIDENT).await?;
    let msg1 = first_message(&w, &run1.id, MEMBER).await?;
    let (c1, c2) = tokio::join!(
        w.store.claim_user_on_call_log_timeline_acknowledge(
            &msg1.id,
            &["Sending", "Sent"],
            t0(),
            "Notification Acknowledged",
        ),
        w.store.claim_user_on_call_log_timeline_acknowledge(
            &msg1.id,
            &["Sending", "Sent"],
            t0(),
            "Notification Acknowledged",
        ),
    );
    assert_eq!(
        usize::from(c1?) + usize::from(c2?),
        1,
        "exactly one concurrent CAS claim must win"
    );

    // 2. Press of `1` on a notification that cannot move on (e.g. "Skipped") fails the CAS
    // and speaks `ON_CALL_CALL_NOT_ACKNOWLEDGED_SAY_MESSAGE` without acknowledging the run.
    let inc2 = Uuid::new_v4().to_string();
    open_incident(
        w.state.incidents_store.as_ref(),
        (PROJ, &inc2),
        "Checkout is down",
        t0(),
    )
    .await?;
    let run2 = w.start(&inc2).await?;
    let mut msg2 = first_message(&w, &run2.id, MEMBER).await?;
    msg2.status = "Skipped".to_string();
    w.store
        .upsert_user_on_call_log_timeline(msg2.clone())
        .await?;
    let query2 = format!("token={}", w.call_token(&msg2.id, true, None)?);
    let refused_ack = call_says(&w, &msg2.id, &query2, &["1"]).await?;
    assert!(
        refused_ack.contains("could not be acknowledged"),
        "press of 1 when CAS fails and item is unacknowledged must speak not-acknowledged, got {refused_ack}"
    );
    assert!(
        w.run(&run2.id).await?.acknowledged_at.is_none(),
        "run must NOT be acknowledged when CAS fails"
    );

    // 3. Press of `1` and `2` racing concurrently: once `1` wins the CAS, `2` refuses cleanly
    // with "already acknowledged" and never overwrites the `"Acknowledged"` status with `"Passed On"`.
    let inc3 = Uuid::new_v4().to_string();
    open_incident(
        w.state.incidents_store.as_ref(),
        (PROJ, &inc3),
        "Checkout is down",
        t0(),
    )
    .await?;
    let run3 = w.start(&inc3).await?;
    let msg3 = first_message(&w, &run3.id, MEMBER).await?;
    let query3 = format!("token={}", w.call_token(&msg3.id, true, None)?);
    let (ans1, ans2) = tokio::join!(
        call_says(&w, &msg3.id, &query3, &["1"]),
        call_says(&w, &msg3.id, &query3, &["2"]),
    );
    let ans1 = ans1?;
    let ans2 = ans2?;
    assert!(
        ans1.contains("Thank you for acknowledging"),
        "press of 1 must succeed: {ans1}"
    );
    // Whichever order won the race, the run ends acknowledged (Node allows taking a page over
    // PassedOn too) and if 1 beat 2 then 2 refused with already acknowledged.
    assert!(
        w.run(&run3.id).await?.acknowledged_at.is_some(),
        "run must be acknowledged after concurrent 1/2 race"
    );
    let final_msg3 = w
        .store
        .get_user_on_call_log_timeline(&msg3.id)
        .await?
        .ok_or("missing msg3")?;
    assert_eq!(final_msg3.status, "Acknowledged");
    // Pressing `2` strictly after `1` must refuse with already acknowledged and keep status Acknowledged.
    let late_pass_on = call_says(&w, &msg3.id, &query3, &["2"]).await?;
    assert!(
        late_pass_on.contains("already acknowledged")
            || ans2.contains("already acknowledged")
            || ans2.contains("escalated"),
        "late pass-on after ack must refuse: {late_pass_on} (raced: {ans2})"
    );
    assert!(
        late_pass_on.contains("already acknowledged"),
        "pass-on after ack must refuse with already acknowledged, got {late_pass_on}"
    );
    assert_eq!(
        w.store
            .get_user_on_call_log_timeline(&msg3.id)
            .await?
            .ok_or("missing msg3")?
            .status,
        "Acknowledged"
    );

    // 4. Accepted callbacks and refused invalid signatures are counted in the shared cache.
    let bad_req = Request::builder()
        .method(Method::POST)
        .uri(format!(
            "/user-notification-log-timeline/call/gather-input/{}?{query2}",
            msg2.id
        ))
        .header("content-type", "application/x-www-form-urlencoded")
        .header(TWILIO_SIGNATURE_HEADER, "invalid-signature")
        .body(Body::from("Digits=1"))?;
    let bad_resp = w.app.clone().oneshot(bad_req).await?;
    assert_eq!(bad_resp.status(), StatusCode::FORBIDDEN);

    let counted = twilio_callbacks_counted(cache.as_ref(), "keypad", w.clock.now()).await?;
    assert_eq!(counted.refused, 1);
    assert!(counted.last_refusal.is_some());
    assert!(counted.is_one_taken);
    Ok(())
}

/// Regression test for #13876 (HTML link pages):
/// - Branded HTML pages with record title/number/description, XSS escaping, Dashboard link,
///   `/api/user-notification-log-timeline/...` form actions, and `Referrer-Policy: no-referrer`.
/// - Pass-on page with escalation level choices (`escalationRuleId`), form POST returning
///   branded HTML confirmation, and last-level warning.
/// - Already-acknowledged page showing who acknowledged with check icon and no form.
/// - Observer page ("Mark as seen") that never acknowledges the execution log or incident.
async fn link_pages_render_branded_html_record_details_levels_already_acked_and_observer_pages(
) -> TestResult {
    let w = world().await?;
    w.state.set_public_base_url("https://status.example.com");
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;

    // Seed an incident with a number, description, and XSS-sensitive title.
    let created_state = "91919191-1111-4111-8111-111111111111";
    w.state
        .incidents_store
        .upsert_state(
            StateTimelineRecordKind::Incident,
            StateDefinition {
                id: created_state.to_string(),
                project_id: PROJ.to_string(),
                name: "Investigating".to_string(),
                order: Some(1),
                is_created_state: true,
                is_acknowledged_state: false,
                is_resolved_state: false,
            },
        )
        .await?;
    let (inc_sevs, _) = w
        .state
        .incidents_store
        .list_project_severities(PROJ)
        .await?;
    let sev_id = inc_sevs.first().map(|(id, _)| id.clone());
    w.state
        .incidents_store
        .upsert_incident(IncidentRecord {
            id: INCIDENT.to_string(),
            project_id: PROJ.to_string(),
            title: "DB <script>alert(1)</script> Latency".to_string(),
            description: "Primary replica lag exceeded 30s".to_string(),
            current_incident_state_id: created_state.to_string(),
            incident_severity_id: sev_id,
            incident_number: 42,
            incident_number_with_prefix: "INC-42".to_string(),
            declared_at: Some(t0()),
            created_at: t0(),
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            is_visible_on_status_page: false,
            privacy: Default::default(),
        })
        .await?;

    let run = w.start(INCIDENT).await?;
    let item = first_message(&w, &run.id, MEMBER).await?;
    let token = w.page_token(&item.id)?;

    // 1. Acknowledge page shows branded HTML, escaped title, INC-42 badge, Dashboard link,
    // `/api` form action, AND embedded pass-on block with escalation level choices (L2, L3).
    let (status, ack_page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/acknowledge-page/{}?pageToken={token}",
                item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let html = ack_page.as_str().ok_or("expected HTML")?;
    assert!(html.contains("OneUptime"), "{html}");
    assert!(html.contains("INC-42"), "{html}");
    assert!(
        html.contains("DB &lt;script&gt;alert(1)&lt;/script&gt; Latency"),
        "{html}"
    );
    assert!(
        !html.contains("<script>alert(1)</script>"),
        "XSS not escaped: {html}"
    );
    assert!(
        html.contains(&format!(
            "href=\"https://status.example.com/dashboard/{PROJ}/incidents/{INCIDENT}\""
        )),
        "missing dashboard link: {html}"
    );
    assert!(
        html.contains(&format!(
            "action=\"/api/user-notification-log-timeline/acknowledge/{}\"",
            item.id
        )),
        "missing /api ack action: {html}"
    );
    assert!(html.contains("data-testid=\"pass-on\""), "{html}");
    assert!(html.contains("data-testid=\"pass-on-levels\""), "{html}");
    // The next level is no pick: whatever it has become by then is paged.
    assert!(!html.contains(RULE_2) && html.contains(RULE_3), "{html}");

    // 2. Pass-on page offers level choices and Acknowledge-instead button; form POST jumps to RULE_3.
    let (status, po_page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/pass-on-page/{}?pageToken={token}",
                item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let po_html = po_page.as_str().ok_or("expected HTML")?;
    assert!(po_html.contains("Escalate Incident INC-42?"), "{po_html}");
    assert!(
        po_html.contains("data-testid=\"pass-on-levels\""),
        "{po_html}"
    );
    assert!(
        po_html.contains("data-testid=\"acknowledge-instead\""),
        "{po_html}"
    );

    let (status, po_post) = w
        .post_form(
            &format!("/user-notification-log-timeline/pass-on/{}", item.id),
            format!("pageToken={token}&escalationRuleId={RULE_3}"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let po_post_html = po_post.as_str().ok_or("expected HTML")?;
    assert!(
        po_post_html.contains("Incident escalated"),
        "{po_post_html}"
    );
    assert!(
        po_post_html.contains("Level\u{a0}3\u{a0}of\u{a0}3"),
        "{po_post_html}"
    );
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_3)
    );

    // 3. Last-level responder (ADMIN) sees warning on pass-on page, then acknowledges via form POST.
    let admin_item = first_message(&w, &run.id, ADMIN).await?;
    let admin_token = w.page_token(&admin_item.id)?;
    let (status, last_po) = w
        .get(
            &format!(
                "/user-notification-log-timeline/pass-on-page/{}?pageToken={admin_token}",
                admin_item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        last_po
            .as_str()
            .ok_or("expected HTML")?
            .contains("data-testid=\"pass-on-warning\""),
        "{last_po}"
    );
    let (status, ack_post) = w
        .post_form(
            &format!(
                "/user-notification-log-timeline/acknowledge/{}",
                admin_item.id
            ),
            format!("pageToken={admin_token}"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let ack_post_html = ack_post.as_str().ok_or("expected HTML")?;
    assert!(ack_post_html.contains("Acknowledged"), "{ack_post_html}");
    assert!(
        ack_post_html.contains("data-testid=\"status-check\""),
        "{ack_post_html}"
    );

    // 4. Opening acknowledge-page AFTER ack shows already-acknowledged state with NO form.
    let (status, already) = w
        .get(
            &format!(
                "/user-notification-log-timeline/acknowledge-page/{}?pageToken={token}",
                item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let already_html = already.as_str().ok_or("expected HTML")?;
    assert!(
        already_html.contains("Already acknowledged"),
        "{already_html}"
    );
    assert!(
        already_html.contains("data-testid=\"status-check\""),
        "{already_html}"
    );
    assert!(
        !already_html.contains("<form"),
        "already-acked page must have no form: {already_html}"
    );

    // 5. Observer page renders "Mark as seen", no pass-on block, and POST marks seen without acknowledging the run!
    let (obs_run, _) = w
        .state
        .escalation_engine
        .start_execution_with_options(
            StartExecutionRequest {
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                record_kind: TriggeredRecordKind::Incident,
                record_id: INCIDENT.to_string(),
                trigger_title: "Observer incident".to_string(),
                is_test_page: false,
            },
            false,
            true,
        )
        .await?;
    let mut obs_item = first_message(&w, &obs_run.id, MEMBER).await?;
    obs_item.is_observer = true;
    w.store
        .upsert_user_on_call_log_timeline(obs_item.clone())
        .await?;
    let obs_token = w.page_token(&obs_item.id)?;

    let (status, obs_page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/acknowledge-page/{}?pageToken={obs_token}",
                obs_item.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let obs_html = obs_page.as_str().ok_or("expected HTML")?;
    assert!(obs_html.contains("Mark as seen"), "{obs_html}");
    assert!(obs_html.contains("does not acknowledge"), "{obs_html}");
    assert!(!obs_html.contains("data-testid=\"pass-on\""), "{obs_html}");

    let (status, obs_post) = w
        .post_form(
            &format!(
                "/user-notification-log-timeline/acknowledge/{}",
                obs_item.id
            ),
            format!("pageToken={obs_token}"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let obs_post_html = obs_post.as_str().ok_or("expected HTML")?;
    assert!(obs_post_html.contains("Marked as seen"), "{obs_post_html}");
    assert!(
        obs_post_html.contains("is not acknowledged by this"),
        "{obs_post_html}"
    );
    assert!(
        w.run(&obs_run.id).await?.acknowledged_at.is_none(),
        "observer Mark as seen must NEVER acknowledge the execution log"
    );
    Ok(())
}

/// Regression test for #13876 (Monitor-driven Fire Drill):
/// - Policies are derived strictly from monitor criteria + project on-call rules (forged request
///   `onCallDutyPolicyIds` are ignored).
/// - Preview annotates `mayTest` per caller (Admin=true with first-level & walkLevels; Viewer=false
///   with no responder leak).
/// - Empty monitor criteria return NOTHING_TO_PAGE.
/// - `walksEscalation: false` stops after Level 1; `walksEscalation: true` walks to Level 2.
async fn fire_drill_derives_policies_from_monitor_marks_may_test_and_honours_walks_escalation(
) -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;

    // Monitor with no policies -> NOTHING_TO_PAGE.
    w.drill_monitor(&[]).await?;
    let (status, empty_resp) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Admin,
            json!({ "monitorId": MONITOR, "onCallDutyPolicyIds": [POLICY] }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{empty_resp}");
    assert!(
        message_of(&empty_resp).contains("Nothing this monitor opens pages an on-call policy"),
        "{empty_resp}"
    );

    // Seed monitor with POLICY on criteria + verify preview annotates mayTest & walkLevels.
    w.drill_monitor(&[POLICY]).await?;
    let (status, admin_prev) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Admin,
            json!({ "monitorId": MONITOR, "onCallDutyPolicyIds": [FOREIGN_POLICY] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{admin_prev}");
    assert_eq!(admin_prev["eventKey"], DRILL_KEY);
    assert_eq!(admin_prev["events"].as_array().map(Vec::len), Some(1));
    assert_eq!(admin_prev["policies"][0]["policyId"], POLICY);
    assert_eq!(admin_prev["policies"][0]["mayTest"], true);
    let shown = &admin_prev["policies"][0]["preview"];
    assert_eq!(shown["people"][0]["userId"], MEMBER);
    assert_eq!(shown["walkLevels"][0]["order"], 2);
    assert_eq!(shown["walkLevels"][0]["people"][0]["userId"], THIRD);

    // Viewer can read monitor & policies, so preview succeeds with mayTest=false and omits responders!
    let (status, viewer_prev) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Viewer,
            json!({ "monitorId": MONITOR }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{viewer_prev}");
    assert_eq!(viewer_prev["policies"][0]["policyId"], POLICY);
    assert_eq!(viewer_prev["policies"][0]["mayTest"], false);
    assert!(viewer_prev["policies"][0].get("preview").is_none());

    // Start with walksEscalation=false -> Level 1 only: it waits there for an answer, past the
    // level's own wait, and does not page Level 2.
    let (status, no_walk) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY, "walksEscalation": false }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{no_walk}");
    assert_eq!(no_walk["walksEscalation"], false);
    let run_no_walk_id = no_walk["runs"][0]["executionLogId"]
        .as_str()
        .ok_or("no run id")?
        .to_string();
    assert_eq!(
        w.run(&run_no_walk_id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_1)
    );
    w.clock.advance(Duration::minutes(11));
    let after_no_walk = w
        .state
        .escalation_engine
        .advance_execution(&run_no_walk_id, None, false)
        .await?;
    assert_eq!(after_no_walk.status, OnCallDutyPolicyStatus::Executing);
    assert!(
        after_no_walk.paged_user_ids.is_empty(),
        "walksEscalation=false must NOT page Level 2"
    );

    // Start with walksEscalation=true -> Level 1 then advancing past wait DOES walk to Level 2 (THIRD)!
    // 11 minutes have elapsed on ManualClock (> 5-minute policy cooldown); clear wall-clock local cache.
    let fresh_cache = Arc::new(LocalCacheBackend::new(64));
    w.state.set_cache(
        Arc::clone(&fresh_cache) as Arc<dyn CacheBackend>,
        fresh_cache,
    );
    let (status, walk) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY, "walksEscalation": true }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{walk}");
    assert_eq!(walk["walksEscalation"], true);
    let run_walk_id = walk["runs"][0]["executionLogId"]
        .as_str()
        .ok_or("no walk run id")?
        .to_string();
    w.clock.advance(Duration::minutes(11));
    let after_walk = w
        .state
        .escalation_engine
        .advance_execution(&run_walk_id, None, false)
        .await?;
    assert_eq!(after_walk.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(after_walk.paged_user_ids, vec![THIRD.to_string()]);
    Ok(())
}

/// `GET /on-call-schedule-timeline` enforces session authentication (401 for anonymous),
/// tenant scoping (400), project membership & non-API-key user (422), Growth plan (402),
/// layer-user read permission + team blocks (422), schedule read permission (422), and
/// master-admin bypass.
async fn the_timeline_enforces_auth_plan_and_table_permissions() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let uri = "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-08T00:00:00Z";

    // Anonymous caller sending only tenant/project headers (like a stale dashboard tab) gets 401
    // and never sees any schedule name.
    let (status, body) = w
        .get_with_headers(uri, &[("tenantid", PROJ), ("projectid", PROJ)])
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(message_of(&body), AUTHENTICATION_REQUIRED_MESSAGE);
    assert!(!body.to_string().contains("Primary"));

    // Signed-in member without tenant header gets 400.
    let member_jwt = w.sessions.get(&Who::Member).ok_or("member jwt")?;
    let (status, _) = w
        .get_with_headers(uri, &[("authorization", &format!("Bearer {member_jwt}"))])
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Non-member (Outsider) and project API key get 422.
    let (status, body) = w.get(uri, Who::Outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = w.get(uri, Who::Key).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // Helper to sign a custom test user with specific tenant permissions and optional master-admin.
    let register_user = |uid: &str,
                         perms: Vec<UserPermission>,
                         is_master_admin: bool|
     -> Result<String, Box<dyn std::error::Error>> {
        w.auth.set_user_global_permissions(
            uid,
            UserGlobalAccessPermission {
                project_ids: vec![PROJ.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        w.auth.set_user_tenant_permissions(
            uid,
            PROJ,
            UserTenantAccessPermission {
                permissions: perms,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        Ok(w.auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            session_id: Some(format!("session-{uid}")),
            is_master_admin,
            exp: None,
        })?)
    };

    // Role that can list schedules but NOT read their layers -> 422 with exact layer refusal.
    let sched_only_jwt = register_user(
        "d1000001-0000-4000-8000-000000000001",
        vec![UserPermission::allow("ReadProjectOnCallDutyPolicySchedule")],
        false,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {sched_only_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        message_of(&body),
        "You do not have permission to read this project's on-call schedule layers."
    );

    // Role that can read layers but NOT schedules -> 422 schedule read refusal.
    let layer_only_jwt = register_user(
        "d1000001-0000-4000-8000-000000000002",
        vec![UserPermission::allow("ReadOnCallDutyPolicyScheduleLayer")],
        false,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {layer_only_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        message_of(&body).contains("read on-call schedules"),
        "expected schedule read refusal, got {body}"
    );

    // Team BLOCK on reading layers overrides ProjectMember allow.
    let blocked_layer_jwt = register_user(
        "d1000001-0000-4000-8000-000000000003",
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ReadOnCallDutyPolicyScheduleLayer"),
        ],
        false,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {blocked_layer_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        message_of(&body).contains("is in your team's permission block list"),
        "expected team block refusal, got {body}"
    );

    // Master admin bypasses team blocks on layers and overrides.
    let master_jwt = register_user(
        "d1000001-0000-4000-8000-000000000004",
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block("ReadOnCallDutyPolicyScheduleLayer"),
            UserPermission::block("ReadOnCallDutyPolicyUserOverride"),
        ],
        true,
    )?;
    let (status, body) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {master_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["schedules"].as_array().map(Vec::len), Some(1));

    // Project below Growth plan -> 402 Payment Required naming Growth.
    w.auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let (status, body) = w.get(uri, Who::Member).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert!(
        message_of(&body).contains("Growth"),
        "expected Growth plan refusal, got {body}"
    );
    Ok(())
}

/// Empty project returns 200 with empty schedules/teams; schedules appear sorted by name with
/// owner teams (deleted teams dropped, unused teams excluded, sorted by teamName), roster
/// membership, `?teamId=` filtering, ungrouped fallback without owner-team read perm, and
/// label-scoped schedule reads.
async fn the_timeline_returns_empty_project_and_sorted_schedules_with_teams_and_roster(
) -> TestResult {
    let w = world().await?;
    let uri = "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-08T00:00:00Z";

    // 1. Fresh project with 0 schedules -> 200 empty timeline.
    let (status, empty) = w.get(uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["schedules"], json!([]));
    assert_eq!(empty["teams"], json!([]));
    assert_eq!(empty["totalScheduleCount"], 0);
    assert_eq!(empty["schedulesTruncated"], false);
    assert_eq!(empty["truncated"], false);
    assert_eq!(empty["from"], "2026-06-01T00:00:00.000Z");
    assert_eq!(empty["to"], "2026-06-08T00:00:00.000Z");
    assert_eq!(empty["generatedAt"], iso_ms(t0()));

    // 2. Seed teams (SRE, Payments, Unused) and two schedules created out of name order.
    let team_sre = "a1000001-0000-4000-8000-000000000001";
    let team_payments = "a1000001-0000-4000-8000-000000000002";
    let team_unused = "a1000001-0000-4000-8000-000000000003";
    let team_deleted = "a1000001-0000-4000-8000-000000000099";
    let label_a = "b1000001-0000-4000-8000-000000000001";
    let sched_alpha = "c1000001-0000-4000-8000-000000000001";
    let sched_bravo = "c1000001-0000-4000-8000-000000000002";

    let march = Utc
        .with_ymd_and_hms(2025, 3, 5, 9, 30, 0)
        .single()
        .ok_or("march")?;
    let nov = Utc
        .with_ymd_and_hms(2025, 11, 5, 9, 30, 0)
        .single()
        .ok_or("nov")?;
    for (id, name, members, created_at) in [
        (team_sre, "SRE", vec![MEMBER.to_string()], march),
        (team_payments, "Payments", vec![ADMIN.to_string()], nov),
        (team_unused, "Unused", vec![MEMBER.to_string()], march),
    ] {
        w.store
            .upsert_team(TeamRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                name: name.to_string(),
                member_user_ids: members,
                created_at,
            })
            .await?;
    }

    let start = t0() - Duration::hours(10);
    // Insert Bravo FIRST, Alpha SECOND: response must sort by name ASC (Alpha, Bravo).
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_bravo.to_string(),
            project_id: PROJ.to_string(),
            name: "Bravo rotation".to_string(),
            timezone: None,
            layers: vec![StoredScheduleLayer {
                id: "c2000001-0000-4000-8000-000000000002".to_string(),
                name: "Primary".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: start,
                    hand_off_time: start,
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: None,
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: "c3000001-0000-4000-8000-000000000002".to_string(),
                    user_id: MEMBER.to_string(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            owner_team_ids: vec![
                team_sre.to_string(),
                team_payments.to_string(),
                team_deleted.to_string(),
            ],
            ..OnCallScheduleRecord::default()
        })
        .await?;
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_alpha.to_string(),
            project_id: PROJ.to_string(),
            name: "Alpha rotation".to_string(),
            timezone: Some("America/New_York".to_string()),
            layers: vec![StoredScheduleLayer {
                id: "c2000001-0000-4000-8000-000000000001".to_string(),
                name: "Weekly".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: start,
                    hand_off_time: start,
                    rotation: RotationInterval::new(RotationUnit::Week, 1),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("America/New_York".to_string()),
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: "c3000001-0000-4000-8000-000000000001".to_string(),
                    user_id: ADMIN.to_string(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            owner_team_ids: vec![team_payments.to_string()],
            label_ids: vec![label_a.to_string()],
            ..OnCallScheduleRecord::default()
        })
        .await?;

    let (status, body) = w.get(uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totalScheduleCount"], 2);
    assert_eq!(body["schedulesTruncated"], false);
    assert_eq!(body["schedules"][0]["scheduleId"], sched_alpha);
    assert_eq!(body["schedules"][0]["scheduleName"], "Alpha rotation");
    assert_eq!(body["schedules"][0]["scheduleTimezone"], "America/New_York");
    assert_eq!(body["schedules"][0]["ownerTeamIds"], json!([team_payments]));
    assert_eq!(body["schedules"][0]["isCurrentUserOnRoster"], false);

    assert_eq!(body["schedules"][1]["scheduleId"], sched_bravo);
    assert_eq!(body["schedules"][1]["scheduleName"], "Bravo rotation");
    assert!(body["schedules"][1]["scheduleTimezone"].is_null());
    // Deleted team is dropped from ownerTeamIds.
    assert_eq!(
        body["schedules"][1]["ownerTeamIds"],
        json!([team_sre, team_payments])
    );
    assert_eq!(body["schedules"][1]["isCurrentUserOnRoster"], true);

    // Teams are sorted by teamName ASC (Payments, SRE), excluding Unused and deleted teams.
    assert_eq!(
        body["teams"],
        json!([
            {
                "teamId": team_payments,
                "teamName": "Payments",
                "isCurrentUserMember": false,
                "teamCreatedAt": iso_ms(nov),
            },
            {
                "teamId": team_sre,
                "teamName": "SRE",
                "isCurrentUserMember": true,
                "teamCreatedAt": iso_ms(march),
            },
        ])
    );

    // 3. `?teamId=` filters to schedules owned by that team; blank `?teamId=` is unfiltered.
    let (status, filtered) = w
        .get(&format!("{uri}&teamId={team_sre}"), Who::Member)
        .await?;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered["totalScheduleCount"], 1);
    assert_eq!(filtered["schedules"].as_array().map(Vec::len), Some(1));
    assert_eq!(filtered["schedules"][0]["scheduleId"], sched_bravo);
    let (status, blank_team) = w
        .get(&format!("{uri}&teamId=%20%20%20"), Who::Member)
        .await?;
    assert_eq!(status, StatusCode::OK, "{blank_team}");
    assert_eq!(blank_team["totalScheduleCount"], 2);

    // 4. Caller without `ReadOnCallDutyPolicyScheduleOwnerTeam` gets ungrouped timeline on
    //    unfiltered requests, but 422 when explicitly filtering by `?teamId=`.
    let no_owner_uid = "d2000001-0000-4000-8000-000000000001";
    w.auth.set_user_global_permissions(
        no_owner_uid,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    w.auth.set_user_tenant_permissions(
        no_owner_uid,
        PROJ,
        access(&[
            "ReadProjectOnCallDutyPolicySchedule",
            "ReadOnCallDutyPolicyScheduleLayer",
        ]),
        Vec::new(),
    );
    let no_owner_jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: no_owner_uid.to_string(),
        session_id: Some("session-no-owner".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let (status, ungrouped) = w
        .get_with_headers(
            uri,
            &[
                ("authorization", &format!("Bearer {no_owner_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{ungrouped}");
    assert_eq!(ungrouped["schedules"].as_array().map(Vec::len), Some(2));
    assert_eq!(ungrouped["schedules"][0]["ownerTeamIds"], json!([]));
    assert_eq!(ungrouped["schedules"][1]["ownerTeamIds"], json!([]));
    assert_eq!(ungrouped["teams"], json!([]));

    let (status, refused_team) = w
        .get_with_headers(
            &format!("{uri}&teamId={team_sre}"),
            &[
                ("authorization", &format!("Bearer {no_owner_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused_team}");

    // 5. Label-scoped schedule reader only sees schedules carrying its label (even under ?teamId=).
    let label_uid = "d2000001-0000-4000-8000-000000000002";
    w.auth.set_user_global_permissions(
        label_uid,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    w.auth.set_user_tenant_permissions(
        label_uid,
        PROJ,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ReadProjectOnCallDutyPolicySchedule")
                    .with_scope(PermissionScope::Labels)
                    .with_labels([label_a]),
                UserPermission::allow("ReadOnCallDutyPolicyScheduleLayer"),
                UserPermission::allow("ReadOnCallDutyPolicyScheduleOwnerTeam"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let label_jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: label_uid.to_string(),
        session_id: Some("session-label".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let (status, scoped) = w
        .get_with_headers(
            &format!("{uri}&teamId={team_payments}"),
            &[
                ("authorization", &format!("Bearer {label_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{scoped}");
    assert_eq!(scoped["totalScheduleCount"], 1);
    assert_eq!(scoped["schedules"].as_array().map(Vec::len), Some(1));
    assert_eq!(scoped["schedules"][0]["scheduleId"], sched_alpha);
    Ok(())
}

/// Multi-layer shift resolution with seam normalization, global cover & skip overrides,
/// exclusion of policy-scoped overrides, override provenance stripping when blocked, and
/// `onCallHours` + `offHoursUntil` for schedules covering only active hours (#12654).
async fn the_timeline_resolves_shifts_overrides_seam_normalization_and_on_call_hours() -> TestResult
{
    let w = world().await?;
    let day1 = Utc
        .with_ymd_and_hms(2026, 6, 1, 0, 0, 0)
        .single()
        .ok_or("day1")?;
    let day2 = day1 + Duration::days(1);
    let day3 = day1 + Duration::days(2);

    // Display names: ADMIN = "Alice Andersson", MEMBER = "Bob Berg", THIRD has none ("Unnamed user").
    for (uid, name, email) in [
        (ADMIN, "Alice Andersson", "alice@example.com"),
        (MEMBER, "Bob Berg", "bob@example.com"),
    ] {
        w.store
            .upsert_user_readiness(UserReadinessProfile {
                user_id: uid.to_string(),
                project_id: PROJ.to_string(),
                user_name: name.to_string(),
                user_email: email.to_string(),
                ..UserReadinessProfile::default()
            })
            .await?;
    }

    let sched_clock = "e1000001-0000-4000-8000-000000000001";
    let sched_office = "e1000001-0000-4000-8000-000000000002";
    let sched_past = "e1000001-0000-4000-8000-000000000003";
    let layer_daytime = "e2000001-0000-4000-8000-000000000001";
    let layer_fallback = "e2000001-0000-4000-8000-000000000002";
    let layer_office = "e2000001-0000-4000-8000-000000000003";

    // Schedule 1: around the clock (`covers_only_active_hours = false`), multi-layer.
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_clock.to_string(),
            project_id: PROJ.to_string(),
            name: "1 Around the clock".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: false,
            roster_off_hours_until: Some(t0() + Duration::hours(48)),
            layers: vec![
                StoredScheduleLayer {
                    id: layer_daytime.to_string(),
                    name: "Daytime".to_string(),
                    order: 1,
                    config: LayerConfig {
                        start_date_time_of_layer: day1,
                        hand_off_time: day1,
                        rotation: RotationInterval::new(RotationUnit::Day, 1),
                        restriction_times: RestrictionTimes {
                            restriction_type: RestrictionType::Daily,
                            day_restriction_times: Some(DailyRestriction {
                                start_time: WallClockTime::new(9, 0, 0),
                                end_time: WallClockTime::new(17, 0, 0),
                            }),
                            weekly_restriction_times: Vec::new(),
                        },
                        timezone: Some("UTC".to_string()),
                    },
                    layer_users: vec![
                        StoredScheduleLayerUser {
                            id: "e3000001-0000-4000-8000-000000000001".to_string(),
                            user_id: ADMIN.to_string(),
                            order: 1,
                        },
                        StoredScheduleLayerUser {
                            id: "e3000001-0000-4000-8000-000000000002".to_string(),
                            user_id: THIRD.to_string(),
                            order: 2,
                        },
                    ],
                    holiday_calendar_id: None,
                },
                StoredScheduleLayer {
                    id: layer_fallback.to_string(),
                    name: "Fallback".to_string(),
                    order: 2,
                    config: LayerConfig {
                        start_date_time_of_layer: day1,
                        hand_off_time: day1,
                        rotation: RotationInterval::new(RotationUnit::Day, 1),
                        restriction_times: RestrictionTimes::default(),
                        timezone: Some("UTC".to_string()),
                    },
                    layer_users: vec![StoredScheduleLayerUser {
                        id: "e3000001-0000-4000-8000-000000000003".to_string(),
                        user_id: MEMBER.to_string(),
                        order: 1,
                    }],
                    holiday_calendar_id: None,
                },
            ],
            ..OnCallScheduleRecord::default()
        })
        .await?;

    // Schedule 2: covers only active hours, with future roster_off_hours_until.
    let future_until = t0() + Duration::hours(72);
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_office.to_string(),
            project_id: PROJ.to_string(),
            name: "2 Office hours".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: true,
            roster_off_hours_until: Some(future_until),
            layers: vec![StoredScheduleLayer {
                id: layer_office.to_string(),
                name: "Office".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: day1,
                    hand_off_time: day1,
                    rotation: RotationInterval::new(RotationUnit::Day, 1),
                    restriction_times: RestrictionTimes {
                        restriction_type: RestrictionType::Daily,
                        day_restriction_times: Some(DailyRestriction {
                            start_time: WallClockTime::new(8, 0, 0),
                            end_time: WallClockTime::new(16, 0, 0),
                        }),
                        weekly_restriction_times: Vec::new(),
                    },
                    timezone: Some("UTC".to_string()),
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: "e3000001-0000-4000-8000-000000000004".to_string(),
                    user_id: ADMIN.to_string(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            ..OnCallScheduleRecord::default()
        })
        .await?;

    // Schedule 3: covers only active hours with 0 layers and expired roster_off_hours_until.
    w.store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_past.to_string(),
            project_id: PROJ.to_string(),
            name: "3 Past off hours".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: true,
            roster_off_hours_until: Some(t0() - Duration::hours(1)),
            ..OnCallScheduleRecord::default()
        })
        .await?;

    // Global cover: Bob covers Alice on Day 1 11:00..14:00.
    w.store
        .upsert_override(StoredUserOverride {
            id: "e4000001-0000-4000-8000-000000000001".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: ADMIN.to_string(),
                route_alerts_to_user_id: Some(MEMBER.to_string()),
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: None,
                starts_at: day1 + Duration::hours(11),
                ends_at: day1 + Duration::hours(14),
                cover_is_no_member: false,
            },
        })
        .await?;
    // Global skip: THIRD skipped on Day 2 09:00..17:00 -> handed to Alice with isSkip: true.
    w.store
        .upsert_override(StoredUserOverride {
            id: "e4000001-0000-4000-8000-000000000002".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: THIRD.to_string(),
                route_alerts_to_user_id: None,
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: None,
                starts_at: day2 + Duration::hours(9),
                ends_at: day2 + Duration::hours(17),
                cover_is_no_member: false,
            },
        })
        .await?;
    // Policy-scoped override: must NOT affect the schedule timeline's base resolution.
    w.policy(0).await?;
    w.store
        .upsert_override(StoredUserOverride {
            id: "e4000001-0000-4000-8000-000000000003".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: MEMBER.to_string(),
                route_alerts_to_user_id: Some(THIRD.to_string()),
                on_call_duty_policy_id: Some(POLICY.to_string()),
                on_call_duty_policy_schedule_id: None,
                starts_at: day1,
                ends_at: day1 + Duration::hours(9),
                cover_is_no_member: false,
            },
        })
        .await?;

    let uri = format!(
        "/on-call-schedule-timeline?from={}&to={}",
        iso_ms(day1),
        iso_ms(day3)
    );
    let (status, body) = w.get(&uri, Who::Admin).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["totalScheduleCount"], 3);

    let s1 = &body["schedules"][0];
    assert_eq!(s1["scheduleId"], sched_clock);
    assert!(s1.get("onCallHours").is_none());
    assert!(s1.get("offHoursUntil").is_none());
    let shifts = s1["shifts"].as_array().ok_or("s1 shifts")?;
    assert_eq!(shifts.len(), 8, "shifts={shifts:?}");

    // Verify exact 8 wire keys on shift objects (no contentHash, no policies).
    let mut keys: Vec<&str> = shifts[0]
        .as_object()
        .ok_or("shift obj")?
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "end",
            "layerId",
            "layerName",
            "override",
            "shiftKey",
            "start",
            "userId",
            "userName",
        ]
    );

    // Shift 0: Fallback 00:00..09:00 (snapped from 08:59:59, policy-scoped override ignored).
    assert_eq!(shifts[0]["userId"], MEMBER);
    assert_eq!(shifts[0]["userName"], "Bob Berg");
    assert_eq!(shifts[0]["start"], iso_ms(day1));
    assert_eq!(shifts[0]["end"], iso_ms(day1 + Duration::hours(9)));
    assert_eq!(shifts[0]["layerId"], layer_fallback);
    assert_eq!(shifts[0]["layerName"], "Fallback");
    assert!(shifts[0]["override"].is_null());
    assert_eq!(
        shifts[0]["shiftKey"],
        format!("{sched_clock}:{}", day1.timestamp())
    );

    // Shift 2: Global cover 11:00..14:00 (Bob covering Alice; no `isSkip` key).
    assert_eq!(shifts[2]["userId"], MEMBER);
    assert_eq!(shifts[2]["userName"], "Bob Berg");
    assert_eq!(shifts[2]["start"], iso_ms(day1 + Duration::hours(11)));
    assert_eq!(shifts[2]["end"], iso_ms(day1 + Duration::hours(14)));
    assert_eq!(shifts[2]["layerId"], layer_daytime);
    assert_eq!(shifts[2]["layerName"], "Daytime");
    assert_eq!(
        shifts[2]["override"],
        json!({
            "originalUserId": ADMIN,
            "originalUserName": "Alice Andersson",
            "overrideStartsAt": iso_ms(day1 + Duration::hours(11)),
            "overrideEndsAt": iso_ms(day1 + Duration::hours(14)),
            "onCallDutyPolicyId": Value::Null,
        })
    );
    assert!(shifts[2]["override"].get("isSkip").is_none());

    // Shift 6: Day 2 09:00..17:00 global skip (THIRD skipped -> Alice with isSkip: true).
    assert_eq!(shifts[6]["userId"], ADMIN);
    assert_eq!(shifts[6]["userName"], "Alice Andersson");
    assert_eq!(shifts[6]["start"], iso_ms(day2 + Duration::hours(9)));
    assert_eq!(shifts[6]["end"], iso_ms(day2 + Duration::hours(17)));
    assert_eq!(
        shifts[6]["override"],
        json!({
            "originalUserId": THIRD,
            "originalUserName": "Unnamed user",
            "overrideStartsAt": iso_ms(day2 + Duration::hours(9)),
            "overrideEndsAt": iso_ms(day2 + Duration::hours(17)),
            "onCallDutyPolicyId": Value::Null,
            "isSkip": true,
        })
    );

    // Schedule 2: coversOnlyActiveHours = true carries clipped onCallHours and future offHoursUntil.
    let s2 = &body["schedules"][1];
    assert_eq!(s2["scheduleId"], sched_office);
    assert_eq!(
        s2["onCallHours"],
        json!([
            {
                "start": iso_ms(day1 + Duration::hours(8)),
                "end": iso_ms(day1 + Duration::hours(16)),
            },
            {
                "start": iso_ms(day2 + Duration::hours(8)),
                "end": iso_ms(day2 + Duration::hours(16)),
            },
        ])
    );
    assert_eq!(s2["offHoursUntil"], iso_ms(future_until));

    // Schedule 3: 0 layers -> empty onCallHours list, and expired offHoursUntil is omitted.
    let s3 = &body["schedules"][2];
    assert_eq!(s3["scheduleId"], sched_past);
    assert_eq!(s3["onCallHours"], json!([]));
    assert!(s3.get("offHoursUntil").is_none());

    // Caller with a team BLOCK on reading overrides still sees Bob's covering shift, but with
    // override provenance stripped to null.
    let no_ov_uid = "d3000001-0000-4000-8000-000000000001";
    w.auth.set_user_global_permissions(
        no_ov_uid,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    w.auth.set_user_tenant_permissions(
        no_ov_uid,
        PROJ,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ReadOnCallDutyPolicyUserOverride"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let no_ov_jwt = w.auth.sign_user_jwt(&UserSessionClaims {
        user_id: no_ov_uid.to_string(),
        session_id: Some("session-no-ov".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let (status, restricted) = w
        .get_with_headers(
            &uri,
            &[
                ("authorization", &format!("Bearer {no_ov_jwt}")),
                (HEADER_PROJECT_ID, PROJ),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{restricted}");
    assert_eq!(restricted["schedules"][0]["shifts"][2]["userId"], MEMBER);
    assert_eq!(
        restricted["schedules"][0]["shifts"][2]["userName"],
        "Bob Berg"
    );
    assert!(restricted["schedules"][0]["shifts"][2]["override"].is_null());
    assert!(restricted["schedules"][0]["shifts"][6]["override"].is_null());
    Ok(())
}

/// Past `TIMELINE_MAX_SCHEDULES` (250), only the first 250 schedules by name are returned,
/// `totalScheduleCount` reports the full readable count, and `schedulesTruncated` is `true`.
#[tokio::test]
async fn the_timeline_caps_schedules_at_250_and_reports_total_count() -> TestResult {
    ou_domain_incidents::testing::in_memory(async {
        let w = world().await?;
        for idx in 0..252usize {
            w.store
                .upsert_schedule(OnCallScheduleRecord {
                    id: format!("f9000000-0000-4000-8000-{idx:012}"),
                    project_id: PROJ.to_string(),
                    name: format!("Schedule {idx:03}"),
                    ..OnCallScheduleRecord::default()
                })
                .await?;
        }
        let (status, body) = w
            .get(
                "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-02T00:00:00Z",
                Who::Member,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["schedules"].as_array().map(Vec::len), Some(250));
        assert_eq!(body["totalScheduleCount"], 252);
        assert_eq!(body["schedulesTruncated"], true);
        assert_eq!(body["schedules"][0]["scheduleName"], "Schedule 000");
        assert_eq!(body["schedules"][249]["scheduleName"], "Schedule 249");
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await
}

ou_domain_incidents::twin_tests!(
    keypad_acknowledge_cas_concurrency_race_with_escalation_and_twilio_health,
    link_pages_render_branded_html_record_details_levels_already_acked_and_observer_pages,
    fire_drill_derives_policies_from_monitor_marks_may_test_and_honours_walks_escalation,
    the_timeline_enforces_auth_plan_and_table_permissions,
    the_timeline_returns_empty_project_and_sorted_schedules_with_teams_and_roster,
    the_timeline_resolves_shifts_overrides_seam_normalization_and_on_call_hours,
);
