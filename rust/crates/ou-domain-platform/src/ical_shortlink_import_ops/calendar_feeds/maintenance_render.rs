//! Scheduled maintenance team calendar feed rendering and caching.

use super::{build_ics_http_response, compute_strong_etag, record_feed_fetch};
use crate::calendar_feed_cache::{
    maintenance_key, CachedCalendarBody, CalendarFeedCache, RenderClaim,
};
use crate::calendar_feed_urls;
use crate::maintenance_calendar;
use crate::state::{CalendarFeedRecord, PlatformDomainState};
use crate::{PlatformError, RequestHeaders};
use axum::http::Method;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};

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
