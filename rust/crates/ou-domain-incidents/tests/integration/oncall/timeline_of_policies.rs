//! What the schedule timeline shows of the overrides that hold for one policy or one schedule
//! only: the shifts are worked out where the calendar feeds work them out, so both say the same.

use super::schedule_reach::{owned, LABEL, OUR_TEAM, THEIR_TEAM};
use super::*;
use ou_domain_incidents::policy_runs::shift_materializer::materialize_for_schedules;

/// The policies, in the order of their ids; by name the second comes first.
const SEARCH: &str = "d1000003-0000-4000-8000-000000000001";
const PAYMENTS: &str = "d1000003-0000-4000-8000-000000000002";

/// The first of June, when the schedule's first turn begins.
fn first() -> DateTime<Utc> {
    t0() - Duration::hours(10)
}

/// `hours` after the first of June began, as the timeline writes it.
fn at(hours: i64) -> String {
    iso_ms(first() + Duration::hours(hours))
}

impl World {
    /// Has the policy called `name` page whoever is on call in `SCHEDULE`, and, on its second
    /// level, whoever is next.
    async fn pages_the_schedule(&self, policy: &str, name: &str) -> TestResult {
        self.store
            .upsert_policy(OnCallPolicyRecord {
                id: policy.to_string(),
                project_id: PROJ.to_string(),
                name: name.to_string(),
                repeat_policy_if_no_one_acknowledges: false,
                repeat_policy_if_no_one_acknowledges_no_of_times: 0,
                owner_team_ids: Vec::new(),
            })
            .await?;
        for (order, on_call, next) in [
            (1, vec![SCHEDULE.to_string()], Vec::new()),
            (2, Vec::new(), vec![SCHEDULE.to_string()]),
        ] {
            self.store
                .upsert_escalation_rule(EscalationRuleRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: PROJ.to_string(),
                    on_call_duty_policy_id: policy.to_string(),
                    name: format!("Level {order}"),
                    order,
                    escalate_after_in_minutes: 10,
                    user_ids: Vec::new(),
                    team_ids: Vec::new(),
                    schedule_ids: on_call,
                    next_in_rotation_schedule_ids: next,
                })
                .await?;
        }
        Ok(())
    }

    /// Has `by` stand in for `person`, or skips them where nobody does, from and to so many hours
    /// after the first of June began, for `policy` alone or for all.
    async fn away(
        &self,
        person: &str,
        by: Option<&str>,
        (from, to): (i64, i64),
        policy: Option<&str>,
    ) -> TestResult {
        self.add(UserOverrideRecord {
            override_user_id: person.to_string(),
            route_alerts_to_user_id: by.map(str::to_string),
            on_call_duty_policy_id: policy.map(str::to_string),
            on_call_duty_policy_schedule_id: None,
            starts_at: first() + Duration::hours(from),
            ends_at: first() + Duration::hours(to),
            cover_is_no_member: false,
        })
        .await
    }

    /// As [`Self::away`], on `schedule` alone.
    async fn away_on(
        &self,
        schedule: &str,
        person: &str,
        by: Option<&str>,
        (from, to): (i64, i64),
    ) -> TestResult {
        self.add(UserOverrideRecord {
            override_user_id: person.to_string(),
            route_alerts_to_user_id: by.map(str::to_string),
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: Some(schedule.to_string()),
            starts_at: first() + Duration::hours(from),
            ends_at: first() + Duration::hours(to),
            cover_is_no_member: false,
        })
        .await
    }

    async fn add(&self, record: UserOverrideRecord) -> TestResult {
        let id = Uuid::new_v4().to_string();
        let project_id = PROJ.to_string();
        self.store
            .upsert_override(StoredUserOverride {
                id,
                project_id,
                record,
            })
            .await?;
        Ok(())
    }

    /// The one schedule of the timeline from and to so many hours after the first of June began.
    async fn row(
        &self,
        (from, to): (i64, i64),
        who: Who,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let (from, to) = (at(from), at(to));
        let uri = format!("/on-call-schedule-timeline?from={from}&to={to}");
        let (status, body) = self.get(&uri, who).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["schedules"].as_array().map(Vec::len), Some(1));
        Ok(body["schedules"][0].clone())
    }
}

/// Who is on call in each of `shifts`, from when to when, for whom, and by whose override: a
/// policy's, `null` for one that holds for all, or, with a word before it, a schedule's.
fn turns(shifts: &Value) -> Value {
    let shifts = shifts.as_array().map(Vec::as_slice).unwrap_or_default();
    let turns = shifts.iter().map(|shift| {
        let cover = &shift["override"];
        let is_skip = cover["isSkip"] == true;
        let cover = match (cover, &cover["onCallDutyPolicyScheduleId"]) {
            (Value::Null, _) => Value::Null,
            (_, Value::Null) => {
                json!([
                    cover["originalUserId"],
                    is_skip,
                    cover["onCallDutyPolicyId"]
                ])
            }
            (_, schedule) => {
                assert_eq!(cover["onCallDutyPolicyId"], Value::Null, "{cover}");
                json!([cover["originalUserId"], is_skip, "on", schedule])
            }
        };
        json!([shift["userId"], shift["start"], shift["end"], cover])
    });
    turns.collect()
}

/// A schedule that one policy pages shows who that policy's own overrides put on call, whom they
/// stand in for and who is skipped. One of a policy that does not page it changes nothing, and
/// neither does a level that pages the next in the rotation.
async fn the_only_policy_s_own_overrides_are_on_the_schedule_s_row() -> TestResult {
    let w = world().await?;
    w.schedule(&[ADMIN, MEMBER]).await?;
    w.pages_the_schedule(PAYMENTS, "Payments").await?;
    w.policy(0).await?;
    w.away(ADMIN, Some(THIRD), (12, 14), Some(PAYMENTS)).await?;
    w.away(MEMBER, None, (34, 36), Some(PAYMENTS)).await?;
    w.away(ADMIN, Some(VIEWER), (2, 4), Some(POLICY)).await?;

    let shown = w.row((0, 48), Who::Third).await?;
    assert_eq!(
        turns(&shown["shifts"]),
        json!([
            [ADMIN, at(0), at(12), null],
            [THIRD, at(12), at(14), [ADMIN, false, PAYMENTS]],
            [ADMIN, at(14), at(24), null],
            [MEMBER, at(24), at(34), null],
            [ADMIN, at(34), at(36), [MEMBER, true, PAYMENTS]],
            [MEMBER, at(36), at(48), null],
        ]),
        "{shown}"
    );
    assert_eq!(shown.get("policyShifts"), None);
    Ok(())
}

/// A schedule that two policies page has one row for the schedule, and beside it the shifts during
/// which one of them pages somebody else, as the calendar feed of the schedule has them. Whoever
/// may not read overrides, or that policy, is shown the row alone.
async fn a_shift_that_only_one_of_two_policies_pages_is_beside_the_schedule_s_row() -> TestResult {
    let w = world().await?;
    w.schedule(&[ADMIN, MEMBER]).await?;
    w.pages_the_schedule(SEARCH, "Search").await?;
    w.pages_the_schedule(PAYMENTS, "Payments").await?;
    w.away(ADMIN, Some(VIEWER), (2, 4), None).await?;
    w.away(ADMIN, Some(THIRD), (12, 14), Some(SEARCH)).await?;
    w.away(MEMBER, None, (34, 36), Some(SEARCH)).await?;
    // Over by the time that is looked at.
    w.away(MEMBER, Some(THIRD), (80, 82), Some(PAYMENTS))
        .await?;

    let of_the_schedule = json!([
        [ADMIN, at(0), at(2), null],
        [VIEWER, at(2), at(4), [ADMIN, false, null]],
        [ADMIN, at(4), at(24), null],
        [MEMBER, at(24), at(48), null],
    ]);
    let shown = w.row((0, 48), Who::Third).await?;
    assert_eq!(turns(&shown["shifts"]), of_the_schedule, "{shown}");
    let beside = shown["policyShifts"].as_array().ok_or("none beside it")?;
    assert_eq!(beside.len(), 1, "{shown}");
    assert_eq!(
        (&beside[0]["policyId"], &beside[0]["policyName"]),
        (&json!(SEARCH), &json!("Search"))
    );
    assert_eq!(
        turns(&beside[0]["shifts"]),
        json!([
            [THIRD, at(12), at(14), [ADMIN, false, SEARCH]],
            [ADMIN, at(34), at(36), [MEMBER, true, SEARCH]],
        ]),
        "{shown}"
    );
    let key = beside[0]["shifts"][0]["shiftKey"].as_str().unwrap_or("");
    let begins = first() + Duration::hours(12);
    assert_eq!(key, format!("{SCHEDULE}:{}:{SEARCH}", begins.timestamp()));

    if let Some(pool) = ou_domain_incidents::testing::pool() {
        let window = (first(), first() + Duration::hours(48));
        let schedule = [Uuid::parse_str(SCHEDULE)?];
        let feed =
            materialize_for_schedules(&pool, w.store.as_ref(), &schedule, window.0, window.1);
        let mut of_feed: HashMap<Option<String>, Vec<Value>> = HashMap::new();
        for shift in feed.await?.shifts {
            let policy = shift.policy_variant_of.map(|of| of.policy_id.to_string());
            let on_call = json!([shift.user_id, iso_ms(shift.start), iso_ms(shift.end)]);
            of_feed.entry(policy).or_default().push(on_call);
        }
        let of_timeline = |shifts: &Value| -> Vec<Value> {
            let shifts = shifts.as_array().map(Vec::as_slice).unwrap_or_default();
            let on_call = |shift: &Value| json!([shift["userId"], shift["start"], shift["end"]]);
            shifts.iter().map(on_call).collect()
        };
        let expected = HashMap::from([
            (None, of_timeline(&shown["shifts"])),
            (Some(SEARCH.to_string()), of_timeline(&beside[0]["shifts"])),
        ]);
        assert_eq!(of_feed, expected);
    }

    let reads = [
        "ReadProjectOnCallDutyPolicySchedule",
        "ReadOnCallDutyPolicyScheduleLayer",
        "ReadOnCallDutyPolicyUserOverride",
        "ReadProjectOnCallDutyPolicy",
    ];
    for (permissions, beside) in [(&reads[..], true), (&reads[..3], false)] {
        w.auth
            .set_user_tenant_permissions(MEMBER, PROJ, access(permissions), Vec::new());
        let shown = w.row((0, 48), Who::Member).await?;
        assert_eq!(turns(&shown["shifts"]), of_the_schedule, "{shown}");
        assert_eq!(shown.get("policyShifts").is_some(), beside, "{shown}");
    }
    let permissions = [reads[0], reads[1], reads[3]];
    w.auth
        .set_user_tenant_permissions(MEMBER, PROJ, access(&permissions), Vec::new());
    let shown = w.row((0, 48), Who::Member).await?;
    assert_eq!(shown["shifts"].as_array().map(Vec::len), Some(4), "{shown}");
    assert_eq!(shown["shifts"][1]["override"], Value::Null);
    assert_eq!(shown.get("policyShifts"), None);
    Ok(())
}

/// Whom a policy's own override covers is told to whoever may read that policy's overrides, on the
/// schedule's row and beside it: somebody whose access is limited to what their team owns is told
/// it of their own team's policy. Who is on call, and whom an override for every policy covers,
/// they see either way.
async fn whom_a_policy_s_own_override_covers_is_told_to_who_may_read_that_policy() -> TestResult {
    let w = world().await?;
    w.schedule(&[ADMIN, MEMBER]).await?;
    w.pages_the_schedule(PAYMENTS, "Payments").await?;
    w.away(ADMIN, Some(VIEWER), (2, 4), None).await?;
    w.away(ADMIN, Some(THIRD), (12, 14), Some(PAYMENTS)).await?;
    w.away(MEMBER, None, (34, 36), Some(PAYMENTS)).await?;
    w.member_holds(&[owned("OnCallMember")]);
    for (owner, is_told) in [(OUR_TEAM, true), (THEIR_TEAM, false)] {
        w.hand_policy_to(PAYMENTS, owner).await?;
        let covers = |person: &str, is_skip: bool| {
            if is_told {
                json!([person, is_skip, PAYMENTS])
            } else {
                Value::Null
            }
        };
        let shown = w.row((0, 48), Who::Member).await?;
        assert_eq!(
            turns(&shown["shifts"]),
            json!([
                [ADMIN, at(0), at(2), null],
                [VIEWER, at(2), at(4), [ADMIN, false, null]],
                [ADMIN, at(4), at(12), null],
                [THIRD, at(12), at(14), covers(ADMIN, false)],
                [ADMIN, at(14), at(24), null],
                [MEMBER, at(24), at(34), null],
                [ADMIN, at(34), at(36), covers(MEMBER, true)],
                [MEMBER, at(36), at(48), null],
            ]),
            "of {owner}: {shown}"
        );
    }

    // With a second policy, what one of them pages instead is beside the row.
    w.pages_the_schedule(SEARCH, "Search").await?;
    for (owner, is_told) in [(OUR_TEAM, true), (THEIR_TEAM, false)] {
        w.hand_policy_to(PAYMENTS, owner).await?;
        let shown = w.row((0, 48), Who::Member).await?;
        assert_eq!(shown.get("policyShifts").is_some(), is_told, "{shown}");
    }
    Ok(())
}

/// An override on the schedule itself is on the schedule's row, and what every policy that uses it
/// pages: where it overlaps one of a policy, or one that holds for all, it is the one followed. One
/// on another schedule changes nothing here.
async fn the_schedule_s_own_overrides_are_what_every_policy_pages() -> TestResult {
    let w = world().await?;
    w.schedule(&[ADMIN, MEMBER]).await?;
    w.pages_the_schedule(SEARCH, "Search").await?;
    w.pages_the_schedule(PAYMENTS, "Payments").await?;
    w.away(ADMIN, Some(VIEWER), (10, 13), None).await?;
    w.away_on(SCHEDULE, ADMIN, Some(THIRD), (12, 14)).await?;
    w.away(ADMIN, Some(VIEWER), (13, 16), Some(SEARCH)).await?;
    w.away_on(SCHEDULE, MEMBER, None, (34, 36)).await?;
    let elsewhere = "d1000003-0000-4000-8000-0000000000ee";
    w.away_on(elsewhere, ADMIN, Some(VIEWER), (18, 20)).await?;

    let shown = w.row((0, 48), Who::Third).await?;
    assert_eq!(
        turns(&shown["shifts"]),
        json!([
            [ADMIN, at(0), at(10), null],
            [VIEWER, at(10), at(12), [ADMIN, false, null]],
            [THIRD, at(12), at(14), [ADMIN, false, "on", SCHEDULE]],
            [ADMIN, at(14), at(24), null],
            [MEMBER, at(24), at(34), null],
            [ADMIN, at(34), at(36), [MEMBER, true, "on", SCHEDULE]],
            [MEMBER, at(36), at(48), null],
        ]),
        "{shown}"
    );
    // One of the policies pages somebody else only where the schedule's own does not hold.
    let beside = shown["policyShifts"].as_array().ok_or("none beside it")?;
    assert_eq!(beside.len(), 1, "{shown}");
    assert_eq!(beside[0]["policyId"], json!(SEARCH), "{shown}");
    assert_eq!(
        turns(&beside[0]["shifts"]),
        json!([[VIEWER, at(14), at(16), [ADMIN, false, SEARCH]]]),
        "{shown}"
    );
    Ok(())
}

/// Whom an override on a schedule covers is told to whoever may read that schedule's overrides, on
/// the schedule's row and beside it. Who is on call they see either way.
async fn whom_an_override_on_a_schedule_covers_is_told_to_who_may_read_it() -> TestResult {
    let w = world().await?;
    let mut schedule = w.schedule(&[ADMIN]).await?;
    let mut second_line = schedule.layers[0].clone();
    second_line.id = Uuid::new_v4().to_string();
    second_line.order = 2;
    for person in &mut second_line.layer_users {
        person.id = Uuid::new_v4().to_string();
        person.user_id = MEMBER.to_string();
    }
    schedule.layers.push(second_line);
    schedule.label_ids = vec![LABEL.to_string()];
    w.store.upsert_schedule(schedule).await?;
    w.pages_the_schedule(SEARCH, "Search").await?;
    w.pages_the_schedule(PAYMENTS, "Payments").await?;
    w.away_on(SCHEDULE, ADMIN, Some(THIRD), (2, 4)).await?;
    // Skipped by Payments, the admin leaves its pages to the second layer, where the schedule's own
    // override covers for the member.
    w.away(ADMIN, None, (12, 14), Some(PAYMENTS)).await?;
    w.away_on(SCHEDULE, MEMBER, Some(VIEWER), (12, 14)).await?;

    let reads = [
        "ReadProjectOnCallDutyPolicySchedule",
        "ReadOnCallDutyPolicyScheduleLayer",
        "ReadProjectOnCallDutyPolicy",
        "ReadOnCallDutyPolicyUserOverride",
    ];
    let reads = reads.map(UserPermission::allow).to_vec();
    let mut not_of_the_label = reads.clone();
    not_of_the_label.push(
        UserPermission::block("ReadOnCallDutyPolicyUserOverride")
            .with_labels([LABEL])
            .with_team(OUR_TEAM, Some("Ours")),
    );
    for (permissions, is_told) in [(reads, true), (not_of_the_label, false)] {
        w.member_holds(&permissions);
        let covers = |person: &str| {
            if is_told {
                json!([person, false, "on", SCHEDULE])
            } else {
                Value::Null
            }
        };
        let shown = w.row((0, 24), Who::Member).await?;
        assert_eq!(
            turns(&shown["shifts"]),
            json!([
                [ADMIN, at(0), at(2), null],
                [THIRD, at(2), at(4), covers(ADMIN)],
                [ADMIN, at(4), at(24), null],
            ]),
            "told: {is_told}: {shown}"
        );
        let beside = shown["policyShifts"].as_array().ok_or("none beside it")?;
        assert_eq!(beside.len(), 1, "{shown}");
        assert_eq!(beside[0]["policyId"], json!(PAYMENTS), "{shown}");
        assert_eq!(
            turns(&beside[0]["shifts"]),
            json!([[VIEWER, at(12), at(14), covers(MEMBER)]]),
            "told: {is_told}: {shown}"
        );
    }

    // Whose access is limited to what their team owns reads every schedule, and the overrides on it.
    let mut schedule = w.store.get_schedule(SCHEDULE).await?.ok_or("gone")?;
    schedule.owner_team_ids = vec![THEIR_TEAM.to_string()];
    w.store.upsert_schedule(schedule).await?;
    w.member_holds(&[owned("OnCallMember")]);
    let shown = w.row((0, 24), Who::Member).await?;
    assert_eq!(
        turns(&shown["shifts"])[1],
        json!([THIRD, at(2), at(4), [ADMIN, false, "on", SCHEDULE]]),
        "{shown}"
    );
    Ok(())
}

/// A turn that began before the days asked for, or ends after them, is shown with the times it
/// has, as the calendar feeds give them.
async fn a_turn_is_shown_with_the_times_it_has() -> TestResult {
    let w = world().await?;
    let mut schedule = w.schedule(&[ADMIN, MEMBER]).await?;
    for layer in &mut schedule.layers {
        layer.config.rotation = RotationInterval::new(RotationUnit::Week, 1);
    }
    w.store.upsert_schedule(schedule).await?;

    let week = 7 * 24;
    let shown = w.row((3 * 24, 5 * 24), Who::Admin).await?;
    assert_eq!(
        turns(&shown["shifts"]),
        json!([[ADMIN, at(0), at(week), null]]),
        "{shown}"
    );
    Ok(())
}

ou_domain_incidents::twin_tests!(
    the_only_policy_s_own_overrides_are_on_the_schedule_s_row,
    a_shift_that_only_one_of_two_policies_pages_is_beside_the_schedule_s_row,
    whom_a_policy_s_own_override_covers_is_told_to_who_may_read_that_policy,
    the_schedule_s_own_overrides_are_what_every_policy_pages,
    whom_an_override_on_a_schedule_covers_is_told_to_who_may_read_it,
    a_turn_is_shown_with_the_times_it_has,
);
