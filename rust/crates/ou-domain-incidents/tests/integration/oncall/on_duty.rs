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
                on_call_duty_policy_schedule_id: None,
                starts_at: t0() - Duration::hours(1),
                ends_at: t0() + Duration::hours(1),
                cover_is_no_member: false,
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

/// Query count of `GET /on-call-duty-policy/current-on-duty-escalation-policies` must stay O(1)
/// regardless of how many policies and escalation rules a project has, and repeated requests
/// within the 60-second TTL must serve from the per-(project, user) cache until invalidated
/// (#21650).
#[tokio::test]
async fn current_on_duty_queries_stay_constant_as_policies_grow_and_cache_hits_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let proj_uuid = Uuid::parse_str(PROJ)?;
    let member_uuid = Uuid::parse_str(MEMBER)?;
    let third_uuid = Uuid::parse_str(THIRD)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Acme', 'acme-on-duty-perf')"#,
    )
    .bind(proj_uuid)
    .execute(&pool)
    .await?;
    for (uid, name, email, slug) in [
        (
            member_uuid,
            "Member One",
            "member-perf@example.com",
            "member-perf",
        ),
        (
            third_uuid,
            "Third One",
            "third-perf@example.com",
            "third-perf",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    let pg_store = Arc::new(ou_domain_incidents::pg::PgOnCallStore::new(
        pool.clone(),
        "enc-secret",
        None,
    ));
    let auth = Arc::new(InMemoryAuthResolver::new("oncall-perf-secret"));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        MEMBER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        MEMBER,
        PROJ,
        access(&["ProjectMember", "ProjectUser"]),
        Vec::new(),
    );
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: MEMBER.to_string(),
        session_id: Some("session-perf".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    let clock = Arc::new(ManualClock::new(t0()));
    let state = IncidentsDomainState::new(
        Arc::clone(&auth) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(ou_domain_incidents::pg::PgIncidentsStore::new(pool.clone())),
        Arc::clone(&pg_store) as Arc<dyn OnCallStore>,
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::new(RecordingNotificationDispatcher::default()),
        "enc-secret",
        Arc::clone(&clock) as Arc<dyn DomainClock>,
        IncidentsSharedParts::in_process(),
    );
    let app = ou_domain_incidents::build_router(Arc::clone(&state));

    // Seed 3 teams and 3 schedules shared across all policies.
    let mut team_ids = Vec::new();
    let mut sched_ids = Vec::new();
    for i in 0..3_usize {
        let tid = Uuid::new_v4().to_string();
        pg_store
            .upsert_team(TeamRecord {
                id: tid.clone(),
                project_id: PROJ.to_string(),
                name: format!("Team {i}"),
                member_user_ids: vec![MEMBER.to_string()],
                created_at: t0(),
            })
            .await?;
        team_ids.push(tid);

        let sid = Uuid::new_v4().to_string();
        pg_store
            .upsert_schedule(OnCallScheduleRecord {
                id: sid.clone(),
                project_id: PROJ.to_string(),
                name: format!("Schedule {i}"),
                timezone: Some("UTC".to_string()),
                covers_only_active_hours: false,
                roster_off_hours_until: None,
                current_user_id_on_roster: None,
                next_user_id_on_roster: None,
                shift_config_version: 0,
                owner_team_ids: Vec::new(),
                owner_user_ids: Vec::new(),
                label_ids: Vec::new(),
                layers: vec![StoredScheduleLayer {
                    id: Uuid::new_v4().to_string(),
                    name: "Primary".to_string(),
                    order: 1,
                    config: LayerConfig {
                        start_date_time_of_layer: t0() - Duration::hours(1),
                        hand_off_time: t0() - Duration::hours(1),
                        rotation: RotationInterval::new(RotationUnit::Day, 1),
                        restriction_times: RestrictionTimes::default(),
                        timezone: Some("UTC".to_string()),
                    },
                    holiday_calendar_id: None,
                    layer_users: vec![
                        StoredScheduleLayerUser {
                            id: Uuid::new_v4().to_string(),
                            user_id: MEMBER.to_string(),
                            order: 1,
                        },
                        StoredScheduleLayerUser {
                            id: Uuid::new_v4().to_string(),
                            user_id: THIRD.to_string(),
                            order: 2,
                        },
                    ],
                }],
            })
            .await?;
        sched_ids.push(sid);
    }

    let add_policies = |from: usize, to: usize| {
        let pg_store = Arc::clone(&pg_store);
        let team_ids = team_ids.clone();
        let sched_ids = sched_ids.clone();
        async move {
            for p in from..to {
                let pid = Uuid::new_v4().to_string();
                pg_store
                    .upsert_policy(OnCallPolicyRecord {
                        id: pid.clone(),
                        project_id: PROJ.to_string(),
                        name: format!("Policy {p:02}"),
                        repeat_policy_if_no_one_acknowledges: false,
                        repeat_policy_if_no_one_acknowledges_no_of_times: 0,
                        owner_team_ids: Vec::new(),
                    })
                    .await?;
                for level_idx in 0..3_usize {
                    pg_store
                        .upsert_escalation_rule(EscalationRuleRecord {
                            id: Uuid::new_v4().to_string(),
                            project_id: PROJ.to_string(),
                            on_call_duty_policy_id: pid.clone(),
                            name: format!("Level {}", level_idx + 1),
                            order: (level_idx + 1) as i32,
                            escalate_after_in_minutes: 10,
                            user_ids: Vec::new(),
                            team_ids: vec![team_ids[level_idx].clone()],
                            schedule_ids: vec![sched_ids[level_idx].clone()],
                            next_in_rotation_schedule_ids: Vec::new(),
                        })
                        .await?;
                }
            }
            Ok::<(), DomainError>(())
        }
    };

    let fetch = |app: axum::Router, jwt: String| async move {
        let req = Request::builder()
            .method(Method::GET)
            .uri(ON_DUTY)
            .header("authorization", format!("Bearer {jwt}"))
            .header(HEADER_PROJECT_ID, PROJ)
            .body(Body::empty())?;
        let resp = app.oneshot(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((status, body))
    };

    // Measure with 2 policies (6 rules).
    add_policies(0, 2).await?;
    pg_store.reset_read_query_count();
    let (status, body_small) = fetch(app.clone(), jwt.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{body_small}");
    let queries_small = pg_store.read_query_count();
    assert_eq!(
        body_small["onCallDutyPolicies"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        body_small["escalationRulesByTeam"].as_array().map(Vec::len),
        Some(6)
    );
    assert_eq!(
        body_small["escalationRulesBySchedule"]
            .as_array()
            .map(Vec::len),
        Some(6)
    );

    // Grow to 20 policies (60 rules): query count MUST remain constant (O(1), <= 7).
    add_policies(2, 20).await?;
    pg_store.reset_read_query_count();
    let (status, body_large) = fetch(app.clone(), jwt.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{body_large}");
    let queries_large = pg_store.read_query_count();
    assert_eq!(
        queries_large, queries_small,
        "query count grew with escalation rules: 2 policies={queries_small}, 20 policies={queries_large}"
    );
    assert!(
        queries_large <= 7,
        "expected O(1) <= 7 queries per project, got {queries_large}"
    );
    assert_eq!(
        body_large["onCallDutyPolicies"].as_array().map(Vec::len),
        Some(20)
    );
    assert_eq!(
        body_large["escalationRulesByTeam"].as_array().map(Vec::len),
        Some(60)
    );
    assert_eq!(
        body_large["escalationRulesBySchedule"]
            .as_array()
            .map(Vec::len),
        Some(60)
    );

    // Second request within TTL hits the cache with 0 DB queries.
    pg_store.reset_read_query_count();
    let (status, body_cached) = fetch(app.clone(), jwt.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pg_store.read_query_count(), 0, "expected cache hit");
    assert_eq!(body_cached, body_large);

    // Bumping the project's on-duty cache generation invalidates the cache immediately.
    if let Some(cache) = state.cache_backend() {
        cache
            .set(
                &format!(
                    "{}-{}",
                    ou_domain_incidents::hooks::ON_DUTY_POLICIES_CACHE_NAMESPACE,
                    PROJ.to_lowercase()
                ),
                Uuid::new_v4().to_string(),
                std::time::Duration::from_secs(60),
            )
            .await?;
    }
    pg_store.reset_read_query_count();
    let (status, _) = fetch(app.clone(), jwt.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        pg_store.read_query_count(),
        queries_large,
        "generation bump must bypass stale cache"
    );

    // Advancing clock past 60s expires the cache entry.
    clock.advance(Duration::seconds(61));
    pg_store.reset_read_query_count();
    let (status, _) = fetch(app, jwt).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        pg_store.read_query_count(),
        queries_large,
        "TTL expiry must re-evaluate on-duty policies"
    );
    Ok(())
}
