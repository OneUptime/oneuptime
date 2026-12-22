//! Public `.ics` calendar feed serving and authenticated calendar feed management handlers.

use super::*;
use crate::calendar_feed_cache::{
    maintenance_key, segments_key, CachedCalendarBody, CalendarFeedCache, FeedCacheKeys,
    RenderClaim,
};
use crate::calendar_feed_urls;
use crate::maintenance_calendar;
use crate::oncall_calendar_feed as oncall;
use crate::state::{
    CalendarFeedFacts, CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule,
    PlatformDomainState, StoreResult,
};
use crate::{
    assert_authenticated_project_member, assert_can_write, assert_credentials_present,
    assert_on_plan, PlatformError, RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::PlanType;
use ou_domain_incidents::policy_runs::shift_materializer::MaterializedShift;
use ou_security::{OnCallCalendarFeedRateLimit, RateLimitDecision};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use subtle::ConstantTimeEq as _;
use uuid::Uuid;

// ============================================================================
// Public .ics Calendar Feed Handlers
// ============================================================================

pub(super) async fn calendar_feed_fallback(method: Method) -> Response {
    if method == Method::OPTIONS {
        return (
            StatusCode::OK,
            [(
                header::ALLOW,
                HeaderValue::from_static(CALENDAR_FEED_ALLOWED_METHODS),
            )],
        )
            .into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return PlatformError::MethodNotAllowed {
            message: "Calendar feeds are read with GET on their full URL.".to_string(),
            allow: CALENDAR_FEED_ALLOWED_METHODS,
        }
        .into_response();
    }
    PlatformError::NotFound("Not found.".to_string()).into_response()
}

pub(super) async fn public_on_call_user_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "shifts.ics"] = parts.as_slice() {
        let schedule_filter = query.get("schedule").map(String::as_str);
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::OnCallUser,
            method,
            &headers,
            token,
            schedule_filter,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn public_on_call_schedule_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "schedule.ics"] = parts.as_slice() {
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::OnCallSchedule,
            method,
            &headers,
            token,
            None,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn public_on_call_project_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "project.ics"] = parts.as_slice() {
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::OnCallProject,
            method,
            &headers,
            token,
            None,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn public_maintenance_project_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
) -> Response {
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if let [token, "maintenance.ics"] = parts.as_slice() {
        return serve_public_ics_feed(
            &state,
            CalendarFeedKind::ScheduledMaintenanceProject,
            method,
            &headers,
            token,
            None,
        )
        .await;
    }
    calendar_feed_fallback(method).await
}

pub(super) async fn serve_public_ics_feed(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    method: Method,
    headers: &RequestHeaders,
    token: &str,
    schedule_filter: Option<&str>,
) -> Response {
    if method == Method::OPTIONS {
        return (
            StatusCode::OK,
            [(
                header::ALLOW,
                HeaderValue::from_static(CALENDAR_FEED_ALLOWED_METHODS),
            )],
        )
            .into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return PlatformError::MethodNotAllowed {
            message: "Calendar feeds are read with GET on their full URL.".to_string(),
            allow: CALENDAR_FEED_ALLOWED_METHODS,
        }
        .into_response();
    }

    // 1. Kill switch (on-call feeds)
    if kind != CalendarFeedKind::ScheduledMaintenanceProject
        && state.config.is_calendar_feed_disabled()
    {
        return PlatformError::ServiceUnavailable {
            message: "On-call calendar feeds are disabled on this OneUptime instance.".to_string(),
            retry_after_secs: Some(state.config.calendar_kill_switch_retry_after_secs),
        }
        .into_response();
    }

    // 2. Rate limit (fail-open token-hash + IP counters)
    let token_key = OnCallCalendarFeedRateLimit::resolve_token_key(Some(token));
    // An address that cannot be told shares one bucket with the others.
    let client_ip = headers.client_ip().unwrap_or("unknown");
    if let RateLimitDecision::RateLimited {
        retry_after_seconds,
        ..
    } = state
        .calendar_rate_limit
        .consume(&token_key, client_ip)
        .await
    {
        return PlatformError::TooManyRequests {
            message: "Too many requests. Please try again later.".to_string(),
            retry_after_secs: retry_after_seconds.max(1),
        }
        .into_response();
    }

    // 3. Token shape guard (43-char base64url)
    if !is_valid_calendar_token_shape(token) {
        return PlatformError::NotFound("Not found.".to_string()).into_response();
    }

    // 4. A personal feed's `?schedule=` that is not an id answers as an unknown link does:
    // a URL its owner believed filtered never shows the whole feed (`readScheduleFilter`).
    let schedule_filter = match schedule_filter.map(str::trim).filter(|f| !f.is_empty()) {
        Some(filter) if crate::pg_store::id_of(filter).is_none() => {
            return PlatformError::NotFound("Not found.".to_string()).into_response();
        }
        filter => filter,
    };

    // 5. Unkeyed SHA-256 lookup (current hash or 30-day rotated grace hash)
    let hash = hash_calendar_feed_token(token);
    let found = match state
        .store
        .find_calendar_feed_by_token_hash(kind, &hash)
        .await
    {
        Ok(found) => found,
        Err(err) => return err.into_response(),
    };
    let Some((feed, matched_previous)) = found else {
        return PlatformError::NotFound("Not found.".to_string()).into_response();
    };

    // 6. A rotated-out link past its 30 days is as unknown as any other.
    let now = state.config.now();
    if matched_previous && !feed.previous_token_expires_at.is_some_and(|exp| now < exp) {
        return PlatformError::NotFound("Not found.".to_string()).into_response();
    }

    if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        return serve_maintenance_feed(state, &method, headers, &feed, matched_previous, now).await;
    }
    serve_on_call_feed(
        state,
        &method,
        headers,
        &feed,
        matched_previous,
        &hash,
        schedule_filter,
        now,
    )
    .await
}

/// The rest of a scheduled maintenance feed's fetch, once its link is known: a calendar kept
/// for the 300 s its `Cache-Control` promises, under the link, when its token was minted and
/// the UTC day, with one render of a key shared by the requests that arrive while it runs
/// (`MaintenanceCalendarFeedCache.getOrRender`). A render that fails is an error, as Node's
/// was: nothing stale is served.
pub(super) async fn serve_maintenance_feed(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    feed: &CalendarFeedRecord,
    matched_previous: bool,
    now: DateTime<Utc>,
) -> Response {
    let disposition = "inline; filename=\"maintenance.ics\"";
    let is_head = *method == Method::HEAD;
    let empty_reason = if matched_previous {
        Some(maintenance_calendar::TEAM_CALENDAR_REPLACED_REASON)
    } else if !feed.is_enabled {
        Some(maintenance_calendar::TEAM_CALENDAR_TURNED_OFF_REASON)
    } else {
        None
    };
    if let Some(reason) = empty_reason {
        return match render_empty_maintenance(state, feed, reason, now).await {
            Ok(empty) => build_ics_http_response(
                &empty.body,
                &empty.etag,
                empty.last_modified,
                disposition,
                None,
                headers,
                is_head,
            ),
            Err(err) => err.into_response(),
        };
    }

    let key = maintenance_key(feed, now);
    let cache = &state.calendar_feed_cache;
    let kept = match cache.maintenance_body(&key).await {
        Some(kept) => kept,
        None => match cache.claim_maintenance(&key) {
            RenderClaim::Mine(ticket) => {
                // Failing, the ticket is dropped unfinished: whoever waits is told so.
                let made = match render_maintenance(state, feed, now).await {
                    Ok(made) => made,
                    Err(err) => return err.into_response(),
                };
                cache.keep_maintenance_body(&key, &made).await;
                ticket.finish(Some(&made));
                made
            }
            RenderClaim::Theirs(working) => match CalendarFeedCache::joined(working).await {
                Some(made) => made,
                None => {
                    return PlatformError::Internal(
                        "The maintenance calendar could not be rendered.".to_string(),
                    )
                    .into_response()
                }
            },
        },
    };
    // Only a real, current, turned-on link's fetch is worth counting.
    record_feed_fetch(state, feed, method, headers, now, false).await;
    build_ics_http_response(
        &kept.body,
        &kept.etag,
        kept.last_modified,
        disposition,
        None,
        headers,
        is_head,
    )
}

pub(super) async fn maintenance_product_name(state: &PlatformDomainState) -> String {
    match &state.workspace_user_groups {
        Some(groups) => groups.product_name().await,
        None => "OneUptime".to_owned(),
    }
}

pub(super) fn maintenance_dashboard_url(state: &PlatformDomainState) -> String {
    let normalized = calendar_feed_urls::normalize_host(&state.config.host);
    let host = if normalized.is_empty() {
        "localhost"
    } else {
        normalized.as_str()
    };
    let protocol = if state
        .config
        .http_protocol
        .trim()
        .trim_end_matches("://")
        .eq_ignore_ascii_case("https")
    {
        "https"
    } else {
        "http"
    };
    format!("{protocol}://{host}/dashboard")
}

/// An intentionally empty team maintenance calendar (`TeamMaintenanceCalendar.renderEmpty`).
pub(super) async fn render_empty_maintenance(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<CachedCalendarBody, PlatformError> {
    let project_name = state
        .store
        .read_project_name(&feed.project_id)
        .await?
        .unwrap_or_default();
    let product_name = maintenance_product_name(state).await;
    let body =
        maintenance_calendar::render_empty_team_calendar(&project_name, &product_name, reason)
            .map_err(|err| PlatformError::Internal(format!("{err}")))?;
    Ok(CachedCalendarBody {
        etag: compute_strong_etag(&body),
        body,
        last_modified: now,
        truncated: false,
    })
}

/// A project's maintenance calendar, rendered now (`TeamMaintenanceCalendar.render`): its
/// `Last-Modified` is when it was rendered.
pub(super) async fn render_maintenance(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    now: DateTime<Utc>,
) -> Result<CachedCalendarBody, PlatformError> {
    if feed.simulate_render_delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(
            feed.simulate_render_delay_ms,
        ))
        .await;
    }
    if feed.simulate_render_error {
        return Err(PlatformError::Internal(
            "The maintenance calendar could not be rendered.".to_string(),
        ));
    }
    let window = maintenance_calendar::team_calendar_window(now);
    let data = state
        .store
        .read_team_maintenance_calendar(&feed.project_id, window.from, window.to)
        .await?;
    let product_name = maintenance_product_name(state).await;
    let dashboard_url = maintenance_dashboard_url(state);
    let body = maintenance_calendar::render_team_calendar(
        &data,
        &feed.project_id,
        &dashboard_url,
        &product_name,
    )
    .map_err(|err| PlatformError::Internal(format!("{err}")))?;
    Ok(CachedCalendarBody {
        etag: compute_strong_etag(&body),
        body,
        last_modified: now,
        truncated: data.is_truncated,
    })
}

/// What one fetch of an on-call feed is served (`FeedRenderOutcome`).
pub(super) enum OnCallOutcome {
    /// A calendar: rendered now, kept from a render of the last five minutes, or the last
    /// good one (`stale`).
    Calendar {
        kept: CachedCalendarBody,
        stale: bool,
        truncated: bool,
    },
    /// Nothing can be served (`Unavailable`).
    Unavailable,
}

/// The rest of an on-call feed's fetch, once its link is known (`serveFeed`): the reasons it
/// shows nothing decided before anything is rendered or read from a cache, then the render,
/// then the fetch written down.
#[allow(clippy::too_many_arguments)]
pub(super) async fn serve_on_call_feed(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    feed: &CalendarFeedRecord,
    matched_previous: bool,
    hash: &str,
    schedule_filter: Option<&str>,
    now: DateTime<Utc>,
) -> Response {
    let disposition = "inline; filename=\"oneuptime-on-call.ics\"";
    let is_head = *method == Method::HEAD;
    let kind = on_call_kind(feed.kind);

    // Somebody who left the project, a link replaced, a feed turned off: an empty calendar
    // saying so, which makes a subscribed calendar clear its copy. Not a fetch to count.
    let refusal = if feed.kind == CalendarFeedKind::OnCallUser && !feed.owner_is_project_member {
        Some(oncall::NOT_A_PROJECT_MEMBER_REASON)
    } else if matched_previous {
        Some(oncall::TOKEN_ROTATED_REASON)
    } else if !feed.is_enabled {
        Some(oncall::FEED_DISABLED_REASON)
    } else {
        None
    };
    let outcome = match refusal {
        Some(reason) => {
            match empty_outcome(kind, &oncall::CalendarNames::default(), None, reason, now) {
                Ok(outcome) => outcome,
                Err(err) => return err.into_response(),
            }
        }
        None => match render_on_call_feed(state, feed, kind, hash, schedule_filter, now).await {
            Ok(outcome) => outcome,
            Err(err) => return err.into_response(),
        },
    };
    let OnCallOutcome::Calendar {
        kept,
        stale,
        truncated,
    } = outcome
    else {
        return PlatformError::ServiceUnavailable {
            message: "The calendar feed cannot be rendered right now. Please try again later."
                .to_string(),
            retry_after_secs: Some(oncall::RENDER_CAP_RETRY_AFTER_SECONDS),
        }
        .into_response();
    };
    if refusal.is_none() {
        record_feed_fetch(state, feed, method, headers, now, truncated || stale).await;
    }
    build_ics_http_response(
        &kept.body,
        &kept.etag,
        kept.last_modified,
        disposition,
        stale.then_some(STALE_WARNING_HEADER),
        headers,
        is_head,
    )
}

pub(super) fn on_call_kind(kind: CalendarFeedKind) -> oncall::OnCallFeedKind {
    match kind {
        CalendarFeedKind::OnCallSchedule => oncall::OnCallFeedKind::Schedule,
        CalendarFeedKind::OnCallProject => oncall::OnCallFeedKind::Project,
        CalendarFeedKind::OnCallUser | CalendarFeedKind::ScheduledMaintenanceProject => {
            oncall::OnCallFeedKind::Personal
        }
    }
}

/// The empty calendar that says why it shows nothing (`buildEmptyOutcome`): sent as it is
/// made, never kept, and modified when it is sent.
pub(super) fn empty_outcome(
    kind: oncall::OnCallFeedKind,
    names: &oncall::CalendarNames,
    timezone: Option<&str>,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<OnCallOutcome, PlatformError> {
    let body = oncall::render_empty(kind, names, timezone, reason)?;
    Ok(OnCallOutcome::Calendar {
        kept: CachedCalendarBody {
            etag: compute_strong_etag(&body),
            body,
            last_modified: now,
            truncated: false,
        },
        stale: false,
        truncated: false,
    })
}

/// What an on-call feed is rendered from, or why it shows nothing (`RenderContext`).
pub(super) struct OnCallContext {
    pub(super) schedules: Vec<CalendarFeedSchedule>,
    pub(super) names: oncall::CalendarNames,
    pub(super) viewer_timezone: Option<String>,
    pub(super) calendar_timezone: Option<String>,
}

/// Who may see what in a feed, decided on every fetch (`resolveContext`): an empty calendar's
/// reason, its names and zone, or the schedules the feed is rendered from.
pub(super) fn on_call_context(
    feed: &CalendarFeedRecord,
    schedule_filter: Option<&str>,
    facts: CalendarFeedFacts,
) -> Result<OnCallContext, (&'static str, oncall::CalendarNames, Option<String>)> {
    let mut names = oncall::CalendarNames::default();
    match feed.kind {
        CalendarFeedKind::OnCallSchedule => {
            let Some(schedule) = facts.schedules.first().cloned() else {
                return Err((oncall::SCHEDULE_MISSING_REASON, names, None));
            };
            names.schedule_name = Some(schedule.name.clone());
            if !feed.plan_enabled {
                return Err((oncall::PLAN_REASON, names, schedule.timezone));
            }
            Ok(OnCallContext {
                calendar_timezone: schedule.timezone.clone(),
                schedules: vec![schedule],
                names,
                viewer_timezone: None,
            })
        }
        CalendarFeedKind::OnCallProject => {
            if !facts.project_exists {
                return Err((oncall::PROJECT_MISSING_REASON, names, None));
            }
            names.project_name = facts.project_name;
            if !feed.plan_enabled {
                return Err((oncall::PLAN_REASON, names, None));
            }
            if facts.schedules.is_empty() {
                return Err((oncall::NO_PROJECT_SCHEDULES_REASON, names, None));
            }
            Ok(OnCallContext {
                schedules: facts.schedules,
                names,
                viewer_timezone: None,
                calendar_timezone: None,
            })
        }
        CalendarFeedKind::OnCallUser | CalendarFeedKind::ScheduledMaintenanceProject => {
            if !facts.owner_exists {
                return Err((oncall::USER_MISSING_REASON, names, None));
            }
            let viewer = facts.owner_timezone;
            if !feed.plan_enabled {
                return Err((oncall::PLAN_REASON, names, viewer));
            }
            names.filter_schedule_name = facts.filter_schedule_name;
            if facts.schedules.is_empty() {
                let reason = if schedule_filter.is_some() {
                    oncall::FILTERED_SCHEDULE_REASON
                } else {
                    oncall::NO_SCHEDULES_REASON
                };
                return Err((reason, names, viewer));
            }
            Ok(OnCallContext {
                schedules: facts.schedules,
                names,
                calendar_timezone: viewer.clone(),
                viewer_timezone: viewer,
            })
        }
    }
}

/// An on-call feed's calendar (`OnCallCalendarFeedRenderer.render`): its context, then its
/// body from the last five minutes, else a render in one of the process's slots from each
/// schedule's shifts (kept an hour and shared by every feed that reads it), else the last
/// good body, else nothing.
pub(super) async fn render_on_call_feed(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    kind: oncall::OnCallFeedKind,
    hash: &str,
    schedule_filter: Option<&str>,
    now: DateTime<Utc>,
) -> Result<OnCallOutcome, PlatformError> {
    let window = feed_window(feed, now);
    let facts = state
        .store
        .read_calendar_feed_facts(feed, schedule_filter, window.start, window.end)
        .await?;
    let context = match on_call_context(feed, schedule_filter, facts) {
        Ok(context) => context,
        Err((reason, names, timezone)) => {
            return empty_outcome(kind, &names, timezone.as_deref(), reason, now);
        }
    };
    let keys = FeedCacheKeys::new(
        feed,
        hash,
        schedule_filter,
        window.past_days,
        window.future_days,
        &context.schedules,
        now,
    );

    // Rendered in the last 300 s: served that render, neither rendered again nor timed.
    if let Some(kept) = state.calendar_feed_cache.body(&keys.body).await {
        let truncated = kept.truncated;
        return Ok(OnCallOutcome::Calendar {
            kept,
            stale: false,
            truncated,
        });
    }

    let Ok(_permit) = state.calendar_render_semaphore.try_acquire() else {
        return Ok(last_good_or_unavailable(state, &keys).await);
    };
    let started = std::time::Instant::now();
    if feed.simulate_render_delay_ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(
            feed.simulate_render_delay_ms,
        ))
        .await;
    }
    if feed.simulate_render_error {
        return Ok(last_good_or_unavailable(state, &keys).await);
    }
    match render_from_schedules(state, feed, kind, &context, &window, &keys, now).await {
        Ok(Some(outcome)) => {
            if let OnCallOutcome::Calendar { kept, .. } = &outcome {
                ou_runtime::app_metrics::notification::record_calendar_render(
                    match kind {
                        oncall::OnCallFeedKind::Personal => "user",
                        oncall::OnCallFeedKind::Schedule => "schedule",
                        oncall::OnCallFeedKind::Project => "project",
                    },
                    started.elapsed(),
                    kept.body.matches("BEGIN:VEVENT").count(),
                );
            }
            Ok(outcome)
        }
        // Too complex to work out whole, and a complete body is kept: that is better.
        Ok(None) => Ok(last_good_or_unavailable(state, &keys).await),
        Err(err) => {
            tracing::warn!(%err, feed_id = %feed.id, "an on-call calendar feed could not be rendered");
            Ok(last_good_or_unavailable(state, &keys).await)
        }
    }
}

/// The render itself, from each schedule's shifts: `None` when a schedule was too complex to
/// work out whole and a complete body is kept to serve instead.
#[allow(clippy::too_many_arguments)]
pub(super) async fn render_from_schedules(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    kind: oncall::OnCallFeedKind,
    context: &OnCallContext,
    window: &FeedWindow,
    keys: &FeedCacheKeys,
    now: DateTime<Utc>,
) -> Result<Option<OnCallOutcome>, PlatformError> {
    let segments = load_schedule_segments(
        state,
        &feed.project_id,
        &context.schedules,
        (window.start, window.end),
        now,
    )
    .await?;
    let capped: Vec<&oncall::ScheduleSegments> = segments
        .iter()
        .filter(|segment| segment.truncated)
        .collect();
    if !capped.is_empty()
        && state
            .calendar_feed_cache
            .last_good(&keys.last_good)
            .await
            .is_some()
    {
        tracing::warn!(feed_id = %feed.id, "an on-call calendar feed hit the iteration cap; serving its last good body");
        return Ok(None);
    }

    // Every schedule's shifts before a personal feed keeps its owner's: a policy's override
    // hands its shift to somebody else, and the owner's own event says so.
    let mut all_shifts: Vec<MaterializedShift> = segments
        .iter()
        .flat_map(|segment| segment.shifts.iter().cloned())
        .collect();
    oncall::sort_by_start(&mut all_shifts);
    let shifts: Vec<MaterializedShift> = match (kind, feed.user_id.as_deref()) {
        (oncall::OnCallFeedKind::Personal, Some(owner)) => all_shifts
            .iter()
            .filter(|shift| shift.user_id.eq_ignore_ascii_case(owner))
            .cloned()
            .collect(),
        _ => all_shifts.clone(),
    };
    let fit = oncall::shrink_window_to_fit(&shifts, window.start, window.end, CALENDAR_MAX_EVENTS);
    let mut notes = Vec::new();
    if fit.truncated {
        notes.push(format!(
            "Shortened to {} days ahead because the feed would exceed {CALENDAR_MAX_EVENTS} events.",
            (i64::from(window.future_days) - fit.days_dropped).max(0)
        ));
    }
    if !capped.is_empty() {
        let names: Vec<&str> = capped
            .iter()
            .map(|segment| segment.schedule_name.as_str())
            .collect();
        notes.push(format!(
            "Some shifts may be missing: the schedule {} is too complex to expand fully. Simplify its layers or shorten the feed window.",
            names.join(", ")
        ));
    }
    let dashboard_url = format!(
        "{}://{}/dashboard",
        state.config.http_protocol.trim().trim_end_matches("://"),
        state.config.host.trim_end_matches('/')
    );
    let (gap_events, gaps_truncated) =
        if kind != oncall::OnCallFeedKind::Personal && feed.include_coverage_gaps {
            oncall::feed_gap_events(
                &segments,
                window.start,
                fit.feed_end,
                feed.minimum_gap_minutes,
                &dashboard_url,
            )
        } else {
            (Vec::new(), false)
        };
    if gaps_truncated {
        notes.push(format!(
            "Only the first {} coverage gaps are shown.",
            oncall::MAX_GAP_EVENTS
        ));
    }
    let rendered = oncall::render(oncall::FeedRender {
        kind,
        shifts: &fit.shifts,
        context_shifts: &all_shifts,
        dashboard_url: &dashboard_url,
        viewer_timezone: context.viewer_timezone.as_deref(),
        calendar_timezone: context.calendar_timezone.as_deref(),
        names: &context.names,
        notes: &notes,
        gap_events,
        now,
    })?;
    let truncated = fit.truncated || !capped.is_empty() || gaps_truncated;
    // `Last-Modified` is when this body was rendered, not the schedules' last edit (which
    // the body carries as LAST-MODIFIED): the body changes with no edit too, as the window
    // rolls at midnight and shifts start, and a client asking with If-Modified-Since alone
    // must not be told nothing changed while its calendar runs out of shifts.
    let kept = CachedCalendarBody {
        etag: compute_strong_etag(&rendered.body),
        body: rendered.body,
        last_modified: now,
        truncated,
    };
    state.calendar_feed_cache.keep_body(&keys.body, &kept).await;
    // A body missing shifts is never the last good one: the next complete render would be
    // shadowed by it on the next failure.
    if capped.is_empty() {
        state
            .calendar_feed_cache
            .keep_last_good(&keys.last_good, &kept)
            .await;
    }
    Ok(Some(OnCallOutcome::Calendar {
        kept,
        stale: false,
        truncated,
    }))
}

/// Each of `schedules`' shifts over `window`, in their order (`loadScheduleSegmentsBatch`):
/// those kept, those another fetch of this process is working out, and the rest worked out
/// together in one pass and kept for the next feed or `/my-shifts` that reads them
/// (`getOrRenderScheduleSegmentsBatch`).
pub(super) async fn load_schedule_segments(
    state: &PlatformDomainState,
    project_id: &str,
    schedules: &[CalendarFeedSchedule],
    window: (DateTime<Utc>, DateTime<Utc>),
    now: DateTime<Utc>,
) -> Result<Vec<oncall::ScheduleSegments>, PlatformError> {
    let (window_start, window_end) = window;
    let cache = &state.calendar_feed_cache;
    let mut found: HashMap<String, oncall::ScheduleSegments> = HashMap::new();
    let mut missing: Vec<CalendarFeedSchedule> = Vec::new();
    let mut mine = Vec::new();
    let mut joining = Vec::new();
    let mut seen = HashSet::new();
    for schedule in schedules {
        if !seen.insert(schedule.id.as_str()) {
            continue;
        }
        let key = segments_key(
            &schedule.id,
            schedule.shift_config_version,
            window_start,
            window_end,
        );
        if let Some(kept) = cache.schedule_segments(&key).await {
            found.insert(schedule.id.clone(), kept);
            continue;
        }
        match cache.claim_segments(&key) {
            RenderClaim::Mine(render) => {
                missing.push(schedule.clone());
                mine.push((schedule.id.clone(), key, render));
            }
            RenderClaim::Theirs(working) => joining.push((schedule.id.clone(), working)),
        }
    }
    if !missing.is_empty() {
        // Failing, every claim is dropped unfinished: whoever waits is told it failed.
        let worked_out = state
            .store
            .materialize_calendar_schedules(project_id, &missing, window_start, window_end, now)
            .await?;
        for (id, key, render) in mine {
            let segments = worked_out
                .iter()
                .find(|segments| segments.schedule_id == id);
            if let Some(segments) = segments {
                cache.keep_schedule_segments(&key, segments).await;
                found.insert(id, segments.clone());
            }
            render.finish(segments);
        }
    }
    for (id, working) in joining {
        let Some(segments) = CalendarFeedCache::joined(working).await else {
            return Err(PlatformError::Internal(
                "a schedule another fetch was working out could not be worked out".to_string(),
            ));
        };
        found.insert(id, segments);
    }
    Ok(schedules
        .iter()
        .filter_map(|schedule| found.remove(&schedule.id))
        .collect())
}

/// The last good body, flagged stale, else nothing at all (`fallBackToLastGood`).
pub(super) async fn last_good_or_unavailable(
    state: &PlatformDomainState,
    keys: &FeedCacheKeys,
) -> OnCallOutcome {
    match state.calendar_feed_cache.last_good(&keys.last_good).await {
        Some(kept) => OnCallOutcome::Calendar {
            kept,
            stale: true,
            truncated: true,
        },
        None => OnCallOutcome::Unavailable,
    }
}

/// What a served fetch of a calendar feed tells its settings (`recordFetch`): one more fetch,
/// when, the kind of calendar app (never the raw `User-Agent`), and whether what it was served
/// left events out (an on-call feed's alone); written for a `GET` at most once in five
/// minutes (`shouldRecordFetch`). The calendar is sent whether or not this could be written.
pub(super) async fn record_feed_fetch(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    method: &Method,
    headers: &HeaderMap,
    now: DateTime<Utc>,
    truncated: bool,
) {
    if !oncall::should_record_fetch(*method == Method::GET, feed.last_fetched_at, now) {
        return;
    }
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok());
    let mut fetched = feed.clone();
    fetched.fetch_count = fetched.fetch_count.saturating_add(1);
    fetched.last_fetched_at = Some(now);
    fetched.last_fetched_client = Some(
        oncall::classify_calendar_client(user_agent)
            .unwrap_or("Other")
            .to_string(),
    );
    fetched.last_render_truncated = truncated;
    if let Err(err) = state.store.record_calendar_feed_fetch(&fetched).await {
        tracing::warn!(%err, feed_id = %feed.id, "could not record a calendar feed's fetch");
    }
}

/// An on-call feed's days and the instants it runs between
/// (`CalendarFeedWindow.computeFeedWindow`).
pub(super) struct FeedWindow {
    pub(super) past_days: u32,
    pub(super) future_days: u32,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
}

/// From midnight (UTC) `past_days` ago to the end of the `future_days`-th day after today,
/// each clamped as `CalendarFeedWindow` clamps it.
pub(super) fn feed_window(feed: &CalendarFeedRecord, now: DateTime<Utc>) -> FeedWindow {
    let past_days = feed.past_days.min(MAX_ON_CALL_PAST_DAYS);
    let future_days = feed
        .future_days
        .clamp(MIN_ON_CALL_FUTURE_DAYS, MAX_ON_CALL_FUTURE_DAYS);
    let midnight = now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc();
    FeedWindow {
        past_days,
        future_days,
        start: midnight - Duration::days(i64::from(past_days)),
        end: midnight + Duration::days(i64::from(future_days) + 1),
    }
}

/// How long a calendar may be kept by its client (`CALENDAR_RESPONSE_MAX_AGE_SECONDS`).
pub(super) const CALENDAR_RESPONSE_MAX_AGE_SECONDS: i64 = 300;

/// An instant as HTTP dates are written (`Date.toUTCString`).
pub(super) fn http_date(at: DateTime<Utc>) -> String {
    at.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// Whether the client's copy is the one it would be sent (Express's `req.fresh`): a request
/// that asks with neither `If-None-Match` nor `If-Modified-Since`, or with
/// `Cache-Control: no-cache`, never is; `If-None-Match` must name this `ETag` (`*` names any),
/// and `If-Modified-Since` must be no earlier than `Last-Modified`.
pub(super) fn is_fresh(req_headers: &HeaderMap, etag: &str, last_modified: DateTime<Utc>) -> bool {
    let text = |name: header::HeaderName| req_headers.get(name).and_then(|v| v.to_str().ok());
    let modified_since = text(header::IF_MODIFIED_SINCE);
    let none_match = text(header::IF_NONE_MATCH);
    if modified_since.is_none() && none_match.is_none() {
        return false;
    }
    let asks_no_cache = text(header::CACHE_CONTROL).is_some_and(|value| {
        value
            .split(',')
            .any(|directive| directive.trim() == "no-cache")
    });
    if asks_no_cache {
        return false;
    }
    if let Some(none_match) = none_match.filter(|value| *value != "*") {
        let weak = format!("W/{etag}");
        let named = none_match
            .split([',', ' '])
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .any(|tag| tag == etag || tag == weak || format!("W/{tag}") == etag);
        if !named {
            return false;
        }
    }
    if let Some(since) = modified_since {
        let Ok(since) = DateTime::parse_from_rfc2822(since.trim()) else {
            return false;
        };
        if last_modified.timestamp() > since.timestamp() {
            return false;
        }
    }
    true
}

pub(super) fn compute_strong_etag(body: &str) -> String {
    let digest = hex::encode(Sha256::digest(body.as_bytes()));
    format!("\"{}\"", &digest[..32])
}

/// `Response.sendCalendarResponse`'s headers, with a 304 for a matching `If-None-Match`.
pub(super) fn build_ics_http_response(
    body: &str,
    etag: &str,
    last_modified: DateTime<Utc>,
    disposition: &'static str,
    warning: Option<&'static str>,
    req_headers: &HeaderMap,
    is_head: bool,
) -> Response {
    let headers = (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/calendar; charset=utf-8"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static(disposition),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=300"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        [
            (header::ETAG, etag.to_string()),
            (header::LAST_MODIFIED, http_date(last_modified)),
            (
                header::EXPIRES,
                http_date(Utc::now() + Duration::seconds(CALENDAR_RESPONSE_MAX_AGE_SECONDS)),
            ),
        ],
        warning.map(|w| [(header::WARNING, HeaderValue::from_static(w))]),
    );

    if is_fresh(req_headers, etag, last_modified) {
        return (StatusCode::NOT_MODIFIED, headers, ()).into_response();
    }
    if is_head {
        return (StatusCode::OK, headers, ()).into_response();
    }
    (StatusCode::OK, headers, body.to_string()).into_response()
}

// ============================================================================
// Session Calendar Feed Management Routes
// ============================================================================

/// A feed's settings as its status gives them (`buildFeedStatus`): a personal feed's whether
/// it shows the shifts its owner covers for others, and its days; a schedule or project
/// feed's whether it shows coverage gaps and the shortest it shows, its days, and whether
/// its link is regenerated when a member leaves; a maintenance feed's fixed window (`90`..`365`).
/// A feed that does not exist yet has the settings a new one starts with (`defaultSettings`).
pub(super) fn feed_settings_json(
    feed: Option<&CalendarFeedRecord>,
    kind: CalendarFeedKind,
) -> Value {
    let (past_days, future_days) = feed.map_or(
        (DEFAULT_ON_CALL_PAST_DAYS, DEFAULT_ON_CALL_FUTURE_DAYS),
        |f| (f.past_days, f.future_days),
    );
    match kind {
        CalendarFeedKind::OnCallUser => json!({
            "includeCoveringShifts": feed.is_none_or(|f| f.include_covering_shifts),
            "pastDays": past_days,
            "futureDays": future_days,
        }),
        CalendarFeedKind::OnCallSchedule | CalendarFeedKind::OnCallProject => json!({
            "includeCoverageGaps": feed.is_some_and(|f| f.include_coverage_gaps),
            "minimumGapMinutes": feed.map_or(60, |f| f.minimum_gap_minutes),
            "pastDays": past_days,
            "futureDays": future_days,
            "rotateWhenMemberLeaves": feed.is_some_and(|f| f.rotate_when_member_leaves),
        }),
        CalendarFeedKind::ScheduledMaintenanceProject => json!({
            "pastDays": TEAM_MAINTENANCE_PAST_DAYS,
            "futureDays": TEAM_MAINTENANCE_FUTURE_DAYS,
        }),
    }
}

pub(super) fn build_feed_status_json(
    state: &PlatformDomainState,
    feed: Option<&CalendarFeedRecord>,
    kind: CalendarFeedKind,
) -> Value {
    let settings = feed_settings_json(feed, kind);
    let host_warning = calendar_feed_urls::get_host_warning(&state.config.host);
    let protocol_warning =
        calendar_feed_urls::get_protocol_warning(kind, &state.config.http_protocol);
    let private_host = calendar_feed_urls::get_private_host(&state.config.host);

    let Some(f) = feed else {
        let mut absent = json!({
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
            "settings": settings,
            "urls": Value::Null,
            "hostWarning": host_warning,
            "protocolWarning": protocol_warning,
            "privateHost": private_host,
        });
        if kind == CalendarFeedKind::ScheduledMaintenanceProject {
            if let Some(fields) = absent.as_object_mut() {
                fields.insert("refusedReason".to_string(), Value::Null);
            }
        }
        return absent;
    };

    let token = ou_crypto::decrypt_strict(&f.encrypted_token, &state.config.encryption_secret)
        .filter(|tok| {
            is_valid_calendar_token_shape(tok)
                && !f.token_hash.is_empty()
                && bool::from(
                    hash_calendar_feed_token(tok)
                        .as_bytes()
                        .ct_eq(f.token_hash.to_ascii_lowercase().as_bytes()),
                )
        });
    let needs_regeneration = token.is_none();
    let urls = token.map(|tok| {
        calendar_feed_urls::build_feed_urls(
            kind,
            &tok,
            &state.config.host,
            &state.config.http_protocol,
        )
    });
    let token_hint = (!f.token_hint.is_empty()).then_some(f.token_hint.as_str());
    let last_fetched_client = f.last_fetched_client.as_deref().filter(|s| !s.is_empty());
    let last_render_truncated = if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        false
    } else {
        f.last_render_truncated
    };

    let mut status = json!({
        "exists": true,
        "feedId": f.id,
        "isEnabled": f.is_enabled,
        "needsRegeneration": needs_regeneration,
        "tokenHint": token_hint,
        "rotatedAt": oncall::iso_millis(f.rotated_at),
        "previousTokenExpiresAt": f.previous_token_expires_at.map(oncall::iso_millis),
        "lastFetchedAt": f.last_fetched_at.map(oncall::iso_millis),
        "lastFetchedClient": last_fetched_client,
        "fetchCount": f.fetch_count,
        "lastRenderTruncated": last_render_truncated,
        "settings": settings,
        "urls": urls,
        "hostWarning": host_warning,
        "protocolWarning": protocol_warning,
        "privateHost": private_host,
    });
    if kind == CalendarFeedKind::ScheduledMaintenanceProject {
        if let Some(fields) = status.as_object_mut() {
            fields.insert("refusedReason".to_string(), Value::Null);
        }
    }
    status
}

pub(super) async fn rotate_or_mint_feed(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    project_id: &str,
    user_id: Option<&str>,
    schedule_id: Option<&str>,
    calendar_name: &str,
) -> StoreResult<CalendarFeedRecord> {
    let now = state.config.now();
    let plaintext = mint_calendar_feed_token();
    let new_hash = hash_calendar_feed_token(&plaintext);
    let hint = calendar_token_hint(&plaintext);
    let encrypted = ou_crypto::encrypt(&plaintext, &state.config.encryption_secret);

    let feed = if let Some(mut existing) = state
        .store
        .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
        .await?
    {
        existing.previous_token_hash = Some(existing.token_hash.clone());
        existing.previous_token_expires_at = Some(now + Duration::days(PREVIOUS_TOKEN_GRACE_DAYS));
        existing.token_hash = new_hash;
        existing.token_hint = hint;
        existing.encrypted_token = encrypted;
        existing.rotated_at = now;
        existing.is_enabled = true;
        existing
    } else {
        CalendarFeedRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            project_id: project_id.to_string(),
            user_id: user_id.map(ToString::to_string),
            schedule_id: schedule_id.map(ToString::to_string),
            calendar_name: calendar_name.to_string(),
            is_enabled: true,
            plan_enabled: true,
            owner_is_project_member: true,
            include_covering_shifts: true,
            include_coverage_gaps: false,
            minimum_gap_minutes: 60,
            rotate_when_member_leaves: false,
            encrypted_token: encrypted,
            token_hash: new_hash,
            token_hint: hint,
            rotated_at: now,
            previous_token_hash: None,
            previous_token_expires_at: None,
            past_days: DEFAULT_ON_CALL_PAST_DAYS,
            future_days: DEFAULT_ON_CALL_FUTURE_DAYS,
            refresh_interval: "PT1H".to_string(),
            last_modified: now,
            fetch_count: 0,
            last_fetched_at: None,
            last_fetched_client: None,
            last_render_truncated: false,
            simulate_render_error: false,
            simulate_render_delay_ms: 0,
        }
    };
    state.store.upsert_calendar_feed(feed.clone()).await?;
    Ok(feed)
}

pub(super) async fn on_call_user_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::OnCallUser,
            &project_id,
            Some(&user_id),
            None,
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallUser,
    )))
}

pub(super) async fn on_call_user_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::OnCall).await?;
    assert_can_write(&principal)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::OnCallUser,
        &project_id,
        Some(&user_id),
        None,
        "My On-Call Shifts",
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallUser,
    )))
}

pub(super) async fn on_call_schedule_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::OnCallSchedule,
            &project_id,
            None,
            Some(&schedule_id),
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallSchedule,
    )))
}

pub(super) async fn on_call_schedule_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    on_call_schedule_feed_rotate(State(state), headers, Path(schedule_id)).await
}

pub(super) async fn on_call_schedule_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::OnCall).await?;
    assert_can_write(&principal)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::OnCallSchedule,
        &project_id,
        None,
        Some(&schedule_id),
        &format!("On-Call Schedule {schedule_id}"),
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallSchedule,
    )))
}

pub(super) async fn on_call_project_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    if !principal.reads_every_record_of("OnCallDutyPolicySchedule") {
        let mut refused = build_feed_status_json(&state, None, CalendarFeedKind::OnCallProject);
        if let Some(fields) = refused.as_object_mut() {
            fields.insert(
                "refusedReason".to_string(),
                Value::String(
                    "You can see only some of this project's on-call schedules, so its calendar link, which shows every schedule, is not yours to use. Ask a Project Admin for access to every schedule."
                        .to_string(),
                ),
            );
        }
        return Ok(Json(refused));
    }
    let existing = state
        .store
        .find_calendar_feed_by_scope(CalendarFeedKind::OnCallProject, &project_id, None, None)
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::OnCallProject,
    )))
}

pub(super) async fn on_call_project_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    on_call_project_feed_rotate(State(state), headers).await
}

pub(super) async fn on_call_project_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::OnCall).await?;
    assert_can_write(&principal)?;
    assert_on_plan(&state.config, headers.props()?, PlanType::Growth)?;
    if !principal.reads_every_record_of("OnCallDutyPolicySchedule") {
        return Err(PlatformError::BadData(
            "You can see only some of this project's on-call schedules, so its calendar link is not yours to publish or rotate.".to_string(),
        ));
    }
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::OnCallProject,
        &project_id,
        None,
        None,
        "Project On-Call Calendar",
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::OnCallProject,
    )))
}

/// The caller's own shifts between `from` and `to` (`MY_SHIFTS_ROUTE`): in the project of
/// their `tenantid` when they send one (the Dashboard), else in every project they are a
/// member of now (the mobile app), worked out from each schedule's layers and overrides
/// through the schedules the feeds keep, those to come as well as the current one, by start
/// (`materializeUserShifts`). Held to half the render slots, so the feeds' calendar clients
/// always have the other half: none free is a 503 the mobile app answers with its roster.
pub(super) async fn on_call_my_shifts(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, PlatformError> {
    let principal = assert_credentials_present(&headers)?;
    let Some(user_id) = principal.user_id.clone() else {
        return Err(PlatformError::NotAuthorized(
            "A logged-in user is required.".to_string(),
        ));
    };
    let project_ids = match principal.project_id.clone() {
        Some(_) if !principal.is_project_member => {
            return Err(PlatformError::NotAuthorized(
                "You are not authorized to access this project's data.".to_string(),
            ));
        }
        Some(project_id) => vec![project_id],
        // Never one they left, even while a layer or an override of it still names them.
        None => state.store.list_member_project_ids(&user_id).await?,
    };
    let now = state.config.now();
    let (from, to) = oncall::my_shifts_window(
        query.get("from").map(String::as_str),
        query.get("to").map(String::as_str),
        now,
        i64::from(MAX_ON_CALL_PAST_DAYS),
        i64::from(MAX_ON_CALL_FUTURE_DAYS),
    )
    .map_err(|message| PlatformError::BadData(message.to_string()))?;
    if project_ids.is_empty() {
        return Ok(Json(json!({
            "shifts": [],
            "truncated": false,
            "generatedAt": oncall::iso_millis(now),
        })));
    }
    let Some(_slot) = session_render_slot(&state) else {
        return Err(PlatformError::ServiceUnavailable {
            message: "The calendar feed cannot be rendered right now. Please try again later."
                .to_string(),
            retry_after_secs: Some(oncall::RENDER_CAP_RETRY_AFTER_SECONDS),
        });
    };
    let window = oncall::my_shifts_days(from, to);
    let mut by_project: BTreeMap<String, Vec<CalendarFeedSchedule>> = BTreeMap::new();
    let mut project_names: HashMap<String, String> = HashMap::new();
    for found in state
        .store
        .list_user_shift_schedules(&user_id, &project_ids, window.0, window.1)
        .await?
    {
        if let Some(name) = found.project_name {
            project_names.insert(found.project_id.clone(), name);
        }
        by_project
            .entry(found.project_id)
            .or_default()
            .push(found.schedule);
    }
    let mut segments = Vec::new();
    for (project_id, schedules) in &by_project {
        segments.extend(load_schedule_segments(&state, project_id, schedules, window, now).await?);
    }
    let mut shifts: Vec<MaterializedShift> = segments
        .iter()
        .flat_map(|segment| segment.shifts.iter())
        .filter(|shift| shift.user_id.eq_ignore_ascii_case(&user_id))
        .filter(|shift| shift.start < to && shift.end > from)
        .cloned()
        .collect();
    oncall::sort_by_start(&mut shifts);
    let shifts: Vec<Value> = shifts
        .iter()
        .map(|shift| {
            let project_name = project_names
                .get(&shift.project_id.to_string())
                .map(String::as_str);
            oncall::my_shift_json(shift, project_name, now)
        })
        .collect();
    Ok(Json(json!({
        "shifts": shifts,
        "truncated": segments.iter().any(|segment| segment.truncated),
        "generatedAt": oncall::iso_millis(now),
    })))
}

/// A render slot for a signed-in person's read (`tryAcquireRenderSlot` leaving half the slots
/// free): taken only while more than half of them are free, so the feeds' calendar clients,
/// which answer a 503 with a stale or empty calendar, always have half of them.
pub(super) fn session_render_slot(
    state: &PlatformDomainState,
) -> Option<tokio::sync::SemaphorePermit<'_>> {
    let slots = state.config.calendar_render_concurrency.max(1);
    let kept_for_feeds = (slots / 2).min(slots - 1);
    let slot = state.calendar_render_semaphore.try_acquire().ok()?;
    // One of those kept for the feeds: given back at once.
    if state.calendar_render_semaphore.available_permits() < kept_for_feeds {
        return None;
    }
    Some(slot)
}

pub(super) async fn maintenance_project_feed_current(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        let mut refused =
            build_feed_status_json(&state, None, CalendarFeedKind::ScheduledMaintenanceProject);
        if let Some(fields) = refused.as_object_mut() {
            fields.insert("hostWarning".to_string(), Value::Null);
            fields.insert("protocolWarning".to_string(), Value::Null);
            fields.insert("privateHost".to_string(), Value::Null);
            fields.insert(
                "refusedReason".to_string(),
                Value::String(
                    "You can see only some of this project's maintenance events, so its calendar link, which shows every event, is not yours to use. Ask a Project Admin for access to every event."
                        .to_string(),
                ),
            );
        }
        return Ok(Json(refused));
    }
    let existing = state
        .store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::ScheduledMaintenanceProject,
            &project_id,
            None,
            None,
        )
        .await?;
    Ok(Json(build_feed_status_json(
        &state,
        existing.as_ref(),
        CalendarFeedKind::ScheduledMaintenanceProject,
    )))
}

pub(super) async fn maintenance_project_feed_publish(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    maintenance_project_feed_rotate(State(state), headers).await
}

pub(super) async fn maintenance_project_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state
        .assert_product_is_on(ProductKey::ScheduledMaintenance)
        .await?;
    assert_can_write(&principal)?;
    if !principal.reads_every_record_of("ScheduledMaintenance") {
        return Err(PlatformError::BadData(
            "You must be able to read every scheduled maintenance in the project to manage its calendar link.".to_string(),
        ));
    }
    let feed = rotate_or_mint_feed(
        &state,
        CalendarFeedKind::ScheduledMaintenanceProject,
        &project_id,
        None,
        None,
        "Project Scheduled Maintenance",
    )
    .await?;
    Ok(Json(build_feed_status_json(
        &state,
        Some(&feed),
        CalendarFeedKind::ScheduledMaintenanceProject,
    )))
}
