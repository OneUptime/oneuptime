//! Splunk On-Call, formerly VictorOps (`SplunkOnCallAdapter`): reads, with
//! an API ID and a key from Integrations > API (a Read-only key is enough -
//! an import never writes to Splunk On-Call), through the public API
//! documented at <https://portal.victorops.com/public/api-docs.html>:
//!
//! - `GET /api-public/v2/user`: people;
//! - `GET /api-public/v1/team`: teams;
//! - `GET /api-public/v1/team/{team}/members`: a team's members;
//! - `GET /api-public/v1/teams/{team}/rotations`: a team's rotations' ids;
//! - `GET /api-public/v2/team/{team}/rotations`: a team's rotations, shifts
//!   and who is on call;
//! - `GET /api-public/v1/policies`: escalation policies, with their team;
//! - `GET /api-public/v1/policies/{policy}`: a policy's steps.
//!
//! Auth is two headers, `X-VO-Api-Id: <API ID>` and `X-VO-Api-Key: <key>`,
//! against api.victorops.com. Each endpoint answers at most twice a second,
//! so the read keeps to that pace (the catalog's). A key Splunk On-Call
//! refuses is answered 401 or 403.
//!
//! Splunk On-Call names people by their username, so a person's id here is
//! their username.
//!
//! How Splunk On-Call's ideas map:
//!
//! - A team's rotation is a schedule, owned by the team. Its shifts are its
//!   rotations: each hands over every `duration` days from its start, to its
//!   members in order, and is on call on the days and hours its masks say.
//!   Shifts of a rotation are on call at the same time, so shifts that
//!   overlap become schedules of their own (as every overlapping rotation
//!   does), and every policy that pages the rotation pages all of them.
//! - Who is on call now comes over as it is: the turns are lined up so the
//!   person Splunk On-Call has on call in a shift is on call in the layer.
//! - An escalation policy's steps are levels. A step's timeout is the wait
//!   before it, so it is the previous level's wait; steps with no wait
//!   between them page together.

use super::DEFAULT_ESCALATE_AFTER_IN_MINUTES;
use crate::tool_import::http::{HttpErrorKind, ReadError, ToolImportHttpClient};
use crate::tool_import::schedule_rules::{
    iso, resolve_imported_timezone, restriction_from_day_windows, shift_restriction,
    timezone_difference, DayWindow, MINUTES_PER_DAY,
};
use crate::tool_import::support::{
    as_array, as_number, as_string, cap_records, clean_description, clean_email, clean_name,
    clean_time, create_client, encode_component, field, is_list_not_available, optional_list,
    to_fatal_read_error, unique_strings, PeopleIndex, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedPerson, ImportedPolicy, ImportedPolicyLevel, ImportedRestriction,
    ImportedRotation, ImportedSchedule, ImportedTeam, NoteCode, NoteValue, ToolImportNote,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
    TOOL_IMPORT_MAX_LEVELS_PER_POLICY,
};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

const KEY_ADVICE: &str = "Check that you copied the API ID and the whole API key from Integrations > API in Splunk On-Call.";

/// A day, in milliseconds.
const MS_PER_DAY: i64 = MINUTES_PER_DAY * 60 * 1000;

/// A shift mask's day flags (`MASK_DAYS`), Sunday first.
const MASK_DAYS: [(&str, &str); 7] = [
    ("su", "Sunday"),
    ("m", "Monday"),
    ("t", "Tuesday"),
    ("w", "Wednesday"),
    ("th", "Thursday"),
    ("f", "Friday"),
    ("sa", "Saturday"),
];

/// The masks a shift can carry (`MASK_FIELDS`; the API's own spelling of the
/// third varies).
const MASK_FIELDS: [&str; 4] = ["mask", "mask2", "mask3", "mast3"];

/// A team as read (`TeamRead`): the team, and its rotations' slugs by their
/// group ids.
#[derive(Debug)]
struct TeamRead {
    team: ImportedTeam,
    rotation_slugs_by_group_id: HashMap<String, String>,
}

/// Reads a Splunk On-Call organisation.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::SplunkOnCall, String::new());
    let now = context.now_ms();
    let result: Result<(), ReadError> = async {
        context.reading(Kind::Person).await;
        // The first request checks the key: anything it refuses ends the read.
        snapshot.people = read_people(&mut client, &mut snapshot.notes).await?;
        let people_index = PeopleIndex::new(&snapshot.people);

        context.reading(Kind::Team).await;
        let teams = read_teams(&mut client, &people_index, &mut snapshot.notes).await;
        let teams = optional_list(Kind::Team, &mut snapshot.notes, teams)?;
        snapshot.teams = teams.iter().map(|read| read.team.clone()).collect();

        context.reading(Kind::OnCallSchedule).await;
        let schedules =
            read_schedules(&mut client, &teams, &people_index, &mut snapshot.notes, now).await;
        snapshot.schedules = optional_list(Kind::OnCallSchedule, &mut snapshot.notes, schedules)?;

        context.reading(Kind::OnCallPolicy).await;
        let policies = read_policies(&mut client, &people_index, &mut snapshot.notes).await;
        snapshot.policies = optional_list(Kind::OnCallPolicy, &mut snapshot.notes, policies)?;
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, "Splunk On-Call", KEY_ADVICE))?;
    snapshot.read_at =
        iso(DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now));
    Ok(snapshot)
}

async fn read_people(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPerson>, ReadError> {
    let body = match client.get_json("/api-public/v2/user", &[]).await {
        Ok(body) => body,
        // Splunk On-Call answers a key it does not know with a 403 as well as
        // a 401, and any key may read its people: on the first request either
        // one means the key was refused.
        Err(error)
            if matches!(
                error.kind,
                HttpErrorKind::Unauthorized | HttpErrorKind::Forbidden
            ) =>
        {
            return Err(ReadError::Read(format!(
                "Splunk On-Call did not accept the API ID and API key. {KEY_ADVICE}"
            )));
        }
        Err(error) => return Err(ReadError::Http(error)),
    };
    let mut people = Vec::new();
    for user in flatten(as_array(field(&body, "users"))) {
        let username = as_string(field(user, "username"));
        if username.is_empty() {
            continue;
        }
        let email = clean_email(field(user, "email"));
        let full_name = [
            as_string(field(user, "firstName")),
            as_string(field(user, "lastName")),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<String>>()
        .join(" ");
        people.push(ImportedPerson {
            name: clean_name(
                &Value::String(full_name),
                email.as_deref().unwrap_or(&username),
            ),
            source_id: username,
            email,
            is_active: true,
            notes: Vec::new(),
        });
    }
    Ok(cap_records(Kind::Person, people, notes, false))
}

async fn read_teams(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<TeamRead>, ReadError> {
    let body = client.get_json("/api-public/v1/team", &[]).await?;
    let raw_teams = cap_records(Kind::Team, as_array(&body).to_vec(), notes, false);
    let mut teams = Vec::new();
    for team in &raw_teams {
        let slug = as_string(field(team, "slug"));
        if slug.is_empty() {
            continue;
        }
        let mut members = Vec::new();
        let members_path = format!("/api-public/v1/team/{}/members", encode_component(&slug));
        for member in read_team_list(client, &members_path, "members").await? {
            if let Some(person) = people.find(&as_string(field(&member, "username")), "") {
                members.push(person);
            }
        }
        let mut rotation_slugs_by_group_id = HashMap::new();
        let rotations_path = format!("/api-public/v1/teams/{}/rotations", encode_component(&slug));
        for group in read_team_list(client, &rotations_path, "rotationGroups").await? {
            let group_id = as_string(field(&group, "groupId"));
            let group_slug = as_string(field(&group, "slug"));
            if !group_id.is_empty() && !group_slug.is_empty() {
                rotation_slugs_by_group_id.insert(group_id, group_slug);
            }
        }
        teams.push(TeamRead {
            team: ImportedTeam {
                name: clean_name(field(team, "name"), &slug),
                description: clean_description(field(team, "description")),
                member_source_ids: unique_strings(members),
                source_id: slug,
                notes: Vec::new(),
            },
            rotation_slugs_by_group_id,
        });
    }
    Ok(teams)
}

/// `readTeamList`: a list under a team, or nothing for a team that is gone
/// by now.
async fn read_team_list(
    client: &mut ToolImportHttpClient,
    path: &str,
    field_name: &str,
) -> Result<Vec<Value>, ReadError> {
    match client.get_json(path, &[]).await {
        Ok(body) => Ok(as_array(field(&body, field_name)).to_vec()),
        Err(error) => {
            let error = ReadError::Http(error);
            if is_list_not_available(&error) {
                Ok(Vec::new())
            } else {
                Err(error)
            }
        }
    }
}

async fn read_schedules(
    client: &mut ToolImportHttpClient,
    teams: &[TeamRead],
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
    now: i64,
) -> Result<Vec<ImportedSchedule>, ReadError> {
    let mut schedules = Vec::new();
    for team_read in teams {
        let team_slug = &team_read.team.source_id;
        let path = format!(
            "/api-public/v2/team/{}/rotations",
            encode_component(team_slug)
        );
        for group in read_team_list(client, &path, "rotations").await? {
            let group_id = as_string(field(&group, "groupId"));
            if group_id.is_empty() {
                continue;
            }
            let source_id = team_read
                .rotation_slugs_by_group_id
                .get(&group_id)
                .cloned()
                .unwrap_or_else(|| format!("{team_slug}:{group_id}"));
            schedules.push(to_schedule(&group, source_id, team_slug, people, now));
        }
    }
    Ok(cap_records(Kind::OnCallSchedule, schedules, notes, false))
}

/// `toSchedule`: a rotation as a schedule. Its time zone is its first
/// shift's: a shift kept in another zone has its hours moved into it.
fn to_schedule(
    group: &Value,
    source_id: String,
    team_slug: &str,
    people: &PeopleIndex,
    now: i64,
) -> ImportedSchedule {
    let name = clean_name(field(group, "label"), &source_id);
    let shifts = as_array(field(group, "shifts"));
    let timezone = shifts
        .iter()
        .map(|shift| as_string(field(shift, "timezone")))
        .find(|zone| resolve_imported_timezone(zone).is_some())
        .unwrap_or_else(|| "UTC".to_string());
    let rotations = shifts
        .iter()
        .enumerate()
        .filter_map(|(index, shift)| to_rotation(shift, index, &name, &timezone, people, now))
        .collect();
    ImportedSchedule {
        source_id,
        name,
        description: None,
        timezone,
        is_enabled: true,
        owner_team_source_ids: vec![team_slug.to_string()],
        rotations,
        notes: Vec::new(),
    }
}

/// `toRotation`: one shift as a rotation. Its members take `duration` days
/// each from its start, lined up so whoever Splunk On-Call has on call now
/// is on call in the layer too, on the days and hours its masks say.
fn to_rotation(
    shift: &Value,
    index: usize,
    rotation_name: &str,
    schedule_timezone: &str,
    people: &PeopleIndex,
    now: i64,
) -> Option<ImportedRotation> {
    let name = clean_name(
        field(shift, "label"),
        &format!("{rotation_name} {}", index + 1),
    );
    let starts_at = to_time(field(shift, "start"))?;
    let mut notes = Vec::new();
    #[allow(clippy::cast_possible_truncation)]
    let days = as_number(field(shift, "duration"))
        .filter(|days| *days != 0.0)
        .unwrap_or(7.0)
        .round()
        .max(1.0) as i64;
    let (interval_type, interval_count) = if days % 7 == 0 {
        ("Week", days / 7)
    } else {
        ("Day", days)
    };
    let members: Vec<String> = as_array(field(shift, "shiftMembers"))
        .iter()
        .filter_map(|member| people.find(&as_string(field(member, "username")), ""))
        .collect();
    let shift_timezone = as_string(field(shift, "timezone"));
    // A daily hand-off counts the days the shift is on call, skipping the
    // rest (Monday to Friday hands over from Friday to Monday); a OneUptime
    // layer counts every day. With one member it makes no difference.
    let distinct_members = members.iter().collect::<HashSet<&String>>().len();
    if interval_type == "Day" && distinct_members > 1 && mask_days(shift).len() < 7 {
        notes.push(note_with(
            NoteCode::RotationApproximated,
            [("rotation", NoteValue::from(&name))],
        ));
    }
    let (restriction, is_moved_by_daylight_saving) = in_schedule_timezone(
        to_restriction(shift),
        &shift_timezone,
        schedule_timezone,
        now,
    );
    if is_moved_by_daylight_saving {
        notes.push(note_with(
            NoteCode::RotationTimezoneConverted,
            [
                ("rotation", NoteValue::from(&name)),
                ("timezone", NoteValue::from(&shift_timezone)),
            ],
        ));
    }
    let participant_source_ids = match millis_of(&starts_at) {
        Some(starts_at_ms) => line_up_with_who_is_on_call(
            &members,
            starts_at_ms,
            days.saturating_mul(MS_PER_DAY),
            field(shift, "current"),
            people,
        ),
        None => members,
    };
    let key = as_string(field(shift, "shiftId"));
    Some(ImportedRotation {
        key: if key.is_empty() {
            format!("shift-{}", index + 1)
        } else {
            key
        },
        name,
        starts_at,
        interval_type: interval_type.to_string(),
        interval_count,
        restriction,
        participant_source_ids,
        precedence: None,
        notes,
    })
}

/// A shift's restriction, kept in `shift_timezone`, in the wall-clock time of
/// `schedule_timezone` (moved by the difference between them now), and
/// whether that difference changes over the year - daylight saving moves the
/// hours, which is noted. A restriction already in the schedule's time zone,
/// or in one OneUptime does not know, stays as it is.
fn in_schedule_timezone(
    restriction: Option<ImportedRestriction>,
    shift_timezone: &str,
    schedule_timezone: &str,
    now: i64,
) -> (Option<ImportedRestriction>, bool) {
    let (Some(shift_zone), Some(schedule_zone)) = (
        resolve_imported_timezone(shift_timezone),
        resolve_imported_timezone(schedule_timezone),
    ) else {
        return (restriction, false);
    };
    if restriction.is_none() || shift_zone == schedule_zone {
        return (restriction, false);
    }
    let at = DateTime::from_timestamp_millis(now).unwrap_or_else(Utc::now);
    let (minutes, is_constant) = timezone_difference(&schedule_zone, &shift_zone, at);
    (shift_restriction(restriction, minutes), !is_constant)
}

async fn read_policies(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPolicy>, ReadError> {
    let body = client.get_json("/api-public/v1/policies", &[]).await?;
    let summaries = cap_records(
        Kind::OnCallPolicy,
        as_array(field(&body, "policies")).to_vec(),
        notes,
        false,
    );
    let mut policies = Vec::new();
    for summary in &summaries {
        let listed = field(summary, "policy");
        let slug = as_string(field(listed, "slug"));
        if slug.is_empty() {
            continue;
        }
        let path = format!("/api-public/v1/policies/{}", encode_component(&slug));
        let detail = match client.get_json(&path, &[]).await {
            Ok(detail) => detail,
            Err(error) => {
                let error = ReadError::Http(error);
                // A policy that is gone by now is not brought over.
                if is_list_not_available(&error) {
                    continue;
                }
                return Err(error);
            }
        };
        let team_slug = as_string(field(field(summary, "team"), "slug"));
        let mut policy_notes = Vec::new();
        let levels = to_levels(as_array(field(&detail, "steps")), people, &mut policy_notes);
        let detail_name = field(&detail, "name");
        let name = if is_truthy(detail_name) {
            detail_name
        } else {
            field(listed, "name")
        };
        policies.push(ImportedPolicy {
            name: clean_name(name, &slug),
            description: None,
            owner_team_source_ids: if team_slug.is_empty() {
                Vec::new()
            } else {
                vec![team_slug]
            },
            levels,
            repeat_times: 0,
            is_unreadable: None,
            notes: policy_notes,
            source_id: slug,
        });
    }
    Ok(policies)
}

/// `flatten`: a list of lists, as the user list has been answered, made one
/// list.
fn flatten(values: &[Value]) -> impl Iterator<Item = &Value> {
    values.iter().flat_map(|value| match value {
        Value::Array(inner) => inner.as_slice(),
        other => std::slice::from_ref(other),
    })
}

/// Whether JavaScript counts `value` as true, as `value || other` asks.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `toTime`: a time as an ISO string, from an ISO string or epoch
/// milliseconds.
fn to_time(value: &Value) -> Option<String> {
    let Some(ms) = value.as_f64().filter(|ms| ms.is_finite() && *ms > 0.0) else {
        return clean_time(value);
    };
    #[allow(clippy::cast_possible_truncation)]
    let whole = ms.trunc() as i64;
    DateTime::from_timestamp_millis(whole).map(iso)
}

fn millis_of(time: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|at| at.with_timezone(&Utc).timestamp_millis())
}

/// A mask's day flags, or none when it names no day.
fn day_flags_of(mask: &Value) -> Option<&Map<String, Value>> {
    field(mask, "day")
        .as_object()
        .filter(|flags| !flags.is_empty())
}

/// Whether a mask's day flags put the shift on call on the day `flag` names.
fn is_flagged(flags: &Map<String, Value>, flag: &str) -> bool {
    flags.get(flag).and_then(Value::as_bool) == Some(true)
}

/// `toRestriction`: a shift's masks - each "on these days, during these
/// hours" - as one restriction, or none when they leave no hour out.
pub fn to_restriction(shift: &Value) -> Option<ImportedRestriction> {
    let mut windows: Vec<DayWindow> = Vec::new();
    let mut has_mask = false;
    for mask_field in MASK_FIELDS {
        let mask = field(shift, mask_field);
        let Some(day_flags) = day_flags_of(mask) else {
            continue;
        };
        has_mask = true;
        let times = as_array(field(mask, "time"));
        let ranges: Vec<(i64, i64)> = if times.is_empty() {
            vec![(0, MINUTES_PER_DAY)]
        } else {
            times
                .iter()
                .map(|time| {
                    let start = to_minute_of_day(field(time, "start"));
                    let mut end = to_minute_of_day(field(time, "end"));
                    // An end at or before the start runs into the next day.
                    if end <= start {
                        end += MINUTES_PER_DAY;
                    }
                    (start, end - start)
                })
                .collect()
        };
        for (flag, day) in MASK_DAYS {
            if !is_flagged(day_flags, flag) {
                continue;
            }
            for (start, duration) in &ranges {
                #[allow(clippy::cast_precision_loss)]
                let window = DayWindow {
                    day,
                    start_minute_of_day: *start as f64,
                    duration_minutes: *duration as f64,
                };
                windows.push(window);
            }
        }
    }
    if has_mask {
        restriction_from_day_windows(&windows)
    } else {
        None
    }
}

/// `getMaskDays`: the days a shift's masks put it on call on, each once, in
/// the order the masks name them (every day for a shift with no mask: a
/// 24/7 shift).
pub fn mask_days(shift: &Value) -> Vec<&'static str> {
    let mut days: Vec<&'static str> = Vec::new();
    let mut has_mask = false;
    for mask_field in MASK_FIELDS {
        let Some(day_flags) = day_flags_of(field(shift, mask_field)) else {
            continue;
        };
        has_mask = true;
        for (flag, day) in MASK_DAYS {
            if is_flagged(day_flags, flag) && !days.contains(&day) {
                days.push(day);
            }
        }
    }
    if has_mask {
        days
    } else {
        MASK_DAYS.iter().map(|(_, day)| *day).collect()
    }
}

/// `toMinuteOfDay`: a mask's `{ hour, minute }` as minutes after midnight.
fn to_minute_of_day(time: &Value) -> i64 {
    let hour = whole_number_up_to(field(time, "hour"), 24.0);
    let minute = whole_number_up_to(field(time, "minute"), 59.0);
    (hour * 60 + minute).min(MINUTES_PER_DAY)
}

/// `Math.max(0, Math.min(max, Math.floor(asNumber(value) || 0)))`.
#[allow(clippy::cast_possible_truncation)]
fn whole_number_up_to(value: &Value, max: f64) -> i64 {
    as_number(value).unwrap_or(0.0).floor().clamp(0.0, max) as i64
}

/// `lineUpWithWhoIsOnCall`: the members in the order that puts whoever
/// Splunk On-Call has on call now (the shift's `current` period) on call in
/// a layer that starts at `starts_at_ms` and hands over every `turn_ms`.
/// With nobody on call now, or somebody who is not a member, the order is
/// the shift's own.
pub fn line_up_with_who_is_on_call(
    members: &[String],
    starts_at_ms: i64,
    turn_ms: i64,
    current: &Value,
    people: &PeopleIndex,
) -> Vec<String> {
    let on_call = people.find(&as_string(field(current, "username")), "");
    let current_index =
        on_call.and_then(|person| members.iter().position(|member| *member == person));
    let period_start = to_time(field(current, "start")).and_then(|time| millis_of(&time));
    let period_end = to_time(field(current, "end")).and_then(|time| millis_of(&time));
    let (Some(current_index), Some(period_start)) = (current_index, period_start) else {
        return members.to_vec();
    };
    if members.len() < 2 || turn_ms <= 0 {
        return members.to_vec();
    }
    // The middle of the period is inside one turn, whatever its edges are.
    #[allow(clippy::cast_precision_loss)]
    let at = match period_end {
        Some(period_end) => (period_start as f64 + period_end as f64) / 2.0,
        None => period_start as f64 + 60_000.0,
    };
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let turn = ((at - starts_at_ms as f64) / turn_ms as f64).floor() as i64;
    let count = i64::try_from(members.len()).unwrap_or(i64::MAX);
    let turn_index = turn.rem_euclid(count);
    // Rotate so the member at `turn_index` is the one on call now.
    let shift = (i64::try_from(current_index).unwrap_or_default() - turn_index).rem_euclid(count);
    let mut lined = members.to_vec();
    lined.rotate_left(usize::try_from(shift).unwrap_or_default() % members.len());
    lined
}

/// `toLevels`: a policy's steps as levels. Each step waits `timeout` minutes
/// after the one before it, so that is the previous level's wait; a step
/// with no wait pages together with the one before it.
pub fn to_levels(
    steps: &[Value],
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> Vec<ImportedPolicyLevel> {
    let mut levels: Vec<ImportedPolicyLevel> = Vec::new();
    let mut noted: HashSet<NoteCode> = HashSet::new();
    let mut add_note = |code: NoteCode, notes: &mut Vec<ToolImportNote>| {
        if noted.insert(code) {
            notes.push(note(code));
        }
    };
    for (index, step) in steps.iter().enumerate() {
        let timeout = as_number(field(step, "timeout"))
            .unwrap_or(0.0)
            .ceil()
            .max(0.0);
        if index == 0 && timeout > 0.0 {
            notes.push(note_with(
                NoteCode::PolicyFirstStepWaits,
                [("minutes", NoteValue::from(timeout))],
            ));
        }
        if timeout != 0.0 || levels.is_empty() {
            if let Some(previous) = levels.last_mut() {
                previous.escalate_after_minutes = timeout;
            }
            levels.push(ImportedPolicyLevel {
                escalate_after_minutes: DEFAULT_ESCALATE_AFTER_IN_MINUTES,
                person_source_ids: Vec::new(),
                team_source_ids: Vec::new(),
                schedule_source_ids: Vec::new(),
            });
        }
        let Some(level) = levels.last_mut() else {
            continue;
        };
        for entry in as_array(field(step, "entries")) {
            let kind = as_string(field(entry, "executionType")).to_lowercase();
            match kind.as_str() {
                "rotation_group" | "rotation_group_next" | "rotation_group_previous" => {
                    let slug = as_string(field(field(entry, "rotationGroup"), "slug"));
                    if kind != "rotation_group" {
                        add_note(NoteCode::PolicyNextOnCall, notes);
                    }
                    if !slug.is_empty() {
                        level.schedule_source_ids.push(slug);
                    }
                }
                "user" => {
                    match people.find(&as_string(field(field(entry, "user"), "username")), "") {
                        Some(person) => level.person_source_ids.push(person),
                        None => add_note(NoteCode::PolicyUnknownTarget, notes),
                    }
                }
                "email" => {
                    match people.find("", &as_string(field(field(entry, "email"), "address"))) {
                        Some(person) => level.person_source_ids.push(person),
                        None => add_note(NoteCode::PolicyEmailAddress, notes),
                    }
                }
                "webhook" => add_note(NoteCode::PolicyWebhookStep, notes),
                "policy_routing" => add_note(NoteCode::PolicyRunsAnotherPolicy, notes),
                _ => add_note(NoteCode::PolicyUnknownTarget, notes),
            }
        }
        level.person_source_ids = unique_strings(std::mem::take(&mut level.person_source_ids));
        level.schedule_source_ids = unique_strings(std::mem::take(&mut level.schedule_source_ids));
    }
    levels.truncate(TOOL_IMPORT_MAX_LEVELS_PER_POLICY);
    levels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::adapters::fixture_api::{
        context, json, json_status, json_with_headers, FixtureApi,
    };
    use crate::tool_import::adapters::splunk_on_call_fixtures::{
        platform_rotations, shift, splunk_on_call_api, splunk_users, Shift, PAYMENTS_POLICY_SLUG,
        PAYMENTS_ROTATION_SLUG, PAYMENTS_TEAM_SLUG, PLATFORM_POLICY_SLUG, PLATFORM_TEAM_SLUG,
        PRIMARY_ROTATION_SLUG, SPLUNK_API_ID, SPLUNK_KEY, SUN_ROTATION_SLUG,
    };
    use crate::tool_import::catalog::{ToolImportCredentials, SPLUNK_ON_CALL_HOST};
    use crate::tool_import::http::HttpRequest;
    use crate::tool_import::schedule_rules::group_rotations_into_schedules;
    use crate::tool_import::support::ReadProgress;
    use crate::tool_import::types::ImportedWeeklyWindow;
    use serde_json::json as value;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// When the tests read: 2026-10-08T12:00:00Z.
    const NOW_MS: i64 = 1_791_460_800_000;

    const REFUSED: &str = "Splunk On-Call did not accept the API ID and API key. Check that you copied the API ID and the whole API key from Integrations > API in Splunk On-Call.";

    fn settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::SplunkOnCall,
            credentials: ToolImportCredentials {
                api_key: SPLUNK_KEY.to_string(),
                api_key_id: Some(SPLUNK_API_ID.to_string()),
                api_url: None,
            },
            region: String::new(),
        }
    }

    /// Reads `api` as Node's tests' `read(api)` does.
    async fn read_api(api: &Arc<FixtureApi>) -> Result<ToolImportSnapshot, String> {
        let (read_context, _) = context(api, NOW_MS);
        read(&settings(), &read_context)
            .await
            .map_err(|error| error.message().to_string())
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

    fn codes(notes: &[ToolImportNote]) -> Vec<NoteCode> {
        notes.iter().map(|note| note.code).collect()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn person(source_id: &str, name: &str, email: Option<&str>) -> ImportedPerson {
        ImportedPerson {
            source_id: source_id.to_string(),
            name: name.to_string(),
            email: email.map(ToString::to_string),
            is_active: true,
            notes: Vec::new(),
        }
    }

    /// `PEOPLE`: the people the fixture has an email address for.
    fn people() -> Vec<ImportedPerson> {
        vec![
            person("alice", "Alice Wong", Some("alice@example.com")),
            person("bob", "Bob Marley", Some("bob@example.com")),
            person("carol", "Carol Jones", Some("carol@example.com")),
        ]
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

    fn daily(start_time: &str, end_time: &str) -> ImportedRestriction {
        ImportedRestriction::Daily {
            start_time: start_time.to_string(),
            end_time: end_time.to_string(),
        }
    }

    fn level(minutes: f64, people: &[&str], schedules: &[&str]) -> ImportedPolicyLevel {
        ImportedPolicyLevel {
            escalate_after_minutes: minutes,
            person_source_ids: strings(people),
            team_source_ids: Vec::new(),
            schedule_source_ids: strings(schedules),
        }
    }

    fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
        request
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, header)| header.as_str())
    }

    /// The kinds a read says it reads, in order.
    #[derive(Debug, Default)]
    struct Kinds {
        read: parking_lot::Mutex<Vec<Kind>>,
    }

    #[async_trait::async_trait]
    impl ReadProgress for Kinds {
        async fn reading(&self, kind: Kind) {
            self.read.lock().push(kind);
        }
    }

    // ---- What a Splunk On-Call organisation becomes.

    #[tokio::test]
    async fn people_are_named_by_their_username_with_their_full_name_and_a_lowercase_email(
    ) -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        assert_eq!(snapshot.source, ToolImportSource::SplunkOnCall);
        // Someone without an email address has none, and is named by their username.
        let mut expected = people();
        expected.push(person("dave", "dave", None));
        assert_eq!(snapshot.people, expected);
        Ok(())
    }

    #[tokio::test]
    async fn a_user_list_answered_as_a_list_of_lists_as_the_api_has_been_reads_the_same(
    ) -> TestResult {
        let api = splunk_on_call_api();
        api.route(
            "/api-public/v2/user",
            vec![json(value!({
                "users": [splunk_users()],
                "_selfUrl": "/api-public/v2/user",
            }))],
        );
        assert_eq!(read_api(&api).await?.people.len(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn teams_are_named_by_their_slug_with_their_members() -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        assert_eq!(
            snapshot.teams,
            vec![
                ImportedTeam {
                    source_id: PLATFORM_TEAM_SLUG.to_string(),
                    name: "Platform".to_string(),
                    description: Some("Platform engineers".to_string()),
                    member_source_ids: strings(&["alice", "bob"]),
                    notes: Vec::new(),
                },
                ImportedTeam {
                    source_id: PAYMENTS_TEAM_SLUG.to_string(),
                    name: "Payments".to_string(),
                    description: Some("Payments engineers".to_string()),
                    member_source_ids: strings(&["bob", "carol"]),
                    notes: Vec::new(),
                },
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_teams_rotation_is_a_schedule_owned_by_the_team_named_by_the_rotations_own_id_in_its_first_shifts_time_zone(
    ) -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        let schedules: Vec<(&str, &str, &str, Vec<String>)> = snapshot
            .schedules
            .iter()
            .map(|schedule| {
                (
                    schedule.source_id.as_str(),
                    schedule.name.as_str(),
                    schedule.timezone.as_str(),
                    schedule.owner_team_source_ids.clone(),
                )
            })
            .collect();
        assert_eq!(
            schedules,
            vec![
                (
                    PRIMARY_ROTATION_SLUG,
                    "Primary",
                    "America/Denver",
                    strings(&[PLATFORM_TEAM_SLUG])
                ),
                (
                    SUN_ROTATION_SLUG,
                    "Follow the sun",
                    "America/New_York",
                    strings(&[PLATFORM_TEAM_SLUG])
                ),
                (
                    PAYMENTS_ROTATION_SLUG,
                    "Payments 24/7",
                    "Europe/London",
                    strings(&[PAYMENTS_TEAM_SLUG])
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_weekday_shift_keeps_its_start_weekly_hand_off_and_hours_and_is_lined_up_so_whoever_is_on_call_now_still_is(
    ) -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        let business = rotation_of(
            schedule_of(&snapshot, PRIMARY_ROTATION_SLUG)?,
            "Business hours",
        )?;
        assert_eq!(
            *business,
            ImportedRotation {
                key: "1".to_string(),
                name: "Business hours".to_string(),
                starts_at: "2026-01-05T16:00:00.000Z".to_string(),
                interval_type: "Week".to_string(),
                interval_count: 1,
                restriction: Some(ImportedRestriction::Weekly {
                    windows: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"]
                        .iter()
                        .map(|day| window(day, "09:00", day, "17:00"))
                        .collect(),
                }),
                // Counted from its start, this week is bob's turn - but Splunk
                // On-Call has alice on call (someone set her current), so the
                // order is turned to put her on call now.
                participant_source_ids: strings(&["bob", "alice"]),
                precedence: None,
                notes: Vec::new(),
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn weekday_nights_and_the_weekend_a_mask_and_a_second_mask_are_one_set_of_weekly_windows_and_never_overlap_the_day_shift(
    ) -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        let primary = schedule_of(&snapshot, PRIMARY_ROTATION_SLUG)?;
        let after_hours = rotation_of(primary, "After hours")?;
        assert_eq!(after_hours.starts_at, "2026-01-06T00:00:00.000Z");
        assert_eq!(
            after_hours.participant_source_ids,
            strings(&["carol", "alice"])
        );
        assert_eq!(
            after_hours.restriction,
            Some(ImportedRestriction::Weekly {
                windows: vec![
                    window("Monday", "17:00", "Tuesday", "09:00"),
                    window("Tuesday", "17:00", "Wednesday", "09:00"),
                    window("Wednesday", "17:00", "Thursday", "09:00"),
                    window("Thursday", "17:00", "Friday", "09:00"),
                    window("Friday", "17:00", "Saturday", "09:00"),
                    window("Sunday", "00:00", "Monday", "00:00"),
                    window("Saturday", "00:00", "Sunday", "00:00"),
                ],
            })
        );
        // The day and night shifts take turns, so they stay one schedule.
        assert_eq!(group_rotations_into_schedules(&primary.rotations).len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_shift_kept_in_another_time_zone_has_its_hours_moved_into_the_schedules_with_a_note_when_daylight_saving_moves_them(
    ) -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        let sun = schedule_of(&snapshot, SUN_ROTATION_SLUG)?;
        let americas = rotation_of(sun, "Americas")?;
        let sydney = rotation_of(sun, "Sydney")?;
        assert_eq!(americas.interval_type, "Day");
        assert_eq!(americas.interval_count, 1);
        assert_eq!(americas.restriction, Some(daily("08:00", "20:00")));
        assert_eq!(americas.participant_source_ids, strings(&["alice"]));
        assert!(americas.notes.is_empty());

        // 08:00 to 20:00 in Sydney (UTC+11 in October) is 17:00 to 05:00 in New York (UTC-4).
        assert_eq!(sydney.starts_at, "2026-01-04T21:00:00.000Z");
        assert_eq!(sydney.restriction, Some(daily("17:00", "05:00")));
        assert_eq!(sydney.participant_source_ids, strings(&["bob"]));
        assert_eq!(
            sydney.notes,
            vec![note_with(
                NoteCode::RotationTimezoneConverted,
                [
                    ("rotation", NoteValue::from("Sydney")),
                    ("timezone", NoteValue::from("Australia/Sydney")),
                ],
            )]
        );

        // Their hours meet from 17:00 to 20:00: two schedules.
        assert_eq!(group_rotations_into_schedules(&sun.rotations).len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_round_the_clock_shift_has_no_restriction_a_two_weekly_hand_off_is_two_weeks_and_shifts_on_call_together_split(
    ) -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        let payments = schedule_of(&snapshot, PAYMENTS_ROTATION_SLUG)?;
        assert_eq!(
            payments.rotations,
            vec![
                ImportedRotation {
                    key: "21".to_string(),
                    name: "Everyone".to_string(),
                    starts_at: "2026-03-02T10:00:00.000Z".to_string(),
                    interval_type: "Week".to_string(),
                    interval_count: 2,
                    restriction: None,
                    participant_source_ids: strings(&["bob", "carol"]),
                    precedence: None,
                    notes: Vec::new(),
                },
                ImportedRotation {
                    key: "22".to_string(),
                    name: "Shadow".to_string(),
                    starts_at: "2026-03-02T10:00:00.000Z".to_string(),
                    interval_type: "Week".to_string(),
                    interval_count: 1,
                    restriction: None,
                    participant_source_ids: strings(&["alice"]),
                    precedence: None,
                    notes: Vec::new(),
                },
            ]
        );
        assert_eq!(group_rotations_into_schedules(&payments.rotations).len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_daily_hand_off_on_a_shift_that_skips_days_is_noted_as_splunk_on_call_counts_only_the_days_it_is_on_call(
    ) -> TestResult {
        let weekday_days = shift(Shift {
            shift_id: 7,
            label: "Weekday days",
            duration: 1,
            shifttype: Some("pho"),
            start: "2026-01-05T09:00:00Z",
            timezone: "UTC",
            members: &["alice", "bob"],
            mask: Some(value!({
                "day": { "su": false, "m": true, "t": true, "w": true, "th": true, "f": true, "sa": false },
                "time": [{ "start": { "hour": 9, "minute": 0 }, "end": { "hour": 17, "minute": 0 } }],
            })),
            ..Shift::default()
        });
        let api = splunk_on_call_api();
        api.route(
            &format!("/api-public/v2/team/{PLATFORM_TEAM_SLUG}/rotations"),
            vec![json(value!({
                "rotations": [{ "groupId": 101, "label": "Primary", "shifts": [weekday_days] }],
            }))],
        );
        let snapshot = read_api(&api).await?;
        let rotation = schedule_of(&snapshot, PRIMARY_ROTATION_SLUG)?
            .rotations
            .first()
            .ok_or("a rotation")?;
        assert_eq!(rotation.interval_type, "Day");
        assert_eq!(
            rotation.notes,
            vec![note_with(
                NoteCode::RotationApproximated,
                [("rotation", NoteValue::from("Weekday days"))],
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_policys_steps_are_levels_a_steps_timeout_is_the_wait_before_it_and_a_step_with_none_pages_with_the_one_before(
    ) -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        assert_eq!(
            *policy_of(&snapshot, PLATFORM_POLICY_SLUG)?,
            ImportedPolicy {
                source_id: PLATFORM_POLICY_SLUG.to_string(),
                name: "Platform escalation".to_string(),
                description: None,
                owner_team_source_ids: strings(&[PLATFORM_TEAM_SLUG]),
                levels: vec![
                    level(15.0, &[], &[PRIMARY_ROTATION_SLUG]),
                    // An email address that is one of the people pages them.
                    level(10.0, &["bob", "alice"], &[]),
                    level(30.0, &[], &[PRIMARY_ROTATION_SLUG]),
                ],
                repeat_times: 0,
                is_unreadable: None,
                notes: vec![
                    note(NoteCode::PolicyEmailAddress),
                    note(NoteCode::PolicyWebhookStep),
                    note(NoteCode::PolicyRunsAnotherPolicy),
                    note(NoteCode::PolicyNextOnCall),
                ],
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_policy_whose_first_step_waits_says_so() -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        let policy = policy_of(&snapshot, PAYMENTS_POLICY_SLUG)?;
        assert_eq!(policy.owner_team_source_ids, strings(&[PAYMENTS_TEAM_SLUG]));
        assert_eq!(
            policy.levels,
            vec![level(30.0, &[], &[PAYMENTS_ROTATION_SLUG])]
        );
        assert_eq!(
            policy.notes,
            vec![note_with(
                NoteCode::PolicyFirstStepWaits,
                [("minutes", NoteValue::from(5_i64))],
            )]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_policy_that_is_gone_by_the_time_it_is_read_is_left_out_and_the_rest_is_read(
    ) -> TestResult {
        let api = splunk_on_call_api();
        api.route(
            &format!("/api-public/v1/policies/{PAYMENTS_POLICY_SLUG}"),
            vec![json_status(value!({ "message": "Not found" }), 404)],
        );
        let snapshot = read_api(&api).await?;
        let policies: Vec<&str> = snapshot
            .policies
            .iter()
            .map(|policy| policy.source_id.as_str())
            .collect();
        assert_eq!(policies, vec![PLATFORM_POLICY_SLUG]);
        Ok(())
    }

    #[tokio::test]
    async fn splunk_on_call_has_no_services_or_incident_settings_to_bring_over() -> TestResult {
        let snapshot = read_api(&splunk_on_call_api()).await?;
        assert!(snapshot.services.is_empty());
        assert!(snapshot.incident_severities.is_empty());
        assert!(snapshot.incident_states.is_empty());
        assert!(snapshot.incident_roles.is_empty());
        assert!(snapshot.incident_custom_fields.is_empty());
        assert!(snapshot.notes.is_empty());
        assert_eq!(snapshot.account_name, None);
        assert_eq!(snapshot.read_at, "2026-10-08T12:00:06.000Z");
        Ok(())
    }

    // ---- The requests it makes.

    #[tokio::test]
    async fn every_request_goes_to_api_victorops_com_with_the_api_id_and_key_headers_never_in_the_address(
    ) -> TestResult {
        let api = splunk_on_call_api();
        read_api(&api).await?;
        let requests = api.requests();
        assert_eq!(requests.len(), 11);
        for request in &requests {
            let url = url::Url::parse(&request.url)?;
            assert_eq!(url.host_str(), Some(SPLUNK_ON_CALL_HOST));
            assert_eq!(header(request, "X-VO-Api-Id"), Some(SPLUNK_API_ID));
            assert_eq!(header(request, "X-VO-Api-Key"), Some(SPLUNK_KEY));
            assert_eq!(header(request, "Authorization"), None);
            assert!(!request.url.contains(SPLUNK_KEY));
            assert!(!request.url.contains(SPLUNK_API_ID));
        }
        Ok(())
    }

    #[tokio::test]
    async fn requests_keep_to_two_a_second_the_most_each_endpoint_allows() -> TestResult {
        let api = splunk_on_call_api();
        let (read_context, pacer) = context(&api, NOW_MS);
        read(&settings(), &read_context)
            .await
            .map_err(|error| error.message().to_string())?;
        assert_eq!(
            pacer.waits(),
            vec![600; api.requests().len().saturating_sub(1)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn nothing_but_the_documented_endpoints_is_called() -> TestResult {
        let api = splunk_on_call_api();
        read_api(&api).await?;
        let urls = api.urls();
        let paths: Vec<&str> = urls.iter().map(url::Url::path).collect();
        assert_eq!(
            paths,
            vec![
                "/api-public/v2/user".to_string(),
                "/api-public/v1/team".to_string(),
                format!("/api-public/v1/team/{PLATFORM_TEAM_SLUG}/members"),
                format!("/api-public/v1/teams/{PLATFORM_TEAM_SLUG}/rotations"),
                format!("/api-public/v1/team/{PAYMENTS_TEAM_SLUG}/members"),
                format!("/api-public/v1/teams/{PAYMENTS_TEAM_SLUG}/rotations"),
                format!("/api-public/v2/team/{PLATFORM_TEAM_SLUG}/rotations"),
                format!("/api-public/v2/team/{PAYMENTS_TEAM_SLUG}/rotations"),
                "/api-public/v1/policies".to_string(),
                format!("/api-public/v1/policies/{PLATFORM_POLICY_SLUG}"),
                format!("/api-public/v1/policies/{PAYMENTS_POLICY_SLUG}"),
            ]
        );
        // Nothing is asked of them but the list itself.
        assert!(urls.iter().all(|url| url.query().is_none()), "{urls:?}");
        Ok(())
    }

    #[tokio::test]
    async fn the_read_is_reported_kind_by_kind_in_the_order_it_reads_them() -> TestResult {
        let api = splunk_on_call_api();
        let (read_context, _) = context(&api, NOW_MS);
        let kinds = Arc::new(Kinds::default());
        let read_context = ReadContext {
            progress: Some(Arc::clone(&kinds) as Arc<dyn ReadProgress>),
            ..read_context
        };
        read(&settings(), &read_context)
            .await
            .map_err(|error| error.message().to_string())?;
        assert_eq!(
            *kinds.read.lock(),
            vec![
                Kind::Person,
                Kind::Team,
                Kind::OnCallSchedule,
                Kind::OnCallPolicy
            ]
        );
        Ok(())
    }

    // ---- When Splunk On-Call says no.

    #[tokio::test]
    async fn a_key_it_refuses_with_a_401_or_a_403_stops_the_read_at_once_with_what_to_check_never_repeating_the_key_or_id(
    ) -> TestResult {
        for status in [401, 403] {
            let api = splunk_on_call_api();
            api.route(
                "/api-public/v2/user",
                vec![json_status(
                    value!({ "message": format!("Forbidden for {SPLUNK_API_ID} {SPLUNK_KEY}") }),
                    status,
                )],
            );
            let (read_context, _) = context(&api, NOW_MS);
            let error = read(&settings(), &read_context)
                .await
                .err()
                .ok_or("the read is refused")?;
            assert_eq!(error, ReadError::Read(REFUSED.to_string()), "{status}");
            assert_eq!(api.requests().len(), 1, "{status}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_team_that_is_gone_by_the_time_it_is_read_keeps_no_members_and_the_rest_is_still_read(
    ) -> TestResult {
        let api = splunk_on_call_api();
        api.route(
            &format!("/api-public/v1/team/{PAYMENTS_TEAM_SLUG}/members"),
            vec![json_status(value!({ "message": "Team not found" }), 404)],
        );
        let snapshot = read_api(&api).await?;
        let payments = snapshot.teams.get(1).ok_or("the second team")?;
        assert!(payments.member_source_ids.is_empty());
        assert_eq!(snapshot.schedules.len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn a_list_the_key_may_not_read_is_a_note_and_the_rest_is_still_read() -> TestResult {
        let api = splunk_on_call_api();
        api.route(
            "/api-public/v1/policies",
            vec![json_status(value!({ "message": "Forbidden" }), 403)],
        );
        let snapshot = read_api(&api).await?;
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
    async fn a_429_waits_as_splunk_on_call_asks_then_reads_on() -> TestResult {
        let api = splunk_on_call_api();
        api.route(
            "/api-public/v1/team",
            vec![
                json_with_headers(
                    value!({ "message": "Rate-limit reached" }),
                    429,
                    &[("retry-after", "3")],
                ),
                json(value!([])),
            ],
        );
        let (read_context, pacer) = context(&api, NOW_MS);
        let snapshot = read(&settings(), &read_context)
            .await
            .map_err(|error| error.message().to_string())?;
        assert!(pacer.waits().contains(&3000), "{:?}", pacer.waits());
        assert_eq!(api.calls_to("/api-public/v1/team").len(), 2);
        assert!(snapshot.teams.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn the_snapshot_never_holds_the_key_or_its_id() -> TestResult {
        let serialized = serde_json::to_string(&read_api(&splunk_on_call_api()).await?)?;
        assert!(!serialized.contains(SPLUNK_KEY));
        assert!(!serialized.contains(SPLUNK_API_ID));
        Ok(())
    }

    // ---- Splunk On-Call's words in OneUptime's.

    #[test]
    fn masks_none_is_round_the_clock_an_end_before_the_start_runs_overnight_a_whole_week_is_no_restriction_and_the_third_mask_counts(
    ) {
        let every_day = value!({ "su": true, "m": true, "t": true, "w": true, "th": true, "f": true, "sa": true });
        assert_eq!(to_restriction(&value!({})), None);
        assert_eq!(
            to_restriction(&value!({
                "mask": {
                    "day": every_day,
                    "time": [{ "start": { "hour": 22, "minute": 30 }, "end": { "hour": 6, "minute": 0 } }],
                },
            })),
            Some(daily("22:30", "06:00"))
        );
        assert_eq!(
            to_restriction(&value!({
                "mask": {
                    "day": every_day,
                    "time": [{ "start": { "hour": 0, "minute": 0 }, "end": { "hour": 0, "minute": 0 } }],
                },
            })),
            None
        );
        // Monday 09:00 to Wednesday 17:00: the first day, the middle, the last.
        assert_eq!(
            to_restriction(&value!({
                "mask": {
                    "day": { "m": true },
                    "time": [{ "start": { "hour": 9, "minute": 0 }, "end": { "hour": 0, "minute": 0 } }],
                },
                "mask2": { "day": { "t": true }, "time": [] },
                "mask3": {
                    "day": { "w": true },
                    "time": [{ "start": { "hour": 0, "minute": 0 }, "end": { "hour": 17, "minute": 0 } }],
                },
            })),
            Some(ImportedRestriction::Weekly {
                windows: vec![
                    window("Monday", "09:00", "Tuesday", "00:00"),
                    window("Tuesday", "00:00", "Wednesday", "00:00"),
                    window("Wednesday", "00:00", "Wednesday", "17:00"),
                ],
            })
        );
        assert_eq!(
            mask_days(&value!({ "mast3": { "day": { "sa": true, "su": false } } })),
            vec!["Saturday"]
        );
        assert_eq!(mask_days(&value!({})).len(), 7);
    }

    #[test]
    fn lining_up_with_who_is_on_call_goes_by_the_middle_of_the_current_period_and_nobody_on_call_or_someone_not_in_the_shift_changes_nothing(
    ) -> TestResult {
        let index = PeopleIndex::new(&people());
        let starts_at = millis_of("2026-01-05T00:00:00Z").ok_or("a time")?;
        let members = strings(&["alice", "bob", "carol"]);

        // Day 2 is the third turn: carol's by the list, bob's in Splunk On-Call.
        let lined = line_up_with_who_is_on_call(
            &members,
            starts_at,
            MS_PER_DAY,
            &value!({
                "start": "2026-01-07T00:00:00Z",
                "end": "2026-01-08T00:00:00Z",
                "username": "bob",
            }),
            &index,
        );
        assert_eq!(lined, strings(&["carol", "alice", "bob"]));
        // The third turn's person is bob, and the order around him is kept.
        assert_eq!(lined.get(2).map(String::as_str), Some("bob"));

        for current in [
            value!({}),
            value!({ "start": "2026-01-07T00:00:00Z", "username": "nobody-here" }),
            value!({ "username": "bob" }),
        ] {
            assert_eq!(
                line_up_with_who_is_on_call(&members, starts_at, MS_PER_DAY, &current, &index),
                members,
                "{current}"
            );
        }
        Ok(())
    }

    #[test]
    fn steps_say_what_each_kind_of_entry_pages_and_what_is_left_out() {
        let mut notes = Vec::new();
        let levels = to_levels(
            &[value!({
                "timeout": 0,
                "entries": [
                    { "executionType": "user", "user": { "username": "nobody-here" } },
                    { "executionType": "rotation_group_previous", "rotationGroup": { "slug": "rtg-1" } },
                    { "executionType": "something_new" },
                ],
            })],
            &PeopleIndex::new(&people()),
            &mut notes,
        );
        assert_eq!(levels, vec![level(30.0, &[], &["rtg-1"])]);
        assert_eq!(
            codes(&notes),
            vec![NoteCode::PolicyUnknownTarget, NoteCode::PolicyNextOnCall]
        );
        assert!(to_levels(&[], &PeopleIndex::new(&[]), &mut Vec::new()).is_empty());
    }

    #[test]
    fn the_fixtures_shifts_are_the_ones_the_tests_read() {
        assert_eq!(platform_rotations().len(), 2);
    }
}
