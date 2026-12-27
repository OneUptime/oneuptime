use super::*;

// ============================================================================
// The on-call reads and page links, answering what they cannot find
// ============================================================================

async fn on_duty_lists_only_the_policies_that_page_the_caller() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: "22222222-2222-4222-8222-222222222298".to_string(),
            project_id: PROJ.to_string(),
            name: "Nights".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    let (status, body) = w
        .get(
            "/on-call-duty-policy/current-on-duty-escalation-policies",
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["evaluatedAt"], json!(t0()));
    assert_eq!(
        body["onCallDutyPolicies"],
        json!([{
            "projectId": PROJ,
            "policyId": POLICY,
            "policyName": "Primary",
            "escalationRuleIds": [RULE_1],
        }])
    );
    assert_eq!(
        body["escalationRulesByUser"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        body["escalationRulesByUser"][0]["onCallDutyPolicy"]["_id"],
        POLICY
    );
    assert_eq!(
        body["escalationRulesByUser"][0]["onCallDutyPolicy"]["name"],
        "Primary"
    );
    assert!(body["escalationRulesByTeam"].is_array());
    assert!(body["escalationRulesBySchedule"].is_array());
    Ok(())
}

async fn readiness_reads_list_whom_they_find_in_order() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.store
        .upsert_team(TeamRecord {
            id: TEAM.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            member_user_ids: vec![THIRD.to_string()],
            created_at: t0(),
        })
        .await?;
    w.schedule(&[ADMIN]).await?;
    level_of(
        &w,
        RULE_1,
        1,
        &[MEMBER],
        &[TEAM, MISSING],
        &[SCHEDULE, MISSING],
        &[],
    )
    .await?;
    for user in [THIRD, MEMBER, ADMIN] {
        w.readiness(user).await?;
    }
    let ids = |body: &Value| -> Vec<String> {
        body["users"]
            .as_array()
            .map(|users| {
                users
                    .iter()
                    .map(|u| u["userId"].as_str().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let (status, body) = w
        .get(&format!("/on-call-readiness/policy/{POLICY}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), [ADMIN, MEMBER, THIRD]);
    assert_eq!(body["totalCount"], 3);
    assert_eq!(body["notReachableCount"], 0);
    assert_eq!(
        body["readyCount"].as_u64().unwrap_or(0)
            + body["partiallyReadyCount"].as_u64().unwrap_or(0),
        3
    );
    assert_eq!(body["isFallbackEnabled"], true);
    assert_eq!(body["isTruncated"], false);
    assert_eq!(body["hasMore"], false);
    assert_eq!(body["limit"], 100);
    assert_eq!(body["skip"], 0);
    assert!(matches!(
        body["users"][0]["status"].as_str(),
        Some("Ready" | "PartiallyReady")
    ));
    assert_eq!(body["users"][0]["reachedVia"], json!(["Schedule"]));
    assert_eq!(body["users"][1]["reachedVia"], json!(["Direct"]));
    assert_eq!(body["users"][2]["reachedVia"], json!(["Team"]));
    assert_eq!(body["users"][2]["teams"][0]["name"], "Payments");
    let (status, body) = w.get("/on-call-readiness/project", Who::Admin).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), [ADMIN, MEMBER, THIRD]);
    assert_eq!(body["totalCount"], 3);

    let (status, body) = w
        .get(&format!("/on-call-readiness/policy/{MISSING}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), "On-call duty policy not found.");
    let (status, body) = w
        .get(&format!("/on-call-readiness/user/{VIEWER}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "User is not a member of this project");
    Ok(())
}

async fn a_setup_reminder_goes_once_a_day_to_a_person_with_something_missing() -> TestResult {
    let w = world().await?;
    let uri = "/on-call-readiness/send-setup-reminder";
    let to_member = || json!({ "userIds": [MEMBER, MEMBER.to_uppercase()] });
    let answered = |outcome: &str, message: &str| {
        let is = |one: &str| u8::from(outcome.starts_with(one));
        json!({
            "projectId": PROJ,
            "requestedCount": 1,
            "sentCount": is("Sent"),
            "skippedCount": is("Skipped"),
            "failedCount": is("Failed"),
            "results": [{ "userId": MEMBER, "outcome": outcome, "message": message }],
        })
    };
    let throttled = answered(
        "SkippedThrottled",
        "Already reminded in the last 24 hours - skipped so repeated clicks cannot turn into a mail storm.",
    );
    let sent = answered("Sent", "Reminder sent to their account email address.");

    let (status, body) = w.post(uri, Who::Admin, to_member()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        answered(
            "SkippedNotAMember",
            "Not a member of this project - no reminder was sent. Refresh the page; this list may be out of date.",
        )
    );
    // Nothing to say to somebody who is ready, and their day's reminder is left to them.
    w.ready(MEMBER).await?;
    let (_, body) = w.post(uri, Who::Admin, to_member()).await?;
    assert_eq!(
        body,
        answered(
            "SkippedNothingMissing",
            "Already ready - nothing is missing, so there was nothing to remind them about.",
        )
    );

    w.unreachable(MEMBER).await?;
    let (_, body) = w.post(uri, Who::Admin, to_member()).await?;
    assert_eq!(body, sent);
    // The claim is kept in the cache every replica shares, under Node's key.
    let cache = w
        .state
        .cache_backend()
        .ok_or("the state has the shared cache")?;
    let claim = format!("oncall-setup-reminder-{PROJ}:{MEMBER}");
    assert!(cache.get(&claim).await?.is_some(), "{claim} is claimed");
    let (_, body) = w.post(uri, Who::Admin, to_member()).await?;
    assert_eq!(body, throttled);
    // Still throttled after 1h (Node uses a 24-hour quiet window).
    w.clock.advance(Duration::hours(1));
    let (_, body) = w.post(uri, Who::Admin, to_member()).await?;
    assert_eq!(body, throttled);
    // Allowed again once 24 hours have passed, when the shared cache has let the claim
    // expire. Its expiry runs on real time, not on this test's clock, so the test lets
    // it go.
    w.clock.advance(Duration::hours(23));
    cache.delete(&claim).await?;
    let (_, body) = w.post(uri, Who::Admin, to_member()).await?;
    assert_eq!(body, sent);

    for (asked, message) in [
        (
            json!({ "userId": MEMBER }),
            "userIds is required and must be an array of user ids.",
        ),
        (
            json!({ "userIds": MEMBER }),
            "userIds is required and must be an array of user ids.",
        ),
        (
            json!({ "userIds": [7] }),
            "Every entry in userIds must be a user id string.",
        ),
        (
            json!({ "userIds": [] }),
            "Select at least one responder to send a setup reminder to.",
        ),
    ] {
        let (status, body) = w.post(uri, Who::Admin, asked).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(message_of(&body), message);
    }
    Ok(())
}

// The recording dispatcher's own contract, which needs no database: a page is written
// before it is handed over, so one handed over unwritten is a fault it names.
#[tokio::test]
async fn a_page_handed_over_before_it_is_written_is_refused() -> TestResult {
    let store: Arc<dyn OnCallStore> = Arc::new(InMemoryOnCallStore::new());
    let pager = RecordingNotificationDispatcher::paging_through(store);
    match pager
        .dispatch_page(PROJ, "run", MEMBER, "On-Call Page")
        .await
    {
        Err(DomainError::Failed(message)) => assert_eq!(message, PAGE_NOT_WRITTEN_MESSAGE),
        other => return Err(format!("{other:?}").into()),
    }
    Ok(())
}

async fn a_setup_reminder_that_cannot_be_sent_says_so_in_nodes_words() -> TestResult {
    let w = world_that_cannot_page().await?;
    w.unreachable(MEMBER).await?;
    let uri = "/on-call-readiness/send-setup-reminder";
    // The second is not held back by the first, which reached nobody (`releaseReminderWindow`).
    for _ in 0..2 {
        let (status, body) = w
            .post(uri, Who::Admin, json!({ "userIds": [MEMBER] }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["failedCount"], 1);
        assert_eq!(
            body["results"],
            json!([{
                "userId": MEMBER,
                "outcome": "Failed",
                "message": "We could not send this reminder. Nothing was delivered - try again, and check the notification settings for this install if it keeps failing.",
            }])
        );
    }
    Ok(())
}

async fn previews_read_who_a_page_or_drill_would_reach() -> TestResult {
    let w = world().await?;
    w.readiness(MEMBER).await?;
    // Without a person named, a preview is of the caller.
    let (status, body) = w
        .post("/on-call-test-page/preview", Who::Member, json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["kind"], "Self");
    assert_eq!(body["people"][0]["userId"], MEMBER);
    assert_eq!(body["people"][0]["methods"][0]["channel"], "Push");

    // A drill's preview names each policy of the project it can read, and its first level.
    w.policy(0).await?;
    w.foreign_policy().await?;
    let empty = "22222222-2222-4222-8222-222222222297";
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: empty.to_string(),
            project_id: PROJ.to_string(),
            name: "Empty".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.drill_monitor(&[POLICY, FOREIGN_POLICY, empty, MISSING])
        .await?;
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/preview",
            Who::Admin,
            json!({
                "monitorId": MONITOR,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["monitorId"], MONITOR);
    assert_eq!(body["monitorName"], "Checkout API");
    assert_eq!(body["eventKey"], DRILL_KEY);
    assert!(body["cost"]["isPaid"].is_boolean());
    let policies = body["policies"].as_array().ok_or("policies array")?;
    // The policy of another project and the one that is gone page nobody, so are not listed.
    assert_eq!(policies.len(), 2);
    assert_eq!(policies[0]["policyId"], POLICY);
    assert_eq!(policies[0]["policyName"], "Primary");
    assert_eq!(policies[0]["mayTest"], true);
    assert_eq!(policies[0]["preview"]["kind"], "Policy");
    assert_eq!(policies[0]["preview"]["people"][0]["userId"], MEMBER);
    assert_eq!(policies[0]["preview"]["walkLevels"], json!([]));
    assert_eq!(policies[1]["policyId"], empty);
    assert_eq!(policies[1]["policyName"], "Empty");
    assert_eq!(policies[1]["mayTest"], true);
    assert_eq!(policies[1]["preview"]["people"], json!([]));
    assert_eq!(policies[1]["preview"]["walkLevels"], json!([]));
    assert_eq!(policies[1]["preview"]["levelCount"], 0);
    assert_eq!(
        policies[1]["preview"]["notPagedCodes"],
        json!([{
            "code": "PolicyHasNoLevels",
            "message": "This policy has no escalation rules yet, so a test pages nobody.",
        }])
    );
    Ok(())
}

/// A key pressed on the call that pages a person acknowledges the page once the callback is
/// checked as Twilio's and its keypad token as the call's, as Node checks both (#13872).
async fn a_key_press_acknowledges_a_page_only_when_twilio_signed_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    let query = format!("token={}", w.call_token(&member.id, true, None)?);
    let forbidden = (
        StatusCode::FORBIDDEN,
        "text/html; charset=utf-8".to_string(),
        "Forbidden".to_string(),
    );

    // Signed by an account that is neither the project's nor the server's; not signed; signed
    // with another auth token than the account's: refused, and nothing changes.
    assert_eq!(
        w.press(&member.id, &query, &["1"], Some(TWILIO_TOKEN))
            .await?,
        forbidden
    );
    w.twilio();
    for auth_token in [None, Some("another-auth-token")] {
        assert_eq!(
            w.press(&member.id, &query, &["1"], auth_token).await?,
            forbidden
        );
    }
    // The first refusal was logged as the operator's notice; those since are counted for the
    // next one.
    assert_eq!(
        w.state
            .twilio_callback_refusals
            .unlogged_count(KEYPAD_CALLBACK),
        2
    );
    assert!(w.run(&run.id).await?.acknowledged_at.is_none());
    let unchanged = first_message(&w, &run.id, MEMBER).await?;
    assert_eq!(unchanged.status, member.status);
    assert!(unchanged.acknowledged_at.is_none());

    // Signed: the page is acknowledged, and the call says what its key 1 says.
    w.clock.advance(Duration::minutes(1));
    assert_eq!(
        call_says(&w, &member.id, &query, &["1"]).await?,
        said("Thank you for acknowledging. Good bye.", None)
    );
    let acknowledged = first_message(&w, &run.id, MEMBER).await?;
    assert_eq!(acknowledged.status, "Acknowledged");
    assert_eq!(acknowledged.status_message, "Notification Acknowledged");
    assert_eq!(
        acknowledged.acknowledged_at,
        Some(t0() + Duration::minutes(1))
    );
    let taken = w.run(&run.id).await?;
    assert_eq!(taken.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(taken.acknowledged_by_user_id.as_deref(), Some(MEMBER));
    // Pressed again, it is acknowledged still: said again.
    assert_eq!(
        call_says(&w, &member.id, &query, &["1"]).await?,
        said("Thank you for acknowledging. Good bye.", None)
    );
    // And 2 escalates nothing now that somebody took it.
    assert_eq!(
        call_says(&w, &member.id, &query, &["2"]).await?,
        said(
            "This incident is already acknowledged, so there is nothing to escalate. Good bye.",
            None
        )
    );

    // A notification that cannot be acknowledged - skipped - is not said to be.
    let mut skipped = first_message(&w, &run.id, MEMBER).await?;
    skipped.id = Uuid::new_v4().to_string();
    skipped.status = "Skipped".to_string();
    skipped.acknowledged_at = None;
    w.store
        .upsert_user_on_call_log_timeline(skipped.clone())
        .await?;
    let query = format!("token={}", w.call_token(&skipped.id, true, None)?);
    assert_eq!(
        call_says(&w, &skipped.id, &query, &["1"]).await?,
        said(
            "This page could not be acknowledged just now. Please acknowledge it from the dashboard. Good bye.",
            None
        )
    );
    let still_skipped = w
        .store
        .get_user_on_call_log_timeline(&skipped.id)
        .await?
        .ok_or("no message")?;
    assert_eq!(still_skipped.status, "Skipped");
    Ok(())
}

/// The keypad token must be the call's: signed for this notification, or - for a call placed
/// before keypad tokens named one - carried with the notification's page token.
async fn a_key_press_is_refused_with_a_keypad_token_of_another_call() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER, THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    let third = first_message(&w, &run.id, THIRD).await?;
    w.twilio();
    let key = w.state.token_signing_key().ok_or("no signing key")?;
    let forbidden = (
        StatusCode::FORBIDDEN,
        "text/html; charset=utf-8".to_string(),
        "Forbidden".to_string(),
    );

    // Signed for THIRD's notification, pressed on MEMBER's.
    let query = format!("token={}", w.call_token(&third.id, true, None)?);
    assert_eq!(
        w.press(&member.id, &query, &["1"], Some(TWILIO_TOKEN))
            .await?,
        forbidden
    );
    // Not a keypad token: a page link's.
    let query = format!("token={}", w.page_token(&member.id)?);
    assert_eq!(
        w.press(&member.id, &query, &["1"], Some(TWILIO_TOKEN))
            .await?,
        forbidden
    );
    // A call placed before: its token names no notification, so the page token must.
    let earlier = ou_crypto::sign_hs256_jwt(
        &json!({
            "1": { "sayMessage": "Thank you. Good bye." },
            "default": { "sayMessage": "Invalid input. Good bye." },
            "iat": t0().timestamp(),
            "exp": (t0() + Duration::days(1)).timestamp(),
        }),
        key,
    )?;
    assert_eq!(
        w.press(
            &member.id,
            &format!("token={earlier}"),
            &["1"],
            Some(TWILIO_TOKEN)
        )
        .await?,
        forbidden
    );
    let third_page_token = w.page_token(&third.id)?;
    assert_eq!(
        w.press(
            &member.id,
            &format!("token={earlier}&pageToken={third_page_token}"),
            &["1"],
            Some(TWILIO_TOKEN)
        )
        .await?,
        forbidden
    );
    assert!(w.run(&run.id).await?.acknowledged_at.is_none());
    let page_token = w.page_token(&member.id)?;
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={earlier}&pageToken={page_token}"),
            &["1"]
        )
        .await?,
        said("Thank you. Good bye.", None)
    );
    assert!(w.run(&run.id).await?.acknowledged_at.is_some());
    Ok(())
}

/// A key the call did not offer is answered as Node answers it: the call says so and asks
/// again, twice, then says what it said it would (#10949).
async fn a_wrong_key_is_asked_again_twice_then_answered() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    w.twilio();
    let token = w.call_token(&member.id, true, None)?;
    let ask_again = |base: &str, wrong_keys: u32| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response><Gather input=\"dtmf\" numDigits=\"1\" timeout=\"7\" action=\"{base}/api/user-notification-log-timeline/call/gather-input/{}?token={token}&amp;wrongKeys={wrong_keys}\" method=\"POST\" finishOnKey=\"\"><Say>That key does nothing.</Say><Say>Press 1 to acknowledge, or 2 to escalate.</Say></Gather><Say>You did not press a key. Good bye.</Say><Hangup/></Response>",
            member.id
        )
    };

    // On a server whose address is not set, the call posts the next key to localhost.
    assert_eq!(
        call_says(&w, &member.id, &format!("token={token}"), &["5"]).await?,
        ask_again("http://localhost", 1)
    );
    w.state
        .set_public_base_url(" https://oneuptime.example.com/ ");
    assert_eq!(
        w.state.public_base_url().as_deref(),
        Some("https://oneuptime.example.com")
    );
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={token}&wrongKeys=1"),
            &["*"]
        )
        .await?,
        ask_again("https://oneuptime.example.com", 2)
    );
    // Asked twice: the call's own answer to any other key.
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={token}&wrongKeys=2"),
            &["5"]
        )
        .await?,
        said("Invalid input. Good bye.", None)
    );
    // Two keys at once are no key the call offered.
    assert_eq!(
        call_says(
            &w,
            &member.id,
            &format!("token={token}&wrongKeys=2"),
            &["1", "1"]
        )
        .await?,
        said("Invalid input. Good bye.", None)
    );
    // A key the call offered is answered as it said.
    assert_eq!(
        call_says(&w, &member.id, &format!("token={token}"), &["#"]).await?,
        said("Hash.", None)
    );
    // A call with no prompt to say again ends on the first wrong key.
    let without_prompt = w.call_token(&member.id, false, None)?;
    assert_eq!(
        call_says(&w, &member.id, &format!("token={without_prompt}"), &["5"]).await?,
        said("Invalid input. Good bye.", None)
    );
    // In the call's voice, in its language.
    let in_german = w.call_token(&member.id, true, Some("Polly.Vicki-Neural"))?;
    let asked = call_says(&w, &member.id, &format!("token={in_german}"), &["5"]).await?;
    assert!(asked.contains(
        "<Say voice=\"Polly.Vicki-Neural\" language=\"de-DE\">Diese Taste hat keine Funktion.</Say>"
    ));
    assert!(asked.contains("&amp;wrongKeys=1\""));
    // None of it acknowledged or escalated anything.
    let still = w.run(&run.id).await?;
    assert!(still.acknowledged_at.is_none());
    assert_eq!(
        still.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    w.state.set_public_base_url("  ");
    assert_eq!(w.state.public_base_url(), None);
    Ok(())
}

/// Key 2 escalates the page from the call, and the call says what came of it in the words
/// Node's call says, about the record the page is for.
async fn a_key_press_of_2_escalates_the_page_from_the_call() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: THIRD.to_string(),
            project_id: PROJ.to_string(),
            user_name: "Sam Lee".to_string(),
            user_email: "sam@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: Some("UTC".to_string()),
            methods: Vec::new(),
            coverage: Vec::new(),
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await?;
    w.twilio();
    let kinds = [
        (TriggeredRecordKind::Incident, "Incident", "incident"),
        (TriggeredRecordKind::Alert, "Alert", "alert"),
        (
            TriggeredRecordKind::IncidentEpisode,
            "IncidentEpisode",
            "incident episode",
        ),
        (
            TriggeredRecordKind::AlertEpisode,
            "AlertEpisode",
            "alert episode",
        ),
    ];
    for (kind, table, noun) in kinds {
        let record = Uuid::new_v4();
        let (run, _) = w
            .state
            .escalation_engine
            .start_execution(StartExecutionRequest {
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                record_kind: kind,
                record_id: record.to_string(),
                trigger_title: "Checkout is down".to_string(),
                is_test_page: false,
            })
            .await?;
        // The test's database makes a record that only a run names a deleted one.
        if let ProjectMembers::Postgres(pool) = &w.people {
            let is_there = format!(r#"UPDATE "{table}" SET "deletedAt" = NULL WHERE "_id" = $1"#);
            sqlx::query(sqlx::AssertSqlSafe(is_there))
                .bind(record)
                .execute(pool)
                .await?;
        }
        let member = first_message(&w, &run.id, MEMBER).await?;
        let query = format!("token={}", w.call_token(&member.id, true, None)?);
        assert_eq!(
            call_says(&w, &member.id, &query, &["2"]).await?,
            said(
                &format!(
                    "You escalated this {noun}. The policy is now paging Level 2 of 2: Sam Lee. Good bye."
                ),
                None
            )
        );
        assert_eq!(
            w.run(&run.id)
                .await?
                .last_executed_escalation_rule_id
                .as_deref(),
            Some(RULE_2)
        );
        // Pressed again: escalated already.
        assert_eq!(
            call_says(&w, &member.id, &query, &["2"]).await?,
            said(
                "You escalated it already, so this policy will not page you again for it. Good bye.",
                None
            )
        );
    }

    // In German, for a call that speaks it.
    let run = w.start(INCIDENT).await?;
    let member = first_message(&w, &run.id, MEMBER).await?;
    let query = format!(
        "token={}",
        w.call_token(&member.id, true, Some("Polly.Vicki-Neural"))?
    );
    assert_eq!(
        call_says(&w, &member.id, &query, &["2"]).await?,
        said(
            "Sie haben diesen Vorfall eskaliert. Die Richtlinie alarmiert jetzt Stufe 2 von 2: Sam Lee. Auf Wiederhören.",
            Some(("Polly.Vicki-Neural", "de-DE"))
        )
    );
    assert_eq!(
        call_says(&w, &member.id, &query, &["2"]).await?,
        said(
            "Sie haben es bereits eskaliert, daher alarmiert diese Richtlinie Sie dazu nicht erneut. Auf Wiederhören.",
            Some(("Polly.Vicki-Neural", "de-DE"))
        )
    );

    // A test page is acknowledged, never escalated: its call does not offer 2, and asks again.
    let (_, message) = w.test_page_to(MEMBER).await?;
    let query = format!("token={}", w.call_token(&message, true, None)?);
    let asked = call_says(&w, &message, &query, &["2"]).await?;
    assert!(
        asked.contains("<Say>That key does nothing.</Say>"),
        "{asked}"
    );
    assert!(asked.contains("wrongKeys=1"), "{asked}");
    let spent = format!("{query}&wrongKeys=3");
    assert_eq!(
        call_says(&w, &message, &spent, &["2"]).await?,
        said("Invalid input. Good bye.", None)
    );

    // A notification whose run is gone: nobody is paged about it.
    let mut orphan = first_message(&w, &run.id, MEMBER).await?;
    orphan.id = Uuid::new_v4().to_string();
    orphan.execution_log_id = Uuid::new_v4().to_string();
    w.store
        .upsert_user_on_call_log_timeline(orphan.clone())
        .await?;
    let query = format!("token={}", w.call_token(&orphan.id, true, None)?);
    assert_eq!(
        call_says(&w, &orphan.id, &query, &["2"]).await?,
        said(
            "You are not being paged about this right now. Good bye.",
            None
        )
    );
    Ok(())
}

async fn page_links_answer_an_unknown_item_and_pass_on_by_keypad_or_button() -> TestResult {
    let w = world().await?;
    for (method, uri, expects_html) in [
        (
            Method::GET,
            format!("/user-notification-log-timeline/acknowledge-page/{MISSING}"),
            true,
        ),
        (
            Method::POST,
            format!("/user-notification-log-timeline/acknowledge/{MISSING}"),
            false,
        ),
        (
            Method::GET,
            format!("/user-notification-log-timeline/pass-on-page/{MISSING}"),
            true,
        ),
        (
            Method::POST,
            format!("/user-notification-log-timeline/pass-on/{MISSING}"),
            false,
        ),
    ] {
        let (status, body) = w
            .send(method, &uri, Who::Anonymous, Some(json!({})))
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        if expects_html {
            let html = body.as_str().ok_or("expected refusal HTML")?;
            assert!(html.contains("This page is not available"), "{html}");
        } else {
            assert_eq!(message_of(&body), "Notification timeline item not found.");
        }
    }

    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;
    let run = w.start(INCIDENT).await?;
    let item = |user: &'static str| {
        let w = &w;
        let run_id = run.id.clone();
        async move {
            w.messages(&run_id, user)
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| Box::<dyn std::error::Error>::from("no message"))
        }
    };
    let member = item(MEMBER).await?;

    // A key press needs a key and the call's token, signed by this server; then a
    // notification that is there.
    let call_token = ou_crypto::sign_hs256_jwt(
        &json!({
            "purpose": "on-call-keypad",
            "notification": member.id,
            "exp": (t0() + Duration::days(1)).timestamp(),
        }),
        "enc-secret",
    )?;
    let expired_call_token = ou_crypto::sign_hs256_jwt(
        &json!({ "notification": member.id, "exp": t0().timestamp() }),
        "enc-secret",
    )?;
    let early_call_token = ou_crypto::sign_hs256_jwt(
        &json!({ "notification": member.id, "nbf": (t0() + Duration::hours(1)).timestamp() }),
        "enc-secret",
    )?;
    let keypad = |id: &str, token: Option<&str>| match token {
        Some(token) => {
            format!("/user-notification-log-timeline/call/gather-input/{id}?token={token}")
        }
        None => format!("/user-notification-log-timeline/call/gather-input/{id}"),
    };
    let not_available = "This page is not available: it was removed, or the link is not right. Use the link in the newest message you were paged with, or open OneUptime to see what is paging you.";
    for (uri, body, refusal) in [
        (
            keypad(&member.id, Some(&call_token)),
            "Digits=".to_string(),
            "Invalid input",
        ),
        (
            keypad(&member.id, Some(&call_token)),
            "Other=2".to_string(),
            "Invalid input",
        ),
        (
            keypad(&member.id, None),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(&member.id, Some("not-a-token")),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(&member.id, Some(&expired_call_token)),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(&member.id, Some(&early_call_token)),
            "Digits=2".to_string(),
            "Invalid token",
        ),
        (
            keypad(MISSING, Some(&call_token)),
            "Digits=2".to_string(),
            not_available,
        ),
        (
            keypad("not-an-id", Some(&call_token)),
            "Digits=2".to_string(),
            not_available,
        ),
    ] {
        let (status, body) = w.post_form(&uri, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(message_of(&body), refusal, "{uri}");
    }
    // A JSON body is read as Express reads it: a key that is no text is no key.
    let (status, body) = w
        .post(
            &keypad(&member.id, Some(&call_token)),
            Who::Anonymous,
            json!({ "Digits": 2 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Invalid input");

    // A key press Twilio did not sign is refused, as Node refuses one: pressing 2 escalates
    // nothing, and 1 acknowledges nothing.
    let (status, body) = w
        .post_form(
            &keypad(&member.id, Some(&call_token)),
            "Digits=2&Digits=1".to_string(),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!("Forbidden"));
    let (status, _) = w
        .post(
            &keypad(&member.id, Some(&call_token)),
            Who::Anonymous,
            json!({ "Digits": "1" }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let still = w.run(&run.id).await?;
    assert_eq!(
        still.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    assert!(still.acknowledged_at.is_none());

    // The escalate page shows the button that escalates, the link's token carried on.
    let token = w.page_token(&member.id)?;
    let (status, page) = w
        .get(
            &format!(
                "/user-notification-log-timeline/pass-on-page/{}?pageToken={token}",
                member.id
            ),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let page_html = page.as_str().ok_or("not a page")?;
    assert!(page_html.contains(&format!(
        "<form method=\"POST\" action=\"/api/user-notification-log-timeline/pass-on/{}\"",
        member.id
    )));
    assert!(
        page_html.contains("This policy will not page you again for this incident."),
        "{page_html}"
    );
    assert!(
        !page_html.contains("You will not be paged again"),
        "{page_html}"
    );
    // Without it, the page draws no button and the press escalates nothing.
    let (status, page) = w
        .get(
            &format!("/user-notification-log-timeline/pass-on-page/{}", member.id),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let page = page.as_str().ok_or("not a page")?;
    assert!(!page.contains("<form"));
    assert!(
        page.contains("This link cannot escalate the page: it is not valid, or it has expired.")
    );
    let pass_on = format!("/user-notification-log-timeline/pass-on/{}", member.id);
    let (status, body) = w
        .post(
            &pass_on,
            Who::Anonymous,
            json!({ "escalationRuleId": RULE_3 }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        message_of(&body),
        "This link cannot escalate the page: it is not valid, or it has expired. Use the link in the newest message you were paged with."
    );
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_1)
    );

    // The button escalates with the page's token: posted as its form, to the next level,
    // returning a branded HTML confirmation page.
    let (status, body) = w.post_form(&pass_on, format!("pageToken={token}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body_html = body.as_str().ok_or("expected HTML confirmation")?;
    assert!(body_html.contains("Incident escalated"), "{body_html}");
    assert!(
        body_html.contains("This policy will not page you again for this incident."),
        "{body_html}"
    );
    assert!(
        !body_html.contains("You will not be paged again"),
        "{body_html}"
    );
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_2)
    );

    // Sent as JSON, to the level it names.
    let third = item(THIRD).await?;
    let (status, body) = w
        .post(
            &format!("/user-notification-log-timeline/pass-on/{}", third.id),
            Who::Anonymous,
            json!({ "pageToken": w.page_token(&third.id)?, "escalationRuleId": RULE_3 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["passedOn"], true);
    assert_eq!(body["advance"]["executedRuleId"], RULE_3);
    Ok(())
}

async fn a_ladder_applies_the_project_s_default_and_needs_a_step() -> TestResult {
    let w = world().await?;
    w.people.add_methods(PROJ, MEMBER, &["Call"]).await?;
    w.people.add_methods(PROJ, ADMIN, &["Email"]).await?;
    w.readiness(MEMBER).await?;
    w.readiness(THIRD).await?;
    // Seed caller's own ladder to verify apply-default NEVER overwrites the admin's own rules!
    let every_email = vec![PagingLadderStep {
        start_after_minutes: 0,
        method_type: "Email".to_string(),
        method_id: None,
    }];
    w.store
        .set_user_paging_ladder(PROJ, ADMIN, every_email)
        .await?;
    let admin_own = w.store.get_user_paging_ladder(PROJ, ADMIN).await?;
    assert_eq!(admin_own.len(), 1);

    // Non-admin member cannot apply default ladder to members (422).
    let (status, _) = w
        .post(
            "/paging-ladder/apply-default",
            Who::Member,
            json!({ "userIds": [MEMBER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // Missing default ladder refuses cleanly without touching caller's rules.
    let (status, _) = w
        .post(
            "/paging-ladder/apply-default",
            Who::Admin,
            json!({ "userIds": [MEMBER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        w.store.get_user_paging_ladder(PROJ, ADMIN).await?,
        admin_own
    );

    let steps = vec![PagingLadderStep {
        start_after_minutes: 0,
        method_type: "Call".to_string(),
        method_id: None,
    }];
    w.store
        .set_default_paging_ladder(PROJ, steps.clone())
        .await?;
    // Update MEMBER's readiness profile with a verified Call method and THIRD with Email only.
    if let Some(mut p) = w.store.get_user_readiness(PROJ, MEMBER).await? {
        p.methods
            .push(ou_domain_incidents::state::ReadinessMethodRecord {
                method_id: "77777777-7777-4777-8777-777777777701".to_string(),
                method_type: "Call".to_string(),
                masked_identifier: "+1***1234".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            });
        w.store.upsert_user_readiness(p).await?;
    }
    let (status, body) = w
        .post(
            "/paging-ladder/apply-default",
            Who::Admin,
            json!({ "userIds": [MEMBER, THIRD] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["userId"], MEMBER);
    assert_eq!(body["results"][0]["outcome"], "Applied");
    assert_eq!(body["results"][1]["userId"], THIRD);
    assert_eq!(body["results"][1]["outcome"], "Skipped");
    assert_eq!(
        w.store.get_user_paging_ladder(PROJ, ADMIN).await?,
        admin_own
    );

    let (status, body) = w
        .post("/paging-ladder/apply", Who::Member, json!({ "steps": [] }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "A ladder needs at least one step. Add a way to reach you, then save."
    );
    Ok(())
}

/// A server still on a shipped `ENCRYPTION_SECRET` takes no token signed with it - anybody can
/// sign with a key this repository ships - but signs and checks with the installation's own
/// key once the composing binary passes it (`TokenSigningKey`, `InstanceTokenSigningKey`): the
/// links and the call keypad of its pages answer.
async fn a_server_on_a_shipped_secret_signs_its_pages_with_its_own_key() -> TestResult {
    let shipped = "please-change-this-to-random-value";
    let w = world_on(shipped).await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let item = first_message(&w, &run.id, MEMBER).await?;
    let uri = format!("/user-notification-log-timeline/acknowledge/{}", item.id);
    let signed_with_shipped = sign_page_link_token(shipped, &item.id, t0()).ok_or("not signed")?;
    assert!(is_valid_page_link_token(
        Some(&signed_with_shipped),
        &item.id,
        Some(shipped),
        t0()
    ));

    // With no key of its own yet, it takes no token.
    assert_eq!(w.state.token_signing_key(), None);
    let (status, _) = w
        .post_form(&uri, format!("pageToken={signed_with_shipped}"))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The installation's own key, set once as the server starts.
    let own_key = "a1".repeat(32);
    w.state.set_token_signing_key(own_key.clone())?;
    assert_eq!(w.state.token_signing_key(), Some(own_key.as_str()));
    assert_eq!(
        w.state.set_token_signing_key("b2".repeat(32)),
        Err(DomainError::Conflict(
            "This server's token signing key is set once, as it starts.".to_string()
        ))
    );
    assert_eq!(w.state.token_signing_key(), Some(own_key.as_str()));

    // A token signed with the shipped secret is still refused; one signed with its own key
    // acknowledges - from the call's keypad too.
    let (status, _) = w
        .post_form(&uri, format!("pageToken={signed_with_shipped}"))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, page) = w
        .get(
            &format!("{uri}?pageToken={}", w.page_token(&item.id)?),
            Who::Anonymous,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.as_str().unwrap_or_default().contains("<form"),
        "{page}"
    );
    w.twilio();
    let query = format!("token={}", w.call_token(&item.id, false, None)?);
    let (status, _, said) = w
        .press(&item.id, &query, &["1"], Some(TWILIO_TOKEN))
        .await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(
        w.run(&run.id).await?.acknowledged_by_user_id.as_deref(),
        Some(MEMBER)
    );
    Ok(())
}

async fn a_shipped_placeholder_passed_as_the_key_signs_nothing() -> TestResult {
    let placeholder = world_on("please-change-this-to-random-value").await?;
    placeholder.state.set_token_signing_key("secret")?;
    assert_eq!(placeholder.state.token_signing_key(), None);
    Ok(())
}

/// The schedule reads take what reading a schedule's layers and their people takes: a member
/// who may read incidents but nothing on-call reads neither the layers nor the timeline
/// (`ScheduleLayersSave.read` with the caller's props, `assertCanReadTable`).
async fn reading_a_schedule_s_layers_takes_the_permission_to_read_them() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let (status, body) = w
        .get(
            &format!("/on-call-duty-policy-schedule/{SCHEDULE}/layers"),
            Who::Responder,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read on-call schedules. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, On-Call Admin, On-Call Member, On-Call Viewer, Read On-Call Schedule."
    );
    let timeline = "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-02T00:00:00Z";
    let (status, body) = w.get(timeline, Who::Responder).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to read this project's on-call schedule layers."
    );
    for who in [Who::Viewer, Who::OnCallAdmin] {
        assert_eq!(
            w.get(
                &format!("/on-call-duty-policy-schedule/{SCHEDULE}/layers"),
                who
            )
            .await?
            .0,
            StatusCode::OK
        );
        assert_eq!(w.get(timeline, who).await?.0, StatusCode::OK);
    }
    Ok(())
}

/// The timeline serves the window `ScheduleTimelineUtil.clampWindow` serves: at most 45 days,
/// from 180 days back to 365 ahead, and the one day at the edge for a window wholly outside;
/// `to` defaults to `from + 7d`, repeated query params take the first value, and a window at
/// the end of time is read without panicking.
async fn the_timeline_serves_a_window_it_can_read() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let at = |time: DateTime<Utc>| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let served = |from: &str, to: &str| {
        let w = &w;
        let uri = format!("/on-call-schedule-timeline?from={from}&to={to}");
        async move {
            let (status, body) = w.get(&uri, Who::Member).await?;
            assert_eq!(status, StatusCode::OK, "{body}");
            Ok::<_, Box<dyn std::error::Error>>((body["from"].clone(), body["to"].clone()))
        }
    };
    let day = |days: i64| t0() + Duration::days(days);

    assert_eq!(
        served(&at(day(0)), &at(day(60))).await?,
        (json!(iso_ms(day(0))), json!(iso_ms(day(45))))
    );
    assert_eq!(
        served(&at(day(-400)), &at(day(-300))).await?,
        (json!(iso_ms(day(-180))), json!(iso_ms(day(-179))))
    );
    assert_eq!(
        served(&at(day(1000)), &at(day(1001))).await?,
        (json!(iso_ms(day(364))), json!(iso_ms(day(365))))
    );
    assert_eq!(
        served(&at(day(-200)), &at(day(-170))).await?,
        (json!(iso_ms(day(-180))), json!(iso_ms(day(-170))))
    );
    // Omitted or empty `to` defaults to `from + 7 days`.
    for suffix in ["", "&to="] {
        let (status, body) = w
            .get(
                &format!("/on-call-schedule-timeline?from={}{suffix}", at(day(0))),
                Who::Member,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (body["from"].clone(), body["to"].clone()),
            (json!(iso_ms(day(0))), json!(iso_ms(day(7))))
        );
    }
    // Repeated `from` takes the first value.
    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&from=2020-01-01T00:00:00Z&to={}",
                at(day(0)),
                at(day(2))
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["from"], json!(iso_ms(day(0))));
    // The last days chrono holds: served as the far edge, and nothing panics.
    assert_eq!(
        served("%2B262142-12-30T00:00:00Z", "%2B262142-12-31T00:00:00Z").await?,
        (json!(iso_ms(day(364))), json!(iso_ms(day(365))))
    );
    Ok(())
}

/// A save of a schedule's layers changes their order and who takes turns in them, as Node's
/// does - never what a layer is: a layer the schedule does not have is refused, and a name,
/// rotation or holiday calendar sent with one is not read.
async fn saving_layers_keeps_what_each_layer_is() -> TestResult {
    let w = world().await?;
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");

    let mut unknown = unchanged_layers(&schedule)?;
    unknown["layers"][0]["layerId"] = json!(MISSING.to_uppercase());
    let (status, body) = w.post(&uri, Who::Member, unknown).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        format!("{MISSING} is not a layer of this schedule. Read its layers again and save your changes to them.")
    );

    let mut changed = unchanged_layers(&schedule)?;
    let layer = &mut changed["layers"][0];
    layer["layerId"] = json!(LAYER.to_uppercase());
    layer["name"] = json!("Renamed");
    layer["rotation"] = json!({ "intervalType": "Year", "intervalCount": 300_000 });
    layer["holidayCalendarId"] = json!(CALENDAR);
    if let Some(users) = layer["users"].as_array_mut() {
        users.reverse();
    }
    let (status, body) = w.post(&uri, Who::Member, changed).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved = w.store.get_schedule(SCHEDULE).await?.ok_or("no schedule")?;
    let layer = saved.layers.first().ok_or("no layer")?;
    assert_eq!(
        (
            layer.id.as_str(),
            layer.name.as_str(),
            &layer.config,
            &layer.holiday_calendar_id
        ),
        (LAYER, "Layer", &schedule.layers[0].config, &None)
    );
    let mut turns = schedule.layers[0].layer_users.clone();
    turns.reverse();
    for (turn, row) in (1..).zip(turns.iter_mut()) {
        row.order = turn;
    }
    let mut saved_turns = layer.layer_users.clone();
    saved_turns.sort_by_key(|row| row.order);
    assert_eq!(saved_turns, turns);
    Ok(())
}

/// A layer reads only a holiday calendar of its schedule's own project: another project's
/// holidays are not its to keep, nor to show.
async fn a_layer_keeps_no_holidays_of_another_project() -> TestResult {
    let w = world().await?;
    w.store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: CALENDAR.to_string(),
            project_id: OTHER_PROJ.to_string(),
            name: "Holidays".to_string(),
            calendar_url: None,
            calendar_host: None,
            holidays: vec![HolidayDates::new(
                Some("Their day off".to_string()),
                "2026-06-01",
                "2026-06-01",
            )],
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await?;
    let mut schedule = w.schedule(&[MEMBER]).await?;
    schedule.layers[0].holiday_calendar_id = Some(CALENDAR.to_string());
    w.store.upsert_schedule(schedule).await?;

    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&to={}",
                t0().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                (t0() + Duration::hours(12)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shifts: Vec<(Value, Value)> = body["schedules"][0]["shifts"]
        .as_array()
        .ok_or("no shifts")?
        .iter()
        .map(|e| (e["start"].clone(), e["end"].clone()))
        .collect();
    // Widened to whole UTC days: June 1's full 24h turn (00:00..24:00 UTC) stays uncut by
    // OTHER_PROJ's holiday calendar.
    assert_eq!(
        shifts,
        [(
            json!(iso_ms(t0() - Duration::hours(10))),
            json!(iso_ms(t0() + Duration::hours(14)))
        )]
    );
    Ok(())
}

/// A fire drill, previewed or started, reads its monitor with the caller's props
/// (`WhoIsToldService.getForMonitor`): who may not read monitors learns nothing of the
/// policies a failure pages, nor who they page now.
async fn a_fire_drill_takes_the_permission_to_read_its_monitor() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let drill =
        json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY, "onCallDutyPolicyIds": [POLICY] });
    for uri in [
        "/on-call-test-page/fire-drill/preview",
        "/on-call-test-page/fire-drill/start",
    ] {
        let (status, body) = w.post(uri, Who::Responder, drill.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {body}");
        assert_eq!(
            message_of(&body),
            "You do not have permission to read monitors. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Read Monitor."
        );
    }
    assert_eq!(w.runs_started().await?, 0);
    Ok(())
}

/// A drill starts only for a monitor and a failure named as Node reads them
/// (`readObjectId`, `readFireDrillEventKey`), and not while On-Call is switched off.
async fn a_fire_drill_starts_for_a_failure_named_as_node_reads_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.drill_monitor(&[POLICY]).await?;
    let start = "/on-call-test-page/fire-drill/start";
    let drill = |monitor: Value, key: Value| json!({ "monitorId": monitor, "eventKey": key });
    for monitor in [json!(null), json!(""), json!("not-an-id"), json!(7)] {
        let (status, body) = w
            .post(start, Who::Admin, drill(monitor, json!(DRILL_KEY)))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(message_of(&body), "monitorId is required.");
    }
    let too_long = "k".repeat(201);
    for key in [json!(null), json!("  "), json!(too_long), json!(["k"])] {
        let (status, body) = w
            .post(start, Who::Admin, drill(json!(MONITOR), key))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(message_of(&body), "Say which failure to drill: eventKey.");
    }
    let (status, body) = w.send(Method::POST, start, Who::Admin, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(message_of(&body), "monitorId is required.");
    // No drill has started for the monitor yet.
    let (status, last) = w
        .get(
            &format!("/on-call-test-page/fire-drill/last/{MONITOR}"),
            Who::Admin,
        )
        .await?;
    assert_eq!(
        (status, last),
        (StatusCode::OK, json!({ "fireDrill": null }))
    );
    // An eventKey no longer on the monitor is refused with FAILURE_CHANGED, and nothing pages.
    let (status, body) = w
        .post(
            start,
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": "stale:Incident::0" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This monitor's criteria or on-call rules changed since the fire drill was opened, so nothing was paged. Open the fire drill again to see what it pages now."
    );
    assert_eq!(w.runs_started().await?, 0);

    // The key and the monitor's id trimmed.
    let monitor = format!(" {} ", MONITOR.to_uppercase());
    let (status, body) = w
        .post(
            start,
            Who::Admin,
            drill(json!(monitor), json!(format!(" {DRILL_KEY} "))),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["monitorId"], MONITOR);
    assert_eq!(body["eventKey"], DRILL_KEY);
    // It is the monitor's last drill, with the runs it started (`OnCallFireDrillHistoryService`).
    let (status, last) = w
        .get(
            &format!("/on-call-test-page/fire-drill/last/{MONITOR}"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{last}");
    for key in [
        "id",
        "projectId",
        "monitorId",
        "eventKey",
        "startedByUserId",
        "executionLogIds",
    ] {
        assert_eq!(last["fireDrill"][key], body[key], "{key}: {last}");
    }

    w.state
        .server_disabled_products
        .write()
        .insert("OnCall".to_string());
    let (status, body) = w
        .post(start, Who::Admin, drill(json!(MONITOR), json!(DRILL_KEY)))
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        message_of(&body),
        "On-Call is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted."
    );
    Ok(())
}

/// Readiness returns full `ReadinessSummaryPageWire` / `UserReadinessWire` shape, sorts
/// most-broken-first, enforces pagination (`?limit=&skip=`), caches for 10s with `?refresh=true`
/// bypass, and throttles batch setup reminders atomically via the cache backend without mutating
/// readiness profiles (#14081).
async fn readiness_wire_shape_caching_refresh_pagination_and_batch_throttle() -> TestResult {
    let w = world().await?;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    w.state.set_cache(cache.clone(), cache.clone());

    w.policy(0).await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: vec![ADMIN.to_string(), MEMBER.to_string(), THIRD.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    // ADMIN & THIRD: fully Ready (including rules for every severity on PostgreSQL).
    for uid in [ADMIN, THIRD] {
        w.readiness(uid).await?;
        if let Some(mut prof) = w.store.get_user_readiness(PROJ, uid).await? {
            for cell in &mut prof.coverage {
                cell.has_rule = true;
            }
            w.store.upsert_user_readiness(prof).await?;
        }
    }
    // MEMBER: NotReachable (zero notification methods)
    w.store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: MEMBER.to_string(),
            project_id: PROJ.to_string(),
            user_name: "Bob Unreachable".to_string(),
            user_email: "bob@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: Some("UTC".to_string()),
            methods: Vec::new(),
            coverage: Vec::new(),
            team_ids: Vec::new(),
            last_setup_reminder_sent_at: None,
        })
        .await?;

    // Most-broken-first sorting + pagination (?limit=1&skip=0).
    let (status, page1) = w
        .get(
            &format!("/on-call-readiness/policy/{POLICY}?limit=1&skip=0"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{page1}");
    assert_eq!(page1["totalCount"], 3);
    assert_eq!(page1["notReachableCount"], 1);
    assert_eq!(page1["readyCount"], 2);
    assert_eq!(page1["hasMore"], true);
    assert_eq!(page1["limit"], 1);
    assert_eq!(page1["skip"], 0);
    assert_eq!(page1["users"].as_array().map(Vec::len), Some(1));
    assert_eq!(page1["users"][0]["userId"], MEMBER);
    assert_eq!(page1["users"][0]["status"], "NotReachable");
    assert_eq!(page1["users"][0]["userEmail"], "bob@example.com");
    assert!(page1["users"][0]["reasons"]
        .as_array()
        .is_some_and(|r| !r.is_empty()));

    // Invalid limit (> 500 or non-digits) -> 400 BadData.
    let (status, _) = w
        .get("/on-call-readiness/project?limit=501", Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = w
        .get("/on-call-readiness/project?limit=12abc", Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 10-second cache hit vs ?refresh=true bypass.
    let (status, before_change) = w
        .get(&format!("/on-call-readiness/user/{MEMBER}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::OK, "{before_change}");
    assert_eq!(before_change["status"], "NotReachable");

    // Verify a method + cover all severities for MEMBER, then immediately query without refresh (cached 10s).
    w.readiness(MEMBER).await?;
    if let Some(mut prof) = w.store.get_user_readiness(PROJ, MEMBER).await? {
        for cell in &mut prof.coverage {
            cell.has_rule = true;
        }
        w.store.upsert_user_readiness(prof).await?;
    }
    let (status, cached) = w
        .get(&format!("/on-call-readiness/user/{MEMBER}"), Who::Admin)
        .await?;
    assert_eq!(status, StatusCode::OK, "{cached}");
    assert_eq!(cached["status"], "NotReachable");

    // `?refresh=true` bypasses and clears the cache immediately.
    let (status, refreshed) = w
        .get(
            &format!("/on-call-readiness/user/{MEMBER}?refresh=true"),
            Who::Admin,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_eq!(refreshed["status"], "Ready");

    // Batch setup reminders (`{ userIds: [...] }`) throttle in cache without mutating readiness
    // profiles. MEMBER's method is verified no more; VIEWER is unknown to the project.
    w.unreachable(MEMBER).await?;
    let (status, batch1) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::Admin,
            json!({ "userIds": [MEMBER, VIEWER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{batch1}");
    assert_eq!(batch1["sentCount"], 1);
    assert_eq!(batch1["skippedCount"], 1);
    assert_eq!(batch1["failedCount"], 0);
    assert_eq!(batch1["results"][0]["outcome"], "Sent");
    assert_eq!(batch1["results"][1]["outcome"], "SkippedNotAMember");
    // Verify cache key was written.
    let throttle_key = format!("oncall-setup-reminder-{PROJ}:{MEMBER}");
    assert!(cache.get(&throttle_key).await?.is_some());

    // Second batch immediately skips MEMBER as already reminded.
    let (status, batch2) = w
        .post(
            "/on-call-readiness/send-setup-reminder",
            Who::Admin,
            json!({ "userIds": [MEMBER] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{batch2}");
    assert_eq!(batch2["sentCount"], 0);
    assert_eq!(batch2["skippedCount"], 1);
    assert_eq!(batch2["results"][0]["outcome"], "SkippedThrottled");
    Ok(())
}

ou_domain_incidents::twin_tests!(
    on_duty_lists_only_the_policies_that_page_the_caller,
    a_key_press_acknowledges_a_page_only_when_twilio_signed_it,
    a_key_press_is_refused_with_a_keypad_token_of_another_call,
    a_wrong_key_is_asked_again_twice_then_answered,
    a_key_press_of_2_escalates_the_page_from_the_call,
    page_links_answer_an_unknown_item_and_pass_on_by_keypad_or_button,
    a_ladder_applies_the_project_s_default_and_needs_a_step,
    a_server_on_a_shipped_secret_signs_its_pages_with_its_own_key,
    a_shipped_placeholder_passed_as_the_key_signs_nothing,
    reading_a_schedule_s_layers_takes_the_permission_to_read_them,
    the_timeline_serves_a_window_it_can_read,
    saving_layers_keeps_what_each_layer_is,
    a_layer_keeps_no_holidays_of_another_project,
    a_fire_drill_takes_the_permission_to_read_its_monitor,
    a_fire_drill_starts_for_a_failure_named_as_node_reads_it,
    readiness_reads_list_whom_they_find_in_order,
    a_setup_reminder_goes_once_a_day_to_a_person_with_something_missing,
    a_setup_reminder_that_cannot_be_sent_says_so_in_nodes_words,
    previews_read_who_a_page_or_drill_would_reach,
    readiness_wire_shape_caching_refresh_pagination_and_batch_throttle,
);
