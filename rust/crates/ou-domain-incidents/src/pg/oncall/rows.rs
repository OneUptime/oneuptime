//! Row decoders and schedule layer JSON helpers for [`PgOnCallStore`].

use super::*;
use parking_lot::Mutex;
use std::sync::LazyLock;

// ---------------------------------------------------------------------------------------
// Layers as Node keeps them
// ---------------------------------------------------------------------------------------

pub(super) fn parse_tz(name: Option<&str>) -> Tz {
    name.and_then(|name| name.trim().parse::<Tz>().ok())
        .unwrap_or(Tz::UTC)
}

/// Says in the log, once for each schedule while the server runs, that its hours are read in UTC
/// because nobody knows its time zone. Only one saved before zones were checked has such a zone.
fn say_when_zone_is_unknown(schedule_id: &str, timezone: Option<&str>) {
    static SAID: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
    let zone = timezone.map(str::trim).unwrap_or_default();
    if zone.is_empty() || zone.parse::<Tz>().is_ok() {
        return;
    }
    if SAID.lock().insert(schedule_id.to_string()) {
        tracing::warn!(
            schedule_id = %schedule_id,
            timezone = %zone,
            "The time zone of an on-call schedule is none, so its hours are read in UTC; choose one on its Layers page"
        );
    }
}

pub(super) fn unit_name(unit: RotationUnit) -> &'static str {
    match unit {
        RotationUnit::Hour => "Hour",
        RotationUnit::Day => "Day",
        RotationUnit::Week => "Week",
        RotationUnit::Month => "Month",
        RotationUnit::Year => "Year",
    }
}

/// A layer's rotation as Node keeps it (`Recurring`).
pub(super) fn rotation_json(rotation: RotationInterval) -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": unit_name(rotation.unit),
            "intervalCount": {"_type": "PositiveNumber", "value": rotation.count},
        }
    })
}

/// The rotation the engine turns a layer by, read as Node keeps it.
pub(crate) fn rotation_of(value: Option<&Value>) -> RotationInterval {
    let value = value.and_then(|v| v.get("value"));
    let unit = match value
        .and_then(|v| v.get("intervalType"))
        .and_then(Value::as_str)
    {
        Some("Hour") => RotationUnit::Hour,
        Some("Week") => RotationUnit::Week,
        Some("Month") => RotationUnit::Month,
        Some("Year") => RotationUnit::Year,
        _ => RotationUnit::Day,
    };
    // A count too large to hold is a turn that never ends, not one of a single hour.
    let count = value
        .and_then(|v| v.get("intervalCount"))
        .and_then(|c| c.get("value").or(Some(c)))
        .and_then(Value::as_u64)
        .map_or(1, |n| u32::try_from(n).unwrap_or(u32::MAX));
    RotationInterval::new(unit, count)
}

/// A time of day on `day` of the restriction week, as Node keeps it in a restriction: a
/// moment on the schedule's clock.
pub(super) fn moment_json(day: DayOfWeek, time: WallClockTime, tz: Tz) -> Value {
    let (year, month, monday) = RESTRICTION_WEEK;
    let local = NaiveDate::from_ymd_opt(year, month, monday)
        .unwrap_or_default()
        .and_time(time.to_naive_time())
        + Duration::days(day.days_from_monday());
    let at = (local - tz.offset_from_utc_datetime(&local).fix()).and_utc();
    json!({"_type": "DateTime", "value": at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)})
}

/// Where a stored moment is on the schedule's clock: the day and the time of day it is at
/// there (`WeeklyWindowDays.readTimeOnClock`). None when it is no moment.
pub(super) fn on_clock(value: Option<&Value>, tz: Tz) -> Option<(DayOfWeek, WallClockTime)> {
    let value = value?;
    let text = value.get("value").unwrap_or(value).as_str()?;
    let at = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&tz);
    let day = DAYS_FROM_MONDAY.get(at.weekday().num_days_from_monday() as usize)?;
    Some((
        *day,
        WallClockTime::new(at.hour(), at.minute(), at.second()),
    ))
}

/// The time of day a stored moment is at on the schedule's clock.
pub(super) fn time_of(value: Option<&Value>, tz: Tz) -> Option<WallClockTime> {
    on_clock(value, tz).map(|(_, time)| time)
}

pub(super) fn day_name(day: DayOfWeek) -> Value {
    serde_json::to_value(day).unwrap_or(Value::Null)
}

/// A layer's restriction as Node stores it (`RestrictionTimes.toDatabaseJSON`): its type
/// under its name alone, each time of day a moment on the schedule's clock.
pub(super) fn restriction_json(times: &RestrictionTimes, tz: Tz) -> Value {
    let monday = DayOfWeek::Monday;
    let day = times.day_restriction_times.map(|day| {
        json!({"startTime": moment_json(monday, day.start_time, tz), "endTime": moment_json(monday, day.end_time, tz)})
    });
    let weekly: Vec<Value> = times
        .weekly_restriction_times
        .iter()
        .map(|w| {
            json!({
                "startDay": day_name(w.start_day),
                "endDay": day_name(w.end_day),
                "startTime": moment_json(w.start_day, w.start_time, tz),
                "endTime": moment_json(w.end_day, w.end_time, tz),
            })
        })
        .collect();
    let restriction_type = match times.restriction_type {
        RestrictionType::None => "None",
        RestrictionType::Daily => "Daily",
        RestrictionType::Weekly => "Weekly",
    };
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": restriction_type,
            "dayRestrictionTimes": day,
            "weeklyRestrictionTimes": weekly,
        }
    })
}

/// A stored restriction, read as `RestrictionTimes.fromJSON` reads it: its type under its
/// name or its older spelling, else the one its hours make it (`inferRestrictionType`).
/// Each end of a weekly window is on the day its moment falls on, on the schedule's clock,
/// as the schedule engine reads it (`WeeklyWindowDays.readWindowOnClock`): the days the
/// window names are not read.
pub(super) fn restriction_of(value: Option<&Value>, tz: Tz) -> RestrictionTimes {
    let value = value.and_then(|v| v.get("value")).unwrap_or(&Value::Null);
    let day_restriction_times = value.get("dayRestrictionTimes").and_then(|day| {
        Some(DailyRestriction {
            start_time: time_of(day.get("startTime"), tz)?,
            end_time: time_of(day.get("endTime"), tz)?,
        })
    });
    let weekly_restriction_times: Vec<WeeklyRestriction> = value
        .get("weeklyRestrictionTimes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let (start_day, start_time) = on_clock(w.get("startTime"), tz)?;
            let (end_day, end_time) = on_clock(w.get("endTime"), tz)?;
            Some(WeeklyRestriction {
                start_day,
                end_day,
                start_time,
                end_time,
            })
        })
        .collect();
    let type_under = |key: &str| {
        value
            .get(key)
            .and_then(|t| serde_json::from_value::<RestrictionType>(t.clone()).ok())
    };
    let named = type_under("restrictionType").or_else(|| type_under("restictionType"));
    let restriction_type = named.unwrap_or(if !weekly_restriction_times.is_empty() {
        RestrictionType::Weekly
    } else if day_restriction_times.is_some_and(|d| d.start_time != d.end_time) {
        RestrictionType::Daily
    } else {
        RestrictionType::None
    });
    RestrictionTimes {
        restriction_type,
        day_restriction_times,
        weekly_restriction_times,
    }
}

// ---------------------------------------------------------------------------------------
// Rows as they are read
// ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LayerUserRow {
    pub(super) id: String,
    pub(super) user_id: String,
    pub(super) order: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LayerRow {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) order: i32,
    pub(super) starts_at: DateTime<Utc>,
    pub(super) hand_off_time: DateTime<Utc>,
    pub(super) rotation: Option<Value>,
    pub(super) restriction_times: Option<Value>,
    pub(super) holiday_calendar_id: Option<String>,
    pub(super) users: Vec<LayerUserRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) name: String,
    pub(super) timezone: Option<String>,
    pub(super) covers_only_active_hours: bool,
    pub(super) roster_off_hours_until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub(super) current_user_id_on_roster: Option<String>,
    #[serde(default)]
    pub(super) next_user_id_on_roster: Option<String>,
    #[serde(default)]
    pub(super) shift_config_version: i64,
    pub(super) owner_team_ids: Vec<String>,
    #[serde(default)]
    pub(super) owner_user_ids: Vec<String>,
    #[serde(default)]
    pub(super) label_ids: Vec<String>,
    pub(super) layers: Vec<LayerRow>,
}

impl ScheduleRow {
    pub(super) fn into_record(self) -> Result<OnCallScheduleRecord, DomainError> {
        let tz = parse_tz(self.timezone.as_deref());
        say_when_zone_is_unknown(&self.id, self.timezone.as_deref());
        let layers = self
            .layers
            .into_iter()
            .map(|layer| StoredScheduleLayer {
                id: layer.id,
                name: layer.name,
                order: layer.order,
                config: LayerConfig {
                    start_date_time_of_layer: layer.starts_at,
                    hand_off_time: layer.hand_off_time,
                    rotation: rotation_of(layer.rotation.as_ref()),
                    restriction_times: restriction_of(layer.restriction_times.as_ref(), tz),
                    timezone: self.timezone.clone(),
                },
                layer_users: layer
                    .users
                    .into_iter()
                    .map(|user| StoredScheduleLayerUser {
                        id: user.id,
                        user_id: user.user_id,
                        order: user.order,
                    })
                    .collect(),
                holiday_calendar_id: layer.holiday_calendar_id,
            })
            .collect();
        Ok(OnCallScheduleRecord {
            id: self.id,
            project_id: self.project_id,
            name: self.name,
            timezone: self.timezone,
            layers,
            owner_team_ids: self.owner_team_ids,
            owner_user_ids: self.owner_user_ids,
            label_ids: self.label_ids,
            covers_only_active_hours: self.covers_only_active_hours,
            roster_off_hours_until: self.roster_off_hours_until,
            current_user_id_on_roster: self.current_user_id_on_roster,
            next_user_id_on_roster: self.next_user_id_on_roster,
            shift_config_version: self.shift_config_version,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OverrideRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) override_user_id: String,
    pub(super) route_alerts_to_user_id: Option<String>,
    pub(super) on_call_duty_policy_id: Option<String>,
    pub(super) on_call_duty_policy_schedule_id: Option<String>,
    pub(super) starts_at: DateTime<Utc>,
    pub(super) ends_at: DateTime<Utc>,
    pub(super) cover_is_no_member: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HolidayRow {
    pub(super) name: String,
    pub(super) starts_on: String,
    pub(super) ends_on: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CalendarRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) name: String,
    pub(super) calendar_url: Option<String>,
    pub(super) calendar_host: Option<String>,
    pub(super) last_read_at: Option<DateTime<Utc>>,
    pub(super) last_read_attempt_at: Option<DateTime<Utc>>,
    pub(super) last_read_error: Option<String>,
    pub(super) last_read_http_status: Option<u16>,
    pub(super) next_read_at: Option<DateTime<Utc>>,
    pub(super) holidays: Vec<HolidayRow>,
}

/// A holiday's calendar days (`Holiday.startsOn`, `endsOn`, inclusive `YYYY-MM-DD`), kept as
/// whole calendar days so they are evaluated in the layer/schedule or working-hours timezone
/// (#14086).
pub(super) fn holiday_of(row: HolidayRow) -> Option<HolidayDates> {
    let starts = NaiveDate::parse_from_str(row.starts_on.trim(), "%Y-%m-%d").ok()?;
    let ends = NaiveDate::parse_from_str(row.ends_on.trim(), "%Y-%m-%d").unwrap_or(starts);
    if ends < starts {
        return None;
    }
    Some(HolidayDates {
        name: Some(row.name).filter(|name| !name.is_empty()),
        starts_on: starts.format("%Y-%m-%d").to_string(),
        ends_on: ends.format("%Y-%m-%d").to_string(),
    })
}

/// The calendar days a holiday covers (`startsOn`, `endsOn`, inclusive `YYYY-MM-DD`).
pub(super) fn holiday_days(holiday: &HolidayDates) -> (String, String) {
    let starts = holiday.starts_on.trim().to_string();
    let ends = if holiday.ends_on.trim().is_empty() {
        starts.clone()
    } else {
        holiday.ends_on.trim().to_string()
    };
    (starts, ends)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OnCallRuleRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) name: String,
    pub(super) is_enabled: bool,
    pub(super) when_to_page: String,
    pub(super) working_hours: Option<Value>,
    pub(super) working_hours_timezone: Option<String>,
    pub(super) working_hours_holiday_calendar_id: Option<String>,
    pub(super) ai_hold_time_in_minutes: Option<i32>,
    pub(super) on_call_duty_policy_ids: Vec<String>,
}

pub(super) fn on_call_rule_tables(
    kind: OnCallRuleKind,
) -> (&'static str, &'static str, &'static str) {
    match kind {
        OnCallRuleKind::Incident => (
            "IncidentOnCallRule",
            "IncidentOnCallRuleOnCallDutyPolicy",
            "incidentOnCallRuleId",
        ),
        OnCallRuleKind::Alert => (
            "AlertOnCallRule",
            "AlertOnCallRuleOnCallDutyPolicy",
            "alertOnCallRuleId",
        ),
        OnCallRuleKind::IncidentEpisode => (
            "IncidentEpisodeOnCallRule",
            "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
            "incidentEpisodeOnCallRuleId",
        ),
        OnCallRuleKind::AlertEpisode => (
            "AlertEpisodeOnCallRule",
            "AlertEpisodeOnCallRuleOnCallDutyPolicy",
            "alertEpisodeOnCallRuleId",
        ),
    }
}

pub(super) fn when_to_page_str(when: OnCallRuleWhenToPage) -> &'static str {
    match when {
        OnCallRuleWhenToPage::RightAway => "Right Away",
        OnCallRuleWhenToPage::WorkingHours => "Working Hours",
        OnCallRuleWhenToPage::AfterOneUptimeAi => "After OneUptime AI",
    }
}

pub(super) fn when_to_page_of(raw: &str) -> OnCallRuleWhenToPage {
    match raw {
        "Working Hours" => OnCallRuleWhenToPage::WorkingHours,
        "After OneUptime AI" => OnCallRuleWhenToPage::AfterOneUptimeAi,
        _ => OnCallRuleWhenToPage::RightAway,
    }
}

pub(super) fn on_call_rule_of(kind: OnCallRuleKind, row: OnCallRuleRow) -> OnCallRuleRecord {
    let tz: Tz = row
        .working_hours_timezone
        .as_deref()
        .and_then(|z| z.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let working_hours = row
        .working_hours
        .as_ref()
        .map(|val| restriction_of(Some(val), tz));
    OnCallRuleRecord {
        id: row.id.to_lowercase(),
        project_id: row.project_id.to_lowercase(),
        kind,
        name: row.name,
        is_enabled: row.is_enabled,
        when_to_page: when_to_page_of(&row.when_to_page),
        working_hours,
        working_hours_timezone: row.working_hours_timezone,
        working_hours_holiday_calendar_id: row
            .working_hours_holiday_calendar_id
            .map(|id| id.to_lowercase()),
        ai_hold_time_in_minutes: row
            .ai_hold_time_in_minutes
            .and_then(|v| u32::try_from(v).ok()),
        on_call_duty_policy_ids: row
            .on_call_duty_policy_ids
            .into_iter()
            .map(|id| id.to_lowercase())
            .collect(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ExecutionLogRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) on_call_duty_policy_id: Option<String>,
    pub(super) triggered_by: (String, String),
    pub(super) trigger_title: Option<String>,
    pub(super) status: String,
    pub(super) status_message: String,
    pub(super) last_executed_escalation_rule_order: Option<i32>,
    pub(super) last_executed_escalation_rule_id: Option<String>,
    pub(super) last_escalation_rule_executed_at: Option<DateTime<Utc>>,
    pub(super) execute_next_escalation_rule_in_minutes: Option<i64>,
    pub(super) on_call_policy_execution_repeat_count: i64,
    pub(super) user_notification_event_count: i64,
    pub(super) paging_starts_at: Option<DateTime<Utc>>,
    pub(super) acknowledged_by_user_id: Option<String>,
    pub(super) acknowledged_at: Option<DateTime<Utc>>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) passed_on_user_ids: Vec<String>,
    pub(super) test_page_record_kind: Option<String>,
    #[serde(default)]
    pub(super) test_page_severity_id: Option<String>,
    pub(super) created_by_user_id: Option<String>,
    #[serde(default)]
    pub(super) walks_escalation: bool,
    #[serde(default)]
    pub(super) is_observer_page: bool,
    #[serde(default)]
    pub(super) triggered_by_workflow_id: Option<String>,
    #[serde(default)]
    pub(super) triggered_by_workflow_name: Option<String>,
    pub(super) triggered_by_user_id: Option<String>,
    pub(super) page_again_number: Option<i32>,
}

pub(super) fn record_kind_of(name: &str) -> TriggeredRecordKind {
    match name {
        "incident" => TriggeredRecordKind::Incident,
        "alert" => TriggeredRecordKind::Alert,
        "incidentEpisode" => TriggeredRecordKind::IncidentEpisode,
        "alertEpisode" => TriggeredRecordKind::AlertEpisode,
        _ => TriggeredRecordKind::TestPage,
    }
}

pub(super) fn parse_status<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, DomainError> {
    decode(Value::String(text.to_string()))
}

impl ExecutionLogRow {
    /// A run as this crate reads it. Node keeps the count of people paged, who passed the
    /// page on, and the title of what was paged about in no column of the run: they are its
    /// pages that went out, its timeline's passed-on lines, and its record's title (a test
    /// page's message). A test page names no record: it is its own.
    pub(super) fn into_record(self) -> Result<ExecutionLogRecord, DomainError> {
        let (kind, record_id) = self.triggered_by;
        let record_kind = record_kind_of(&kind);
        let is_test_page = self.test_page_record_kind.is_some();
        Ok(ExecutionLogRecord {
            record_kind: if is_test_page {
                TriggeredRecordKind::TestPage
            } else {
                record_kind
            },
            record_id: if is_test_page {
                self.id.clone()
            } else {
                record_id
            },
            id: self.id,
            project_id: self.project_id,
            on_call_duty_policy_id: self.on_call_duty_policy_id.unwrap_or_default(),
            trigger_title: self.trigger_title.unwrap_or_default(),
            status: parse_status::<OnCallDutyPolicyStatus>(&self.status)?,
            status_message: self.status_message,
            last_executed_escalation_rule_order: self
                .last_executed_escalation_rule_order
                .unwrap_or(0),
            last_executed_escalation_rule_id: self.last_executed_escalation_rule_id,
            last_escalation_rule_executed_at: self.last_escalation_rule_executed_at,
            execute_next_escalation_rule_in_minutes: self
                .execute_next_escalation_rule_in_minutes
                .unwrap_or(0),
            executed_policy_repeats: u32::try_from(self.on_call_policy_execution_repeat_count - 1)
                .unwrap_or(0),
            user_notification_event_count: u32::try_from(self.user_notification_event_count)
                .unwrap_or(0),
            wait_until: self.paging_starts_at,
            acknowledged_by_user_id: self.acknowledged_by_user_id,
            acknowledged_at: self.acknowledged_at,
            created_at: self.created_at,
            passed_on_user_ids: self.passed_on_user_ids,
            is_test_page,
            test_page_record_kind: self.test_page_record_kind,
            test_page_severity_id: self.test_page_severity_id,
            started_by_user_id: self.created_by_user_id,
            walks_escalation: self.walks_escalation,
            is_observer_page: self.is_observer_page,
            triggered_by_workflow_id: self.triggered_by_workflow_id,
            triggered_by_workflow_name: self.triggered_by_workflow_name,
            triggered_by_user_id: self.triggered_by_user_id,
            page_again_number: self.page_again_number.unwrap_or(0),
        })
    }
}

pub(super) const EXECUTION_LOG_SELECT: &str = r#"SELECT jsonb_build_object('id', e."_id",
        'projectId', e."projectId", 'onCallDutyPolicyId', e."onCallDutyPolicyId",
        'triggeredBy', CASE WHEN e."triggeredByIncidentId" IS NOT NULL THEN jsonb_build_array('incident', e."triggeredByIncidentId")
            WHEN e."triggeredByAlertId" IS NOT NULL THEN jsonb_build_array('alert', e."triggeredByAlertId")
            WHEN e."triggeredByIncidentEpisodeId" IS NOT NULL THEN jsonb_build_array('incidentEpisode', e."triggeredByIncidentEpisodeId")
            WHEN e."triggeredByAlertEpisodeId" IS NOT NULL THEN jsonb_build_array('alertEpisode', e."triggeredByAlertEpisodeId")
            ELSE jsonb_build_array('testPage', e."_id") END,
        'triggerTitle', COALESCE((SELECT i."title" FROM "Incident" i WHERE i."_id" = e."triggeredByIncidentId"),
            (SELECT a."title" FROM "Alert" a WHERE a."_id" = e."triggeredByAlertId"),
            (SELECT x."title" FROM "IncidentEpisode" x WHERE x."_id" = e."triggeredByIncidentEpisodeId"),
            (SELECT y."title" FROM "AlertEpisode" y WHERE y."_id" = e."triggeredByAlertEpisodeId")),
        'status', e."status", 'statusMessage', e."statusMessage",
        'lastExecutedEscalationRuleOrder', e."lastExecutedEscalationRuleOrder",
        'lastExecutedEscalationRuleId', e."lastExecutedEscalationRuleId",
        'lastEscalationRuleExecutedAt', e."lastEscalationRuleExecutedAt",
        'executeNextEscalationRuleInMinutes', e."executeNextEscalationRuleInMinutes",
        'onCallPolicyExecutionRepeatCount', e."onCallPolicyExecutionRepeatCount",
        'userNotificationEventCount', (SELECT COUNT(*) FROM "UserOnCallLog" u
            WHERE u."onCallDutyPolicyExecutionLogId" = e."_id" AND u."deletedAt" IS NULL
            AND u."mergedIntoUserOnCallLogId" IS NULL AND u."status" <> 'Error'),
        'pagingStartsAt', e."pagingStartsAt",
        'acknowledgedByUserId', e."acknowledgedByUserId", 'acknowledgedAt', e."acknowledgedAt",
        'createdAt', e."createdAt",
        'passedOnUserIds', COALESCE((SELECT jsonb_agg(DISTINCT t."alertSentToUserId")
            FROM "OnCallDutyPolicyExecutionLogTimeline" t
            WHERE t."onCallDutyPolicyExecutionLogId" = e."_id" AND t."status" = 'Passed On'
            AND t."alertSentToUserId" IS NOT NULL AND t."deletedAt" IS NULL), '[]'::jsonb),
        'testPageRecordKind', e."testPageRecordKind", 'testPageSeverityId', e."testPageSeverityId",
        'createdByUserId', e."createdByUserId",
        'walksEscalation', COALESCE(e."testPageWalksEscalation", false),
        'isObserverPage', COALESCE(e."isObserverPage", false),
        'triggeredByWorkflowId', e."triggeredByWorkflowId",
        'triggeredByWorkflowName', e."triggeredByWorkflowName",
        'triggeredByUserId', e."triggeredByUserId", 'pageAgainNumber', e."pageAgainNumber")
    FROM "OnCallDutyPolicyExecutionLog" e"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UserLogRow {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) user_id: String,
    pub(super) execution_log_id: String,
    pub(super) escalation_rule_id: Option<String>,
    pub(super) triggered_by: (String, String),
    pub(super) status: String,
    pub(super) status_message: Option<String>,
    pub(super) merged_into_user_on_call_log_id: Option<String>,
    pub(super) acknowledged_at: Option<DateTime<Utc>>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) updated_at: DateTime<Utc>,
    #[serde(default)]
    pub(super) is_observer_page: bool,
}

impl UserLogRow {
    /// A page as this crate reads it. Node keeps when a page was acknowledged, and when an
    /// observer said they saw it, in one column (`acknowledgedAt`,
    /// `OnCallObserverPageSeen`): an observer run's page (or one still open) was seen; a
    /// non-observer page that ended `Completed` was acknowledged.
    pub(super) fn into_record(self) -> Result<UserOnCallLogRecord, DomainError> {
        let status = parse_status::<UserNotificationExecutionStatus>(&self.status)?;
        let acknowledged =
            !self.is_observer_page && status == UserNotificationExecutionStatus::Completed;
        Ok(UserOnCallLogRecord {
            id: self.id,
            project_id: self.project_id,
            user_id: self.user_id,
            record_kind: record_kind_of(&self.triggered_by.0),
            record_id: self.triggered_by.1,
            execution_log_id: self.execution_log_id,
            escalation_rule_id: self.escalation_rule_id,
            status,
            merged_into_user_on_call_log_id: self.merged_into_user_on_call_log_id,
            status_message: self.status_message,
            seen_at: self.acknowledged_at.filter(|_| !acknowledged),
            acknowledged_at: self.acknowledged_at.filter(|_| acknowledged),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows from before a rotation had a longest turn may hold any count.
    #[test]
    fn a_rotation_of_a_count_too_large_to_hold_is_read_as_a_turn_that_never_ends() {
        for (stored, count) in [
            (1, 1),
            (u64::from(u32::MAX), u32::MAX),
            (u64::from(u32::MAX) + 1, u32::MAX),
            (i64::MAX.unsigned_abs(), u32::MAX),
        ] {
            let rotation = json!({"_type": "Recurring", "value": {"intervalType": "Hour",
                "intervalCount": {"_type": "PositiveNumber", "value": stored}}});
            assert_eq!(
                rotation_of(Some(&rotation)),
                RotationInterval::new(RotationUnit::Hour, count)
            );
        }
    }
}
