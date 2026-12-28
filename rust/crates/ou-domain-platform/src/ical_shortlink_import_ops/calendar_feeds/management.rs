//! Authenticated calendar feed status, publish/rotate, and `/my-shifts` handlers.

use super::super::calendar_feeds_rbac::assert_may_ask_for_link_change;
use super::super::{
    calendar_token_hint, hash_calendar_feed_token, is_valid_calendar_token_shape,
    mint_calendar_feed_token, DEFAULT_ON_CALL_FUTURE_DAYS, DEFAULT_ON_CALL_PAST_DAYS,
    MAX_ON_CALL_FUTURE_DAYS, MAX_ON_CALL_PAST_DAYS, PREVIOUS_TOKEN_GRACE_DAYS,
    TEAM_MAINTENANCE_FUTURE_DAYS, TEAM_MAINTENANCE_PAST_DAYS,
};
use super::on_call_render::load_schedule_segments;
use crate::calendar_feed_urls;
use crate::oncall_calendar_feed as oncall;
use crate::state::{
    CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule, PlatformDomainState, StoreResult,
};
use crate::{
    assert_authenticated_project_member, assert_credentials_present, assert_on_plan, PlatformError,
    RequestHeaders,
};
use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService, PlanType, RecordChange};
use ou_domain_incidents::policy_runs::shift_materializer::MaterializedShift;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use subtle::ConstantTimeEq as _;
use uuid::Uuid;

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

pub(in super::super) fn build_feed_status_json(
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

    // As every encrypted column is read: with the key before this one too while it is rotated.
    let token = ou_crypto::read_stored_value(
        &f.encrypted_token,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )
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

fn new_calendar_feed_record(
    kind: CalendarFeedKind,
    project_id: &str,
    user_id: Option<&str>,
    schedule_id: Option<&str>,
    calendar_name: &str,
    encryption_secret: &str,
    now: DateTime<Utc>,
) -> CalendarFeedRecord {
    let plaintext = mint_calendar_feed_token();
    let new_hash = hash_calendar_feed_token(&plaintext);
    let hint = calendar_token_hint(&plaintext);
    let encrypted = ou_crypto::encrypt(&plaintext, encryption_secret);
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
}

/// Publishes a shared calendar feed for `by` if none exists yet, or re-enables an existing feed
/// without rotating its live token (`R2-T3-12` / `#16393`). Purges cached bodies when
/// re-enabling an existing feed (preserving shared schedule segments when minting a brand-new feed).
pub(in super::super) async fn publish_or_enable_feed(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    project_id: &str,
    schedule_id: Option<&str>,
    calendar_name: &str,
    by: &InteractionProps,
) -> StoreResult<CalendarFeedRecord> {
    let now = state.config.now();
    let feed = if let Some(mut existing) = state
        .store
        .find_calendar_feed_by_scope(kind, project_id, None, schedule_id)
        .await?
    {
        if !existing.is_enabled {
            existing.is_enabled = true;
            existing.last_modified = now;
            state.store.upsert_calendar_feed(existing.clone()).await?;
            tell_link_turned_on(state, kind.table_name(), &existing.id, project_id, by).await;
        }
        state.calendar_feed_cache.clear_in_process_state();
        existing
    } else {
        let created = new_calendar_feed_record(
            kind,
            project_id,
            None,
            schedule_id,
            calendar_name,
            &state.config.encryption_secret,
            now,
        );
        state.store.upsert_calendar_feed(created.clone()).await?;
        tell_link_published(state, &created, by).await;
        created
    };
    Ok(feed)
}

/// Rotates an existing shared calendar feed's token for `by`, returning `404 NotFound` when the feed
/// has not been published yet (`R2-T3-12` / `#16393`). Always purges cached bodies.
pub(in super::super) async fn rotate_existing_feed(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    project_id: &str,
    schedule_id: Option<&str>,
    not_found_message: &str,
    by: &InteractionProps,
) -> Result<CalendarFeedRecord, PlatformError> {
    let Some(mut existing) = state
        .store
        .find_calendar_feed_by_scope(kind, project_id, None, schedule_id)
        .await?
    else {
        return Err(PlatformError::NotFound(not_found_message.to_string()));
    };
    let replaced = link_told(&existing);
    let now = state.config.now();
    let plaintext = mint_calendar_feed_token();
    let new_hash = hash_calendar_feed_token(&plaintext);
    let hint = calendar_token_hint(&plaintext);
    let encrypted = ou_crypto::encrypt(&plaintext, &state.config.encryption_secret);
    existing.previous_token_hash = Some(existing.token_hash.clone());
    existing.previous_token_expires_at = Some(now + Duration::days(PREVIOUS_TOKEN_GRACE_DAYS));
    existing.token_hash = new_hash;
    existing.token_hint = hint;
    existing.encrypted_token = encrypted;
    existing.rotated_at = now;
    existing.last_modified = now;
    state.store.upsert_calendar_feed(existing.clone()).await?;
    state.calendar_feed_cache.clear_in_process_state();
    tell_link_reset(state, &existing, replaced, by).await;
    Ok(existing)
}

/// What says in the audit log that a link was made anew, and when
/// (`CALENDAR_FEED_ROTATION_AUDIT_COLUMNS`): never the link itself.
fn link_told(feed: &CalendarFeedRecord) -> PgRow {
    PgRow::from_iter([
        ("tokenHint".to_string(), json!(feed.token_hint)),
        (
            "rotatedAt".to_string(),
            json!(oncall::iso_millis(feed.rotated_at)),
        ),
    ])
}

/// Where the audit log is told of a feed: the service, its table, its ID and its project's.
fn audited_as<'a>(
    state: &'a PlatformDomainState,
    table_name: &str,
    feed_id: &str,
    project_id: &str,
) -> Option<(
    &'a PgService,
    &'static PgTableDescriptor,
    Uuid,
    Option<Uuid>,
)> {
    let service = state.hooked_service.as_deref()?;
    let table = find_table(table_name)?;
    let id = Uuid::parse_str(feed_id).ok()?;
    Some((service, table, id, Uuid::parse_str(project_id).ok()))
}

/// Tells the project's audit log that `by` published `feed`: whoever has its link reads the
/// calendar without signing in. The link itself is in no entry.
async fn tell_link_published(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    by: &InteractionProps,
) {
    let table_name = feed.kind.table_name();
    if let Some((service, table, id, project)) =
        audited_as(state, table_name, &feed.id, &feed.project_id)
    {
        service
            .record_create_in_audit_log(table, id, project, by)
            .await;
    }
}

/// Tells the project's audit log that `by` turned the link of a feed on again.
pub(in super::super) async fn tell_link_turned_on(
    state: &PlatformDomainState,
    table_name: &str,
    feed_id: &str,
    project_id: &str,
    by: &InteractionProps,
) {
    if let Some((service, table, id, project)) = audited_as(state, table_name, feed_id, project_id)
    {
        let is_on = |is_on: bool| PgRow::from_iter([("isEnabled".to_string(), json!(is_on))]);
        let turned_on = RecordChange::new(id, project, Some(is_on(false)), is_on(true));
        service
            .record_update_in_audit_log(table, turned_on, by)
            .await;
    }
}

/// Tells the project's audit log that `by` made the link of `feed` anew, which ends the old one for
/// everybody who holds it (`CalendarFeedRotationAuditLog.record`).
async fn tell_link_reset(
    state: &PlatformDomainState,
    feed: &CalendarFeedRecord,
    replaced: PgRow,
    by: &InteractionProps,
) {
    let table_name = feed.kind.table_name();
    if let Some((service, table, id, project)) =
        audited_as(state, table_name, &feed.id, &feed.project_id)
    {
        let reset = RecordChange::new(id, project, Some(replaced), link_told(feed));
        let reset = reset.telling(&["tokenHint", "rotatedAt"]);
        service.record_update_in_audit_log(table, reset, by).await;
    }
}

async fn rotate_or_mint_feed(
    state: &PlatformDomainState,
    kind: CalendarFeedKind,
    project_id: &str,
    user_id: Option<&str>,
    schedule_id: Option<&str>,
    calendar_name: &str,
) -> StoreResult<CalendarFeedRecord> {
    let now = state.config.now();
    let (feed, rotated_existing) = if let Some(mut existing) = state
        .store
        .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
        .await?
    {
        let plaintext = mint_calendar_feed_token();
        let new_hash = hash_calendar_feed_token(&plaintext);
        let hint = calendar_token_hint(&plaintext);
        let encrypted = ou_crypto::encrypt(&plaintext, &state.config.encryption_secret);
        existing.previous_token_hash = Some(existing.token_hash.clone());
        existing.previous_token_expires_at = Some(now + Duration::days(PREVIOUS_TOKEN_GRACE_DAYS));
        existing.token_hash = new_hash;
        existing.token_hint = hint;
        existing.encrypted_token = encrypted;
        existing.rotated_at = now;
        existing.last_modified = now;
        existing.is_enabled = true;
        (existing, true)
    } else {
        (
            new_calendar_feed_record(
                kind,
                project_id,
                user_id,
                schedule_id,
                calendar_name,
                &state.config.encryption_secret,
                now,
            ),
            false,
        )
    };
    state.store.upsert_calendar_feed(feed.clone()).await?;
    if rotated_existing {
        state.calendar_feed_cache.clear_in_process_state();
    }
    Ok(feed)
}

pub(in super::super) async fn on_call_user_feed_current(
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

pub(in super::super) async fn on_call_user_feed_rotate(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, user_id, project_id) =
        assert_may_ask_for_link_change(&state, &headers, ProductKey::OnCall).await?;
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

/// The caller's own shifts between `from` and `to` (`MY_SHIFTS_ROUTE`): in the project of
/// their `tenantid` when they send one (the Dashboard), else in every project they are a
/// member of now (the mobile app), worked out from each schedule's layers and overrides
/// through the schedules the feeds keep, those to come as well as the current one, by start
/// (`materializeUserShifts`). Held to half the render slots, so the feeds' calendar clients
/// always have the other half: none free is a 503 the mobile app answers with its roster.
pub(in super::super) async fn on_call_my_shifts(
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
