//! Comprehensive unit & HTTP integration tests for Phase 5.9:
//! - RFC 5545 `.ics` Calendar Feeds (75-octet UTF-8 folding, §3.3.11 TEXT escaping,
//!   wire invariants, 30d rotation grace, kill switch 503, render cap 4 + Warning 110,
//!   MAX_EVENTS = 5000 auto-shrink, constant fallback, session management)
//! - `ShortLinkAPI` (`"status"`, 8-char `shortId`, redirect, 3-day billing TTL)
//! - `ToolImportAPI` (human-only API key rejection, all 11 sources, API key purge,
//!   state machine, single active run, creator-only start/cancel)
//! - `StatusAPI` & `VersionAPI` (dual mount `/<appName>` & `/`, 5s cache for success &
//!   failure, single-flight dedup, 3500ms `/status/ready` timeout, ClickHouse omitted from
//!   readiness, process-only `/status/live`, graceful shutdown).

mod common;

use axum::http::{Method, StatusCode};
use axum::response::IntoResponse as _;
use chrono::{DateTime, Duration, TimeZone, Utc};
use common::{
    api_key_headers, labelled_member_headers, member_headers, send, send_json, user_headers,
    TestResult,
};
use ou_domain_platform::ical_shortlink_import_ops::{
    hash_calendar_feed_token, ics_escape_text, ics_fold_line, ics_unfold,
    is_valid_calendar_token_shape, mint_calendar_feed_token, new_short_link_record,
    serialize_icalendar, validate_iso_duration, ICalendarEvent, ICalendarMeta, CALENDAR_MAX_EVENTS,
    ICALENDAR_MAX_LINE_OCTETS, STALE_WARNING_HEADER,
};
use ou_domain_platform::state::{
    CalendarFeedKind, CalendarShiftEvent, InMemoryDataSourceExecutor, InMemoryHealthProbe,
    InMemoryImporterClient, InMemoryOAuthProvider, InMemoryPlatformStore, PlatformConfig,
    PlatformDomainState, ScheduledMaintenanceRecord, ToolImportSource,
};
use ou_domain_platform::PlatformError;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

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
    let schedule_id = Uuid::new_v4().to_string();

    store.seed_calendar_shifts(
        &project_id,
        vec![CalendarShiftEvent {
            uid: "shift-abc@oneuptime".to_string(),
            schedule_id: schedule_id.clone(),
            schedule_name: "Primary".to_string(),
            user_id: user_id.to_string(),
            user_name: "Alice".to_string(),
            start: now + Duration::hours(2),
            end: now + Duration::hours(10),
            summary: "Alice On-Call".to_string(),
            description: Some("Primary rotation".to_string()),
            url: None,
            last_modified: now,
        }],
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
    let rot1 = send(
        &router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        None,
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
    assert!(ics1.text()?.contains("SUMMARY:Alice On-Call"));

    let inm = send(
        &router,
        Method::GET,
        &format!("/api/on-call-calendar/user/{tok1}/shifts.ics"),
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
    state.calendar_body_cache.write().clear();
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
    let rot2 = send(
        &router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        None,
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
    assert!(grace_body.contains("X-WR-CALDESC:This calendar link was rotated"));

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
        send(
            &router,
            Method::POST,
            "/api/on-call-calendar/project-feed/publish",
            &restricted,
            None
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
        send(
            &router,
            Method::POST,
            "/api/scheduled-maintenance-calendar/project-feed/rotate",
            &restricted,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Full reader publishes schedule, on-call project, and maintenance project feeds + /my-shifts
    let sched_pub = send(
        &router,
        Method::POST,
        &format!("/api/on-call-calendar/schedule-feed/{schedule_id}/publish"),
        &auth,
        None,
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

    let proj_pub = send(
        &router,
        Method::POST,
        "/api/on-call-calendar/project-feed/publish",
        &auth,
        None,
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

    let maint_pub = send(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/publish",
        &auth,
        None,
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
    let many_shifts: Vec<CalendarShiftEvent> = (0..5200)
        .map(|i| CalendarShiftEvent {
            uid: format!("bulk-{i}@oneuptime"),
            schedule_id: schedule_id.clone(),
            schedule_name: "HighFreq".to_string(),
            user_id: user_id.to_string(),
            user_name: "Alice".to_string(),
            start: now + Duration::minutes(i * 15),
            end: now + Duration::minutes(i * 15 + 10),
            summary: format!("Shift {i}"),
            description: None,
            url: None,
            last_modified: now,
        })
        .collect();
    store.seed_calendar_shifts(&project_id, many_shifts);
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
async fn tool_import_human_only_11_sources_key_purge_state_machine_and_creator_guards() -> TestResult
{
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));

    let alice = user_headers("alice", &project_id);
    let bob_admin = user_headers("bob-admin", &project_id);
    let apikey = api_key_headers(&project_id);

    // 1. API keys MUST be rejected with 422 on all ToolImport routes!
    assert_eq!(
        send(&router, Method::GET, "/api/tool-import/runs", &apikey, None)
            .await?
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/read",
            &apikey,
            &json!({ "source": "PagerDuty", "apiKey": "k" })
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // 2. Member with zero creatable kinds refused with 422
    let no_create = member_headers("charlie", &project_id, "ReadProjectMonitor");
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/read",
            &no_create,
            &json!({ "source": "PagerDuty", "apiKey": "k" })
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // 3. Verify all 11 supported ToolImport sources parse cleanly
    for src in [
        "OpsGenie",
        "PagerDuty",
        "IncidentIo",
        "SplunkOnCall",
        "GrafanaOnCall",
        "UptimeRobot",
        "AtlassianStatuspage",
        "BetterStack",
        "Pingdom",
        "StatusCake",
        "UptimeKuma",
    ] {
        assert!(
            ToolImportSource::parse(src).is_some(),
            "missing source {src}"
        );
    }
    assert!(ToolImportSource::parse("UnknownTool").is_none());

    // 4. Read from PagerDuty -> ReadyToReview; API key MUST be purged & absent from response!
    let secret_key = "pd-write-only-secret-token";
    let read_resp = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &alice,
        &json!({ "source": "PagerDuty", "region": "US", "apiKey": secret_key }),
    )
    .await?;
    assert_eq!(read_resp.status, StatusCode::OK);
    let read_text = read_resp.text()?;
    assert!(
        !read_text.contains(secret_key),
        "write-only apiKey must never appear in response"
    );
    let read_json = read_resp.json()?;
    assert_eq!(read_json["status"], "ReadyToReview");
    let run_id = read_json["id"]
        .as_str()
        .ok_or("run id missing")?
        .to_string();
    let stored_run = state
        .store
        .get_tool_import_run(&project_id, &run_id)
        .await?
        .ok_or("run missing")?;
    assert!(
        stored_run.transient_api_key.is_none(),
        "apiKey must be purged after read"
    );

    // 5. Creator-only guard: Bob (even as ProjectOwner) CANNOT start or cancel Alice's run!
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/tool-import/run/{run_id}/start"),
            &bob_admin,
            &json!({ "selectedKeys": ["team:1"] })
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/tool-import/run/{run_id}/cancel"),
            &bob_admin,
            None
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Bob (Owner) CAN view status in GET /runs and GET /run/:runId (without preview!)
    let bob_view = send(
        &router,
        Method::GET,
        &format!("/api/tool-import/run/{run_id}"),
        &bob_admin,
        None,
    )
    .await?;
    assert_eq!(bob_view.status, StatusCode::OK);
    assert!(
        bob_view.json()?.get("preview").is_none(),
        "preview is creator-only"
    );

    // 6. Alice starts import -> Completed with counts & report
    let start_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/tool-import/run/{run_id}/start"),
        &alice,
        &json!({ "selectedKeys": ["team:1", "onCallPolicy:2"], "inviteTeamId": "t-1" }),
    )
    .await?;
    assert_eq!(start_resp.status, StatusCode::OK);
    let start_json = start_resp.json()?;
    assert_eq!(start_json["status"], "Completed");
    assert_eq!(start_json["counts"]["created"], 2);

    // 7. File upload (UptimeKuma) + cancel flow
    let up = send_json(
        &router,
        Method::POST,
        "/api/tool-import/upload",
        &alice,
        &json!({ "source": "UptimeKuma", "fileName": "export.json", "content": "{\"monitors\":[1,2]}" }),
    )
    .await?;
    assert_eq!(up.status, StatusCode::OK);
    let up_id = up.json()?["id"]
        .as_str()
        .ok_or("upload run id missing")?
        .to_string();
    let cancelled = send(
        &router,
        Method::POST,
        &format!("/api/tool-import/run/{up_id}/cancel"),
        &alice,
        None,
    )
    .await?;
    assert_eq!(cancelled.status, StatusCode::OK);
    assert_eq!(cancelled.json()?["status"], "Cancelled");

    // 8. GET /tool-import/runs lists runs
    let list_runs = send(&router, Method::GET, "/api/tool-import/runs", &alice, None).await?;
    assert_eq!(list_runs.status, StatusCode::OK);
    assert_eq!(list_runs.json()?["runs"].as_array().map(Vec::len), Some(2));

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
        Arc::new(InMemoryImporterClient::default()),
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
    let importer = Arc::new(InMemoryImporterClient::default());
    let probe = Arc::new(InMemoryHealthProbe::default());
    let state = Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(), // app_name = "api"
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::clone(&probe) as Arc<dyn ou_domain_platform::state::HealthProbe>,
        Arc::clone(&importer) as Arc<dyn ou_domain_platform::state::ImporterClient>,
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
    let rot = send(
        &router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        None,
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
    assert!(dis.text()?.contains("currently disabled"));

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
    assert!(no_plan.text()?.contains("current plan"));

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
    assert!(removed.text()?.contains("no longer a member"));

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
        send(
            &router,
            Method::POST,
            &format!("/api/on-call-calendar/schedule-feed/{sched_id}/rotate"),
            &auth,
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
            "/api/on-call-calendar/project-feed/rotate",
            &auth,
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
            "/api/scheduled-maintenance-calendar/project-feed/current",
            &auth,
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
            "/api/scheduled-maintenance-calendar/project-feed/rotate",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    // 3. ToolImport edge & failure branches
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/read",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/read",
            &auth,
            &json!({ "source": "Nope", "apiKey": "k" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/read",
            &auth,
            &json!({ "source": "UptimeKuma", "apiKey": "k" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/read",
            &auth,
            &json!({ "source": "OpsGenie", "apiKey": " " })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/upload",
            &auth,
            &json!({ "source": "PagerDuty", "fileName": "a.json", "content": "{}" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/upload",
            &auth,
            &json!({ "source": "UptimeKuma", "fileName": "", "content": "{}" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/upload",
            &auth,
            &json!({ "source": "UptimeKuma", "fileName": "a.json", "content": "" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/tool-import/run/not-a-uuid",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/tool-import/run/{}", Uuid::new_v4()),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Simulated API read failure -> Failed run
    *importer.fail_read_message.write() = Some("upstream 502".to_string());
    let failed_read = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &auth,
        &json!({ "source": "OpsGenie", "apiKey": "k" }),
    )
    .await?;
    assert_eq!(failed_read.status, StatusCode::OK);
    assert_eq!(failed_read.json()?["status"], "Failed");
    *importer.fail_read_message.write() = None;

    // Invalid JSON upload -> Failed run
    let bad_upload = send_json(
        &router,
        Method::POST,
        "/api/tool-import/upload",
        &auth,
        &json!({ "source": "UptimeKuma", "fileName": "bad.json", "content": "not-json" }),
    )
    .await?;
    assert_eq!(bad_upload.status, StatusCode::OK);
    assert_eq!(bad_upload.json()?["status"], "Failed");

    // Non-admin member cannot view Alice's run
    let alice_run = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &auth,
        &json!({ "source": "BetterStack", "apiKey": "k" }),
    )
    .await?;
    let alice_run_id = alice_run.json()?["id"]
        .as_str()
        .ok_or("id missing")?
        .to_string();
    let dave = member_headers("dave", &project_id, "ReadMonitor");
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/tool-import/run/{alice_run_id}"),
            &dave,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&router, Method::GET, "/api/tool-import/runs", &dave, None)
            .await?
            .json()?["runs"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );

    // Empty selectedKeys rejected, simulated import failure -> Failed, cancel on Failed rejected
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/tool-import/run/{alice_run_id}/start"),
            &auth,
            &json!({ "selectedKeys": [] })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    *importer.fail_import_message.write() = Some("quota hit".to_string());
    let fail_imp = send_json(
        &router,
        Method::POST,
        &format!("/api/tool-import/run/{alice_run_id}/start"),
        &auth,
        &json!({ "selectedKeys": ["monitor:1"] }),
    )
    .await?;
    assert_eq!(fail_imp.json()?["status"], "Failed");
    *importer.fail_import_message.write() = None;
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/tool-import/run/{alice_run_id}/start"),
            &auth,
            &json!({ "selectedKeys": ["monitor:1"] })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/tool-import/run/{alice_run_id}/cancel"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Single active run enforcement: insert a Reading run -> new read refused 400!
    let mut active_run = state
        .store
        .get_tool_import_run(&project_id, &alice_run_id)
        .await?
        .ok_or("missing run")?;
    active_run.status = ou_domain_platform::state::ToolImportRunStatus::Reading;
    state.store.upsert_tool_import_run(active_run).await?;
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/tool-import/read",
            &auth,
            &json!({ "source": "Pingdom", "apiKey": "k" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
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
        Arc::new(InMemoryImporterClient::default()),
    ));
    let project_id = Uuid::new_v4().to_string();
    let auth = user_headers("u-rot", &project_id);
    let r1 = common::router(state1);
    let minted = send(
        &r1,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        None,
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
        Arc::new(InMemoryImporterClient::default()),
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
            PlatformError::Internal("disk full".into()),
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
        Arc::new(InMemoryImporterClient::default()),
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

/// A member who may create one kind of what a tool brings over may read it
/// (assertCanImportAnything), and a run's view leaves out what it does not
/// have: no creator name, no progress, no preview (toToolImportRunView).
#[tokio::test]
async fn a_member_who_may_create_one_kind_reads_and_sees_only_what_a_run_has() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    // Anyone may create a status page's subscribers (`Public`), so a reader
    // of status pages may import from Atlassian Statuspage. Their name is not
    // known here: the run has no creator name.
    let dana = member_headers("dana", &project_id, "ReadProjectStatusPage");
    let read = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &dana,
        &json!({ "source": "AtlassianStatuspage", "apiKey": "atl-key" }),
    )
    .await?;
    assert_eq!(read.status, StatusCode::OK, "{}", read.text()?);
    let view = read.json()?;
    assert_eq!(view["status"], "ReadyToReview");
    assert_eq!(view["isMine"], true);
    assert!(view.get("createdByUserName").is_none());
    assert!(view.get("progress").is_some());

    // Someone who may create only what on-call tools bring over may not
    // import monitors and status pages.
    let on_call_only = member_headers("erin", &project_id, "OnCallMember");
    let refused = send_json(
        &router,
        Method::POST,
        "/api/tool-import/read",
        &on_call_only,
        &json!({ "source": "UptimeRobot", "apiKey": "ur-key" }),
    )
    .await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);

    let run_id = Uuid::new_v4().to_string();
    state
        .store
        .upsert_tool_import_run(ou_domain_platform::state::ToolImportRunRecord {
            id: run_id.clone(),
            project_id: project_id.clone(),
            created_by_user_id: "dana".to_string(),
            created_by_user_name: None,
            source: ToolImportSource::AtlassianStatuspage,
            region: None,
            transient_api_key: None,
            status: ou_domain_platform::state::ToolImportRunStatus::ReadyToReview,
            account_name: None,
            progress: None,
            preview: None,
            report: None,
            counts: None,
            error: None,
            created_at: Utc::now(),
            completed_at: None,
        })
        .await?;
    let bare = send(
        &router,
        Method::GET,
        &format!("/api/tool-import/run/{run_id}"),
        &dana,
        None,
    )
    .await?
    .json()?;
    assert_eq!(bare["id"], run_id.as_str());
    for absent in ["progress", "preview", "createdByUserName", "accountName"] {
        assert!(bare.get(absent).is_none(), "{absent}");
    }
    // A run whose creator has a name shows it (Node: their name, else their
    // email).
    let named_id = Uuid::new_v4().to_string();
    state
        .store
        .upsert_tool_import_run(ou_domain_platform::state::ToolImportRunRecord {
            id: named_id.clone(),
            project_id: project_id.clone(),
            created_by_user_id: "dana".to_string(),
            created_by_user_name: Some("Dana Scully".to_string()),
            source: ToolImportSource::AtlassianStatuspage,
            region: None,
            transient_api_key: None,
            status: ou_domain_platform::state::ToolImportRunStatus::ReadyToReview,
            account_name: None,
            progress: None,
            preview: None,
            report: None,
            counts: None,
            error: None,
            created_at: Utc::now(),
            completed_at: None,
        })
        .await?;
    let named = send(
        &router,
        Method::GET,
        &format!("/api/tool-import/run/{named_id}"),
        &dana,
        None,
    )
    .await?
    .json()?;
    assert_eq!(named["createdByUserName"], "Dana Scully");

    // A run that is not there, to start or to cancel.
    let nobody = Uuid::new_v4();
    for action in ["start", "cancel"] {
        let resp = send_json(
            &router,
            Method::POST,
            &format!("/api/tool-import/run/{nobody}/{action}"),
            &dana,
            &json!({ "selectedKeys": ["statusPage:1"] }),
        )
        .await?;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{action}");
        assert_eq!(
            resp.json()?["message"],
            "This import was not found.",
            "{action}"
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
    let minted = send(
        router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &auth,
        None,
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

    let (state, _) = common::platform();
    let router = common::router(Arc::clone(&state));
    let token = minted_feed_token(&router, &project_id).await?;
    let feed = format!("/api/on-call-calendar/user/{token}/shifts.ics");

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

fn shift_at(uid: String, start: DateTime<Utc>, minutes: i64) -> CalendarShiftEvent {
    CalendarShiftEvent {
        uid,
        schedule_id: "schedule-1".to_string(),
        schedule_name: "Primary".to_string(),
        user_id: "user-feeds".to_string(),
        user_name: "Fay".to_string(),
        start,
        end: start + Duration::minutes(minutes),
        summary: "On call".to_string(),
        description: None,
        url: None,
        last_modified: start,
    }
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
    store.seed_calendar_shifts(
        &project_id,
        vec![
            // Ends as the feed starts (two days back): not in it.
            shift_at("ended@x".into(), midnight - Duration::days(3), 24 * 60),
            // On the seventh day after today: in it.
            shift_at(
                "last-day@x".into(),
                midnight + Duration::days(7) + Duration::hours(22),
                60,
            ),
            // Starts as the feed ends: not in it.
            shift_at("after@x".into(), midnight + Duration::days(8), 60),
        ],
    );
    let body = send(&router, Method::GET, &feed, &[], None).await?.text()?;
    assert!(body.contains("UID:last-day@x"), "{body}");
    assert!(!body.contains("UID:ended@x"));
    assert!(!body.contains("UID:after@x"));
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
    let shifts: Vec<CalendarShiftEvent> = (0..7200)
        .map(|i| {
            shift_at(
                format!("s{i:05}@x"),
                midnight + Duration::minutes(i * 12),
                10,
            )
        })
        .collect();
    store.seed_calendar_shifts(&project_id, shifts);

    let body = send(&router, Method::GET, &feed, &[], None).await?.text()?;
    // The 5,001st starts on day 41: the feed keeps days 0 to 40, 41 x 120.
    assert_eq!(body.matches("BEGIN:VEVENT").count(), 4920);
    assert!(body.contains("UID:s04919@x"));
    assert!(!body.contains("UID:s04920@x"));

    // Shifts all in progress as the feed starts give no day to end before:
    // it ends as the first that does not fit starts, before all of them.
    let in_progress: Vec<CalendarShiftEvent> = (0..5001)
        .map(|i| {
            shift_at(
                format!("p{i:05}@x"),
                midnight - Duration::days(3),
                6 * 24 * 60,
            )
        })
        .collect();
    store.seed_calendar_shifts(&project_id, in_progress);
    state.calendar_body_cache.write().clear();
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
    store.seed_calendar_shifts(
        &project_id,
        vec![shift_at("good@x".into(), now + Duration::hours(1), 60)],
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
    let (minted, _) = state
        .store
        .find_calendar_feed_by_token_hash(
            CalendarFeedKind::OnCallUser,
            &hash_calendar_feed_token(
                feed.split("/user/")
                    .nth(1)
                    .and_then(|t| t.strip_suffix("/shifts.ics"))
                    .ok_or("token")?,
            ),
        )
        .await?
        .ok_or("feed")?;
    assert_eq!(
        good.header("last-modified").map(ToString::to_string),
        Some(
            minted
                .last_modified
                .format("%a, %d %b %Y %H:%M:%S GMT")
                .to_string()
        )
    );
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

    // A shift with no UID cannot be serialized: the last good body, stale.
    store.seed_calendar_shifts(
        &project_id,
        vec![shift_at(String::new(), now + Duration::hours(1), 60)],
    );
    let stale = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(stale.status, StatusCode::OK);
    assert_eq!(stale.header("warning"), Some(STALE_WARNING_HEADER));
    assert_eq!(stale.text()?, body);
    let stale_head = send(&router, Method::HEAD, &feed, &[], None).await?;
    assert_eq!(stale_head.header("warning"), Some(STALE_WARNING_HEADER));
    assert!(stale_head.body.is_empty());

    state.calendar_body_cache.write().clear();
    let unavailable = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);

    // The maintenance feed: its own file name, its events in start order.
    let auth = user_headers("user-feeds", &project_id);
    for (title, days) in [("Later", 3), ("Sooner", 1)] {
        store.seed_scheduled_maintenance(maintenance(
            &project_id,
            title,
            now + Duration::days(days),
        ));
    }
    let published = send(
        &router,
        Method::POST,
        "/api/scheduled-maintenance-calendar/project-feed/publish",
        &auth,
        None,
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
        Some("inline; filename=\"oneuptime-maintenance.ics\"")
    );
    let text = maintenances.text()?;
    let sooner = text.find("SUMMARY:Sooner").ok_or("sooner")?;
    let later = text.find("SUMMARY:Later").ok_or("later")?;
    assert!(sooner < later);
    Ok(())
}

/// A stored feed whose refresh interval is not a duration cannot be
/// serialized: a disabled one still answers an empty calendar, an enabled
/// one is unavailable.
#[tokio::test]
async fn a_feed_with_a_broken_refresh_interval_answers_what_it_can() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let token = minted_feed_token(&router, &project_id).await?;
    let hash = hash_calendar_feed_token(&token);
    let (mut feed, _) = state
        .store
        .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallUser, &hash)
        .await?
        .ok_or("feed")?;
    feed.refresh_interval = "hourly".to_string();
    state.store.upsert_calendar_feed(feed.clone()).await?;
    let url = format!("/api/on-call-calendar/user/{token}/shifts.ics");

    let enabled = send(&router, Method::GET, &url, &[], None).await?;
    assert_eq!(enabled.status, StatusCode::SERVICE_UNAVAILABLE);

    feed.is_enabled = false;
    state.store.upsert_calendar_feed(feed).await?;
    let disabled = send(&router, Method::GET, &url, &[], None).await?;
    assert_eq!(disabled.status, StatusCode::OK);
    assert_eq!(
        disabled.text()?,
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nCALSCALE:GREGORIAN\r\nEND:VCALENDAR\r\n"
    );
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
    store.inner.seed_calendar_shifts(
        &project_id,
        vec![shift_at("good@x".into(), now + Duration::hours(1), 60)],
    );

    store.fail("upsert_calendar_feed");
    let counted_or_not = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(counted_or_not.status, StatusCode::OK);
    let body = counted_or_not.text()?;
    assert!(body.contains("good@x"));

    store.fail("list_calendar_shifts");
    let stale = send(&router, Method::GET, &feed, &[], None).await?;
    assert_eq!(stale.status, StatusCode::OK);
    assert_eq!(stale.header("warning"), Some(STALE_WARNING_HEADER));
    assert_eq!(stale.text()?, body);
    state.calendar_body_cache.write().clear();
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
            "/api/tool-import/upload",
            json!({ "source": "PagerDuty", "fileName": "a.json", "content": "{}" }),
            "PagerDuty is read over its API, not from a file.",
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
