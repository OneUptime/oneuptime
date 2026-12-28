//! On-call `.ics` calendar feed context resolution, shift materialization, and caching.

use super::super::{
    CALENDAR_MAX_EVENTS, MAX_ON_CALL_FUTURE_DAYS, MAX_ON_CALL_PAST_DAYS, MIN_ON_CALL_FUTURE_DAYS,
    STALE_WARNING_HEADER,
};
use super::{build_ics_http_response, compute_strong_etag, record_feed_fetch};
use crate::calendar_feed_cache::{
    segments_key, CachedCalendarBody, CalendarFeedCache, FeedCacheKeys, RenderClaim,
};
use crate::oncall_calendar_feed as oncall;
use crate::state::{
    CalendarFeedFacts, CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule,
    PlatformDomainState,
};
use crate::{PlatformError, RequestHeaders};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::policy_runs::shift_materializer::MaterializedShift;
use ou_workers::node_dates::clock_is_twelve_hour;
use std::collections::{HashMap, HashSet};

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
/// Resolved inputs for serving one public on-call `.ics` request.
pub(super) struct OnCallFeedRequest<'a> {
    pub(super) feed: &'a CalendarFeedRecord,
    pub(super) matched_previous: bool,
    pub(super) hash: &'a str,
    pub(super) schedule_filter: Option<&'a str>,
    pub(super) now: DateTime<Utc>,
}

pub(super) async fn serve_on_call_feed(
    state: &PlatformDomainState,
    method: &Method,
    headers: &RequestHeaders,
    req: &OnCallFeedRequest<'_>,
) -> Response {
    let OnCallFeedRequest {
        feed,
        matched_previous,
        hash,
        schedule_filter,
        now,
    } = *req;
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
    /// Whether the person whose feed it is chose the 12-hour clock.
    pub(super) is_twelve_hour: bool,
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
                is_twelve_hour: false,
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
                is_twelve_hour: false,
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
            let clock = facts.owner_clock_format.as_deref();
            Ok(OnCallContext {
                schedules: facts.schedules,
                names,
                calendar_timezone: viewer.clone(),
                viewer_timezone: viewer,
                is_twelve_hour: clock.and_then(clock_is_twelve_hour).unwrap_or(false),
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
    let mut keys = FeedCacheKeys::new(
        feed,
        hash,
        schedule_filter,
        window.past_days,
        window.future_days,
        &context.schedules,
        now,
    );
    if context.is_twelve_hour {
        keys = keys.on_twelve_hour_clock();
    }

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
    match render_from_schedules(
        state,
        feed,
        &OnCallRenderPlan {
            kind,
            context: &context,
            window: &window,
            keys: &keys,
            now,
        },
    )
    .await
    {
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
/// Resolved context, window, and cache keys for materializing an on-call `.ics` body.
struct OnCallRenderPlan<'a> {
    kind: oncall::OnCallFeedKind,
    context: &'a OnCallContext,
    window: &'a FeedWindow,
    keys: &'a FeedCacheKeys,
    now: DateTime<Utc>,
}

async fn render_from_schedules(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    plan: &OnCallRenderPlan<'_>,
) -> Result<Option<OnCallOutcome>, PlatformError> {
    let OnCallRenderPlan {
        kind,
        context,
        window,
        keys,
        now,
    } = *plan;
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
        is_twelve_hour: context.is_twelve_hour,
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
