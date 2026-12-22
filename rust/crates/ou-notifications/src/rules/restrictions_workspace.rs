use super::*;

// ============================================================================
// RestrictionTimes (supports both `restrictionType` and legacy `restictionType`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RestrictionType {
    #[default]
    None,
    Daily,
    Weekly,
}

impl RestrictionType {
    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "None" => Some(Self::None),
            "Daily" => Some(Self::Daily),
            "Weekly" => Some(Self::Weekly),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyRestrictionWindow {
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DayOfWeek {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
}

impl DayOfWeek {
    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "Sunday" => Some(Self::Sunday),
            "Monday" => Some(Self::Monday),
            "Tuesday" => Some(Self::Tuesday),
            "Wednesday" => Some(Self::Wednesday),
            "Thursday" => Some(Self::Thursday),
            "Friday" => Some(Self::Friday),
            "Saturday" => Some(Self::Saturday),
            _ => None,
        }
    }

    pub fn index_from_sunday(&self) -> u32 {
        match self {
            Self::Sunday => 0,
            Self::Monday => 1,
            Self::Tuesday => 2,
            Self::Wednesday => 3,
            Self::Thursday => 4,
            Self::Friday => 5,
            Self::Saturday => 6,
        }
    }

    pub fn from_chrono(day: Weekday) -> Self {
        match day {
            Weekday::Sun => Self::Sunday,
            Weekday::Mon => Self::Monday,
            Weekday::Tue => Self::Tuesday,
            Weekday::Wed => Self::Wednesday,
            Weekday::Thu => Self::Thursday,
            Weekday::Fri => Self::Friday,
            Weekday::Sat => Self::Saturday,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeeklyRestrictionWindow {
    pub start_day: DayOfWeek,
    pub end_day: DayOfWeek,
    pub start_time: DateTime<Utc>,
    pub end_time: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestrictionTimes {
    pub restriction_type: RestrictionType,
    pub day_restriction_times: Option<DailyRestrictionWindow>,
    pub weekly_restriction_times: Vec<WeeklyRestrictionWindow>,
}

pub(super) fn utc_second_of_day(dt: DateTime<Utc>) -> u32 {
    dt.hour() * 3_600 + dt.minute() * 60 + dt.second()
}

pub(super) fn utc_second_of_week(day: DayOfWeek, dt: DateTime<Utc>) -> u32 {
    day.index_from_sunday() * 86_400 + utc_second_of_day(dt)
}

pub(super) fn parse_moment_value(val: &Value, field: &str) -> Result<DateTime<Utc>, RuleError> {
    if let Some(s) = val.as_str() {
        return DateTime::parse_from_rfc3339(s)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| RuleError::Validation(format!("{field} must be an ISO-8601 DateTime")));
    }
    if let Some(obj) = val.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("DateTime") {
            if let Some(s) = obj.get("value").and_then(Value::as_str) {
                return DateTime::parse_from_rfc3339(s)
                    .map(|dt| dt.with_timezone(&Utc))
                    .map_err(|_| {
                        RuleError::Validation(format!("{field} must be an ISO-8601 DateTime"))
                    });
            }
        }
    }
    Err(RuleError::Validation(format!(
        "{field} must be an ISO-8601 DateTime or DateTime wrapper"
    )))
}

pub(super) fn unwrap_start_and_end_time(val: &Value) -> Option<&Map<String, Value>> {
    let obj = val.as_object()?;
    if obj.get("_type").and_then(Value::as_str) == Some("StartAndEndTime") {
        obj.get("value").and_then(Value::as_object)
    } else {
        Some(obj)
    }
}

pub(super) fn is_usable_day_window_json(val: Option<&Value>) -> bool {
    let Some(day) = val.and_then(unwrap_start_and_end_time) else {
        return false;
    };
    let (Ok(start), Ok(end)) = (
        parse_moment_value(
            day.get("startTime").unwrap_or(&Value::Null),
            "dayRestrictionTimes.startTime",
        ),
        parse_moment_value(
            day.get("endTime").unwrap_or(&Value::Null),
            "dayRestrictionTimes.endTime",
        ),
    ) else {
        return false;
    };
    utc_second_of_day(start) != utc_second_of_day(end)
}

pub(super) fn is_usable_weekly_window_json(val: &Value) -> bool {
    let Some(w) = val.as_object() else {
        return false;
    };
    let (Ok(start), Ok(end)) = (
        parse_moment_value(
            w.get("startTime").unwrap_or(&Value::Null),
            "weeklyRestrictionTimes.startTime",
        ),
        parse_moment_value(
            w.get("endTime").unwrap_or(&Value::Null),
            "weeklyRestrictionTimes.endTime",
        ),
    ) else {
        return false;
    };
    let start_day = w
        .get("startDay")
        .and_then(Value::as_str)
        .and_then(DayOfWeek::parse_str)
        .unwrap_or_else(|| DayOfWeek::from_chrono(start.weekday()));
    let end_day = w
        .get("endDay")
        .and_then(Value::as_str)
        .and_then(DayOfWeek::parse_str)
        .unwrap_or_else(|| DayOfWeek::from_chrono(end.weekday()));
    utc_second_of_week(start_day, start) != utc_second_of_week(end_day, end)
}

/// The keys a restriction's `value` object holds (`RestrictionTimes.RESTRICTION_TIMES_VALUE_KEYS`).
pub(super) const RESTRICTION_TIMES_VALUE_KEYS: [&str; 4] = [
    RESTRICTION_TYPE_KEY,
    LEGACY_RESTRICTION_TYPE_KEY,
    "dayRestrictionTimes",
    "weeklyRestrictionTimes",
];

pub(super) const SPELLED_RESTRICTION_TYPES: &str =
    "None (on call around the clock), Daily or Weekly";

pub(super) fn date_time_wrapper_json(dt: DateTime<Utc>) -> Value {
    json!({
        "_type": "DateTime",
        "value": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

pub(super) fn local_second_of_day(dt: NaiveDateTime) -> u32 {
    dt.hour() * 3600 + dt.minute() * 60 + dt.second()
}

pub(super) fn local_second_of_week(day: DayOfWeek, dt: NaiveDateTime) -> u32 {
    day.index_from_sunday() * 86_400 + local_second_of_day(dt)
}

pub(super) fn format_refused_value(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl RestrictionTimes {
    /// Infers the restriction type of a stored record missing both `restrictionType`
    /// and `restictionType` (`RestrictionTimes.inferRestrictionType`): usable weekly
    /// windows -> `Weekly`, usable daily window -> `Daily`, else `None`.
    pub fn infer_restriction_type(value_obj: &Map<String, Value>) -> RestrictionType {
        if let Some(arr) = value_obj
            .get("weeklyRestrictionTimes")
            .and_then(Value::as_array)
        {
            if arr.iter().any(is_usable_weekly_window_json) {
                return RestrictionType::Weekly;
            }
        }
        if is_usable_day_window_json(value_obj.get("dayRestrictionTimes")) {
            return RestrictionType::Daily;
        }
        RestrictionType::None
    }

    /// Reads a stored `RestrictionTimes` JSON record (`RestrictionTimes.fromJSON`),
    /// accepting wrapped `{"_type": "RestrictionTimes", "value": ...}` or plain objects,
    /// unwrapping `StartAndEndTime` and `DateTime` wrappers, and inferring the restriction
    /// type for legacy stored records missing the key.
    pub fn from_stored_json(raw: &Value) -> Result<Self, RuleError> {
        let obj = raw
            .as_object()
            .ok_or_else(|| RuleError::Validation("Invalid Restriction Times".to_owned()))?;
        let value_obj = if obj.get("_type").and_then(Value::as_str) == Some("RestrictionTimes") {
            obj.get("value")
                .and_then(Value::as_object)
                .ok_or_else(|| RuleError::Validation("Invalid Restriction Times".to_owned()))?
        } else {
            obj
        };
        let explicit = value_obj
            .get(RESTRICTION_TYPE_KEY)
            .and_then(Value::as_str)
            .and_then(RestrictionType::parse_str)
            .or_else(|| {
                value_obj
                    .get(LEGACY_RESTRICTION_TYPE_KEY)
                    .and_then(Value::as_str)
                    .and_then(RestrictionType::parse_str)
            });
        let restriction_type = explicit.unwrap_or_else(|| Self::infer_restriction_type(value_obj));
        let day_restriction_times = value_obj
            .get("dayRestrictionTimes")
            .and_then(unwrap_start_and_end_time)
            .and_then(|day| {
                let start_time = parse_moment_value(
                    day.get("startTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.startTime",
                )
                .ok()?;
                let end_time = parse_moment_value(
                    day.get("endTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.endTime",
                )
                .ok()?;
                Some(DailyRestrictionWindow {
                    start_time,
                    end_time,
                })
            });
        let weekly_restriction_times = value_obj
            .get("weeklyRestrictionTimes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let w = item.as_object()?;
                        let start_time = parse_moment_value(
                            w.get("startTime").unwrap_or(&Value::Null),
                            "weeklyRestrictionTimes.startTime",
                        )
                        .ok()?;
                        let end_time = parse_moment_value(
                            w.get("endTime").unwrap_or(&Value::Null),
                            "weeklyRestrictionTimes.endTime",
                        )
                        .ok()?;
                        let start_day = w
                            .get("startDay")
                            .and_then(Value::as_str)
                            .and_then(DayOfWeek::parse_str)
                            .unwrap_or_else(|| DayOfWeek::from_chrono(start_time.weekday()));
                        let end_day = w
                            .get("endDay")
                            .and_then(Value::as_str)
                            .and_then(DayOfWeek::parse_str)
                            .unwrap_or_else(|| DayOfWeek::from_chrono(end_time.weekday()));
                        Some(WeeklyRestrictionWindow {
                            start_day,
                            end_day,
                            start_time,
                            end_time,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            restriction_type,
            day_restriction_times,
            weekly_restriction_times,
        })
    }
    /// Serialize for API responses (includes both `restrictionType` and legacy `restictionType`).
    pub fn to_api_json(&self) -> Value {
        self.to_json(&[RESTRICTION_TYPE_KEY, LEGACY_RESTRICTION_TYPE_KEY])
    }

    /// Serialize for database storage (canonical `restrictionType` key alone).
    pub fn to_database_json(&self) -> Value {
        self.to_json(&[RESTRICTION_TYPE_KEY])
    }

    /// The wrapped value, with the type under each of `type_keys` and Node's
    /// `{"_type": "DateTime", "value": "<ISO-8601-ms>"}` moment wrappers (`#14111`).
    pub(super) fn to_json(&self, type_keys: &[&str]) -> Value {
        let mut inner = Map::new();
        for key in type_keys {
            inner.insert(
                (*key).to_owned(),
                Value::String(self.restriction_type.as_str().to_owned()),
            );
        }
        inner.insert(
            "dayRestrictionTimes".to_owned(),
            match &self.day_restriction_times {
                Some(w) => json!({
                    "startTime": date_time_wrapper_json(w.start_time),
                    "endTime": date_time_wrapper_json(w.end_time),
                }),
                None => Value::Null,
            },
        );
        inner.insert(
            "weeklyRestrictionTimes".to_owned(),
            Value::Array(
                self.weekly_restriction_times
                    .iter()
                    .map(|w| {
                        json!({
                            "startDay": format!("{:?}", w.start_day),
                            "endDay": format!("{:?}", w.end_day),
                            "startTime": date_time_wrapper_json(w.start_time),
                            "endTime": date_time_wrapper_json(w.end_time),
                        })
                    })
                    .collect(),
            ),
        );
        json!({
            "_type": "RestrictionTimes",
            "value": Value::Object(inner),
        })
    }

    /// Parse and strictly validate a written `RestrictionTimes` JSON payload,
    /// matching Node's `RestrictionTimes.fromWrittenJSON` (`#11269`, `#14111`):
    ///
    /// - requires `{"_type": "RestrictionTimes", "value": { ... }}`;
    /// - reads both `restrictionType` and legacy `restictionType`, naming unread/typo
    ///   keys when neither is present;
    /// - resolves conflicting spellings via `current_type` when updating an existing record;
    /// - rejects bare `"09:00"` times and zero-duration windows.
    pub fn from_written_json(
        raw: &Value,
        current_type: Option<RestrictionType>,
    ) -> Result<Self, RuleError> {
        let Some(obj) = raw.as_object() else {
            return Err(RuleError::Validation(format!(
                r#"restrictionTimes must be {{"_type": "RestrictionTimes", "value": {{"{RESTRICTION_TYPE_KEY}": "None"}}}}, with {RESTRICTION_TYPE_KEY} {SPELLED_RESTRICTION_TYPES}."#
            )));
        };
        if obj.get("_type").and_then(Value::as_str) != Some("RestrictionTimes") {
            return Err(RuleError::Validation(format!(
                r#"restrictionTimes must be {{"_type": "RestrictionTimes", "value": {{"{RESTRICTION_TYPE_KEY}": "None"}}}}, with {RESTRICTION_TYPE_KEY} {SPELLED_RESTRICTION_TYPES}."#
            )));
        }
        let Some(value_obj) = obj.get("value").and_then(Value::as_object) else {
            return Err(RuleError::Validation(format!(
                "restrictionTimes.value must be an object with {RESTRICTION_TYPE_KEY}: {SPELLED_RESTRICTION_TYPES}."
            )));
        };

        let named_raw = value_obj.get(RESTRICTION_TYPE_KEY).filter(|v| !v.is_null());
        let legacy_raw = value_obj
            .get(LEGACY_RESTRICTION_TYPE_KEY)
            .filter(|v| !v.is_null());

        if named_raw.is_none() && legacy_raw.is_none() {
            let mut unread: Vec<&str> = value_obj
                .keys()
                .map(String::as_str)
                .filter(|k| !RESTRICTION_TIMES_VALUE_KEYS.contains(k))
                .collect();
            unread.sort_unstable();
            let mut msg = format!(
                "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is missing. Set it to {SPELLED_RESTRICTION_TYPES}."
            );
            if !unread.is_empty() {
                let quoted: Vec<String> = unread.iter().map(|k| format!("\"{k}\"")).collect();
                let verb = if unread.len() == 1 {
                    "is not a key"
                } else {
                    "are not keys"
                };
                msg.push_str(&format!(
                    " {} {verb} OneUptime reads: a restriction's keys are {RESTRICTION_TYPE_KEY}, dayRestrictionTimes and weeklyRestrictionTimes.",
                    quoted.join(", ")
                ));
            }
            return Err(RuleError::Validation(msg));
        }

        let named = match named_raw {
            Some(v) => Some(v.as_str().and_then(RestrictionType::parse_str).ok_or_else(
                || {
                    RuleError::Validation(format!(
                        "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is \"{}\", which is not a restriction type. Set it to {SPELLED_RESTRICTION_TYPES}.",
                        format_refused_value(v)
                    ))
                },
            )?),
            None => None,
        };

        let legacy = match legacy_raw {
            Some(v) => Some(v.as_str().and_then(RestrictionType::parse_str).ok_or_else(
                || {
                    RuleError::Validation(format!(
                        "restrictionTimes.value.{LEGACY_RESTRICTION_TYPE_KEY} is \"{}\", which is not a restriction type. Set it to {SPELLED_RESTRICTION_TYPES}.",
                        format_refused_value(v)
                    ))
                },
            )?),
            None => None,
        };

        let resolved_type = match (named, legacy) {
            (Some(n), Some(l)) if n != l => {
                if current_type == Some(l) {
                    n
                } else if current_type == Some(n) {
                    l
                } else {
                    return Err(RuleError::Validation(format!(
                        "restrictionTimes.value names two restriction types: {RESTRICTION_TYPE_KEY} is \"{}\" and {LEGACY_RESTRICTION_TYPE_KEY} is \"{}\". Send {RESTRICTION_TYPE_KEY} alone: {LEGACY_RESTRICTION_TYPE_KEY} is its older spelling.",
                        n.as_str(),
                        l.as_str()
                    )));
                }
            }
            (Some(n), _) => n,
            (None, Some(l)) => l,
            (None, None) => {
                return Err(RuleError::Validation(format!(
                    "restrictionTimes.value.{RESTRICTION_TYPE_KEY} is missing. Set it to {SPELLED_RESTRICTION_TYPES}."
                )));
            }
        };

        let mut day_restriction_times = None;
        let mut weekly_restriction_times = Vec::new();

        match resolved_type {
            RestrictionType::None => {}
            RestrictionType::Daily => {
                let day = value_obj
                    .get("dayRestrictionTimes")
                    .and_then(unwrap_start_and_end_time)
                    .ok_or_else(|| {
                        RuleError::Validation(format!(
                            "A Daily restriction needs restrictionTimes.value.dayRestrictionTimes: {{\"startTime\": ..., \"endTime\": ...}}, the window the layer is on call each day. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
                        ))
                    })?;
                let start = parse_moment_value(
                    day.get("startTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.startTime",
                )?;
                let end = parse_moment_value(
                    day.get("endTime").unwrap_or(&Value::Null),
                    "dayRestrictionTimes.endTime",
                )?;
                if utc_second_of_day(start) == utc_second_of_day(end) {
                    return Err(RuleError::Validation(
                        "Daily restriction 'From' and 'To' times cannot be the same. Choose a window with a positive duration, or set restrictions to None for 24/7 coverage."
                            .to_owned(),
                    ));
                }
                day_restriction_times = Some(DailyRestrictionWindow {
                    start_time: start,
                    end_time: end,
                });
            }
            RestrictionType::Weekly => {
                let arr = value_obj
                    .get("weeklyRestrictionTimes")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| {
                        RuleError::Validation(format!(
                            "A Weekly restriction needs restrictionTimes.value.weeklyRestrictionTimes: a list of windows, each {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}. For on call around the clock, set {RESTRICTION_TYPE_KEY} to None."
                        ))
                    })?;
                for (idx, item) in arr.iter().enumerate() {
                    let w = item.as_object().ok_or_else(|| {
                        RuleError::Validation(format!(
                            "restrictionTimes.value.weeklyRestrictionTimes[{idx}] must be a window: {{\"startDay\", \"startTime\", \"endDay\", \"endTime\"}}."
                        ))
                    })?;
                    let start_day = w
                        .get("startDay")
                        .and_then(Value::as_str)
                        .and_then(DayOfWeek::parse_str)
                        .ok_or_else(|| {
                            RuleError::Validation(format!(
                                "weeklyRestrictionTimes[{idx}].startDay is invalid"
                            ))
                        })?;
                    let end_day = w
                        .get("endDay")
                        .and_then(Value::as_str)
                        .and_then(DayOfWeek::parse_str)
                        .ok_or_else(|| {
                            RuleError::Validation(format!(
                                "weeklyRestrictionTimes[{idx}].endDay is invalid"
                            ))
                        })?;
                    let start_time = parse_moment_value(
                        w.get("startTime").unwrap_or(&Value::Null),
                        &format!("weeklyRestrictionTimes[{idx}].startTime"),
                    )?;
                    let end_time = parse_moment_value(
                        w.get("endTime").unwrap_or(&Value::Null),
                        &format!("weeklyRestrictionTimes[{idx}].endTime"),
                    )?;
                    if utc_second_of_week(start_day, start_time)
                        == utc_second_of_week(end_day, end_time)
                    {
                        return Err(RuleError::Validation(format!(
                            "restrictionTimes.value.weeklyRestrictionTimes[{idx}] opens and closes at the same moment of the week, so it is never open. Give it an end after its start, or set {RESTRICTION_TYPE_KEY} to None for on call around the clock."
                        )));
                    }
                    weekly_restriction_times.push(WeeklyRestrictionWindow {
                        start_day,
                        end_day,
                        start_time,
                        end_time,
                    });
                }
            }
        }

        Ok(Self {
            restriction_type: resolved_type,
            day_restriction_times,
            weekly_restriction_times,
        })
    }

    /// Check whether `timestamp` falls inside the configured restriction window on the
    /// wall clock of `timezone` (an IANA time zone such as `"America/New_York"`,
    /// `"Europe/London"`, `"Asia/Kolkata"`, or `None` for UTC), with full DST handling
    /// matching Node's `WorkingHours.isWithin` (`#14111`).
    ///
    /// Returns `Err(RuleError::Validation)` when `timezone` is `Some` and does not name
    /// a known IANA time zone.
    pub fn is_within_in_timezone(
        &self,
        timestamp: DateTime<Utc>,
        timezone: Option<&str>,
    ) -> Result<bool, RuleError> {
        let tz = match timezone {
            None => "UTC",
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || !tzif::is_known_iana_timezone(trimmed) {
                    return Err(RuleError::Validation(format!(
                        "Unknown IANA time zone: \"{trimmed}\""
                    )));
                }
                trimmed
            }
        };

        let to_local = |dt: DateTime<Utc>| -> Result<NaiveDateTime, RuleError> {
            tzif::to_local_wall_clock(tz, dt).ok_or_else(|| {
                RuleError::Validation(format!("Failed to convert instant in time zone \"{tz}\""))
            })
        };

        match self.restriction_type {
            RestrictionType::None => Ok(true),
            RestrictionType::Daily => {
                let Some(window) = &self.day_restriction_times else {
                    return Ok(false);
                };
                let now_sec = local_second_of_day(to_local(timestamp)?);
                let start_sec = local_second_of_day(to_local(window.start_time)?);
                let end_sec = local_second_of_day(to_local(window.end_time)?);
                if start_sec == end_sec {
                    return Ok(false);
                }
                Ok(if start_sec < end_sec {
                    now_sec >= start_sec && now_sec < end_sec
                } else {
                    // Overnight window (e.g. 22:00 -> 06:00 local).
                    now_sec >= start_sec || now_sec < end_sec
                })
            }
            RestrictionType::Weekly => {
                let local_now = to_local(timestamp)?;
                let now_day = DayOfWeek::from_chrono(local_now.weekday());
                let now_sec = local_second_of_week(now_day, local_now);
                for w in &self.weekly_restriction_times {
                    let start_local = to_local(w.start_time)?;
                    let end_local = to_local(w.end_time)?;
                    let start_sec = local_second_of_week(w.start_day, start_local);
                    let end_sec = local_second_of_week(w.end_day, end_local);
                    if start_sec == end_sec {
                        continue;
                    }
                    let inside = if start_sec < end_sec {
                        now_sec >= start_sec && now_sec < end_sec
                    } else {
                        // Week-wrapping window (e.g. Friday 18:00 -> Monday 08:00 local).
                        now_sec >= start_sec || now_sec < end_sec
                    };
                    if inside {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    /// Check whether `timestamp` falls inside the configured restriction window in UTC.
    /// For IANA time-zone and DST evaluation, use [`Self::is_within_in_timezone`].
    pub fn is_within(&self, timestamp: DateTime<Utc>) -> bool {
        self.is_within_in_timezone(timestamp, None).unwrap_or(false)
    }
}

// ============================================================================
// WorkspaceNotificationRuleEngine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WorkspacePlatform {
    Slack,
    MicrosoftTeams,
    Mattermost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkspaceResourceType {
    Incident,
    Alert,
    Monitor,
    ScheduledMaintenance,
    OnCallDutyPolicy,
    AlertEpisode,
    IncidentEpisode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorkspaceEventKind {
    Created,
    StateChanged,
    NotePosted,
    SeverityChanged,
    Resolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterMatchMode {
    All,
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConditionType {
    EqualTo,
    NotEqualTo,
    GreaterThan,
    LessThan,
    GreaterThanOrEqualTo,
    LessThanOrEqualTo,
    Contains,
    ContainsAny,
    ContainsAll,
    NotContains,
    StartsWith,
    EndsWith,
    IsEmpty,
    IsNotEmpty,
    True,
    False,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ConditionField {
    Title,
    Description,
    SeverityId,
    StateId,
    LabelIds,
    MonitorIds,
    OnCallPolicyIds,
    IsPrivate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleCondition {
    pub field: ConditionField,
    pub condition: ConditionType,
    pub values: Vec<String>,
}

/// Event context against which workspace notification rules are evaluated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceEventContext {
    pub project_id: String,
    pub resource_type: WorkspaceResourceType,
    pub resource_id: String,
    pub event_kind: WorkspaceEventKind,
    pub occurred_at: DateTime<Utc>,
    pub title: String,
    pub description: String,
    pub severity_id: Option<String>,
    pub state_id: Option<String>,
    pub label_ids: Vec<String>,
    pub monitor_ids: Vec<String>,
    pub on_call_policy_ids: Vec<String>,
    pub is_private: bool,
    /// Existing channel -> thread root message ID for threading updates.
    pub existing_threads: HashMap<(WorkspacePlatform, String), String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceNotificationRule {
    pub id: String,
    pub project_id: String,
    pub platform: WorkspacePlatform,
    pub resource_type: WorkspaceResourceType,
    pub enabled_events: Vec<WorkspaceEventKind>,
    pub match_mode: FilterMatchMode,
    pub conditions: Vec<RuleCondition>,
    pub target_channel_ids: Vec<String>,
    pub create_new_channel: bool,
    pub new_channel_prefix: Option<String>,
    pub post_updates_in_thread: bool,
    /// Optional quiet/working-hours restriction (when set, rule fires only inside the window).
    pub restriction_times: Option<RestrictionTimesJson>,
}

/// Serializable wrapper for optional `RestrictionTimes` on a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestrictionTimesJson(pub Value);

/// Single planned workspace fan-out action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedWorkspaceAction {
    pub platform: WorkspacePlatform,
    pub channel_id: Option<String>,
    pub create_channel_name: Option<String>,
    pub thread_ts: Option<String>,
    pub matched_rule_ids: Vec<String>,
}

/// Whether JavaScript reads a JSON value as true: anything but `false`, `0`, `""` and
/// `null`.
pub(crate) fn is_js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// A text as Node's `Number(text)` reads it, `None` where that is `NaN`, so that the two
/// compare as numbers exactly where `doesConditionMatch` does: a blank text is 0,
/// `Infinity` is a number, and so are `0x`, `0o` and `0b` integers.
pub(crate) fn js_number(text: &str) -> Option<f64> {
    // JavaScript's white space and line ends: Unicode's, less U+0085 and with U+FEFF.
    let trimmed =
        text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    if trimmed.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            return digits.chars().try_fold(0.0, |number: f64, digit| {
                digit
                    .to_digit(radix)
                    .map(|d| number * f64::from(radix) + f64::from(d))
            });
        }
    }
    let unsigned = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    if unsigned == "Infinity" {
        return Some(if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    // Rust also reads `inf`, `infinity` and `NaN` in any case, which Node does not.
    if !unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    trimmed.parse().ok()
}

/// A record's value or a condition's, as Node's `doesConditionMatch` takes it: one
/// text (a title, a severity's id) or a list of them (label ids). A value that is
/// missing is `None` where one is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConditionValue {
    /// One text.
    Text(String),
    /// A list of texts.
    List(Vec<String>),
}

impl ConditionValue {
    /// An empty list, or an empty text.
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => text.is_empty(),
            Self::List(list) => list.is_empty(),
        }
    }

    pub(super) fn texts(&self) -> &[String] {
        match self {
            Self::Text(text) => std::slice::from_ref(text),
            Self::List(list) => list,
        }
    }
}

/// Whether a condition holds, as Node's `doesConditionMatch`
/// (`NotificationRuleConditionMatch.ts`) decides: nothing holds of a missing
/// value or against a missing condition value; two numbers compare as numbers
/// and anything else as text; a comparison must hold for every value against
/// every condition value (so it holds of no values at all); `Contains`,
/// `StartsWith` and `EndsWith` for some pair; `NotEqualTo` of two lists when
/// some value is not among the condition's, and otherwise when the two differ
/// (a list never equals a text); `IsEmpty` of an empty list or text; `True` and
/// `False` only of the text `true` or `false`; `ContainsAll` when each condition
/// value is in some value.
pub fn does_condition_value_match(
    value: Option<&ConditionValue>,
    condition: ConditionType,
    filter_value: Option<&ConditionValue>,
) -> bool {
    let (Some(value), Some(filter_value)) = (value, filter_value) else {
        return false;
    };
    let (values, filters) = (value.texts(), filter_value.texts());
    let compare =
        |a: &str, b: &str, by_num: fn(f64, f64) -> bool, by_text: fn(&str, &str) -> bool| match (
            js_number(a),
            js_number(b),
        ) {
            (Some(a), Some(b)) => by_num(a, b),
            _ => by_text(a, b),
        };
    let every_pair = |by_num: fn(f64, f64) -> bool, by_text: fn(&str, &str) -> bool| {
        values
            .iter()
            .all(|v| filters.iter().all(|f| compare(v, f, by_num, by_text)))
    };
    let some_pair =
        |test: fn(&str, &str) -> bool| values.iter().any(|v| filters.iter().any(|f| test(v, f)));
    match condition {
        ConditionType::EqualTo => every_pair(|a, b| a == b, |a, b| a == b),
        ConditionType::NotEqualTo => match (value, filter_value) {
            (ConditionValue::List(list), ConditionValue::List(of)) => {
                !list.iter().all(|v| of.contains(v))
            }
            (ConditionValue::Text(a), ConditionValue::Text(b)) => a != b,
            _ => true,
        },
        ConditionType::GreaterThan => every_pair(|a, b| a > b, |a, b| a > b),
        ConditionType::LessThan => every_pair(|a, b| a < b, |a, b| a < b),
        ConditionType::GreaterThanOrEqualTo => every_pair(|a, b| a >= b, |a, b| a >= b),
        ConditionType::LessThanOrEqualTo => every_pair(|a, b| a <= b, |a, b| a <= b),
        ConditionType::Contains | ConditionType::ContainsAny => some_pair(|v, f| v.contains(f)),
        ConditionType::NotContains => !some_pair(|v, f| v.contains(f)),
        ConditionType::StartsWith => some_pair(|v, f| v.starts_with(f)),
        ConditionType::EndsWith => some_pair(|v, f| v.ends_with(f)),
        ConditionType::IsEmpty => value.is_empty(),
        ConditionType::IsNotEmpty => !value.is_empty(),
        ConditionType::True => *value == ConditionValue::Text("true".to_owned()),
        ConditionType::False => *value == ConditionValue::Text("false".to_owned()),
        ConditionType::ContainsAll => filters
            .iter()
            .all(|f| values.iter().any(|v| v.contains(f.as_str()))),
    }
}

/// [`does_condition_value_match`] of a list of values against a list of condition
/// values.
pub fn does_condition_match(
    record_values: &[String],
    condition: ConditionType,
    filter_values: &[String],
) -> bool {
    does_condition_value_match(
        Some(&ConditionValue::List(record_values.to_vec())),
        condition,
        Some(&ConditionValue::List(filter_values.to_vec())),
    )
}

/// A record's value for `field` as Node's rules read it: a text field one text, a
/// severity or state its id (missing when it has none), ids a list, and whether
/// it is private `true` or `false`.
pub(super) fn extract_field_value(
    ctx: &WorkspaceEventContext,
    field: ConditionField,
) -> Option<ConditionValue> {
    let text = |value: &str| Some(ConditionValue::Text(value.to_owned()));
    match field {
        ConditionField::Title => text(&ctx.title),
        ConditionField::Description => text(&ctx.description),
        ConditionField::SeverityId => ctx.severity_id.as_deref().and_then(text),
        ConditionField::StateId => ctx.state_id.as_deref().and_then(text),
        ConditionField::LabelIds => Some(ConditionValue::List(ctx.label_ids.clone())),
        ConditionField::MonitorIds => Some(ConditionValue::List(ctx.monitor_ids.clone())),
        ConditionField::OnCallPolicyIds => {
            Some(ConditionValue::List(ctx.on_call_policy_ids.clone()))
        }
        ConditionField::IsPrivate => text(if ctx.is_private { "true" } else { "false" }),
    }
}

/// A condition's value as Node's rule editor keeps it: one text for a title or a
/// description, a list of ids otherwise.
pub(super) fn condition_filter_value(condition: &RuleCondition) -> ConditionValue {
    match (condition.field, condition.values.as_slice()) {
        (ConditionField::Title | ConditionField::Description, [one]) => {
            ConditionValue::Text(one.clone())
        }
        _ => ConditionValue::List(condition.values.clone()),
    }
}

/// Engine evaluating `WorkspaceNotificationRule` matching, `RestrictionTimes` quiet/working hours,
/// channel fan-out deduplication, and reply threading.
#[derive(Debug, Default)]
pub struct WorkspaceNotificationRuleEngine;

impl WorkspaceNotificationRuleEngine {
    /// Check whether `rule` matches `ctx` (project, resource type, event kind, restriction
    /// hours in UTC, conditions).
    pub fn matches_rule(
        rule: &WorkspaceNotificationRule,
        ctx: &WorkspaceEventContext,
    ) -> Result<bool, RuleError> {
        Self::matches_rule_in_timezone(rule, ctx, None)
    }

    /// Check whether `rule` matches `ctx`, evaluating any `restriction_times` in `timezone`
    /// (IANA time zone with DST handling, or UTC when `None`).
    pub fn matches_rule_in_timezone(
        rule: &WorkspaceNotificationRule,
        ctx: &WorkspaceEventContext,
        timezone: Option<&str>,
    ) -> Result<bool, RuleError> {
        if rule.project_id != ctx.project_id || rule.resource_type != ctx.resource_type {
            return Ok(false);
        }
        if !rule.enabled_events.contains(&ctx.event_kind) {
            return Ok(false);
        }
        if let Some(rt_json) = &rule.restriction_times {
            let rt = RestrictionTimes::from_written_json(&rt_json.0, None)?;
            if !rt.is_within_in_timezone(ctx.occurred_at, timezone)? {
                return Ok(false);
            }
        }
        if rule.conditions.is_empty() {
            return Ok(true);
        }

        let eval = |cond: &RuleCondition| -> bool {
            does_condition_value_match(
                extract_field_value(ctx, cond.field).as_ref(),
                cond.condition,
                Some(&condition_filter_value(cond)),
            )
        };

        let matched = match rule.match_mode {
            FilterMatchMode::All => rule.conditions.iter().all(eval),
            FilterMatchMode::Any => rule.conditions.iter().any(eval),
        };
        Ok(matched)
    }

    /// Plan deduplicated channel deliveries & threading across all matching workspace rules.
    pub fn plan_actions(
        rules: &[WorkspaceNotificationRule],
        ctx: &WorkspaceEventContext,
    ) -> Result<Vec<PlannedWorkspaceAction>, RuleError> {
        // Deduplicate existing channels per (platform, channel_id) preserving deterministic order.
        let mut channel_rules: BTreeMap<(u8, WorkspacePlatform, String), (bool, Vec<String>)> =
            BTreeMap::new();
        let mut create_channels: BTreeSet<(u8, WorkspacePlatform, String)> = BTreeSet::new();
        let mut create_channel_rules: HashMap<(WorkspacePlatform, String), Vec<String>> =
            HashMap::new();

        let platform_ord = |p: WorkspacePlatform| -> u8 {
            match p {
                WorkspacePlatform::Slack => 0,
                WorkspacePlatform::MicrosoftTeams => 1,
                WorkspacePlatform::Mattermost => 2,
            }
        };

        for rule in rules {
            if !Self::matches_rule(rule, ctx)? {
                continue;
            }
            for channel_id in &rule.target_channel_ids {
                let entry = channel_rules
                    .entry((
                        platform_ord(rule.platform),
                        rule.platform,
                        channel_id.clone(),
                    ))
                    .or_insert_with(|| (false, Vec::new()));
                entry.0 |= rule.post_updates_in_thread;
                entry.1.push(rule.id.clone());
            }
            if rule.create_new_channel && ctx.event_kind == WorkspaceEventKind::Created {
                let prefix = rule
                    .new_channel_prefix
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("oneuptime");
                let slug = format!(
                    "{}-{}",
                    prefix.to_ascii_lowercase(),
                    ctx.resource_id.to_ascii_lowercase()
                );
                create_channels.insert((platform_ord(rule.platform), rule.platform, slug.clone()));
                create_channel_rules
                    .entry((rule.platform, slug))
                    .or_default()
                    .push(rule.id.clone());
            }
        }

        let mut actions = Vec::new();
        for ((_, platform, channel_id), (wants_thread, rule_ids)) in channel_rules {
            let thread_ts = if wants_thread && ctx.event_kind != WorkspaceEventKind::Created {
                ctx.existing_threads
                    .get(&(platform, channel_id.clone()))
                    .cloned()
            } else {
                None
            };
            actions.push(PlannedWorkspaceAction {
                platform,
                channel_id: Some(channel_id),
                create_channel_name: None,
                thread_ts,
                matched_rule_ids: rule_ids,
            });
        }

        for (_, platform, name) in create_channels {
            let matched_rule_ids = create_channel_rules
                .remove(&(platform, name.clone()))
                .unwrap_or_default();
            actions.push(PlannedWorkspaceAction {
                platform,
                channel_id: None,
                create_channel_name: Some(name),
                thread_ts: None,
                matched_rule_ids,
            });
        }

        Ok(actions)
    }
}
