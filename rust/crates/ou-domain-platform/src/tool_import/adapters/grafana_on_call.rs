//! Grafana OnCall (`GrafanaOnCallAdapter`): Grafana Cloud IRM, or a
//! self-hosted Grafana OnCall, read with an OnCall API token (an import never
//! writes to Grafana OnCall) through the HTTP API documented at
//! <https://grafana.com/docs/oncall/latest/oncall-api-reference/>, at the
//! OnCall API URL the person copies from Grafana OnCall's settings:
//!
//! ```text
//! GET {url}/api/v1/users/?page=&perpage=                  people, and their teams
//! GET {url}/api/v1/teams/?page=&perpage=                  teams
//! GET {url}/api/v1/schedules/?page=&perpage=              schedules
//! GET {url}/api/v1/on_call_shifts/?page=&perpage=         every schedule's rotations
//! GET {url}/api/v1/escalation_chains/?page=&perpage=      escalation chains
//! GET {url}/api/v1/escalation_policies/?page=&perpage=    every chain's steps
//! ```
//!
//! Auth is `Authorization: <token>`. The address is the person's own
//! (Grafana Cloud's is like `https://oncall-prod-us-central-0.grafana.net/oncall`),
//! so every request goes through OneUptime's egress guard (the
//! `AddressTransport`). Grafana OnCall allows 300 requests per token in five
//! minutes, so the read keeps to one a second. It answers a token it does not
//! know with a 403 ("Invalid token.").
//!
//! How Grafana OnCall's ideas map. A web or calendar schedule's rotations
//! (on-call shifts) are layers. A rotation's layer priority (`level`) decides
//! who is on call where rotations overlap: a higher level wins, and rotations
//! of one level are on call together, which is how the rotations come over
//! (precedence). A rotation hands over to its next group of people at each
//! recurrence (`frequency` times `interval`), from the first one at or after
//! its rotation start, and each recurrence lasts `duration` seconds: that is
//! the layer's turn and, when it is shorter than the turn, its daily or weekly
//! hours. A weekly rotation on chosen days (`by_day`) hands over with the
//! calendar: a turn is those days of one week, which starts on the day
//! `week_start` names, whatever day the rotation started or was edited on. A
//! turn that was over by the rotation start was a group's all the same, so
//! [`first_turn`] counts the groups from the rotation's start on. A group of
//! several people on call together becomes one layer per place in the group, as
//! other tools' rotations with several people on call at once do; a group with
//! fewer people than another has its last person on the layers it does not
//! fill, so that every layer hands over with the rotation. Times are
//! kept in the rotation's time zone (UTC for a rotation made in Grafana's web
//! UI, the schedule's for one made through the API), and come over in the
//! schedule's. A schedule read from an iCal link has no rotations to read: it
//! comes over without layers. One-off shifts and overrides do not come over.
//! An escalation chain is a policy, and its steps are levels: the steps
//! between two waits page together, and a wait is the level's wait. A chain
//! that repeats waits before its first level each time, which the last level's
//! wait holds.

use super::DEFAULT_ESCALATE_AFTER_IN_MINUTES;
use crate::tool_import::http::{HttpErrorKind, ReadError, ToolImportHttpClient};
use crate::tool_import::schedule_rules::{
    add_calendar_units, iso, local_to_utc, resolve_imported_timezone, restriction_from_day_windows,
    shift_restriction, timezone_difference, tz_of, DayWindow, ALL_DAYS_OF_WEEK, MINUTES_PER_DAY,
};
use crate::tool_import::support::{
    as_array, as_number, as_string, cap_records, clean_email, clean_name, clean_time,
    create_client, either, field, optional_list, to_fatal_read_error, unique_strings, PeopleIndex,
    ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedPerson, ImportedPolicy, ImportedPolicyLevel, ImportedRestriction,
    ImportedRotation, ImportedSchedule, ImportedTeam, NoteCode, NoteValue, ToolImportNote,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
    TOOL_IMPORT_MAX_LEVELS_PER_POLICY, TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use chrono::{
    DateTime, Datelike, Days, Months, NaiveDate, NaiveDateTime, TimeDelta, Timelike, Utc, Weekday,
};
use ou_tz::Tz;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

const PAGE_SIZE: usize = 100;
const TOOL_NAME: &str = "Grafana OnCall";
const KEY_ADVICE: &str = "Check that you copied the whole API key (the API token from Grafana OnCall's settings, not a service account token) and the OnCall API URL shown next to it.";
/// How many times a chain repeats from the start at most (Grafana's limit).
const GRAFANA_MAX_REPEATS: i64 = 5;
/// How many turns [`first_turn`] steps through at most.
const MAX_TURN_STEPS: i64 = 100_000;

/// Reads a Grafana OnCall organisation.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::GrafanaOnCall, String::new());
    let now = context.now_ms();
    snapshot.account_name =
        to_account_name(settings.credentials.api_url.as_deref().unwrap_or_default());
    let result: Result<(), ReadError> = async {
        let mut members_by_team: HashMap<String, Vec<String>> = HashMap::new();
        context.reading(Kind::Person).await;
        // The first request checks the token: anything it refuses ends the read.
        snapshot.people =
            read_people(&mut client, &mut members_by_team, &mut snapshot.notes).await?;
        let people_index = PeopleIndex::new(&snapshot.people);

        context.reading(Kind::Team).await;
        let teams = read_teams(&mut client, &members_by_team, &mut snapshot.notes).await;
        snapshot.teams = optional_list(Kind::Team, &mut snapshot.notes, teams)?;

        context.reading(Kind::OnCallSchedule).await;
        let schedules = read_schedules(&mut client, &people_index, &mut snapshot.notes, now).await;
        snapshot.schedules = optional_list(Kind::OnCallSchedule, &mut snapshot.notes, schedules)?;

        context.reading(Kind::OnCallPolicy).await;
        let policies = read_policies(&mut client, &people_index, &mut snapshot.notes).await;
        snapshot.policies = optional_list(Kind::OnCallPolicy, &mut snapshot.notes, policies)?;
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, TOOL_NAME, KEY_ADVICE))?;
    snapshot.read_at =
        iso(DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now));
    Ok(snapshot)
}

/// `readPaged`: every record of a page-numbered list, `results` of each page,
/// page by page until one says there is no next, and whether there were more
/// than [`TOOL_IMPORT_MAX_RECORDS_PER_KIND`]. The `next` link a page carries
/// is never followed: the next page is asked for by its number, at the
/// address the person gave.
async fn read_paged(
    client: &mut ToolImportHttpClient,
    path: &str,
) -> Result<(Vec<Value>, bool), ReadError> {
    let mut records: Vec<Value> = Vec::new();
    let mut page: usize = 1;
    loop {
        let body = client
            .get_json(
                path,
                &[
                    ("page", page.to_string()),
                    ("perpage", PAGE_SIZE.to_string()),
                ],
            )
            .await?;
        let results = as_array(field(&body, "results"));
        records.extend(results.iter().cloned());
        let total_pages = as_number(field(&body, "total_pages"));
        #[allow(clippy::cast_precision_loss)]
        let has_next = !results.is_empty()
            && !as_string(field(&body, "next")).is_empty()
            && total_pages.is_none_or(|total| (page as f64) < total);
        if !has_next {
            return Ok((records, false));
        }
        if records.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            return Ok((records, true));
        }
        page += 1;
    }
}

async fn read_people(
    client: &mut ToolImportHttpClient,
    members_by_team: &mut HashMap<String, Vec<String>>,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPerson>, ReadError> {
    let (records, has_more) = match read_paged(client, "/api/v1/users/").await {
        Ok(read) => read,
        // Grafana OnCall answers a token it does not know with a 403, and any
        // token may read its people: on the first request either refusal
        // means the token was refused.
        Err(ReadError::Http(error))
            if matches!(
                error.kind,
                HttpErrorKind::Unauthorized | HttpErrorKind::Forbidden
            ) =>
        {
            return Err(ReadError::Read(format!(
                "{TOOL_NAME} did not accept the API key. {KEY_ADVICE}"
            )));
        }
        Err(error) => return Err(error),
    };
    let mut people = Vec::new();
    for user in &records {
        let source_id = as_string(field(user, "id"));
        if source_id.is_empty() {
            continue;
        }
        let email = clean_email(field(user, "email"));
        let name = either(field(user, "name"), field(user, "username"));
        people.push(ImportedPerson {
            name: clean_name(name, email.as_deref().unwrap_or(&source_id)),
            source_id: source_id.clone(),
            email,
            is_active: true,
            notes: Vec::new(),
        });
        for team in as_array(field(user, "teams")) {
            let team_id = as_string(team);
            if !team_id.is_empty() {
                members_by_team
                    .entry(team_id)
                    .or_default()
                    .push(source_id.clone());
            }
        }
    }
    Ok(cap_records(Kind::Person, people, notes, has_more))
}

async fn read_teams(
    client: &mut ToolImportHttpClient,
    members_by_team: &HashMap<String, Vec<String>>,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedTeam>, ReadError> {
    let (records, has_more) = read_paged(client, "/api/v1/teams/").await?;
    let mut teams = Vec::new();
    for team in &records {
        let source_id = as_string(field(team, "id"));
        if source_id.is_empty() {
            continue;
        }
        teams.push(ImportedTeam {
            name: clean_name(field(team, "name"), &source_id),
            description: None,
            member_source_ids: unique_strings(
                members_by_team.get(&source_id).cloned().unwrap_or_default(),
            ),
            source_id,
            notes: Vec::new(),
        });
    }
    Ok(cap_records(Kind::Team, teams, notes, has_more))
}

async fn read_schedules(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
    now: i64,
) -> Result<Vec<ImportedSchedule>, ReadError> {
    let (records, has_more) = read_paged(client, "/api/v1/schedules/").await?;
    let raw_schedules: Vec<&Value> = records
        .iter()
        .filter(|schedule| !as_string(field(schedule, "id")).is_empty())
        .collect();
    let has_rotations = raw_schedules
        .iter()
        .any(|schedule| as_string(field(schedule, "type")).to_lowercase() != "ical");
    // Every rotation of every schedule, in one list.
    let shifts: Vec<Value> = if has_rotations {
        read_paged(client, "/api/v1/on_call_shifts/").await?.0
    } else {
        Vec::new()
    };
    let schedules: Vec<ImportedSchedule> = raw_schedules
        .iter()
        .map(|schedule| to_schedule(schedule, &shifts, people, now))
        .collect();
    Ok(cap_records(
        Kind::OnCallSchedule,
        schedules,
        notes,
        has_more,
    ))
}

fn to_schedule(
    schedule: &Value,
    shifts: &[Value],
    people: &PeopleIndex,
    now: i64,
) -> ImportedSchedule {
    let source_id = as_string(field(schedule, "id"));
    let kind = as_string(field(schedule, "type")).to_lowercase();
    let timezone = resolve_imported_timezone(&as_string(field(schedule, "time_zone")))
        .unwrap_or_else(|| "UTC".to_string());
    let team_id = as_string(field(schedule, "team_id"));
    let mut schedule_notes = Vec::new();
    let mut rotations = Vec::new();
    if kind == "ical" {
        schedule_notes.push(note(NoteCode::ScheduleFromCalendarLink));
    } else {
        let shift_ids: HashSet<String> = as_array(field(schedule, "shifts"))
            .iter()
            .map(as_string)
            .collect();
        // A web schedule's rotations keep UTC; an API schedule's, its zone.
        let default_timezone = if kind == "calendar" {
            timezone.clone()
        } else {
            "UTC".to_string()
        };
        let own_shifts = shifts.iter().filter(|shift| {
            shift_ids.contains(&as_string(field(shift, "id")))
                || as_string(field(shift, "schedule")) == source_id
        });
        for (index, shift) in own_shifts.enumerate() {
            rotations.extend(to_rotations(
                shift,
                index,
                &default_timezone,
                &timezone,
                people,
                now,
                &mut schedule_notes,
            ));
        }
    }
    ImportedSchedule {
        name: clean_name(field(schedule, "name"), &source_id),
        description: None,
        timezone,
        is_enabled: true,
        owner_team_source_ids: if team_id.is_empty() {
            Vec::new()
        } else {
            vec![team_id]
        },
        rotations,
        notes: schedule_notes,
        source_id,
    }
}

async fn read_policies(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPolicy>, ReadError> {
    let (records, has_more) = read_paged(client, "/api/v1/escalation_chains/").await?;
    let raw_chains: Vec<&Value> = records
        .iter()
        .filter(|chain| !as_string(field(chain, "id")).is_empty())
        .collect();
    let steps: Vec<Value> = if raw_chains.is_empty() {
        Vec::new()
    } else {
        read_paged(client, "/api/v1/escalation_policies/").await?.0
    };
    let mut policies = Vec::new();
    for chain in raw_chains {
        let source_id = as_string(field(chain, "id"));
        let team_id = as_string(field(chain, "team_id"));
        let mut policy_notes = Vec::new();
        let mut chain_steps: Vec<Value> = steps
            .iter()
            .filter(|step| as_string(field(step, "escalation_chain_id")) == source_id)
            .cloned()
            .collect();
        chain_steps.sort_by(|first, second| {
            position_of(first)
                .partial_cmp(&position_of(second))
                .unwrap_or(Ordering::Equal)
        });
        let (levels, repeat_times) = to_levels(&chain_steps, people, &mut policy_notes);
        policies.push(ImportedPolicy {
            name: clean_name(field(chain, "name"), &source_id),
            description: None,
            owner_team_source_ids: if team_id.is_empty() {
                Vec::new()
            } else {
                vec![team_id]
            },
            levels,
            repeat_times,
            is_unreadable: None,
            notes: policy_notes,
            source_id,
        });
    }
    Ok(cap_records(Kind::OnCallPolicy, policies, notes, has_more))
}

fn position_of(step: &Value) -> f64 {
    as_number(field(step, "position")).unwrap_or(0.0)
}

/// A time as `Date.toISOString` writes it.
fn iso_of(at: &DateTime<Tz>) -> String {
    iso(at.with_timezone(&Utc))
}

/// A time without a zone in one of the forms Grafana OnCall writes a
/// rotation's times in (`NAIVE_TIME_FORMATS`, read strictly as moment does):
/// "YYYY-MM-DDTHH:mm:ss", "YYYY-MM-DDTHH:mm" or "YYYY-MM-DD HH:mm:ss".
fn naive_time(text: &str) -> Option<NaiveDateTime> {
    let bytes = text.as_bytes();
    let has_seconds = match bytes.len() {
        19 => true,
        16 => false,
        _ => return None,
    };
    let separator = bytes.get(10).copied()?;
    let is_separator = separator == b'T' || (separator == b' ' && has_seconds);
    if !is_separator
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(13) != Some(&b':')
        || (has_seconds && bytes.get(16) != Some(&b':'))
    {
        return None;
    }
    let digits = |from: usize, to: usize| -> Option<u32> {
        let part = text.get(from..to)?;
        if !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let year = i32::try_from(digits(0, 4)?).ok()?;
    let date = NaiveDate::from_ymd_opt(year, digits(5, 7)?, digits(8, 10)?)?;
    let hour = digits(11, 13)?;
    let minute = digits(14, 16)?;
    let second = if has_seconds { digits(17, 19)? } else { 0 };
    // moment reads 24:00:00 as the next day's midnight.
    if hour == 24 && minute == 0 && second == 0 {
        return date.succ_opt()?.and_hms_opt(0, 0, 0);
    }
    date.and_hms_opt(hour, minute, second)
}

/// `parseGrafanaTime`: a Grafana OnCall time ("2026-01-05T09:00:00", no zone)
/// in `timezone`; a time that names its zone (an offset or "Z") is that
/// instant. None for anything else.
pub fn parse_grafana_time(value: &Value, timezone: &str) -> Option<DateTime<Tz>> {
    let text = as_string(value);
    if text.is_empty() {
        return None;
    }
    let tz = tz_of(timezone);
    if let Some(local) = naive_time(&text) {
        return Some(local_to_utc(tz, local).with_timezone(&tz));
    }
    // A time that names its zone (an offset or "Z") is that instant.
    let instant = clean_time(&Value::String(text))?;
    let at = DateTime::parse_from_rfc3339(&instant).ok()?;
    Some(at.with_timezone(&tz))
}

/// Grafana OnCall's day names (iCal's), as `DayOfWeek` spells them.
fn ical_day(day: &str) -> Option<&'static str> {
    match day.trim().to_uppercase().as_str() {
        "SU" => Some("Sunday"),
        "MO" => Some("Monday"),
        "TU" => Some("Tuesday"),
        "WE" => Some("Wednesday"),
        "TH" => Some("Thursday"),
        "FR" => Some("Friday"),
        "SA" => Some("Saturday"),
        _ => None,
    }
}

/// The day of the week an iCal day name means.
fn weekday(day: &str) -> Option<Weekday> {
    ical_day(day)?.parse().ok()
}

/// `FREQUENCY_UNITS`: the unit a turn of each frequency is counted in.
fn frequency_unit(frequency: &str) -> Option<&'static str> {
    match frequency {
        "hourly" => Some("Hour"),
        "daily" => Some("Day"),
        "weekly" => Some("Week"),
        "monthly" => Some("Month"),
        _ => None,
    }
}

/// `UNIT_MINUTES`: the shortest each unit can be, so a recurrence this long or
/// longer never ends. A month is at least 28 days.
fn unit_minutes(frequency: &str) -> i64 {
    match frequency {
        "hourly" => 60,
        "daily" => MINUTES_PER_DAY,
        "monthly" => 28 * MINUTES_PER_DAY,
        _ => 7 * MINUTES_PER_DAY,
    }
}

/// `LONGEST_UNIT_MINUTES`: the longest each unit can be, give or take a
/// daylight saving hour, so dividing by it never counts more turns than have
/// passed.
fn longest_unit_minutes(frequency: &str) -> i64 {
    match frequency {
        "hourly" => 60,
        "daily" => MINUTES_PER_DAY + 60,
        "monthly" => 31 * MINUTES_PER_DAY + 60,
        _ => 7 * MINUTES_PER_DAY + 60,
    }
}

/// What a rotation's recurrence says (`toRotationPattern`'s `data`).
#[derive(Debug, Clone)]
pub struct Recurrence {
    /// "hourly", "daily", "weekly" or "monthly"; anything else is weekly.
    pub frequency: String,
    /// How many of those a turn is (at least one).
    pub interval: i64,
    /// The iCal days it is on ("MO", "TU", ...), if it names any (`by_day`).
    pub by_day: Vec<String>,
    /// The iCal day its weeks start on (`week_start`); Sunday when it says none.
    pub week_start: String,
    /// Whether it names months or days of the month (`by_month`, `by_monthday`).
    pub has_calendar_rules: bool,
    /// When its first recurrence starts, in its own time zone.
    pub start: DateTime<Tz>,
    /// How long each recurrence lasts.
    pub duration_minutes: f64,
    /// How many groups of people take turns.
    pub group_count: usize,
}

impl Recurrence {
    /// How long each recurrence lasts.
    fn length(&self) -> TimeDelta {
        #[allow(clippy::cast_possible_truncation)]
        let milliseconds = (self.duration_minutes * 60_000.0) as i64;
        TimeDelta::try_milliseconds(milliseconds).unwrap_or(TimeDelta::MAX)
    }

    /// The days of the week it is on, in the order of its weeks, if it names any.
    fn weekdays(&self) -> Vec<Weekday> {
        let mut days: Vec<Weekday> = self.by_day.iter().filter_map(|day| weekday(day)).collect();
        days.sort_by_key(|day| day.days_since(self.first_weekday()));
        days.dedup();
        days
    }

    /// The day its weeks start on.
    fn first_weekday(&self) -> Weekday {
        weekday(&self.week_start).unwrap_or(Weekday::Sun)
    }

    /// Whether a weekly rotation's last shift of a turn still runs when the
    /// next group's first starts: both groups are on call then.
    fn runs_into_the_next_week(&self) -> bool {
        let days = self.weekdays();
        let days_of_a_turn = match (days.first(), days.last()) {
            (Some(first), Some(last)) => i64::from(last.days_since(*first)),
            _ => 0,
        };
        TimeDelta::try_days(7 * self.interval.max(1) - days_of_a_turn)
            .is_some_and(|gap| self.length() > gap)
    }
}

/// When a rotation is on call and how often it hands over (`RotationPattern`).
#[derive(Debug, Clone, PartialEq)]
pub struct RotationPattern {
    /// The unit of a turn: "Hour", "Day", "Week" or "Month".
    pub interval_type: &'static str,
    /// How many of those a turn lasts.
    pub interval_count: i64,
    /// When it is on call, in the rotation's own time zone's wall-clock time.
    pub restriction: Option<ImportedRestriction>,
    /// Whether OneUptime hands over exactly when Grafana OnCall does.
    pub is_turn_exact: bool,
    /// Whether the restriction is exactly the hours the rotation is on call.
    pub is_restriction_exact: bool,
}

/// `toRotationPattern`: when a rotation is on call and how often it hands
/// over, from its recurrence: `frequency` times `interval`, on the days
/// `by_day` names (if any), each recurrence lasting `duration_minutes` from
/// the time of day it starts at.
pub fn to_rotation_pattern(recurrence: &Recurrence) -> RotationPattern {
    let frequency = if frequency_unit(&recurrence.frequency).is_some() {
        recurrence.frequency.as_str()
    } else {
        "weekly"
    };
    let interval = recurrence.interval.max(1);
    let mut days: Vec<&'static str> = Vec::new();
    for day in recurrence.by_day.iter().filter_map(|day| ical_day(day)) {
        if !days.contains(&day) {
            days.push(day);
        }
    }
    let start = recurrence.start;
    let start_minute_of_day = f64::from(start.hour() * 60 + start.minute());
    let start_day = ALL_DAYS_OF_WEEK
        .get(usize::try_from(start.weekday().num_days_from_sunday()).unwrap_or_default())
        .copied()
        .unwrap_or("Sunday");
    let turn_minutes = unit_minutes(frequency).saturating_mul(interval);
    #[allow(clippy::cast_precision_loss)]
    let is_always_on = recurrence.duration_minutes >= turn_minutes as f64;
    let windows_on = |on_days: &[&'static str]| {
        let windows: Vec<DayWindow> = on_days
            .iter()
            .copied()
            .map(|day| DayWindow {
                day,
                start_minute_of_day,
                duration_minutes: recurrence.duration_minutes,
            })
            .collect();
        restriction_from_day_windows(&windows)
    };
    let mut pattern = RotationPattern {
        interval_type: frequency_unit(frequency).unwrap_or("Week"),
        interval_count: interval,
        restriction: None,
        is_turn_exact: !recurrence.has_calendar_rules,
        is_restriction_exact: !recurrence.has_calendar_rules,
    };
    match frequency {
        "daily" => {
            if !days.is_empty() {
                // On the days named; the group hands over each of those days only.
                pattern.restriction = windows_on(&days);
                if days.len() != 7 {
                    pattern.is_turn_exact = false;
                }
                if interval != 1 {
                    pattern.is_restriction_exact = false;
                }
            } else if !is_always_on {
                pattern.restriction = windows_on(&ALL_DAYS_OF_WEEK);
                // Every few days is not a daily window.
                if interval != 1 {
                    pattern.is_restriction_exact = false;
                }
            }
        }
        "weekly" => {
            if !days.is_empty() {
                pattern.restriction = windows_on(&days);
                if interval != 1 {
                    pattern.is_restriction_exact = false;
                }
            } else if !is_always_on {
                pattern.restriction = windows_on(&[start_day]);
                if interval != 1 {
                    pattern.is_restriction_exact = false;
                }
            }
            if recurrence.runs_into_the_next_week() {
                pattern.is_turn_exact = false;
            }
        }
        _ => {
            // Hours within an hour, or days within a month, are not a day's window.
            if !is_always_on {
                pattern.is_restriction_exact = false;
            }
        }
    }
    // With one group, whoever hands over to whom, the same people are on call.
    if recurrence.group_count <= 1 {
        pattern.is_turn_exact = true;
    }
    pattern
}

/// `start` moved on `count` units of `frequency`: hours as time, days, weeks
/// and months on the calendar of `start`'s zone (as moment adds them), or
/// none past the calendar's end.
fn add_turns(start: DateTime<Tz>, frequency: &str, count: i64) -> Option<DateTime<Tz>> {
    let tz = start.timezone();
    let local = start.naive_local();
    let moved = match frequency {
        "hourly" => return start.checked_add_signed(TimeDelta::try_hours(count)?),
        "daily" => local.checked_add_signed(TimeDelta::try_days(count)?)?,
        "monthly" => local
            .date()
            .checked_add_months(Months::new(u32::try_from(count).ok()?))?
            .and_time(local.time()),
        _ => local.checked_add_signed(TimeDelta::try_weeks(count)?)?,
    };
    Some(local_to_utc(tz, moved).with_timezone(&tz))
}

/// The turn a rotation begins with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstTurn {
    /// When its first recurrence starts.
    pub starts_at: DateTime<Tz>,
    /// When the next turn starts.
    pub hands_off_at: DateTime<Tz>,
    /// How many turns were over by the rotation start. Each was a group's.
    pub turns_before: usize,
}

/// `getFirstTurnStart`: the first turn with a recurrence at or after a
/// rotation's rotation start, or under way then, as Grafana OnCall counts a
/// rotation edited in its web UI, in the rotation's time zone.
pub fn first_turn(recurrence: &Recurrence, rotation_start: DateTime<Tz>) -> FirstTurn {
    let found = match recurrence.frequency.as_str() {
        "hourly" | "daily" | "monthly" => first_turn_by_count(recurrence, rotation_start),
        _ => first_turn_by_week(recurrence, rotation_start),
    };
    // Past the calendar's end there is no turn.
    found.unwrap_or(FirstTurn {
        starts_at: rotation_start,
        hands_off_at: rotation_start,
        turns_before: 0,
    })
}

/// The first turn of a rotation whose turns are `interval` hours, days or
/// months apart from its start on.
fn first_turn_by_count(recurrence: &Recurrence, rotation_start: DateTime<Tz>) -> Option<FirstTurn> {
    let start = recurrence.start;
    let frequency = recurrence.frequency.as_str();
    let interval = recurrence.interval.max(1);
    let turn_at = |turns: i64| add_turns(start, frequency, turns.checked_mul(interval)?);
    let longest_turn_minutes = longest_unit_minutes(frequency)
        .saturating_mul(interval)
        .max(1);
    let rotation_start_ms = rotation_start.timestamp_millis();
    let behind_minutes = (rotation_start_ms - start.timestamp_millis()) / 60_000;
    let length_ms = recurrence.length().num_milliseconds();
    // Start a turn or two short of it, then step forward.
    let first_turns = (behind_minutes / longest_turn_minutes - 2).max(0);
    for turns in first_turns..first_turns.saturating_add(MAX_TURN_STEPS) {
        let candidate = turn_at(turns)?;
        if candidate.timestamp_millis().saturating_add(length_ms) > rotation_start_ms {
            return Some(FirstTurn {
                starts_at: candidate,
                hands_off_at: turn_at(turns + 1)?,
                turns_before: usize::try_from(turns).unwrap_or_default(),
            });
        }
    }
    None
}

/// The first turn of a weekly rotation.
fn first_turn_by_week(recurrence: &Recurrence, rotation_start: DateTime<Tz>) -> Option<FirstTurn> {
    let tz = recurrence.start.timezone();
    let turns = WeeklyTurns {
        days: recurrence.weekdays(),
        week_start: recurrence.first_weekday(),
        interval: recurrence.interval.max(1),
        length: recurrence.length(),
        rotation_start: rotation_start.naive_local(),
    };
    let mut turn = turns.first(recurrence.start.naive_local());
    let mut turns_before = 0;
    // Count weeks long over at once, but for the last two turns.
    let weeks_behind = turns
        .rotation_start
        .checked_sub_signed(turns.length)
        .map_or(0, |over| over.signed_duration_since(turn).num_weeks());
    let long_over = weeks_behind / turns.interval - 2;
    if long_over > 0 {
        turn = turns.first_day(turn, long_over.checked_mul(turns.interval)?)?;
        turns_before = usize::try_from(long_over).unwrap_or_default();
    }
    while !turns.is_on_call(turn) {
        turn = turns.after(turn)?;
        turns_before += 1;
    }
    let at = |local: NaiveDateTime| local_to_utc(tz, local).with_timezone(&tz);
    Some(FirstTurn {
        starts_at: at(turn),
        hands_off_at: at(turns.after(turn)?),
        turns_before,
    })
}

/// How Grafana OnCall counts the turns of a weekly rotation: a turn is the
/// chosen days of one week of the calendar, and the next begins with the first
/// of them `interval` weeks later, whatever day the turn before it began on.
struct WeeklyTurns {
    /// The days chosen, in the order of its weeks. None: a turn is a shift on
    /// the weekday of the one before it.
    days: Vec<Weekday>,
    /// The day its weeks start on.
    week_start: Weekday,
    /// How many weeks apart turns are.
    interval: i64,
    /// How long a shift lasts.
    length: TimeDelta,
    rotation_start: NaiveDateTime,
}

impl WeeklyTurns {
    /// Whether a shift that starts at `at` is on call: not one that is over by
    /// the rotation start.
    fn is_on_call(&self, at: NaiveDateTime) -> bool {
        at.checked_add_signed(self.length)
            .is_none_or(|end| end > self.rotation_start)
    }

    /// The first day of the week `weeks` after the week `at` is in, at the
    /// same time of day.
    fn first_day(&self, at: NaiveDateTime, weeks: i64) -> Option<NaiveDateTime> {
        let day_of_week = u64::from(at.weekday().days_since(self.week_start));
        at.checked_sub_days(Days::new(day_of_week))?
            .checked_add_signed(TimeDelta::try_weeks(weeks)?)
    }

    /// The first shift that is on call from `from` to the end of its week: on
    /// the days chosen, or on `weekday` where none are.
    fn shift_in_week(&self, from: NaiveDateTime, weekday: Weekday) -> Option<NaiveDateTime> {
        let days_left = 7 - from.weekday().days_since(self.week_start);
        (0..u64::from(days_left))
            .filter_map(|days| from.checked_add_days(Days::new(days)))
            .find(|shift| {
                let day = shift.weekday();
                let is_chosen = if self.days.is_empty() {
                    day == weekday
                } else {
                    self.days.contains(&day)
                };
                is_chosen && self.is_on_call(*shift)
            })
    }

    /// When the first turn of a rotation from `start` on begins: with its
    /// start, or with the week's first shift that is on call where that one is
    /// not. One on a day that is not chosen waits for the first that is.
    fn first(&self, start: NaiveDateTime) -> NaiveDateTime {
        let turn = if self.is_on_call(start) {
            start
        } else {
            self.shift_in_week(start, start.weekday()).unwrap_or(start)
        };
        match self.days.first() {
            Some(first) if !self.days.contains(&turn.weekday()) => {
                let days = u64::from(first.days_since(turn.weekday()));
                turn.checked_add_days(Days::new(days)).unwrap_or(turn)
            }
            _ => turn,
        }
    }

    /// When the turn after the one that begins at `turn` begins. A week that
    /// was over by the rotation start was a turn too, from its first day on.
    fn after(&self, turn: NaiveDateTime) -> Option<NaiveDateTime> {
        let first_day = self.first_day(turn, self.interval)?;
        Some(
            self.shift_in_week(first_day, turn.weekday())
                .unwrap_or(first_day),
        )
    }
}

/// `toRotations`: one Grafana OnCall rotation as the layers it becomes, one
/// for a rotation of one person at a time, one per place in its groups when
/// several are on call together. Overrides and one-off shifts become none.
pub fn to_rotations(
    shift: &Value,
    index: usize,
    default_timezone: &str,
    schedule_timezone: &str,
    people: &PeopleIndex,
    now: i64,
    schedule_notes: &mut Vec<ToolImportNote>,
) -> Vec<ImportedRotation> {
    let kind = as_string(field(shift, "type")).to_lowercase();
    let name = clean_name(field(shift, "name"), &format!("Rotation {}", index + 1));
    if kind == "single_event" {
        schedule_notes.push(note_with(
            NoteCode::RotationOneOff,
            [("rotation", NoteValue::from(&name))],
        ));
        return Vec::new();
    }
    if kind != "rolling_users" && kind != "recurrent_event" {
        // Overrides are not brought over, as no tool's are.
        return Vec::new();
    }
    let timezone = resolve_imported_timezone(&as_string(field(shift, "time_zone")))
        .unwrap_or_else(|| default_timezone.to_string());
    let start = parse_grafana_time(field(shift, "start"), &timezone);
    let duration_minutes = (as_number(field(shift, "duration")).unwrap_or(0.0) / 60.0).max(0.0);
    let Some(start) = start.filter(|_| duration_minutes > 0.0) else {
        return Vec::new();
    };
    let until = parse_grafana_time(field(shift, "until"), &timezone);
    if let Some(until) = &until {
        if until.timestamp_millis() <= now {
            schedule_notes.push(note_with(
                NoteCode::RotationEnded,
                [
                    ("rotation", NoteValue::from(&name)),
                    ("date", NoteValue::from(iso_of(until))),
                ],
            ));
            return Vec::new();
        }
    }
    let mut notes = Vec::new();
    if let Some(until) = &until {
        notes.push(note_with(
            NoteCode::RotationEnds,
            [
                ("rotation", NoteValue::from(&name)),
                ("date", NoteValue::from(iso_of(until))),
            ],
        ));
    }
    // The groups that take turns, each everyone on call in a turn.
    let mut raw_groups: Vec<&[Value]> = if kind == "rolling_users" {
        as_array(field(shift, "rolling_users"))
            .iter()
            .map(as_array)
            .collect()
    } else {
        vec![as_array(field(shift, "users"))]
    };
    let mut recurrence = Recurrence {
        frequency: as_string(field(shift, "frequency")).to_lowercase(),
        interval: whole_interval(as_number(field(shift, "interval"))),
        by_day: as_array(field(shift, "by_day"))
            .iter()
            .map(as_string)
            .collect(),
        week_start: as_string(field(shift, "week_start")),
        has_calendar_rules: !as_array(field(shift, "by_month")).is_empty()
            || !as_array(field(shift, "by_monthday")).is_empty(),
        start,
        duration_minutes,
        group_count: raw_groups.len(),
    };
    let rotation_start =
        parse_grafana_time(field(shift, "rotation_start"), &timezone).unwrap_or(start);
    let first_turn = (kind == "rolling_users").then(|| first_turn(&recurrence, rotation_start));
    if !raw_groups.is_empty() {
        let start_index = as_number(field(shift, "start_rotation_from_user_index"))
            .unwrap_or(0.0)
            .floor()
            .max(0.0);
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let first = (start_index % raw_groups.len() as f64) as usize;
        raw_groups.rotate_left(first);
        let turns_before = first_turn.map_or(0, |turn| turn.turns_before);
        let count = raw_groups.len();
        raw_groups.rotate_left(turns_before % count);
    }
    let mut has_gaps = false;
    let mut groups: Vec<Vec<String>> = Vec::new();
    for raw_group in raw_groups {
        let group = unique_strings(
            raw_group
                .iter()
                .filter_map(|id| people.find(&as_string(id), "")),
        );
        if group.is_empty() {
            has_gaps = true;
            continue;
        }
        groups.push(group);
    }
    if has_gaps {
        notes.push(note_with(
            NoteCode::RotationGaps,
            [("rotation", NoteValue::from(&name))],
        ));
    }
    if groups.is_empty() {
        schedule_notes.push(note_with(
            NoteCode::RotationNobody,
            [("rotation", NoteValue::from(&name))],
        ));
        return Vec::new();
    }
    recurrence.group_count = groups.len();
    let pattern = to_rotation_pattern(&recurrence);
    if !pattern.is_turn_exact || !pattern.is_restriction_exact {
        notes.push(note_with(
            NoteCode::RotationApproximated,
            [("rotation", NoteValue::from(&name))],
        ));
    }
    let mut restriction = pattern.restriction.clone();
    let schedule_tz = tz_of(schedule_timezone);
    // When the next group takes over, where there is one.
    let next_turn = first_turn
        .filter(|_| groups.len() > 1)
        .map(|turn| turn.hands_off_at);
    let mut hands_off_at = next_turn.map(|at| at.with_timezone(&Utc));
    let hands_off_by_the_clock = next_turn.is_some() && pattern.interval_type != "Hour";
    if timezone != schedule_timezone && (restriction.is_some() || hands_off_by_the_clock) {
        let at = DateTime::from_timestamp_millis(now).unwrap_or_else(Utc::now);
        let (minutes, is_constant) = timezone_difference(schedule_timezone, &timezone, at);
        restriction = shift_restriction(restriction, minutes);
        if !is_constant {
            // The hour of the hand-off comes over as it is today, as the hours on call do.
            if hands_off_by_the_clock {
                hands_off_at = next_turn
                    .and_then(|at| {
                        at.naive_local()
                            .checked_add_signed(TimeDelta::try_minutes(minutes)?)
                    })
                    .map(|local| local_to_utc(schedule_tz, local));
            }
            notes.push(note_with(
                NoteCode::RotationTimezoneConverted,
                [
                    ("rotation", NoteValue::from(&name)),
                    ("timezone", NoteValue::from(&timezone)),
                ],
            ));
        }
    }
    let starts_at = first_turn
        .map_or(start, |turn| turn.starts_at)
        .with_timezone(&Utc);
    let one_turn_later = add_calendar_units(
        starts_at,
        pattern.interval_type,
        pattern.interval_count,
        schedule_tz,
    );
    let first_hand_off_at = hands_off_at.filter(|at| *at != one_turn_later).map(iso);
    let starts_at = iso(starts_at);
    // One layer per place in the groups, each with whoever stands there. Where a group has
    // nobody at a place, its last person has that layer too: left out, the layer would be a turn
    // shorter, and page somebody of another group while this one is on call.
    let places = groups.iter().map(Vec::len).max().unwrap_or(0);
    if places > 1 {
        schedule_notes.push(note_with(
            NoteCode::RotationLayers,
            [
                ("rotation", NoteValue::from(&name)),
                ("count", NoteValue::from(places)),
            ],
        ));
    }
    let shift_id = as_string(field(shift, "id"));
    let shift_id = if shift_id.is_empty() {
        format!("rotation-{}", index + 1)
    } else {
        shift_id
    };
    let precedence = as_number(field(shift, "level"))
        .filter(|level| *level != 0.0)
        .unwrap_or(0.0)
        .floor();
    let mut rotations = Vec::new();
    for place in 0..places {
        let line: Vec<String> = groups
            .iter()
            .filter_map(|group| group.get(place).or(group.last()).cloned())
            .collect();
        rotations.push(ImportedRotation {
            key: if places > 1 {
                format!("{shift_id}:{}", place + 1)
            } else {
                shift_id.clone()
            },
            name: if places > 1 {
                clean_name(&Value::String(format!("{name} ({})", place + 1)), &name)
            } else {
                name.clone()
            },
            starts_at: starts_at.clone(),
            first_hand_off_at: first_hand_off_at.clone(),
            interval_type: pattern.interval_type.to_string(),
            interval_count: pattern.interval_count,
            restriction: restriction.clone(),
            participant_source_ids: line,
            precedence: Some(precedence),
            notes: if place == 0 {
                notes.clone()
            } else {
                Vec::new()
            },
        });
    }
    rotations
}

/// `Math.max(1, Math.floor(asNumber(interval) || 1))`.
#[allow(clippy::cast_possible_truncation)]
fn whole_interval(interval: Option<f64>) -> i64 {
    interval
        .filter(|value| *value != 0.0)
        .unwrap_or(1.0)
        .floor()
        .clamp(1.0, f64::from(i32::MAX)) as i64
}

/// Adds `code` to `notes` the first time only.
fn note_once(noted: &mut HashSet<NoteCode>, notes: &mut Vec<ToolImportNote>, code: NoteCode) {
    if noted.insert(code) {
        notes.push(note(code));
    }
}

/// The level a paging step adds to (`levelToPage`): the open one, or a new
/// one after a wait, which is the wait of the level before it.
fn level_to_page<'a>(
    levels: &'a mut Vec<ImportedPolicyLevel>,
    wait_since_last_level: &mut f64,
) -> Option<&'a mut ImportedPolicyLevel> {
    if levels.is_empty() || *wait_since_last_level != 0.0 {
        if let Some(last) = levels.last_mut() {
            last.escalate_after_minutes = *wait_since_last_level;
        }
        *wait_since_last_level = 0.0;
        levels.push(ImportedPolicyLevel {
            escalate_after_minutes: DEFAULT_ESCALATE_AFTER_IN_MINUTES,
            person_source_ids: Vec::new(),
            team_source_ids: Vec::new(),
            schedule_source_ids: Vec::new(),
            rotation_keys_by_schedule: BTreeMap::new(),
        });
    }
    levels.last_mut()
}

/// `toLevels`: a chain's steps, in order, as levels (and how many times the
/// chain repeats): the people, teams and schedules steps page between two
/// waits page together, and a wait is the wait of the level before it.
/// Everything that cannot be a level is noted once.
pub fn to_levels(
    steps: &[Value],
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> (Vec<ImportedPolicyLevel>, i64) {
    let mut levels: Vec<ImportedPolicyLevel> = Vec::new();
    let mut noted: HashSet<NoteCode> = HashSet::new();
    let mut wait_before_first_level = 0.0_f64;
    let mut wait_since_last_level = 0.0_f64;
    let mut repeat_times: i64 = 0;
    for step in steps {
        let kind = as_string(field(step, "type")).to_lowercase();
        match kind.as_str() {
            "wait" => {
                let seconds = as_number(field(step, "duration"))
                    .filter(|seconds| *seconds != 0.0)
                    .unwrap_or(60.0);
                let minutes = (seconds / 60.0).ceil().max(1.0);
                if levels.is_empty() {
                    wait_before_first_level += minutes;
                } else {
                    wait_since_last_level += minutes;
                }
            }
            "notify_persons" | "notify_person_next_each_time" => {
                let ids = as_array(field(
                    step,
                    if kind == "notify_persons" {
                        "persons_to_notify"
                    } else {
                        "persons_to_notify_next_each_time"
                    },
                ));
                if kind == "notify_person_next_each_time" {
                    note_once(&mut noted, notes, NoteCode::PolicyRoundRobin);
                }
                let mut found = Vec::new();
                for id in ids {
                    match people.find(&as_string(id), "") {
                        Some(person) => found.push(person),
                        None => note_once(&mut noted, notes, NoteCode::PolicyUnknownTarget),
                    }
                }
                if let Some(level) = level_to_page(&mut levels, &mut wait_since_last_level) {
                    level.person_source_ids.extend(found);
                }
            }
            "notify_on_call_from_schedule" => {
                let schedule_id = as_string(field(step, "notify_on_call_from_schedule"));
                if !schedule_id.is_empty() {
                    if let Some(level) = level_to_page(&mut levels, &mut wait_since_last_level) {
                        level.schedule_source_ids.push(schedule_id);
                    }
                }
            }
            "notify_team_members" => {
                let team_id = as_string(field(step, "team_to_notify"));
                if !team_id.is_empty() {
                    if let Some(level) = level_to_page(&mut levels, &mut wait_since_last_level) {
                        level.team_source_ids.push(team_id);
                    }
                }
            }
            "repeat_escalation" => {
                repeat_times = GRAFANA_MAX_REPEATS;
                // Nothing after a repeat runs.
                break;
            }
            "resolve" => {
                note_once(&mut noted, notes, NoteCode::PolicyResolvesAlert);
                // Nothing after the alert is resolved runs.
                break;
            }
            "notify_user_group" => note_once(&mut noted, notes, NoteCode::PolicyUserGroup),
            "notify_whole_channel" => note_once(&mut noted, notes, NoteCode::PolicyChannelStep),
            "trigger_webhook" => note_once(&mut noted, notes, NoteCode::PolicyWebhookStep),
            "notify_if_time_from_to" | "notify_if_num_alerts_in_window" => {
                note_once(&mut noted, notes, NoteCode::PolicyConditionalStep);
            }
            "declare_incident" => note_once(&mut noted, notes, NoteCode::PolicyDeclaresIncident),
            _ => note_once(&mut noted, notes, NoteCode::PolicyUnknownTarget),
        }
    }
    if repeat_times > 0 {
        // The chain starts again with the wait before its first level.
        wait_since_last_level += wait_before_first_level;
    }
    if wait_since_last_level > 0.0 {
        if let Some(last) = levels.last_mut() {
            last.escalate_after_minutes = wait_since_last_level;
        }
    }
    if wait_before_first_level > 0.0 && !levels.is_empty() {
        notes.push(note_with(
            NoteCode::PolicyFirstStepWaits,
            [("minutes", NoteValue::from(wait_before_first_level))],
        ));
    }
    for level in &mut levels {
        level.person_source_ids = unique_strings(std::mem::take(&mut level.person_source_ids));
        level.team_source_ids = unique_strings(std::mem::take(&mut level.team_source_ids));
        level.schedule_source_ids = unique_strings(std::mem::take(&mut level.schedule_source_ids));
    }
    let repeat_times = if levels.is_empty() { 0 } else { repeat_times };
    levels.truncate(TOOL_IMPORT_MAX_LEVELS_PER_POLICY);
    (levels, repeat_times)
}

/// `toAccountName`: what the history calls the account, the host of a
/// self-hosted install's address. Grafana Cloud's OnCall hosts are shared by
/// many stacks, so they name nobody's.
pub fn to_account_name(api_url: &str) -> Option<String> {
    let url = url::Url::parse(api_url.trim()).ok()?;
    let hostname = url.host_str()?.to_lowercase();
    if hostname.is_empty() || hostname.ends_with(".grafana.net") {
        return None;
    }
    let name = clean_name(&Value::String(hostname), "");
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::adapters::fixture_api::{
        context, json, json_status, json_with_headers, FixtureApi, RecordingPacer,
    };
    use crate::tool_import::adapters::grafana_on_call_fixtures::{
        grafana_error, grafana_on_call_api, grafana_users, page, page_of, ALICE_ID, BOB_ID,
        CALENDAR_SCHEDULE_ID, CAROL_ID, CRITICAL_CHAIN_ID, GRAFANA_API_URL, GRAFANA_HOST,
        GRAFANA_TOKEN, ICAL_SCHEDULE_ID, LOW_CHAIN_ID, PAYMENTS_TEAM_ID, PLATFORM_TEAM_ID,
        WEB_SCHEDULE_ID,
    };
    use crate::tool_import::catalog::ToolImportCredentials;
    use crate::tool_import::schedule_rules::{
        group_rotations_into_schedules, group_schedule_name, layer_columns, parse_time_of_day,
    };
    use crate::tool_import::types::ImportedWeeklyWindow;
    use ou_domain_incidents::schedule_math::{
        LayerConfig, LayerInput, LayerUtil, RotationInterval, SimulationCaps,
    };
    use serde_json::json as value;
    use std::error::Error;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn Error>>;

    /// 2026-10-08T12:00:00Z, the clock of Node's tests.
    const NOW_MS: i64 = 1_791_460_800_000;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|id| (*id).to_string()).collect()
    }

    fn person(id: &str, name: &str) -> ImportedPerson {
        ImportedPerson {
            source_id: id.to_string(),
            name: name.to_string(),
            email: Some(format!("{name}@example.com")),
            is_active: true,
            notes: Vec::new(),
        }
    }

    /// Node's tests' `PEOPLE`.
    fn people() -> Vec<ImportedPerson> {
        vec![
            person(ALICE_ID, "alice"),
            person(BOB_ID, "bob"),
            person(CAROL_ID, "carol"),
        ]
    }

    fn settings(api_url: &str) -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::GrafanaOnCall,
            credentials: ToolImportCredentials {
                api_key: GRAFANA_TOKEN.to_string(),
                api_key_id: None,
                api_url: Some(api_url.to_string()),
            },
            region: String::new(),
        }
    }

    /// Reads `api` at `api_url` (Node's tests' `read(api, apiUrl, sleep)`),
    /// and hands back the clock that kept the read's waits.
    async fn read_at(
        api: &Arc<FixtureApi>,
        api_url: &str,
    ) -> Result<(ToolImportSnapshot, Arc<RecordingPacer>), Box<dyn Error>> {
        let (read_context, pacer) = context(api, NOW_MS);
        let snapshot = read(&settings(api_url), &read_context)
            .await
            .map_err(|error| error.message().to_string())?;
        Ok((snapshot, pacer))
    }

    /// The whole organisation, read at Grafana Cloud's address.
    async fn read_organisation() -> Result<ToolImportSnapshot, Box<dyn Error>> {
        Ok(read_at(&grafana_on_call_api("/oncall"), GRAFANA_API_URL)
            .await?
            .0)
    }

    fn schedule_of<'a>(
        snapshot: &'a ToolImportSnapshot,
        id: &str,
    ) -> Result<&'a ImportedSchedule, String> {
        snapshot
            .schedules
            .iter()
            .find(|schedule| schedule.source_id == id)
            .ok_or_else(|| format!("no schedule {id}"))
    }

    fn policy_of<'a>(
        snapshot: &'a ToolImportSnapshot,
        id: &str,
    ) -> Result<&'a ImportedPolicy, String> {
        snapshot
            .policies
            .iter()
            .find(|policy| policy.source_id == id)
            .ok_or_else(|| format!("no policy {id}"))
    }

    fn rotation_of<'a>(
        schedule: &'a ImportedSchedule,
        name: &str,
    ) -> Result<&'a ImportedRotation, String> {
        schedule
            .rotations
            .iter()
            .find(|rotation| rotation.name == name)
            .ok_or_else(|| format!("no rotation {name}"))
    }

    fn names(rotations: &[ImportedRotation]) -> Vec<String> {
        rotations
            .iter()
            .map(|rotation| rotation.name.clone())
            .collect()
    }

    fn codes(notes: &[ToolImportNote]) -> Vec<NoteCode> {
        notes.iter().map(|item| item.code).collect()
    }

    fn rotation_note(code: NoteCode, rotation: &str) -> ToolImportNote {
        note_with(code, [("rotation", NoteValue::from(rotation))])
    }

    fn dated_note(code: NoteCode, rotation: &str, date: &str) -> ToolImportNote {
        note_with(
            code,
            [
                ("rotation", NoteValue::from(rotation)),
                ("date", NoteValue::from(date)),
            ],
        )
    }

    fn window(
        start_day: &str,
        start_time: &str,
        end_day: &str,
        end_time: &str,
    ) -> ImportedWeeklyWindow {
        ImportedWeeklyWindow {
            start_day: start_day.to_string(),
            start_time: start_time.to_string(),
            end_day: end_day.to_string(),
            end_time: end_time.to_string(),
        }
    }

    fn daily_hours(start_time: &str, end_time: &str) -> ImportedRestriction {
        ImportedRestriction::Daily {
            start_time: start_time.to_string(),
            end_time: end_time.to_string(),
        }
    }

    fn level(
        minutes: f64,
        persons: &[&str],
        teams: &[&str],
        schedules: &[&str],
    ) -> ImportedPolicyLevel {
        ImportedPolicyLevel {
            escalate_after_minutes: minutes,
            person_source_ids: ids(persons),
            team_source_ids: ids(teams),
            schedule_source_ids: ids(schedules),
            rotation_keys_by_schedule: BTreeMap::new(),
        }
    }

    // ---- What a Grafana OnCall organisation becomes.

    #[tokio::test]
    async fn people_keep_their_oncall_id_with_their_username_as_their_name_and_a_lowercase_email(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        assert_eq!(snapshot.source, ToolImportSource::GrafanaOnCall);
        assert_eq!(snapshot.people, people());
        // Grafana Cloud's OnCall host is shared by many stacks: it names nobody's.
        assert_eq!(snapshot.account_name, None);
        Ok(())
    }

    #[tokio::test]
    async fn teams_take_their_members_from_the_teams_each_person_lists() -> TestResult {
        assert_eq!(
            read_organisation().await?.teams,
            vec![
                ImportedTeam {
                    source_id: PLATFORM_TEAM_ID.to_string(),
                    name: "Platform".to_string(),
                    description: None,
                    member_source_ids: ids(&[ALICE_ID, BOB_ID]),
                    notes: Vec::new(),
                },
                ImportedTeam {
                    source_id: PAYMENTS_TEAM_ID.to_string(),
                    name: "Payments".to_string(),
                    description: None,
                    member_source_ids: ids(&[BOB_ID]),
                    notes: Vec::new(),
                },
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_web_schedules_rotations_keep_their_layer_priority_and_one_off_shifts_and_overrides_do_not_come_over(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        let web = schedule_of(&snapshot, WEB_SCHEDULE_ID)?;
        assert_eq!(web.name, "Platform primary");
        assert_eq!(web.timezone, "Europe/Berlin");
        assert!(web.is_enabled);
        assert_eq!(web.owner_team_source_ids, ids(&[PLATFORM_TEAM_ID]));
        assert_eq!(
            names(&web.rotations),
            ids(&[
                "Office hours",
                "Night and weekend",
                "Pair support (1)",
                "Pair support (2)"
            ])
        );
        assert_eq!(
            web.rotations
                .iter()
                .map(|rotation| rotation.precedence)
                .collect::<Vec<_>>(),
            vec![Some(2.0), Some(1.0), Some(0.0), Some(0.0)]
        );
        assert_eq!(
            web.notes,
            vec![
                note_with(
                    NoteCode::RotationLayers,
                    [
                        ("rotation", NoteValue::from("Pair support")),
                        ("count", NoteValue::from(2_usize)),
                    ],
                ),
                rotation_note(NoteCode::RotationOneOff, "Launch day"),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_web_rotations_hours_kept_in_utc_come_over_in_the_schedules_zone_as_they_are_today_with_a_note(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        let office = rotation_of(schedule_of(&snapshot, WEB_SCHEDULE_ID)?, "Office hours")?;
        // 08:00-16:00 UTC is 10:00-18:00 in Berlin in October (UTC+2).
        let weekdays = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"];
        assert_eq!(
            office,
            &ImportedRotation {
                key: "OOFFICE00001".to_string(),
                name: "Office hours".to_string(),
                starts_at: "2026-01-05T08:00:00.000Z".to_string(),
                // At 10:00 in Berlin, as the hours are.
                first_hand_off_at: Some("2026-01-12T09:00:00.000Z".to_string()),
                interval_type: "Week".to_string(),
                interval_count: 1,
                restriction: Some(ImportedRestriction::Weekly {
                    windows: weekdays
                        .iter()
                        .map(|day| window(day, "10:00", day, "18:00"))
                        .collect(),
                }),
                participant_source_ids: ids(&[CAROL_ID, ALICE_ID]),
                precedence: Some(2.0),
                notes: vec![note_with(
                    NoteCode::RotationTimezoneConverted,
                    [
                        ("rotation", NoteValue::from("Office hours")),
                        ("timezone", NoteValue::from("UTC")),
                    ],
                )],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_rotation_edited_in_the_web_ui_starts_from_the_turn_under_way_when_it_was_edited(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        let nights = rotation_of(
            schedule_of(&snapshot, WEB_SCHEDULE_ID)?,
            "Night and weekend",
        )?;
        // Edited on Wednesday March 4: the week that began on Monday March 2.
        assert_eq!(
            nights,
            &ImportedRotation {
                key: "ONIGHTS00002".to_string(),
                name: "Night and weekend".to_string(),
                starts_at: "2026-03-02T08:00:00.000Z".to_string(),
                // 08:00 UTC is 10:00 in Berlin in October.
                first_hand_off_at: Some("2026-03-09T09:00:00.000Z".to_string()),
                interval_type: "Week".to_string(),
                interval_count: 1,
                restriction: None,
                participant_source_ids: ids(&[ALICE_ID, BOB_ID]),
                precedence: Some(1.0),
                notes: vec![note_with(
                    NoteCode::RotationTimezoneConverted,
                    [
                        ("rotation", NoteValue::from("Night and weekend")),
                        ("timezone", NoteValue::from("UTC")),
                    ],
                )],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_group_of_two_on_call_together_becomes_two_layers_one_per_place_in_the_group(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        let web = schedule_of(&snapshot, WEB_SCHEDULE_ID)?;
        assert_eq!(
            rotation_of(web, "Pair support (1)")?,
            &ImportedRotation {
                key: "OPAIR0000003:1".to_string(),
                name: "Pair support (1)".to_string(),
                starts_at: "2026-01-05T00:00:00.000Z".to_string(),
                first_hand_off_at: None,
                interval_type: "Day".to_string(),
                interval_count: 1,
                restriction: None,
                participant_source_ids: ids(&[ALICE_ID]),
                precedence: Some(0.0),
                notes: Vec::new(),
            }
        );
        assert_eq!(
            rotation_of(web, "Pair support (2)")?.participant_source_ids,
            ids(&[BOB_ID])
        );
        Ok(())
    }

    #[tokio::test]
    async fn higher_layers_sit_on_top_of_every_schedule_the_pair_splits_into_so_they_still_override_both(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        let web = schedule_of(&snapshot, WEB_SCHEDULE_ID)?;
        let groups = group_rotations_into_schedules(&web.rotations);
        assert_eq!(
            groups
                .iter()
                .map(Vec::as_slice)
                .map(names)
                .collect::<Vec<_>>(),
            vec![
                ids(&["Office hours", "Night and weekend", "Pair support (1)"]),
                ids(&["Office hours", "Night and weekend", "Pair support (2)"]),
            ]
        );
        let second = groups.get(1).ok_or("a second schedule")?;
        assert_eq!(
            group_schedule_name(&web.name, 1, second, &groups, 100),
            "Platform primary (Pair support (2))"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_calendar_schedules_rotation_keeps_its_zone_starts_from_the_group_it_names_and_its_end_is_noted(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        let calendar = schedule_of(&snapshot, CALENDAR_SCHEDULE_ID)?;
        assert_eq!(calendar.name, "Payments API");
        assert_eq!(calendar.timezone, "America/New_York");
        assert_eq!(calendar.owner_team_source_ids, ids(&[PAYMENTS_TEAM_ID]));
        assert_eq!(
            calendar.rotations,
            vec![ImportedRotation {
                key: "OCALDAILY005".to_string(),
                name: "Payments days".to_string(),
                starts_at: "2026-02-02T14:00:00.000Z".to_string(),
                first_hand_off_at: None,
                interval_type: "Day".to_string(),
                interval_count: 1,
                restriction: Some(daily_hours("09:00", "17:00")),
                participant_source_ids: ids(&[CAROL_ID, BOB_ID]),
                precedence: Some(0.0),
                notes: vec![dated_note(
                    NoteCode::RotationEnds,
                    "Payments days",
                    "2027-03-01T05:00:00.000Z",
                )],
            }]
        );
        assert_eq!(
            calendar.notes,
            vec![dated_note(
                NoteCode::RotationEnded,
                "Old rota",
                "2026-01-01T05:00:00.000Z",
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_schedule_read_from_an_ical_link_comes_over_without_layers_with_a_note() -> TestResult
    {
        let snapshot = read_organisation().await?;
        assert_eq!(
            schedule_of(&snapshot, ICAL_SCHEDULE_ID)?,
            &ImportedSchedule {
                source_id: ICAL_SCHEDULE_ID.to_string(),
                name: "Legacy calendar".to_string(),
                description: None,
                timezone: "UTC".to_string(),
                is_enabled: true,
                owner_team_source_ids: Vec::new(),
                rotations: Vec::new(),
                notes: vec![note(NoteCode::ScheduleFromCalendarLink)],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_chains_steps_between_waits_page_together_a_wait_is_the_levels_and_a_repeat_repeats_five_times(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        assert_eq!(
            policy_of(&snapshot, CRITICAL_CHAIN_ID)?,
            &ImportedPolicy {
                source_id: CRITICAL_CHAIN_ID.to_string(),
                name: "Platform critical".to_string(),
                description: None,
                owner_team_source_ids: ids(&[PLATFORM_TEAM_ID]),
                levels: vec![
                    level(5.0, &[BOB_ID], &[], &[WEB_SCHEDULE_ID]),
                    level(10.0, &[], &[PLATFORM_TEAM_ID], &[]),
                    level(30.0, &[ALICE_ID, CAROL_ID], &[], &[]),
                ],
                repeat_times: 5,
                is_unreadable: None,
                // The channel step after the repeat never runs, so it is not noted.
                notes: vec![
                    note(NoteCode::PolicyWebhookStep),
                    note(NoteCode::PolicyRoundRobin),
                    note(NoteCode::PolicyConditionalStep),
                ],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_chain_that_waits_first_pages_a_slack_user_group_and_resolves_the_alert_says_so_for_each(
    ) -> TestResult {
        let snapshot = read_organisation().await?;
        assert_eq!(
            policy_of(&snapshot, LOW_CHAIN_ID)?,
            &ImportedPolicy {
                source_id: LOW_CHAIN_ID.to_string(),
                name: "Low urgency".to_string(),
                description: None,
                owner_team_source_ids: Vec::new(),
                levels: vec![level(30.0, &[CAROL_ID], &[], &[])],
                repeat_times: 0,
                is_unreadable: None,
                notes: vec![
                    note(NoteCode::PolicyUserGroup),
                    note(NoteCode::PolicyResolvesAlert),
                    note_with(
                        NoteCode::PolicyFirstStepWaits,
                        [("minutes", NoteValue::from(2_i64))],
                    ),
                ],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn grafana_oncall_has_no_services_or_incident_settings_to_bring_over() -> TestResult {
        let snapshot = read_organisation().await?;
        assert!(snapshot.services.is_empty());
        assert!(snapshot.incident_severities.is_empty());
        assert!(snapshot.incident_custom_fields.is_empty());
        assert_eq!(snapshot.notes, Vec::<ToolImportNote>::new());
        Ok(())
    }

    // ---- The requests it makes.

    #[tokio::test]
    async fn every_request_goes_to_the_address_given_under_its_path_with_the_token_as_it_is(
    ) -> TestResult {
        let api = grafana_on_call_api("/oncall");
        read_at(&api, GRAFANA_API_URL).await?;
        let asked: Vec<String> = api
            .urls()
            .iter()
            .map(|url| {
                format!(
                    "{}{}?{}",
                    url.host_str().unwrap_or_default(),
                    url.path(),
                    url.query().unwrap_or_default()
                )
            })
            .collect();
        let lists = [
            "users",
            "teams",
            "schedules",
            "on_call_shifts",
            "escalation_chains",
            "escalation_policies",
        ];
        assert_eq!(
            asked,
            lists
                .iter()
                .map(|list| format!("{GRAFANA_HOST}/oncall/api/v1/{list}/?page=1&perpage=100"))
                .collect::<Vec<_>>()
        );
        for request in api.requests() {
            let authorization = request
                .headers
                .iter()
                .find(|(name, _)| name == "Authorization")
                .map(|(_, given)| given.as_str());
            assert_eq!(authorization, Some(GRAFANA_TOKEN));
            assert!(!request.url.contains(GRAFANA_TOKEN));
        }
        Ok(())
    }

    #[tokio::test]
    async fn pages_are_asked_for_by_number_at_the_address_given_and_a_pages_next_link_is_never_followed(
    ) -> TestResult {
        let users = grafana_users();
        let mut first = page_of("users", users.get(..2).unwrap_or_default().to_vec(), 1, 2);
        if let Some(fields) = first.as_object_mut() {
            fields.insert(
                "next".to_string(),
                value!("https://attacker.example/oncall/api/v1/users/?page=2"),
            );
        }
        let second = page_of("users", users.get(2..).unwrap_or_default().to_vec(), 2, 2);
        let api = grafana_on_call_api("/oncall");
        api.route_with_query("/oncall/api/v1/users/", &[("page", "1")], vec![json(first)])
            .route_with_query(
                "/oncall/api/v1/users/",
                &[("page", "2")],
                vec![json(second)],
            );
        let (snapshot, _) = read_at(&api, GRAFANA_API_URL).await?;
        assert_eq!(snapshot.people.len(), 3);
        let pages: Vec<Option<String>> = api
            .calls_to("/oncall/api/v1/users/")
            .iter()
            .map(|url| FixtureApi::query_of(url, "page"))
            .collect();
        assert_eq!(pages, vec![Some("1".to_string()), Some("2".to_string())]);
        for url in api.urls() {
            assert_eq!(url.host_str(), Some(GRAFANA_HOST));
        }
        Ok(())
    }

    #[tokio::test]
    async fn requests_keep_to_one_a_second_grafana_oncalls_own_limit() -> TestResult {
        let api = grafana_on_call_api("/oncall");
        let (_, pacer) = read_at(&api, GRAFANA_API_URL).await?;
        let requests = api.requests().len();
        assert_eq!(pacer.waits(), vec![1000_u64; requests.saturating_sub(1)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_self_hosted_install_is_read_at_its_own_address_its_path_and_port_kept_and_named_in_the_history(
    ) -> TestResult {
        let api = grafana_on_call_api("");
        let (snapshot, _) = read_at(&api, "http://oncall.acme.internal:8080/").await?;
        assert_eq!(
            snapshot.account_name.as_deref(),
            Some("oncall.acme.internal")
        );
        assert_eq!(
            api.urls().first().map(ToString::to_string).as_deref(),
            Some("http://oncall.acme.internal:8080/api/v1/users/?page=1&perpage=100")
        );
        for url in api.urls() {
            assert_eq!(
                (url.host_str(), url.port()),
                (Some("oncall.acme.internal"), Some(8080))
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_address_pasted_with_the_apis_own_api_v1_on_it_reads_the_same() -> TestResult {
        let api = grafana_on_call_api("/oncall");
        read_at(&api, &format!("{GRAFANA_API_URL}/api/v1/")).await?;
        assert_eq!(
            api.urls()
                .first()
                .map(|url| url.path().to_string())
                .as_deref(),
            Some("/oncall/api/v1/users/")
        );
        Ok(())
    }

    #[tokio::test]
    async fn schedules_from_ical_links_alone_need_no_rotations_read_and_no_chains_need_no_steps_read(
    ) -> TestResult {
        let api = grafana_on_call_api("/oncall");
        api.route(
            "/oncall/api/v1/schedules/",
            vec![json(page(
                "schedules",
                vec![value!({
                    "id": ICAL_SCHEDULE_ID,
                    "name": "Legacy calendar",
                    "type": "ical",
                    "team_id": null,
                })],
            ))],
        )
        .route(
            "/oncall/api/v1/escalation_chains/",
            vec![json(page("escalation_chains", Vec::new()))],
        );
        read_at(&api, GRAFANA_API_URL).await?;
        assert!(api.calls_to("/oncall/api/v1/on_call_shifts/").is_empty());
        assert!(api
            .calls_to("/oncall/api/v1/escalation_policies/")
            .is_empty());
        Ok(())
    }

    // ---- When Grafana OnCall says no.

    #[tokio::test]
    async fn a_token_it_refuses_with_a_401_or_a_403_stops_the_read_at_once_with_what_to_check(
    ) -> TestResult {
        for status in [401_u16, 403] {
            let api = grafana_on_call_api("/oncall");
            api.route(
                "/oncall/api/v1/users/",
                vec![json_status(
                    grafana_error(&format!("Invalid token. {GRAFANA_TOKEN}")),
                    status,
                )],
            );
            let (read_context, _) = context(&api, NOW_MS);
            let error = read(&settings(GRAFANA_API_URL), &read_context)
                .await
                .err()
                .ok_or("expected the read to stop")?;
            assert!(matches!(error, ReadError::Read(_)), "{status}: {error:?}");
            let message = error.message();
            assert!(
                message.contains("Grafana OnCall did not accept the API key."),
                "{message}"
            );
            assert!(message.contains("not a service account token"), "{message}");
            assert!(!message.contains(GRAFANA_TOKEN), "{message}");
            // Never repeated.
            assert_eq!(api.requests().len(), 1, "{status}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_list_the_token_may_not_read_is_a_note_and_the_rest_is_still_read() -> TestResult {
        let api = grafana_on_call_api("/oncall");
        api.route(
            "/oncall/api/v1/escalation_chains/",
            vec![json_status(
                grafana_error("You do not have permission to perform this action."),
                403,
            )],
        );
        let (snapshot, _) = read_at(&api, GRAFANA_API_URL).await?;
        assert!(snapshot.policies.is_empty());
        assert_eq!(
            snapshot.notes,
            vec![note_with(
                NoteCode::CouldNotRead,
                [("kind", NoteValue::from("OnCallPolicy"))],
            )]
        );
        assert_eq!(snapshot.schedules.len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn a_429_waits_as_grafana_oncall_asks_then_reads_on() -> TestResult {
        let api = grafana_on_call_api("/oncall");
        api.route(
            "/oncall/api/v1/teams/",
            vec![
                json_with_headers(
                    grafana_error("Request was throttled."),
                    429,
                    &[("retry-after", "20")],
                ),
                json(page("teams", Vec::new())),
            ],
        );
        let (snapshot, pacer) = read_at(&api, GRAFANA_API_URL).await?;
        assert!(pacer.waits().contains(&20_000), "{:?}", pacer.waits());
        assert!(snapshot.teams.is_empty());
        assert_eq!(snapshot.policies.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn the_snapshot_never_holds_the_token() -> TestResult {
        let snapshot = read_organisation().await?;
        assert!(!serde_json::to_string(&snapshot)?.contains(GRAFANA_TOKEN));
        Ok(())
    }

    // ---- Grafana OnCall's words in OneUptime's.

    #[test]
    fn times_without_a_zone_are_read_in_the_rotations_zone_and_a_time_with_one_is_that_instant() {
        let read_in = |text: &str, timezone: &str| {
            parse_grafana_time(&value!(text), timezone).map(|at| iso_of(&at))
        };
        assert_eq!(
            read_in("2026-01-05T09:00:00", "America/New_York").as_deref(),
            Some("2026-01-05T14:00:00.000Z")
        );
        assert_eq!(
            read_in("2026-07-05T09:00:00", "Europe/Berlin").as_deref(),
            Some("2026-07-05T07:00:00.000Z")
        );
        assert_eq!(
            read_in("2026-01-05T09:00:00Z", "America/New_York").as_deref(),
            Some("2026-01-05T09:00:00.000Z")
        );
        // The other two ways Grafana OnCall writes a time without a zone.
        assert_eq!(
            read_in("2026-01-05T09:00", "America/New_York").as_deref(),
            Some("2026-01-05T14:00:00.000Z")
        );
        assert_eq!(
            read_in("2026-01-05 09:00:00", "America/New_York").as_deref(),
            Some("2026-01-05T14:00:00.000Z")
        );
        assert_eq!(read_in("", "UTC"), None);
        assert_eq!(read_in("not a time", "UTC"), None);
    }

    #[test]
    fn recurrences_oneuptime_can_only_come_close_to_are_not_exact_and_one_group_never_hands_over_to_anyone_else(
    ) -> TestResult {
        let start =
            parse_grafana_time(&value!("2026-01-05T09:00:00"), "UTC").ok_or("a Monday at 09:00")?;
        let daily = Recurrence {
            frequency: "daily".to_string(),
            interval: 1,
            by_day: Vec::new(),
            week_start: "MO".to_string(),
            has_calendar_rules: false,
            start,
            duration_minutes: 480.0,
            group_count: 2,
        };
        let weekdays = ids(&["MO", "TU", "WE", "TH", "FR"]);
        // Every day, 09:00 for 8 hours: exact.
        assert_eq!(
            to_rotation_pattern(&daily),
            RotationPattern {
                interval_type: "Day",
                interval_count: 1,
                restriction: Some(daily_hours("09:00", "17:00")),
                is_turn_exact: true,
                is_restriction_exact: true,
            }
        );
        // Every other day: the hours are only every other day.
        assert!(
            !to_rotation_pattern(&Recurrence {
                interval: 2,
                ..daily.clone()
            })
            .is_restriction_exact
        );
        // Weekdays, handing over each weekday: OneUptime counts every day.
        assert!(
            !to_rotation_pattern(&Recurrence {
                by_day: weekdays.clone(),
                ..daily.clone()
            })
            .is_turn_exact
        );
        assert!(
            to_rotation_pattern(&Recurrence {
                by_day: weekdays,
                group_count: 1,
                ..daily.clone()
            })
            .is_turn_exact
        );
        // A week from Monday 09:00 for five days: one weekly window.
        assert_eq!(
            to_rotation_pattern(&Recurrence {
                frequency: "weekly".to_string(),
                duration_minutes: 5.0 * 24.0 * 60.0,
                ..daily.clone()
            })
            .restriction,
            Some(ImportedRestriction::Weekly {
                windows: vec![window("Monday", "09:00", "Saturday", "09:00")],
            })
        );
        // Hours within an hour, days of the month: not a day's window.
        let hourly = to_rotation_pattern(&Recurrence {
            frequency: "hourly".to_string(),
            interval: 4,
            duration_minutes: 60.0,
            ..daily.clone()
        });
        assert_eq!(
            (
                hourly.interval_type,
                hourly.interval_count,
                hourly.restriction,
                hourly.is_restriction_exact
            ),
            ("Hour", 4, None, false)
        );
        let monthly = to_rotation_pattern(&Recurrence {
            frequency: "monthly".to_string(),
            duration_minutes: 7.0 * 24.0 * 60.0,
            ..daily.clone()
        });
        assert_eq!(
            (monthly.interval_type, monthly.is_restriction_exact),
            ("Month", false)
        );
        assert!(
            !to_rotation_pattern(&Recurrence {
                has_calendar_rules: true,
                ..daily.clone()
            })
            .is_restriction_exact
        );
        // On every day of the week, but each shift an hour longer than a day:
        // as a week ends, two groups are on call for that hour.
        let every_day = Recurrence {
            frequency: "weekly".to_string(),
            by_day: ids(&["MO", "TU", "WE", "TH", "FR", "SA", "SU"]),
            duration_minutes: 24.0 * 60.0,
            ..daily.clone()
        };
        assert!(to_rotation_pattern(&every_day).is_turn_exact);
        assert!(
            !to_rotation_pattern(&Recurrence {
                duration_minutes: 25.0 * 60.0,
                ..every_day
            })
            .is_turn_exact
        );
        // Round the clock is no restriction at all.
        let round_the_clock = to_rotation_pattern(&Recurrence {
            frequency: "weekly".to_string(),
            duration_minutes: 7.0 * 24.0 * 60.0,
            ..daily
        });
        assert_eq!(
            (
                round_the_clock.restriction,
                round_the_clock.is_restriction_exact
            ),
            (None, true)
        );
        Ok(())
    }

    #[test]
    fn the_first_turn_of_an_edited_rotation_is_the_one_under_way_then_however_long_ago_it_started(
    ) -> TestResult {
        let at = |text: &str| {
            parse_grafana_time(&value!(text), "UTC").ok_or_else(|| format!("{text} is no time"))
        };
        let start = at("2016-01-31T09:00:00")?;
        let monthly = Recurrence {
            frequency: "monthly".to_string(),
            interval: 1,
            by_day: Vec::new(),
            week_start: "MO".to_string(),
            has_calendar_rules: false,
            start,
            duration_minutes: 24.0 * 60.0,
            group_count: 2,
        };
        // Monthly from January 31st, ten years on: never a turn too far.
        assert_eq!(
            first_turn(&monthly, at("2026-03-15T00:00:00")?),
            FirstTurn {
                starts_at: at("2026-03-31T09:00:00")?,
                hands_off_at: at("2026-04-30T09:00:00")?,
                turns_before: 122,
            }
        );
        // Under way at the edit: that turn.
        let weekly = Recurrence {
            frequency: "weekly".to_string(),
            start: at("2026-01-05T08:00:00")?,
            duration_minutes: 7.0 * 24.0 * 60.0,
            ..monthly.clone()
        };
        assert_eq!(
            first_turn(&weekly, at("2026-01-07T00:00:00")?),
            FirstTurn {
                starts_at: weekly.start,
                hands_off_at: at("2026-01-12T08:00:00")?,
                turns_before: 0,
            }
        );
        // Not edited: its start.
        let daily = Recurrence {
            frequency: "daily".to_string(),
            duration_minutes: 60.0,
            ..monthly
        };
        assert_eq!(first_turn(&daily, start).starts_at, start);
        // Three days on, the fourth group's turn.
        assert_eq!(
            first_turn(&daily, at("2016-02-03T09:00:00")?),
            FirstTurn {
                starts_at: at("2016-02-03T09:00:00")?,
                hands_off_at: at("2016-02-04T09:00:00")?,
                turns_before: 3,
            }
        );
        Ok(())
    }

    /// The layer of a weekly rotation of alice and bob, 09:00 to 17:00 on
    /// weekdays from Wednesday 7 January 2026 on, with `given` over that, in a
    /// schedule kept in `timezone` and read at `now`.
    fn weekly_rotation(
        given: Value,
        timezone: &str,
        now: i64,
    ) -> Result<ImportedRotation, Box<dyn Error>> {
        let mut shift = value!({
            "id": "OWEEKLY00001",
            "name": "Weekdays",
            "type": "rolling_users",
            "start": "2026-01-07T09:00:00",
            "rotation_start": "2026-01-07T09:00:00",
            "duration": 28800,
            "frequency": "weekly",
            "interval": 1,
            "week_start": "MO",
            "by_day": ["MO", "TU", "WE", "TH", "FR"],
            "rolling_users": [[ALICE_ID], [BOB_ID]],
        });
        if let (Some(fields), Value::Object(given)) = (shift.as_object_mut(), given) {
            fields.extend(given);
        }
        to_rotations(
            &shift,
            0,
            "UTC",
            timezone,
            &PeopleIndex::new(&people()),
            now,
            &mut Vec::new(),
        )
        .into_iter()
        .next()
        .ok_or_else(|| "the shift became no rotation".into())
    }

    /// Who is on call at each of `moments` in the layer `rotation` becomes in
    /// a schedule kept in `timezone`, as OneUptime works it out.
    fn on_call_at(
        rotation: &ImportedRotation,
        timezone: &str,
        moments: &[&str],
    ) -> Result<Vec<String>, Box<dyn Error>> {
        let time_of_day = |text: &str| {
            let minutes = parse_time_of_day(text).unwrap_or_default();
            value!({ "hour": minutes / 60, "minute": minutes % 60 })
        };
        let hours = match &rotation.restriction {
            Some(ImportedRestriction::Weekly { windows }) => value!({
                "restrictionType": "Weekly",
                "weeklyRestrictionTimes": windows
                    .iter()
                    .map(|window| value!({
                        "startDay": window.start_day,
                        "startTime": time_of_day(&window.start_time),
                        "endDay": window.end_day,
                        "endTime": time_of_day(&window.end_time),
                    }))
                    .collect::<Vec<Value>>(),
            }),
            Some(ImportedRestriction::Daily { .. }) => return Err("no example has these".into()),
            None => value!({ "restrictionType": "None" }),
        };
        let read_at = DateTime::from_timestamp_millis(NOW_MS).ok_or("a time")?;
        let columns = layer_columns(rotation, "Layer", 1, timezone, read_at);
        let time_in = |column: &str| -> Result<DateTime<Utc>, Box<dyn Error>> {
            let text = columns.get(column).and_then(Value::as_str);
            Ok(text.ok_or("the layer has no such time")?.parse()?)
        };
        let layer = LayerInput {
            layer_id: rotation.key.clone(),
            priority: 1,
            users: rotation.participant_source_ids.clone(),
            config: LayerConfig {
                start_date_time_of_layer: time_in("startsAt")?,
                hand_off_time: time_in("handOffTime")?,
                rotation: RotationInterval::new(
                    serde_json::from_value(value!(rotation.interval_type))?,
                    u32::try_from(rotation.interval_count)?,
                ),
                restriction_times: serde_json::from_value(hours)?,
                timezone: Some(timezone.to_string()),
            },
            holidays: Vec::new(),
        };
        let mut on_call = Vec::new();
        for moment in moments {
            let from: DateTime<Utc> = moment.parse()?;
            let (events, _, _) = LayerUtil::get_layer_events_with_meta(
                &layer,
                from,
                from + TimeDelta::minutes(1),
                SimulationCaps::default(),
            );
            on_call.push(
                events
                    .first()
                    .map_or_else(|| "nobody".to_string(), |event| event.user_id.clone()),
            );
        }
        Ok(on_call)
    }

    #[test]
    fn a_weekly_rotation_on_chosen_days_hands_over_with_the_week_whatever_day_it_began_on(
    ) -> TestResult {
        // Begun on a Wednesday: the rest of that week is alice's, the next is bob's.
        let days = [
            "2026-01-07T09:00:00Z",
            "2026-01-09T16:00:00Z",
            "2026-01-12T09:00:00Z",
            "2026-01-14T10:00:00Z",
            "2026-01-16T16:00:00Z",
            "2026-01-19T09:00:00Z",
            "2026-01-23T16:00:00Z",
            "2026-01-26T09:00:00Z",
            "2026-01-27T18:00:00Z",
        ];
        let turns = [
            ALICE_ID, ALICE_ID, BOB_ID, BOB_ID, BOB_ID, ALICE_ID, ALICE_ID, BOB_ID, "nobody",
        ];
        for week_start in ["MO", "SU"] {
            let given = value!({ "week_start": week_start });
            let rotation = weekly_rotation(given, "UTC", NOW_MS)?;
            assert_eq!(rotation.starts_at, "2026-01-07T09:00:00.000Z");
            assert_eq!(
                rotation.first_hand_off_at.as_deref(),
                Some("2026-01-12T09:00:00.000Z"),
                "weeks from {week_start}"
            );
            assert_eq!(
                on_call_at(&rotation, "UTC", &days)?,
                ids(&turns),
                "weeks from {week_start}"
            );
            assert!(rotation.notes.is_empty(), "{:?}", rotation.notes);
        }

        // At the weekend it matters which day the week starts on: Saturday and
        // Sunday are one turn, or Sunday and the Saturday after it are.
        let weekend = [
            "2026-01-10T10:00:00Z",
            "2026-01-11T10:00:00Z",
            "2026-01-17T10:00:00Z",
            "2026-01-18T10:00:00Z",
            "2026-01-24T10:00:00Z",
        ];
        for (week_start, turns) in [
            ("MO", [ALICE_ID, ALICE_ID, BOB_ID, BOB_ID, ALICE_ID]),
            ("SU", [ALICE_ID, BOB_ID, BOB_ID, ALICE_ID, ALICE_ID]),
        ] {
            let rotation = weekly_rotation(
                value!({
                    "week_start": week_start,
                    "by_day": ["SA", "SU"],
                    "start": "2026-01-10T09:00:00",
                    "rotation_start": "2026-01-10T09:00:00",
                }),
                "UTC",
                NOW_MS,
            )?;
            assert_eq!(
                on_call_at(&rotation, "UTC", &weekend)?,
                ids(&turns),
                "weeks from {week_start}"
            );
        }

        // One begun on a day that is not chosen waits for the week's first.
        let on_a_saturday = weekly_rotation(
            value!({ "start": "2026-01-10T09:00:00", "rotation_start": "2026-01-10T09:00:00" }),
            "UTC",
            NOW_MS,
        )?;
        assert_eq!(on_a_saturday.starts_at, "2026-01-12T09:00:00.000Z");
        assert_eq!(on_a_saturday.first_hand_off_at, None);
        assert_eq!(
            on_call_at(&on_a_saturday, "UTC", &days[2..6])?,
            ids(&[ALICE_ID, ALICE_ID, ALICE_ID, BOB_ID])
        );
        Ok(())
    }

    #[test]
    fn one_that_turns_every_two_weeks_keeps_grafanas_weeks_and_says_that_it_is_close() -> TestResult
    {
        let rotation = weekly_rotation(value!({ "interval": 2 }), "UTC", NOW_MS)?;
        assert_eq!(
            on_call_at(
                &rotation,
                "UTC",
                &[
                    "2026-01-07T09:00:00Z",
                    "2026-01-09T16:00:00Z",
                    "2026-01-19T09:00:00Z",
                    "2026-01-23T16:00:00Z",
                    "2026-02-02T09:00:00Z",
                    "2026-02-06T16:00:00Z",
                    "2026-02-16T09:00:00Z",
                ],
            )?,
            ids(&[ALICE_ID, ALICE_ID, BOB_ID, BOB_ID, ALICE_ID, ALICE_ID, BOB_ID])
        );
        // In the weeks between, Grafana OnCall has nobody on call.
        assert_eq!(
            rotation.notes,
            vec![rotation_note(NoteCode::RotationApproximated, "Weekdays")]
        );
        Ok(())
    }

    #[test]
    fn a_weekly_rotation_edited_in_the_middle_of_a_week_goes_on_with_whose_turn_it_is() -> TestResult
    {
        // After Wednesday's shift: the rest of the week is still alice's.
        let on_wednesday = weekly_rotation(
            value!({ "rotation_start": "2026-01-07T20:00:00" }),
            "UTC",
            NOW_MS,
        )?;
        assert_eq!(on_wednesday.starts_at, "2026-01-08T09:00:00.000Z");
        // After Friday's, the week's last: alice's turn is over.
        let on_friday = weekly_rotation(
            value!({ "start": "2026-01-09T09:00:00", "rotation_start": "2026-01-09T20:00:00" }),
            "UTC",
            NOW_MS,
        )?;
        assert_eq!(on_friday.starts_at, "2026-01-12T09:00:00.000Z");
        let days = [
            "2026-01-12T09:00:00Z",
            "2026-01-16T16:00:00Z",
            "2026-01-19T09:00:00Z",
            "2026-01-26T09:00:00Z",
        ];
        for rotation in [&on_wednesday, &on_friday] {
            assert_eq!(
                on_call_at(rotation, "UTC", &days)?,
                ids(&[BOB_ID, BOB_ID, ALICE_ID, BOB_ID]),
                "{}",
                rotation.starts_at
            );
        }
        // Ten years after its start, 530 turns were taken: of three, it is carol's.
        let long_ago = weekly_rotation(
            value!({
                "start": "2016-01-04T09:00:00",
                "rotation_start": "2026-03-04T12:00:00",
                "rolling_users": [[ALICE_ID], [BOB_ID], [CAROL_ID]],
            }),
            "UTC",
            NOW_MS,
        )?;
        assert_eq!(
            on_call_at(
                &long_ago,
                "UTC",
                &[
                    "2026-03-04T12:00:00Z",
                    "2026-03-06T10:00:00Z",
                    "2026-03-09T09:00:00Z",
                    "2026-03-16T09:00:00Z",
                ],
            )?,
            ids(&[CAROL_ID, CAROL_ID, ALICE_ID, BOB_ID])
        );
        Ok(())
    }

    #[test]
    fn a_weekly_rotation_without_chosen_days_hands_over_on_the_weekday_it_began_on() -> TestResult {
        let rotation = weekly_rotation(
            value!({ "by_day": null, "duration": 604_800 }),
            "UTC",
            NOW_MS,
        )?;
        assert_eq!(rotation.first_hand_off_at, None);
        assert_eq!(rotation.restriction, None);
        assert_eq!(
            on_call_at(
                &rotation,
                "UTC",
                &[
                    "2026-01-07T09:00:00Z",
                    "2026-01-12T09:00:00Z",
                    "2026-01-14T08:58:00Z",
                    "2026-01-14T09:00:00Z",
                    "2026-01-21T09:00:00Z",
                ],
            )?,
            ids(&[ALICE_ID, ALICE_ID, ALICE_ID, BOB_ID, ALICE_ID])
        );
        Ok(())
    }

    #[test]
    fn a_rotation_kept_in_another_zone_hands_over_at_the_hour_its_shifts_start_today() -> TestResult
    {
        // Made in summer, when 08:00 UTC is 10:00 in Berlin, read in winter, when it is 09:00.
        let winter = parse_grafana_time(&value!("2026-12-07T12:00:00"), "UTC").ok_or("a time")?;
        let rotation = weekly_rotation(
            value!({ "start": "2026-07-08T08:00:00", "rotation_start": "2026-07-08T08:00:00" }),
            "Europe/Berlin",
            winter.timestamp_millis(),
        )?;
        assert_eq!(
            rotation.restriction.as_ref().map(|hours| match hours {
                ImportedRestriction::Weekly { windows } => windows.first().cloned(),
                ImportedRestriction::Daily { .. } => None,
            }),
            Some(Some(window("Monday", "09:00", "Monday", "17:00")))
        );
        assert_eq!(
            on_call_at(
                &rotation,
                "Europe/Berlin",
                &[
                    "2026-12-11T15:58:00Z",
                    "2026-12-14T08:00:00Z",
                    "2026-12-18T15:58:00Z",
                    "2026-12-21T08:00:00Z",
                ],
            )?,
            ids(&[ALICE_ID, BOB_ID, BOB_ID, ALICE_ID])
        );
        assert_eq!(
            codes(&rotation.notes),
            vec![NoteCode::RotationTimezoneConverted]
        );
        Ok(())
    }

    #[test]
    fn a_recurrent_event_pages_the_same_people_every_time_one_layer_each_and_a_group_of_nobody_is_a_gap(
    ) -> TestResult {
        let index = PeopleIndex::new(&people());
        let mut schedule_notes = Vec::new();
        let rotations = to_rotations(
            &value!({
                "id": "OREC",
                "name": "Standup cover",
                "type": "recurrent_event",
                "level": 4,
                "start": "2026-01-05T09:00:00",
                "duration": 3600,
                "frequency": "weekly",
                "interval": 1,
                "by_day": ["MO"],
                "users": [ALICE_ID, BOB_ID],
            }),
            0,
            "UTC",
            "UTC",
            &index,
            NOW_MS,
            &mut schedule_notes,
        );
        assert_eq!(
            rotations
                .iter()
                .map(|rotation| (
                    rotation.name.clone(),
                    rotation.participant_source_ids.clone(),
                    rotation.precedence
                ))
                .collect::<Vec<_>>(),
            vec![
                ("Standup cover (1)".to_string(), ids(&[ALICE_ID]), Some(4.0)),
                ("Standup cover (2)".to_string(), ids(&[BOB_ID]), Some(4.0)),
            ]
        );
        assert_eq!(
            rotations
                .first()
                .and_then(|rotation| rotation.restriction.clone()),
            Some(ImportedRestriction::Weekly {
                windows: vec![window("Monday", "09:00", "Monday", "10:00")],
            })
        );
        assert_eq!(codes(&schedule_notes), vec![NoteCode::RotationLayers]);

        let mut gap_notes = Vec::new();
        let with_gap = to_rotations(
            &value!({
                "id": "OGAP",
                "name": "With a gap",
                "type": "rolling_users",
                "start": "2026-01-05T09:00:00",
                "duration": 604800,
                "frequency": "weekly",
                "interval": 1,
                "rolling_users": [[ALICE_ID], ["UNOBODY0000"], [CAROL_ID]],
            }),
            0,
            "UTC",
            "UTC",
            &index,
            NOW_MS,
            &mut gap_notes,
        );
        let first = with_gap.first().ok_or("a rotation with a gap")?;
        assert_eq!(first.participant_source_ids, ids(&[ALICE_ID, CAROL_ID]));
        assert_eq!(codes(&first.notes), vec![NoteCode::RotationGaps]);

        let mut nobody_notes = Vec::new();
        assert_eq!(
            to_rotations(
                &value!({
                    "id": "ONOBODY",
                    "name": "Nobody here",
                    "type": "rolling_users",
                    "start": "2026-01-05T09:00:00",
                    "duration": 604800,
                    "frequency": "weekly",
                    "rolling_users": [["UNOBODY0000"]],
                }),
                0,
                "UTC",
                "UTC",
                &index,
                NOW_MS,
                &mut nobody_notes,
            ),
            Vec::new()
        );
        assert_eq!(codes(&nobody_notes), vec![NoteCode::RotationNobody]);
        Ok(())
    }

    /// Groups of different sizes: each turn is on call alone, with nobody of another group.
    #[test]
    fn a_group_with_fewer_people_than_another_is_on_call_alone_in_its_turn() -> TestResult {
        let index = PeopleIndex::new(&people());
        let layers = |groups: Value| -> Vec<ImportedRotation> {
            to_rotations(
                &value!({
                    "id": "OPAIR",
                    "name": "Pairs",
                    "type": "rolling_users",
                    "start": "2026-01-05T09:00:00",
                    "duration": 604800,
                    "frequency": "weekly",
                    "interval": 1,
                    "rolling_users": groups,
                }),
                0,
                "UTC",
                "UTC",
                &index,
                NOW_MS,
                &mut Vec::new(),
            )
        };
        let people_of = |layers: &[ImportedRotation]| -> Vec<Vec<String>> {
            let of_each = layers.iter().map(|layer| &layer.participant_source_ids);
            of_each.cloned().collect()
        };

        let first_pair = layers(value!([[ALICE_ID, BOB_ID], [CAROL_ID]]));
        assert_eq!(
            people_of(&first_pair),
            [ids(&[ALICE_ID, CAROL_ID]), ids(&[BOB_ID, CAROL_ID])]
        );
        // A week of alice and bob, and one of carol.
        let weeks = ["2026-10-13T12:00:00Z", "2026-10-20T12:00:00Z"];
        let mut on_call: [Vec<String>; 2] = Default::default();
        for layer in &first_pair {
            for (week, person) in on_call_at(layer, "UTC", &weeks)?.into_iter().enumerate() {
                on_call[week].push(person);
            }
        }
        on_call.sort();
        let mut turns = [ids(&[ALICE_ID, BOB_ID]), ids(&[CAROL_ID, CAROL_ID])];
        turns.sort();
        assert_eq!(on_call, turns);

        // Someone who does not come over leaves a smaller group, too.
        assert_eq!(
            people_of(&layers(value!([
                [CAROL_ID, "UNOBODY0000"],
                [ALICE_ID, BOB_ID]
            ]))),
            [ids(&[CAROL_ID, ALICE_ID]), ids(&[CAROL_ID, BOB_ID])]
        );
        Ok(())
    }

    #[test]
    fn a_chain_that_waits_first_waits_again_each_time_it_repeats() {
        let index = PeopleIndex::new(&people());
        let waits = |after_the_last: Value| -> Vec<f64> {
            let mut steps = vec![
                value!({ "type": "wait", "duration": 300 }),
                value!({ "type": "notify_persons", "persons_to_notify": [ALICE_ID] }),
                value!({ "type": "wait", "duration": 600 }),
                value!({ "type": "notify_persons", "persons_to_notify": [BOB_ID] }),
            ];
            steps.extend(as_array(&after_the_last).iter().cloned());
            let (levels, _) = to_levels(&steps, &index, &mut Vec::new());
            let waits = levels.iter().map(|level| level.escalate_after_minutes);
            waits.collect()
        };
        let wait = value!({ "type": "wait", "duration": 900 });
        let repeat = value!({ "type": "repeat_escalation" });
        assert_eq!(waits(value!([wait, repeat])), [10.0, 20.0]);
        assert_eq!(waits(value!([repeat])), [10.0, 5.0]);
        // One that ends there keeps its own wait.
        assert_eq!(waits(value!([wait])), [10.0, 15.0]);
        assert_eq!(waits(value!([])), [10.0, 30.0]);
    }

    #[test]
    fn steps_nothing_in_oneuptime_can_do_are_noted_and_a_step_of_a_kind_grafana_adds_later_is_not_guessed(
    ) {
        let index = PeopleIndex::new(&people());
        let mut notes = Vec::new();
        let (levels, _) = to_levels(
            &[
                value!({ "type": "notify_persons", "persons_to_notify": ["UNOBODY0000"] }),
                value!({ "type": "declare_incident", "severity": "critical" }),
                value!({ "type": "notify_whole_channel" }),
                value!({ "type": "notify_if_num_alerts_in_window", "num_alerts_in_window": 3 }),
                value!({ "type": "something_new" }),
            ],
            &index,
            &mut notes,
        );
        assert_eq!(levels, vec![level(30.0, &[], &[], &[])]);
        assert_eq!(
            codes(&notes),
            vec![
                NoteCode::PolicyUnknownTarget,
                NoteCode::PolicyDeclaresIncident,
                NoteCode::PolicyChannelStep,
                NoteCode::PolicyConditionalStep,
            ]
        );
        // A chain that pages nobody repeats nothing.
        assert_eq!(
            to_levels(
                &[value!({ "type": "repeat_escalation" })],
                &index,
                &mut Vec::new()
            ),
            (Vec::new(), 0)
        );
    }

    #[test]
    fn the_history_names_a_self_hosted_install_by_its_host_never_grafana_clouds_shared_one() {
        assert_eq!(
            to_account_name("https://oncall.acme.example/").as_deref(),
            Some("oncall.acme.example")
        );
        assert_eq!(to_account_name(GRAFANA_API_URL), None);
        assert_eq!(to_account_name("not an address"), None);
    }

    #[test]
    fn the_fixture_people_are_the_ones_the_api_lists() {
        assert_eq!(grafana_users().len(), people().len());
    }
}
