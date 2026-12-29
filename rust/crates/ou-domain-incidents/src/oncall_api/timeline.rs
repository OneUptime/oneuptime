//! `OnCallScheduleTimelineAPI`.

use super::*;
use crate::policy_runs::resolved_shifts::resolve_shifts;
use crate::schedule_math::OverrideMeta;
use crate::state::PagingPolicy;

// ============================================================================
// 7. OnCallScheduleTimelineAPI
// ============================================================================

/// How far back the timeline reads (`TIMELINE_MAX_PAST_DAYS`).
pub(super) const TIMELINE_MAX_PAST_DAYS: i64 = 180;
/// How far ahead the timeline reads (`TIMELINE_MAX_FUTURE_DAYS`).
pub(super) const TIMELINE_MAX_FUTURE_DAYS: i64 = 365;
/// The widest window the timeline serves (`TIMELINE_MAX_SPAN_DAYS`).
pub(super) const TIMELINE_MAX_SPAN_DAYS: i64 = 45;
/// Default span when `to` is absent (`TIMELINE_DEFAULT_SPAN_DAYS`).
pub(super) const TIMELINE_DEFAULT_SPAN_DAYS: i64 = 7;
/// Maximum schedules returned in one timeline response (`TIMELINE_MAX_SCHEDULES`).
pub(super) const TIMELINE_MAX_SCHEDULES: usize = 250;
/// Fallback display name when a shift's user has no resolved name or email
/// (`OnCallCalendarFeedUtil.FALLBACK_USER_NAME`).
pub(super) const TIMELINE_FALLBACK_USER_NAME: &str = "Unnamed user";
/// Fallback team name when an owner team row has an empty name (`OnCallScheduleTimelineAPI`).
pub(super) const TIMELINE_FALLBACK_TEAM_NAME: &str = "Unnamed team";

/// `OnCallDutyPolicySchedule` table permissions (`ModelPermissions`).
pub(super) const ONCALL_SCHEDULE_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE);

/// `OnCallDutyPolicyScheduleLayerUser` table permissions (`ModelPermissions`).
pub(super) const ONCALL_SCHEDULE_LAYER_USER_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_LAYER_USER);

/// `OnCallDutyPolicyScheduleOwnerTeam` table permissions (`ModelPermissions`).
pub(super) const ONCALL_SCHEDULE_OWNER_TEAM_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_SCHEDULE_OWNER_TEAM);

/// `OnCallDutyPolicyUserOverride` table permissions (`ModelPermissions`).
pub(super) const ONCALL_USER_OVERRIDE_MODEL: ModelPermissions =
    ModelPermissions::from_ir(ir_table_permissions::ON_CALL_DUTY_POLICY_USER_OVERRIDE);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleTimelineOverrideJson {
    original_user_id: String,
    original_user_name: String,
    override_starts_at: String,
    override_ends_at: String,
    on_call_duty_policy_id: Option<String>,
    /// The schedule, for an override on it alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    on_call_duty_policy_schedule_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_skip: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleTimelineShiftJson {
    shift_key: String,
    user_id: String,
    user_name: String,
    start: String,
    end: String,
    layer_id: Option<String>,
    layer_name: Option<String>,
    #[serde(rename = "override")]
    override_info: Option<ScheduleTimelineOverrideJson>,
}

/// The shifts during which one of the policies that page the schedule pages somebody else than the
/// schedule has on call, because of an override of its own.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleTimelinePolicyShiftsJson {
    policy_id: String,
    policy_name: String,
    shifts: Vec<ScheduleTimelineShiftJson>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleTimelineIntervalJson {
    start: String,
    end: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleTimelineScheduleJson {
    schedule_id: String,
    schedule_name: String,
    schedule_timezone: Option<String>,
    owner_team_ids: Vec<String>,
    is_current_user_on_roster: bool,
    truncated: bool,
    shifts: Vec<ScheduleTimelineShiftJson>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    policy_shifts: Vec<ScheduleTimelinePolicyShiftsJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    on_call_hours: Option<Vec<ScheduleTimelineIntervalJson>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    off_hours_until: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleTimelineTeamJson {
    team_id: String,
    team_name: String,
    is_current_user_member: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    team_created_at: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleTimelineResponse {
    from: String,
    to: String,
    generated_at: String,
    truncated: bool,
    total_schedule_count: usize,
    schedules_truncated: bool,
    schedules: Vec<ScheduleTimelineScheduleJson>,
    teams: Vec<ScheduleTimelineTeamJson>,
}

/// Formats a UTC timestamp in JavaScript `Date.prototype.toISOString()` format (`.sssZ`).
pub(super) fn iso_millis(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Parses URL query parameters, keeping the first occurrence of any repeated key
/// (matching Express `Array.isArray(raw) ? raw[0] : raw` in `OnCallScheduleTimelineAPI.ts`).
pub(super) fn parse_first_query_params(raw_query: Option<&str>) -> HashMap<String, String> {
    let mut params = HashMap::new();
    if let Some(raw) = raw_query {
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            params
                .entry(key.into_owned())
                .or_insert_with(|| value.into_owned());
        }
    }
    params
}

/// Parses an ISO-8601 date/time query parameter (`ScheduleTimelineUtil.readDate`).
pub(super) fn parse_timeline_date_param(
    value: Option<&str>,
    name: &str,
    required: bool,
) -> Result<Option<DateTime<Utc>>, DomainError> {
    let Some(raw) = value.filter(|s| !s.is_empty()) else {
        if required {
            return Err(DomainError::BadData(format!("{name} is required.")));
        }
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::BadData(format!(
            "{name} must be an ISO 8601 date."
        )));
    }
    if let Ok(dt) = trimmed.parse::<DateTime<Utc>>() {
        return Ok(Some(dt));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(Some(dt.with_timezone(&Utc)));
    }
    if let Ok(naive_dt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f") {
        return Ok(Some(DateTime::<Utc>::from_naive_utc_and_offset(
            naive_dt, Utc,
        )));
    }
    if let Some(naive_dt) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
    {
        return Ok(Some(DateTime::<Utc>::from_naive_utc_and_offset(
            naive_dt, Utc,
        )));
    }
    Err(DomainError::BadData(format!(
        "{name} must be an ISO 8601 date."
    )))
}

/// The window the timeline serves for the one asked (`ScheduleTimelineUtil.clampWindow`): one
/// too wide or too far away is pulled back in rather than refused - at most 45 days, from 180
/// days back to 365 ahead - and one wholly outside that range is the one day at its edge.
pub(super) fn clamp_timeline_window(
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let span_cap = from
        .checked_add_signed(Duration::days(TIMELINE_MAX_SPAN_DAYS))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let to = to.min(span_cap);
    let addressable_from = now - Duration::days(TIMELINE_MAX_PAST_DAYS);
    let addressable_to = now + Duration::days(TIMELINE_MAX_FUTURE_DAYS);
    let clamped_from = from.max(addressable_from);
    let clamped_to = to.min(addressable_to);
    if clamped_to > clamped_from {
        (clamped_from, clamped_to)
    } else if to <= addressable_from {
        (addressable_from, addressable_from + Duration::days(1))
    } else {
        (addressable_to - Duration::days(1), addressable_to)
    }
}

/// Validates and clamps the requested `[from, to)` window (`readTimelineWindow`).
pub(super) fn read_timeline_window(
    params: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), DomainError> {
    let from = parse_timeline_date_param(params.get("from").map(String::as_str), "from", true)?
        .ok_or_else(|| DomainError::BadData("from is required.".to_string()))?;
    let to = match parse_timeline_date_param(params.get("to").map(String::as_str), "to", false)? {
        Some(dt) => dt,
        None => from
            .checked_add_signed(Duration::days(TIMELINE_DEFAULT_SPAN_DAYS))
            .unwrap_or(DateTime::<Utc>::MAX_UTC),
    };
    if to <= from {
        return Err(DomainError::BadData("to must be after from.".to_string()));
    }
    Ok(clamp_timeline_window(from, to, now))
}

/// Validates the optional `?teamId=` filter (`readTimelineTeamFilter`).
pub(super) fn read_timeline_team_filter(
    params: &HashMap<String, String>,
) -> Result<Option<String>, DomainError> {
    let Some(raw) = params.get("teamId") else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    parse_uuid(trimmed, "teamId must be a valid id.").map(Some)
}

/// Midnight UTC at the start of `at`'s calendar day.
pub(super) fn start_of_utc_day(at: DateTime<Utc>) -> DateTime<Utc> {
    at.date_naive().and_hms_opt(0, 0, 0).map_or(at, |naive| {
        DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc)
    })
}

/// Widens `[from, to)` to whole UTC days for shift expansion (`ScheduleTimelineUtil.getCacheWindow`),
/// keeping shift boundaries and `shiftKey`s stable across client timezones.
pub(super) fn timeline_cache_window(
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let window_start = start_of_utc_day(from);
    let end_day_start = start_of_utc_day(to);
    let window_end = if to > end_day_start {
        end_day_start
            .checked_add_signed(Duration::days(1))
            .unwrap_or(DateTime::<Utc>::MAX_UTC)
    } else {
        end_day_start
    };
    (window_start, window_end)
}

/// Clips on-call hours intervals to `[window_from, window_to)` in chronological order
/// (`ScheduleTimelineUtil.toTimelineIntervals`).
pub(super) fn clip_timeline_intervals(
    intervals: Vec<UtcInterval>,
    window_from: DateTime<Utc>,
    window_to: DateTime<Utc>,
) -> Vec<ScheduleTimelineIntervalJson> {
    let mut clipped: Vec<UtcInterval> = intervals
        .into_iter()
        .filter_map(|(s, e)| {
            let cs = s.max(window_from);
            let ce = e.min(window_to);
            (ce > cs).then_some((cs, ce))
        })
        .collect();
    clipped.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    clipped
        .into_iter()
        .map(|(s, e)| ScheduleTimelineIntervalJson {
            start: iso_millis(s),
            end: iso_millis(e),
        })
        .collect()
}

/// Checks `BillingPermissions.checkFeatureIsOnPlan(OnCallDutyPolicySchedule, props, Read)`:
/// working out who is on call over time requires the Growth plan or above (or self-hosted
/// without billing enabled).
pub(super) fn check_schedule_timeline_billing_plan(
    state: &IncidentsDomainState,
    props: &InteractionProps,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    if props.is_subscription_unpaid {
        return Err(DomainError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    match props.current_plan {
        Some(current) if current.satisfies(PlanType::Growth) => Ok(()),
        Some(_) => Err(DomainError::PaymentRequired(plan_required_message(
            PlanType::Growth,
        ))),
        None if state.is_billing_enabled() => {
            Err(DomainError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()))
        }
        None => Ok(()),
    }
}

/// `CommonAPI.assertCanReadTable`: requires an allow grant from `model`'s read list and no
/// unlabelled team block on any of them; root and master admins pass.
pub(super) fn assert_can_read_table(
    model: &ModelPermissions,
    props: &InteractionProps,
    message: &str,
) -> Result<(), DomainError> {
    if props.is_root {
        return Ok(());
    }
    assert_can_operate_on_table(model, props, DatabaseRequestType::Read, message)
        .map_err(DomainError::from)
}

/// Whether the caller may read user overrides (`canReadUserOverrides`).
pub(super) fn can_read_user_overrides(props: &InteractionProps) -> bool {
    assert_can_read_table(&ONCALL_USER_OVERRIDE_MODEL, props, "").is_ok()
}

pub(super) fn empty_timeline_response(
    window_from: DateTime<Utc>,
    window_to: DateTime<Utc>,
    now: DateTime<Utc>,
) -> ScheduleTimelineResponse {
    ScheduleTimelineResponse {
        from: iso_millis(window_from),
        to: iso_millis(window_to),
        generated_at: iso_millis(now),
        truncated: false,
        total_schedule_count: 0,
        schedules_truncated: false,
        schedules: Vec::new(),
        teams: Vec::new(),
    }
}

/// Pre-projection data resolved for one schedule before batching user display name lookups.
pub(super) struct ResolvedTimelineSchedule {
    schedule: OnCallScheduleRecord,
    owner_team_ids: Vec<String>,
    is_current_user_on_roster: bool,
    truncated: bool,
    shifts: Vec<TimelineShift>,
    /// Of each policy that pages somebody else than the schedule has on call, those shifts.
    policy_shifts: Vec<(PagingPolicy, Vec<TimelineShift>)>,
    layer_names: HashMap<String, String>,
    on_call_hours: Option<Vec<ScheduleTimelineIntervalJson>>,
    off_hours_until: Option<String>,
}

/// Resolves display name for `user_id`, falling back to [`TIMELINE_FALLBACK_USER_NAME`].
pub(super) fn timeline_user_display_name(
    user_names: &HashMap<String, String>,
    user_id: &str,
) -> String {
    user_names
        .get(&user_id.to_lowercase())
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| TIMELINE_FALLBACK_USER_NAME.to_string())
}

pub(super) async fn get_schedule_timeline(
    State(state): State<Arc<IncidentsDomainState>>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;

    // Plan check (`BillingPermissions.checkFeatureIsOnPlan(OnCallDutyPolicySchedule, Read)`).
    check_schedule_timeline_billing_plan(&state, &props)?;

    // The rosters are layer-user data: reading them takes what reading those takes.
    assert_can_read_table(
        &ONCALL_SCHEDULE_LAYER_USER_MODEL,
        &props,
        "You do not have permission to read this project's on-call schedule layers.",
    )?;

    let include_overrides = can_read_user_overrides(&props);

    let now = state.clock.now();
    let params = parse_first_query_params(raw_query.as_deref());
    let (window_from, window_to) = read_timeline_window(&params, now)?;
    let team_filter = read_timeline_team_filter(&params)?;

    // When filtering by `?teamId=`, reading owner-team rows respects the caller's permission
    // on `OnCallDutyPolicyScheduleOwnerTeam` and short-circuits to an empty timeline when the
    // team owns no schedules.
    let is_owned_by = |schedule: &OnCallScheduleRecord, team: &str| {
        let mut owners = schedule.owner_team_ids.iter();
        owners.any(|owner| owner.eq_ignore_ascii_case(team))
    };
    let candidates: Vec<OnCallScheduleRecord> = if let Some(ref tid) = team_filter {
        check_model_permissions(
            &ONCALL_SCHEDULE_OWNER_TEAM_MODEL,
            &props,
            DatabaseRequestType::Read,
        )
        .map_err(DomainError::from)?;
        let team_schedules: Vec<OnCallScheduleRecord> = state
            .oncall_store
            .list_schedules(&project_id)
            .await?
            .into_iter()
            .filter(|schedule| is_owned_by(schedule, tid))
            .collect();
        if team_schedules.is_empty() {
            return Ok(json_no_cache(&empty_timeline_response(
                window_from,
                window_to,
                now,
            )));
        }
        check_model_permissions(&ONCALL_SCHEDULE_MODEL, &props, DatabaseRequestType::Read)
            .map_err(DomainError::from)?;
        team_schedules
    } else {
        check_model_permissions(&ONCALL_SCHEDULE_MODEL, &props, DatabaseRequestType::Read)
            .map_err(DomainError::from)?;
        state.oncall_store.list_schedules(&project_id).await?
    };

    if candidates.is_empty() {
        return Ok(json_no_cache(&empty_timeline_response(
            window_from,
            window_to,
            now,
        )));
    }

    let (reach, mut readable) = CallerReach::of(&state, &props, &project_id, candidates).await?;
    reach.keep_those_with_layers_read(&mut readable).await?;
    // A caller who can read schedules but not their owner-team rows gets an ungrouped timeline.
    reach.keep_owner_teams_read(&mut readable).await?;
    if let Some(team) = &team_filter {
        readable.retain(|schedule| is_owned_by(schedule, team));
    }

    if readable.is_empty() {
        return Ok(json_no_cache(&empty_timeline_response(
            window_from,
            window_to,
            now,
        )));
    }

    let total_schedule_count = readable.len();
    let schedules_truncated = total_schedule_count > TIMELINE_MAX_SCHEDULES;
    let page_schedules: Vec<OnCallScheduleRecord> =
        readable.into_iter().take(TIMELINE_MAX_SCHEDULES).collect();

    let project_teams = state.oncall_store.list_teams(&project_id).await?;
    let teams_by_id: HashMap<String, &TeamRecord> = project_teams
        .iter()
        .map(|t| (t.id.to_lowercase(), t))
        .collect();

    let has_layers = page_schedules.iter().any(|s| !s.layers.is_empty());
    let (overrides, paging) = if has_layers {
        let ids: Vec<String> = page_schedules.iter().map(|s| s.id.clone()).collect();
        (
            state.oncall_store.list_overrides(&project_id).await?,
            state
                .oncall_store
                .policies_paging_schedules(&project_id, &ids)
                .await?,
        )
    } else {
        (Vec::new(), HashMap::new())
    };
    // Whom an override of a policy or of a schedule covers is told to who may read that override,
    // and whom the policy pages instead to who may read the policy as well.
    let told = if include_overrides {
        reach.scopes_of_overrides_read(&overrides).await?
    } else {
        OverrideScopes::default()
    };
    let is_told_of = |policy: &String| told.policies.contains(&policy.to_lowercase());
    let is_told_on = |schedule: &String| told.schedules.contains(&schedule.to_lowercase());
    let is_told = |cover: &OverrideMeta| {
        let policy = cover.on_call_duty_policy_id.as_ref();
        let schedule = cover.on_call_duty_policy_schedule_id.as_ref();
        include_overrides && policy.is_none_or(is_told_of) && schedule.is_none_or(is_told_on)
    };
    let told_ids: Vec<&String> = paging
        .values()
        .flatten()
        .map(|policy| &policy.id)
        .filter(|policy| is_told_of(policy))
        .collect();
    let shown_policies = reach.policies_read(told_ids.into_iter()).await?;

    let (cache_start, cache_end) = timeline_cache_window(window_from, window_to);
    let mut used_team_ids: HashSet<String> = HashSet::new();
    let mut needed_user_ids: BTreeSet<String> = BTreeSet::new();
    let mut any_truncated = false;
    let mut resolved_schedules: Vec<ResolvedTimelineSchedule> =
        Vec::with_capacity(page_schedules.len());

    for schedule in page_schedules {
        let mut owner_team_ids = Vec::new();
        let mut seen_teams = HashSet::new();
        for raw_tid in &schedule.owner_team_ids {
            let key = raw_tid.to_lowercase();
            if let Some(team) = teams_by_id
                .get(&key)
                .filter(|_| seen_teams.insert(key.clone()))
            {
                owner_team_ids.push(team.id.clone());
                used_team_ids.insert(key);
            }
        }

        let is_current_user_on_roster = schedule.layers.iter().any(|layer| {
            layer
                .layer_users
                .iter()
                .any(|lu| lu.user_id.eq_ignore_ascii_case(&user_id))
        });

        let layer_names: HashMap<String, String> = schedule
            .layers
            .iter()
            .map(|l| (l.id.to_lowercase(), l.name.clone()))
            .collect();

        let layers = state
            .escalation_engine
            .build_layer_inputs(&schedule)
            .await?;
        let policies = paging
            .get(&schedule.id.to_lowercase())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let policy_ids: Vec<String> = policies.iter().map(|policy| policy.id.clone()).collect();
        let resolved = resolve_shifts(
            &schedule.id,
            &layers,
            &overrides,
            &policy_ids,
            cache_start,
            cache_end,
        );
        any_truncated |= resolved.truncated;
        let shown = |shift: TimelineShift| {
            let is_shown = shift.end > window_from && shift.start < window_to;
            is_shown.then(|| TimelineShift {
                override_meta: shift.override_meta.filter(is_told),
                ..shift
            })
        };
        let shifts: Vec<TimelineShift> = resolved.roster.into_iter().filter_map(shown).collect();
        let policy_shifts: Vec<(PagingPolicy, Vec<TimelineShift>)> = resolved
            .by_policy
            .into_iter()
            .filter(|of_policy| shown_policies.contains(&of_policy.policy_id.to_lowercase()))
            .filter_map(|of_policy| {
                let policy = policies.iter().find(|p| p.id == of_policy.policy_id)?;
                let shifts = of_policy.shifts.into_iter().map(|(shift, _)| shift);
                let shifts: Vec<TimelineShift> = shifts.filter_map(shown).collect();
                (!shifts.is_empty()).then(|| (policy.clone(), shifts))
            })
            .collect();
        for shift in policy_shifts
            .iter()
            .flat_map(|(_, shifts)| shifts)
            .chain(&shifts)
        {
            needed_user_ids.insert(shift.user_id.to_lowercase());
            if let Some(cover) = &shift.override_meta {
                needed_user_ids.insert(cover.original_user_id.to_lowercase());
            }
        }

        let (on_call_hours, off_hours_until) = if schedule.covers_only_active_hours {
            let raw_hours = schedule_on_call_hours(&layers, cache_start, cache_end);
            let clipped = clip_timeline_intervals(raw_hours, window_from, window_to);
            let until = schedule
                .roster_off_hours_until
                .filter(|&dt| dt > now)
                .map(iso_millis);
            (Some(clipped), until)
        } else {
            (None, None)
        };

        resolved_schedules.push(ResolvedTimelineSchedule {
            schedule,
            owner_team_ids,
            is_current_user_on_roster,
            truncated: resolved.truncated,
            shifts,
            policy_shifts,
            layer_names,
            on_call_hours,
            off_hours_until,
        });
    }

    let user_names: HashMap<String, String> = if needed_user_ids.is_empty() {
        HashMap::new()
    } else {
        let user_id_list: Vec<String> = needed_user_ids.into_iter().collect();
        state
            .oncall_store
            .resolve_user_display_names(&project_id, &user_id_list)
            .await?
    };

    let (schedules_json, teams_json) = serialize_timeline_schedules_and_teams(
        resolved_schedules,
        &user_names,
        used_team_ids,
        &teams_by_id,
        &user_id,
    );

    let returned_count = schedules_json.len();
    let payload = ScheduleTimelineResponse {
        from: iso_millis(window_from),
        to: iso_millis(window_to),
        generated_at: iso_millis(now),
        truncated: any_truncated,
        total_schedule_count: total_schedule_count.max(returned_count),
        schedules_truncated,
        schedules: schedules_json,
        teams: teams_json,
    };

    Ok(json_no_cache(&payload))
}

/// A shift as the timeline answers it, with its layer and its people named.
fn shift_json(
    shift_key: String,
    shift: TimelineShift,
    layer_names: &HashMap<String, String>,
    user_names: &HashMap<String, String>,
) -> ScheduleTimelineShiftJson {
    let layer_name = shift
        .layer_id
        .as_deref()
        .and_then(|lid| layer_names.get(&lid.to_lowercase()))
        .filter(|name| !name.is_empty())
        .cloned();
    let override_info = shift
        .override_meta
        .map(|meta| ScheduleTimelineOverrideJson {
            original_user_name: timeline_user_display_name(user_names, &meta.original_user_id),
            original_user_id: meta.original_user_id,
            override_starts_at: iso_millis(meta.override_starts_at.unwrap_or(shift.start)),
            override_ends_at: iso_millis(meta.override_ends_at.unwrap_or(shift.end)),
            on_call_duty_policy_id: meta.on_call_duty_policy_id,
            on_call_duty_policy_schedule_id: meta.on_call_duty_policy_schedule_id,
            is_skip: meta.is_skip.then_some(true),
        });
    ScheduleTimelineShiftJson {
        shift_key,
        user_name: timeline_user_display_name(user_names, &shift.user_id),
        user_id: shift.user_id,
        start: iso_millis(shift.start),
        end: iso_millis(shift.end),
        layer_id: shift.layer_id,
        layer_name,
        override_info,
    }
}

fn serialize_timeline_schedules_and_teams(
    resolved_schedules: Vec<ResolvedTimelineSchedule>,
    user_names: &HashMap<String, String>,
    used_team_ids: HashSet<String>,
    teams_by_id: &HashMap<String, &TeamRecord>,
    user_id: &str,
) -> (
    Vec<ScheduleTimelineScheduleJson>,
    Vec<ScheduleTimelineTeamJson>,
) {
    let schedules_json: Vec<ScheduleTimelineScheduleJson> = resolved_schedules
        .into_iter()
        .map(|item| {
            let schedule_id = item.schedule.id.clone();
            let schedule_timezone = item
                .schedule
                .timezone
                .as_deref()
                .map(str::trim)
                .filter(|tz| !tz.is_empty())
                .map(str::to_string);

            let shifts_json = |mut shifts: Vec<TimelineShift>, of_policy: Option<&str>| {
                shifts.sort_by_key(|shift| shift.start);
                shifts
                    .into_iter()
                    .map(|shift| {
                        let started = shift.start.timestamp();
                        let shift_key = match of_policy {
                            Some(policy) => format!("{schedule_id}:{started}:{policy}"),
                            None => format!("{schedule_id}:{started}"),
                        };
                        shift_json(shift_key, shift, &item.layer_names, user_names)
                    })
                    .collect::<Vec<_>>()
            };
            let shifts = shifts_json(item.shifts, None);
            let policy_shifts = item
                .policy_shifts
                .into_iter()
                .map(|(policy, shifts)| ScheduleTimelinePolicyShiftsJson {
                    shifts: shifts_json(shifts, Some(&policy.id)),
                    policy_id: policy.id,
                    policy_name: policy.name,
                })
                .collect();

            ScheduleTimelineScheduleJson {
                schedule_id,
                schedule_name: item.schedule.name,
                schedule_timezone,
                owner_team_ids: item.owner_team_ids,
                is_current_user_on_roster: item.is_current_user_on_roster,
                truncated: item.truncated,
                shifts,
                policy_shifts,
                on_call_hours: item.on_call_hours,
                off_hours_until: item.off_hours_until,
            }
        })
        .collect();

    let mut teams_json: Vec<ScheduleTimelineTeamJson> = used_team_ids
        .into_iter()
        .filter_map(|key| teams_by_id.get(&key).copied())
        .map(|team| {
            let team_name = if team.name.trim().is_empty() {
                TIMELINE_FALLBACK_TEAM_NAME.to_string()
            } else {
                team.name.clone()
            };
            let is_current_user_member = team
                .member_user_ids
                .iter()
                .any(|m| m.eq_ignore_ascii_case(user_id));
            ScheduleTimelineTeamJson {
                team_id: team.id.clone(),
                team_name,
                is_current_user_member,
                team_created_at: Some(iso_millis(team.created_at)),
            }
        })
        .collect();
    teams_json.sort_by(|a, b| {
        a.team_name
            .to_lowercase()
            .cmp(&b.team_name.to_lowercase())
            .then_with(|| a.team_name.cmp(&b.team_name))
            .then_with(|| a.team_id.cmp(&b.team_id))
    });

    (schedules_json, teams_json)
}
