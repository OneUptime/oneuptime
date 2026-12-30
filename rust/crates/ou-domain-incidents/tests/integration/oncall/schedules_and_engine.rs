use super::*;

// ============================================================================
// Saving a schedule's layers (ScheduleLayersSave.ts)
// ============================================================================

async fn layers_are_saved_on_the_version_they_were_read_at() -> TestResult {
    let w = world().await?;
    let schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    let version = ScheduleLayersSaveUtil::get_version(&schedule_layers_state_of(&schedule));
    let uri = format!("/on-call-duty-policy-schedule/{SCHEDULE}/save-layers");
    let made_to = |based_on: Value| -> Result<Value, Box<dyn std::error::Error>> {
        let mut save = unchanged_layers(&schedule)?;
        save["basedOnVersion"] = based_on;
        Ok(save)
    };

    // Saved changes are sent with the version they were made to, as Node names it.
    let (status, body) = w.post(&uri, Who::Member, made_to(json!(version))?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut unversioned = made_to(Value::Null)?;
    if let Some(save) = unversioned.as_object_mut() {
        save.remove("basedOnVersion");
    }
    let (status, body) = w.post(&uri, Who::Member, unversioned).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "Send basedOnVersion: the version of the layers your changes were made to. Read the layers again and send the version they are at."
    );
    let (status, _) = w.post(&uri, Who::Member, made_to(json!("  "))?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = w
        .post(&uri, Who::Member, made_to(json!("v".repeat(201)))?)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // 200 characters as JavaScript counts them, though more bytes: a version, if not this one.
    let (status, _) = w
        .post(&uri, Who::Member, made_to(json!("\u{e9}".repeat(200)))?)
        .await?;
    assert_eq!(status, StatusCode::CONFLICT);

    // Changes made to layers that changed since are refused before what they change is asked
    // of the caller - once the caller has read the schedule.
    let (status, body) = w.post(&uri, Who::Viewer, made_to(json!("stale"))?).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        message_of(&body),
        "Someone else changed the layers of this schedule after you opened it, so your changes were not saved. Reload to see their changes, then make yours again."
    );
    let (status, body) = w
        .post(
            "/on-call-duty-policy-schedule/33333333-3333-4333-8333-333333333399/save-layers",
            Who::Member,
            json!({ "basedOnVersion": version, "layers": [] }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), "On-Call Schedule not found.");
    Ok(())
}

// ============================================================================
// User On-Call Time (OnCallTimeByUser.ts, OnCallTimeByUserQuery.ts)
// ============================================================================

async fn minutes_on_call_are_one_entry_a_person_as_the_page_lists_them() -> TestResult {
    let w = world().await?;
    let stint = |id: &str, user: &str, from: Duration, to: Option<Duration>| OnCallTimeLogRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        user_id: user.to_string(),
        on_call_duty_policy_id: None,
        starts_at: t0() + from,
        ends_at: to.map(|to| t0() + to),
    };
    for log in [
        stint(
            "77777777-7777-4777-8777-777777777702",
            MEMBER,
            Duration::minutes(-90),
            Some(Duration::minutes(-30)),
        ),
        stint(
            "77777777-7777-4777-8777-777777777701",
            THIRD,
            Duration::minutes(-90),
            Some(Duration::minutes(-50)),
        ),
        stint(
            "77777777-7777-4777-8777-777777777703",
            ADMIN,
            Duration::minutes(-120),
            None,
        ),
        stint(
            "77777777-7777-4777-8777-777777777704",
            VIEWER,
            Duration::minutes(-10),
            Some(Duration::seconds(-570)),
        ),
        // A person's first stint is where they are listed: a minute in the range, here.
        stint(
            "77777777-7777-4777-8777-777777777707",
            VIEWER,
            Duration::minutes(-95),
            Some(Duration::minutes(-59)),
        ),
        // Half a minute is no whole minute, and its person is listed.
        stint(
            "77777777-7777-4777-8777-777777777708",
            ONCALL_ADMIN,
            Duration::minutes(-5),
            Some(Duration::seconds(-270)),
        ),
        // Ended as the range starts, and started as it ends: neither is in it.
        stint(
            "77777777-7777-4777-8777-777777777705",
            EDITOR,
            Duration::minutes(-300),
            Some(Duration::minutes(-60)),
        ),
        stint(
            "77777777-7777-4777-8777-777777777706",
            RESPONDER,
            Duration::zero(),
            None,
        ),
    ] {
        w.store.upsert_time_log(log).await?;
    }
    for person in [ADMIN, VIEWER, THIRD, MEMBER, ONCALL_ADMIN] {
        w.readiness(person).await?;
    }
    let entry = |person: &str, minutes: i64| {
        json!({
            "userId": person,
            "minutes": minutes,
            "user": {
                "_id": person,
                "name": format!("Person {person}"),
                "email": format!("{person}@example.com"),
            },
        })
    };
    let uri = "/on-call-duty-policy-time-log/minutes-by-user";
    let (status, body) = w
        .post(
            uri,
            Who::Admin,
            json!({ "startsAt": t0() - Duration::minutes(60), "endsAt": t0() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The earliest first stint first; of two at one moment, the one with the smaller id.
    assert_eq!(
        body,
        json!({ "users": [
            entry(ADMIN, 60),
            entry(VIEWER, 1),
            entry(THIRD, 10),
            entry(MEMBER, 30),
            entry(ONCALL_ADMIN, 0),
        ] })
    );

    // A range that ends before it starts is answered, as Node answers it.
    let (status, body) = w
        .post(
            uri,
            Who::Admin,
            json!({ "startsAt": t0(), "endsAt": t0() - Duration::minutes(60) }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "users": [entry(ADMIN, 0)] }));

    // A range without both its ends as dates is refused in Node's words.
    for range in [
        json!({ "startsAt": t0() }),
        json!({ "startsAt": "yesterday", "endsAt": t0() }),
        json!({ "startsAt": 5, "endsAt": t0() }),
    ] {
        let (status, body) = w.post(uri, Who::Admin, range).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            message_of(&body),
            "The request must say when the range starts and when it ends, as dates."
        );
    }
    Ok(())
}

// ============================================================================
// Page links (UserOnCallLogTimelineAPI.ts)
// ============================================================================

async fn opening_an_acknowledge_link_acknowledges_nothing() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    let item = w
        .messages(&run.id, MEMBER)
        .await?
        .into_iter()
        .next()
        .ok_or("no message")?;
    let uri = format!("/user-notification-log-timeline/acknowledge/{}", item.id);

    let token = w.page_token(&item.id)?;

    // Opened - by a mail scanner, say - it shows the page whose button acknowledges, the
    // link's token carried on; nobody is told who referred them there.
    let opened = format!("{uri}?pageToken={token}");
    let request = Request::builder().uri(&opened).body(Body::empty())?;
    let response = w.app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("referrer-policy")
            .map(|v| v.as_bytes()),
        Some(&b"no-referrer"[..])
    );
    let page = response.into_body().collect().await?.to_bytes();
    let page = String::from_utf8(page.to_vec())?;
    assert!(page.contains(&format!(
        "<form method=\"POST\" action=\"/api/user-notification-log-timeline/acknowledge/{}\"><input type=\"hidden\" name=\"pageToken\" value=\"{token}\">",
        item.id
    )), "missing /api acknowledge form action: {page}");
    let still = w.run(&run.id).await?;
    assert_eq!(still.status, OnCallDutyPolicyStatus::Executing);
    assert!(still.acknowledged_at.is_none());

    // A link without the page's token - none, another page's, an expired one, one signed
    // with another key, or something else signed - draws no button, and a press with it
    // acknowledges nothing: knowing the notification's id is not enough.
    let other_page = w.page_token(MISSING)?;
    let expired = sign_page_link_token("enc-secret", &item.id, t0() - Duration::days(8))
        .ok_or("not signed")?;
    let other_key =
        sign_page_link_token(concat!("another", "-key"), &item.id, t0()).ok_or("not signed")?;
    let not_a_page_token = ou_crypto::sign_hs256_jwt(
        &json!({ "purpose": "on-call-keypad", "notification": item.id }),
        "enc-secret",
    )?;
    for (refused, body) in [
        (None, None),
        (
            Some(other_page.as_str()),
            Some(json!({ "pageToken": other_page })),
        ),
        (
            Some(expired.as_str()),
            Some(json!({ "pageToken": expired })),
        ),
        (
            Some(other_key.as_str()),
            Some(json!({ "pageToken": other_key })),
        ),
        (
            Some(not_a_page_token.as_str()),
            Some(json!({ "pageToken": not_a_page_token })),
        ),
        (Some(""), Some(json!({ "pageToken": 7 }))),
    ] {
        let opened = match refused {
            Some(refused) => format!("{uri}?pageToken={refused}"),
            None => uri.clone(),
        };
        let (status, page) = w.get(&opened, Who::Anonymous).await?;
        assert_eq!(status, StatusCode::OK);
        let page = page.as_str().ok_or("not a page")?;
        assert!(!page.contains("<form"), "{page}");
        assert!(page.contains(
            "This link cannot acknowledge the page: it is not valid, or it has expired."
        ));
        let (status, answer) = w.send(Method::POST, &uri, Who::Anonymous, body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        assert_eq!(
            message_of(&answer),
            "This link cannot acknowledge the page: it is not valid, or it has expired. Use the link in the newest message you were paged with."
        );
    }
    // A token no OneUptime server signs is far shorter than this.
    let long = "a".repeat(2049);
    let (status, _) = w.post_form(&uri, format!("pageToken={long}")).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(w.run(&run.id).await?.acknowledged_at.is_none());

    // Its button acknowledges, the page's token in its form: returns branded HTML confirmation.
    let (status, body) = w.post_form(&uri, format!("pageToken={token}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body_html = body.as_str().ok_or("expected HTML confirmation")?;
    assert!(
        body_html.contains("Acknowledged") && body_html.contains("data-testid=\"status-check\""),
        "{body_html}"
    );
    // Pressed again, it renders already-acknowledged HTML and changes nothing more.
    let (status, again) = w.post_form(&uri, format!("pageToken={token}")).await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    let again_html = again.as_str().ok_or("expected HTML already-acknowledged")?;
    assert!(
        again_html.contains("Already acknowledged") && !again_html.contains("<form"),
        "{again_html}"
    );
    let acknowledged = w.run(&run.id).await?;
    assert_eq!(
        acknowledged.status,
        OnCallDutyPolicyStatus::ExecutionCompleted
    );
    assert_eq!(
        acknowledged.acknowledged_by_user_id.as_deref(),
        Some(MEMBER)
    );
    Ok(())
}

// ============================================================================
// Read now (HolidayCalendarAPI.ts, HolidayCalendarRefresher.ts)
// ============================================================================

async fn a_holiday_calendar_is_read_now_as_the_refresher_reads_it() -> TestResult {
    let w = world().await?;
    let uri = format!("/holiday-calendar/{CALENDAR}/read-now");

    // A calendar with no link is refused before how lately it was read is asked.
    w.calendar(None).await?;
    let mut unlinked = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    unlinked.last_read_attempt_at = Some(t0());
    w.store.upsert_holiday_calendar(unlinked).await?;
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "This calendar has no link to read. Add one, or type its holidays in."
    );

    // A read answers the calendar's status, and keeps what it found.
    w.calendar(Some("https://calendar.example.com/holidays.ics"))
        .await?;
    // A holiday is a whole calendar day (`YYYY-MM-DD`), as Node keeps it.
    let juneteenth = HolidayDates::new(Some("Juneteenth".to_string()), "2026-06-19", "2026-06-19");
    w.dispatcher
        .set_holiday_refresh(CALENDAR, Ok(vec![juneteenth.clone()]));
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "_id": CALENDAR,
            "name": "Holidays",
            "calendarHost": "calendar.example.com",
            "lastReadAt": t0(),
            "lastReadAttemptAt": t0(),
            "lastReadError": null,
            "lastReadHttpStatus": null,
            "nextReadAt": t0() + Duration::hours(24),
        })
    );
    let stored = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(stored.holidays, [juneteenth]);

    // Read again within half a minute, it is refused.
    w.clock.advance(Duration::seconds(29));
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&body),
        "This calendar was read a moment ago. Try again in a few seconds."
    );

    // A read that fails is answered too: what failed, and a read again in an hour.
    w.clock.advance(Duration::seconds(1));
    let gone = CalendarReadFailure {
        error: CalendarReadError::NotFound,
        http_status: Some(404),
    };
    w.dispatcher.set_holiday_refresh(CALENDAR, Err(gone));
    let later = t0() + Duration::seconds(30);
    let (status, body) = w.post(&uri, Who::Admin, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["lastReadAt"], json!(t0()));
    assert_eq!(body["lastReadAttemptAt"], json!(later));
    assert_eq!(body["lastReadError"], "NotFound");
    assert_eq!(body["lastReadHttpStatus"], 404);
    assert_eq!(body["nextReadAt"], json!(later + Duration::minutes(60)));
    let stored = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    assert_eq!(stored.holidays.len(), 1);
    Ok(())
}

/// A read of a link is kept only while the calendar has that link, and no other read of it began
/// since.
async fn a_read_is_kept_only_for_the_link_it_read() -> TestResult {
    let w = world().await?;
    let store = &w.store;
    w.calendar(Some("https://calendar.example.com/old.ics"))
        .await?;
    let first = store.claim_holiday_calendar(CALENDAR, t0()).await?;
    let first = first.ok_or("nobody read it yet")?;
    assert_eq!(first.next_read_at, Some(t0() + Duration::minutes(5)));
    let half_a_minute_later = t0() + Duration::seconds(30);
    let too_soon = half_a_minute_later - Duration::seconds(1);
    assert!(store
        .claim_holiday_calendar(CALENDAR, too_soon)
        .await?
        .is_none());
    let second = store
        .claim_holiday_calendar(CALENDAR, half_a_minute_later)
        .await?
        .ok_or("half a minute has passed")?;

    let day_off = HolidayDates::new(Some("Day Off".to_string()), "2026-06-01", "2026-06-01");
    let read = |outcome| HolidayCalendarRead {
        at: half_a_minute_later,
        next_read_at: half_a_minute_later + Duration::hours(24),
        outcome,
    };
    let found = read(Ok(vec![day_off.clone()]));
    let failed = read(Err(CalendarReadError::Unreachable.into()));
    // The first read is not the calendar's last one any more, and neither has its link now.
    let mut replaced = second.clone();
    replaced.calendar_url = Some("https://calendar.example.com/new.ics".to_string());
    for read in [&found, &failed] {
        let kept = store.keep_holiday_calendar_read(&first, read.clone());
        assert!(!kept.await?, "{read:?}");
        store.upsert_holiday_calendar(replaced.clone()).await?;
        let kept = store.keep_holiday_calendar_read(&second, read.clone());
        assert!(!kept.await?, "{read:?}");
        let calendar = store.get_holiday_calendar(CALENDAR).await?;
        let calendar = calendar.ok_or("no calendar")?;
        assert_eq!(calendar.calendar_url, replaced.calendar_url);
        assert_eq!(calendar.next_read_at, second.next_read_at);
        assert_eq!(
            (calendar.last_read_at, calendar.last_read_error),
            (None, None)
        );
        assert!(calendar.holidays.is_empty());
        store.upsert_holiday_calendar(second.clone()).await?;
    }

    assert!(store.keep_holiday_calendar_read(&second, found).await?);
    let calendar = store.get_holiday_calendar(CALENDAR).await?;
    let calendar = calendar.ok_or("no calendar")?;
    assert_eq!(calendar.last_read_at, Some(half_a_minute_later));
    assert_eq!(calendar.holidays, [day_off]);
    Ok(())
}

// ============================================================================
// Who a level pages, and when (EscalationEngine.resolve_rule_targets)
// ============================================================================

#[tokio::test]
async fn every_record_kind_names_itself_by_its_route_slug() -> TestResult {
    for slug in ["incident", "alert", "incident-episode", "alert-episode"] {
        assert_eq!(TriggeredRecordKind::from_route_slug(slug)?.as_slug(), slug);
    }
    // A test page has a kind of its own, which no page route names.
    assert_eq!(TriggeredRecordKind::TestPage.as_slug(), "test-page");
    assert!(TriggeredRecordKind::from_route_slug("test-page").is_err());
    Ok(())
}

/// A schedule of `users` that `covers_only_active_hours`, on call from `from` to `to` o'clock
/// UTC each day.
pub(super) async fn active_hours_schedule(
    w: &World,
    id: &str,
    users: &[&str],
    from: u32,
    to: u32,
) -> Result<OnCallScheduleRecord, Box<dyn std::error::Error>> {
    let mut schedule = w.schedule(users).await?;
    schedule.id = id.to_string();
    schedule.covers_only_active_hours = true;
    for layer in &mut schedule.layers {
        // A layer of its own, as each schedule's layers are.
        layer.id = Uuid::new_v4().to_string();
        for layer_user in &mut layer.layer_users {
            layer_user.id = Uuid::new_v4().to_string();
        }
        layer.config.restriction_times = RestrictionTimes {
            restriction_type: RestrictionType::Daily,
            day_restriction_times: Some(DailyRestriction {
                start_time: WallClockTime::new(from, 0, 0),
                end_time: WallClockTime::new(to, 0, 0),
            }),
            weekly_restriction_times: Vec::new(),
        };
    }
    w.store.upsert_schedule(schedule.clone()).await?;
    Ok(schedule)
}

async fn a_level_pages_its_people_its_teams_and_who_is_next_in_rotation() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    // THIRD is away: a skip override, covered by nobody.
    w.store
        .upsert_override(StoredUserOverride {
            id: "45454545-4545-4545-8545-454545454501".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: THIRD.to_string(),
                route_alerts_to_user_id: None,
                on_call_duty_policy_id: Some(POLICY.to_string()),
                on_call_duty_policy_schedule_id: None,
                starts_at: t0() - Duration::hours(1),
                ends_at: t0() + Duration::hours(1),
                cover_is_no_member: false,
            },
        })
        .await?;
    w.store
        .upsert_team(TeamRecord {
            id: TEAM.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            member_user_ids: vec![VIEWER.to_string(), THIRD.to_string()],
            created_at: t0(),
        })
        .await?;
    // A schedule with nobody in it has nobody on call, nor next.
    let nobody = "33333333-3333-4333-8333-333333333305";
    let mut empty = w.schedule(&[]).await?;
    empty.id = nobody.to_string();
    w.store.upsert_schedule(empty).await?;
    // ADMIN is on call now and MEMBER next; MEMBER, named twice, is paged once.
    w.schedule(&[ADMIN, MEMBER]).await?;
    level_of(
        &w,
        RULE_1,
        1,
        &[THIRD, EDITOR, MEMBER],
        &[TEAM, MISSING],
        &[MISSING, nobody],
        &[SCHEDULE, MISSING, nobody],
    )
    .await?;
    let run = w.start(INCIDENT).await?;
    let mut paged: Vec<String> = w
        .pages(&run.id)
        .await?
        .into_iter()
        .map(|p| p.user_id)
        .collect();
    paged.sort();
    assert_eq!(paged, [MEMBER, VIEWER, EDITOR]);
    Ok(())
}

async fn a_run_waits_for_the_first_schedule_to_begin_its_hours() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    // At 10:00 nobody is on call: one schedule begins at 13:00, one at 12:00, one never.
    let late = "33333333-3333-4333-8333-333333333301";
    let early = "33333333-3333-4333-8333-333333333302";
    let empty = "33333333-3333-4333-8333-333333333303";
    let later_still = "33333333-3333-4333-8333-333333333304";
    active_hours_schedule(&w, late, &[MEMBER], 13, 17).await?;
    active_hours_schedule(&w, early, &[THIRD], 12, 17).await?;
    active_hours_schedule(&w, empty, &[], 9, 17).await?;
    active_hours_schedule(&w, later_still, &[ADMIN], 15, 17).await?;
    level_of(&w, RULE_1, 1, &[], &[], &[late, early, empty, MISSING], &[]).await?;
    level_of(&w, RULE_2, 2, &[], &[], &[later_still], &[]).await?;

    let run = w.start(INCIDENT).await?;
    assert_eq!(run.status, OnCallDutyPolicyStatus::Waiting);
    assert_eq!(run.wait_until, Some(t0() + Duration::hours(2)));
    assert!(w.pages(&run.id).await?.is_empty());

    // It wakes when they begin, and pages whoever is on call then.
    let early_wake = w
        .state
        .escalation_engine
        .wake_waiting_execution(&run.id)
        .await?;
    assert!(!early_wake.claimed);
    assert_eq!(early_wake.status, OnCallDutyPolicyStatus::Waiting);
    w.clock.advance(Duration::hours(2));
    let woken = w
        .state
        .escalation_engine
        .wake_waiting_execution(&run.id)
        .await?;
    assert!(woken.claimed);
    assert_eq!(woken.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(woken.paged_user_ids, [THIRD]);
    let again = w
        .state
        .escalation_engine
        .wake_waiting_execution(&run.id)
        .await?;
    assert!(!again.claimed);
    assert_eq!(again.status, OnCallDutyPolicyStatus::Executing);
    Ok(())
}

/// MEMBER is the only person of a schedule on call from 09:00 to 17:00, and away for two days with
/// nobody to cover. A page within its hours finds a gap: it goes through the levels and ends,
/// having reached nobody. One outside them waits until they begin, whoever is there then.
async fn a_page_waits_for_a_schedule_s_hours_and_not_for_its_person() -> TestResult {
    let w = world().await?;
    w.policy(3).await?;
    active_hours_schedule(&w, SCHEDULE, &[MEMBER], 9, 17).await?;
    w.store
        .upsert_override(StoredUserOverride {
            id: "45454545-4545-4545-8545-454545454502".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: MEMBER.to_string(),
                route_alerts_to_user_id: None,
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: None,
                starts_at: t0() - Duration::hours(2),
                ends_at: t0() + Duration::hours(46),
                cover_is_no_member: false,
            },
        })
        .await?;
    level_of(&w, RULE_1, 1, &[], &[], &[SCHEDULE], &[]).await?;
    level_of(&w, RULE_2, 2, &[], &[], &[], &[SCHEDULE]).await?;
    let reached_nobody = OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified;

    // t0 is 10:00.
    let in_the_hours = w.start(INCIDENT).await?;
    assert_eq!(in_the_hours.status, reached_nobody);
    assert_eq!(in_the_hours.wait_until, None);
    let lines = w
        .store
        .list_execution_log_timelines(&in_the_hours.id)
        .await?;
    let mut levels: Vec<Option<i32>> = lines
        .iter()
        .map(|line| line.escalation_rule_order)
        .collect();
    levels.sort_unstable();
    levels.dedup();
    assert_eq!(levels, [Some(1), Some(2)]);

    // The evening, and 09:00 of the second day, on which they are away too.
    let nine = t0() + Duration::hours(23);
    w.clock.set(t0() + Duration::hours(10));
    let at_night = w.start(&Uuid::new_v4().to_string()).await?;
    assert_eq!(
        (at_night.status, at_night.wait_until),
        (OnCallDutyPolicyStatus::Waiting, Some(nine))
    );
    w.clock.set(nine + Duration::seconds(5));
    let engine = &w.state.escalation_engine;
    let woken = engine.wake_waiting_execution(&at_night.id).await?;
    assert_eq!((woken.status, woken.wait_until), (reached_nobody, None));

    // They are back at 08:00 of the third day: a page of the evening before reaches them.
    w.clock.set(t0() + Duration::hours(34));
    let last_night = w.start(&Uuid::new_v4().to_string()).await?;
    let nine = nine + Duration::hours(24);
    assert_eq!(last_night.wait_until, Some(nine));
    w.clock.set(nine);
    let woken = engine.wake_waiting_execution(&last_night.id).await?;
    assert_eq!(woken.paged_user_ids, [MEMBER]);
    Ok(())
}

/// #16273. MEMBER is on call in two schedules, and THIRD covers for them in the second alone. The
/// first level pages MEMBER as ever, and the second one THIRD, and says for whom. Whoever a level
/// names, or a team brings, is paged through no schedule: MEMBER, in the third.
async fn a_cover_on_one_schedule_is_paged_there_and_nowhere_else() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    let second = "33333333-3333-4333-8333-333333333306";
    active_hours_schedule(&w, second, &[MEMBER, ADMIN], 9, 17).await?;
    w.schedule(&[MEMBER, ADMIN]).await?;
    w.store
        .upsert_team(TeamRecord {
            id: TEAM.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            member_user_ids: vec![MEMBER.to_string(), VIEWER.to_string()],
            created_at: t0(),
        })
        .await?;
    level_of(&w, RULE_1, 1, &[], &[], &[SCHEDULE], &[]).await?;
    level_of(&w, RULE_2, 2, &[], &[], &[second], &[]).await?;
    level_of(&w, RULE_3, 3, &[MEMBER], &[TEAM], &[], &[]).await?;
    w.store
        .upsert_override(StoredUserOverride {
            id: "45454545-4545-4545-8545-454545454503".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: MEMBER.to_string(),
                route_alerts_to_user_id: Some(THIRD.to_string()),
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: Some(second.to_string()),
                starts_at: t0() - Duration::hours(1),
                ends_at: t0() + Duration::hours(2),
                cover_is_no_member: false,
            },
        })
        .await?;

    let run = w.start(INCIDENT).await?;
    let mut paged = vec![w
        .pages(&run.id)
        .await?
        .into_iter()
        .map(|page| page.user_id)
        .collect::<Vec<_>>()];
    for _ in 0..2 {
        w.clock.advance(Duration::minutes(11));
        let engine = &w.state.escalation_engine;
        let mut level = engine.advance_execution(&run.id, None, false).await?;
        level.paged_user_ids.sort();
        paged.push(level.paged_user_ids);
    }
    assert_eq!(
        paged,
        [vec![MEMBER], vec![THIRD], vec![MEMBER, VIEWER]],
        "level by level"
    );
    // Whom each line of a schedule names, and whom they cover for.
    let mut lines: Vec<_> = w
        .store
        .list_execution_log_timelines(&run.id)
        .await?
        .into_iter()
        .filter(|line| line.schedule_id.is_some())
        .map(|line| {
            (
                line.escalation_rule_order,
                line.schedule_id,
                line.alerted_user_id,
                line.overrided_by_user_id,
            )
        })
        .collect();
    lines.sort();
    let id = |id: &str| Some(id.to_string());
    assert_eq!(
        lines,
        [
            (Some(1), id(SCHEDULE), id(MEMBER), None),
            (Some(2), id(second), id(THIRD), id(MEMBER)),
        ]
    );
    Ok(())
}

/// Whoever a schedule's own override takes off call is passed over in that schedule alone. Next in
/// the rotation is told the same way (#16273).
async fn somebody_away_from_one_schedule_is_passed_over_there_alone() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    let second = "33333333-3333-4333-8333-333333333306";
    active_hours_schedule(&w, second, &[MEMBER, ADMIN, VIEWER], 9, 17).await?;
    w.schedule(&[MEMBER, ADMIN, VIEWER]).await?;
    level_of(&w, RULE_1, 1, &[], &[], &[SCHEDULE], &[SCHEDULE]).await?;
    level_of(&w, RULE_2, 2, &[], &[], &[second], &[second]).await?;
    w.store
        .upsert_override(StoredUserOverride {
            id: "45454545-4545-4545-8545-454545454504".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: MEMBER.to_string(),
                route_alerts_to_user_id: None,
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: Some(second.to_string()),
                starts_at: t0() - Duration::hours(1),
                ends_at: t0() + Duration::days(20),
                cover_is_no_member: false,
            },
        })
        .await?;
    let run = w.start(INCIDENT).await?;
    let mut paged = vec![w
        .pages(&run.id)
        .await?
        .into_iter()
        .map(|page| page.user_id)
        .collect::<Vec<_>>()];
    w.clock.advance(Duration::minutes(11));
    let engine = &w.state.escalation_engine;
    paged.push(
        engine
            .advance_execution(&run.id, None, false)
            .await?
            .paged_user_ids,
    );
    for level in &mut paged {
        level.sort();
    }
    assert_eq!(paged, [[ADMIN, MEMBER], [ADMIN, VIEWER]], "level by level");
    Ok(())
}

/// MEMBER is on call from 09:00 to 17:00, THIRD below them around the clock. A page in the last
/// second before 09:00 reaches one of the two: a policy with one level has nobody else.
async fn a_page_in_the_second_before_a_layer_takes_over_reaches_somebody() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    let mut schedule = active_hours_schedule(&w, SCHEDULE, &[MEMBER], 9, 17).await?;
    schedule.covers_only_active_hours = false;
    let mut below = schedule.layers[0].clone();
    below.id = Uuid::new_v4().to_string();
    below.order = 2;
    below.config.restriction_times = RestrictionTimes::default();
    for layer_user in &mut below.layer_users {
        layer_user.id = Uuid::new_v4().to_string();
        layer_user.user_id = THIRD.to_string();
    }
    schedule.layers.push(below);
    w.store.upsert_schedule(schedule).await?;
    level_of(&w, RULE_1, 1, &[], &[], &[SCHEDULE], &[]).await?;

    // t0 is 10:00.
    let nine = t0() + Duration::hours(23);
    for (before, paged) in [(1001, THIRD), (500, MEMBER), (0, MEMBER)] {
        w.clock.set(nine - Duration::milliseconds(before));
        let run = w.start(&Uuid::new_v4().to_string()).await?;
        assert_eq!(run.status, OnCallDutyPolicyStatus::Executing, "{before}");
        let pages = w.pages(&run.id).await?;
        let people: Vec<&str> = pages.iter().map(|page| page.user_id.as_str()).collect();
        assert_eq!(people, [paged], "{before}");
    }
    Ok(())
}

/// Holidays are whole calendar days evaluated on the layer/schedule timezone clock (#14086).
async fn a_layer_reads_its_calendar_s_holidays_in_its_schedule_s_zone() -> TestResult {
    let w = world().await?;
    w.calendar(None).await?;
    let mut calendar = w
        .store
        .get_holiday_calendar(CALENDAR)
        .await?
        .ok_or("no calendar")?;
    calendar.holidays = vec![HolidayDates::new(
        Some("Company Day".to_string()),
        "2026-06-01",
        "2026-06-01",
    )];
    w.store.upsert_holiday_calendar(calendar).await?;
    let mut schedule = w.schedule(&[MEMBER]).await?;
    schedule.timezone = Some("America/New_York".to_string());
    for layer in &mut schedule.layers {
        // The layer names no zone of its own: its 09:00 to 17:00 and its 2026-06-01 holiday are New York's.
        layer.config.timezone = None;
        layer.config.restriction_times = RestrictionTimes {
            restriction_type: RestrictionType::Daily,
            day_restriction_times: Some(DailyRestriction {
                start_time: WallClockTime::new(9, 0, 0),
                end_time: WallClockTime::new(17, 0, 0),
            }),
            weekly_restriction_times: Vec::new(),
        };
        layer.holiday_calendar_id = Some(CALENDAR.to_string());
    }
    w.store.upsert_schedule(schedule).await?;

    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&to={}",
                t0().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                (t0() + Duration::hours(48)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shifts: Vec<(String, Value, Value)> = body["schedules"][0]["shifts"]
        .as_array()
        .ok_or("no shifts")?
        .iter()
        .map(|e| {
            (
                e["userId"].as_str().unwrap_or_default().to_string(),
                e["start"].clone(),
                e["end"].clone(),
            )
        })
        .collect();
    // June 1 (04:00Z..June 2 04:00Z in America/New_York EDT) is a full holiday, so only June 2's
    // 09:00-17:00 EDT (13:00Z-21:00Z) appears.
    assert_eq!(
        shifts,
        [(
            MEMBER.to_string(),
            json!(iso_ms(t0() + Duration::hours(27))),
            json!(iso_ms(t0() + Duration::hours(35)))
        )]
    );
    Ok(())
}

async fn the_schedule_reads_refuse_a_range_or_schedule_they_cannot_read() -> TestResult {
    let w = world().await?;
    w.schedule(&[MEMBER]).await?;
    let at = |hours: i64| {
        (t0() + Duration::hours(hours)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?from={}&to={}", at(1), at(1)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "to must be after from.");
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?to={}", at(2)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "from is required.");
    let (status, body) = w
        .get("/on-call-schedule-timeline?from=yesterday", Who::Member)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "from must be an ISO 8601 date.");
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?from={}&to=tomorrow", at(0)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "to must be an ISO 8601 date.");
    let (status, body) = w
        .get(
            &format!("/on-call-schedule-timeline?from={}&teamId=sre", at(0)),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&body), "teamId must be a valid id.");
    let (status, body) = w
        .get(
            &format!(
                "/on-call-schedule-timeline?from={}&to={}&teamId={MISSING}",
                at(0),
                at(1)
            ),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["schedules"], json!([]));
    assert_eq!(body["teams"], json!([]));
    assert_eq!(body["totalScheduleCount"], 0);
    let (status, body) = w
        .get(
            &format!("/on-call-duty-policy-schedule/{MISSING}/layers"),
            Who::Member,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&body), "On-Call Schedule not found.");
    Ok(())
}

// ============================================================================
// What the engine answers about what it cannot find, or what moved under it
// ============================================================================

async fn the_engine_answers_a_run_policy_or_page_it_cannot_find() -> TestResult {
    let w = world().await?;
    let engine = &w.state.escalation_engine;
    let not_found = |result: Result<(), ou_domain_incidents::state::DomainError>| match result {
        Err(ou_domain_incidents::state::DomainError::NotFound(message)) => message,
        other => format!("{other:?}"),
    };
    let start = engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: MISSING.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await;
    assert_eq!(
        not_found(start.map(|_| ())),
        "On-call duty policy not found."
    );
    let level = NotDeliveredLevel {
        place: RunPlace {
            status: OnCallDutyPolicyStatus::Executing,
            rule_id: Some(RULE_1.to_string()),
            since: None,
        },
        is_escalated: false,
    };
    for result in [
        engine
            .advance_execution(MISSING, None, false)
            .await
            .map(|_| ()),
        engine.wake_waiting_execution(MISSING).await.map(|_| ()),
        engine
            .advance_from_undelivered(MISSING, &level, None)
            .await
            .map(|_| ()),
        engine
            .acknowledge_execution(MISSING, MEMBER)
            .await
            .map(|_| ()),
    ] {
        assert_eq!(not_found(result), "Execution log not found.");
    }

    // A run whose policy is gone is not moved.
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let mut run = w.start(INCIDENT).await?;
    run.on_call_duty_policy_id = MISSING.to_string();
    w.store.upsert_execution_log(run.clone()).await?;
    w.clock.advance(Duration::minutes(11));
    assert_eq!(
        not_found(
            engine
                .advance_execution(&run.id, None, false)
                .await
                .map(|_| ())
        ),
        "On-call duty policy not found."
    );
    assert_eq!(
        w.run(&run.id).await?.last_escalation_rule_executed_at,
        run.last_escalation_rule_executed_at
    );
    Ok(())
}

async fn a_pass_on_already_under_way_records_its_person_once() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER, THIRD]).await?;
    let mut run = w.start(INCIDENT).await?;
    // Another request of MEMBER's has recorded them, and not yet closed their page.
    run.passed_on_user_ids.push(MEMBER.to_string());
    w.store.upsert_execution_log(run.clone()).await?;
    let (status, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["answers"][0]["passedOn"], true);
    assert_eq!(w.run(&run.id).await?.passed_on_user_ids, [MEMBER]);
    Ok(())
}

async fn a_page_over_with_nothing_still_going_out_is_not_escalated() -> TestResult {
    let w = world().await?;
    w.policy(0).await?;
    w.rule(RULE_1, 1, 10, &[MEMBER]).await?;
    let run = w.start(INCIDENT).await?;
    w.clock.advance(Duration::minutes(11));
    let ended = w
        .state
        .escalation_engine
        .advance_execution(&run.id, None, false)
        .await?;
    assert_eq!(ended.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    // MEMBER's page went through its notifications unanswered.
    let mut page = w.pages(&run.id).await?.remove(0);
    page.status = UserNotificationExecutionStatus::Completed;
    w.store.upsert_user_on_call_log(page).await?;
    // The record's screen no longer offers it; its message's link is told it is over.
    let (status, body) = w.pass_on(Who::Member, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["answers"][0]["refusal"], "NotPaged");
    let item = w
        .messages(&run.id, MEMBER)
        .await?
        .into_iter()
        .next()
        .ok_or("no message")?;
    let (status, body) = w
        .post(
            &format!("/user-notification-log-timeline/pass-on/{}", item.id),
            Who::Anonymous,
            json!({ "pageToken": w.page_token(&item.id)? }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({
            "executionLogId": run.id,
            "passedOn": false,
            "refusal": "PageOver",
            "sentence": "This page is over: the on-call policy has stopped paging.",
        })
    );
    Ok(())
}

// ============================================================================
// A store whose next claim another worker wins
// ============================================================================

/// The in-memory store, but another worker claims a run's next move just before this one.
#[derive(Debug, Default)]
struct RacedStore {
    inner: InMemoryOnCallStore,
    race_next_claim: AtomicBool,
}

#[async_trait]
impl OnCallStore for RacedStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        self.inner.get_policy(policy_id).await
    }
    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        self.inner.list_policies(project_id).await
    }
    async fn upsert_policy(&self, policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        self.inner.upsert_policy(policy).await
    }
    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        self.inner.list_escalation_rules(policy_id).await
    }
    async fn upsert_escalation_rule(&self, rule: EscalationRuleRecord) -> Result<(), DomainError> {
        self.inner.upsert_escalation_rule(rule).await
    }
    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        self.inner.delete_escalation_rule(policy_id, rule_id).await
    }
    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        self.inner.get_schedule(schedule_id).await
    }
    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        self.inner.list_schedules(project_id).await
    }
    async fn upsert_schedule(&self, schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        self.inner.upsert_schedule(schedule).await
    }
    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        self.inner
            .compare_and_save_schedule_layers(schedule_id, expected_version, new_layers)
            .await
    }
    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<std::collections::HashSet<String>, DomainError> {
        self.inner
            .find_project_member_ids(project_id, user_ids)
            .await
    }
    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        self.inner.list_overrides(project_id).await
    }
    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        self.inner.get_override(override_id).await
    }
    async fn upsert_override(&self, ov: StoredUserOverride) -> Result<(), DomainError> {
        self.inner.upsert_override(ov).await
    }
    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        self.inner.list_time_logs(project_id).await
    }
    async fn upsert_time_log(&self, log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_time_log(log).await
    }
    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        self.inner.get_team(team_id).await
    }
    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        self.inner.list_teams(project_id).await
    }
    async fn upsert_team(&self, team: TeamRecord) -> Result<(), DomainError> {
        self.inner.upsert_team(team).await
    }
    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        self.inner.get_user_readiness(project_id, user_id).await
    }
    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        self.inner.list_user_readiness(project_id).await
    }
    async fn upsert_user_readiness(
        &self,
        profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        self.inner.upsert_user_readiness(profile).await
    }
    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        self.inner.get_default_paging_ladder(project_id).await
    }
    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.inner
            .set_default_paging_ladder(project_id, steps)
            .await
    }
    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        self.inner.get_user_paging_ladder(project_id, user_id).await
    }
    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.inner
            .set_user_paging_ladder(project_id, user_id, steps)
            .await
    }
    async fn upsert_on_call_rule(&self, rule: OnCallRuleRecord) -> Result<(), DomainError> {
        self.inner.upsert_on_call_rule(rule).await
    }
    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        self.inner.list_on_call_rules(project_id, kind).await
    }
    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        self.inner.get_holiday_calendar(calendar_id).await
    }
    async fn upsert_holiday_calendar(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        self.inner.upsert_holiday_calendar(calendar).await
    }
    async fn claim_holiday_calendar(
        &self,
        calendar_id: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        self.inner.claim_holiday_calendar(calendar_id, at).await
    }
    async fn keep_holiday_calendar_read(
        &self,
        calendar: &HolidayCalendarRecord,
        read: HolidayCalendarRead,
    ) -> Result<bool, DomainError> {
        self.inner.keep_holiday_calendar_read(calendar, read).await
    }
    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        self.inner.get_last_fire_drill(project_id, monitor_id).await
    }
    async fn add_fire_drill(&self, drill: FireDrillRecord) -> Result<(), DomainError> {
        self.inner.add_fire_drill(drill).await
    }
    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<ExecutionLogRecord>, DomainError> {
        self.inner.get_execution_log(execution_log_id).await
    }
    async fn upsert_execution_log(&self, log: ExecutionLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_execution_log(log).await
    }
    async fn claim_waiting_execution(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.inner
            .claim_waiting_execution(execution_log_id, now, status_message)
            .await
    }
    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        // Another worker moves the run on first, from the place this one read.
        if self.race_next_claim.swap(false, Ordering::SeqCst) {
            self.inner
                .claim_escalation_advance(
                    execution_log_id,
                    expected_last_executed_at,
                    new_last_executed_at + Duration::milliseconds(1),
                )
                .await?;
        }
        self.inner
            .claim_escalation_advance(
                execution_log_id,
                expected_last_executed_at,
                new_last_executed_at,
            )
            .await
    }
    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        self.inner
            .give_back_escalation_advance(execution_log_id, claimed_at, previous_last_executed_at)
            .await
    }
    async fn write_run_progress(
        &self,
        log: &ExecutionLogRecord,
        from: &RunPlace,
    ) -> Result<bool, DomainError> {
        self.inner.write_run_progress(log, from).await
    }
    async fn add_execution_log_timeline(
        &self,
        row: ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.inner.add_execution_log_timeline(row).await
    }
    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<ExecutionLogTimelineRecord>, DomainError> {
        self.inner
            .list_execution_log_timelines(execution_log_id)
            .await
    }
    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        self.inner
            .set_execution_log_timeline_status(id, status, status_message)
            .await
    }
    async fn answer_line_of_page(
        &self,
        user_on_call_log_id: &str,
        status_message: &str,
        answered_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.inner
            .answer_line_of_page(user_on_call_log_id, status_message, answered_at)
            .await
    }
    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogRecord>, DomainError> {
        self.inner.get_user_on_call_log(id).await
    }
    async fn list_pages_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.inner.list_pages_of_run(execution_log_id).await
    }
    async fn list_pages_of_person(
        &self,
        run: &ExecutionLogRecord,
        user_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.inner.list_pages_of_person(run, user_id).await
    }
    async fn list_pages_of_person_about(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.inner
            .list_pages_of_person_about(project_id, record_kind, record_id, user_id)
            .await
    }
    async fn upsert_user_on_call_log(&self, log: UserOnCallLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_user_on_call_log(log).await
    }
    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogTimelineRecord>, DomainError> {
        self.inner.get_user_on_call_log_timeline(id).await
    }
    async fn list_notifications_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, DomainError> {
        self.inner.list_notifications_of_run(execution_log_id).await
    }
    async fn upsert_user_on_call_log_timeline(
        &self,
        row: UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.inner.upsert_user_on_call_log_timeline(row).await
    }
    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.inner
            .claim_user_on_call_log_timeline_acknowledge(
                id,
                from_statuses,
                acknowledged_at,
                status_message,
            )
            .await
    }
    async fn pass_pages_on(
        &self,
        pages: Vec<UserOnCallLogRecord>,
        from: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.inner.pass_pages_on(pages, from, at).await
    }
    async fn resolve_user_display_names(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        self.inner
            .resolve_user_display_names(project_id, user_ids)
            .await
    }
}

async fn a_run_another_worker_moved_on_is_left_to_it() -> TestResult {
    let w = world().await?;
    let store = Arc::new(RacedStore::default());
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(
        store.clone(),
    ));
    let engine = EscalationEngine::new(store.clone(), dispatcher.clone(), w.clock.clone());
    store
        .upsert_policy(OnCallPolicyRecord {
            id: POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Checkout".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    for (id, order, user) in [(RULE_1, 1, MEMBER), (RULE_2, 2, THIRD)] {
        store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                name: format!("Level {order}"),
                order,
                escalate_after_in_minutes: 10,
                user_ids: vec![user.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }
    let (run, _) = engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INCIDENT.to_string(),
            trigger_title: "Checkout is down".to_string(),
            is_test_page: false,
        })
        .await?;
    w.clock.advance(Duration::minutes(11));

    // Another worker claims the move first: this one leaves the run to it.
    store.race_next_claim.store(true, Ordering::SeqCst);
    let lost = engine.advance_execution(&run.id, None, false).await?;
    assert!(!lost.claimed);
    assert!(lost.paged_user_ids.is_empty());
    assert_eq!(lost.executed_rule_id.as_deref(), Some(RULE_1));
    let stored = store.get_execution_log(&run.id).await?.ok_or("no run")?;
    assert_eq!(
        stored.last_escalation_rule_executed_at,
        Some(t0() + Duration::minutes(11) + Duration::milliseconds(1))
    );
    assert_eq!(dispatcher.sent().len(), 1);
    Ok(())
}

ou_domain_incidents::twin_tests!(
    layers_are_saved_on_the_version_they_were_read_at,
    minutes_on_call_are_one_entry_a_person_as_the_page_lists_them,
    opening_an_acknowledge_link_acknowledges_nothing,
    a_holiday_calendar_is_read_now_as_the_refresher_reads_it,
    a_read_is_kept_only_for_the_link_it_read,
    a_level_pages_its_people_its_teams_and_who_is_next_in_rotation,
    a_run_waits_for_the_first_schedule_to_begin_its_hours,
    a_page_waits_for_a_schedule_s_hours_and_not_for_its_person,
    a_cover_on_one_schedule_is_paged_there_and_nowhere_else,
    somebody_away_from_one_schedule_is_passed_over_there_alone,
    a_page_in_the_second_before_a_layer_takes_over_reaches_somebody,
    the_schedule_reads_refuse_a_range_or_schedule_they_cannot_read,
    the_engine_answers_a_run_policy_or_page_it_cannot_find,
    a_pass_on_already_under_way_records_its_person_once,
    a_page_over_with_nothing_still_going_out_is_not_escalated,
    a_run_another_worker_moved_on_is_left_to_it,
    a_layer_reads_its_calendar_s_holidays_in_its_schedule_s_zone,
);
