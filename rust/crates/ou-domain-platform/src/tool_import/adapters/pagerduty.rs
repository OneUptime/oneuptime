//! PagerDuty (`PagerDutyAdapter`): reads, with a REST API key, through
//! PagerDuty's REST API v2 - people (with the teams each is on), teams,
//! schedules with their layers, escalation policies with their rules and
//! targets, and services - every list paged through with `limit`, `offset`
//! and `more`.

use crate::tool_import::http::{HttpErrorKind, ReadError, ToolImportHttpClient};
use crate::tool_import::schedule_rules::{
    restriction_from_day_windows, to_turn_interval, DayWindow, ALL_DAYS_OF_WEEK, SECONDS_PER_WEEK,
};
use crate::tool_import::support::{
    as_array, as_number, as_string, cap_records, clean_description, clean_email, clean_name,
    clean_time, create_client, encode_component, field, is_list_not_available, optional_list,
    read_offset_paged, to_fatal_read_error, unique_strings, PeopleIndex, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedPerson, ImportedPolicy, ImportedPolicyLevel, ImportedRestriction,
    ImportedRotation, ImportedSchedule, ImportedService, ImportedTeam, NoteCode, NoteValue,
    ToolImportNote, ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
    TOOL_IMPORT_MAX_LEVELS_PER_POLICY,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

const PAGE_SIZE: usize = 100;
const KEY_ADVICE: &str = "Check that you copied the whole key, that it is a REST API key from Integrations > API Access Keys and not an integration key, and that you picked the region your PagerDuty account is in.";
use super::DEFAULT_ESCALATE_AFTER_IN_MINUTES;

fn iso_day(number: Option<f64>) -> Option<&'static str> {
    let number = number.filter(|n| n.fract() == 0.0)?;
    #[allow(clippy::cast_possible_truncation)]
    match number as i64 {
        1 => Some("Monday"),
        2 => Some("Tuesday"),
        3 => Some("Wednesday"),
        4 => Some("Thursday"),
        5 => Some("Friday"),
        6 => Some("Saturday"),
        7 | 0 => Some("Sunday"),
        _ => None,
    }
}

fn millis_of(iso: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|at| at.with_timezone(&Utc).timestamp_millis())
}

/// Reads a PagerDuty account.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::PagerDuty, String::new());
    let now = context.now_ms();
    let result: Result<(), ReadError> = async {
        context.reading(Kind::Person).await;
        let mut members_by_team: HashMap<String, Vec<String>> = HashMap::new();
        let people_read = read_people(&mut client, &mut snapshot.notes).await;
        let people = match people_read {
            Ok((people, members, account)) => {
                members_by_team = members;
                snapshot.account_name = account;
                Ok(people)
            }
            Err(error) => Err(error),
        };
        snapshot.people = optional_list(Kind::Person, &mut snapshot.notes, people)?;
        let people_index = PeopleIndex::new(&snapshot.people);

        context.reading(Kind::Team).await;
        let teams = read_teams(&mut client, &members_by_team, &mut snapshot.notes).await;
        snapshot.teams = optional_list(Kind::Team, &mut snapshot.notes, teams)?;

        context.reading(Kind::OnCallSchedule).await;
        let schedules = read_schedules(&mut client, &people_index, &mut snapshot.notes, now).await;
        snapshot.schedules = optional_list(Kind::OnCallSchedule, &mut snapshot.notes, schedules)?;
        if has_shift_based_schedules(&mut client).await? {
            snapshot
                .notes
                .push(note(NoteCode::ShiftBasedSchedulesNotRead));
        }

        context.reading(Kind::OnCallPolicy).await;
        let policies = read_policies(&mut client, &people_index, &mut snapshot.notes).await;
        snapshot.policies = optional_list(Kind::OnCallPolicy, &mut snapshot.notes, policies)?;

        context.reading(Kind::Service).await;
        let services = read_services(&mut client, &mut snapshot.notes).await;
        snapshot.services = optional_list(Kind::Service, &mut snapshot.notes, services)?;
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, "PagerDuty", KEY_ADVICE))?;
    let unreadable = snapshot
        .notes
        .iter()
        .filter(|item| item.code == NoteCode::CouldNotRead)
        .count();
    if unreadable >= 5 {
        return Err(ReadError::Read(format!(
            "The API key could not read anything from PagerDuty. {KEY_ADVICE}"
        )));
    }
    snapshot.read_at = crate::tool_import::schedule_rules::iso(
        DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now),
    );
    Ok(snapshot)
}

type PeopleRead = (
    Vec<ImportedPerson>,
    HashMap<String, Vec<String>>,
    Option<String>,
);

async fn read_people(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
) -> Result<PeopleRead, ReadError> {
    let (records, has_more) = read_offset_paged(client, "/users", "users", PAGE_SIZE, &[]).await?;
    let mut people = Vec::new();
    let mut members_by_team: HashMap<String, Vec<String>> = HashMap::new();
    let mut account_name: Option<String> = None;
    for user in &records {
        let source_id = as_string(field(user, "id"));
        if source_id.is_empty() {
            continue;
        }
        let email = clean_email(field(user, "email"));
        people.push(ImportedPerson {
            name: clean_name(field(user, "name"), email.as_deref().unwrap_or(&source_id)),
            source_id: source_id.clone(),
            email,
            is_active: true,
            notes: Vec::new(),
        });
        for team in as_array(field(user, "teams")) {
            let team_id = as_string(field(team, "id"));
            if !team_id.is_empty() {
                members_by_team
                    .entry(team_id)
                    .or_default()
                    .push(source_id.clone());
            }
        }
        if account_name.is_none() {
            account_name = to_account_name(field(user, "html_url"));
        }
    }
    Ok((
        cap_records(Kind::Person, people, notes, has_more),
        members_by_team,
        account_name,
    ))
}

async fn read_teams(
    client: &mut ToolImportHttpClient,
    members_by_team: &HashMap<String, Vec<String>>,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedTeam>, ReadError> {
    let (records, has_more) = read_offset_paged(client, "/teams", "teams", PAGE_SIZE, &[]).await?;
    let mut teams = Vec::new();
    for team in &records {
        let source_id = as_string(field(team, "id"));
        if source_id.is_empty() {
            continue;
        }
        teams.push(ImportedTeam {
            name: clean_name(field(team, "name"), &source_id),
            description: clean_description(field(team, "description")),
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
    let (records, has_more) = read_offset_paged(
        client,
        "/schedules",
        "schedules",
        PAGE_SIZE,
        &[("include[]", "schedule_layers".to_string())],
    )
    .await?;
    let mut schedules = Vec::new();
    for raw in records {
        let mut schedule = raw;
        let source_id = as_string(field(&schedule, "id"));
        if source_id.is_empty() {
            continue;
        }
        if !field(&schedule, "schedule_layers").is_array() {
            match client
                .get_json(&format!("/schedules/{}", encode_component(&source_id)), &[])
                .await
            {
                Ok(body) => {
                    if let (Value::Object(target), Value::Object(detail)) =
                        (&mut schedule, field(&body, "schedule").clone())
                    {
                        for (key, value) in detail {
                            target.insert(key, value);
                        }
                    }
                }
                Err(error) => {
                    let error = ReadError::Http(error);
                    if !is_list_not_available(&error) {
                        return Err(error);
                    }
                }
            }
        }
        let mut schedule_notes = Vec::new();
        let layers = as_array(field(&schedule, "schedule_layers"));
        let mut rotations = Vec::new();
        for (index, layer) in layers.iter().enumerate() {
            if let Some(rotation) =
                to_rotation(layer, index, layers.len(), people, now, &mut schedule_notes)
            {
                rotations.push(rotation);
            }
        }
        let timezone = as_string(field(&schedule, "time_zone"));
        schedules.push(ImportedSchedule {
            name: clean_name(field(&schedule, "name"), &source_id),
            description: clean_description(field(&schedule, "description")),
            timezone: if timezone.is_empty() {
                "UTC".to_string()
            } else {
                timezone
            },
            is_enabled: true,
            owner_team_source_ids: reference_ids(field(&schedule, "teams")),
            rotations,
            notes: schedule_notes,
            source_id,
        });
    }
    Ok(cap_records(
        Kind::OnCallSchedule,
        schedules,
        notes,
        has_more,
    ))
}

/// One PagerDuty schedule layer as a rotation, or none when there is nothing
/// to bring over (it ended, or it has no start). The API lists the highest
/// layer first, so the first layer listed outranks the rest.
fn to_rotation(
    layer: &Value,
    index: usize,
    layer_count: usize,
    people: &PeopleIndex,
    now: i64,
    schedule_notes: &mut Vec<ToolImportNote>,
) -> Option<ImportedRotation> {
    let name = clean_name(
        field(layer, "name"),
        &format!("Layer {}", layer_count - index),
    );
    let start = clean_time(field(layer, "start"));
    let end = clean_time(field(layer, "end"));
    let virtual_start =
        clean_time(field(layer, "rotation_virtual_start")).or_else(|| start.clone())?;
    if let Some(end) = &end {
        if millis_of(end).is_some_and(|at| at <= now) {
            schedule_notes.push(note_with(
                NoteCode::RotationEnded,
                [
                    ("rotation", NoteValue::from(&name)),
                    ("date", NoteValue::from(end)),
                ],
            ));
            return None;
        }
    }
    let mut notes = Vec::new();
    if let Some(end) = &end {
        notes.push(note_with(
            NoteCode::RotationEnds,
            [
                ("rotation", NoteValue::from(&name)),
                ("date", NoteValue::from(end)),
            ],
        ));
    }
    #[allow(clippy::cast_precision_loss)]
    let turn_seconds = as_number(field(layer, "rotation_turn_length_seconds"))
        .filter(|seconds| *seconds != 0.0)
        .unwrap_or(SECONDS_PER_WEEK as f64);
    let turn = to_turn_interval(turn_seconds);
    let participants: Vec<String> = as_array(field(layer, "users"))
        .iter()
        .filter_map(|entry| people.find(&as_string(field(field(entry, "user"), "id")), ""))
        .collect();
    let mut starts_at = virtual_start.clone();
    let mut order = participants.clone();
    let mut is_exact = turn.is_exact;
    if let Some(start) = &start {
        let start_ms = millis_of(start).unwrap_or(i64::MIN);
        if start_ms > now {
            notes.push(note_with(
                NoteCode::RotationNotStarted,
                [
                    ("rotation", NoteValue::from(&name)),
                    ("date", NoteValue::from(start)),
                ],
            ));
            #[allow(clippy::cast_possible_truncation)]
            let turn_ms = (turn_seconds * 1000.0) as i64;
            let elapsed_ms = start_ms - millis_of(&virtual_start).unwrap_or(start_ms);
            if turn_ms > 0 && elapsed_ms > 0 && !participants.is_empty() {
                let turns_before = elapsed_ms / turn_ms;
                let first = usize::try_from(turns_before).unwrap_or(0) % participants.len();
                order = participants[first..]
                    .iter()
                    .chain(participants[..first].iter())
                    .cloned()
                    .collect();
                is_exact = is_exact && elapsed_ms % turn_ms == 0;
            }
            starts_at = start.clone();
        }
    }
    if !is_exact {
        notes.push(note_with(
            NoteCode::RotationApproximated,
            [("rotation", NoteValue::from(&name))],
        ));
    }
    let key = as_string(field(layer, "id"));
    #[allow(clippy::cast_precision_loss)]
    let precedence = (layer_count - index) as f64;
    Some(ImportedRotation {
        key: if key.is_empty() {
            format!("layer-{}", index + 1)
        } else {
            key
        },
        name,
        starts_at,
        first_hand_off_at: None,
        interval_type: turn.interval_type.to_string(),
        interval_count: turn.interval_count,
        restriction: to_restriction(as_array(field(layer, "restrictions"))),
        participant_source_ids: order,
        precedence: Some(precedence),
        notes,
    })
}

/// `hasShiftBasedSchedules`: whether the account has v3 schedules, which this
/// import does not read.
async fn has_shift_based_schedules(client: &mut ToolImportHttpClient) -> Result<bool, ReadError> {
    match client
        .get_json(
            "/v3/schedules",
            &[("limit", "1".to_string()), ("offset", "0".to_string())],
        )
        .await
    {
        Ok(body) => Ok(!as_array(field(&body, "schedules")).is_empty()),
        Err(error) => {
            let kind = error.kind;
            let error = ReadError::Http(error);
            if is_list_not_available(&error) || kind == HttpErrorKind::Rejected {
                Ok(false)
            } else {
                Err(error)
            }
        }
    }
}

async fn read_policies(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPolicy>, ReadError> {
    let (records, has_more) = read_offset_paged(
        client,
        "/escalation_policies",
        "escalation_policies",
        PAGE_SIZE,
        &[],
    )
    .await?;
    let mut policies = Vec::new();
    for policy in &records {
        let source_id = as_string(field(policy, "id"));
        if source_id.is_empty() {
            continue;
        }
        let mut policy_notes: Vec<ToolImportNote> = Vec::new();
        let mut noted: HashSet<NoteCode> = HashSet::new();
        let mut add_note = |code: NoteCode, notes: &mut Vec<ToolImportNote>| {
            if noted.insert(code) {
                notes.push(note(code));
            }
        };
        let mut levels = Vec::new();
        for rule in as_array(field(policy, "escalation_rules")) {
            let delay = as_number(field(rule, "escalation_delay_in_minutes"));
            let strategy_field = field(rule, "escalation_rule_assignment_strategy");
            let mut strategy = as_string(strategy_field);
            if strategy.is_empty() {
                strategy = as_string(field(strategy_field, "type"));
            }
            if strategy.to_lowercase() == "round_robin" {
                add_note(NoteCode::PolicyRoundRobin, &mut policy_notes);
            }
            let mut level = ImportedPolicyLevel {
                escalate_after_minutes: match delay {
                    Some(delay) if delay > 0.0 => delay.ceil(),
                    _ => DEFAULT_ESCALATE_AFTER_IN_MINUTES,
                },
                person_source_ids: Vec::new(),
                team_source_ids: Vec::new(),
                schedule_source_ids: Vec::new(),
                rotation_keys_by_schedule: BTreeMap::new(),
            };
            for target in as_array(field(rule, "targets")) {
                let kind =
                    as_string(field(target, "type"))
                        .to_lowercase()
                        .replacen("_reference", "", 1);
                let id = as_string(field(target, "id"));
                match kind.as_str() {
                    "user" => match people.find(&id, "") {
                        Some(person) => level.person_source_ids.push(person),
                        None => add_note(NoteCode::PolicyUnknownTarget, &mut policy_notes),
                    },
                    "schedule" => {
                        if !id.is_empty() {
                            level.schedule_source_ids.push(id);
                        }
                    }
                    "schedule_v3" => add_note(NoteCode::PolicyScheduleNotRead, &mut policy_notes),
                    _ => add_note(NoteCode::PolicyUnknownTarget, &mut policy_notes),
                }
            }
            level.person_source_ids = unique_strings(level.person_source_ids);
            level.schedule_source_ids = unique_strings(level.schedule_source_ids);
            levels.push(level);
        }
        levels.truncate(TOOL_IMPORT_MAX_LEVELS_PER_POLICY);
        #[allow(clippy::cast_possible_truncation)]
        let repeat_times = as_number(field(policy, "num_loops"))
            .unwrap_or(0.0)
            .floor()
            .max(0.0) as i64;
        policies.push(ImportedPolicy {
            name: clean_name(field(policy, "name"), &source_id),
            description: clean_description(field(policy, "description")),
            owner_team_source_ids: reference_ids(field(policy, "teams")),
            levels,
            repeat_times,
            is_unreadable: None,
            notes: policy_notes,
            source_id,
        });
    }
    Ok(cap_records(Kind::OnCallPolicy, policies, notes, has_more))
}

async fn read_services(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedService>, ReadError> {
    let (records, has_more) =
        read_offset_paged(client, "/services", "services", PAGE_SIZE, &[]).await?;
    let mut services = Vec::new();
    for service in &records {
        let source_id = as_string(field(service, "id"));
        if source_id.is_empty() {
            continue;
        }
        let is_enabled = as_string(field(service, "status")).to_lowercase() != "disabled";
        services.push(ImportedService {
            name: clean_name(field(service, "name"), &source_id),
            description: clean_description(field(service, "description")),
            owner_team_source_ids: reference_ids(field(service, "teams")),
            is_enabled: Some(is_enabled),
            notes: if is_enabled {
                Vec::new()
            } else {
                vec![note(NoteCode::TurnedOffInSource)]
            },
            source_id,
        });
    }
    Ok(cap_records(Kind::Service, services, notes, has_more))
}

/// `toRestriction`: a layer's restrictions (a time of day every day, or a
/// time of week from a day for so many seconds) as one restriction.
pub fn to_restriction(restrictions: &[Value]) -> Option<ImportedRestriction> {
    let mut windows = Vec::new();
    for restriction in restrictions {
        let kind = as_string(field(restriction, "type")).to_lowercase();
        let start = crate::tool_import::schedule_rules::parse_time_of_day(&as_string(field(
            restriction,
            "start_time_of_day",
        )));
        let duration_seconds = as_number(field(restriction, "duration_seconds"));
        let (Some(start), Some(duration_seconds)) = (start, duration_seconds) else {
            continue;
        };
        if duration_seconds <= 0.0 {
            continue;
        }
        let duration_minutes = duration_seconds / 60.0;
        #[allow(clippy::cast_precision_loss)]
        let start = start as f64;
        if kind == "daily_restriction" {
            for day in ALL_DAYS_OF_WEEK {
                windows.push(DayWindow {
                    day,
                    start_minute_of_day: start,
                    duration_minutes,
                });
            }
            continue;
        }
        if kind == "weekly_restriction" {
            if let Some(day) = iso_day(as_number(field(restriction, "start_day_of_week"))) {
                windows.push(DayWindow {
                    day,
                    start_minute_of_day: start,
                    duration_minutes,
                });
            }
        }
    }
    restriction_from_day_windows(&windows)
}

fn reference_ids(value: &Value) -> Vec<String> {
    unique_strings(
        as_array(value)
            .iter()
            .map(|reference| as_string(field(reference, "id"))),
    )
}

/// `toAccountName`: the account's subdomain, from a PagerDuty web address.
pub fn to_account_name(html_url: &Value) -> Option<String> {
    let text = as_string(html_url);
    let url = url::Url::parse(&text).ok()?;
    let hostname = url.host_str()?.to_lowercase();
    if !hostname.ends_with(".pagerduty.com") {
        return None;
    }
    let subdomain = hostname.split('.').next().unwrap_or_default();
    if subdomain.is_empty() || subdomain == "api" || subdomain == "app" {
        return None;
    }
    let name = clean_name(&Value::String(subdomain.to_string()), "");
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::adapters::fixture_api::{
        context, json as ok_json, json_status, FixtureApi,
    };
    use crate::tool_import::catalog::ToolImportCredentials;
    use serde_json::json;

    fn pd_settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::PagerDuty,
            credentials: ToolImportCredentials {
                api_key: "pd-secret-key".into(),
                ..ToolImportCredentials::default()
            },
            region: "US".into(),
        }
    }

    #[test]
    fn weekday_restrictions_become_weekly_windows() {
        let restriction = to_restriction(&[
            json!({
                "type": "weekly_restriction",
                "start_time_of_day": "09:00:00",
                "duration_seconds": 8 * 3600,
                "start_day_of_week": 1,
            }),
            json!({
                "type": "weekly_restriction",
                "start_time_of_day": "09:00:00",
                "duration_seconds": 0,
                "start_day_of_week": 2,
            }),
        ]);
        assert_eq!(
            restriction,
            Some(ImportedRestriction::Weekly {
                windows: vec![crate::tool_import::types::ImportedWeeklyWindow {
                    start_day: "Monday".into(),
                    start_time: "09:00".into(),
                    end_day: "Monday".into(),
                    end_time: "17:00".into(),
                }]
            })
        );
        assert!(matches!(
            to_restriction(&[json!({
                "type": "daily_restriction",
                "start_time_of_day": "08:00:00",
                "duration_seconds": 4 * 3600,
            })]),
            Some(ImportedRestriction::Daily { .. })
        ));
        for (n, expected) in [
            (0.0, Some("Sunday")),
            (1.0, Some("Monday")),
            (2.0, Some("Tuesday")),
            (3.0, Some("Wednesday")),
            (4.0, Some("Thursday")),
            (5.0, Some("Friday")),
            (6.0, Some("Saturday")),
            (7.0, Some("Sunday")),
            (8.0, None),
            (1.5, None),
        ] {
            assert_eq!(iso_day(Some(n)), expected);
        }
        assert_eq!(
            to_account_name(&json!("https://acme.eu.pagerduty.com/users/P1")),
            Some("acme".into())
        );
        assert_eq!(to_account_name(&json!("https://api.pagerduty.com/x")), None);
        assert_eq!(to_account_name(&json!("https://app.pagerduty.com/x")), None);
        assert_eq!(to_account_name(&json!("https://acme.example.com/x")), None);
        assert_eq!(to_account_name(&json!("not-a-url")), None);
    }

    #[tokio::test]
    async fn read_parses_full_pagerduty_account_layers_v3_warning_and_policies(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now_ms = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")?.timestamp_millis();
        let api = FixtureApi::new();
        api.route(
            "/users",
            vec![ok_json(json!({
                "users": [
                    { "id": "", "name": "Skip" },
                    {
                        "id": "P1",
                        "name": "Alice",
                        "email": "alice@acme.test",
                        "html_url": "https://acme.pagerduty.com/users/P1",
                        "teams": [{ "id": "T1" }]
                    },
                    {
                        "id": "P2",
                        "name": "Bob",
                        "email": "bob@acme.test",
                        "teams": [{ "id": "T1" }, { "id": "" }]
                    }
                ],
                "more": false
            }))],
        )
        .route(
            "/teams",
            vec![ok_json(json!({
                "teams": [
                    { "id": "", "name": "Skip" },
                    { "id": "T1", "name": "SRE", "description": "Reliability" }
                ],
                "more": false
            }))],
        )
        .route(
            "/schedules",
            vec![ok_json(json!({
                "schedules": [
                    { "id": "", "name": "Skip" },
                    {
                        "id": "S1",
                        "name": "Primary On-Call",
                        "description": "24x7",
                        "time_zone": "America/Chicago",
                        "teams": [{ "id": "T1" }],
                        "schedule_layers": [
                            {
                                "id": "L-ended",
                                "name": "Ended Layer",
                                "start": "2025-01-01T00:00:00Z",
                                "end": "2026-01-01T00:00:00Z",
                                "rotation_virtual_start": "2025-01-01T00:00:00Z",
                                "rotation_turn_length_seconds": 86400,
                                "users": [{ "user": { "id": "P1" } }]
                            },
                            {
                                "id": "L-future",
                                "name": "Future Layer",
                                "start": "2026-06-05T12:00:00Z",
                                "end": "2027-01-01T00:00:00Z",
                                "rotation_virtual_start": "2026-06-01T00:00:00Z",
                                "rotation_turn_length_seconds": 86400,
                                "users": [
                                    { "user": { "id": "P1" } },
                                    { "user": { "id": "P2" } }
                                ],
                                "restrictions": [{
                                    "type": "daily_restriction",
                                    "start_time_of_day": "09:00:00",
                                    "duration_seconds": 3600 * 8
                                }]
                            },
                            {
                                "id": "",
                                "name": "",
                                "start": "2026-01-01T00:00:00Z",
                                "rotation_turn_length_seconds": 0,
                                "users": [{ "user": { "id": "P2" } }]
                            }
                        ]
                    },
                    {
                        "id": "S2",
                        "name": "DetailFetched",
                        "time_zone": ""
                    },
                    {
                        "id": "S3",
                        "name": "MissingDetail"
                    }
                ],
                "more": false
            }))],
        )
        .route(
            "/schedules/S2",
            vec![ok_json(json!({
                "schedule": {
                    "schedule_layers": [{
                        "id": "L2",
                        "name": "Fetched Layer",
                        "start": "2026-01-01T00:00:00Z",
                        "rotation_turn_length_seconds": 7 * 86400,
                        "users": [{ "user": { "id": "P1" } }]
                    }]
                }
            }))],
        )
        .route("/schedules/S3", vec![json_status(json!({}), 404)])
        .route(
            "/v3/schedules",
            vec![ok_json(json!({ "schedules": [{ "id": "V3-1" }] }))],
        )
        .route(
            "/escalation_policies",
            vec![ok_json(json!({
                "escalation_policies": [
                    { "id": "", "name": "Skip" },
                    {
                        "id": "EP1",
                        "name": "Core Esc",
                        "description": "Pages SRE",
                        "teams": [{ "id": "T1" }],
                        "num_loops": 3,
                        "escalation_rules": [
                            {
                                "escalation_delay_in_minutes": 15,
                                "escalation_rule_assignment_strategy": { "type": "round_robin" },
                                "targets": [
                                    { "type": "user_reference", "id": "P1" },
                                    { "type": "user_reference", "id": "GHOST" },
                                    { "type": "schedule_reference", "id": "S1" },
                                    { "type": "schedule_v3_reference", "id": "V3-1" },
                                    { "type": "unknown_reference", "id": "X" }
                                ]
                            },
                            {
                                "escalation_delay_in_minutes": 0,
                                "escalation_rule_assignment_strategy": "round_robin",
                                "targets": [{ "type": "user_reference", "id": "P2" }]
                            }
                        ]
                    }
                ],
                "more": false
            }))],
        )
        .route(
            "/services",
            vec![ok_json(json!({
                "services": [
                    { "id": "", "name": "Skip" },
                    { "id": "SVC1", "name": "API", "status": "active", "teams": [{ "id": "T1" }] },
                    { "id": "SVC2", "name": "Legacy", "status": "disabled", "description": "Paused" }
                ],
                "more": false
            }))],
        );

        let (ctx, _) = context(&api, now_ms);
        let snap = read(&pd_settings(), &ctx)
            .await
            .map_err(|e| e.message().to_string())?;
        assert_eq!(snap.account_name.as_deref(), Some("acme"));
        assert_eq!(snap.people.len(), 2);
        assert_eq!(snap.teams.len(), 1);
        assert_eq!(snap.teams[0].member_source_ids, vec!["P1", "P2"]);
        assert_eq!(snap.schedules.len(), 3);
        assert_eq!(snap.schedules[0].rotations.len(), 2);
        assert!(snap.schedules[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationEnded));
        assert!(snap.schedules[0].rotations[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationNotStarted));
        assert!(snap.schedules[0].rotations[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationEnds));
        assert!(snap.schedules[0].rotations[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationApproximated));
        assert_eq!(snap.schedules[1].timezone, "UTC");
        assert_eq!(snap.schedules[1].rotations.len(), 1);
        assert!(snap
            .notes
            .iter()
            .any(|n| n.code == NoteCode::ShiftBasedSchedulesNotRead));
        assert_eq!(snap.policies.len(), 1);
        assert_eq!(snap.policies[0].repeat_times, 3);
        assert_eq!(snap.policies[0].levels.len(), 2);
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyRoundRobin));
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyUnknownTarget));
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyScheduleNotRead));
        assert_eq!(snap.services.len(), 2);
        assert_eq!(snap.services[0].is_enabled, Some(true));
        assert_eq!(snap.services[1].is_enabled, Some(false));
        assert!(snap.services[1]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::TurnedOffInSource));
        Ok(())
    }

    #[tokio::test]
    async fn read_fails_when_all_five_endpoints_are_forbidden_and_ignores_404_v3_schedules(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now_ms = 1_700_000_000_000;
        let api = FixtureApi::new();
        for path in [
            "/users",
            "/teams",
            "/schedules",
            "/v3/schedules",
            "/escalation_policies",
            "/services",
        ] {
            api.route(path, vec![json_status(json!({}), 403)]);
        }
        let (ctx, _) = context(&api, now_ms);
        let err = read(&pd_settings(), &ctx)
            .await
            .err()
            .ok_or("expected all-403 error")?;
        assert!(
            err.message()
                .contains("could not read anything from PagerDuty"),
            "{}",
            err.message()
        );
        Ok(())
    }
}
