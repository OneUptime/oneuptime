use super::schedules_and_engine::active_hours_schedule;
use super::*;

// ============================================================================
// Passing a page on, and acknowledging it (OnCallPagePassOn.ts, OnCallPagePassOnAPI.ts)
// ============================================================================

const NOT_PAGED_SENTENCE: &str = "You are not being paged about this right now.";

async fn a_page_is_passed_on_and_acknowledged_only_by_whom_it_pages() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;

    // Somebody the run never paged has nothing to pass on, and acknowledges nothing.
    let (status, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Responder,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "pages": [] }));
    let (status, body) = w.pass_on(Who::Responder, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "answers": [{ "passedOn": false, "refusal": "NotPaged", "sentence": NOT_PAGED_SENTENCE }] })
    );
    let (status, body) = w
        .post(
            &format!("/on-call-page/acknowledge/incident/{INCIDENT}"),
            Who::Responder,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "acknowledged": 0 }));
    let unchanged = w.run(&run.id).await?;
    assert_eq!(unchanged.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(
        unchanged.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    assert!(unchanged.acknowledged_at.is_none());
    assert!(unchanged.passed_on_user_ids.is_empty());
    assert_eq!(w.dispatcher.sent().len(), 1);

    // MEMBER is paged: they see what passing on would do, then pass it on.
    let (status, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pages"][0]["executionLogId"], json!(run.id));
    assert_eq!(
        body["pages"][0]["preview"],
        json!({
            "outcome": "NextRulePaged",
            "isPreview": true,
            "isDirectPage": false,
            "policyName": "Primary",
            "rule": { "order": 2, "name": "Level 2" },
            "ruleCount": 2,
            "pagedNames": [],
            "stillPagedNames": [],
            "levelChoices": [{ "escalationRuleId": RULE_2, "order": 2, "name": "Level 2" }],
        })
    );
    assert_eq!(
        body["pages"][0]["sentence"],
        "This will immediately page Level\u{a0}2\u{a0}of\u{a0}2, without waiting."
    );
    let (status, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    let answer = &body["answers"][0];
    assert_eq!(body["answers"].as_array().map(Vec::len), Some(1));
    assert_eq!(answer["passedOn"], true);
    assert_eq!(answer["executionLogId"], run.id);
    assert_eq!(
        answer["result"],
        json!({
            "outcome": "NextRulePaged",
            "isPreview": false,
            "isDirectPage": false,
            "policyName": "Primary",
            "rule": { "order": 2, "name": "Level 2" },
            "ruleCount": 2,
            "pagedNames": ["Someone"],
            "stillPagedNames": [],
        })
    );
    assert_eq!(
        answer["sentence"],
        "The policy is now paging Level\u{a0}2\u{a0}of\u{a0}2: Someone."
    );
    assert_eq!(answer["advance"]["executedRuleId"], RULE_2);
    assert_eq!(answer["advance"]["pagedUserIds"], json!([THIRD]));
    let member_page = w
        .pages(&run.id)
        .await?
        .into_iter()
        .find(|p| p.user_id == MEMBER)
        .ok_or("page")?;
    assert_eq!(
        member_page.status,
        UserNotificationExecutionStatus::PassedOn
    );

    // THIRD acknowledges their own page: one page, and the run is taken.
    let (status, body) = w
        .post(
            &format!("/on-call-page/acknowledge/incident/{INCIDENT}"),
            Who::Third,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "acknowledged": 1 }));
    let taken = w.run(&run.id).await?;
    assert_eq!(taken.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(taken.acknowledged_by_user_id.as_deref(), Some(THIRD));
    Ok(())
}

/// The answer of one page passed on: its outcome.
fn outcome_of(answer: &Value) -> &str {
    answer["result"]["outcome"].as_str().unwrap_or_default()
}

async fn passing_on_is_refused_as_node_refuses_it() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;

    // A level that is not one passing on may page is refused before anything changes.
    let (status, body) = w
        .pass_on(Who::Member, json!({ "targetEscalationRuleId": RULE_1 }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "answers": [{
            "executionLogId": run.id,
            "passedOn": false,
            "refusal": "LevelNotAvailable",
            "sentence": "The policy's levels have changed, so nothing was escalated. Escalate again to pick a level.",
        }] })
    );
    assert_eq!(
        w.pages(&run.id).await?[0].status,
        UserNotificationExecutionStatus::Scheduled
    );
    assert!(w.run(&run.id).await?.passed_on_user_ids.is_empty());
    assert_eq!(
        line_statuses(&w, &run.id, MEMBER).await?,
        ["Notification Sent"]
    );

    // Picking the next level is no pick; then the page is theirs no more.
    let (_, body) = w
        .pass_on(Who::Member, json!({ "targetEscalationRuleId": RULE_2 }))
        .await?;
    assert_eq!(outcome_of(&body["answers"][0]), "NextRulePaged");
    assert_eq!(body["answers"][0]["advance"]["skippedRuleIds"], json!([]));
    assert_eq!(line_statuses(&w, &run.id, MEMBER).await?, ["Passed On"]);
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(body["answers"][0]["refusal"], "AlreadyPassedOn");
    assert_eq!(
        body["answers"][0]["sentence"],
        "You escalated it already, so this policy will not page you again for it."
    );
    let (_, body) = w
        .post(
            &format!("/on-call-page/acknowledge/incident/{INCIDENT}"),
            Who::Third,
            json!({}),
        )
        .await?;
    assert_eq!(body, json!({ "acknowledged": 1 }));
    // Taken: THIRD's page answered, the run with it.
    let (_, body) = w.pass_on(Who::Third, json!({})).await?;
    assert_eq!(body["answers"][0]["refusal"], "RecordAcknowledged");
    assert_eq!(
        body["answers"][0]["sentence"],
        "It is already acknowledged, so there is nothing to escalate."
    );

    // A run that is not there pages nobody; a test page is never passed on.
    let missing = w
        .state
        .escalation_engine
        .pass_on_execution("00000000-0000-4000-8000-000000000000", MEMBER, None)
        .await?;
    assert_eq!(
        missing,
        PassOnOutcome::refused(
            Some("00000000-0000-4000-8000-000000000000"),
            PassOnRefusal::NotPaged
        )
    );
    let (test_run, _) = w.test_page_to(MEMBER).await?;
    let test = w
        .state
        .escalation_engine
        .pass_on_execution(&test_run, MEMBER, None)
        .await?;
    assert_eq!(test.refusal, Some(PassOnRefusal::PageOver));
    assert!(w
        .state
        .escalation_engine
        .pass_on_preview(&test_run, MEMBER)
        .await?
        .is_none());
    Ok(())
}

async fn a_page_that_could_not_go_out_is_over() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.dispatcher.set_user_undeliverable(MEMBER, true);
    w.start(INCIDENT).await?;
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(body["answers"][0]["refusal"], "PageOver");
    Ok(())
}

async fn the_run_waits_for_whoever_else_is_on_the_level() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER, THIRD]).await?;
    w.rule(RULE_2, 2, 10, &[ADMIN]).await?;
    let run = w.start(INCIDENT).await?;

    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    let answer = &body["answers"][0];
    assert_eq!(answer["passedOn"], true);
    assert_eq!(outcome_of(answer), "OthersStillPaged");
    assert!(answer.get("advance").is_none());
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_1)
    );
    assert_eq!(w.dispatcher.sent().len(), 2);

    // The last of them passing on moves the run on.
    let (_, body) = w.pass_on(Who::Third, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "NextRulePaged");
    assert_eq!(
        body["answers"][0]["advance"]["pagedUserIds"],
        json!([ADMIN])
    );
    Ok(())
}

async fn a_page_from_a_level_the_run_moved_past_moves_nothing() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;

    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "AlreadyEscalated");
    assert!(body["answers"][0].get("advance").is_none());
    assert_eq!(
        w.run(&run.id)
            .await?
            .last_executed_escalation_rule_id
            .as_deref(),
        Some(RULE_2)
    );
    assert_eq!(w.dispatcher.sent().len(), 2);
    Ok(())
}

async fn passing_on_the_last_level_starts_the_policy_again_or_stops_it() -> TestResult {
    // With a repeat left, the policy starts again from its first level.
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    let (_, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Third,
        )
        .await?;
    assert_eq!(
        body["pages"][0]["preview"],
        json!({
            "outcome": "PolicyStartedAgain",
            "isPreview": true,
            "isDirectPage": false,
            "policyName": "Primary",
            "rule": { "order": 1, "name": "Level 1" },
            "ruleCount": 2,
            "pagedNames": [],
            "stillPagedNames": [],
        })
    );
    let (_, body) = w.pass_on(Who::Third, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "PolicyStartedAgain");
    let again = w.run(&run.id).await?;
    assert_eq!(again.executed_policy_repeats, 1);
    assert_eq!(
        again.last_executed_escalation_rule_id.as_deref(),
        Some(RULE_1)
    );
    Ok(())
}

async fn passing_on_the_last_level_of_a_policy_that_does_not_repeat_ends_the_run() -> TestResult {
    // Without a repeat left, the run ends.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let (_, body) = w
        .get(
            &format!("/on-call-page/pass-on/incident/{INCIDENT}"),
            Who::Member,
        )
        .await?;
    assert_eq!(
        body["pages"][0]["preview"],
        json!({
            "outcome": "PagingStopped",
            "isPreview": true,
            "isDirectPage": false,
            "policyName": "Primary",
            "ruleCount": 1,
            "pagedNames": [],
            "stillPagedNames": [],
        })
    );
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "PagingStopped");
    assert_eq!(
        body["answers"][0]["advance"]["status"],
        "Execution Completed"
    );
    assert_eq!(
        w.run(&run.id).await?.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    Ok(())
}

async fn what_passing_on_came_to_is_told_from_where_the_run_is() -> TestResult {
    // The next level paged nobody, and the run ended there.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[]).await?;
    let run = w.start(INCIDENT).await?;
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(outcome_of(&body["answers"][0]), "PagingStopped");
    assert_eq!(
        body["answers"][0]["advance"]["skippedRuleIds"],
        json!([RULE_2])
    );
    assert_eq!(
        w.run(&run.id).await?.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    Ok(())
}

async fn passing_on_a_run_that_ended_while_the_page_went_out_moves_nothing() -> TestResult {
    // A run that ended while the person's page still goes out: passed on, nothing moves.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(
        w.run(&run.id).await?.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    let (_, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(body["answers"][0]["passedOn"], true);
    assert_eq!(outcome_of(&body["answers"][0]), "PagingStopped");
    assert!(body["answers"][0].get("advance").is_none());
    Ok(())
}

async fn passing_on_a_run_somebody_else_moves_is_told_as_moved_past() -> TestResult {
    // A run somebody else is moving on: told as moved past the person's level.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let mut run = w.start(INCIDENT).await?;
    run.status = OnCallDutyPolicyStatus::Started;
    w.store.upsert_execution_log(run.clone()).await?;
    let answer = w
        .state
        .escalation_engine
        .pass_on_execution(&run.id, MEMBER, None)
        .await?;
    assert_eq!(
        answer.result.map(|r| r.outcome),
        Some(PassOnOutcomeKind::AlreadyEscalated)
    );
    assert_eq!(answer.advance.map(|a| a.claimed), Some(false));
    Ok(())
}

async fn passing_on_answers_for_each_run_of_the_record() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;
    // A second policy, without RULE_3, pages MEMBER about the same incident.
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: FOREIGN_POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Second".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: "55555555-5555-4555-8555-555555555559".to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            name: "Only".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![MEMBER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: "55555555-5555-4555-8555-55555555555a".to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            name: "After".to_string(),
            order: 2,
            escalate_after_in_minutes: 10,
            user_ids: vec![VIEWER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    let first = w.start(INCIDENT).await?;
    let (second, _) = w
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;

    // A run named in the body is the only one passed on; a malformed one is refused.
    let (status, body) = w
        .pass_on(Who::Member, json!({ "executionLogId": "not-an-id" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Invalid execution log ID.");

    // RULE_3 is a level of the first run only: it is paged there, and the second run's
    // refusal is told beside it.
    let (_, body) = w
        .pass_on(Who::Member, json!({ "targetEscalationRuleId": RULE_3 }))
        .await?;
    let answers = body["answers"].as_array().ok_or("answers")?;
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0]["executionLogId"], first.id);
    assert_eq!(answers[0]["advance"]["skippedRuleIds"], json!([RULE_2]));
    assert_eq!(answers[0]["advance"]["executedRuleId"], RULE_3);
    assert_eq!(answers[1]["executionLogId"], second.id);
    assert_eq!(answers[1]["refusal"], "LevelNotAvailable");

    // Then the second run alone, by its id: nothing passed on elsewhere, and the refusal of
    // the first is not told.
    let (_, body) = w
        .pass_on(Who::Member, json!({ "executionLogId": second.id }))
        .await?;
    let answers = body["answers"].as_array().ok_or("answers")?;
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["executionLogId"], second.id);
    assert_eq!(outcome_of(&answers[0]), "NextRulePaged");
    Ok(())
}

// ============================================================================
// Who is asked: a person, or any principal (CommonAPI.assertAuthenticatedProjectMember)
// ============================================================================

async fn an_api_key_reads_no_person_s_on_call_and_is_asked_who_it_may_cover() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.schedule(&[ADMIN]).await?;
    w.readiness(MEMBER).await?;
    w.drill_monitor(&[POLICY]).await?;
    let range = json!({ "startsAt": t0() - Duration::days(1), "endsAt": t0() });
    let (status, body) = w
        .post(
            "/on-call-duty-policy-time-log/minutes-by-user",
            Who::Key,
            range,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&body), NOT_AUTHORIZED);
    let reads = [
        format!("/on-call-readiness/policy/{POLICY}"),
        "/on-call-readiness/project".to_string(),
        format!("/on-call-readiness/user/{MEMBER}"),
        "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-02T00:00:00Z".to_string(),
        format!("/on-call-test-page/fire-drill/last/{MONITOR}"),
    ];
    for uri in &reads {
        let (status, body) = w.get(uri, Who::Key).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        assert_eq!(message_of(&body), NOT_AUTHORIZED, "{uri}");
        // A person reads each of them.
        let (status, body) = w.get(uri, Who::Admin).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }

    // An API key is asked whom it may add overrides for, as a member is: nobody as itself.
    let (status, body) = w
        .post(
            "/on-call-duty-policy-user-override/add-access",
            Who::Key,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "global": true,
            "onCallDutyPolicyIds": [],
            "onCallDutyPolicyScheduleIds": [],
            "canAddForSelf": false,
            "canAddForOthers": true,
            "userId": null,
        })
    );
    let (status, body) = w
        .post(
            "/on-call-duty-policy-user-override/add-access",
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "global": false,
            "onCallDutyPolicyIds": [],
            "onCallDutyPolicyScheduleIds": [],
            "canAddForSelf": true,
            "canAddForOthers": false,
            "userId": MEMBER,
        })
    );
    Ok(())
}

async fn a_page_route_names_its_record_exactly() -> TestResult {
    let w = world().await?;
    let unknown =
        "Unknown record type. Use one of: incident, alert, incident-episode, alert-episode.";
    for kind in ["Incident", "incidentepisode", "test-page", " alert"] {
        for (method, route) in [
            (Method::GET, "pass-on"),
            (Method::POST, "pass-on"),
            (Method::POST, "acknowledge"),
            (Method::GET, "seen"),
            (Method::POST, "seen"),
        ] {
            let uri = format!(
                "/on-call-page/{route}/{}/{INCIDENT}",
                kind.replace(' ', "%20")
            );
            let (status, body) = w.send(method.clone(), &uri, Who::Member, None).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(message_of(&body), unknown, "{uri}");
        }
    }
    let (status, body) = w
        .get("/on-call-page/seen/alert-episode/not-an-id", Who::Member)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "The record id is not a valid id.");
    for kind in ["incident", "alert", "incident-episode", "alert-episode"] {
        let (status, body) = w
            .get(
                &format!("/on-call-page/pass-on/{kind}/{INCIDENT}"),
                Who::Member,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{kind}");
        assert_eq!(body, json!({ "pages": [] }));
    }
    Ok(())
}

// ============================================================================
// Ending an override now (OnCallDutyPolicyUserOverrideService.endNow, UserOverrideEdit.ts)
// ============================================================================

async fn an_override_ends_now_at_the_start_of_the_minute() -> TestResult {
    let w = world().await?;
    let at =
        |minutes: i64, seconds: i64| t0() + Duration::minutes(minutes) + Duration::seconds(seconds);
    let end_now = |id: &str| format!("/on-call-duty-policy-user-override/{id}/end-now");
    w.clock.set(at(0, 30));

    // Under way since an hour: it ends at the start of this minute.
    let under_way = "66666666-6666-4666-8666-666666666601";
    w.override_of_member(under_way, at(-60, 0), at(120, 0))
        .await?;
    let (status, body) = w.post(&end_now(under_way), Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "_id": under_way, "endsAt": t0() }));
    let stored = w.store.get_override(under_way).await?.ok_or("override")?;
    assert_eq!(stored.record.ends_at, t0());

    // Started within this minute: it ends now.
    let just_started = "66666666-6666-4666-8666-666666666602";
    w.override_of_member(just_started, at(0, 10), at(120, 0))
        .await?;
    let (_, body) = w
        .post(&end_now(just_started), Who::Member, json!({}))
        .await?;
    assert_eq!(body, json!({ "_id": just_started, "endsAt": at(0, 30) }));

    // Ended, not started, or ending within the minute anyway: refused, unchanged.
    let refusals = [
        (at(-60, 0), at(0, 30), "This override has already ended, so it can't be changed. Add a new override instead."),
        (at(0, 31), at(120, 0), "This override hasn't started yet, so there is nothing to end. To call it off, delete it."),
        (at(-60, 0), at(0, 59), "This override ends within the minute, so there is nothing left to end."),
    ];
    for (i, (starts_at, ends_at, refusal)) in refusals.into_iter().enumerate() {
        let id = format!("66666666-6666-4666-8666-66666666661{i}");
        w.override_of_member(&id, starts_at, ends_at).await?;
        let (status, body) = w.post(&end_now(&id), Who::Member, json!({})).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
        assert_eq!(message_of(&body), refusal);
        assert_eq!(
            w.store
                .get_override(&id)
                .await?
                .ok_or("override")?
                .record
                .ends_at,
            ends_at
        );
    }

    let (status, body) = w
        .post(
            &end_now("66666666-6666-4666-8666-666666666699"),
            Who::Member,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        message_of(&body),
        "This user override was not found. It may have been deleted: read the overrides again."
    );
    let (status, body) = w
        .post(&end_now("not-an-id"), Who::Member, json!({}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "Invalid override ID.");
    Ok(())
}

async fn an_override_is_ended_by_who_may_change_overrides() -> TestResult {
    let w = world().await?;
    let id = "66666666-6666-4666-8666-666666666620";
    let uri = format!("/on-call-duty-policy-user-override/{id}/end-now");
    w.override_of_member(id, t0() - Duration::hours(1), t0() + Duration::hours(2))
        .await?;
    // A Viewer reads it but may not change it; one who reads no overrides does not find it.
    let (status, body) = w.post(&uri, Who::Viewer, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&body),
        "You do not have permission to end this override."
    );
    let (status, body) = w.post(&uri, Who::Responder, json!({})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        message_of(&body),
        "This user override was not found. It may have been deleted: read the overrides again."
    );
    // Why it cannot end is told before who may end it.
    let ended = "66666666-6666-4666-8666-666666666621";
    w.override_of_member(ended, t0() - Duration::hours(2), t0() - Duration::hours(1))
        .await?;
    let (status, _) = w
        .post(
            &format!("/on-call-duty-policy-user-override/{ended}/end-now"),
            Who::Viewer,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Another project member ends MEMBER's override.
    let (status, body) = w.post(&uri, Who::Third, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        w.store
            .get_override(id)
            .await?
            .ok_or("override")?
            .record
            .ends_at,
        t0()
    );
    Ok(())
}

// ============================================================================
// How a run moves through its levels (OnCallEscalationAdvance.ts)
// ============================================================================

/// The run's line statuses for levels (no person), in order.
async fn level_lines(
    w: &World,
    run_id: &str,
) -> Result<Vec<(Option<String>, String)>, Box<dyn std::error::Error>> {
    Ok(w.store
        .list_execution_log_timelines(run_id)
        .await?
        .into_iter()
        .filter(|line| line.alerted_user_id.is_none())
        .map(|line| (line.escalation_rule_id, line.status_message))
        .collect())
}

async fn a_pass_that_reached_somebody_starts_again_past_empty_levels() -> TestResult {
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert!(moved.claimed);
    assert_eq!(moved.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(moved.skipped_rule_ids, [RULE_2]);
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_1));
    let again = w.run(&run.id).await?;
    assert_eq!(again.executed_policy_repeats, 1);
    assert_eq!(
        level_lines(&w, &run.id).await?,
        [(
            Some(RULE_2.to_string()),
            "This level has no responders, so the policy moved on at once.".to_string()
        )]
    );

    // The second pass reaches nobody past its first level, and is not started again.
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(w.run(&run.id).await?.status_message, "Execution completed.");
    Ok(())
}

async fn a_run_that_reached_nobody_ends_saying_who_can_put_it_right() -> TestResult {
    let w = world().await?;
    w.policy(2).await?;
    w.rule(RULE_1, 1, 10, &[]).await?;
    let run = w.start(INCIDENT).await?;
    let ended = w.run(&run.id).await?;
    assert_eq!(
        ended.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert_eq!(ended.executed_policy_repeats, 0);
    assert_eq!(
        ended.status_message,
        "Execution completed, but no one was notified: no escalation rule of this policy had anybody to page. This policy's owners should add responders to its escalation rules, or check who is on call in its schedules."
    );
    Ok(())
}

async fn a_merged_page_counts_as_reaching_its_person() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.start(INCIDENT).await?;
    let second = w.start(INCIDENT).await?;
    assert_eq!(
        line_statuses(&w, &second.id, MEMBER).await?,
        ["Already Paged"]
    );
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&second.id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(
        w.run(&second.id).await?.status_message,
        "Execution completed."
    );
    Ok(())
}

async fn everybody_passing_it_on_ends_the_run_saying_so() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.pass_on(Who::Member, json!({})).await?;
    let ended = w.run(&run.id).await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(
        ended.status_message,
        "Execution completed: everybody it paged escalated it."
    );
    Ok(())
}

async fn a_level_whose_pages_could_not_go_out_is_passed_at_once() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.dispatcher.set_user_undeliverable(MEMBER, true);
    let (run, started) = w
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(started.skipped_rule_ids, [RULE_1]);
    assert_eq!(started.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(started.paged_user_ids, [THIRD]);
    assert_eq!(line_statuses(&w, &run.id, MEMBER).await?, ["Error"]);
    assert_eq!(
        level_lines(&w, &run.id).await?,
        [(
            Some(RULE_1.to_string()),
            "Nobody at this level could be paged, so the policy moved on at once.".to_string()
        )]
    );
    let message = w
        .messages(&run.id, MEMBER)
        .await?
        .into_iter()
        .next()
        .ok_or("no message")?;
    assert_eq!(message.status, "Error");
    Ok(())
}

async fn a_test_page_walks_the_levels_once_and_never_waits_for_hours() -> TestResult {
    // Not started again when nobody answers it.
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY, "walksEscalation": true }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let run_id = sent["executionLogId"].as_str().ok_or("run")?.to_string();
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&run_id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    let run = w.run(&run_id).await?;
    assert_eq!(run.executed_policy_repeats, 0);
    assert_eq!(
        run.status_message,
        "Test ended: it went through every escalation level and nobody acknowledged it."
    );
    Ok(())
}

/// Sends the test that `path` starts, with `body` and whether it goes through every level, and
/// answers its run. A policy is tested once in five minutes: not so here.
async fn test_run(
    w: &World,
    (path, body): (&str, &Value),
    walks_escalation: bool,
) -> Result<ExecutionLogRecord, Box<dyn std::error::Error>> {
    let cache = Arc::new(LocalCacheBackend::new(64));
    w.state
        .set_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>, cache);
    let mut body = body.clone();
    body["walksEscalation"] = json!(walks_escalation);
    let (status, sent) = w.post(path, Who::Admin, body).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {sent}");
    let run = sent["executionLogId"]
        .as_str()
        .or(sent["runs"][0]["executionLogId"].as_str());
    w.run(run.ok_or("no run")?).await
}

async fn a_test_of_the_first_level_pages_no_other_level() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.drill_monitor(&[POLICY]).await?;
    let policy_test = json!({ "onCallDutyPolicyId": POLICY });
    let drill = json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY });
    for test in [
        ("/on-call-test-page/page-policy", &policy_test),
        ("/on-call-test-page/fire-drill/start", &drill),
    ] {
        // Nobody is on the first level: the test ends, and says so.
        let before = w.dispatcher.sent().len();
        let run = test_run(&w, test, false).await?;
        assert_eq!(
            (run.status, run.status_message.as_str()),
            (
                OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified,
                "Test ended: the first escalation level reached nobody. Each person's line says why."
            ),
            "{test:?}"
        );
        assert_eq!(w.dispatcher.sent().len(), before, "{test:?}");

        // One of every level goes on to the second, as a page does.
        let run = test_run(&w, test, true).await?;
        assert_eq!(run.status, OnCallDutyPolicyStatus::Executing, "{test:?}");
        assert_eq!(
            run.last_executed_escalation_rule_id.as_deref(),
            Some(RULE_2)
        );
        assert_eq!(w.dispatcher.sent().len(), before + 1, "{test:?}");
    }
    Ok(())
}

async fn a_test_of_the_first_level_waits_there_for_its_answer() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 1, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 1, &[THIRD]).await?;
    let test = json!({ "onCallDutyPolicyId": POLICY });
    let run = test_run(&w, ("/on-call-test-page/page-policy", &test), false).await?;

    w.clock.advance(Duration::minutes(5));
    let left = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert!(!left.claimed);
    let result = format!("/on-call-test-page/result/{}", run.id);
    let (_, waiting) = w.get(&result, Who::Admin).await?;
    assert_eq!(waiting["status"], "Paging", "{waiting}");
    assert_eq!(
        waiting["statusMessage"],
        "Test page sent to the first escalation level. Waiting for somebody to acknowledge it."
    );

    let message = first_message(&w, &run.id, MEMBER).await?.id;
    let acknowledge = format!("/on-call-test-page/acknowledge/{message}");
    let (status, answer) = w.post(&acknowledge, Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, answered) = w.get(&result, Who::Admin).await?;
    assert_eq!(answered["status"], "Acknowledged", "{answered}");
    assert_eq!(answered["acknowledgedAfterSeconds"], 300);
    assert_eq!(w.dispatcher.sent().len(), 1);
    Ok(())
}

async fn a_test_page_is_never_held_for_a_schedule_s_off_hours() -> TestResult {
    // A schedule in its off hours holds a run of the policy, but never its test. t0 is 10:00.
    let w = world().await?;
    w.policy(0).await?;
    active_hours_schedule(&w, SCHEDULE, &[], 12, 17).await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: vec![SCHEDULE.to_string()],
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    let held = w.start(INCIDENT).await?;
    assert_eq!(held.status, OnCallDutyPolicyStatus::Waiting);
    assert_eq!(held.wait_until, Some(t0() + Duration::hours(2)));
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let test = w.run(sent["executionLogId"].as_str().ok_or("run")?).await?;
    assert_eq!(
        test.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert!(test.wait_until.is_none());
    Ok(())
}

async fn a_page_merges_only_into_another_run_s_open_page_and_never_a_test_s() -> TestResult {
    // A pass started again pages its person again, not into their page of the pass before.
    let w = world().await?;
    w.policy(1).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    let again = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(again.paged_user_ids, [MEMBER]);
    assert!(again.merged_user_ids.is_empty());
    assert_eq!(w.dispatcher.sent().len(), 2);
    Ok(())
}

async fn a_page_still_starting_stands_for_another_run_s() -> TestResult {
    // A page still starting stands for another run's.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let first = w.start(INCIDENT).await?;
    let mut page = w.pages(&first.id).await?.remove(0);
    page.status = UserNotificationExecutionStatus::Started;
    w.store.upsert_user_on_call_log(page.clone()).await?;
    let (_, second) = w
        .state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(second.merged_user_ids, [MEMBER]);
    Ok(())
}

async fn a_fire_drill_s_pages_never_merge() -> TestResult {
    // A fire drill of two policies pages MEMBER for each: a test's pages never merge.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: FOREIGN_POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Second".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: "55555555-5555-4555-8555-555555555559".to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: FOREIGN_POLICY.to_string(),
            name: "Only".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![MEMBER.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    w.drill_monitor(&[POLICY, FOREIGN_POLICY]).await?;
    let (status, body) = w
        .post(
            "/on-call-test-page/fire-drill/start",
            Who::Admin,
            json!({ "monitorId": MONITOR, "eventKey": DRILL_KEY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let runs = body["executionLogIds"].as_array().ok_or("no runs")?;
    assert_eq!(runs.len(), 2, "{body}");
    for run in runs {
        let pages = w.pages(run.as_str().ok_or("no id")?).await?;
        let statuses: Vec<_> = pages.iter().map(|page| page.status).collect();
        assert_eq!(statuses, [UserNotificationExecutionStatus::Scheduled]);
    }
    assert_eq!(w.dispatcher.sent().len(), 2);
    Ok(())
}

async fn a_level_waits_as_long_as_it_did_when_it_started() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 30, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    assert_eq!(
        w.run(&run.id)
            .await?
            .execute_next_escalation_rule_in_minutes,
        10
    );
    // The level's wait is made longer while it pages: this wait stays as it started.
    w.rule(RULE_1, 1, 60, &[MEMBER]).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(
        w.run(&run.id)
            .await?
            .execute_next_escalation_rule_in_minutes,
        30
    );
    w.clock.advance(Duration::minutes(29));
    let early = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert!(!early.claimed);
    Ok(())
}

async fn the_next_level_is_read_from_where_the_run_s_level_is_now() -> TestResult {
    // The level the run is on was moved to the end: no level comes after it.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.rule(RULE_1, 5, 10, &[MEMBER]).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(moved.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert!(moved.paged_user_ids.is_empty());
    Ok(())
}

async fn a_deleted_level_is_followed_by_the_level_at_its_place() -> TestResult {
    // The level the run is on was deleted: a level at its place comes next.
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_3, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    w.rule(RULE_2, 2, 10, &[ADMIN]).await?;
    w.store.delete_escalation_rule(POLICY, RULE_3).await?;
    w.clock.advance(Duration::minutes(11));
    let moved = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(moved.paged_user_ids, [ADMIN]);
    Ok(())
}

/// Deleting the last level of a repeating policy while a run is waiting on it must still repeat
/// from level 1 instead of ending the pass as if nobody had been reached (#21644).
async fn deleting_the_last_level_of_a_repeating_policy_still_repeats_from_level_1() -> TestResult {
    let w = world().await?;
    w.policy(2).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    let on_two = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(on_two.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(on_two.paged_user_ids, [THIRD]);

    // Delete Level 2 while the run is waiting on it: FK nulls `lastExecutedEscalationRuleId`
    // while `lastExecutedEscalationRuleOrder` stays 2.
    assert!(w.store.delete_escalation_rule(POLICY, RULE_2).await?);
    let waiting = w.run(&run.id).await?;
    assert_eq!(waiting.last_executed_escalation_rule_id, None);
    assert_eq!(waiting.last_executed_escalation_rule_order, 2);

    w.clock.advance(Duration::minutes(11));
    let repeated = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(repeated.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(repeated.executed_rule_id.as_deref(), Some(RULE_1));
    assert_eq!(repeated.paged_user_ids, [MEMBER]);
    let after = w.run(&run.id).await?;
    assert_eq!(after.executed_policy_repeats, 1);
    Ok(())
}

/// Deleting the sole level of a policy while a run is waiting on it ends the run as completed
/// rather than reporting an error that the policy had no escalation rules (#21644).
async fn deleting_the_sole_level_while_waiting_completes_the_run_without_error() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    assert!(w.store.delete_escalation_rule(POLICY, RULE_1).await?);
    let waiting = w.run(&run.id).await?;
    assert_eq!(waiting.last_executed_escalation_rule_id, None);
    assert_eq!(waiting.last_executed_escalation_rule_order, 1);

    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert!(ended.paged_user_ids.is_empty());
    Ok(())
}

async fn only_the_level_the_run_is_on_moves_it_on_undelivered() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    w.rule(RULE_2, 2, 10, &[THIRD]).await?;
    w.rule(RULE_3, 3, 10, &[ADMIN]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    w.state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    // An earlier level's pages reported undelivered: the run stays where it is.
    let ignored = w
        .state
        .escalation_engine
        .advance_from_undelivered(&run.id, &undelivered(&run), None)
        .await?;
    assert!(!ignored.claimed);
    assert_eq!(ignored.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(w.dispatcher.sent().len(), 2);
    // The level it is on: the next level is paged at once.
    let on_level_2 = w.run(&run.id).await?;
    let moved = w
        .state
        .escalation_engine
        .advance_from_undelivered(&run.id, &undelivered(&on_level_2), None)
        .await?;
    assert_eq!(moved.executed_rule_id.as_deref(), Some(RULE_3));

    // A test page is never moved on so.
    let (status, sent) = w
        .post(
            "/on-call-test-page/page-policy",
            Who::Admin,
            json!({ "onCallDutyPolicyId": POLICY }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let test_page = w.run(sent["executionLogId"].as_str().ok_or("run")?).await?;
    let test = w
        .state
        .escalation_engine
        .advance_from_undelivered(&test_page.id, &undelivered(&test_page), None)
        .await?;
    assert!(!test.claimed);
    assert_eq!(test.executed_rule_id.as_deref(), Some(RULE_1));
    Ok(())
}

ou_domain_incidents::twin_tests!(
    a_page_is_passed_on_and_acknowledged_only_by_whom_it_pages,
    passing_on_is_refused_as_node_refuses_it,
    a_page_that_could_not_go_out_is_over,
    the_run_waits_for_whoever_else_is_on_the_level,
    a_page_from_a_level_the_run_moved_past_moves_nothing,
    passing_on_the_last_level_starts_the_policy_again_or_stops_it,
    passing_on_the_last_level_of_a_policy_that_does_not_repeat_ends_the_run,
    what_passing_on_came_to_is_told_from_where_the_run_is,
    passing_on_a_run_that_ended_while_the_page_went_out_moves_nothing,
    passing_on_a_run_somebody_else_moves_is_told_as_moved_past,
    passing_on_answers_for_each_run_of_the_record,
    a_page_route_names_its_record_exactly,
    an_override_ends_now_at_the_start_of_the_minute,
    an_override_is_ended_by_who_may_change_overrides,
    a_pass_that_reached_somebody_starts_again_past_empty_levels,
    a_run_that_reached_nobody_ends_saying_who_can_put_it_right,
    a_merged_page_counts_as_reaching_its_person,
    everybody_passing_it_on_ends_the_run_saying_so,
    a_level_whose_pages_could_not_go_out_is_passed_at_once,
    a_test_page_walks_the_levels_once_and_never_waits_for_hours,
    a_test_of_the_first_level_pages_no_other_level,
    a_test_of_the_first_level_waits_there_for_its_answer,
    a_test_page_is_never_held_for_a_schedule_s_off_hours,
    a_page_merges_only_into_another_run_s_open_page_and_never_a_test_s,
    a_page_still_starting_stands_for_another_run_s,
    a_fire_drill_s_pages_never_merge,
    a_level_waits_as_long_as_it_did_when_it_started,
    the_next_level_is_read_from_where_the_run_s_level_is_now,
    a_deleted_level_is_followed_by_the_level_at_its_place,
    deleting_the_last_level_of_a_repeating_policy_still_repeats_from_level_1,
    deleting_the_sole_level_while_waiting_completes_the_run_without_error,
    only_the_level_the_run_is_on_moves_it_on_undelivered,
    an_api_key_reads_no_person_s_on_call_and_is_asked_who_it_may_cover,
);
