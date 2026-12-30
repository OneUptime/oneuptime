//! Exhaustive Wave 4 tests: DST schedule rotation math, daily/weekly restrictions,
//! skip/cover override precedence, EscalationEngine CAS & merged pages, and all Wave 4 HTTP routes.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::escalation::{
    ExecutionLogRecord, NotDeliveredLevel, OnCallDutyPolicyStatus, StartExecutionRequest,
    TriggeredRecordKind, UserNotificationExecutionStatus,
};
use ou_domain_incidents::schedule_math::{
    apply_restrictions, parse_timezone, step_rotation, DailyRestriction, DayOfWeek, HolidayDates,
    LayerConfig, LayerInput, OverrideContext, RestrictionTimes, RestrictionType, RotationInterval,
    RotationUnit, ScheduleLayersSaveUtil, ScheduleResolution, SimulationCaps, UserOverrideRecord,
    WallClockTime, WeeklyRestriction,
};
use ou_domain_incidents::state::{
    EscalationRuleRecord, HolidayCalendarRecord, MonitorSummary, OnCallPolicyRecord,
    OnCallScheduleRecord, OnCallTimeLogRecord, PagingLadderStep, ProjectRecord,
    ReadinessCoverageCellRecord, ReadinessMethodRecord, StoredScheduleLayer,
    StoredScheduleLayerUser, StoredUserOverride, TeamRecord, UserReadinessProfile,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ_ID: &str = "11111111-1111-4111-8111-111111111111";
const USER_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const USER_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const USER_C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const USER_D: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const POL_ID: &str = "22222222-2222-4222-8222-222222222222";
const SCHED_ID: &str = "33333333-3333-4333-8333-333333333333";
const LAYER_1: &str = "44444444-4444-4444-8444-444444444441";
const LAYER_2: &str = "44444444-4444-4444-8444-444444444442";
const RULE_1: &str = "55555555-5555-4555-8555-555555555551";
const RULE_2: &str = "55555555-5555-4555-8555-555555555552";
const RULE_3: &str = "55555555-5555-4555-8555-555555555553";
const TEAM_1: &str = "66666666-6666-4666-8666-666666666661";
const CAL_1: &str = "77777777-7777-4777-8777-777777777771";
const MON_1: &str = "88888888-8888-4888-8888-888888888881";
const INC_1: &str = "99999999-9999-4999-8999-999999999991";
const OV_1: &str = "abababab-abab-4bab-8bab-abababababab";

const API_KEY_UUID: &str = "fefefefe-fefe-4fef-8fef-fefefefefe01";

fn build_auth_resolver(
) -> Result<(Arc<InMemoryAuthResolver>, String, String), Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("test-jwt-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJ_ID.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        USER_A,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_ID.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        USER_A,
        PROJ_ID,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectAdmin"),
            ],
            is_sso_sign_in_awaited: false,
        },
        vec![TEAM_1.to_string()],
    );
    resolver.set_user_global_permissions(
        USER_B,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ_ID.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        USER_B,
        PROJ_ID,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
        vec![TEAM_1.to_string()],
    );
    resolver.add_project_api_key(
        Uuid::parse_str(API_KEY_UUID)?,
        PROJ_ID,
        "api-key-1",
        "Test API Key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let admin_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER_A.to_string(),
        session_id: Some("sess-a".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    let member_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: USER_B.to_string(),
        session_id: Some("sess-b".to_string()),
        is_master_admin: false,
        exp: None,
    })?;
    Ok((resolver, admin_jwt, member_jwt))
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    auth: Option<(&str, bool)>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some((tok, is_api_key)) = auth {
        if is_api_key {
            builder = builder.header("apikey", tok);
        } else {
            builder = builder.header("authorization", format!("Bearer {tok}"));
        }
        builder = builder.header(HEADER_PROJECT_ID, PROJ_ID);
    }
    let req = if let Some(json_body) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(serde_json::to_vec(&json_body)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, val))
}

#[test]
fn dst_wall_clock_and_end_of_month_clamping() -> TestResult {
    let ny = parse_timezone(Some("America/New_York"));

    // US Spring forward: 2026-03-08 02:00 -> 03:00 (EST UTC-5 -> EDT UTC-4).
    // 09:00 local on 2026-03-08 is 13:00 UTC; 09:00 local on 2026-03-07 is 14:00 UTC (23h elapsed!).
    let mar7_9am_ny = Utc
        .with_ymd_and_hms(2026, 3, 7, 14, 0, 0)
        .single()
        .ok_or("bad dt")?;
    let next_day = step_rotation(
        mar7_9am_ny,
        RotationInterval::new(RotationUnit::Day, 1),
        ny,
        1,
    );
    assert_eq!(
        next_day,
        Utc.with_ymd_and_hms(2026, 3, 8, 13, 0, 0)
            .single()
            .ok_or("bad dt")?
    );
    assert_eq!((next_day - mar7_9am_ny).num_hours(), 23);

    // US Fall back: 2026-11-01 (EDT UTC-4 -> EST UTC-5) -> 25h elapsed for 1 wall-clock day.
    let oct31_9am_ny = Utc
        .with_ymd_and_hms(2026, 10, 31, 13, 0, 0)
        .single()
        .ok_or("bad dt")?;
    let nov1_9am_ny = step_rotation(
        oct31_9am_ny,
        RotationInterval::new(RotationUnit::Day, 1),
        ny,
        1,
    );
    assert_eq!(
        nov1_9am_ny,
        Utc.with_ymd_and_hms(2026, 11, 1, 14, 0, 0)
            .single()
            .ok_or("bad dt")?
    );
    assert_eq!((nov1_9am_ny - oct31_9am_ny).num_hours(), 25);

    // Hour stepping is absolute (ignores DST).
    let plus_24h = step_rotation(
        mar7_9am_ny,
        RotationInterval::new(RotationUnit::Hour, 24),
        ny,
        1,
    );
    assert_eq!((plus_24h - mar7_9am_ny).num_hours(), 24);

    // End-of-month clamping iterated 1 month at a time: Jan 31 -> Feb 28 -> Mar 28.
    let jan31 = Utc
        .with_ymd_and_hms(2026, 1, 31, 9, 0, 0)
        .single()
        .ok_or("bad dt")?;
    let feb28 = step_rotation(
        jan31,
        RotationInterval::new(RotationUnit::Month, 1),
        parse_timezone(None),
        1,
    );
    assert_eq!(
        feb28,
        Utc.with_ymd_and_hms(2026, 2, 28, 9, 0, 0)
            .single()
            .ok_or("bad dt")?
    );
    let mar28 = step_rotation(
        feb28,
        RotationInterval::new(RotationUnit::Month, 1),
        parse_timezone(None),
        1,
    );
    assert_eq!(
        mar28,
        Utc.with_ymd_and_hms(2026, 3, 28, 9, 0, 0)
            .single()
            .ok_or("bad dt")?
    );

    // Year stepping.
    let next_yr = step_rotation(
        jan31,
        RotationInterval::new(RotationUnit::Year, 1),
        parse_timezone(None),
        1,
    );
    assert_eq!(
        next_yr,
        Utc.with_ymd_and_hms(2027, 1, 31, 9, 0, 0)
            .single()
            .ok_or("bad dt")?
    );
    Ok(())
}

#[test]
fn restrictions_legacy_wire_overnight_daily_and_wrap_weekly() -> TestResult {
    // Legacy misspelled `restictionType` deserialization AND dual-field serialization.
    let legacy_json = json!({
        "restictionType": "Daily",
        "dayRestrictionTimes": {
            "startTime": { "hour": 23, "minute": 0, "second": 0 },
            "endTime": { "hour": 11, "minute": 0, "second": 0 }
        }
    });
    let parsed: RestrictionTimes = serde_json::from_value(legacy_json)?;
    assert_eq!(parsed.restriction_type, RestrictionType::Daily);
    let serialized = serde_json::to_value(&parsed)?;
    assert_eq!(serialized["restrictionType"], "Daily");
    assert_eq!(serialized["restictionType"], "Daily");

    // Overnight daily restriction 23:00 -> 11:00 must keep the morning tail [00:00, 11:00]
    // AND evening head [23:00, 24:00].
    let tz = parse_timezone(Some("UTC"));
    let win_s = Utc
        .with_ymd_and_hms(2026, 5, 10, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let win_e = Utc
        .with_ymd_and_hms(2026, 5, 11, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let daily_slices = apply_restrictions(win_s, win_e, &parsed, tz);
    assert_eq!(daily_slices.len(), 2);
    assert_eq!(
        daily_slices[0],
        (
            win_s,
            Utc.with_ymd_and_hms(2026, 5, 10, 11, 0, 0)
                .single()
                .ok_or("dt")?
        )
    );
    assert_eq!(
        daily_slices[1],
        (
            Utc.with_ymd_and_hms(2026, 5, 10, 23, 0, 0)
                .single()
                .ok_or("dt")?,
            win_e
        )
    );

    // Weekly wrap-around: Fri 20:00 -> Mon 08:00.
    let weekly = RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: vec![WeeklyRestriction {
            start_day: DayOfWeek::Friday,
            start_time: WallClockTime::new(20, 0, 0),
            end_day: DayOfWeek::Monday,
            end_time: WallClockTime::new(8, 0, 0),
        }],
    };
    // 2026-05-11 is Monday; check [Mon 00:00, Mon 24:00] captures head tail [00:00, 08:00].
    let mon_s = Utc
        .with_ymd_and_hms(2026, 5, 11, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let mon_e = Utc
        .with_ymd_and_hms(2026, 5, 12, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let mon_slices = apply_restrictions(mon_s, mon_e, &weekly, tz);
    assert_eq!(
        mon_slices,
        vec![(
            mon_s,
            Utc.with_ymd_and_hms(2026, 5, 11, 8, 0, 0)
                .single()
                .ok_or("dt")?
        )]
    );

    // Check full Fri..Tue captures continuous Fri 20:00 -> Mon 08:00.
    let fri = Utc
        .with_ymd_and_hms(2026, 5, 15, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let tue = Utc
        .with_ymd_and_hms(2026, 5, 19, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let wknd = apply_restrictions(fri, tue, &weekly, tz);
    assert_eq!(
        wknd,
        vec![(
            Utc.with_ymd_and_hms(2026, 5, 15, 20, 0, 0)
                .single()
                .ok_or("dt")?,
            Utc.with_ymd_and_hms(2026, 5, 18, 8, 0, 0)
                .single()
                .ok_or("dt")?,
        )]
    );
    Ok(())
}

#[test]
fn four_step_resolution_skips_priority_seam_covers_holidays_and_cap() -> TestResult {
    let base_start = Utc
        .with_ymd_and_hms(2026, 6, 1, 0, 0, 0)
        .single()
        .ok_or("dt")?; // Monday
    let day2 = Utc
        .with_ymd_and_hms(2026, 6, 2, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let day3 = Utc
        .with_ymd_and_hms(2026, 6, 3, 0, 0, 0)
        .single()
        .ok_or("dt")?;

    // Layer 1 (priority 1): [USER_A, USER_B] rotating daily, active 09:00..17:00 on Jun 1.
    let l1 = LayerInput {
        layer_id: LAYER_1.to_string(),
        priority: 1,
        users: vec![USER_A.to_string(), USER_B.to_string()],
        config: LayerConfig {
            start_date_time_of_layer: base_start,
            hand_off_time: base_start,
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
        holidays: Vec::new(),
    };
    // Layer 2 (priority 2): 24x7 fallback [USER_C].
    let l2 = LayerInput {
        layer_id: LAYER_2.to_string(),
        priority: 2,
        users: vec![USER_C.to_string()],
        config: LayerConfig {
            start_date_time_of_layer: base_start,
            hand_off_time: base_start,
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        holidays: Vec::new(),
    };

    // Priority merge seam test: L1 09:00..17:00 carves L2 00:00..24:00 with 1s seam.
    let res = ScheduleResolution::resolve(
        &[l1.clone(), l2.clone()],
        &[],
        OverrideContext::of_policy(Some(POL_ID)),
        base_start,
        day2,
        SimulationCaps::default(),
    );
    assert!(!res.truncated);
    assert_eq!(res.events.len(), 3);
    assert_eq!(res.events[0].user_id, USER_C);
    assert_eq!(
        res.events[0].ends_at,
        Utc.with_ymd_and_hms(2026, 6, 1, 8, 59, 59)
            .single()
            .ok_or("dt")?
    );
    assert_eq!(res.events[1].user_id, USER_A);
    assert_eq!(res.events[2].user_id, USER_C);
    assert_eq!(
        res.events[2].starts_at,
        Utc.with_ymd_and_hms(2026, 6, 1, 17, 0, 1)
            .single()
            .ok_or("dt")?
    );

    // Step 2 Skip override: USER_A skipped 10:00..12:00 -> hands to USER_B without shifting day 2!
    let skip_a = UserOverrideRecord {
        override_user_id: USER_A.to_string(),
        route_alerts_to_user_id: None,
        on_call_duty_policy_id: Some(POL_ID.to_string()),
        on_call_duty_policy_schedule_id: None,
        starts_at: Utc
            .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
            .single()
            .ok_or("dt")?,
        ends_at: Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("dt")?,
        cover_is_no_member: false,
    };
    let with_skip = ScheduleResolution::resolve(
        &[l1.clone(), l2.clone()],
        std::slice::from_ref(&skip_a),
        OverrideContext::of_policy(Some(POL_ID)),
        base_start,
        day3,
        SimulationCaps::default(),
    );
    // At 11:00 on Jun 1, USER_B covers via skip.
    let at_11 = Utc
        .with_ymd_and_hms(2026, 6, 1, 11, 0, 0)
        .single()
        .ok_or("dt")?;
    let ev_11 = with_skip
        .events
        .iter()
        .find(|e| e.starts_at <= at_11 && at_11 < e.ends_at)
        .ok_or("missing 11:00")?;
    assert_eq!(ev_11.user_id, USER_B);
    assert!(ev_11
        .override_meta
        .as_ref()
        .is_some_and(|m| m.is_skip && m.precedence == 3));
    // At 11:00 on Jun 2, base turn index did NOT shift -> still USER_B!
    let jun2_11 = Utc
        .with_ymd_and_hms(2026, 6, 2, 11, 0, 0)
        .single()
        .ok_or("dt")?;
    let ev_j2 = with_skip
        .events
        .iter()
        .find(|e| e.starts_at <= jun2_11 && jun2_11 < e.ends_at)
        .ok_or("missing jun2 11:00")?;
    assert_eq!(ev_j2.user_id, USER_B);

    // When EVERYONE in L1 is away (skip USER_A + skip USER_B), L1 drops slice -> L2 USER_C covers!
    let skip_b = UserOverrideRecord {
        override_user_id: USER_B.to_string(),
        route_alerts_to_user_id: None,
        on_call_duty_policy_id: None,
        on_call_duty_policy_schedule_id: None, // global skip
        starts_at: Utc
            .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
            .single()
            .ok_or("dt")?,
        ends_at: Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("dt")?,
        cover_is_no_member: false,
    };
    let both_away = ScheduleResolution::current_on_call_user(
        &[l1.clone(), l2.clone()],
        &[skip_a.clone(), skip_b.clone()],
        OverrideContext::of_policy(Some(POL_ID)),
        at_11,
    );
    assert_eq!(both_away.as_deref(), Some(USER_C));

    // Precedence test: Policy cover (2) beats Policy skip (3) beats Global cover (4) beats Global skip (5).
    let global_cover = UserOverrideRecord {
        override_user_id: USER_A.to_string(),
        route_alerts_to_user_id: Some(USER_D.to_string()),
        on_call_duty_policy_id: None,
        on_call_duty_policy_schedule_id: None,
        starts_at: Utc
            .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
            .single()
            .ok_or("dt")?,
        ends_at: Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("dt")?,
        cover_is_no_member: false,
    };
    assert_eq!(global_cover.precedence(), 4);
    assert_eq!(skip_a.precedence(), 3);
    assert_eq!(skip_b.precedence(), 5);
    // Policy-scoped skip (3) beats global cover (4) when policy_id matches!
    let winner = ScheduleResolution::current_on_call_user(
        std::slice::from_ref(&l1),
        &[skip_a.clone(), global_cover.clone()],
        OverrideContext::of_policy(Some(POL_ID)),
        at_11,
    );
    assert_eq!(winner.as_deref(), Some(USER_B));
    // Policy-blind caller ignores policy-scoped skip and applies global cover -> USER_D!
    let blind_winner = ScheduleResolution::current_on_call_user(
        std::slice::from_ref(&l1),
        &[skip_a, global_cover],
        OverrideContext::default(),
        at_11,
    );
    assert_eq!(blind_winner.as_deref(), Some(USER_D));

    // Holiday cuts AFTER restriction trimming and STILL advances rotation (Jun 1 holiday -> Jun 2 is USER_B).
    let mut l1_hol = l1.clone();
    l1_hol.holidays.push(HolidayDates::new(
        Some("Holiday".to_string()),
        "2026-06-01",
        "2026-06-01",
    ));
    assert!(ScheduleResolution::current_on_call_user(
        &[l1_hol.clone()],
        &[],
        OverrideContext::default(),
        at_11
    )
    .is_none());
    assert_eq!(
        ScheduleResolution::current_on_call_user(
            &[l1_hol],
            &[],
            OverrideContext::default(),
            jun2_11
        )
        .as_deref(),
        Some(USER_B)
    );

    // Pre-window cap exhaustion emits `([], truncated: true)` rather than wrong person.
    let capped = ScheduleResolution::resolve(
        &[l1],
        &[],
        OverrideContext::default(),
        Utc.with_ymd_and_hms(2026, 7, 1, 0, 0, 0)
            .single()
            .ok_or("dt")?,
        Utc.with_ymd_and_hms(2026, 7, 2, 0, 0, 0)
            .single()
            .ok_or("dt")?,
        SimulationCaps {
            pre_window_cap: 5,
            in_window_cap: 100,
        },
    );
    assert!(capped.truncated);
    assert!(capped.events.is_empty());
    Ok(())
}

async fn escalation_engine_cas_skips_off_hours_merged_pages_and_observer_seen() -> TestResult {
    let (auth, _admin_jwt, _member_jwt) = build_auth_resolver()?;
    let (state, inc_store, oncall_store, dispatcher, _transcripts, clock, members) =
        ou_domain_incidents::testing::bundle(auth, "enc-secret");
    inc_store
        .upsert_project(ProjectRecord::new(PROJ_ID, "Acme"))
        .await?;
    members.add(PROJ_ID, USER_A).await?;
    members.add(PROJ_ID, USER_B).await?;
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("dt")?;
    clock.set(t0);
    ou_domain_incidents::testing::open_incident(
        inc_store.as_ref(),
        (PROJ_ID, INC_1),
        "DB latency spike",
        t0,
    )
    .await?;

    // Seed policy with repeat = 1 and 3 rules:
    // Rule 1 (empty - skipped immediately), Rule 2 (USER_A, wait 10m), Rule 3 (USER_B, wait 10m).
    oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: POL_ID.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "Primary".to_string(),
            repeat_policy_if_no_one_acknowledges: true,
            repeat_policy_if_no_one_acknowledges_no_of_times: 1,
            owner_team_ids: Vec::new(),
        })
        .await?;
    oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            name: "Empty Level".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_2.to_string(),
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            name: "Level 2".to_string(),
            order: 2,
            escalate_after_in_minutes: 10,
            user_ids: vec![USER_A.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_3.to_string(),
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            name: "Level 3".to_string(),
            order: 3,
            escalate_after_in_minutes: 10,
            user_ids: vec![USER_B.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    // Start execution: Rule 1 is empty -> skipped immediately; Rule 2 pages USER_A!
    let (exec1, out1) = state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "DB latency spike".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(out1.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(out1.skipped_rule_ids, vec![RULE_1.to_string()]);
    assert_eq!(out1.executed_rule_id.as_deref(), Some(RULE_2));
    assert_eq!(out1.paged_user_ids, vec![USER_A.to_string()]);

    // Concurrent second execution for same record -> USER_A is merged as AlreadyPaged!
    let (_exec2, out2) = state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "DB latency spike (secondary)".to_string(),
            is_test_page: false,
        })
        .await?;
    assert!(out2.paged_user_ids.is_empty());
    assert_eq!(out2.merged_user_ids, vec![USER_A.to_string()]);

    // Every notification of USER_A's page went out, and its run still pages: a third run leaves
    // them to that page too.
    let mut primary_log = oncall_store
        .list_pages_of_run(&exec1.id)
        .await?
        .into_iter()
        .find(|u| u.status == UserNotificationExecutionStatus::Scheduled)
        .ok_or("missing primary log")?;
    primary_log.status = UserNotificationExecutionStatus::Completed;
    oncall_store.upsert_user_on_call_log(primary_log).await?;
    let (_exec3, out3) = state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "DB latency spike (tertiary)".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(out3.merged_user_ids, vec![USER_A.to_string()]);
    assert_eq!(dispatcher.sent().len(), 1);

    // Observer `seen` NEVER acknowledges the execution log!
    let seen = state
        .escalation_engine
        .mark_observer_seen(PROJ_ID, TriggeredRecordKind::Incident, INC_1, USER_A)
        .await?;
    assert!(!seen.acknowledged_record);
    let exec_after_seen = oncall_store
        .get_execution_log(&exec1.id)
        .await?
        .ok_or("exec")?;
    assert_eq!(exec_after_seen.status, OnCallDutyPolicyStatus::Executing);
    assert!(exec_after_seen.acknowledged_at.is_none());

    // Non-immediate advance before 10m timeout is declined.
    clock.advance(chrono::Duration::minutes(5));
    let early = state
        .escalation_engine
        .advance_execution(&exec1.id, None, false)
        .await?;
    assert!(!early.claimed);

    // Undelivered report on Rule 2 advances immediately to Rule 3 without waiting!
    let undelivered = |run: &ExecutionLogRecord| NotDeliveredLevel {
        place: run.place(),
        is_escalated: false,
    };
    let undeliv = state
        .escalation_engine
        .advance_from_undelivered(&exec1.id, &undelivered(&exec_after_seen), None)
        .await?;
    assert!(undeliv.claimed);
    assert_eq!(undeliv.executed_rule_id.as_deref(), Some(RULE_3));
    assert_eq!(undeliv.paged_user_ids, vec![USER_B.to_string()]);

    // Undelivered on final level of pass (Rule 3) does NOT loop immediately (waits timeout before repeat).
    let on_last_level = oncall_store
        .get_execution_log(&exec1.id)
        .await?
        .ok_or("exec")?;
    let final_undeliv = state
        .escalation_engine
        .advance_from_undelivered(&exec1.id, &undelivered(&on_last_level), None)
        .await?;
    assert!(!final_undeliv.claimed);

    // After 10m timeout, policy repeats pass 1 and pages USER_A again!
    clock.advance(chrono::Duration::minutes(11));
    let repeat = state
        .escalation_engine
        .advance_execution(&exec1.id, None, false)
        .await?;
    assert!(repeat.claimed);
    assert_eq!(repeat.executed_rule_id.as_deref(), Some(RULE_2));

    // Acknowledge completes execution.
    let acked = state
        .escalation_engine
        .acknowledge_execution(&exec1.id, USER_A)
        .await?;
    assert_eq!(acked.status, OnCallDutyPolicyStatus::ExecutionCompleted);
    assert_eq!(acked.acknowledged_by_user_id.as_deref(), Some(USER_A));
    Ok(())
}

async fn wave4_http_routes_and_mobile_contract_end_to_end() -> TestResult {
    let (auth, admin_jwt, member_jwt) = build_auth_resolver()?;
    let (state, inc_store, oncall_store, dispatcher, _transcripts, clock, members) =
        ou_domain_incidents::testing::bundle(auth, "enc-secret");
    inc_store
        .upsert_project(ProjectRecord::new(PROJ_ID, "Acme"))
        .await?;
    members.add(PROJ_ID, USER_C).await?;
    members.add_methods(PROJ_ID, USER_A, &["SMS"]).await?;
    let (severities, _) = inc_store.list_project_severities(PROJ_ID).await?;
    let severity = severities.first().map(|(id, _)| id);
    let admin = Some((admin_jwt.as_str(), false));
    let member = Some((member_jwt.as_str(), false));
    let apikey = Some((API_KEY_UUID, true));
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("dt")?;
    clock.set(t0);
    ou_domain_incidents::testing::open_incident(
        inc_store.as_ref(),
        (PROJ_ID, INC_1),
        "API 5xx",
        t0,
    )
    .await?;

    // Seed schedule, team, policy, rules, readiness, time logs, override, holiday calendar.
    let base_start = Utc
        .with_ymd_and_hms(2026, 6, 1, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let sched = OnCallScheduleRecord {
        id: SCHED_ID.to_string(),
        project_id: PROJ_ID.to_string(),
        name: "Primary Schedule".to_string(),
        timezone: Some("UTC".to_string()),
        layers: vec![StoredScheduleLayer {
            id: LAYER_1.to_string(),
            name: "Primary".to_string(),
            order: 1,
            config: LayerConfig {
                start_date_time_of_layer: base_start,
                hand_off_time: base_start,
                rotation: RotationInterval::new(RotationUnit::Day, 1),
                restriction_times: RestrictionTimes::default(),
                timezone: Some("UTC".to_string()),
            },
            layer_users: vec![
                StoredScheduleLayerUser {
                    id: "44444444-4444-4444-8444-444444444411".to_string(),
                    user_id: USER_A.to_string(),
                    order: 1,
                },
                StoredScheduleLayerUser {
                    id: "44444444-4444-4444-8444-444444444412".to_string(),
                    user_id: USER_B.to_string(),
                    order: 2,
                },
            ],
            holiday_calendar_id: None,
        }],
        owner_team_ids: vec![TEAM_1.to_string()],
        covers_only_active_hours: false,
        roster_off_hours_until: None,
        ..OnCallScheduleRecord::default()
    };
    oncall_store.upsert_schedule(sched.clone()).await?;
    oncall_store
        .upsert_team(TeamRecord {
            id: TEAM_1.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "SRE".to_string(),
            member_user_ids: vec![USER_A.to_string(), USER_B.to_string()],
            created_at: base_start,
        })
        .await?;
    oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: POL_ID.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "SRE Escalation".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: vec![TEAM_1.to_string()],
        })
        .await?;
    oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            name: "L1".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: vec![SCHED_ID.to_string()],
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_2.to_string(),
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            name: "L2".to_string(),
            order: 2,
            escalate_after_in_minutes: 10,
            user_ids: vec![USER_B.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_3.to_string(),
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            name: "L3".to_string(),
            order: 3,
            escalate_after_in_minutes: 10,
            user_ids: vec![USER_C.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;
    oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: USER_A.to_string(),
            project_id: PROJ_ID.to_string(),
            user_name: "Alice".to_string(),
            user_email: "alice@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: Some("UTC".to_string()),
            methods: vec![ReadinessMethodRecord {
                method_id: "12345678-1234-4123-8123-1234567890ab".to_string(),
                method_type: "Push".to_string(),
                masked_identifier: "iPhone ••••".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            }],
            coverage: vec![ReadinessCoverageCellRecord {
                rule_type: "WhenUserIsAssignedToIncident".to_string(),
                severity_id: None,
                severity_name: None,
                has_rule: true,
                is_opt_out: false,
            }],
            team_ids: vec![TEAM_1.to_string()],
            last_setup_reminder_sent_at: None,
        })
        .await?;
    // Cover any project severities seeded on PostgreSQL so USER_A is fully Ready.
    if let Some(mut prof) = oncall_store.get_user_readiness(PROJ_ID, USER_A).await? {
        if prof.coverage.iter().any(|c| !c.has_rule && !c.is_opt_out) {
            for cell in &mut prof.coverage {
                cell.has_rule = true;
            }
            oncall_store.upsert_user_readiness(prof).await?;
        }
    }
    oncall_store
        .upsert_time_log(OnCallTimeLogRecord {
            id: "12121212-1212-4121-8121-121212121212".to_string(),
            project_id: PROJ_ID.to_string(),
            user_id: USER_A.to_string(),
            on_call_duty_policy_id: Some(POL_ID.to_string()),
            starts_at: base_start,
            ends_at: Some(base_start + chrono::Duration::hours(6)),
        })
        .await?;
    oncall_store
        .upsert_override(StoredUserOverride {
            id: OV_1.to_string(),
            project_id: PROJ_ID.to_string(),
            record: UserOverrideRecord {
                override_user_id: USER_B.to_string(),
                route_alerts_to_user_id: Some(USER_C.to_string()),
                on_call_duty_policy_id: Some(POL_ID.to_string()),
                on_call_duty_policy_schedule_id: None,
                starts_at: base_start,
                ends_at: base_start + chrono::Duration::days(2),
                cover_is_no_member: false,
            },
        })
        .await?;
    oncall_store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: CAL_1.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "US Holidays".to_string(),
            calendar_url: Some("https://calendar.example.com/us.ics".to_string()),
            calendar_host: Some("calendar.example.com".to_string()),
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await?;
    dispatcher.set_holiday_refresh(
        CAL_1,
        Ok(vec![HolidayDates::new(
            Some("Juneteenth".to_string()),
            "2026-06-19",
            "2026-06-19",
        )]),
    );
    inc_store
        .upsert_monitor(MonitorSummary {
            id: MON_1.to_string(),
            project_id: PROJ_ID.to_string(),
            name: "Checkout Monitor".to_string(),
            monitor_type: "API".to_string(),
            status_page_ids: Vec::new(),
            on_call_policy_ids: vec![POL_ID.to_string()],
            default_severity_id: Some("11111111-1111-4111-8111-111111111199".to_string()),
            monitor_group_ids: Vec::new(),
            monitor_steps: Some(json!({
                "_type": "MonitorSteps",
                "value": {
                    "monitorStepsInstanceArray": [{
                        "_type": "MonitorStep",
                        "value": {
                            "id": "step-1",
                            "monitorCriteria": {
                                "_type": "MonitorCriteria",
                                "value": {
                                    "monitorCriteriaInstanceArray": [{
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": "c",
                                            "name": "Offline",
                                            "filterCondition": "Any",
                                            "filters": [],
                                            "createIncidents": true,
                                            "incidents": [{
                                                "id": "t",
                                                "title": "Checkout down",
                                                "incidentSeverityId": { "_type": "ObjectID", "value": "11111111-1111-4111-8111-111111111199" },
                                                "onCallPolicyIds": [{ "_type": "ObjectID", "value": POL_ID }],
                                            }],
                                            "alerts": []
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            })),
        })
        .await?;

    let app = ou_domain_incidents::build_router(Arc::clone(&state));

    // 1. Current on-duty escalation policies.
    let (st, val) = send_json(
        &app,
        Method::GET,
        "/on-call-duty-policy/current-on-duty-escalation-policies",
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(val["onCallDutyPolicies"][0]["policyId"], POL_ID);

    // 2. Schedule layers GET + save-layers (stale version -> 409, fresh version -> 200).
    let (st, layers_resp) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-duty-policy-schedule/{SCHED_ID}/layers"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let version = layers_resp["basedOnVersion"]
        .as_str()
        .ok_or("version")?
        .to_string();
    assert_eq!(
        version,
        ScheduleLayersSaveUtil::get_version(&ou_domain_incidents::state::schedule_layers_state_of(
            &sched
        ))
    );

    let mut stale = layers_resp.clone();
    stale["basedOnVersion"] = json!("stale-version");
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/on-call-duty-policy-schedule/{SCHED_ID}/save-layers"),
        admin,
        Some(stale),
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, saved) = send_json(
        &app,
        Method::POST,
        &format!("/on-call-duty-policy-schedule/{SCHED_ID}/save-layers"),
        admin,
        Some(layers_resp),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved["version"], json!(version));
    assert_eq!(saved["deletedLayers"], 0);

    // 3. Time log minutes-by-user.
    let (st, mins) = send_json(
        &app,
        Method::POST,
        "/on-call-duty-policy-time-log/minutes-by-user",
        admin,
        Some(json!({
            "startsAt": base_start,
            "endsAt": base_start + chrono::Duration::days(1),
            "onCallDutyPolicyId": POL_ID,
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mins["users"][0]["minutes"], 360);

    // 4. Overrides: add-access + end-now.
    let (st, acc) = send_json(
        &app,
        Method::POST,
        "/on-call-duty-policy-user-override/add-access",
        member,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acc["canAddForSelf"], true);
    assert_eq!(acc["canAddForOthers"], false);

    let (st, ended) = send_json(
        &app,
        Method::POST,
        &format!("/on-call-duty-policy-user-override/{OV_1}/end-now"),
        member,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ended["endsAt"], json!(t0));

    // 5. On-Call Page Pass-On / Acknowledge / Seen.
    let (_exec, _) = state
        .escalation_engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ_ID.to_string(),
            on_call_duty_policy_id: POL_ID.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "API 5xx".to_string(),
            is_test_page: false,
        })
        .await?;
    let (st, opts) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-page/pass-on/incident/{INC_1}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        opts["pages"][0]["preview"]["levelChoices"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );

    // Explicit jump pass-on to L3 skips L2!
    let (st, po) = send_json(
        &app,
        Method::POST,
        &format!("/on-call-page/pass-on/incident/{INC_1}"),
        admin,
        Some(json!({ "targetEscalationRuleId": RULE_3 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        po["answers"][0]["advance"]["skippedRuleIds"],
        json!([RULE_2])
    );
    assert_eq!(po["answers"][0]["advance"]["executedRuleId"], RULE_3);

    // Observer `seen` works on observer runs and NEVER acknowledges the underlying incident!
    let (_obs_exec, _) = state
        .escalation_engine
        .start_execution_with_options(
            StartExecutionRequest {
                project_id: PROJ_ID.to_string(),
                on_call_duty_policy_id: POL_ID.to_string(),
                record_kind: TriggeredRecordKind::Incident,
                record_id: INC_1.to_string(),
                trigger_title: "API 5xx (Observer)".to_string(),
                is_test_page: false,
            },
            false,
            true,
        )
        .await?;
    let (st, seen_before) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-page/seen/incident/{INC_1}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(seen_before["pages"].as_array().map(Vec::len), Some(1));
    let (st, seen_resp) = send_json(
        &app,
        Method::POST,
        &format!("/on-call-page/seen/incident/{INC_1}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(seen_resp["seen"], 1);
    assert_eq!(seen_resp["acknowledgedRecord"], false);
    let (st, seen_get) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-page/seen/incident/{INC_1}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(seen_get["seen"], true);
    assert_eq!(seen_get["pages"], json!([]));

    let (st, ack_resp) = send_json(
        &app,
        Method::POST,
        &format!("/on-call-page/acknowledge/incident/{INC_1}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_resp, json!({ "acknowledged": 0 }));

    // 6. Readiness, and a setup reminder of somebody who is ready: they get none.
    let (st, rp) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-readiness/policy/{POL_ID}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{rp}");
    assert_eq!(rp["readyCount"], 1);
    assert_eq!(rp["totalCount"], 1);
    assert_eq!(rp["isFallbackEnabled"], true);
    assert_eq!(rp["hasMore"], false);
    assert_eq!(rp["users"][0]["status"], "Ready");
    let (st, proj_rp) =
        send_json(&app, Method::GET, "/on-call-readiness/project", admin, None).await?;
    assert_eq!(st, StatusCode::OK, "{proj_rp}");
    assert_eq!(proj_rp["readyCount"], 1);
    let (st, user_rp) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-readiness/user/{USER_A}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{user_rp}");
    assert_eq!(user_rp["status"], "Ready");
    assert_eq!(user_rp["userEmail"], "alice@example.com");
    let (st, reminded) = send_json(
        &app,
        Method::POST,
        "/on-call-readiness/send-setup-reminder",
        admin,
        Some(json!({ "userIds": [USER_A] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{reminded}");
    assert_eq!(reminded["results"][0]["outcome"], "SkippedNothingMissing");

    // 7. Schedule timeline (project-wide legacy parity: ?from=&to=[&teamId=]).
    let (st, tl) = send_json(
        &app,
        Method::GET,
        "/on-call-schedule-timeline?from=2026-06-01T00:00:00Z&to=2026-06-03T00:00:00Z",
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{tl}");
    assert_eq!(tl["totalScheduleCount"], 1);
    assert_eq!(tl["schedulesTruncated"], false);
    assert_eq!(tl["schedules"][0]["scheduleId"], SCHED_ID);
    assert_eq!(tl["schedules"][0]["isCurrentUserOnRoster"], true);
    assert_eq!(tl["schedules"][0]["ownerTeamIds"], json!([TEAM_1]));
    // Day 1 is A's turn and day 2 B's. The policy-scoped override does not appear on the
    // timeline's base resolution, so both daily shifts remain intact.
    assert_eq!(
        tl["schedules"][0]["shifts"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(tl["schedules"][0]["shifts"][0]["userId"], USER_A);
    assert_eq!(tl["schedules"][0]["shifts"][0]["userName"], "Alice");
    assert_eq!(tl["schedules"][0]["shifts"][1]["userId"], USER_B);
    assert_eq!(tl["teams"][0]["teamId"], TEAM_1);
    assert_eq!(tl["teams"][0]["teamName"], "SRE");
    assert_eq!(tl["teams"][0]["isCurrentUserMember"], true);

    // 8. Test Page + Fire Drill + DTMF & Web Timeline Ack/Pass-On.
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/on-call-test-page/preview",
        admin,
        Some(json!({ "onCallDutyPolicyId": POL_ID, "recordKind": "Incident", "severityId": severity })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, tp) = send_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-person",
        admin,
        Some(json!({ "userId": USER_A, "recordKind": "Incident", "severityId": severity })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let tp_item_id = tp["userOnCallLogTimelineId"].as_str().ok_or("tid")?;
    let tp_exec_id = tp["executionLogId"].as_str().ok_or("eid")?;

    let (st, _) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-test-page/acknowledge/{tp_item_id}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/on-call-test-page/acknowledge/{tp_item_id}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, res_val) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-test-page/result/{tp_exec_id}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res_val["executionLogId"], tp_exec_id);
    assert_eq!(res_val["status"], "Acknowledged");

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/on-call-test-page/page-policy",
        admin,
        Some(json!({ "onCallDutyPolicyId": POL_ID, "recordKind": "Incident", "severityId": severity })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_json(
        &app,
        Method::POST,
        "/on-call-test-page/fire-drill/preview",
        admin,
        Some(json!({ "monitorId": MON_1, "eventKey": "c:Incident:t:0", "onCallDutyPolicyIds": [POL_ID] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // Clear the 5-minute per-policy rate limit before testing fire-drill/start on the same policy.
    let fresh_cache = Arc::new(LocalCacheBackend::new(64));
    state.set_cache(
        Arc::clone(&fresh_cache) as Arc<dyn CacheBackend>,
        fresh_cache,
    );
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/on-call-test-page/fire-drill/start",
        admin,
        Some(json!({ "monitorId": MON_1, "eventKey": "c:Incident:t:0", "onCallDutyPolicyIds": [POL_ID] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, last_fd) = send_json(
        &app,
        Method::GET,
        &format!("/on-call-test-page/fire-drill/last/{MON_1}"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(last_fd["fireDrill"]["monitorId"], MON_1);

    // A key press without a call token, and a link press without the page's token, change
    // nothing; the pages they open draw no button.
    let (st, dtmf) = send_json(
        &app,
        Method::POST,
        &format!("/user-notification-log-timeline/call/gather-input/{tp_item_id}"),
        None,
        Some(json!({ "Digits": "1" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(dtmf["message"], "Invalid token");
    for page in ["acknowledge-page", "pass-on-page"] {
        let (st, html) = send_json(
            &app,
            Method::GET,
            &format!("/user-notification-log-timeline/{page}/{tp_item_id}"),
            None,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert!(html.as_str().is_some_and(|s| !s.contains("<form")));
    }
    for press in ["acknowledge", "pass-on"] {
        let (st, _) = send_json(
            &app,
            Method::POST,
            &format!("/user-notification-log-timeline/{press}/{tp_item_id}"),
            None,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "{press}");
    }

    // 9. Paging ladder apply-default & apply (rejects API key!).
    members.add(PROJ_ID, USER_A).await?;
    state
        .oncall_store
        .set_default_paging_ladder(
            PROJ_ID,
            vec![PagingLadderStep {
                start_after_minutes: 0,
                method_type: "Push".to_string(),
                method_id: None,
            }],
        )
        .await?;
    let (st, ladder) = send_json(
        &app,
        Method::POST,
        "/paging-ladder/apply-default",
        admin,
        Some(json!({ "userIds": [USER_A] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ladder}");
    assert_eq!(ladder["results"][0]["userId"], USER_A);
    assert_eq!(ladder["results"][0]["outcome"], "Applied");
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/paging-ladder/apply",
        apikey,
        Some(json!({ "steps": [PagingLadderStep { start_after_minutes: 0, method_type: "SMS".to_string(), method_id: None }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = send_json(
        &app,
        Method::POST,
        "/paging-ladder/apply",
        admin,
        Some(json!({ "steps": [PagingLadderStep { start_after_minutes: 0, method_type: "SMS".to_string(), method_id: None }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 10. Holiday calendar read-now + 30s cooldown (429).
    let (st, cal_resp) = send_json(
        &app,
        Method::POST,
        &format!("/holiday-calendar/{CAL_1}/read-now"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cal_resp["lastReadError"], Value::Null);
    let (st, _) = send_json(
        &app,
        Method::POST,
        &format!("/holiday-calendar/{CAL_1}/read-now"),
        admin,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    Ok(())
}

ou_domain_incidents::twin_tests!(
    escalation_engine_cas_skips_off_hours_merged_pages_and_observer_seen,
    wave4_http_routes_and_mobile_contract_end_to_end,
);
