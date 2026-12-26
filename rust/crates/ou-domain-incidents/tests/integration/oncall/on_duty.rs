//! Who is on duty for a policy (`GET /on-call-duty-policy/current-on-duty-escalation-policies`),
//! which the bell, **My On-Call Policies** and the mobile app read: whoever a page of the policy
//! would come to now, and nobody it only comes to later or not at all.

use super::*;

const TEAM: &str = "d1000004-0000-4000-8000-000000000001";
const OTHER_POLICY: &str = "d1000004-0000-4000-8000-000000000002";
const ON_DUTY: &str = "/on-call-duty-policy/current-on-duty-escalation-policies";

/// A project with `POLICY`, of which everybody asked is a member, as the server knows its members.
async fn a_policy() -> Result<World, Box<dyn std::error::Error>> {
    let w = world().await?;
    for user in [MEMBER, THIRD] {
        let member = access(&["ProjectMember", "ProjectUser"]);
        w.auth
            .set_user_tenant_permissions(user, PROJ, member, Vec::new());
    }
    w.policy(0).await?;
    Ok(w)
}

/// Has level `order` of `POLICY` page `users`, the `teams`, whoever is on call in `on_call` and
/// whoever is next in `next`.
async fn level(
    w: &World,
    (id, order): (&str, i32),
    users: &[&str],
    teams: &[&str],
    on_call: &[&str],
    next: &[&str],
) -> TestResult {
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect();
    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: id.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            name: format!("Level {order}"),
            order,
            escalate_after_in_minutes: 10,
            user_ids: ids(users),
            team_ids: ids(teams),
            schedule_ids: ids(on_call),
            next_in_rotation_schedule_ids: ids(next),
        })
        .await?;
    Ok(())
}

/// How `who` is on duty: the levels, and the level with the person, team or schedule of each way.
/// The same is asked for one project and for all of theirs, and has to be the same.
async fn on_duty(w: &World, who: Who) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, here) = w.get(ON_DUTY, who).await?;
    assert_eq!(status, StatusCode::OK, "{here}");
    let session = format!("Bearer {}", w.sessions.get(&who).ok_or("no session")?);
    let (status, everywhere) = w
        .get_with_headers(
            ON_DUTY,
            &[
                ("authorization", session.as_str()),
                ("is-multi-tenant-query", "true"),
            ],
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{everywhere}");
    assert_eq!(here, everywhere);

    let ways = |list: &str, named: &str| -> Value {
        let rows = here[list].as_array().map(Vec::as_slice).unwrap_or_default();
        rows.iter()
            .map(|row| {
                json!([
                    row["onCallDutyPolicyEscalationRule"]["name"],
                    row[named]["name"]
                ])
            })
            .collect()
    };
    let policies = here["onCallDutyPolicies"].as_array();
    Ok(json!({
        "levels": policies.and_then(|all| all.first()).map(|policy| &policy["escalationRuleIds"]),
        "named": ways("escalationRulesByUser", "onCallDutyPolicyEscalationRule"),
        "team": ways("escalationRulesByTeam", "team"),
        "schedule": ways("escalationRulesBySchedule", "onCallDutyPolicySchedule"),
    }))
}

/// Nobody a page of the policy comes to.
fn off_duty() -> Value {
    json!({ "levels": null, "named": [], "team": [], "schedule": [] })
}

/// Has `by` stand in for `MEMBER` now, or skips them, for `policy` or for every one.
async fn member_is_away(w: &World, by: Option<&str>, policy: Option<&str>) -> TestResult {
    w.store
        .upsert_override(StoredUserOverride {
            id: "d1000004-0000-4000-8000-000000000003".to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: MEMBER.to_string(),
                route_alerts_to_user_id: by.map(str::to_string),
                on_call_duty_policy_id: policy.map(str::to_string),
                starts_at: t0() - Duration::hours(1),
                ends_at: t0() + Duration::hours(1),
            },
        })
        .await?;
    Ok(())
}

/// The second level pages whoever has the next turn, as the page of a policy recommends: that
/// makes this week's person on duty, not next week's.
async fn the_next_in_a_rotation_is_not_on_duty() -> TestResult {
    let w = a_policy().await?;
    w.schedule(&[MEMBER, THIRD]).await?;
    level(&w, (RULE_1, 1), &[], &[], &[SCHEDULE], &[]).await?;
    level(&w, (RULE_2, 2), &[], &[], &[], &[SCHEDULE]).await?;
    let on_call = json!({
        "levels": [RULE_1],
        "named": [],
        "team": [],
        "schedule": [["Level 1", "Primary"]],
    });
    assert_eq!(on_duty(&w, Who::Member).await?, on_call);
    assert_eq!(on_duty(&w, Who::Third).await?, off_duty());

    // Their turn comes a day later.
    w.clock.set(t0() + Duration::days(1));
    assert_eq!(on_duty(&w, Who::Member).await?, off_duty());
    assert_eq!(on_duty(&w, Who::Third).await?, on_call);
    Ok(())
}

/// However the levels name somebody, while a user override of the policy or of every policy covers
/// them, whoever covers is on duty in their place, the way they were. Skipped, nobody is.
async fn whoever_covers_for_somebody_is_on_duty_in_their_place() -> TestResult {
    let w = a_policy().await?;
    w.schedule(&[MEMBER, ADMIN]).await?;
    w.store
        .upsert_team(TeamRecord {
            id: TEAM.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            member_user_ids: vec![MEMBER.to_string()],
            created_at: t0(),
        })
        .await?;
    level(&w, (RULE_1, 1), &[MEMBER], &[], &[], &[]).await?;
    level(&w, (RULE_2, 2), &[], &[TEAM], &[], &[]).await?;
    level(&w, (RULE_3, 3), &[], &[], &[SCHEDULE], &[]).await?;
    let every_way = json!({
        "levels": [RULE_1, RULE_2, RULE_3],
        "named": [["Level 1", "Level 1"]],
        "team": [["Level 2", "Payments"]],
        "schedule": [["Level 3", "Primary"]],
    });
    assert_eq!(on_duty(&w, Who::Member).await?, every_way);
    assert_eq!(on_duty(&w, Who::Third).await?, off_duty());

    for policy in [None, Some(POLICY)] {
        member_is_away(&w, Some(THIRD), policy).await?;
        assert_eq!(on_duty(&w, Who::Member).await?, off_duty(), "{policy:?}");
        assert_eq!(on_duty(&w, Who::Third).await?, every_way, "{policy:?}");

        member_is_away(&w, None, policy).await?;
        assert_eq!(on_duty(&w, Who::Member).await?, off_duty(), "{policy:?}");
        assert_eq!(on_duty(&w, Who::Third).await?, off_duty(), "{policy:?}");
    }

    // An override of another policy changes nothing here.
    w.store
        .upsert_policy(OnCallPolicyRecord {
            id: OTHER_POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Search".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    member_is_away(&w, Some(THIRD), Some(OTHER_POLICY)).await?;
    assert_eq!(on_duty(&w, Who::Member).await?, every_way);
    assert_eq!(on_duty(&w, Who::Third).await?, off_duty());
    Ok(())
}

/// Somebody a level names twice is on duty through both, and a team is there once for whoever is in
/// it and covers for somebody else in it.
async fn every_way_somebody_is_on_duty_is_there_once() -> TestResult {
    let w = a_policy().await?;
    w.schedule(&[THIRD, ADMIN]).await?;
    w.store
        .upsert_team(TeamRecord {
            id: TEAM.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            member_user_ids: vec![MEMBER.to_string(), THIRD.to_string()],
            created_at: t0(),
        })
        .await?;
    level(&w, (RULE_1, 1), &[THIRD], &[TEAM], &[SCHEDULE], &[SCHEDULE]).await?;
    member_is_away(&w, Some(THIRD), None).await?;
    assert_eq!(
        on_duty(&w, Who::Third).await?,
        json!({
            "levels": [RULE_1],
            "named": [["Level 1", "Level 1"]],
            "team": [["Level 1", "Payments"]],
            "schedule": [["Level 1", "Primary"]],
        })
    );
    assert_eq!(on_duty(&w, Who::Member).await?, off_duty());
    Ok(())
}

ou_domain_incidents::twin_tests!(
    the_next_in_a_rotation_is_not_on_duty,
    whoever_covers_for_somebody_is_on_duty_in_their_place,
    every_way_somebody_is_on_duty_is_there_once,
);
