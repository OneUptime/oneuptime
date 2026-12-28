//! Comprehensive unit & HTTP integration tests for Phase 5.9:
//! - RFC 5545 `.ics` Calendar Feeds (75-octet UTF-8 folding, §3.3.11 TEXT escaping,
//!   wire invariants, 30d rotation grace, kill switch 503, render cap 4 + Warning 110,
//!   MAX_EVENTS = 5000 auto-shrink, constant fallback, session management)
//! - `ShortLinkAPI` (`"status"`, 8-char `shortId`, redirect, 3-day billing TTL)
//! - `ToolImportAPI`'s refusals made before anything is kept, and its file
//!   upload (the runs themselves are tested against PostgreSQL in `ou-app`)
//! - `StatusAPI` & `VersionAPI` (dual mount `/<appName>` & `/`, 5s cache for success &
//!   failure, single-flight dedup, 3500ms `/status/ready` timeout, ClickHouse omitted from
//!   readiness, process-only `/status/live`, graceful shutdown).
use crate::common;
use crate::common::{
    api_key_headers, bearer, labelled_member_headers, member_headers, outsider_headers, send,
    send_json, user_headers, TestResult,
};
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse as _;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_domain_platform::calendar_feed_urls::{
    encode_uri_component, GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX, HOST_WARNING,
    MAINTENANCE_PROTOCOL_WARNING, ON_CALL_PROTOCOL_WARNING,
};
use ou_domain_platform::ical_shortlink_import_ops::{
    hash_calendar_feed_token, ics_escape_text, ics_fold_line, ics_unfold,
    is_valid_calendar_token_shape, mint_calendar_feed_token, new_short_link_record,
    serialize_icalendar, validate_iso_duration, ICalendarEvent, ICalendarMeta, CALENDAR_MAX_EVENTS,
    ICALENDAR_MAX_LINE_OCTETS, MAX_ON_CALL_FUTURE_DAYS, MAX_ON_CALL_PAST_DAYS,
    STALE_WARNING_HEADER,
};
use ou_domain_platform::maintenance_calendar::{
    TeamMaintenanceCalendarData, TeamMaintenanceCalendarEvent, MAINTENANCE_CALENDAR_MAX_EVENTS,
    MAINTENANCE_CALENDAR_TRUNCATED_NOTE, TEAM_CALENDAR_REPLACED_REASON,
    TEAM_CALENDAR_TURNED_OFF_REASON,
};
use ou_domain_platform::oncall_calendar_feed::my_shifts_window;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    CalendarFeedKind, InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider,
    InMemoryPlatformStore, PlatformConfig, PlatformDomainState, ScheduledMaintenanceRecord,
};
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::PlatformError;
use ou_runtime::app_metrics::notification::{
    ON_CALL_CALENDAR_RENDER_DURATION, ON_CALL_CALENDAR_RENDER_EVENTS,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

/// The attribute an on-call feed's render is recorded by (`ON_CALL_CALENDAR_FEED_KIND_ATTRIBUTE`).
const FEED_KIND: &str = "oneuptime.oncall_calendar.feed_kind";

fn dt(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> TestResult<DateTime<Utc>> {
    Utc.with_ymd_and_hms(y, m, d, hh, mm, ss)
        .single()
        .ok_or_else(|| "invalid date".into())
}

#[test]
fn icalendar_rfc5545_folding_utf8_boundaries_escaping_and_wire_invariants() -> TestResult {
    // §3.3.11 TEXT escaping
    let escaped = ics_escape_text("Back\\slash; semi, comma\nNewline\r\x07Tab\tEnd");
    assert_eq!(escaped, "Back\\\\slash\\; semi\\, comma\\nNewlineTab\tEnd");

    // 75-octet UTF-8 boundary folding with 3-byte Japanese & 4-byte emoji characters!
    let long_utf8 = format!("SUMMARY:{}", "オンコール🚨シフト".repeat(12));
    let folded = ics_fold_line(&long_utf8);
    assert!(folded.contains("\r\n "));
    for phys_line in folded.split("\r\n") {
        assert!(
            phys_line.len() <= ICALENDAR_MAX_LINE_OCTETS,
            "physical line exceeded 75 octets: {} bytes",
            phys_line.len()
        );
    }
    assert_eq!(ics_unfold(&folded), long_utf8);

    // Duration validation
    assert_eq!(validate_iso_duration("pt1h")?, "PT1H");
    assert_eq!(validate_iso_duration("P1W")?, "P1W");
    assert_eq!(validate_iso_duration("P1DT2H30M15S")?, "P1DT2H30M15S");
    for bad in ["", "P", "PT", "1H", "PX", "PT1S2H", "PT10"] {
        assert!(
            validate_iso_duration(bad).is_err(),
            "expected invalid: {bad}"
        );
    }

    // Wire format verification: VERSION:2.0, CALSCALE:GREGORIAN, CRLF, both REFRESH-INTERVAL &
    // X-PUBLISHED-TTL, UTC Z timestamps, NO METHOD/VTIMEZONE/TZID/VALARM/RRULE/CLASS/ORGANIZER/ATTENDEE!
    let stamp = dt(2026, 3, 1, 0, 0, 0)?;
    let meta = ICalendarMeta {
        product_id: "-//OneUptime//On-Call Calendar Feed//EN".to_string(),
        name: Some("Primary On-Call".to_string()),
        display_name: None,
        description: Some("Team shifts".to_string()),
        timezone: Some("UTC".to_string()),
        refresh_interval: Some("PT1H".to_string()),
        last_modified: Some(stamp),
    };
    let ev = ICalendarEvent {
        uid: "shift-1@oneuptime".to_string(),
        dt_stamp: stamp,
        start: dt(2026, 3, 1, 9, 0, 0)?,
        end: dt(2026, 3, 1, 17, 0, 0)?,
        summary: "On-Call: Alice, Bob; Primary".to_string(),
        description: Some("Line 1\nLine 2".to_string()),
        location: Some("Remote".to_string()),
        url: Some("https://oneuptime.com/shifts/1".to_string()),
        last_modified: Some(stamp),
        sequence: Some(1),
        status: Some("CONFIRMED"),
        transparency: Some("TRANSPARENT"),
        categories: vec!["On-Call".to_string(), "Primary".to_string()],
    };
    let body = serialize_icalendar(&meta, std::slice::from_ref(&ev))?;
    assert!(body.ends_with("\r\n"));
    assert!(body.contains("VERSION:2.0\r\n"));
    assert!(body.contains("CALSCALE:GREGORIAN\r\n"));
    assert!(body.contains("REFRESH-INTERVAL;VALUE=DURATION:PT1H\r\n"));
    assert!(body.contains("X-PUBLISHED-TTL:PT1H\r\n"));
    assert!(body.contains("DTSTART:20260301T090000Z\r\n"));
    assert!(body.contains("DTEND:20260301T170000Z\r\n"));
    assert!(body.contains("DTSTAMP:20260301T000000Z\r\n"));
    for forbidden in [
        "METHOD:",
        "BEGIN:VTIMEZONE",
        "TZID=",
        "BEGIN:VALARM",
        "RRULE:",
        "CLASS:",
        "ORGANIZER:",
        "ATTENDEE:",
    ] {
        assert!(
            !body.contains(forbidden),
            "forbidden RFC 5545 token found: {forbidden}"
        );
    }
    // Determinism: identical input -> byte-identical output
    assert_eq!(body, serialize_icalendar(&meta, std::slice::from_ref(&ev))?);

    // Invalid event validations (empty UID, end <= start)
    let mut bad_uid = ev.clone();
    bad_uid.uid = "   ".to_string();
    assert!(serialize_icalendar(&meta, &[bad_uid]).is_err());

    let mut bad_end = ev;
    bad_end.end = bad_end.start;
    assert!(serialize_icalendar(&meta, &[bad_end]).is_err());

    // Token minting & shape
    let tok = mint_calendar_feed_token();
    assert_eq!(tok.len(), 43);
    assert!(is_valid_calendar_token_shape(&tok));
    assert!(!is_valid_calendar_token_shape("too-short"));
    assert!(!is_valid_calendar_token_shape(&"!".repeat(43)));
    Ok(())
}

#[tokio::test]
async fn calendar_feeds_rotation_30d_grace_kill_switch_concurrency_stale_warning_and_max_events(
) -> TestResult {
    let (state, store) = common::platform();
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    state.config.set_now(Some(now));

    let project_id = Uuid::new_v4().to_string();
    let user_id = "user-alice";
    let schedule = Uuid::new_v4();
    let schedule_id = schedule.to_string();

    store.seed_calendar_schedule(
        &project_id,
        common::schedule_segments(
            &project_id,
            schedule,
            "Primary",
            &[(
                user_id,
                "Alice",
                now + Duration::hours(2),
                now + Duration::hours(10),
            )],
            now,
        ),
    );

    store.seed_scheduled_maintenance(ScheduledMaintenanceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        title: "Core DB Upgrade".to_string(),
        description: "Zero downtime".to_string(),
        starts_at: now + Duration::days(1),
        ends_at: now + Duration::days(1) + Duration::hours(2),
        current_state_name: "Scheduled".to_string(),
        status_page_ids: vec![],
        updated_at: now,
        ..ScheduledMaintenanceRecord::default()
    });

    let router = common::router(Arc::clone(&state));
    let auth = user_headers(user_id, &project_id);

    // 1. Rotate/mint personal feed, schedule feed, project feed, maintenance project feed
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/on-call-calendar/feed/current",
            &auth,
            None
        )
        .await?
        .json()?["exists"],
        false
    );
    let rot1 = send_json(
        &router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(rot1.status, StatusCode::OK);
    let url1 = rot1.json()?["urls"]["https"]
        .as_str()
        .ok_or("missing feed url")?
        .to_string();
    let tok1 = url1
        .split("/on-call-calendar/user/")
        .nth(1)
        .and_then(|s| s.strip_suffix("/shifts.ics"))
        .ok_or("failed to parse token from url")?
        .to_string();
    assert_eq!(tok1.len(), 43);

    // 2. Fetch public .ics feed: exact headers (NO Pragma!), 304 ETag, HEAD, OPTIONS, POST->405
    let ics1 = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics?schedule={schedule_id}"),
        &[("user-agent", "Google-Calendar-Importer")],
        None,
    )
    .await?;
    assert_eq!(ics1.status, StatusCode::OK);
    assert_eq!(
        ics1.header("content-type"),
        Some("text/calendar; charset=utf-8")
    );
    assert_eq!(ics1.header("cache-control"), Some("private, max-age=300"));
    assert_eq!(ics1.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(ics1.header("x-robots-tag"), Some("noindex"));
    assert!(
        ics1.header("pragma").is_none(),
        "Pragma header must be absent"
    );
    assert!(ics1.header("last-modified").is_some());
    let etag1 = ics1.header("etag").ok_or("etag missing")?.to_string();
    assert!(etag1.starts_with('"') && etag1.ends_with('"'));
    let ics1_body = ics1.text()?;
    assert!(
        ics1_body.contains("SUMMARY:On-call · Primary\r\n"),
        "{ics1_body}"
    );
    assert!(
        ics1_body.contains("X-WR-CALNAME:OneUptime On-Call · Primary\r\n"),
        "{ics1_body}"
    );

    let inm = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics?schedule={schedule_id}"),
        &[("if-none-match", &etag1)],
        None,
    )
    .await?;
    assert_eq!(inm.status, StatusCode::NOT_MODIFIED);

    assert_eq!(
        send(
            &router,
            Method::HEAD,
            &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::OPTIONS,
            &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::METHOD_NOT_ALLOWED
    );

    // 3. Constant fallback route (truncated URL never logs token; 404/405/OPTIONS)
    let fb404 = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(fb404.status, StatusCode::NOT_FOUND);
    assert!(!fb404.text()?.contains(&tok1));
    assert_eq!(
        send(
            &router,
            Method::OPTIONS,
            "/api/on-call-calendar/user/x",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::DELETE,
            "/api/on-call-calendar/user/x",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::METHOD_NOT_ALLOWED
    );

    // Malformed token -> 404
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/on-call-calendar/user/short/shifts.ics",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );

    // 4. Stale-while-error fallback adds `Warning: 110 - "Response is Stale"` when cached!
    let (mut feed_row, _) = state
        .store
        .find_calendar_feed_by_token_hash(
            CalendarFeedKind::OnCallUser,
            &hash_calendar_feed_token(&tok1),
        )
        .await?
        .ok_or("feed row missing")?;
    feed_row.simulate_render_error = true;
    state.store.upsert_calendar_feed(feed_row.clone()).await?;

    // The next UTC day, the body kept for today is not read; the last good one is.
    state.config.set_now(Some(now + Duration::days(1)));
    let stale = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(stale.status, StatusCode::OK);
    assert_eq!(stale.header("warning"), Some(STALE_WARNING_HEADER));

    // Clear body cache with render error -> 503 + Retry-After!
    state.calendar_feed_cache.clear_in_process_state();
    let err_503 = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(err_503.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(err_503.header("retry-after").is_some());
    state.config.set_now(Some(now));

    feed_row.simulate_render_error = false;
    state.store.upsert_calendar_feed(feed_row.clone()).await?;

    // 5. Kill switch -> 503 + Retry-After
    state
        .config
        .disable_on_call_calendar_feed
        .store(true, Ordering::SeqCst);
    let killed = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(killed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(killed.header("retry-after").is_some());
    state
        .config
        .disable_on_call_calendar_feed
        .store(false, Ordering::SeqCst);

    // 6. Render concurrency cap = 4: occupy all 4 permits -> 5th request gets 503 (or Warning 110 if cached)
    let _p1 = state.calendar_render_semaphore.try_acquire()?;
    let _p2 = state.calendar_render_semaphore.try_acquire()?;
    let _p3 = state.calendar_render_semaphore.try_acquire()?;
    let _p4 = state.calendar_render_semaphore.try_acquire()?;
    let capped = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(capped.status, StatusCode::SERVICE_UNAVAILABLE);
    drop((_p1, _p2, _p3, _p4));

    // 7. Rotate again -> tok1 enters 30-day grace returning 200 EMPTY VCALENDAR; after 30 days -> 404!
    let rot2 = send_json(
        &router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(rot2.status, StatusCode::OK);
    let grace_200 = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(grace_200.status, StatusCode::OK);
    let grace_body = grace_200.text()?;
    assert!(!grace_body.contains("BEGIN:VEVENT"));
    assert!(ics_unfold(&grace_body).contains("This calendar link was regenerated in OneUptime."));

    state.config.set_now(Some(now + Duration::days(31)));
    let after_grace = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(after_grace.status, StatusCode::NOT_FOUND);
    state.config.set_now(Some(now));

    // 8. Restricted reader on project feeds -> 200 { refusedReason } on /current, 400 on /publish & /rotate!
    // Their permissions reach only records with a label.
    let restricted = labelled_member_headers("restricted-reader", &project_id, "ProjectMember");
    let ref_oncall = send(
        &router,
        Method::GET,
        "/api/on-call-calendar/project-feed/current",
        &restricted,
        None,
    )
    .await?;
    assert_eq!(ref_oncall.status, StatusCode::OK);
    assert!(ref_oncall.json()?["refusedReason"].as_str().is_some());
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/project-feed/publish",
            &restricted,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    let ref_maint = send(
        &router,
        Method::GET,
        "/api/scheduled-maintenance-calendar/project-feed/current",
        &restricted,
        None,
    )
    .await?;
    assert_eq!(ref_maint.status, StatusCode::OK);
    assert!(ref_maint.json()?["refusedReason"].as_str().is_some());
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-calendar/project-feed/rotate",
            &restricted,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Full reader publishes schedule, on-call project, and maintenance project feeds + /my-shifts
    let sched_pub = send_json(
        &router,
        Method::POST,
        &format!("/api/on-call-calendar/schedule-feed/{schedule_id}/publish"),
        &auth,
        &json!({}),
    )
    .await?;
    assert_eq!(sched_pub.status, StatusCode::OK);
    let sched_tok = sched_pub.json()?["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/on-call-calendar/schedule/").nth(1))
        .and_then(|s| s.strip_suffix("/schedule.ics"))
        .ok_or("missing schedule token")?
        .to_string();
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/on-call-calendar/schedule/{sched_tok}/schedule.ics"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    let proj_pub = send_json(
        &router,
        Method::POST,
        "/api/on-call-calendar/project-feed/publish",
        &auth,
        &json!({}),
    )
    .await?;
    let proj_tok = proj_pub.json()?["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/on-call-calendar/project/").nth(1))
        .and_then(|s| s.strip_suffix("/project.ics"))
        .ok_or("missing project token")?
        .to_string();
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/on-call-calendar/project/{proj_tok}/project.ics"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    let maint_pub = send_json(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/publish",
        &auth,
        &json!({}),
    )
    .await?;
    let maint_tok = maint_pub.json()?["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/scheduled-maintenance-calendar/project/").nth(1))
        .and_then(|s| s.strip_suffix("/maintenance.ics"))
        .ok_or("missing maintenance token")?
        .to_string();
    let maint_ics = send(
        &router,
        Method::GET,
        &format!("/api/scheduled-maintenance-calendar/project/{maint_tok}/maintenance.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(maint_ics.status, StatusCode::OK);
    assert!(maint_ics.text()?.contains("SUMMARY:Core DB Upgrade"));

    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/on-call-calendar/my-shifts",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    // 9. MAX_EVENTS = 5000 auto-shrinks futureDays and caps output <= 5000 VEVENTs!
    let many_shifts: Vec<(&str, &str, DateTime<Utc>, DateTime<Utc>)> = (0..5200)
        .map(|i| {
            (
                user_id,
                "Alice",
                now + Duration::minutes(i * 15),
                now + Duration::minutes(i * 15 + 10),
            )
        })
        .collect();
    store.seed_calendar_schedule(
        &project_id,
        common::schedule_segments(&project_id, schedule, "HighFreq", &many_shifts, now),
    );
    // Five minutes on: the project feed's kept body has run out, and its fetch is written
    // down again (`shouldRecordFetch`).
    state.config.set_now(Some(now + Duration::minutes(5)));
    state.calendar_feed_cache.clear_in_process_state();
    let shrunk = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/project/{proj_tok}/project.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(shrunk.status, StatusCode::OK);
    let vevent_count = shrunk.text()?.matches("BEGIN:VEVENT").count();
    assert!(vevent_count <= CALENDAR_MAX_EVENTS && vevent_count > 0);
    let proj_status = send(
        &router,
        Method::GET,
        "/api/on-call-calendar/project-feed/current",
        &auth,
        None,
    )
    .await?
    .json()?;
    assert_eq!(proj_status["lastRenderTruncated"], true);

    Ok(())
}

#[tokio::test]
async fn shortlink_status_redirect_and_3_day_billing_ttl() -> TestResult {
    let (state, store) = common::platform();
    let now = dt(2026, 3, 10, 0, 0, 0)?;
    state.config.set_now(Some(now));

    let link = new_short_link_record("https://oneuptime.com/dashboard/incidents/1", now);
    assert_eq!(link.short_id.len(), 8);
    let sid = link.short_id.clone();
    store.seed_short_link(link);

    let router = common::router(Arc::clone(&state));

    // "status" health check -> 200 { status: "ok" }
    let status = send(
        &router,
        Method::GET,
        "/api/short-link/redirect-to-shortlink/status",
        &[],
        None,
    )
    .await?;
    assert_eq!(status.status, StatusCode::OK);
    assert_eq!(status.json()?["status"], "ok");

    // Valid shortId -> 302 redirect
    let redir = send(
        &router,
        Method::GET,
        &format!("/api/short-link/redirect-to-shortlink/{sid}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(redir.status, StatusCode::FOUND);
    assert_eq!(
        redir.header("location"),
        Some("https://oneuptime.com/dashboard/incidents/1")
    );

    // Missing shortId -> 400 exact message
    let missing = send(
        &router,
        Method::GET,
        "/api/short-link/redirect-to-shortlink/noSuchId",
        &[],
        None,
    )
    .await?;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    assert_eq!(missing.json()?["message"], "This URL is invalid or expired");

    // Expired after 3-day billing TTL -> hard-deleted & returns 400!
    state
        .config
        .set_now(Some(now + Duration::days(3) + Duration::seconds(1)));
    let expired = send(
        &router,
        Method::GET,
        &format!("/api/short-link/redirect-to-shortlink/{sid}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(expired.status, StatusCode::BAD_REQUEST);
    assert!(state.store.find_short_link(&sid).await?.is_none());

    Ok(())
}

#[tokio::test]
async fn status_api_and_version_api_dual_mount_5s_cache_single_flight_3500ms_timeout_and_live_isolation(
) -> TestResult {
    let probe = Arc::new(InMemoryHealthProbe::default());
    let cfg = PlatformConfig {
        app_name: "custom-svc".to_string(),
        app_version: "18.7.0".to_string(),
        git_sha: "abc1234".to_string(),
        ready_check_timeout_ms: 80, // short ceiling in test to assert exact timeout behavior cleanly
        health_check_cache_ttl_ms: 5000,
        ..PlatformConfig::default()
    };

    let now = dt(2026, 3, 10, 12, 0, 0)?;
    cfg.set_now(Some(now));

    let state = Arc::new(PlatformDomainState::with_components(
        cfg,
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::clone(&probe) as Arc<dyn ou_domain_platform::state::HealthProbe>,
    ));

    let router = common::router(Arc::clone(&state));

    // 1. Mounted on BOTH /<appName> AND /
    for prefix in ["", "/custom-svc"] {
        let ver = send(
            &router,
            Method::GET,
            &format!("{prefix}/version"),
            &[],
            None,
        )
        .await?;
        assert_eq!(ver.status, StatusCode::OK);
        assert_eq!(
            ver.json()?,
            json!({ "version": "18.7.0", "commit": "abc1234" })
        );

        let app = send(
            &router,
            Method::GET,
            &format!("{prefix}/app-name"),
            &[],
            None,
        )
        .await?;
        assert_eq!(app.status, StatusCode::OK);
        assert_eq!(app.json()?, json!({ "app": "custom-svc" }));

        let st = send(&router, Method::GET, &format!("{prefix}/status"), &[], None).await?;
        assert_eq!(st.status, StatusCode::OK);
        assert_eq!(st.json()?["status"], "ok");
    }

    // 2. Single-flight deduplication: 8 concurrent /status/ready calls run probe ONCE!
    *probe.ready_delay_ms.write() = 25;
    let futs = (0..8).map(|_| {
        let r = router.clone();
        async move { send(&r, Method::GET, "/status/ready", &[], None).await }
    });
    let responses = futures_util_join_all(futs).await?;
    for r in responses {
        assert_eq!(r.status, StatusCode::OK);
    }
    assert_eq!(
        probe.calls("ready"),
        1,
        "single-flight must deduplicate concurrent probes"
    );

    // 3. 5-second TTL cache: subsequent request within 5s hits cache (still 1 call)!
    state.config.set_now(Some(now + Duration::seconds(4)));
    assert_eq!(
        send(&router, Method::GET, "/custom-svc/status/ready", &[], None)
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(probe.calls("ready"), 1);

    // 4. After 5s TTL expires: ClickHouse fails, yet /status/ready STILL SUCCEEDS (omits ClickHouse!),
    //    while /status/analytics-database FAILS and caches that failure!
    *probe.ready_delay_ms.write() = 0;
    *probe.clickhouse_error.write() = Some("ClickHouse offline".to_string());
    state.config.set_now(Some(now + Duration::seconds(6)));
    assert_eq!(
        send(&router, Method::GET, "/status/ready", &[], None)
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(probe.calls("ready"), 2);

    assert_eq!(
        send(
            &router,
            Method::GET,
            "/status/analytics-database",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(probe.calls("analytics-database"), 1);
    // Failure is ALSO cached for 5s!
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/status/analytics-database",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(probe.calls("analytics-database"), 1);

    // Database & global-cache probes
    assert_eq!(
        send(&router, Method::GET, "/status/database", &[], None)
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, Method::GET, "/status/global-cache", &[], None)
            .await?
            .status,
        StatusCode::OK
    );

    // 5. Timeout ceiling on /status/ready -> returns 503 and caches failure for 5s!
    *probe.ready_delay_ms.write() = 200;
    state.config.set_now(Some(now + Duration::seconds(15)));
    let timed_out = send(&router, Method::GET, "/status/ready", &[], None).await?;
    assert_eq!(timed_out.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(timed_out.json()?["message"], "Readiness check timed out.");
    let calls_after_timeout = probe.calls("ready");
    let cached_timeout = send(&router, Method::GET, "/status/ready", &[], None).await?;
    assert_eq!(cached_timeout.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(probe.calls("ready"), calls_after_timeout);

    // 6. /status/live checks process liveness ONLY (succeeds even when Postgres & Valkey are down!)
    *probe.postgres_error.write() = Some("PG down".to_string());
    *probe.valkey_error.write() = Some("Valkey down".to_string());
    assert_eq!(
        send(&router, Method::GET, "/status/live", &[], None)
            .await?
            .status,
        StatusCode::OK
    );
    *state.config.process_liveness_error.write() = Some("worker loop wedged".to_string());
    assert_eq!(
        send(&router, Method::GET, "/status/live", &[], None)
            .await?
            .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // 7. Graceful shutdown immediately fails /status/ready with 503 bypassing cache!
    state.begin_graceful_shutdown().await;
    let shutting = send(&router, Method::GET, "/status/ready", &[], None).await?;
    assert_eq!(shutting.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(shutting.json()?["message"], "Server is shutting down.");

    Ok(())
}

async fn futures_util_join_all<I, F>(iter: I) -> TestResult<Vec<common::HttpResponse>>
where
    I: IntoIterator<Item = F>,
    F: std::future::Future<Output = TestResult<common::HttpResponse>> + Send + 'static,
{
    let mut handles = Vec::new();
    for fut in iter {
        handles.push(tokio::spawn(fut));
    }
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        out.push(h.await??);
    }
    Ok(out)
}

#[tokio::test]
async fn calendar_shortlink_tool_import_and_status_edge_branches() -> TestResult {
    // 1. iCalendar unfold tab continuation + duration invalid forms
    assert_eq!(ics_unfold("SUMMARY:abc\r\n\tdef\r\n"), "SUMMARY:abcdef\r\n");
    for bad in ["P1X", "PXD", "P1DT10X", "P1DT1H2H", "P1DW", "P0W1D"] {
        assert!(
            validate_iso_duration(bad).is_err(),
            "expected invalid duration {bad}"
        );
    }

    // 2. Calendar empty-VCALENDAR 200 cases: disabled, below plan, removed member + encryption key rotation needsRegeneration
    let probe = Arc::new(InMemoryHealthProbe::default());
    let state = Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(), // app_name = "api"
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::clone(&probe) as Arc<dyn ou_domain_platform::state::HealthProbe>,
    ));
    let project_id = Uuid::new_v4().to_string();
    let user_id = "u-alice";
    let sched_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let auth = user_headers(user_id, &project_id);

    // Default app_name="api" mounts /api/version and /version
    assert_eq!(
        send(&router, Method::GET, "/api/version", &[], None)
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, Method::GET, "/version", &[], None)
            .await?
            .status,
        StatusCode::OK
    );

    // Mint personal feed then test disabled, below plan, removed member, and simulate_render_delay_ms
    let rot = send_json(
        &router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        &json!({}),
    )
    .await?;
    let tok = rot.json()?["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/on-call-calendar/user/").nth(1))
        .and_then(|s| s.strip_suffix("/shifts.ics"))
        .ok_or("missing tok")?
        .to_string();

    let (mut row, _) = state
        .store
        .find_calendar_feed_by_token_hash(
            CalendarFeedKind::OnCallUser,
            &hash_calendar_feed_token(&tok),
        )
        .await?
        .ok_or("row missing")?;

    row.is_enabled = false;
    state.store.upsert_calendar_feed(row.clone()).await?;
    let dis = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(dis.status, StatusCode::OK);
    assert!(ics_unfold(&dis.text()?).contains("This calendar feed is turned off in OneUptime."));

    row.is_enabled = true;
    row.plan_enabled = false;
    state.store.upsert_calendar_feed(row.clone()).await?;
    let no_plan = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(no_plan.status, StatusCode::OK);
    assert!(ics_unfold(&no_plan.text()?).contains("Calendar feeds need the Growth plan or higher."));

    row.plan_enabled = true;
    row.owner_is_project_member = false;
    state.store.upsert_calendar_feed(row.clone()).await?;
    let removed = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(removed.status, StatusCode::OK);
    assert!(ics_unfold(&removed.text()?)
        .contains("You are no longer a member of the project this calendar link belongs to"));

    // Restore active + exercise simulate_render_delay_ms + schedule/project/maintenance fallbacks & current/rotate
    row.owner_is_project_member = true;
    row.simulate_render_delay_ms = 5;
    state.store.upsert_calendar_feed(row).await?;
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/on-call-calendar/user/{tok}/shifts.ics"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/on-call-calendar/schedule/bad",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/on-call-calendar/project/bad",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/scheduled-maintenance-calendar/project/bad",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/on-call-calendar/schedule-feed/{sched_id}/current"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{sched_id}/rotate"),
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{sched_id}/publish"),
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{sched_id}/rotate"),
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/project-feed/rotate",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/project-feed/publish",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/project-feed/rotate",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/scheduled-maintenance-calendar/project-feed/current",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-calendar/project-feed/rotate",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-calendar/project-feed/publish",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-calendar/project-feed/rotate",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::OK
    );

    // 4. StatusAPI error paths for database, global-cache, live probe
    *probe.postgres_error.write() = Some("pg failed".to_string());
    *probe.valkey_error.write() = Some("valkey failed".to_string());
    *probe.live_error.write() = Some("live check err".to_string());
    assert_eq!(
        send(&router, Method::GET, "/status/database", &[], None)
            .await?
            .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(&router, Method::GET, "/status/global-cache", &[], None)
            .await?
            .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(&router, Method::GET, "/status/live", &[], None)
            .await?
            .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(&router, Method::GET, "/status/ready", &[], None)
            .await?
            .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    Ok(())
}

#[tokio::test]
async fn lib_principal_extraction_conflict_error_and_calendar_secret_rotation() -> TestResult {
    // PlatformError::Conflict -> HTTP 409
    let conflict_resp =
        PlatformError::Conflict("concurrent modification".to_string()).into_response();
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);

    // Calendar feed: rotating ENCRYPTION_SECRET breaks /current (needsRegeneration=true)
    // while public .ics feed STILL works because lookup uses unkeyed SHA-256 tokenHash!
    let store = Arc::new(InMemoryPlatformStore::new());
    let state1 = Arc::new(PlatformDomainState::with_components(
        PlatformConfig {
            encryption_secret: "secret-v1".to_string(),
            ..PlatformConfig::default()
        },
        Arc::clone(&store) as Arc<dyn ou_domain_platform::state::PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let project_id = Uuid::new_v4().to_string();
    let auth = user_headers("u-rot", &project_id);
    let r1 = common::router(state1);
    let minted = send_json(
        &r1,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        &json!({}),
    )
    .await?;
    let tok = minted.json()?["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/on-call-calendar/user/").nth(1))
        .and_then(|s| s.strip_suffix("/shifts.ics"))
        .ok_or("tok missing")?
        .to_string();

    // New server instance with rotated ENCRYPTION_SECRET
    let state2 = Arc::new(PlatformDomainState::with_components(
        PlatformConfig {
            encryption_secret: "secret-v2-rotated".to_string(),
            ..PlatformConfig::default()
        },
        Arc::clone(&store) as Arc<dyn ou_domain_platform::state::PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let r2 = common::router(state2);

    // /current flags needsRegeneration=true and urls=null
    let cur = send(
        &r2,
        Method::GET,
        "/api/on-call-calendar/feed/current",
        &auth,
        None,
    )
    .await?
    .json()?;
    assert_eq!(cur["needsRegeneration"], true);
    assert!(cur["urls"].is_null());

    // Public .ics feed STILL returns 200 via unkeyed SHA-256 tokenHash!
    let pub_ok = send(
        &r2,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok}/shifts.ics"),
        &[],
        None,
    )
    .await?;
    assert_eq!(pub_ok.status, StatusCode::OK);

    // ShortLink with empty target URL -> 400
    let mut bad_sl = new_short_link_record("", Utc::now());
    bad_sl.short_id = "emptyLnk".to_string();
    store.seed_short_link(bad_sl);
    assert_eq!(
        send(
            &r2,
            Method::GET,
            "/api/short-link/redirect-to-shortlink/emptyLnk",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    Ok(())
}

async fn error_parts(
    error: PlatformError,
) -> TestResult<(
    StatusCode,
    Option<String>,
    Option<String>,
    serde_json::Value,
)> {
    let resp = error.into_response();
    let status = resp.status();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let allow = resp
        .headers()
        .get("allow")
        .and_then(|v| v.to_str().ok())
        .map(ToString::to_string);
    let bytes = http_body_util::BodyExt::collect(resp.into_body())
        .await?
        .to_bytes();
    Ok((status, retry_after, allow, serde_json::from_slice(&bytes)?))
}

/// Every PlatformError answers as Response.sendErrorResponse does: the
/// exception's status, `{"message": ...}`, and Retry-After where it has one.
#[tokio::test]
async fn every_platform_error_answers_with_its_status_and_message() -> TestResult {
    let plain = [
        (
            PlatformError::BadData("bad".into()),
            StatusCode::BAD_REQUEST,
        ),
        (
            PlatformError::NotAuthenticated("who".into()),
            StatusCode::UNAUTHORIZED,
        ),
        (PlatformError::Forbidden("no".into()), StatusCode::FORBIDDEN),
        (
            PlatformError::NotFound("gone".into()),
            StatusCode::NOT_FOUND,
        ),
        (PlatformError::Conflict("race".into()), StatusCode::CONFLICT),
        (
            PlatformError::NotAuthorized("not yours".into()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            PlatformError::Refused {
                code: ExceptionCode::ServerException,
                message: "The calendar could not be read. Try again in a moment.".into(),
            },
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ];
    for (error, expected) in plain {
        let message = error.to_string();
        let (status, retry_after, _, body) = error_parts(error).await?;
        assert_eq!(status, expected);
        assert_eq!(retry_after, None);
        assert_eq!(body["message"], message.as_str());
    }

    let (status, _, _, body) = error_parts(PlatformError::PreconditionFailed(
        json!({"isSafeToContinue": false}),
    ))
    .await?;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(body, json!({"isSafeToContinue": false}));

    let (status, _, allow, body) = error_parts(PlatformError::MethodNotAllowed {
        message: "Use GET.".into(),
        allow: "GET, HEAD",
    })
    .await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(allow.as_deref(), Some("GET, HEAD"));
    assert_eq!(body["message"], "Use GET.");

    // A refusal always asks for at least a second.
    for (secs, header) in [(0, "1"), (1, "1"), (90, "90")] {
        let (status, retry_after, _, body) = error_parts(PlatformError::TooManyRequests {
            message: "Slow down.".into(),
            retry_after_secs: secs,
        })
        .await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(retry_after.as_deref(), Some(header));
        assert_eq!(body["message"], "Slow down.");
    }

    for (secs, header) in [(None, None), (Some(0), None), (Some(60), Some("60"))] {
        let (status, retry_after, _, body) = error_parts(PlatformError::ServiceUnavailable {
            message: "Back soon.".into(),
            retry_after_secs: secs,
        })
        .await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry_after.as_deref(), header);
        assert_eq!(body["message"], "Back soon.");
    }
    Ok(())
}

fn state_with_probe(probe: &Arc<InMemoryHealthProbe>) -> Arc<PlatformDomainState> {
    Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(),
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::clone(probe) as Arc<dyn ou_domain_platform::state::HealthProbe>,
    ))
}

/// As Node's in-flight promise, a check runs to its end when the request
/// that started it goes away (a probe's client timing out): the next caller
/// joins it instead of finding a check that will never finish.
#[tokio::test]
async fn a_status_check_whose_caller_hangs_up_still_answers_the_next() -> TestResult {
    let probe = Arc::new(InMemoryHealthProbe::default());
    *probe.ready_delay_ms.write() = 300;
    let state = state_with_probe(&probe);
    let router = common::router(Arc::clone(&state));

    let first = tokio::spawn({
        let router = router.clone();
        async move { send(&router, Method::GET, "/status/ready", &[], None).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    first.abort();
    assert!(first.await.is_err(), "the first caller hung up");

    let next = send(&router, Method::GET, "/status/ready", &[], None).await?;
    assert_eq!(next.status, StatusCode::OK, "{}", next.text()?);
    assert_eq!(
        probe.calls("ready"),
        1,
        "the next caller joined the running check"
    );

    // And it was cached as any finished check is.
    let again = send(&router, Method::GET, "/status/ready", &[], None).await?;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(probe.calls("ready"), 1);
    Ok(())
}

/// A readiness check that passes after shutdown began answers 503 and is not
/// cached (StatusAPI.runCachedCheck).
#[tokio::test]
async fn readiness_passing_after_shutdown_began_is_unavailable_and_not_cached() -> TestResult {
    let probe = Arc::new(InMemoryHealthProbe::default());
    *probe.ready_delay_ms.write() = 200;
    let state = state_with_probe(&probe);
    let router = common::router(Arc::clone(&state));

    let first = tokio::spawn({
        let router = router.clone();
        async move { send(&router, Method::GET, "/status/ready", &[], None).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    state.begin_graceful_shutdown().await;
    let answered = first.await??;
    assert_eq!(answered.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(answered.json()?["message"], "Server is shutting down.");
    assert!(state
        .health_coordinator
        .lock()
        .await
        .get_cached("ready", state.config.now())
        .is_none());
    Ok(())
}

async fn redirect_of(link: &str) -> TestResult<common::HttpResponse> {
    let (state, store) = common::platform();
    let mut record = new_short_link_record(link, Utc::now());
    record.short_id = "Lnk12345".to_string();
    store.seed_short_link(record);
    let router = common::router(state);
    send(
        &router,
        Method::GET,
        "/api/short-link/redirect-to-shortlink/Lnk12345",
        &[],
        None,
    )
    .await
}

/// Express's res.redirect writes the link through encodeurl: what may not
/// stand in a URL is percent-encoded, escapes already there are kept.
#[tokio::test]
async fn a_short_link_redirects_to_its_link_encoded_as_express_does() -> TestResult {
    for (link, location) in [
        (
            "https://oneuptime.com/status page?q=ü&x=%zz&y=%41",
            "https://oneuptime.com/status%20page?q=%C3%BC&x=%25zz&y=%41",
        ),
        (
            "https://a.example/<\"{x}\">`",
            "https://a.example/%3C%22%7Bx%7D%22%3E%60",
        ),
        ("https://a.example/%%41", "https://a.example/%25%2541"),
        ("https://a.example/%4g", "https://a.example/%254g"),
        ("https://a.example/%[", "https://a.example/%25%5B"),
        ("https://a.example/end%", "https://a.example/end%25"),
        ("https://a.example/end%4", "https://a.example/end%4"),
        (
            "https://a.example/tab\there",
            "https://a.example/tab%09here",
        ),
        (
            "https://例え.jp/パス",
            "https://%E4%BE%8B%E3%81%88.jp/%E3%83%91%E3%82%B9",
        ),
        (
            "https://a.example/[ok]|~!$&'()*+,;=:@?#frag",
            "https://a.example/[ok]|~!$&'()*+,;=:@?#frag",
        ),
    ] {
        let resp = redirect_of(link).await?;
        assert_eq!(resp.status, StatusCode::FOUND, "{link}");
        assert_eq!(resp.header("location"), Some(location), "{link}");
    }
    Ok(())
}

/// ShortLinkAPI looks the short id up as the path gives it, untrimmed.
#[tokio::test]
async fn a_short_link_is_looked_up_by_its_id_as_given() -> TestResult {
    let (state, store) = common::platform();
    let mut record = new_short_link_record("https://oneuptime.com/", Utc::now());
    record.short_id = "Lnk12345".to_string();
    store.seed_short_link(record);
    let router = common::router(state);
    for id in ["Lnk12345%20", "%20Lnk12345", "%20"] {
        let resp = send(
            &router,
            Method::GET,
            &format!("/api/short-link/redirect-to-shortlink/{id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{id}");
        assert_eq!(
            resp.json()?["message"],
            "This URL is invalid or expired",
            "{id}"
        );
    }
    // With no id at all the route does not match, as Express's /:id does not.
    let no_id = send(
        &router,
        Method::GET,
        "/api/short-link/redirect-to-shortlink/",
        &[],
        None,
    )
    .await?;
    assert_eq!(no_id.status, StatusCode::NOT_FOUND);
    Ok(())
}

/// ToolImportAPI's read and upload refuse a body naming no tool it knows
/// with one message, whatever is wrong with `source`.
#[tokio::test]
async fn an_import_naming_no_known_tool_is_refused_in_nodes_words() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(state);
    let alice = user_headers("alice", &project_id);
    for path in ["/api/tool-import/read", "/api/tool-import/upload"] {
        for body in [
            json!({ "apiKey": "k", "fileName": "f", "content": "c" }),
            json!({ "source": 7 }),
            json!({ "source": "Nagios" }),
            json!({ "source": "pagerduty" }),
        ] {
            let resp = send_json(&router, Method::POST, path, &alice, &body).await?;
            assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{path} {body}");
            assert_eq!(
                resp.json()?["message"],
                "Choose a tool to import from.",
                "{path} {body}"
            );
        }
    }
    Ok(())
}

/// ToolImportAPIAccess.assertCanImportAnything: someone who may create
/// nothing the tool brings over is refused, with Node's words.
#[tokio::test]
async fn an_import_its_caller_may_create_nothing_for_is_refused_in_nodes_words() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(state);
    let no_create = member_headers("charlie", &project_id, "ReadProjectMonitor");
    for (path, body) in [
        (
            "/api/tool-import/read",
            json!({ "source": "PagerDuty", "apiKey": "k" }),
        ),
        (
            "/api/tool-import/upload",
            json!({ "source": "UptimeKuma", "fileName": "backup.json", "content": "{}" }),
        ),
    ] {
        let resp = send_json(&router, Method::POST, path, &no_create, &body).await?;
        assert_eq!(resp.status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        assert_eq!(
            resp.json()?["message"],
            "You may not create anything an import brings over. Ask a Project Owner or Project Admin to run the import.",
            "{path}"
        );
    }
    Ok(())
}

#[test]
fn request_slis_are_the_ones_counted_from_traces() {
    use ou_domain_platform::state::SliType;
    assert!(SliType::RequestSuccess.is_request_sli());
    assert!(SliType::RequestLatency.is_request_sli());
    assert!(!SliType::Metric.is_request_sli());
    assert!(!SliType::MonitorUptime.is_request_sli());
}

/// ICalendar.validateDuration: trimmed as String.trim, upper-cased as
/// toUpperCase, then ISO_8601_DURATION_REGEX, never "P" or "PT" alone.
#[test]
fn a_refresh_interval_is_validated_as_icalendar_ts_does() -> TestResult {
    for (raw, normalized) in [
        ("P1D", "P1D"),
        ("p2d", "P2D"),
        (" PT5M ", "PT5M"),
        ("P1DT", "P1DT"),
        ("P1DT0S", "P1DT0S"),
        ("\u{feff}PT5M", "PT5M"),
        ("PT1\u{17f}", "PT1S"),
        ("P0W", "P0W"),
    ] {
        assert_eq!(validate_iso_duration(raw)?, normalized, "{raw:?}");
    }
    for bad in [
        "",
        "P",
        "PT",
        " pt ",
        "PTT",
        "P1W1",
        "P1WT1H",
        "PT1M1H",
        "P1H",
        "PD",
        "\u{85}PT5M",
        "P１D",
    ] {
        match validate_iso_duration(bad) {
            Err(PlatformError::BadData(message)) => assert_eq!(
                message,
                format!("iCalendar refresh interval must be an ISO 8601 duration, got \"{bad}\"")
            ),
            other => return Err(format!("{bad:?} gave {other:?}").into()),
        }
    }
    Ok(())
}

/// ICalendar.serialize writes an optional property only when it has a
/// value: absent and empty ones are both left out.
#[test]
fn a_calendar_leaves_out_what_is_absent_or_empty() -> TestResult {
    let stamp = dt(2026, 5, 1, 9, 0, 0)?;
    let event = |text: Option<&str>| ICalendarEvent {
        uid: "shift-1@oneuptime".to_string(),
        dt_stamp: stamp,
        start: stamp,
        end: stamp + Duration::hours(8),
        summary: "On call".to_string(),
        description: text.map(ToString::to_string),
        location: text.map(ToString::to_string),
        url: text.map(ToString::to_string),
        last_modified: None,
        sequence: None,
        status: None,
        transparency: None,
        categories: vec![],
    };
    let meta = |text: Option<&str>| ICalendarMeta {
        product_id: "-//OneUptime//Test//EN".to_string(),
        name: text.map(ToString::to_string),
        display_name: text.map(ToString::to_string),
        description: text.map(ToString::to_string),
        timezone: text.map(ToString::to_string),
        refresh_interval: None,
        last_modified: None,
    };
    let expected = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//OneUptime//Test//EN\r\n\
        CALSCALE:GREGORIAN\r\nBEGIN:VEVENT\r\nUID:shift-1@oneuptime\r\n\
        DTSTAMP:20260501T090000Z\r\nDTSTART:20260501T090000Z\r\nDTEND:20260501T170000Z\r\n\
        SUMMARY:On call\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    assert_eq!(serialize_icalendar(&meta(None), &[event(None)])?, expected);
    assert_eq!(
        serialize_icalendar(&meta(Some("")), &[event(Some(""))])?,
        expected
    );
    Ok(())
}

/// ICalendar.unfold is one left-to-right pass of /\r\n[ \t]/g: removing a
/// fold never makes another.
#[test]
fn unfolding_removes_each_fold_once_left_to_right() {
    assert_eq!(ics_unfold("\r\r\n \n\t"), "\r\n\t");
    assert_eq!(ics_unfold("A\r\n \r\n\tB\r\n"), "AB\r\n");
    assert_eq!(ics_unfold("end\r\n"), "end\r\n");
    assert_eq!(ics_unfold(""), "");
    let long = format!("DESCRIPTION:{}", "é".repeat(80));
    assert_eq!(ics_unfold(&ics_fold_line(&long)), long);
}

async fn minted_feed_token(router: &axum::Router, project_id: &str) -> TestResult<String> {
    let auth = user_headers("user-feeds", project_id);
    let minted = send_json(
        router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        &json!({}),
    )
    .await?;
    Ok(minted.json()?["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/on-call-calendar/user/").nth(1))
        .and_then(|s| s.strip_suffix("/shifts.ics"))
        .ok_or("no feed url")?
        .to_string())
}

/// The public feed's refusals, word for word as OnCallCalendarAPI and
/// OnCallCalendarFeedRateLimit give them.
#[tokio::test]
async fn calendar_feed_refusals_are_in_nodes_words() -> TestResult {
    let project_id = Uuid::new_v4().to_string();

    // Rate limited: one request per token and address.
    let mut limited = PlatformDomainState::in_memory();
    limited.calendar_rate_limit = ou_security::OnCallCalendarFeedRateLimit::new(
        Arc::new(ou_security::InMemoryRateLimitStore::new()),
        ou_security::OnCallCalendarFeedRateLimitConfig {
            window_seconds: 60,
            per_token_limit: 1,
            per_ip_limit: 100,
        },
    );
    let limited_router = common::router(Arc::new(limited));
    let token = minted_feed_token(&limited_router, &project_id).await?;
    let feed = format!("/api/on-call-calendar/user/{token}/shifts.ics");
    let first = send(&limited_router, Method::GET, &feed, &[], None).await?;
    assert_eq!(first.status, StatusCode::OK);
    let second = send(&limited_router, Method::GET, &feed, &[], None).await?;
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        second.json()?["message"],
        "Too many requests. Please try again later."
    );
    assert!(second.header("retry-after").is_some());

    let (state, store) = common::platform();
    let router = common::router(Arc::clone(&state));
    let token = minted_feed_token(&router, &project_id).await?;
    let feed = format!("/api/on-call-calendar/user/{token}/shifts.ics");
    let now = Utc::now();
    store.seed_calendar_schedule(
        &project_id,
        common::schedule_segments(
            &project_id,
            FEEDS_SCHEDULE,
            "Primary",
            &[shift_at(now, 60)],
            now,
        ),
    );

    // A personal feed's `?schedule=` that names no schedule: as unknown as a link nobody has.
    let filtered = send(
        &router,
        Method::GET,
        &format!("{feed}?schedule=not-an-id"),
        &[],
        None,
    )
    .await?;
    assert_eq!(filtered.status, StatusCode::NOT_FOUND);
    assert_eq!(filtered.json()?["message"], "Not found.");

    // A well-formed token no feed has.
    let unknown = send(
        &router,
        Method::GET,
        &format!(
            "/api/on-call-calendar/user/{}/shifts.ics",
            mint_calendar_feed_token()
        ),
        &[],
        None,
    )
    .await?;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.json()?["message"], "Not found.");

    // Every render slot taken and nothing cached.
    let slots: Vec<_> =
        std::iter::from_fn(|| state.calendar_render_semaphore.try_acquire().ok()).collect();
    assert!(!slots.is_empty());
    let busy = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        busy.json()?["message"],
        "The calendar feed cannot be rendered right now. Please try again later."
    );
    assert_eq!(busy.header("retry-after"), Some("60"));
    drop(slots);

    state
        .config
        .disable_on_call_calendar_feed
        .store(true, Ordering::SeqCst);
    let killed = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(killed.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        killed.json()?["message"],
        "On-call calendar feeds are disabled on this OneUptime instance."
    );
    assert_eq!(killed.header("retry-after"), Some("3600"));
    Ok(())
}

/// A connection that may only read makes and changes no calendar link, and is told what to do
/// about it.
#[tokio::test]
async fn a_connection_that_may_only_read_changes_no_calendar_feed() -> TestResult {
    let (state, _store) = common::platform();
    let router = common::router(state);
    let project_id = Uuid::new_v4().to_string();
    let person = Uuid::new_v4().to_string();
    let reads = common::mcp_member_headers(&person, &project_id, "ProjectOwner", false);
    let rotate = "/api/on-call-calendar/feed/rotate";
    let refused = send_json(&router, Method::POST, rotate, &reads, &json!({})).await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.json()?["message"],
        ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE
    );
    Ok(())
}

/// The in-memory schedule the window tests seed.
const FEEDS_SCHEDULE: Uuid = Uuid::from_u128(0x5eed_0001);

/// Fay's shift from `start`, `minutes` long.
fn shift_at(
    start: DateTime<Utc>,
    minutes: i64,
) -> (&'static str, &'static str, DateTime<Utc>, DateTime<Utc>) {
    (
        "user-feeds",
        "Fay",
        start,
        start + Duration::minutes(minutes),
    )
}

/// Keeps `shifts` as the in-memory schedule's.
fn seed_fay(
    store: &InMemoryPlatformStore,
    project_id: &str,
    shifts: &[(&'static str, &'static str, DateTime<Utc>, DateTime<Utc>)],
    at: DateTime<Utc>,
) {
    store.seed_calendar_schedule(
        project_id,
        common::schedule_segments(project_id, FEEDS_SCHEDULE, "Primary", shifts, at),
    );
}

/// The UID of the in-memory schedule's shift from `start`.
fn fay_uid(start: DateTime<Utc>) -> String {
    format!(
        "UID:oncall-{FEEDS_SCHEDULE}-{}@oneuptime",
        start.timestamp()
    )
}

async fn feed_with_window(
    state: &Arc<PlatformDomainState>,
    router: &axum::Router,
    project_id: &str,
    future_days: u32,
) -> TestResult<String> {
    let token = minted_feed_token(router, project_id).await?;
    let (mut feed, _) = state
        .store
        .find_calendar_feed_by_token_hash(
            CalendarFeedKind::OnCallUser,
            &hash_calendar_feed_token(&token),
        )
        .await?
        .ok_or("the minted feed")?;
    feed.future_days = future_days;
    state.store.upsert_calendar_feed(feed).await?;
    Ok(format!("/api/on-call-calendar/user/{token}/shifts.ics"))
}

/// CalendarFeedWindow.computeFeedWindow: the feed runs from midnight
/// `pastDays` ago to the end of the `futureDays`-th day after today.
#[tokio::test]
async fn an_on_call_feed_covers_today_and_its_future_days_after() -> TestResult {
    let (state, store) = common::platform();
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    state.config.set_now(Some(now));
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let feed = feed_with_window(&state, &router, &project_id, 7).await?;

    let midnight = dt(2026, 3, 10, 0, 0, 0)?;
    let (ended, last_day, after) = (
        midnight - Duration::days(3),
        midnight + Duration::days(7) + Duration::hours(22),
        midnight + Duration::days(8),
    );
    seed_fay(
        &store,
        &project_id,
        &[
            // Ends as the feed starts (two days back): not in it.
            shift_at(ended, 24 * 60),
            // On the seventh day after today: in it.
            shift_at(last_day, 60),
            // Starts as the feed ends: not in it.
            shift_at(after, 60),
        ],
        now,
    );
    let body = send(&router, Method::GET, &feed, &[], None).await?.text()?;
    assert!(body.contains(&fay_uid(last_day)), "{body}");
    assert!(!body.contains(&fay_uid(ended)));
    assert!(!body.contains(&fay_uid(after)));
    // Its render is recorded for whoever runs OneUptime, by the feed's kind: how long it took
    // and the one event it holds (`OnCallCalendarFeedRenderer.recordMetrics`). The counts are
    // this process's, and nextest runs each test in a process of its own.
    let user = [(FEED_KIND, "user")];
    assert_eq!(ON_CALL_CALENDAR_RENDER_DURATION.count_of(&user), 1);
    assert_eq!(ON_CALL_CALENDAR_RENDER_EVENTS.count_of(&user), 1);
    assert_eq!(ON_CALL_CALENDAR_RENDER_EVENTS.sum_of(&user), 1.0);
    Ok(())
}

/// OnCallCalendarFeedUtil.shrinkWindowToFit: past MAX_EVENTS the feed ends
/// at the start of the day of the first event that does not fit.
#[tokio::test]
async fn an_on_call_feed_past_max_events_ends_before_the_day_that_overflows() -> TestResult {
    let (state, store) = common::platform();
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    state.config.set_now(Some(now));
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let feed = feed_with_window(&state, &router, &project_id, 60).await?;

    // 120 shifts a day for 60 days from today's midnight: 7,200.
    let midnight = dt(2026, 3, 10, 0, 0, 0)?;
    let at = |i: i64| midnight + Duration::minutes(i * 12);
    let shifts: Vec<_> = (0..7200).map(|i| shift_at(at(i), 10)).collect();
    seed_fay(&store, &project_id, &shifts, now);

    let body = send(&router, Method::GET, &feed, &[], None).await?.text()?;
    // The 5,001st starts on day 41: the feed keeps days 0 to 40, 41 x 120.
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 4920);
    assert!(body.contains(&fay_uid(at(4919))));
    assert!(!body.contains(&fay_uid(at(4920))));
    // And says so (`Shortened to ... days ahead`): 60 days less the 20 cut.
    assert!(
        ics_unfold(&body)
            .contains("Shortened to 40 days ahead because the feed would exceed 5000 events."),
        "{body}"
    );

    // Shifts all in progress as the feed starts give no day to end before:
    // it ends as the first that does not fit starts, before all of them.
    let in_progress: Vec<_> = (0..5001)
        .map(|_| shift_at(midnight - Duration::days(3), 6 * 24 * 60))
        .collect();
    seed_fay(&store, &project_id, &in_progress, now);
    state.calendar_feed_cache.clear_in_process_state();
    let body = send(&router, Method::GET, &feed, &[], None).await?.text()?;
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 0);
    Ok(())
}

fn maintenance(
    project_id: &str,
    title: &str,
    starts_at: DateTime<Utc>,
) -> ScheduledMaintenanceRecord {
    ScheduledMaintenanceRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        title: title.to_string(),
        description: String::new(),
        starts_at,
        ends_at: starts_at + Duration::hours(1),
        current_state_name: "Scheduled".to_string(),
        updated_at: starts_at,
        ..ScheduledMaintenanceRecord::default()
    }
}

/// A feed answers with Response.sendCalendarResponse's headers; a render
/// that fails serves the last good body with Warning 110, or 503 when there
/// is none (OnCallCalendarFeedRenderer.fallBackToLastGood).
#[tokio::test]
async fn a_feed_answers_with_calendar_headers_and_falls_back_to_its_last_good_body() -> TestResult {
    use sha2::Digest as _;
    let (state, store) = common::platform();
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    state.config.set_now(Some(now));
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let feed = feed_with_window(&state, &router, &project_id, 7).await?;
    seed_fay(
        &store,
        &project_id,
        &[shift_at(now + Duration::hours(1), 60)],
        now,
    );

    let good = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(good.status, StatusCode::OK);
    let body = good.text()?;
    let digest = hex::encode(sha2::Sha256::digest(body.as_bytes()));
    let etag = format!("\"{}\"", &digest[..32]);
    assert_eq!(good.header("etag"), Some(etag.as_str()));
    assert_eq!(
        good.header("content-disposition"),
        Some("inline; filename=\"oneuptime-on-call.ics\"")
    );
    // When it was rendered (`lastModified: now`), and good for the 300 s it may be kept.
    assert_eq!(
        good.header("last-modified"),
        Some("Tue, 10 Mar 2026 12:00:00 GMT")
    );
    assert!(good.header("expires").is_some());
    assert!(good.header("warning").is_none());

    let not_modified = send(
        &router,
        Method::GET,
        &feed,
        &[("if-none-match", &etag)],
        None,
    )
    .await?;
    assert_eq!(not_modified.status, StatusCode::NOT_MODIFIED);
    assert_eq!(not_modified.header("etag"), Some(etag.as_str()));
    assert!(not_modified.body.is_empty());

    // A shift that ends as it starts cannot be serialized: the last good body, stale. A
    // render that failed is not recorded for whoever runs OneUptime, as Node recorded only a body it built
    // (`OnCallCalendarFeedRenderer.recordMetrics`); nor is a maintenance feed's render, which
    // is no on-call feed. The counts are this process's, and nextest runs each test in a
    // process of its own.
    let on_call_renders = || {
        ["user", "schedule", "project"]
            .map(|kind| ON_CALL_CALENDAR_RENDER_DURATION.count_of(&[(FEED_KIND, kind)]))
    };
    let rendered = on_call_renders();
    seed_fay(
        &store,
        &project_id,
        &[shift_at(now + Duration::hours(1), 0)],
        now,
    );
    // The next UTC day, the body kept for today is not read; the last good one is.
    state.config.set_now(Some(now + Duration::days(1)));
    let stale = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(stale.status, StatusCode::OK);
    assert_eq!(stale.header("warning"), Some(STALE_WARNING_HEADER));
    assert_eq!(stale.text()?, body);
    let stale_head = send(&router, Method::HEAD, &feed, &[], None).await?;
    assert_eq!(stale_head.header("warning"), Some(STALE_WARNING_HEADER));
    assert!(stale_head.body.is_empty());

    state.calendar_feed_cache.clear_in_process_state();
    let unavailable = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);
    state.config.set_now(Some(now));

    // The maintenance feed: its own file name, its events in start order.
    let auth = user_headers("user-feeds", &project_id);
    for (title, days) in [("Later", 3), ("Sooner", 1)] {
        store.seed_scheduled_maintenance(maintenance(
            &project_id,
            title,
            now + Duration::days(days),
        ));
    }
    let published = send_json(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/publish",
        &auth,
        &json!({}),
    )
    .await?
    .json()?;
    let maintenance_feed = published["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/api").nth(1))
        .ok_or("maintenance feed url")?
        .to_string();
    let maintenances = send(
        &router,
        Method::GET,
        &format!("/api{maintenance_feed}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(
        maintenances.header("content-disposition"),
        Some("inline; filename=\"maintenance.ics\"")
    );
    let text = maintenances.text()?;
    let sooner = text.find("SUMMARY:Sooner").ok_or("sooner")?;
    let later = text.find("SUMMARY:Later").ok_or("later")?;
    assert!(sooner < later);
    assert_eq!(on_call_renders(), rendered);
    Ok(())
}

/// A maintenance feed whose render fails returns 500 with no stale warning; when the same
/// link is turned off, it answers 200 with Node's exact `TEAM_CALENDAR_TURNED_OFF_REASON`
/// empty calendar without invoking the renderer (maintenance feeds always use `PT1H`).
#[tokio::test]
async fn a_feed_with_a_broken_refresh_interval_answers_what_it_can() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    store.seed_project_name(&project_id, "Acme Ops");
    let router = common::router(Arc::clone(&state));
    let published = send_json(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/publish",
        &user_headers("user-feeds", &project_id),
        &json!({}),
    )
    .await?
    .json()?;
    let url = published["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/api").nth(1))
        .map(|path| format!("/api{path}"))
        .ok_or("maintenance feed url")?;
    let token = url.split('/').nth(4).ok_or("token")?;
    let hash = hash_calendar_feed_token(token);
    let (mut feed, _) = state
        .store
        .find_calendar_feed_by_token_hash(CalendarFeedKind::ScheduledMaintenanceProject, &hash)
        .await?
        .ok_or("feed")?;
    feed.simulate_render_error = true;
    state.store.upsert_calendar_feed(feed.clone()).await?;

    let enabled = send(&router, Method::GET, &url, &[], None).await?;
    assert_eq!(enabled.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(enabled.header("warning").is_none());

    feed.is_enabled = false;
    state.store.upsert_calendar_feed(feed).await?;
    let disabled = send(&router, Method::GET, &url, &[], None).await?;
    assert_eq!(disabled.status, StatusCode::OK);
    let unfolded = ics_unfold(&disabled.text()?);
    assert!(
        unfolded.contains("NAME:Acme Ops · Maintenance\r\n"),
        "{unfolded}"
    );
    assert!(!unfolded.contains("BEGIN:VEVENT"), "{unfolded}");
    assert!(!unfolded.contains("LAST-MODIFIED:"), "{unfolded}");
    assert!(
        unfolded.contains(&ics_escape_text(TEAM_CALENDAR_TURNED_OFF_REASON)),
        "{unfolded}"
    );
    Ok(())
}

/// The maintenance calendar link at `url` for `project_id`'s owner, published or regenerated.
async fn maintenance_link(
    router: &axum::Router,
    project_id: &str,
    action: &str,
) -> TestResult<String> {
    let answer = send_json(
        router,
        Method::POST,
        &format!("/api/scheduled-maintenance-calendar/project-feed/{action}"),
        &user_headers("user-feeds", project_id),
        &json!({}),
    )
    .await?
    .json()?;
    answer["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/api").nth(1))
        .map(|path| format!("/api{path}"))
        .ok_or_else(|| "no maintenance calendar url".into())
}

/// How often the maintenance link at `url` was fetched, and by what.
async fn maintenance_fetches(
    state: &PlatformDomainState,
    url: &str,
) -> TestResult<(u64, Option<String>)> {
    let token = url.split('/').nth(4).ok_or("token")?;
    let (row, _) = state
        .store
        .find_calendar_feed_by_token_hash(
            CalendarFeedKind::ScheduledMaintenanceProject,
            &hash_calendar_feed_token(token),
        )
        .await?
        .ok_or("the maintenance link")?;
    Ok((row.fetch_count, row.last_fetched_client))
}

/// A maintenance calendar is kept for the 300 s its `Cache-Control` promises under its link,
/// when its token was minted and the UTC day (`MaintenanceCalendarFeedCache`,
/// `getTeamCalendarCacheKey`): polled again it is not rendered again, a regenerated link is
/// rendered at once, and a render that fails is an error, never the kept calendar served
/// stale. A fetch is written down for a `GET` at most every five minutes, with the kind of
/// calendar app (`recordFetch`).
#[tokio::test]
async fn a_maintenance_calendar_is_kept_five_minutes_and_a_regenerated_link_renders_at_once(
) -> TestResult {
    let (state, store) = common::platform();
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    state.config.set_now(Some(now));
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    store.seed_scheduled_maintenance(maintenance(&project_id, "First", now + Duration::days(1)));
    let url = maintenance_link(&router, &project_id, "publish").await?;

    let first = send(
        &router,
        Method::GET,
        &url,
        &[("user-agent", "Microsoft Office/16.0")],
        None,
    )
    .await?;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(
        first.header("last-modified"),
        Some("Tue, 10 Mar 2026 12:00:00 GMT")
    );
    let body = first.text()?;
    assert!(body.contains("SUMMARY:First"), "{body}");
    assert_eq!(
        maintenance_fetches(&state, &url).await?,
        (1, Some("Microsoft Outlook".to_string()))
    );

    // Polled again: what was rendered, though another maintenance was planned meanwhile,
    // and not written down again within five minutes, nor for a HEAD.
    store.seed_scheduled_maintenance(maintenance(&project_id, "Second", now + Duration::days(2)));
    let again = send(&router, Method::GET, &url, &[], None).await?;
    assert_eq!(again.header("etag"), first.header("etag"));
    assert_eq!(again.text()?, body);
    let head = send(&router, Method::HEAD, &url, &[], None).await?;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(maintenance_fetches(&state, &url).await?.0, 1);

    // A regenerated link is a new key: rendered at once.
    state.config.set_now(Some(now + Duration::minutes(1)));
    let regenerated = maintenance_link(&router, &project_id, "rotate").await?;
    let fresh = send(&router, Method::GET, &regenerated, &[], None)
        .await?
        .text()?;
    assert!(fresh.contains("SUMMARY:Second"), "{fresh}");

    // A render that fails is an error: nothing stale is served.
    let token = regenerated.split('/').nth(4).ok_or("token")?;
    let (mut link, _) = state
        .store
        .find_calendar_feed_by_token_hash(
            CalendarFeedKind::ScheduledMaintenanceProject,
            &hash_calendar_feed_token(token),
        )
        .await?
        .ok_or("the regenerated link")?;
    link.simulate_render_error = true;
    state.store.upsert_calendar_feed(link).await?;
    state.config.set_now(Some(now + Duration::days(1)));
    let failed = send(&router, Method::GET, &regenerated, &[], None).await?;
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(failed.header("warning").is_none());
    Ok(())
}

/// A database that cannot be reached is not "no such feed" and not "no
/// shifts": a feed whose lookup fails answers 503; one whose events cannot
/// be read serves its last good body, stale, or 503 without one; and one
/// whose fetch cannot be counted is still served.
#[tokio::test]
async fn a_feed_answers_through_a_store_that_fails() -> TestResult {
    let store = Arc::new(common::ScriptedStore::default());
    let state = common::state_over(Arc::clone(&store));
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    state.config.set_now(Some(now));
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let feed = feed_with_window(&state, &router, &project_id, 7).await?;
    seed_fay(
        &store.inner,
        &project_id,
        &[shift_at(now + Duration::hours(1), 60)],
        now,
    );

    store.fail("record_calendar_feed_fetch");
    let counted_or_not = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(counted_or_not.status, StatusCode::OK);
    let body = counted_or_not.text()?;
    assert!(body.contains(&fay_uid(now + Duration::hours(1))));

    // Within five minutes, what was rendered is served without working the shifts out.
    store.fail("materialize_calendar_schedules");
    let kept = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(kept.status, StatusCode::OK);
    assert!(kept.header("warning").is_none());
    assert_eq!(kept.text()?, body);

    // The next UTC day, the shifts are read again: the last good body, stale.
    state.config.set_now(Some(now + Duration::days(1)));
    let stale = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(stale.status, StatusCode::OK);
    assert_eq!(stale.header("warning"), Some(STALE_WARNING_HEADER));
    assert_eq!(stale.text()?, body);

    // Schedules that cannot be read: no kept body can be told to be one the feed still
    // shows, so none is served.
    store.fail("read_calendar_feed_facts");
    let unknown = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(unknown.status, StatusCode::SERVICE_UNAVAILABLE);
    store.heal();
    store.fail("materialize_calendar_schedules");

    state.calendar_feed_cache.clear_in_process_state();
    let unavailable = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);

    store.fail("find_calendar_feed_by_token_hash");
    let unreachable = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(unreachable.status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

/// `#14332`: ToolImportAPI input validation emits Node's exact human-readable messages.
#[tokio::test]
async fn tool_import_validation_error_messages_match_node() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(state);
    let auth = user_headers("user-1", &project_id);

    let cases = [
        (
            "/api/tool-import/read",
            json!({ "source": "UptimeKuma", "apiKey": "k" }),
            "Uptime Kuma is read from a file. Choose the file to read.",
        ),
        (
            "/api/tool-import/read",
            json!({ "source": "OpsGenie", "apiKey": " " }),
            "Paste your Opsgenie API key.",
        ),
        (
            "/api/tool-import/read",
            json!({ "source": "SplunkOnCall", "apiKey": "k" }),
            "Paste your Splunk On-Call API ID.",
        ),
        (
            "/api/tool-import/read",
            json!({ "source": "GrafanaOnCall", "apiKey": "k" }),
            "Paste your Grafana OnCall API URL.",
        ),
        (
            "/api/tool-import/read",
            json!({ "source": "GrafanaOnCall", "apiUrl": "oncall", "apiKey": "k" }),
            "That does not look like your Grafana OnCall API URL. Copy it from Grafana OnCall's settings.",
        ),
        // A server that keeps off private networks sends a key over https only.
        (
            "/api/tool-import/read",
            json!({ "source": "GrafanaOnCall", "apiUrl": "http://oncall.example.com/api/v1/", "apiKey": "k" }),
            "The Grafana OnCall API URL must start with https://.",
        ),
        // The file is read before anything is kept: one that is not a backup
        // is refused in Node's words.
        (
            "/api/tool-import/upload",
            json!({ "source": "UptimeKuma", "fileName": "backup.json", "content": "{}" }),
            "This file is not an Uptime Kuma backup: it has no list of monitors.",
        ),
        (
            "/api/tool-import/upload",
            json!({ "source": "UptimeKuma", "fileName": "backup.json", "content": " \n" }),
            "Choose the file to read.",
        ),
        (
            "/api/tool-import/upload",
            json!({ "source": "PagerDuty", "fileName": "a.json", "content": "{}" }),
            "This tool is read with its API key, not from a file.",
        ),
    ];

    for (path, body, expected_msg) in cases {
        let resp = send_json(&router, Method::POST, path, &auth, &body).await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{path} {body}");
        let payload = resp.json()?;
        assert_eq!(
            payload["message"], expected_msg,
            "unexpected ToolImport validation message for {path} {body}"
        );
    }
    Ok(())
}

/// A member of `project` called `name`, who chose `timezone`.
async fn oncall_member(
    pool: &sqlx::PgPool,
    project: Uuid,
    name: &str,
    timezone: Option<&str>,
) -> TestResult<Uuid> {
    let user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "timezone", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, 'System', now(), now())"#,
    )
    .bind(user)
    .bind(name)
    .bind(format!("u-{}@example.test", user.simple()))
    .bind(format!("u-{}", user.simple()))
    .bind(timezone)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "userId", "hasAcceptedInvitation",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, true, 1, 'System', now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(user)
}

/// A schedule of `project` set in UTC, with one layer from `starts_at` that hands over every
/// day at that time to the next of `users`: the schedule and the layer.
async fn schedule_with_layer(
    pool: &sqlx::PgPool,
    project: Uuid,
    name: &str,
    starts_at: DateTime<Utc>,
    users: &[Uuid],
) -> TestResult<(Uuid, Uuid)> {
    let (schedule, layer) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'UTC', 1, 'User', NOW(), NOW())"#,
    )
    .bind(schedule)
    .bind(project)
    .bind(name)
    .bind(format!("{}-{}", name.to_lowercase(), schedule.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "name", "order", "startsAt", "handOffTime", "rotation", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Weekdays', 1, $4, $4, $5, 1, 'User', NOW(), NOW())"#,
    )
    .bind(layer)
    .bind(project)
    .bind(schedule)
    .bind(starts_at)
    .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
    .execute(pool)
    .await?;
    for (order, user) in (1..).zip(users) {
        put_on_layer(pool, project, schedule, layer, *user, order).await?;
    }
    Ok((schedule, layer))
}

/// Puts `user` on `layer` of `schedule`, `order`-th in turn: their place on it.
async fn put_on_layer(
    pool: &sqlx::PgPool,
    project: Uuid,
    schedule: Uuid,
    layer: Uuid,
    user: Uuid,
    order: i32,
) -> TestResult<Uuid> {
    let place = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, 1, NOW(), NOW())"#,
    )
    .bind(place)
    .bind(project)
    .bind(schedule)
    .bind(layer)
    .bind(user)
    .bind(order)
    .execute(pool)
    .await?;
    Ok(place)
}

/// What a change to a schedule's layers does to it (`propagateShiftConfigChange`).
async fn layers_changed(pool: &sqlx::PgPool, schedule: Uuid) -> TestResult {
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "shiftConfigVersion" = "shiftConfigVersion" + 1 WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .execute(pool)
    .await?;
    Ok(())
}

/// The UID of `schedule`'s shift from `start` (`getShiftUid`).
fn shift_uid(schedule: Uuid, start: DateTime<Utc>) -> String {
    format!("UID:oncall-{schedule}-{}@oneuptime", start.timestamp())
}

/// A server without billing over `pool`, where every project may have its calendar feeds,
/// at `now`.
fn feeds_on(pool: &sqlx::PgPool, now: DateTime<Utc>) -> Arc<PlatformDomainState> {
    let config = PlatformConfig {
        is_billing_enabled: false,
        ..PlatformConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    state.config.set_now(Some(now));
    state
}

/// The feed path a `rotate` or `publish` answer gives, after `/api`.
fn feed_path(answer: &common::HttpResponse) -> TestResult<String> {
    let url = answer.json()?["urls"]["https"]
        .as_str()
        .ok_or("no feed url")?
        .to_string();
    Ok(url
        .split("/api")
        .nth(1)
        .map(|path| format!("/api{path}"))
        .ok_or("no /api in the feed url")?)
}

/// How often the feed behind `path` was fetched, and by what.
async fn fetches_of(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    path: &str,
) -> TestResult<(u64, Option<String>, bool)> {
    let token = path.split('/').nth(4).ok_or("no token in the feed path")?;
    let (row, _) = state
        .store
        .find_calendar_feed_by_token_hash(kind, &hash_calendar_feed_token(token))
        .await?
        .ok_or("the feed")?;
    Ok((
        row.fetch_count,
        row.last_fetched_client,
        row.last_render_truncated,
    ))
}

/// A personal, a schedule and a project feed each show the shifts to come of a schedule,
/// worked out from its layer as Node's materializer did, with Node's words: the personal
/// one its owner's alone, the shared ones everyone's by name. On PostgreSQL, with the rows
/// Node keeps.
#[tokio::test]
async fn on_call_feeds_show_each_schedules_shifts_to_come_from_its_layers() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let ola = oncall_member(&pool, project, "Ola Oncall", Some("Europe/Oslo")).await?;
    let vic = oncall_member(&pool, project, "Vic Standby", None).await?;
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    // Ola and Vic take a day each at noon, Ola from thirty days ago: Ola has today's.
    let (primary, _) = schedule_with_layer(
        &pool,
        project,
        "Primary",
        now - Duration::days(30),
        &[ola, vic],
    )
    .await?;
    let state = feeds_on(&pool, now);
    let router = common::router(Arc::clone(&state));
    let (project_id, ola_id) = (project.to_string(), ola.to_string());
    let auth = user_headers(&ola_id, &project_id);

    let personal = feed_path(
        &send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/feed/rotate",
            &auth,
            &json!({}),
        )
        .await?,
    )?;
    let schedule = feed_path(
        &send_json(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{primary}/publish"),
            &auth,
            &json!({}),
        )
        .await?,
    )?;
    let shared = feed_path(
        &send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/project-feed/publish",
            &auth,
            &json!({}),
        )
        .await?,
    )?;

    // The personal feed: Ola's days, the past one and those to come, never Vic's.
    let mine = send(&router, Method::GET, &personal, &[], None).await?;
    assert_eq!(mine.status, StatusCode::OK);
    let mine = ics_unfold(&mine.text()?);
    let in_two_days = now + Duration::days(2);
    for ola_day in [
        now - Duration::days(2),
        now,
        in_two_days,
        now + Duration::days(88),
    ] {
        assert!(
            mine.contains(&shift_uid(primary, ola_day)),
            "{ola_day}\n{mine}"
        );
    }
    for vic_day in [now - Duration::days(1), now + Duration::days(1)] {
        assert!(
            !mine.contains(&shift_uid(primary, vic_day)),
            "{vic_day}\n{mine}"
        );
    }
    let to_come = event_of(&mine, &shift_uid(primary, in_two_days))?;
    assert!(
        to_come.contains("SUMMARY:On-call · Primary\r\n"),
        "{to_come}"
    );
    assert!(to_come.contains("DTSTART:20260312T120000Z"), "{to_come}");
    assert!(to_come.contains("DTEND:20260313T120000Z"), "{to_come}");
    assert!(to_come.contains("SEQUENCE:0"), "{to_come}");
    assert!(to_come.contains("TRANSP:TRANSPARENT"), "{to_come}");
    assert!(to_come.contains("CATEGORIES:On-Call"), "{to_come}");
    let words = description_of(&to_come)?;
    assert!(
        words.starts_with("Who: Ola Oncall\nSchedule: Primary (UTC)\nLayer: Weekdays\n"),
        "{words}"
    );
    assert!(
        words.contains(
            "Shift: Mar 12, 2026, 12:00 UTC → Mar 13, 2026, 12:00 UTC (UTC — schedule zone)"
        ),
        "{words}"
    );
    assert!(
        words.contains(
            "Shift in Europe/Oslo (your zone): Mar 12, 2026, 13:00 CET → Mar 13, 2026, 13:00 CET"
        ),
        "{words}"
    );
    assert!(
        words.contains("Not attached to any escalation policy, so it will not page anyone."),
        "{words}"
    );
    assert!(
        words.contains(&format!(
            "Need cover? https://oneuptime.com/dashboard/{project}/on-call-duty/user-overrides"
        )),
        "{words}"
    );
    assert!(
        !words.contains("Past shifts reflect the current rotation"),
        "{words}"
    );
    assert!(description_of(&event_of(
        &mine,
        &shift_uid(primary, now - Duration::days(2))
    )?)?
    .contains("Past shifts reflect the current rotation, not who was actually paged"));
    assert!(
        mine.contains("X-WR-CALNAME:OneUptime On-Call\r\n"),
        "{mine}"
    );
    assert!(mine.contains("X-WR-TIMEZONE:Europe/Oslo\r\n"), "{mine}");

    // The schedule feed and the project feed: everyone's, each named.
    for (path, name) in [
        (&schedule, "X-WR-CALNAME:Primary\r\n"),
        (&shared, "X-WR-CALNAME:OneUptime On-Call · Project\r\n"),
    ] {
        let answer = send(&router, Method::GET, path, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK);
        let body = ics_unfold(&answer.text()?);
        assert!(body.contains(name), "{body}");
        let ola_day = event_of(&body, &shift_uid(primary, in_two_days))?;
        assert!(
            ola_day.contains("SUMMARY:Ola Oncall · On-call · Primary\r\n"),
            "{ola_day}"
        );
        let vic_day = event_of(&body, &shift_uid(primary, now + Duration::days(3)))?;
        assert!(
            vic_day.contains("SUMMARY:Vic Standby · On-call · Primary\r\n"),
            "{vic_day}"
        );
        assert!(
            description_of(&vic_day)?.starts_with("Who: Vic Standby\nSchedule: Primary (UTC)\n")
        );
    }

    pool.close().await;
    drop(database);
    Ok(())
}

/// A personal feed writes its times on the clock its person chose, from the next time it is
/// read. Without a choice they are on the 24-hour one, and so they are in every feed that others
/// read. On PostgreSQL.
#[tokio::test]
async fn a_personal_feed_is_on_the_clock_its_person_chose() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let ola = oncall_member(&pool, project, "Ola Oncall", Some("Europe/Oslo")).await?;
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    let since = now - Duration::days(30);
    let (primary, _) = schedule_with_layer(&pool, project, "Primary", since, &[ola]).await?;
    let router = common::router(feeds_on(&pool, now));
    let (person, tenant) = (ola.to_string(), project.to_string());
    let auth = user_headers(&person, &tenant);
    let mut feeds = Vec::new();
    for made in [
        "feed/rotate".to_string(),
        format!("schedule-feed/{primary}/publish"),
        "project-feed/publish".to_string(),
    ] {
        let path = format!("/api/on-call-calendar/{made}");
        let answer = send_json(&router, Method::POST, &path, &auth, &json!({})).await?;
        feeds.push(feed_path(&answer)?);
    }
    let tomorrow = shift_uid(primary, now + Duration::days(1));
    let twenty_four = "Shift: Mar 11, 2026, 12:00 UTC → Mar 12, 2026, 12:00 UTC";
    let in_oslo = "Shift in Europe/Oslo (your zone): Mar 11, 2026,";
    for (clock, mine) in [
        (
            None,
            [
                twenty_four.to_string(),
                format!("{in_oslo} 13:00 CET → Mar 12, 2026, 13:00 CET"),
            ],
        ),
        (
            Some("12-hour"),
            [
                "Shift: Mar 11, 2026, 12:00 PM UTC → Mar 12, 2026, 12:00 PM UTC".to_string(),
                format!("{in_oslo} 1:00 PM CET → Mar 12, 2026, 1:00 PM CET"),
            ],
        ),
        (
            Some("24-hour"),
            [
                twenty_four.to_string(),
                format!("{in_oslo} 13:00 CET → Mar 12, 2026, 13:00 CET"),
            ],
        ),
    ] {
        sqlx::query(r#"UPDATE "User" SET "clockFormat" = $2 WHERE "_id" = $1"#)
            .bind(ola)
            .bind(clock)
            .execute(&pool)
            .await?;
        let mut told = Vec::new();
        for feed in &feeds {
            let answer = send(&router, Method::GET, feed, &[], None).await?;
            assert_eq!(answer.status, StatusCode::OK);
            let body = ics_unfold(&answer.text()?);
            told.push(description_of(&event_of(&body, &tomorrow)?)?);
        }
        for line in mine {
            assert!(told[0].contains(&line), "{clock:?}: {}", told[0]);
        }
        for shared in &told[1..] {
            assert!(shared.contains(twenty_four), "{clock:?}: {shared}");
        }
    }

    pool.close().await;
    drop(database);
    Ok(())
}

/// The event `uid` names in `body`, from its `BEGIN:VEVENT` to its `END:VEVENT`.
fn event_of(body: &str, uid: &str) -> TestResult<String> {
    let at = body
        .find(uid)
        .ok_or_else(|| format!("no {uid} in\n{body}"))?;
    let start = body[..at].rfind("BEGIN:VEVENT").ok_or("no BEGIN:VEVENT")?;
    let end = at + body[at..].find("END:VEVENT").ok_or("no END:VEVENT")?;
    Ok(body[start..end].to_string())
}

/// An event's description, its escapes read.
fn description_of(event: &str) -> TestResult<String> {
    let line = event
        .lines()
        .find_map(|line| line.strip_prefix("DESCRIPTION:"))
        .ok_or("no DESCRIPTION")?;
    Ok(line
        .replace("\\n", "\n")
        .replace("\\,", ",")
        .replace("\\;", ";")
        .replace("\\\\", "\\"))
}

/// An on-call feed polled again within five minutes is served what it rendered, neither
/// rendered nor timed again (`OnCallCalendarFeedCache.getBody`); a change to a schedule's
/// layers is rendered at once; a schedule's shifts worked out for one feed are what the next
/// feed reading it shows (`getOrRenderScheduleSegmentsBatch`), until its version moves on;
/// and someone taken off a schedule is never again served its shifts - not from a render,
/// and not from the last good body a render that cannot run falls back to
/// (`buildLastGoodCacheKey`). On PostgreSQL, with the rows Node keeps.
#[tokio::test]
async fn an_on_call_feed_is_rendered_once_in_five_minutes_and_never_shows_a_schedule_left(
) -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let ola = oncall_member(&pool, project, "Ola Oncall", None).await?;
    let vic = oncall_member(&pool, project, "Vic Standby", None).await?;
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    let (primary, primary_layer) =
        schedule_with_layer(&pool, project, "Primary", now - Duration::days(30), &[ola]).await?;
    let (secondary, secondary_layer) = schedule_with_layer(
        &pool,
        project,
        "Secondary",
        now - Duration::days(30),
        &[ola],
    )
    .await?;
    let state = feeds_on(&pool, now);
    let router = common::router(Arc::clone(&state));
    let (project_id, ola_id) = (project.to_string(), ola.to_string());
    let auth = user_headers(&ola_id, &project_id);
    let feed = feed_path(
        &send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/feed/rotate",
            &auth,
            &json!({}),
        )
        .await?,
    )?;
    let renders = || ON_CALL_CALENDAR_RENDER_DURATION.count_of(&[(FEED_KIND, "user")]);
    let tomorrow = now + Duration::days(1);

    // Rendered once, with both schedules' shifts to come.
    let first = send(
        &router,
        Method::GET,
        &feed,
        &[("user-agent", "Google-Calendar-Importer")],
        None,
    )
    .await?;
    assert_eq!(first.status, StatusCode::OK);
    let first_body = first.text()?;
    assert!(
        first_body.contains(&shift_uid(primary, tomorrow)),
        "{first_body}"
    );
    assert!(
        first_body.contains(&shift_uid(secondary, tomorrow)),
        "{first_body}"
    );
    assert_eq!(renders(), 1);
    // `Last-Modified` is when it was rendered; the body carries the schedules' last edit.
    assert_eq!(
        first.header("last-modified"),
        Some("Tue, 10 Mar 2026 12:00:00 GMT")
    );
    assert_eq!(
        fetches_of(&state, CalendarFeedKind::OnCallUser, &feed).await?,
        (1, Some("Google Calendar".to_string()), false)
    );

    // Polled again: the same body, not rendered again, and not written down again within
    // five minutes (`shouldRecordFetch`).
    let again = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(again.header("etag"), first.header("etag"));
    assert_eq!(again.text()?, first_body);
    assert_eq!(renders(), 1);
    assert_eq!(
        fetches_of(&state, CalendarFeedKind::OnCallUser, &feed)
            .await?
            .0,
        1
    );
    // Asked whether it changed since it was rendered: it did not.
    let unchanged = send(
        &router,
        Method::GET,
        &feed,
        &[("if-modified-since", "Tue, 10 Mar 2026 12:00:00 GMT")],
        None,
    )
    .await?;
    assert_eq!(unchanged.status, StatusCode::NOT_MODIFIED);

    // Vic takes over Primary's every other day without its version moving on: what was
    // worked out for Ola's feed is what the project's feed shows, not worked out again.
    put_on_layer(&pool, project, primary, primary_layer, vic, 2).await?;
    let shared = feed_path(
        &send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/project-feed/publish",
            &auth,
            &json!({}),
        )
        .await?,
    )?;
    let kept = ics_unfold(
        &send(&router, Method::GET, &shared, &[], None)
            .await?
            .text()?,
    );
    let ola_tomorrow = event_of(&kept, &shift_uid(primary, tomorrow))?;
    assert!(
        ola_tomorrow.contains("SUMMARY:Ola Oncall · On-call · Primary\r\n"),
        "{ola_tomorrow}"
    );
    // Its version moved on: worked out anew, for every feed.
    layers_changed(&pool, primary).await?;
    state.config.set_now(Some(now + Duration::minutes(5)));
    let changed = ics_unfold(
        &send(&router, Method::GET, &shared, &[], None)
            .await?
            .text()?,
    );
    let vic_tomorrow = event_of(&changed, &shift_uid(primary, tomorrow))?;
    assert!(
        vic_tomorrow.contains("SUMMARY:Vic Standby · On-call · Primary\r\n"),
        "{vic_tomorrow}"
    );
    let mine = send(&router, Method::GET, &feed, &[], None).await?.text()?;
    assert!(!mine.contains(&shift_uid(primary, tomorrow)), "{mine}");
    assert!(
        mine.contains(&shift_uid(primary, now + Duration::days(2))),
        "{mine}"
    );
    assert_eq!(renders(), 2);
    assert_eq!(
        fetches_of(&state, CalendarFeedKind::OnCallUser, &feed)
            .await?
            .0,
        2
    );

    // Taken off the second schedule, with every render slot busy: the last good body
    // shows that schedule, so it is not served.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyScheduleLayerUser" SET "deletedAt" = NOW()
           WHERE "onCallDutyPolicyScheduleLayerId" = $1"#,
    )
    .bind(secondary_layer)
    .execute(&pool)
    .await?;
    layers_changed(&pool, secondary).await?;
    let slots: Vec<_> =
        std::iter::from_fn(|| state.calendar_render_semaphore.try_acquire().ok()).collect();
    let busy = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(busy.header("retry-after"), Some("60"));
    drop(slots);

    // Rendered again: the first schedule's shifts, none of the second's.
    let off = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(off.status, StatusCode::OK);
    let off_body = off.text()?;
    assert!(
        off_body.contains(&shift_uid(primary, now + Duration::days(2))),
        "{off_body}"
    );
    assert!(
        !off_body.contains(&format!("oncall-{secondary}-")),
        "{off_body}"
    );
    assert_eq!(renders(), 3);

    // The layers change again and every slot is busy: that body is the last good one,
    // served stale and written down as shortened.
    layers_changed(&pool, primary).await?;
    state.config.set_now(Some(now + Duration::minutes(10)));
    let slots: Vec<_> =
        std::iter::from_fn(|| state.calendar_render_semaphore.try_acquire().ok()).collect();
    let stale = send(&router, Method::GET, &feed, &[], None).await?;
    drop(slots);
    assert_eq!(stale.status, StatusCode::OK);
    assert_eq!(stale.header("warning"), Some(STALE_WARNING_HEADER));
    assert_eq!(stale.text()?, off_body);
    assert_eq!(renders(), 3);
    let (fetches, client, shortened) =
        fetches_of(&state, CalendarFeedKind::OnCallUser, &feed).await?;
    assert_eq!((fetches, shortened), (3, true));
    assert_eq!(client.as_deref(), Some("Other"));

    // Off every schedule: an empty calendar that says why.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyScheduleLayerUser" SET "deletedAt" = NOW()
           WHERE "onCallDutyPolicyScheduleLayerId" = $1"#,
    )
    .bind(primary_layer)
    .execute(&pool)
    .await?;
    layers_changed(&pool, primary).await?;
    let none = ics_unfold(&send(&router, Method::GET, &feed, &[], None).await?.text()?);
    assert!(!none.contains("BEGIN:VEVENT"), "{none}");
    assert!(
        none.contains("You are not on any on-call schedule in this project right now."),
        "{none}"
    );

    pool.close().await;
    drop(database);
    Ok(())
}

/// A schedule or project feed that shows its gaps shows where nobody is on call though a
/// layer means to cover (`buildCoverageGapEvents`): here before a layer that starts in three
/// days; a feed that does not, and a personal feed, never do. On PostgreSQL.
#[tokio::test]
async fn a_shared_feed_shows_where_a_layer_means_to_cover_and_nobody_is_on_call() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let ola = oncall_member(&pool, project, "Ola Oncall", None).await?;
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    let starts = now + Duration::days(3);
    let (weekend, _) = schedule_with_layer(&pool, project, "Weekend", starts, &[ola]).await?;
    let state = feeds_on(&pool, now);
    let router = common::router(Arc::clone(&state));
    let (project_id, ola_id) = (project.to_string(), ola.to_string());
    let auth = user_headers(&ola_id, &project_id);
    let schedule = feed_path(
        &send_json(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{weekend}/publish"),
            &auth,
            &json!({}),
        )
        .await?,
    )?;
    let gap_uid = format!(
        "UID:oncall-gap-{weekend}-{}@oneuptime",
        dt(2026, 3, 8, 0, 0, 0)?.timestamp()
    );

    // Gaps not asked for: none.
    let plain = ics_unfold(
        &send(&router, Method::GET, &schedule, &[], None)
            .await?
            .text()?,
    );
    assert!(!plain.contains("oncall-gap-"), "{plain}");
    assert!(plain.contains(&shift_uid(weekend, starts)), "{plain}");

    // Asked for: from the window's start until the layer's first shift.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed" SET "includeCoverageGaps" = true
           WHERE "onCallDutyPolicyScheduleId" = $1"#,
    )
    .bind(weekend)
    .execute(&pool)
    .await?;
    let gaps = ics_unfold(
        &send(&router, Method::GET, &schedule, &[], None)
            .await?
            .text()?,
    );
    let gap = event_of(&gaps, &gap_uid)?;
    assert!(gap.contains("SUMMARY:No coverage · Weekend\r\n"), "{gap}");
    assert!(gap.contains("DTSTART:20260308T000000Z"), "{gap}");
    assert!(gap.contains("DTEND:20260313T120000Z"), "{gap}");
    let words = description_of(&gap)?;
    assert_eq!(
        words,
        format!("Nobody is on call for Weekend during this time, although a layer is meant to cover it.\nFix the rotation: https://oneuptime.com/dashboard/{project}/on-call-duty/schedules/{weekend}\nChanges appear after your calendar app next refreshes (Google Calendar: up to 24 h).")
    );
    // Only gaps of at least `minimumGapMinutes`: none of this one's five days here.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed" SET "minimumGapMinutes" = 10000
           WHERE "onCallDutyPolicyScheduleId" = $1"#,
    )
    .bind(weekend)
    .execute(&pool)
    .await?;
    let longer = send(&router, Method::GET, &schedule, &[], None)
        .await?
        .text()?;
    assert!(!longer.contains("oncall-gap-"), "{longer}");

    // A personal feed never shows gaps.
    let personal = feed_path(
        &send_json(
            &router,
            Method::POST,
            "/api/on-call-calendar/feed/rotate",
            &auth,
            &json!({}),
        )
        .await?,
    )?;
    let mine = send(&router, Method::GET, &personal, &[], None)
        .await?
        .text()?;
    assert!(!mine.contains("oncall-gap-"), "{mine}");
    assert!(mine.contains(&shift_uid(weekend, starts)), "{mine}");

    pool.close().await;
    drop(database);
    Ok(())
}

/// `POST /tool-import/upload` reads an Uptime Kuma backup at once and answers
/// the run it made, which waits to be reviewed by the person who uploaded it.
/// Neither the file nor a secret in it is kept.
#[tokio::test]
async fn an_uploaded_backup_answers_a_run_to_review_and_is_not_kept() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, user) = (Uuid::new_v4(), Uuid::new_v4());
    ensure_project(&pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Ann Archer', $2, $3, 1, 'System', now(), now())"#,
    )
    .bind(user)
    .bind(format!("ann-{}@example.test", user.simple()))
    .bind(format!("u-{}", user.simple()))
    .execute(&pool)
    .await?;
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    let router = common::router(Arc::new(state));
    let (project_id, user_id) = (project.to_string(), user.to_string());
    let owner = user_headers(&user_id, &project_id);
    let backup = json!({
        "version": "1.23.11",
        "notificationList": [{ "config": "{\"smtpPassword\":\"kuma-notification-secret\"}" }],
        "monitorList": [{
            "id": 7, "name": "Home page", "type": "http", "url": "https://example.com",
            "interval": 60, "active": true,
            "headers": "{\"Authorization\":\"Bearer kuma-header-secret\"}",
            "basic_auth_user": "ops", "basic_auth_pass": "kuma-sign-in-secret"
        }]
    });
    let answer = send_json(
        &router,
        Method::POST,
        "/api/tool-import/upload",
        &owner,
        &json!({ "source": "UptimeKuma", "fileName": "backup.json", "content": backup.to_string() }),
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let body = answer.json()?;
    let run_id = body["runId"].as_str().ok_or("the run's id")?;

    // The Dashboard asks for the run next, and shows what it would make.
    let path = format!("/api/tool-import/run/{run_id}");
    let run = send(&router, Method::GET, &path, &owner, None)
        .await?
        .json()?;
    assert_eq!(run["run"]["status"], "ReadyToReview", "{run}");
    assert_eq!(run["run"]["accountName"], "backup.json", "{run}");
    assert_eq!(run["plan"]["items"][0]["key"], "Monitor:7", "{run}");
    assert_eq!(run["plan"]["items"][0]["name"], "Home page", "{run}");

    let kept: Value =
        sqlx::query_scalar(r#"SELECT to_jsonb(r) FROM "ToolImportRun" r WHERE "_id" = $1::uuid"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;
    pool.close().await;
    drop(database);
    assert_eq!(kept["apiKey"], Value::Null);
    assert_eq!(kept["createdByUserId"], json!(user_id));
    for secret in [
        "kuma-notification-secret",
        "kuma-header-secret",
        "kuma-sign-in-secret",
    ] {
        assert!(!kept.to_string().contains(secret), "{secret} is kept");
    }
    Ok(())
}

/// `/my-shifts`'s window (`readMyShiftsWindow`): thirty days from now by default, moved into
/// what a feed can reach and cut to 120 days, never refused for that; refused in Node's
/// words for a date it cannot read or a `to` not after `from`.
#[test]
fn my_shifts_answers_nodes_window() -> TestResult {
    let now = dt(2026, 3, 10, 13, 0, 0)?;
    let window = |from: Option<&str>, to: Option<&str>| {
        my_shifts_window(
            from,
            to,
            now,
            i64::from(MAX_ON_CALL_PAST_DAYS),
            i64::from(MAX_ON_CALL_FUTURE_DAYS),
        )
    };
    assert_eq!(window(None, None), Ok((now, now + Duration::days(30))));
    assert_eq!(
        window(Some(" "), Some("")),
        Ok((now, now + Duration::days(30)))
    );
    assert_eq!(
        window(Some("2026-03-01T00:00:00.000Z"), None),
        Ok((dt(2026, 3, 1, 0, 0, 0)?, dt(2026, 3, 31, 0, 0, 0)?))
    );
    // Wider than 120 days: cut to 120.
    assert_eq!(
        window(Some("2026-03-10T13:00:00Z"), Some("2026-12-01T00:00:00Z")),
        Ok((now, now + Duration::days(120)))
    );
    // Further back than 60 days, or on past 180 days ahead: moved in.
    assert_eq!(
        window(Some("2025-01-01T00:00:00Z"), Some("2025-01-02T00:00:00Z")),
        Ok((now - Duration::days(60), now + Duration::days(-30)))
    );
    assert_eq!(
        window(Some("2500-01-01T00:00:00Z"), Some("2500-02-01T00:00:00Z")),
        Ok((now + Duration::days(179), now + Duration::days(180)))
    );
    for (from, to, refusal) in [
        (Some("next tuesday"), None, "from must be an ISO 8601 date."),
        (None, Some("soon"), "to must be an ISO 8601 date."),
        (
            Some("2026-03-12T00:00:00Z"),
            Some("2026-03-11T00:00:00Z"),
            "to must be after from.",
        ),
        (
            Some("2026-03-12T00:00:00Z"),
            Some("2026-03-12T00:00:00Z"),
            "to must be after from.",
        ),
    ] {
        assert_eq!(window(from, to), Err(refusal), "{from:?} {to:?}");
    }
    Ok(())
}

/// `/my-shifts` refuses as Node's route did: no session, someone not in the `tenantid`'s
/// project, a date it cannot read; and with no render slot it may take (half of them are
/// the feeds'), a 503 to come back in a minute.
#[tokio::test]
async fn my_shifts_refuses_in_nodes_words_and_leaves_the_feeds_half_the_render_slots() -> TestResult
{
    let state = Arc::new(PlatformDomainState::in_memory());
    let router = common::router(Arc::clone(&state));
    let project_id = Uuid::new_v4().to_string();
    let project = project_id.as_str();
    let mine = user_headers("the-member", project);
    let path = "/api/on-call-calendar/my-shifts";

    for (headers, uri, status, message) in [
        (
            api_key_headers(project),
            path.to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "A logged-in user is required.",
        ),
        (
            outsider_headers("not-a-member", project),
            path.to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "You are not authorized to access this project's data.",
        ),
        (
            mine.clone(),
            format!("{path}?from=yesterday"),
            StatusCode::BAD_REQUEST,
            "from must be an ISO 8601 date.",
        ),
        (
            mine.clone(),
            format!("{path}?from=2026-03-12T00:00:00Z&to=2026-03-11T00:00:00Z"),
            StatusCode::BAD_REQUEST,
            "to must be after from.",
        ),
    ] {
        let refused = send(&router, Method::GET, &uri, &headers, None).await?;
        assert_eq!(refused.status, status, "{message}");
        assert_eq!(refused.json()?["message"], message);
    }

    // Half the slots taken: none is left for a session.
    let taken = state.calendar_render_semaphore.try_acquire_many(2)?;
    let busy = send(&router, Method::GET, path, &mine, None).await?;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(busy.header("retry-after"), Some("60"));
    assert_eq!(
        busy.json()?["message"],
        "The calendar feed cannot be rendered right now. Please try again later."
    );
    assert_eq!(state.calendar_render_semaphore.available_permits(), 2);
    drop(taken);
    let one_taken = state.calendar_render_semaphore.try_acquire()?;
    let answered = send(&router, Method::GET, path, &mine, None).await?;
    assert_eq!(answered.status, StatusCode::OK);
    assert_eq!(answered.json()?["shifts"], json!([]));
    drop(one_taken);
    assert_eq!(state.calendar_render_semaphore.available_permits(), 4);
    Ok(())
}

/// Makes `user` a member of `project` too.
async fn join(pool: &sqlx::PgPool, project: Uuid, user: Uuid) -> TestResult<Uuid> {
    let membership = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "userId", "hasAcceptedInvitation",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, true, 1, 'System', now(), now())"#,
    )
    .bind(membership)
    .bind(project)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(membership)
}

/// `/my-shifts` of a session, without a `tenantid` when `project` is `None`.
async fn my_shifts(
    router: &axum::Router,
    user: Uuid,
    project: Option<Uuid>,
    query: &str,
) -> TestResult<Value> {
    let user = user.to_string();
    let project = project.map(|project| project.to_string());
    let headers = match &project {
        Some(project) => user_headers(&user, project),
        None => vec![("authorization", bearer(&user))],
    };
    let answer = send(
        router,
        Method::GET,
        &format!("/api/on-call-calendar/my-shifts{query}"),
        &headers,
        None,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
    answer.json()
}

/// The start of each shift `answer` gives, by schedule.
fn starts_of(answer: &Value) -> TestResult<Vec<(String, String)>> {
    answer["shifts"]
        .as_array()
        .ok_or("no shifts")?
        .iter()
        .map(|shift| {
            Ok((
                shift["scheduleName"]
                    .as_str()
                    .ok_or("no schedule")?
                    .to_string(),
                shift["start"].as_str().ok_or("no start")?.to_string(),
            ))
        })
        .collect()
}

/// A person on a schedule's layer is answered their shifts between `from` and `to`, the
/// current one and those to come, in Node's shape (`MaterializedShiftJson`, with Node's
/// content hash), from the Dashboard's project or, without one, from every project they are
/// a member of; someone on no layer, and someone who left the project, none. On PostgreSQL,
/// with the rows Node keeps.
#[tokio::test]
async fn my_shifts_are_a_persons_shifts_to_come_from_the_layers_in_nodes_shape() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    ensure_project(&pool, first).await?;
    ensure_project(&pool, second).await?;
    let ola = oncall_member(&pool, first, "Ola Oncall", Some("Europe/Oslo")).await?;
    let vic = oncall_member(&pool, first, "Vic Standby", None).await?;
    let pat = oncall_member(&pool, first, "Pat Offroster", None).await?;
    join(&pool, second, ola).await?;
    let now = dt(2026, 3, 10, 13, 0, 0)?;
    // Ola and Vic take a day each at noon, Ola from thirty days ago: Ola has today's.
    let (primary, weekdays) = schedule_with_layer(
        &pool,
        first,
        "Primary",
        dt(2026, 2, 8, 12, 0, 0)?,
        &[ola, vic],
    )
    .await?;
    // Ola alone on another project's schedule, a day at a time from 18:00.
    let (secondary, _) = schedule_with_layer(
        &pool,
        second,
        "Secondary",
        dt(2026, 2, 8, 18, 0, 0)?,
        &[ola],
    )
    .await?;
    let state = feeds_on(&pool, now);
    let router = common::router(Arc::clone(&state));
    let until = "?to=2026-03-14T13:00:00.000Z";

    // From the Dashboard: Primary's alone, today's (started) and those to come.
    let dashboard = my_shifts(&router, ola, Some(first), until).await?;
    assert_eq!(dashboard["truncated"], json!(false));
    assert_eq!(dashboard["generatedAt"], json!("2026-03-10T13:00:00.000Z"));
    assert_eq!(
        starts_of(&dashboard)?,
        [
            "2026-03-10T12:00:00.000Z",
            "2026-03-12T12:00:00.000Z",
            "2026-03-14T12:00:00.000Z"
        ]
        .map(|start| ("Primary".to_string(), start.to_string()))
    );
    let today = &dashboard["shifts"][0];
    let start = dt(2026, 3, 10, 12, 0, 0)?;
    let hashed = format!(
        r#"{{"scheduleId":"{primary}","scheduleName":"Primary","scheduleTimezone":"UTC","projectName":"Project","userId":"{ola}","userName":"Ola Oncall","start":"2026-03-10T12:00:00.000Z","end":"2026-03-11T12:00:00.000Z","coverageSeconds":86400,"layerId":"{weekdays}","layerName":"Weekdays","override":null,"policyVariantOf":null,"policies":[]}}"#
    );
    let last_modified_at = today["lastModifiedAt"].as_str().ok_or("lastModifiedAt")?;
    assert!(
        DateTime::parse_from_rfc3339(last_modified_at).is_ok() && last_modified_at.ends_with('Z'),
        "{last_modified_at}"
    );
    assert_eq!(
        today,
        &json!({
            "shiftKey": format!("{primary}:{}", start.timestamp()),
            "contentHash": hex::encode(Sha256::digest(hashed.as_bytes())),
            "projectId": first.to_string(),
            "projectName": "Project",
            "scheduleId": primary.to_string(),
            "scheduleName": "Primary",
            "scheduleTimezone": "UTC",
            "userId": ola.to_string(),
            "userName": "Ola Oncall",
            "start": "2026-03-10T12:00:00.000Z",
            "end": "2026-03-11T12:00:00.000Z",
            "coverageSeconds": 86400,
            "layerId": weekdays.to_string(),
            "layerName": "Weekdays",
            "policies": [],
            "isPast": true,
            "lastModifiedAt": last_modified_at,
            "shiftConfigVersion": today["shiftConfigVersion"].as_i64().ok_or("version")?,
        })
    );
    assert_eq!(dashboard["shifts"][1]["isPast"], json!(false));

    // From the mobile app, with no project: every project Ola is a member of, by start.
    let everywhere = my_shifts(&router, ola, None, until).await?;
    let primary_day = |day: u32| {
        (
            "Primary".to_string(),
            format!("2026-03-{day:02}T12:00:00.000Z"),
        )
    };
    let secondary_day = |day: u32| {
        (
            "Secondary".to_string(),
            format!("2026-03-{day:02}T18:00:00.000Z"),
        )
    };
    assert_eq!(
        starts_of(&everywhere)?,
        vec![
            secondary_day(9),
            primary_day(10),
            secondary_day(10),
            secondary_day(11),
            primary_day(12),
            secondary_day(12),
            secondary_day(13),
            primary_day(14),
        ]
    );
    assert_eq!(
        everywhere["shifts"][0]["scheduleId"],
        json!(secondary.to_string())
    );
    assert_eq!(
        everywhere["shifts"][0]["projectId"],
        json!(second.to_string())
    );

    // Someone on no layer has none, from either.
    for project in [Some(first), None] {
        assert_eq!(
            my_shifts(&router, pat, project, "").await?["shifts"],
            json!([])
        );
    }

    // Vic has theirs until they leave the project; after, none of it, though the layer
    // still names them.
    let vic_days = starts_of(&my_shifts(&router, vic, None, until).await?)?;
    assert_eq!(vic_days, vec![primary_day(11), primary_day(13)]);
    sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = $1"#)
        .bind(vic)
        .execute(&pool)
        .await?;
    assert_eq!(
        my_shifts(&router, vic, None, until).await?["shifts"],
        json!([])
    );

    pool.close().await;
    drop(database);
    Ok(())
}

/// The settings of the feed status `path` answers, or of the rotate or publish it answers.
async fn feed_settings(
    router: &axum::Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
) -> TestResult<Value> {
    let answer = match method {
        Method::POST => send_json(router, method, path, headers, &json!({})).await?,
        _ => send(router, method, path, headers, None).await?,
    };
    assert_eq!(answer.status, StatusCode::OK, "{path}: {:?}", answer.text());
    Ok(answer.json()?["settings"].clone())
}

/// Every feed status gives its feed's settings for its kind as Node's did (`buildFeedStatus`):
/// before the feed exists, those a new one starts with (`defaultSettings`); once its row is
/// changed, the changed ones, in its status and in the answer to rotating it. On PostgreSQL.
#[tokio::test]
async fn a_feed_status_gives_its_feeds_settings_for_its_kind() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let ola = oncall_member(&pool, project, "Ola Oncall", None).await?;
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    let (primary, _) =
        schedule_with_layer(&pool, project, "Primary", now - Duration::days(30), &[ola]).await?;
    let router = common::router(feeds_on(&pool, now));
    let (project_id, ola_id) = (project.to_string(), ola.to_string());
    let auth = user_headers(&ola_id, &project_id);
    let personal = "/api/on-call-calendar/feed";
    let schedule = format!("/api/on-call-calendar/schedule-feed/{primary}");
    let shared = "/api/on-call-calendar/project-feed";

    // None exists yet: the settings a new one starts with.
    let shared_defaults = json!({
        "includeCoverageGaps": false,
        "minimumGapMinutes": 60,
        "pastDays": 2,
        "futureDays": 90,
        "rotateWhenMemberLeaves": false,
    });
    assert_eq!(
        feed_settings(&router, Method::GET, &format!("{personal}/current"), &auth).await?,
        json!({"includeCoveringShifts": true, "pastDays": 2, "futureDays": 90})
    );
    for path in [&schedule, shared] {
        assert_eq!(
            feed_settings(&router, Method::GET, &format!("{path}/current"), &auth).await?,
            shared_defaults
        );
    }

    // Each made, then changed on its row.
    for path in [
        format!("{personal}/rotate"),
        format!("{schedule}/publish"),
        format!("{shared}/publish"),
    ] {
        send_json(&router, Method::POST, &path, &auth, &json!({})).await?;
    }
    for change in [
        r#"UPDATE "UserOnCallCalendarFeed" SET "includeCoveringShifts" = false,
               "pastDays" = 7, "futureDays" = 30 WHERE "projectId" = $1"#,
        r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed" SET "includeCoverageGaps" = true,
               "minimumGapMinutes" = 15, "rotateWhenMemberLeaves" = true, "pastDays" = 1,
               "futureDays" = 14 WHERE "projectId" = $1"#,
        r#"UPDATE "ProjectOnCallCalendarFeed" SET "includeCoverageGaps" = true,
               "minimumGapMinutes" = 120, "pastDays" = 0, "futureDays" = 180
           WHERE "projectId" = $1"#,
    ] {
        let changed = sqlx::query(change).bind(project).execute(&pool).await?;
        assert_eq!(changed.rows_affected(), 1, "{change}");
    }
    let mine = json!({"includeCoveringShifts": false, "pastDays": 7, "futureDays": 30});
    let the_schedules = json!({
        "includeCoverageGaps": true,
        "minimumGapMinutes": 15,
        "pastDays": 1,
        "futureDays": 14,
        "rotateWhenMemberLeaves": true,
    });
    let the_projects = json!({
        "includeCoverageGaps": true,
        "minimumGapMinutes": 120,
        "pastDays": 0,
        "futureDays": 180,
        "rotateWhenMemberLeaves": false,
    });
    for (path, expected) in [
        (personal.to_string(), &mine),
        (schedule.clone(), &the_schedules),
        (shared.to_string(), &the_projects),
    ] {
        for (method, action) in [(Method::GET, "current"), (Method::POST, "rotate")] {
            assert_eq!(
                &feed_settings(&router, method, &format!("{path}/{action}"), &auth).await?,
                expected,
                "{path}/{action}"
            );
        }
    }

    pool.close().await;
    drop(database);
    Ok(())
}

/// Helper building a Postgres-backed `PlatformDomainState` with explicit `HOST` and `HTTP_PROTOCOL`.
fn feeds_on_host(
    pool: &sqlx::PgPool,
    now: DateTime<Utc>,
    host: &str,
    http_protocol: &str,
) -> Arc<PlatformDomainState> {
    let config = PlatformConfig {
        is_billing_enabled: false,
        host: host.to_string(),
        http_protocol: http_protocol.to_string(),
        ..PlatformConfig::default()
    };
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    state.config.set_now(Some(now));
    state
}

/// Regression (#15937): every on-call and maintenance calendar feed status (`/current`,
/// `/rotate`, `/publish`, absent and refused) returns Node's `urls` (`https`, `webcal`,
/// `googleAdd`), `hostWarning`, `protocolWarning`, `privateHost`, full absent fields, and
/// `toISOString`-formatted timestamps for public, private, and loopback `HOST` configs.
#[tokio::test]
async fn feed_status_returns_node_urls_warnings_absent_fields_and_iso_dates() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let ola = oncall_member(&pool, project, "Ola Oncall", None).await?;
    let now = dt(2026, 3, 10, 12, 0, 0)?;
    let (primary, _) =
        schedule_with_layer(&pool, project, "Primary", now - Duration::days(30), &[ola]).await?;

    let (project_id, ola_id) = (project.to_string(), ola.to_string());
    let auth = user_headers(&ola_id, &project_id);
    let restricted = labelled_member_headers("restricted-reader", &project_id, "ProjectMember");
    let personal = "/api/on-call-calendar/feed";
    let schedule = format!("/api/on-call-calendar/schedule-feed/{primary}");
    let shared = "/api/on-call-calendar/project-feed";
    let maint = "/api/scheduled-maintenance-calendar/project-feed";

    // 1. Public HTTPS installation: no warnings, full absent fields, then full URLs + ISO millis.
    let public_router = common::router(feeds_on_host(&pool, now, "oneuptime.example.com", "https"));

    let expected_personal_absent = json!({
        "exists": false,
        "feedId": Value::Null,
        "isEnabled": false,
        "needsRegeneration": false,
        "tokenHint": Value::Null,
        "rotatedAt": Value::Null,
        "previousTokenExpiresAt": Value::Null,
        "lastFetchedAt": Value::Null,
        "lastFetchedClient": Value::Null,
        "fetchCount": 0,
        "lastRenderTruncated": false,
        "settings": {
            "includeCoveringShifts": true,
            "pastDays": 2,
            "futureDays": 90,
        },
        "urls": Value::Null,
        "hostWarning": Value::Null,
        "protocolWarning": Value::Null,
        "privateHost": Value::Null,
    });
    assert_eq!(
        send(
            &public_router,
            Method::GET,
            &format!("{personal}/current"),
            &auth,
            None,
        )
        .await?
        .json()?,
        expected_personal_absent
    );

    let expected_shared_absent = json!({
        "exists": false,
        "feedId": Value::Null,
        "isEnabled": false,
        "needsRegeneration": false,
        "tokenHint": Value::Null,
        "rotatedAt": Value::Null,
        "previousTokenExpiresAt": Value::Null,
        "lastFetchedAt": Value::Null,
        "lastFetchedClient": Value::Null,
        "fetchCount": 0,
        "lastRenderTruncated": false,
        "settings": {
            "includeCoverageGaps": false,
            "minimumGapMinutes": 60,
            "pastDays": 2,
            "futureDays": 90,
            "rotateWhenMemberLeaves": false,
        },
        "urls": Value::Null,
        "hostWarning": Value::Null,
        "protocolWarning": Value::Null,
        "privateHost": Value::Null,
    });
    for path in [&schedule, shared] {
        assert_eq!(
            send(
                &public_router,
                Method::GET,
                &format!("{path}/current"),
                &auth,
                None,
            )
            .await?
            .json()?,
            expected_shared_absent,
            "{path}/current"
        );
    }

    assert_eq!(
        send(
            &public_router,
            Method::GET,
            &format!("{maint}/current"),
            &auth,
            None,
        )
        .await?
        .json()?,
        json!({
            "exists": false,
            "feedId": Value::Null,
            "isEnabled": false,
            "needsRegeneration": false,
            "tokenHint": Value::Null,
            "rotatedAt": Value::Null,
            "previousTokenExpiresAt": Value::Null,
            "lastFetchedAt": Value::Null,
            "lastFetchedClient": Value::Null,
            "fetchCount": 0,
            "lastRenderTruncated": false,
            "settings": {
                "pastDays": 90,
                "futureDays": 365,
            },
            "urls": Value::Null,
            "hostWarning": Value::Null,
            "protocolWarning": Value::Null,
            "privateHost": Value::Null,
            "refusedReason": Value::Null,
        })
    );

    // Mint/publish every feed on the public HTTPS install, rotate once more so
    // previousTokenExpiresAt is set, and fetch once so lastFetchedAt is populated.
    for (base_path, action, expected_prefix, expected_suffix) in [
        (
            personal,
            "rotate",
            "/api/on-call-calendar/user/",
            "/shifts.ics",
        ),
        (
            schedule.as_str(),
            "publish",
            "/api/on-call-calendar/schedule/",
            "/schedule.ics",
        ),
        (
            shared,
            "publish",
            "/api/on-call-calendar/project/",
            "/project.ics",
        ),
        (
            maint,
            "publish",
            "/api/scheduled-maintenance-calendar/project/",
            "/maintenance.ics",
        ),
    ] {
        let first = send_json(
            &public_router,
            Method::POST,
            &format!("{base_path}/{action}"),
            &auth,
            &json!({}),
        )
        .await?;
        assert_eq!(first.status, StatusCode::OK, "{base_path}/{action}");
        let second = send_json(
            &public_router,
            Method::POST,
            &format!("{base_path}/rotate"),
            &auth,
            &json!({}),
        )
        .await?;
        assert_eq!(second.status, StatusCode::OK, "{base_path}/rotate");
        let rotated_json = second.json()?;
        let https_url = rotated_json["urls"]["https"]
            .as_str()
            .ok_or("urls.https missing")?;
        let webcal_url = rotated_json["urls"]["webcal"]
            .as_str()
            .ok_or("urls.webcal missing")?;
        let google_add = rotated_json["urls"]["googleAdd"]
            .as_str()
            .ok_or("urls.googleAdd missing")?;

        assert!(
            https_url.starts_with(&format!("https://oneuptime.example.com{expected_prefix}")),
            "{https_url}"
        );
        assert!(https_url.ends_with(expected_suffix), "{https_url}");
        assert_eq!(
            webcal_url,
            https_url.replacen("https://", "webcal://", 1),
            "webcal must differ only in scheme and never use webcals://"
        );
        assert!(!webcal_url.starts_with("webcals://"));
        assert_eq!(
            google_add,
            format!(
                "{GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX}{}",
                encode_uri_component(webcal_url)
            )
        );
        assert_eq!(rotated_json["hostWarning"], Value::Null);
        assert_eq!(rotated_json["protocolWarning"], Value::Null);
        assert_eq!(rotated_json["privateHost"], Value::Null);
        assert_eq!(rotated_json["rotatedAt"], json!("2026-03-10T12:00:00.000Z"));
        assert_eq!(
            rotated_json["previousTokenExpiresAt"],
            json!("2026-04-09T12:00:00.000Z")
        );

        // Trigger a public fetch so lastFetchedAt and lastFetchedClient are recorded.
        let rel_path = https_url
            .strip_prefix("https://oneuptime.example.com")
            .ok_or("strip origin")?;
        let fetched = send(
            &public_router,
            Method::GET,
            rel_path,
            &[("user-agent", "Google-Calendar-Importer")],
            None,
        )
        .await?;
        assert_eq!(fetched.status, StatusCode::OK, "{rel_path}");

        let current_json = send(
            &public_router,
            Method::GET,
            &format!("{base_path}/current"),
            &auth,
            None,
        )
        .await?
        .json()?;
        assert_eq!(current_json["urls"], rotated_json["urls"]);
        assert_eq!(current_json["rotatedAt"], json!("2026-03-10T12:00:00.000Z"));
        assert_eq!(
            current_json["previousTokenExpiresAt"],
            json!("2026-04-09T12:00:00.000Z")
        );
        assert_eq!(
            current_json["lastFetchedAt"],
            json!("2026-03-10T12:00:00.000Z")
        );
        assert_eq!(current_json["lastFetchedClient"], json!("Google Calendar"));
        assert_eq!(current_json["fetchCount"], json!(1));
        assert_eq!(current_json["hostWarning"], Value::Null);
        assert_eq!(current_json["protocolWarning"], Value::Null);
        assert_eq!(current_json["privateHost"], Value::Null);
    }

    // 2. Private HTTP installation: privateHost + protocolWarning on every endpoint, normalized URLs.
    let private_router = common::router(feeds_on_host(
        &pool,
        now,
        "http://oneuptime.internal:8080/",
        "http",
    ));
    for (path, expected_proto_warning) in [
        (format!("{personal}/current"), ON_CALL_PROTOCOL_WARNING),
        (format!("{schedule}/current"), ON_CALL_PROTOCOL_WARNING),
        (format!("{shared}/current"), ON_CALL_PROTOCOL_WARNING),
        (format!("{maint}/current"), MAINTENANCE_PROTOCOL_WARNING),
    ] {
        let status = send(&private_router, Method::GET, &path, &auth, None)
            .await?
            .json()?;
        assert_eq!(status["hostWarning"], Value::Null, "{path}");
        assert_eq!(
            status["protocolWarning"],
            json!(expected_proto_warning),
            "{path}"
        );
        assert_eq!(status["privateHost"], json!("oneuptime.internal"), "{path}");
        let https_url = status["urls"]["https"].as_str().ok_or("https")?;
        let webcal_url = status["urls"]["webcal"].as_str().ok_or("webcal")?;
        let google_add = status["urls"]["googleAdd"].as_str().ok_or("googleAdd")?;
        assert!(
            https_url.starts_with("http://oneuptime.internal:8080/api/"),
            "{https_url}"
        );
        assert!(
            webcal_url.starts_with("webcal://oneuptime.internal:8080/api/"),
            "{webcal_url}"
        );
        assert!(!webcal_url.starts_with("webcals://"));
        assert_eq!(
            google_add,
            format!(
                "{GOOGLE_CALENDAR_SUBSCRIBE_URL_PREFIX}{}",
                encode_uri_component(webcal_url)
            )
        );
    }

    // Refused project feeds carry full absent-status fields (and warnings per Node's rules).
    let refused_oncall = send(
        &private_router,
        Method::GET,
        &format!("{shared}/current"),
        &restricted,
        None,
    )
    .await?
    .json()?;
    assert_eq!(refused_oncall["exists"], json!(false));
    assert_eq!(refused_oncall["rotatedAt"], Value::Null);
    assert_eq!(refused_oncall["fetchCount"], json!(0));
    assert_eq!(refused_oncall["lastRenderTruncated"], json!(false));
    assert_eq!(refused_oncall["privateHost"], json!("oneuptime.internal"));
    assert_eq!(
        refused_oncall["protocolWarning"],
        json!(ON_CALL_PROTOCOL_WARNING)
    );
    assert!(refused_oncall["refusedReason"].as_str().is_some());

    let refused_maint = send(
        &private_router,
        Method::GET,
        &format!("{maint}/current"),
        &restricted,
        None,
    )
    .await?
    .json()?;
    assert_eq!(refused_maint["exists"], json!(false));
    assert_eq!(refused_maint["rotatedAt"], Value::Null);
    assert_eq!(refused_maint["fetchCount"], json!(0));
    assert_eq!(refused_maint["hostWarning"], Value::Null);
    assert_eq!(refused_maint["protocolWarning"], Value::Null);
    assert_eq!(refused_maint["privateHost"], Value::Null);
    assert_eq!(
        refused_maint["refusedReason"],
        json!("You can see only some of this project's maintenance events, so its calendar link, which shows every event, is not yours to use. Ask a Project Admin for access to every event.")
    );

    // 3. Loopback HTTP installation: hostWarning fires, privateHost stays null (never double-warned).
    let loopback_router = common::router(feeds_on_host(&pool, now, "localhost:3002", "http"));
    let loopback_status = send(
        &loopback_router,
        Method::GET,
        &format!("{personal}/current"),
        &auth,
        None,
    )
    .await?
    .json()?;
    assert_eq!(loopback_status["hostWarning"], json!(HOST_WARNING));
    assert_eq!(
        loopback_status["protocolWarning"],
        json!(ON_CALL_PROTOCOL_WARNING)
    );
    assert_eq!(loopback_status["privateHost"], Value::Null);

    pool.close().await;
    drop(database);
    Ok(())
}

/// `#15929`: A project's maintenance calendar link renders through Node's
/// `TeamMaintenanceCalendar` + `MaintenanceCalendar.render` (Team audience) over real
/// PostgreSQL rows: project name, PRODID, 90-day-back to end-of-365th-day-ahead window,
/// Markdown-to-plain-text descriptions, state name, called-off detection (including custom
/// in-progress states), affected monitors, status pages, naturally-sorted labels, dashboard
/// URL, `SEQUENCE`, `TRANSP:TRANSPARENT`, empty-calendar reasons, and truncation note.
#[tokio::test]
async fn maintenance_calendar_feed_matches_node_on_postgres() -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = dt(2026, 10, 15, 10, 20, 0)?;
    let project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    sqlx::query(r#"UPDATE "Project" SET "name" = 'Acme Production' WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // States: Scheduled(1) -> Ongoing(2) -> Verifying(3, custom in-progress) -> Ended(4) -> Completed(5)
    let st_sched = Uuid::new_v4();
    let st_ongoing = Uuid::new_v4();
    let st_verifying = Uuid::new_v4();
    let st_ended = Uuid::new_v4();
    let st_completed = Uuid::new_v4();
    for (id, name, slug, order, sched, ongoing, ended, resolved) in [
        (
            st_sched,
            "Scheduled",
            "scheduled",
            1i16,
            true,
            false,
            false,
            false,
        ),
        (
            st_ongoing, "Ongoing", "ongoing", 2, false, true, false, false,
        ),
        (
            st_verifying,
            "Verifying",
            "verifying",
            3,
            false,
            false,
            false,
            false,
        ),
        (st_ended, "Ended", "ended", 4, false, false, true, false),
        (
            st_completed,
            "Completed",
            "completed",
            5,
            false,
            false,
            false,
            true,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
                   ("_id", "projectId", "name", "slug", "color", "order",
                    "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState", "version")
               VALUES ($1, $2, $3, $4, '#000000', $5, $6, $7, $8, $9, 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(order)
        .bind(sched)
        .bind(ongoing)
        .bind(ended)
        .bind(resolved)
        .execute(&pool)
        .await?;
    }

    // MonitorStatus, Monitors, StatusPage, Labels
    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
               ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "version")
           VALUES ($1, $2, 'Operational', 'operational', '#00cc00', TRUE, 1, 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let mon_api = Uuid::new_v4();
    let mon_web = Uuid::new_v4();
    for (id, name, slug) in [(mon_api, "API", "api"), (mon_web, "Website", "website")] {
        sqlx::query(
            r#"INSERT INTO "Monitor"
                   ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
               VALUES ($1, $2, $3, $4, 'Website', $5, 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(mon_status)
        .execute(&pool)
        .await?;
    }
    let sp_public = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'Public status', 'public-status', 1)"#,
    )
    .bind(sp_public)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let lbl_10 = Uuid::new_v4();
    let lbl_2 = Uuid::new_v4();
    let lbl_1 = Uuid::new_v4();
    for (id, name, slug) in [
        (lbl_10, "10. Owner", "10-owner"),
        (lbl_2, "2. SubCategory", "2-subcategory"),
        (lbl_1, "1. Category", "1-category"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ($1, $2, $3, $4, '#111111', 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    // Event 1: Scheduled, with Markdown, monitors, status page, labels, version=3.
    let ev_active = Uuid::parse_str("6c1f8e2a-4b3d-4e5f-8a9b-0c1d2e3f4a5b")?;
    let ev_active_created = dt(2026, 10, 10, 12, 0, 0)?;
    let ev_active_updated = dt(2026, 10, 12, 9, 30, 0)?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "projectId", "title", "description", "slug",
                "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Database upgrade',
                   'We move to **Postgres 18**. See [the runbook](https://example.com/rb).',
                   'db-upgrade', $3, $4, $5, $6, $7, 3)"#,
    )
    .bind(ev_active)
    .bind(project_id)
    .bind(st_sched)
    .bind(dt(2026, 10, 20, 22, 0, 0)?)
    .bind(dt(2026, 10, 21, 1, 0, 0)?)
    .bind(ev_active_created)
    .bind(ev_active_updated)
    .execute(&pool)
    .await?;
    for mon in [mon_api, mon_web] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
               VALUES ($1, $2)"#,
        )
        .bind(ev_active)
        .bind(mon)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
           VALUES ($1, $2)"#,
    )
    .bind(ev_active)
    .bind(sp_public)
    .execute(&pool)
    .await?;
    for lbl in [lbl_10, lbl_2, lbl_1] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceLabel" ("scheduledMaintenanceId", "labelId")
               VALUES ($1, $2)"#,
        )
        .bind(ev_active)
        .bind(lbl)
        .execute(&pool)
        .await?;
    }

    // Event 2: Called off (Scheduled -> Completed without ever entering Ongoing/Verifying).
    let ev_cancelled = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "projectId", "title", "description", "slug",
                "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Cancelled work', 'No longer needed.', 'cancelled-work',
                   $3, $4, $5, $6, $6, 2)"#,
    )
    .bind(ev_cancelled)
    .bind(project_id)
    .bind(st_completed)
    .bind(dt(2026, 10, 25, 10, 0, 0)?)
    .bind(dt(2026, 10, 25, 11, 0, 0)?)
    .bind(dt(2026, 10, 11, 8, 0, 0)?)
    .execute(&pool)
    .await?;
    for (st, at) in [
        (st_sched, dt(2026, 10, 10, 8, 0, 0)?),
        (st_completed, dt(2026, 10, 11, 8, 0, 0)?),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStateTimeline"
                   ("_id", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId",
                    "startsAt", "version")
               VALUES ($1, $2, $3, $4, $5, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ev_cancelled)
        .bind(st)
        .bind(at)
        .execute(&pool)
        .await?;
    }

    // Event 3: Completed AFTER entering custom in-progress state Verifying (NOT called off).
    let ev_completed_real = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "projectId", "title", "description", "slug",
                "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Completed after verify', NULL, 'completed-verify',
                   $3, $4, $5, $6, $6, 1)"#,
    )
    .bind(ev_completed_real)
    .bind(project_id)
    .bind(st_completed)
    .bind(dt(2026, 10, 1, 10, 0, 0)?)
    .bind(dt(2026, 10, 1, 11, 0, 0)?)
    .bind(dt(2026, 10, 1, 11, 5, 0)?)
    .execute(&pool)
    .await?;
    for (st, at) in [
        (st_sched, dt(2026, 9, 30, 10, 0, 0)?),
        (st_verifying, dt(2026, 10, 1, 10, 0, 0)?),
        (st_completed, dt(2026, 10, 1, 11, 0, 0)?),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStateTimeline"
                   ("_id", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId",
                    "startsAt", "version")
               VALUES ($1, $2, $3, $4, $5, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ev_completed_real)
        .bind(st)
        .bind(at)
        .execute(&pool)
        .await?;
    }

    // Event 4: On day +365 at 23:30Z (inside Node's today + 366d window; old midnight + 365d missed it!).
    let ev_day_365 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "projectId", "title", "description", "slug",
                "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Year-ahead work', NULL, 'year-ahead',
                   $3, $4, $5, $6, $6, 1)"#,
    )
    .bind(ev_day_365)
    .bind(project_id)
    .bind(st_sched)
    .bind(dt(2027, 10, 15, 23, 30, 0)?)
    .bind(dt(2027, 10, 16, 0, 30, 0)?)
    .bind(dt(2026, 10, 10, 12, 0, 0)?)
    .execute(&pool)
    .await?;

    // Event 5: Out of window (day +366 at 00:00:01Z) — excluded.
    let ev_outside = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
               ("_id", "projectId", "title", "description", "slug",
                "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
                "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Too far ahead', NULL, 'too-far',
                   $3, $4, $5, $6, $6, 1)"#,
    )
    .bind(ev_outside)
    .bind(project_id)
    .bind(st_sched)
    .bind(dt(2027, 10, 16, 0, 0, 1)?)
    .bind(dt(2027, 10, 16, 1, 0, 1)?)
    .bind(dt(2026, 10, 10, 12, 0, 0)?)
    .execute(&pool)
    .await?;

    let state = feeds_on_host(&pool, now, "oneuptime.example.com", "https");
    let router = common::router(Arc::clone(&state));
    let user_id_str = Uuid::new_v4().to_string();
    let project_id_str = project_id.to_string();
    let auth = user_headers(&user_id_str, &project_id_str);

    let published = send_json(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/publish",
        &auth,
        &json!({}),
    )
    .await?
    .json()?;
    let feed_path = published["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/api").nth(1))
        .map(|p| format!("/api{p}"))
        .ok_or("maintenance feed path")?;

    let resp = send(&router, Method::GET, &feed_path, &[], None).await?;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        resp.header("content-disposition"),
        Some("inline; filename=\"maintenance.ics\"")
    );
    let unfolded = ics_unfold(&resp.text()?);

    // Calendar headers match Node byte-for-byte.
    assert!(unfolded.contains("PRODID:-//OneUptime//Scheduled Maintenance//EN\r\n"));
    assert!(unfolded.contains("NAME:Acme Production · Maintenance\r\n"));
    assert!(unfolded.contains("X-WR-CALNAME:Acme Production · Maintenance\r\n"));
    assert!(unfolded.contains("X-WR-TIMEZONE:UTC\r\n"));
    assert!(unfolded.contains("REFRESH-INTERVAL;VALUE=DURATION:PT1H\r\n"));
    assert!(unfolded.contains("X-PUBLISHED-TTL:PT1H\r\n"));
    assert!(unfolded.contains("LAST-MODIFIED:20261012T093000Z\r\n"));

    // Event 1 lines: UID, SEQUENCE:2, Markdown->plain text, Status, Affects, Status pages,
    // Details URL, URL property, STATUS:CONFIRMED, TRANSP:TRANSPARENT, naturally-sorted CATEGORIES.
    let expected_url = format!(
        "https://oneuptime.example.com/dashboard/{project_id}/scheduled-maintenance-events/{ev_active}"
    );
    assert!(unfolded.contains(&format!(
        "UID:scheduled-maintenance-{ev_active}@oneuptime\r\n"
    )));
    assert!(unfolded.contains("SEQUENCE:2\r\n"));
    assert!(unfolded.contains(&format!(
        "DESCRIPTION:We move to Postgres 18. See the runbook.\\n\\nStatus: Scheduled\\nAffects: API\\, Website\\nStatus pages: Public status\\nDetails: {expected_url}\r\n"
    )), "{unfolded}");
    assert!(unfolded.contains(&format!("URL:{expected_url}\r\n")));
    assert!(unfolded.contains("TRANSP:TRANSPARENT\r\n"));
    assert!(!unfolded.contains("TRANSP:OPAQUE"));
    assert!(unfolded.contains("CATEGORIES:1. Category,2. SubCategory,10. Owner\r\n"));

    // Event 2 (called off): STATUS:CANCELLED and leading called-off sentence.
    let cancelled_block = unfolded
        .split("BEGIN:VEVENT\r\n")
        .find(|block| block.contains("SUMMARY:Cancelled work\r\n"))
        .ok_or("cancelled event block")?;
    assert!(
        cancelled_block.contains("STATUS:CANCELLED\r\n"),
        "{cancelled_block}"
    );
    assert!(
        cancelled_block.contains("DESCRIPTION:This maintenance was called off.\\n\\nNo longer needed.\\n\\nStatus: Completed\\nDetails:"),
        "{cancelled_block}"
    );

    // Event 3 (completed after Verifying): STATUS:CONFIRMED, no called-off line.
    let verified_block = unfolded
        .split("BEGIN:VEVENT\r\n")
        .find(|block| block.contains("SUMMARY:Completed after verify\r\n"))
        .ok_or("verified event block")?;
    assert!(
        verified_block.contains("STATUS:CONFIRMED\r\n"),
        "{verified_block}"
    );
    assert!(!verified_block.contains("called off"), "{verified_block}");

    // Event 4 (+365d 23:30Z) included; Event 5 (+366d 00:00:01Z) excluded.
    assert!(unfolded.contains("SUMMARY:Year-ahead work\r\n"));
    assert!(!unfolded.contains("SUMMARY:Too far ahead\r\n"));

    // Rotate link -> old link within 30d grace serves empty calendar with TEAM_CALENDAR_REPLACED_REASON.
    let _rotated = send_json(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/rotate",
        &auth,
        &json!({}),
    )
    .await?
    .json()?;
    let replaced_resp = send(&router, Method::GET, &feed_path, &[], None).await?;
    assert_eq!(replaced_resp.status, StatusCode::OK);
    let replaced_unfolded = ics_unfold(&replaced_resp.text()?);
    assert!(!replaced_unfolded.contains("BEGIN:VEVENT"));
    assert!(!replaced_unfolded.contains("LAST-MODIFIED:"));
    assert!(replaced_unfolded.contains("NAME:Acme Production · Maintenance\r\n"));
    assert!(
        replaced_unfolded.contains(&ics_escape_text(TEAM_CALENDAR_REPLACED_REASON)),
        "{replaced_unfolded}"
    );

    // Disable feed -> current link serves empty calendar with TEAM_CALENDAR_TURNED_OFF_REASON.
    sqlx::query(
        r#"UPDATE "ScheduledMaintenanceCalendarFeed" SET "isEnabled" = FALSE WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let current = send(
        &router,
        Method::GET,
        "/api/scheduled-maintenance-calendar/project-feed/current",
        &auth,
        None,
    )
    .await?
    .json()?;
    let new_path = current["urls"]["https"]
        .as_str()
        .and_then(|u| u.split("/api").nth(1))
        .map(|p| format!("/api{p}"))
        .ok_or("rotated feed path")?;
    let disabled_resp = send(&router, Method::GET, &new_path, &[], None).await?;
    assert_eq!(disabled_resp.status, StatusCode::OK);
    let disabled_unfolded = ics_unfold(&disabled_resp.text()?);
    assert!(!disabled_unfolded.contains("BEGIN:VEVENT"));
    assert!(!disabled_unfolded.contains("LAST-MODIFIED:"));
    assert!(disabled_unfolded.contains("NAME:Acme Production · Maintenance\r\n"));
    assert!(
        disabled_unfolded.contains(&ics_escape_text(TEAM_CALENDAR_TURNED_OFF_REASON)),
        "{disabled_unfolded}"
    );

    // Truncated (> 1000 events) calendar carries Node's truncation note and caps at 1000 VEVENTs.
    let (mem_state, mem_store) = common::platform();
    mem_state.config.set_now(Some(now));
    let mem_project = Uuid::new_v4().to_string();
    let many_events: Vec<TeamMaintenanceCalendarEvent> = (0..=MAINTENANCE_CALENDAR_MAX_EVENTS)
        .map(|i| TeamMaintenanceCalendarEvent {
            id: format!("ev-{i:04}"),
            title: format!("Maint {i}"),
            description: None,
            starts_at: now + Duration::hours(i64::try_from(i).unwrap_or(0)),
            ends_at: Some(now + Duration::hours(i64::try_from(i).unwrap_or(0) + 1)),
            state_name: Some("Scheduled".into()),
            is_called_off: false,
            created_at: Some(now),
            updated_at: Some(now),
            version: Some(1),
            monitors: Vec::new(),
            status_pages: Vec::new(),
            labels: Vec::new(),
        })
        .collect();
    mem_store.seed_team_maintenance_calendar(
        &mem_project,
        TeamMaintenanceCalendarData {
            project_name: "Busy Project".into(),
            events: many_events,
            is_truncated: false,
        },
    );
    let mem_router = common::router(Arc::clone(&mem_state));
    let mem_url = maintenance_link(&mem_router, &mem_project, "publish").await?;
    let trunc_resp = send(&mem_router, Method::GET, &mem_url, &[], None).await?;
    assert_eq!(trunc_resp.status, StatusCode::OK);
    let trunc_body = ics_unfold(&trunc_resp.text()?);
    assert_eq!(
        trunc_body.matches("BEGIN:VEVENT\r\n").count(),
        MAINTENANCE_CALENDAR_MAX_EVENTS
    );
    assert!(
        trunc_body.contains(&ics_escape_text(MAINTENANCE_CALENDAR_TRUNCATED_NOTE)),
        "{trunc_body}"
    );

    pool.close().await;
    drop(database);
    Ok(())
}
