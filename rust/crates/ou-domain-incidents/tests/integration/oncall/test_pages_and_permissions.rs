use super::*;
use ou_notifications::{set_installation_brand, InstallationBrand};

// ============================================================================
// Test pages answered from the On-Call app (OnCallTestPageAPI.ts)
// ============================================================================

const TEST_PAGE_MESSAGE_NOT_FOUND: &str = "This test page was not found. It may have been sent to you in another project, or to somebody else.";

async fn a_test_page_is_acknowledged_only_by_its_own_person_signed_in() -> TestResult {
    let w = world().await?;
    let (run, message) = w.test_page_to(MEMBER).await?;
    let uri = format!("/on-call-test-page/acknowledge/{message}");

    // Nobody signed in: answered 401, as an expired session is.
    let (status, body) = w.post(&uri, Who::Anonymous, json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // Somebody else's message, even an admin's: as if there were none.
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), TEST_PAGE_MESSAGE_NOT_FOUND);
    let (status, body) = w.post(&uri, Who::Key, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    // A credential that may not write acknowledges nothing, before anything is read.
    let (status, body) = w.post(&uri, Who::ReadOnlyAdmin, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), READ_ONLY);
    assert_eq!(w.run(&run).await?.status, OnCallDutyPolicyStatus::Executing);
    assert!(w.run(&run).await?.acknowledged_at.is_none());

    // Whether it is acknowledged is the person's own to ask, as a signed-in member.
    let (status, body) = w.get(&uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "isAcknowledged": false }));
    let (status, body) = w.get(&uri, Who::Admin).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), TEST_PAGE_MESSAGE_NOT_FOUND);
    let (status, _) = w.get(&uri, Who::Anonymous).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The person's own message: acknowledged, then acknowledged already.
    let (status, body) = w.post(&uri, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "answer": "Acknowledged" }));
    let acknowledged = w.run(&run).await?;
    assert_eq!(
        acknowledged.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    assert_eq!(
        acknowledged.acknowledged_by_user_id.as_deref(),
        Some(MEMBER)
    );
    let (status, body) = w.post(&uri, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "answer": "AlreadyAcknowledged" }));
    let (status, body) = w.get(&uri, Who::Member).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "isAcknowledged": true }));
    Ok(())
}

async fn a_test_page_is_written_before_it_is_sent_and_says_whom_it_reached() -> TestResult {
    let w = world().await?;
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Admin,
            json!({ "userId": MEMBER }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["pagedCount"], 1);
    let run_id = sent["executionLogId"].as_str().ok_or("no run")?;
    // Node's rows (startTestPage, startUserNotificationRuleExecution): the run pages the
    // person; their line and their page are written before the page goes out, and the
    // dispatcher's notification on the page is what the answer names.
    let run = w.run(run_id).await?;
    assert_eq!(run.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(
        run.status_message,
        "Test page sent to 1 person. Waiting for them to acknowledge it."
    );
    assert_eq!(run.user_notification_event_count, 1);
    assert_eq!(
        lines_of(&w, run_id, MEMBER).await?,
        [("Notification Sent".to_string(), "Alert Sent".to_string())]
    );
    let pages = w.pages(run_id).await?;
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].status, UserNotificationExecutionStatus::Scheduled);
    let message = first_message(&w, run_id, MEMBER).await?;
    assert_eq!(message.user_on_call_log_id, pages[0].id);
    assert_eq!(sent["userOnCallLogTimelineId"], json!(message.id));

    // A page that could not go out: the person's page and line are errors, and the run
    // reached nobody, saying so in Node's words.
    w.dispatcher.set_user_undeliverable(THIRD, true);
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Admin,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["pagedCount"], 0);
    let run_id = sent["executionLogId"].as_str().ok_or("no run")?;
    let run = w.run(run_id).await?;
    assert_eq!(
        serde_json::to_value(run.status)?,
        "Execution Completed - No One Notified"
    );
    assert_eq!(
        run.status_message,
        "Test page reached nobody. Each person's line says why."
    );
    assert_eq!(run.user_notification_event_count, 0);
    assert_eq!(
        lines_of(&w, run_id, THIRD).await?,
        [(
            "Error".to_string(),
            "The page to this person could not go out.".to_string()
        )]
    );
    assert_eq!(
        w.pages(run_id).await?[0].status,
        UserNotificationExecutionStatus::Error
    );
    Ok(())
}

async fn a_test_page_result_is_read_only_of_a_test_page_by_who_may_read_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;

    // A real page is no test page, whoever asks.
    let real = w.start(INCIDENT).await?;
    let (status, body) = w
        .get(
            &format!("/on-call-test-page/result/{}", real.id),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Test page not found.");
    let (status, body) = w
        .get(
            &format!("/on-call-test-page/result/{}", Uuid::new_v4()),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Test page not found.");
    let (status, body) = w
        .get("/on-call-test-page/result/not-an-id", Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "executionLogId is required.");

    // A test page to the responder: read by them (it paged them), by who may read the
    // project's execution logs, and by nobody else.
    let (run, _) = w.test_page_to(RESPONDER).await?;
    let uri = format!("/on-call-test-page/result/{run}");
    for who in [Who::Responder, Who::Admin, Who::Viewer, Who::Member] {
        let (status, body) = w.get(&uri, who).await?;
        assert_eq!(status, StatusCode::OK, "{who:?}: {body}");
        assert_eq!(body["executionLogId"], run.as_str());
        assert_eq!(body["kind"], "Member");
    }
    let (status, body) = w.get(&uri, Who::Editor).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    // A project API key sends no test page, and reads none: the route is a person's.
    let (status, body) = w.get(&uri, Who::Key).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, _) = w.get(&uri, Who::Outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Who sent a test of a policy reads its result, though it paged somebody else.
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let policy_test = sent["executionLogId"].as_str().ok_or("no run")?.to_string();
    assert_eq!(
        w.run(&policy_test).await?.started_by_user_id.as_deref(),
        Some(ADMIN)
    );
    let (status, body) = w
        .get(
            &format!("/on-call-test-page/result/{policy_test}"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

// ============================================================================
// Credentials that may not write (DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite)
// ============================================================================

async fn a_read_only_credential_sends_no_test_page_and_saves_no_ladder() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let ladder =
        json!({ "steps": [{ "startAfterMinutes": 0, "methodType": "SMS", "methodId": null }] });
    let writes: [(&str, Value); 7] = [
        ("/on-call-test-page/preview", json!({ "userId": MEMBER })),
        ("/on-call-test-page/page-person", json!({ "userId": ADMIN })),
        (
            "/on-call-test-page/page-policy",
            json!({ "onCallDutyPolicyId": POLICY }),
        ),
        (
            "/on-call-test-page/fire-drill/preview",
            json!({ "monitorId": INCIDENT, "onCallDutyPolicyIds": [POLICY] }),
        ),
        (
            "/on-call-test-page/fire-drill/start",
            json!({ "monitorId": INCIDENT, "onCallDutyPolicyIds": [POLICY] }),
        ),
        (
            "/paging-ladder/apply-default",
            json!({ "userIds": [MEMBER] }),
        ),
        ("/paging-ladder/apply", ladder.clone()),
    ];
    for (uri, body) in writes {
        let (status, answer) = w.post(uri, Who::ReadOnlyAdmin, body).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {answer}");
        assert_eq!(message_of(&answer), READ_ONLY, "{uri}");
    }
    assert_eq!(w.runs_started().await?, 0);
    assert!(w.dispatcher.sent().is_empty());
    assert!(w
        .store
        .get_user_paging_ladder(PROJ, ADMIN)
        .await?
        .is_empty());

    // A ladder is somebody's: a project API key saves none, and a non-member none either.
    for who in [Who::Key, Who::ReadOnlyKey] {
        let (status, answer) = w.post("/paging-ladder/apply", who, ladder.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(message_of(&answer), NOT_AUTHORIZED);
    }
    let (status, answer) = w
        .post("/paging-ladder/apply", Who::Outsider, ladder.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&answer), NOT_AUTHORIZED);
    Ok(())
}

/// Regression test for `#16609` (`R3-T7-12`):
/// Read-only credentials (`is_read_only_credential = true`) are rejected with `422`
/// (`READ_ONLY_CREDENTIAL_MESSAGE`) on all 4 mutating page/reminder routes:
/// `POST /on-call-page/pass-on/{recordType}/{recordId}`,
/// `POST /on-call-page/acknowledge/{recordType}/{recordId}`,
/// `POST /on-call-page/seen/{recordType}/{recordId}`, and
/// `POST /on-call-readiness/send-setup-reminder`.
async fn a_read_only_credential_is_refused_on_page_writes_and_setup_reminders() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[ADMIN]).await?;
    let run = w.start(INCIDENT).await?;
    let before_sent = w.dispatcher.sent().len();

    let writes: [(&str, Value); 4] = [
        (
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            json!({ "reason": "stepping away" }),
        ),
        (
            &format!("/on-call-page/acknowledge/incident/{INCIDENT}"),
            json!({}),
        ),
        (
            &format!("/on-call-page/seen/incident/{INCIDENT}"),
            json!({}),
        ),
        (
            "/on-call-readiness/send-setup-reminder",
            json!({ "userIds": [MEMBER] }),
        ),
    ];
    for (uri, body) in writes {
        let (status, answer) = w.post(uri, Who::ReadOnlyAdmin, body).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {answer}");
        assert_eq!(message_of(&answer), READ_ONLY, "{uri}");
    }
    // Zero side effects: execution log stays unacknowledged and zero reminder emails sent.
    let after = w.run(&run.id).await?;
    assert_eq!(after.status, OnCallDutyPolicyStatus::Executing);
    assert!(after.acknowledged_at.is_none());
    assert_eq!(w.dispatcher.sent().len(), before_sent);
    Ok(())
}

// ============================================================================
// Permissions, as Node names them (Types/Permission.ts and each model's lists)
// ============================================================================

const TEST_POLICY_NOT_ALLOWED: &str =
    "You can test an on-call policy you can edit. Ask a Project Admin, or an owner of the policy.";
const FIRE_DRILL_NOT_ALLOWED: &str = "A fire drill tests every on-call policy this failure pages, so it needs you to be able to test each of them: that is, to edit them. Ask a Project Admin, or the policies' owners.";
const HOLIDAY_CALENDAR_NOT_FOUND: &str =
    "Holiday calendar not found, or you do not have access to it.";

async fn time_logs_and_schedule_layers_ask_their_tables_permissions() -> TestResult {
    let w = world().await?;
    let range = json!({ "startsAt": t0() - Duration::days(1), "endsAt": t0() });
    // A Viewer reads the project's time logs; a member who reads only incidents does not.
    let (status, body) = w
        .post(
            "/on-call-duty-policy-time-log/minutes-by-user",
            Who::Viewer,
            range.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .post(
            "/on-call-duty-policy-time-log/minutes-by-user",
            Who::Responder,
            range,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read this project's on-call time logs."
    );

    // A project member changes the turn order of a schedule's layer; who may only edit
    // policies may not even read the schedule.
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let mut save = unchanged_layers(&schedule)?;
    if let Some(users) = save["layers"][0]["users"].as_array_mut() {
        users.reverse();
    }
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");
    let (status, body) = w.post(&uri, Who::Editor, save.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read on-call schedules. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, On-Call Admin, On-Call Member, On-Call Viewer, Read On-Call Schedule."
    );
    let (status, body) = w.post(&uri, Who::Member, save).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["movedLayerUsers"], 2);
    Ok(())
}

async fn acting_on_another_member_asks_who_may_send_them_a_setup_reminder() -> TestResult {
    let w = world().await?;
    w.readiness(THIRD).await?;

    // A setup reminder, a test page and its preview for somebody else: an on-call admin may,
    // a project member may not - told in the router's one sentence.
    let (status, body) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::Member,
            json!({ "userIds": [THIRD] }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, body) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Member,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, body) = w
        .post(
            "/on-call-test-page/preview",
            Who::Member,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    assert!(w.dispatcher.sent().is_empty());

    let (status, body) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::OnCallAdmin,
            json!({ "userIds": [THIRD] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .post(
            "/on-call-test-page/page-person",
            Who::OnCallAdmin,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .post(
            "/on-call-test-page/preview",
            Who::OnCallAdmin,
            json!({ "userId": THIRD }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kind"], "Member");
    assert_eq!(body["people"][0]["userId"], THIRD);

    // Anyone tests themselves.
    let (status, body) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Responder,
            json!({ "userId": RESPONDER }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

async fn a_policy_is_tested_by_who_may_edit_it_and_only_in_its_project() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[THIRD]).await?;
    w.foreign_policy().await?;
    w.drill_monitor(&[POLICY]).await?;

    // A Viewer may not edit the policy, so tests and previews none of it.
    let test = json!({ "onCallDutyPolicyId": POLICY });
    let (status, body) = w
        .post("/on-call-test-page/page-policy", Who::Viewer, test.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), TEST_POLICY_NOT_ALLOWED);
    let (status, body) = w
        .post("/on-call-test-page/preview", Who::Viewer, test.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), TEST_POLICY_NOT_ALLOWED);
    let drill = json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY });
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Viewer,
            drill.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), FIRE_DRILL_NOT_ALLOWED);

    // Another project's policy is answered as one the caller may not reach, and nothing pages.
    let foreign = json!({ "onCallDutyPolicyId": FOREIGN_POLICY });
    let (status, body) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            foreign.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let (status, body) = w
        .post("/on-call-test-page/preview", Who::Admin, foreign)
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    // Another project's policy that a monitor names is never paged: a failure that names no
    // other has nobody to page.
    w.drill_monitor(&[FOREIGN_POLICY]).await?;
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            drill.clone(),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(w.runs_started().await?, 0);
    assert!(w.dispatcher.sent().is_empty());

    // A project member may edit policies, so tests one, and drills it: the policy of another
    // project named next to it does not keep them from it, and is not paged.
    w.drill_monitor(&[POLICY, FOREIGN_POLICY]).await?;
    let (status, body) = w
        .post("/on-call-test-page/page-policy", Who::Member, test)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagedUserIds"], json!([THIRD]));
    // Immediately drilling the same policy inside its 5-minute window is rate-limited (429);
    // once the window clears (fresh cache), the member can start the drill.
    let (status_rl, _) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Member,
            drill.clone(),
        )
        .await?;
    assert_eq!(status_rl, StatusCode::TOO_MANY_REQUESTS);
    let fresh_cache = Arc::new(LocalCacheBackend::new(64));
    w.state.set_cache(
        Arc::clone(&fresh_cache) as Arc<dyn CacheBackend>,
        fresh_cache,
    );
    let (status, body) = w
        .post("/on-call-test-page/fire-drill/start", Who::Member, drill)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["startedByUserId"], MEMBER);
    assert_eq!(w.runs_started_in(OTHER_PROJ).await?, 0);
    Ok(())
}

/// Whoever may not do it hears that, and not what their request lacks.
async fn who_may_ask_comes_before_what_a_request_lacks() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    let of_third = json!({ "userId": THIRD });
    let of_a_policy = json!({ "policyId": POLICY });
    let nothing = json!({});
    for (uri, who, body, says) in [
        ("/on-call-test-page/preview", Who::Member, &of_third, NOT_AUTHORIZED),
        ("/on-call-test-page/page-person", Who::Member, &of_third, NOT_AUTHORIZED),
        ("/on-call-test-page/preview", Who::Viewer, &of_a_policy, TEST_POLICY_NOT_ALLOWED),
        ("/on-call-test-page/page-policy", Who::Viewer, &of_a_policy, TEST_POLICY_NOT_ALLOWED),
        ("/on-call-readiness/send-setup-reminder", Who::Member, &nothing, NOT_AUTHORIZED),
        ("/paging-ladder/apply", Who::Member, &of_third, "You can change your own ladder. To change a member's, ask a Project Admin, or someone who may edit members' notification rules."),
        ("/paging-ladder/apply-default", Who::Member, &nothing, "Only a Project Admin, or someone who may edit members' notification rules, can apply the project's default ladder to members."),
    ] {
        let (status, answer) = w.send(Method::POST, uri, who, Some(body.clone())).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {answer}");
        assert_eq!(message_of(&answer), says, "{uri}");
    }
    Ok(())
}

async fn a_ladder_and_a_holiday_calendar_ask_who_may_change_them() -> TestResult {
    let w = world().await?;
    for person in [THIRD, MEMBER] {
        w.people.add_methods(PROJ, person, &["SMS"]).await?;
    }
    let ladder = |user: &str| json!({ "userId": user, "steps": [{ "startAfterMinutes": 0, "methodType": "SMS", "methodId": null }] });
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Member, ladder(THIRD))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You can change your own ladder. To change a member's, ask a Project Admin, or someone who may edit members' notification rules."
    );
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Admin, ladder("somebody"))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "The member to save a ladder for is not one OneUptime knows. Open their page under Users, then save again."
    );
    assert!(w
        .store
        .get_user_paging_ladder(PROJ, THIRD)
        .await?
        .is_empty());
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Admin, ladder(THIRD))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(w.store.get_user_paging_ladder(PROJ, THIRD).await?.len(), 1);
    let (status, body) = w
        .post("/paging-ladder/apply", Who::Member, ladder(MEMBER))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A calendar the caller may not update is answered as missing; a member updates it.
    w.calendar(Some("https://calendar.example.com/holidays.ics"))
        .await?;
    let uri = format!("/holiday-calendar/{CALENDAR}/read-now");
    let (status, body) = w.post(&uri, Who::Viewer, json!({})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), HOLIDAY_CALENDAR_NOT_FOUND);
    let (status, body) = w
        .post(
            "/holiday-calendar/not-an-id/read-now",
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), HOLIDAY_CALENDAR_NOT_FOUND);
    // Every team's schedules can follow it, so a role that reaches some of them changes none.
    w.member_holds(&[UserPermission::allow("OnCallMember").with_scope(PermissionScope::Owned)]);
    let (status, body) = w.post(&uri, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(message_of(&body), "Holiday calendars are shared by the whole project, and your permission covers only some of its on-call schedules. Someone whose permission covers every on-call schedule can add or change holiday calendars.");
    w.member_holds(&[UserPermission::allow("OnCallMember")]);
    let (status, body) = w.post(&uri, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

// ============================================================================
// Wire values, in Node's words (UserNotificationExecutionStatus.ts,
// OnCalDutyExecutionLogTimelineStatus.ts)
// ============================================================================

async fn pages_and_lines_are_stored_in_nodes_words() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let first = w.start(INCIDENT).await?;
    // The run's line that pages MEMBER, then their page, as Node writes them before the page
    // goes out (startUserNotificationRuleExecution); the dispatcher, handed the page only
    // once it is written, wrote its notification on it.
    assert_eq!(
        lines_of(&w, &first.id, MEMBER).await?,
        [("Notification Sent".to_string(), "Alert Sent".to_string())]
    );
    let pages = w.pages(&first.id).await?;
    assert_eq!(pages.len(), 1);
    assert_eq!(serde_json::to_value(pages[0].status)?, "Scheduled");
    assert_eq!(pages[0].status_message.as_deref(), Some("Scheduled."));
    let message = first_message(&w, &first.id, MEMBER).await?;
    assert_eq!(message.user_on_call_log_id, pages[0].id);
    assert_eq!(message.status, "Sent");

    // A second run about the same incident finds MEMBER paged already: their page is merged
    // into the first, sends nothing, and its line names the policy paging them.
    let second = w.start(INCIDENT).await?;
    let merged = w.pages(&second.id).await?;
    assert_eq!(merged.len(), 1);
    assert_eq!(serde_json::to_value(merged[0].status)?, "Already Paged");
    assert_eq!(
        merged[0].merged_into_user_on_call_log_id.as_deref(),
        Some(pages[0].id.as_str())
    );
    assert_eq!(
        merged[0].status_message.as_deref(),
        Some("Already paged about this by Primary, so not paged again.")
    );
    assert_eq!(
        lines_of(&w, &second.id, MEMBER).await?,
        [(
            "Already Paged".to_string(),
            "Already paged about this by Primary, so not paged again.".to_string()
        )]
    );
    assert!(w.messages(&second.id, MEMBER).await?.is_empty());
    assert_eq!(w.dispatcher.sent().len(), 1);

    // MEMBER passes the first run on: their page says so, and THIRD is paged.
    w.state
        .escalation_engine
        .pass_on_execution(&first.id, MEMBER, None)
        .await?;
    let pages = w.pages(&first.id).await?;
    let member_page = pages
        .iter()
        .find(|p| p.user_id == MEMBER)
        .ok_or("no page")?;
    assert_eq!(serde_json::to_value(member_page.status)?, "Passed On");
    assert_eq!(
        member_page.status_message.as_deref(),
        Some("Escalated: could not take this page.")
    );
    assert_eq!(line_statuses(&w, &first.id, MEMBER).await?, ["Passed On"]);

    // THIRD acknowledges a minute later: their page is completed, with when it was acknowledged.
    let acknowledged_at = t0() + Duration::minutes(1);
    w.clock.set(acknowledged_at);
    w.state
        .escalation_engine
        .acknowledge_execution(&first.id, THIRD)
        .await?;
    let pages = w.pages(&first.id).await?;
    let third_page = pages.iter().find(|p| p.user_id == THIRD).ok_or("no page")?;
    let wire = serde_json::to_value(third_page)?;
    assert_eq!(wire["status"], "Completed");
    let answered = "Incident acknowledged by a member";
    assert_eq!(wire["statusMessage"], answered);
    assert_eq!(wire["acknowledgedAt"], json!(acknowledged_at));
    assert_eq!(
        lines_of(&w, &first.id, THIRD).await?,
        [(
            "Successfully Acknowledged".to_string(),
            answered.to_string()
        )]
    );

    // A page that cannot be delivered is an error, and its line says it did not go out.
    w.dispatcher.set_user_undeliverable(MEMBER, true);
    let third = w.start("99999999-9999-4999-8999-999999999992").await?;
    let pages = w.pages(&third.id).await?;
    let failed = pages
        .iter()
        .find(|p| p.user_id == MEMBER)
        .ok_or("no page")?;
    assert_eq!(serde_json::to_value(failed.status)?, "Error");
    assert_eq!(
        failed.status_message.as_deref(),
        Some("The page to this person on level 'Level 1' could not go out.")
    );
    assert_eq!(
        lines_of(&w, &third.id, MEMBER).await?,
        [(
            "Error".to_string(),
            "The page to this person on level 'Level 1' could not go out.".to_string()
        )]
    );
    Ok(())
}

async fn a_server_that_cannot_page_says_no_page_went_out() -> TestResult {
    let w = world_that_cannot_page().await?;
    // A test page is written, not sent; the run says it reached nobody, and no notification
    // is said to have gone out.
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-person",
            Who::Admin,
            json!({ "userId": MEMBER }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["pagedCount"], 0);
    assert_eq!(sent["userOnCallLogTimelineId"], Value::Null);
    let run_id = sent["executionLogId"].as_str().ok_or("no run")?;
    let run = w.run(run_id).await?;
    assert_eq!(
        run.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert_eq!(
        run.status_message,
        "Test page reached nobody. Each person's line says why."
    );
    assert!(w.messages(run_id, MEMBER).await?.is_empty());
    assert_eq!(
        w.pages(run_id).await?[0].status,
        UserNotificationExecutionStatus::Error
    );

    // A policy's run: no level's page goes out, so each level reached nobody and the run
    // moves on at once, each page and its line an error.
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    for (user, level) in [(MEMBER, "Level 1"), (THIRD, "Level 2")] {
        assert_eq!(
            lines_of(&w, &run.id, user).await?,
            [(
                "Error".to_string(),
                format!("The page to this person on level '{level}' could not go out.")
            )]
        );
    }
    let pages = w.pages(&run.id).await?;
    assert_eq!(pages.len(), 2);
    assert!(pages
        .iter()
        .all(|page| page.status == UserNotificationExecutionStatus::Error));

    // A holiday calendar's link is not read: the calendar says so, as Node writes a link it
    // could not reach, and is read again in an hour.
    w.calendar(Some("https://calendar.example.com/holidays.ics"))
        .await?;
    let (status, body) = w
        .post(
            &format!("/holiday-calendar/{CALENDAR}/read-now"),
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["lastReadError"], "Unreachable");
    assert_eq!(body["lastReadAt"], Value::Null);
    assert_eq!(body["nextReadAt"], json!(t0() + Duration::minutes(60)));
    Ok(())
}

/// A pager that says itself what became of each page it is handed: it finds the page,
/// written before it is handed over, and writes it as started - then answers that it did
/// not go out.
#[derive(Debug)]
struct PagerThatSaysWhy {
    store: Arc<dyn OnCallStore>,
}

#[async_trait]
impl NotificationDispatcher for PagerThatSaysWhy {
    async fn dispatch_page(
        &self,
        _project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        _message: &str,
    ) -> Result<bool, DomainError> {
        let mut page = self
            .store
            .list_pages_of_run(execution_log_id)
            .await?
            .into_iter()
            .find(|page| page.user_id == user_id)
            .ok_or_else(|| DomainError::Internal("The page is not written.".to_string()))?;
        page.status = UserNotificationExecutionStatus::Started;
        self.store.upsert_user_on_call_log(page).await?;
        Ok(false)
    }

    async fn dispatch_setup_reminder(
        &self,
        _project_id: &str,
        _person: &PersonReadiness,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<Vec<HolidayDates>, CalendarReadFailure> {
        Ok(calendar.holidays.clone())
    }
}

async fn a_pager_that_says_why_a_page_did_not_go_out_is_left_to_say_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let pager = Arc::new(PagerThatSaysWhy {
        store: w.store.clone(),
    });
    let engine = EscalationEngine::new(w.store.clone(), pager, w.clock.clone());
    let (run, started) = engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    // Neither page went out, so each level reached nobody; what became of each page is the
    // pager's to say.
    assert!(started.paged_user_ids.is_empty());
    assert_eq!(started.skipped_rule_ids, [RULE_1, RULE_2]);
    for user in [MEMBER, THIRD] {
        let page = w
            .pages(&run.id)
            .await?
            .into_iter()
            .find(|page| page.user_id == user)
            .ok_or("no page")?;
        assert_eq!(page.status, UserNotificationExecutionStatus::Started);
        assert_eq!(
            lines_of(&w, &run.id, user).await?,
            [(
                "Executing".to_string(),
                "Sending notification to user.".to_string()
            )]
        );
    }
    Ok(())
}

/// What a link in a message opens shows the installation's own logo, or its name where it has no
/// logo, and names it in what it says.
async fn the_page_of_a_link_shows_the_installation_s_logo_and_name() -> TestResult {
    let w = world().await?;
    let (_, message) = w.test_page_to(MEMBER).await?;
    let token = w.page_token(&message)?;
    let links = "/user-notification-log-timeline";
    let test_page = format!("{links}/acknowledge-page/{message}?pageToken={token}");
    let removed = format!("{links}/pass-on-page/{}", Uuid::new_v4());

    let own = |logo: Option<&str>| InstallationBrand {
        product_name: Some("Acme & Sons".to_string()),
        logo_url: logo.map(str::to_string),
        icon_url: Some("/api/branding/favicon".to_string()),
    };
    let logo = r#"<img src="/api/branding/logo" alt="Acme &amp; Sons">"#;
    for (brand, name, at_the_top) in [
        (InstallationBrand::default(), "OneUptime", "OneUptime"),
        (own(None), "Acme &amp; Sons", "Acme &amp; Sons"),
        (own(Some("/api/branding/logo")), "Acme &amp; Sons", logo),
    ] {
        let has_icon = brand.icon_url.is_some();
        set_installation_brand(Arc::new(move || brand.clone()));
        for (page, says) in [
            (&test_page, format!("you received this {name} test page.")),
            (
                &removed,
                format!("or open {name} to see what is paging you."),
            ),
            (&removed, format!(">Open {name}</a>")),
        ] {
            let (_, answer) = w.get(page, Who::Anonymous).await?;
            let html = answer.as_str().ok_or("expected HTML")?;
            assert!(html.contains(&says), "{says}: {html}");
            let top = format!(r#"data-testid="product-logo">{at_the_top}</div>"#);
            assert!(html.contains(&top), "{top}: {html}");
            assert_eq!(html.contains("OneUptime"), name == "OneUptime", "{html}");
            let icon = r#"<link rel="icon" href="/api/branding/favicon">"#;
            assert_eq!(html.contains(icon), has_icon, "{html}");
        }
    }
    Ok(())
}

ou_domain_incidents::twin_tests!(
    a_test_page_is_acknowledged_only_by_its_own_person_signed_in,
    a_test_page_is_written_before_it_is_sent_and_says_whom_it_reached,
    a_test_page_result_is_read_only_of_a_test_page_by_who_may_read_it,
    a_read_only_credential_sends_no_test_page_and_saves_no_ladder,
    a_read_only_credential_is_refused_on_page_writes_and_setup_reminders,
    time_logs_and_schedule_layers_ask_their_tables_permissions,
    a_policy_is_tested_by_who_may_edit_it_and_only_in_its_project,
    who_may_ask_comes_before_what_a_request_lacks,
    a_ladder_and_a_holiday_calendar_ask_who_may_change_them,
    pages_and_lines_are_stored_in_nodes_words,
    a_pager_that_says_why_a_page_did_not_go_out_is_left_to_say_it,
    a_server_that_cannot_page_says_no_page_went_out,
    acting_on_another_member_asks_who_may_send_them_a_setup_reminder,
    the_page_of_a_link_shows_the_installation_s_logo_and_name,
);
