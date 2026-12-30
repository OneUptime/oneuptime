//! Opsgenie (`OpsGenieAdapter`): reads, with a key from API key management,
//! the account's name, people (paged by offset), teams (and each team's
//! members when the list leaves them out), schedules with their rotations,
//! escalations, and services (paged by offset).

use super::DEFAULT_ESCALATE_AFTER_IN_MINUTES;
use crate::tool_import::http::{HttpErrorKind, ReadError, ToolImportHttpClient};
use crate::tool_import::schedule_rules::{to_day_of_week, to_event_interval, to_time_of_day};
use crate::tool_import::support::{
    as_array, as_boolean, as_number, as_string, cap_records, clean_description, clean_name,
    clean_time, create_client, encode_component, field, optional_list, to_fatal_read_error,
    unique_strings, PeopleIndex, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedPerson, ImportedPolicy, ImportedPolicyLevel, ImportedRestriction,
    ImportedRotation, ImportedSchedule, ImportedService, ImportedTeam, ImportedWeeklyWindow,
    NoteCode, NoteValue, ToolImportNote, ToolImportResourceKind as Kind, ToolImportSnapshot,
    ToolImportSource, TOOL_IMPORT_MAX_LEVELS_PER_POLICY, TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

const PAGE_SIZE: usize = 100;
const KEY_ADVICE: &str = "Check that you copied the whole key, that it is a key from API key management with Read and Configuration access, and that you picked the region your Opsgenie account is in.";

fn not_there(error: &crate::tool_import::http::HttpError) -> bool {
    matches!(
        error.kind,
        HttpErrorKind::NotFound | HttpErrorKind::Forbidden
    )
}

/// Reads an Opsgenie account.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::OpsGenie, String::new());
    let now = context.now_ms();
    let result: Result<(), ReadError> = async {
        snapshot.account_name = read_account_name(&mut client).await?;
        context.reading(Kind::Person).await;
        let people = read_people(&mut client, &mut snapshot.notes).await;
        snapshot.people = optional_list(Kind::Person, &mut snapshot.notes, people)?;
        let people_index = PeopleIndex::new(&snapshot.people);

        context.reading(Kind::Team).await;
        let teams = read_teams(&mut client, &people_index, &mut snapshot.notes).await;
        snapshot.teams = optional_list(Kind::Team, &mut snapshot.notes, teams)?;

        context.reading(Kind::OnCallSchedule).await;
        let schedules = read_schedules(&mut client, &people_index, &mut snapshot.notes, now).await;
        snapshot.schedules = optional_list(Kind::OnCallSchedule, &mut snapshot.notes, schedules)?;

        context.reading(Kind::OnCallPolicy).await;
        let policies = read_policies(
            &mut client,
            &people_index,
            &snapshot.schedules,
            &mut snapshot.notes,
        )
        .await;
        snapshot.policies = optional_list(Kind::OnCallPolicy, &mut snapshot.notes, policies)?;

        context.reading(Kind::Service).await;
        let services = read_services(&mut client, &mut snapshot.notes).await;
        snapshot.services = optional_list(Kind::Service, &mut snapshot.notes, services)?;
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, "Opsgenie", KEY_ADVICE))?;
    let unreadable = snapshot
        .notes
        .iter()
        .filter(|item| item.code == NoteCode::CouldNotRead)
        .count();
    if unreadable >= 5 {
        return Err(ReadError::Read(format!(
            "The API key could not read anything from Opsgenie. {KEY_ADVICE}"
        )));
    }
    snapshot.read_at = crate::tool_import::schedule_rules::iso(
        DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now),
    );
    Ok(snapshot)
}

async fn read_account_name(client: &mut ToolImportHttpClient) -> Result<Option<String>, ReadError> {
    match client.get_json("/v2/account", &[]).await {
        Ok(body) => {
            let name = clean_name(field(field(&body, "data"), "name"), "");
            Ok((!name.is_empty()).then_some(name))
        }
        Err(error) if not_there(&error) || error.kind == HttpErrorKind::Rejected => Ok(None),
        Err(error) => Err(ReadError::Http(error)),
    }
}

async fn read_people(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPerson>, ReadError> {
    let mut people = Vec::new();
    let mut offset: usize = 0;
    let mut has_more = false;
    loop {
        let body = client
            .get_json(
                "/v2/users",
                &[
                    ("limit", PAGE_SIZE.to_string()),
                    ("offset", offset.to_string()),
                    ("sortField", "username".to_string()),
                    ("order", "asc".to_string()),
                ],
            )
            .await?;
        let page = as_array(field(&body, "data"));
        for user in page {
            let source_id = as_string(field(user, "id"));
            if source_id.is_empty() {
                continue;
            }
            let email = crate::tool_import::support::clean_email(field(user, "username"));
            people.push(ImportedPerson {
                name: clean_name(
                    field(user, "fullName"),
                    email.as_deref().unwrap_or(&source_id),
                ),
                source_id,
                email,
                is_active: !as_boolean(field(user, "blocked"), false),
                notes: Vec::new(),
            });
        }
        let total = as_number(field(&body, "totalCount"));
        let next_link = as_string(field(field(&body, "paging"), "next"));
        offset += page.len();
        #[allow(clippy::cast_precision_loss)]
        let is_last_page = page.len() < PAGE_SIZE
            || total.is_some_and(|total| offset as f64 >= total)
            || (next_link.is_empty() && total.is_none());
        if is_last_page {
            break;
        }
        if people.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            has_more = true;
            break;
        }
    }
    Ok(cap_records(Kind::Person, people, notes, has_more))
}

async fn read_teams(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedTeam>, ReadError> {
    let body = client.get_json("/v2/teams", &[]).await?;
    let raw_teams = cap_records(
        Kind::Team,
        as_array(field(&body, "data")).to_vec(),
        notes,
        false,
    );
    let mut teams = Vec::new();
    for team in &raw_teams {
        let source_id = as_string(field(team, "id"));
        if source_id.is_empty() {
            continue;
        }
        let members: Vec<Value> = match field(team, "members") {
            Value::Array(members) => members.clone(),
            _ => match client
                .get_json(
                    &format!("/v2/teams/{}", encode_component(&source_id)),
                    &[("identifierType", "id".to_string())],
                )
                .await
            {
                Ok(detail) => as_array(field(field(&detail, "data"), "members")).to_vec(),
                Err(error) if not_there(&error) => Vec::new(),
                Err(error) => return Err(ReadError::Http(error)),
            },
        };
        let member_source_ids: Vec<String> = members
            .iter()
            .filter_map(|member| {
                let user = field(member, "user");
                people.find(
                    &as_string(field(user, "id")),
                    &as_string(field(user, "username")),
                )
            })
            .collect();
        teams.push(ImportedTeam {
            name: clean_name(field(team, "name"), &source_id),
            description: clean_description(field(team, "description")),
            member_source_ids: unique_strings(member_source_ids),
            source_id,
            notes: Vec::new(),
        });
    }
    Ok(teams)
}

async fn read_schedules(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
    now: i64,
) -> Result<Vec<ImportedSchedule>, ReadError> {
    let body = client
        .get_json("/v2/schedules", &[("expand", "rotation".to_string())])
        .await?;
    let raw_schedules = cap_records(
        Kind::OnCallSchedule,
        as_array(field(&body, "data")).to_vec(),
        notes,
        false,
    );
    let mut schedules = Vec::new();
    for schedule in &raw_schedules {
        let source_id = as_string(field(schedule, "id"));
        if source_id.is_empty() {
            continue;
        }
        let raw_rotations: Vec<Value> = match field(schedule, "rotations") {
            Value::Array(rotations) => rotations.clone(),
            _ => match client
                .get_json(
                    &format!("/v2/schedules/{}/rotations", encode_component(&source_id)),
                    &[("scheduleIdentifierType", "id".to_string())],
                )
                .await
            {
                Ok(detail) => as_array(field(&detail, "data")).to_vec(),
                Err(error) if not_there(&error) => Vec::new(),
                Err(error) => return Err(ReadError::Http(error)),
            },
        };
        let mut schedule_notes = Vec::new();
        let mut rotations = Vec::new();
        for (index, raw) in raw_rotations.iter().enumerate() {
            if let Some(rotation) = to_rotation(raw, index, people, now, &mut schedule_notes) {
                rotations.push(rotation);
            }
        }
        let owner_team_id = as_string(field(field(schedule, "ownerTeam"), "id"));
        let is_enabled = as_boolean(field(schedule, "enabled"), true);
        if !is_enabled {
            schedule_notes.push(note(NoteCode::TurnedOffInSource));
        }
        let timezone = as_string(field(schedule, "timezone"));
        schedules.push(ImportedSchedule {
            name: clean_name(field(schedule, "name"), &source_id),
            description: clean_description(field(schedule, "description")),
            timezone: if timezone.is_empty() {
                "UTC".to_string()
            } else {
                timezone
            },
            is_enabled,
            owner_team_source_ids: if owner_team_id.is_empty() {
                Vec::new()
            } else {
                vec![owner_team_id]
            },
            rotations,
            notes: schedule_notes,
            source_id,
        });
    }
    Ok(schedules)
}

fn to_rotation(
    raw: &Value,
    index: usize,
    people: &PeopleIndex,
    now: i64,
    schedule_notes: &mut Vec<ToolImportNote>,
) -> Option<ImportedRotation> {
    let name = clean_name(field(raw, "name"), &format!("Rotation {}", index + 1));
    let starts_at = clean_time(field(raw, "startDate"))?;
    let ends_at = clean_time(field(raw, "endDate"));
    if let Some(ends_at) = &ends_at {
        let ended = DateTime::parse_from_rfc3339(ends_at)
            .is_ok_and(|at| at.with_timezone(&Utc).timestamp_millis() <= now);
        if ended {
            schedule_notes.push(note_with(
                NoteCode::RotationEnded,
                [
                    ("rotation", NoteValue::from(&name)),
                    ("date", NoteValue::from(ends_at)),
                ],
            ));
            return None;
        }
    }
    let mut notes = Vec::new();
    if let Some(ends_at) = &ends_at {
        notes.push(note_with(
            NoteCode::RotationEnds,
            [
                ("rotation", NoteValue::from(&name)),
                ("date", NoteValue::from(ends_at)),
            ],
        ));
    }
    let mut participants = Vec::new();
    let mut gaps = 0;
    let mut non_people = 0;
    for participant in as_array(field(raw, "participants")) {
        match as_string(field(participant, "type"))
            .to_lowercase()
            .as_str()
        {
            "user" => {
                if let Some(person) = people.find(
                    &as_string(field(participant, "id")),
                    &as_string(field(participant, "username")),
                ) {
                    participants.push(person);
                }
            }
            "none" => gaps += 1,
            _ => non_people += 1,
        }
    }
    if gaps > 0 {
        notes.push(note_with(
            NoteCode::RotationGaps,
            [("rotation", NoteValue::from(&name))],
        ));
    }
    if non_people > 0 {
        notes.push(note_with(
            NoteCode::RotationNonPersonTurns,
            [("rotation", NoteValue::from(&name))],
        ));
    }
    let interval_type = to_event_interval(field(raw, "type")).unwrap_or("Week");
    #[allow(clippy::cast_possible_truncation)]
    let length = (as_number(field(raw, "length"))
        .filter(|n| *n != 0.0)
        .unwrap_or(1.0)
        .floor() as i64)
        .max(1);
    let key = as_string(field(raw, "id"));
    Some(ImportedRotation {
        key: if key.is_empty() {
            format!("rotation-{}", index + 1)
        } else {
            key
        },
        name,
        starts_at,
        first_hand_off_at: None,
        interval_type: interval_type.to_string(),
        interval_count: length,
        restriction: to_restriction(field(raw, "timeRestriction")),
        participant_source_ids: participants,
        precedence: None,
        notes,
    })
}

fn to_restriction(time_restriction: &Value) -> Option<ImportedRestriction> {
    let kind = as_string(field(time_restriction, "type")).to_lowercase();
    let time = |entry: &Value, hour: &str, minute: &str| {
        let hour_value = entry.get(hour)?;
        to_time_of_day(hour_value, field(entry, minute))
    };
    if kind == "time-of-day" {
        let restriction = match field(time_restriction, "restriction") {
            Value::Null | Value::Bool(false) => as_array(field(time_restriction, "restrictions"))
                .first()
                .cloned()
                .unwrap_or(Value::Null),
            other => other.clone(),
        };
        let start_time = time(&restriction, "startHour", "startMin")?;
        let end_time = time(&restriction, "endHour", "endMin")?;
        return Some(ImportedRestriction::Daily {
            start_time,
            end_time,
        });
    }
    if kind == "weekday-and-time-of-day" {
        let mut windows = Vec::new();
        for window in as_array(field(time_restriction, "restrictions")) {
            let (Some(start_day), Some(end_day), Some(start_time), Some(end_time)) = (
                to_day_of_week(field(window, "startDay")),
                to_day_of_week(field(window, "endDay")),
                time(window, "startHour", "startMin"),
                time(window, "endHour", "endMin"),
            ) else {
                continue;
            };
            windows.push(ImportedWeeklyWindow {
                start_day: start_day.to_string(),
                start_time,
                end_day: end_day.to_string(),
                end_time,
            });
        }
        return (!windows.is_empty()).then_some(ImportedRestriction::Weekly { windows });
    }
    None
}

async fn read_policies(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    schedules: &[ImportedSchedule],
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPolicy>, ReadError> {
    let body = client.get_json("/v2/escalations", &[]).await?;
    let raw_policies = cap_records(
        Kind::OnCallPolicy,
        as_array(field(&body, "data")).to_vec(),
        notes,
        false,
    );
    let mut policies = Vec::new();
    for escalation in &raw_policies {
        let source_id = as_string(field(escalation, "id"));
        if source_id.is_empty() {
            continue;
        }
        let mut policy_notes = Vec::new();
        let repeat = repeat_of(escalation);
        let levels = to_levels(
            as_array(field(escalation, "rules")),
            people,
            schedules,
            &mut policy_notes,
            repeat.map(|(_, wait)| wait),
        );
        let owner_team_id = as_string(field(field(escalation, "ownerTeam"), "id"));
        policies.push(ImportedPolicy {
            name: clean_name(field(escalation, "name"), &source_id),
            description: clean_description(field(escalation, "description")),
            owner_team_source_ids: if owner_team_id.is_empty() {
                Vec::new()
            } else {
                vec![owner_team_id]
            },
            levels,
            repeat_times: repeat.map_or(0, |(times, _)| times),
            is_unreadable: None,
            notes: policy_notes,
            source_id,
        });
    }
    Ok(policies)
}

/// How often an escalation starts again, and how many minutes after its last
/// rule it does. An interval of 0 is how Opsgenie turns the repeat off.
fn repeat_of(escalation: &Value) -> Option<(i64, f64)> {
    let repeat = field(escalation, "repeat");
    let wait = as_number(field(repeat, "waitInterval")).filter(|wait| *wait > 0.0)?;
    let times = as_number(field(repeat, "count")).filter(|times| *times >= 1.0)?;
    #[allow(clippy::cast_possible_truncation)]
    let times = times.floor() as i64;
    Some((times, wait.ceil()))
}

/// Opsgenie rules, each "page this recipient N minutes after the alert was
/// created", as levels: rules with the same delay page together, and each
/// level waits until the next delay. In an escalation that starts again
/// `wait_before_repeat` minutes after its last rule, the last level waits for
/// that and for the first rule's delay, which passes again then.
fn to_levels(
    rules: &[Value],
    people: &PeopleIndex,
    schedules: &[ImportedSchedule],
    notes: &mut Vec<ToolImportNote>,
    wait_before_repeat: Option<f64>,
) -> Vec<ImportedPolicyLevel> {
    let mut by_delay: BTreeMap<i64, ImportedPolicyLevel> = BTreeMap::new();
    let mut noted: HashSet<NoteCode> = HashSet::new();
    let mut add_note = |code: NoteCode, notes: &mut Vec<ToolImportNote>| {
        if noted.insert(code) {
            notes.push(note(code));
        }
    };
    for rule in rules {
        let delay = to_minutes(field(rule, "delay"));
        let recipient = field(rule, "recipient");
        let kind = as_string(field(recipient, "type")).to_lowercase();
        let notify_type = as_string(field(rule, "notifyType")).to_lowercase();
        if as_string(field(rule, "condition")).to_lowercase() == "if-not-closed" {
            add_note(NoteCode::PolicyWaitsForClose, notes);
        }
        let level = by_delay
            .entry(delay)
            .or_insert_with(|| ImportedPolicyLevel {
                escalate_after_minutes: 0.0,
                person_source_ids: Vec::new(),
                team_source_ids: Vec::new(),
                schedule_source_ids: Vec::new(),
                rotation_keys_by_schedule: BTreeMap::new(),
            });
        match kind.as_str() {
            "user" => match people.find(
                &as_string(field(recipient, "id")),
                &as_string(field(recipient, "username")),
            ) {
                Some(person) => level.person_source_ids.push(person),
                None => add_note(NoteCode::PolicyUnknownTarget, notes),
            },
            "schedule" => {
                let schedule_id = as_string(field(recipient, "id"));
                let schedule = schedules
                    .iter()
                    .find(|candidate| candidate.source_id == schedule_id);
                match schedule {
                    Some(schedule) if notify_type == "all" => {
                        for rotation in &schedule.rotations {
                            level
                                .person_source_ids
                                .extend(rotation.participant_source_ids.iter().cloned());
                        }
                    }
                    _ if !schedule_id.is_empty() => {
                        if notify_type == "next" || notify_type == "previous" {
                            add_note(NoteCode::PolicyNextOnCall, notes);
                        }
                        level.schedule_source_ids.push(schedule_id);
                    }
                    _ => {}
                }
            }
            "team" => {
                let team_id = as_string(field(recipient, "id"));
                if !team_id.is_empty() {
                    if notify_type == "admins" {
                        add_note(NoteCode::PolicyTeamAdmins, notes);
                    }
                    level.team_source_ids.push(team_id);
                }
            }
            _ => add_note(NoteCode::PolicyUnknownTarget, notes),
        }
    }
    let delays: Vec<i64> = by_delay.keys().copied().collect();
    let first_delay = delays.first().copied().unwrap_or(0);
    if first_delay > 0 {
        notes.push(note_with(
            NoteCode::PolicyFirstStepWaits,
            [("minutes", NoteValue::from(first_delay))],
        ));
    }
    let mut levels: Vec<ImportedPolicyLevel> = delays
        .iter()
        .enumerate()
        .filter_map(|(index, delay)| {
            let level = by_delay.get(delay)?;
            #[allow(clippy::cast_precision_loss)]
            let escalate_after_minutes = match delays.get(index + 1) {
                Some(next) => ((next - delay).max(1)) as f64,
                None => wait_before_repeat.map_or(DEFAULT_ESCALATE_AFTER_IN_MINUTES, |wait| {
                    wait + first_delay as f64
                }),
            };
            Some(ImportedPolicyLevel {
                escalate_after_minutes,
                person_source_ids: unique_strings(level.person_source_ids.clone()),
                team_source_ids: unique_strings(level.team_source_ids.clone()),
                schedule_source_ids: unique_strings(level.schedule_source_ids.clone()),
                rotation_keys_by_schedule: BTreeMap::new(),
            })
        })
        .collect();
    levels.truncate(TOOL_IMPORT_MAX_LEVELS_PER_POLICY);
    levels
}

async fn read_services(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedService>, ReadError> {
    let mut services = Vec::new();
    let mut offset: usize = 0;
    let mut has_more = false;
    loop {
        let body = client
            .get_json(
                "/v1/services",
                &[
                    ("limit", PAGE_SIZE.to_string()),
                    ("offset", offset.to_string()),
                ],
            )
            .await?;
        let page = as_array(field(&body, "data"));
        for service in page {
            let source_id = as_string(field(service, "id"));
            if source_id.is_empty() {
                continue;
            }
            let team_id = as_string(field(service, "teamId"));
            services.push(ImportedService {
                name: clean_name(field(service, "name"), &source_id),
                description: clean_description(field(service, "description")),
                owner_team_source_ids: if team_id.is_empty() {
                    Vec::new()
                } else {
                    vec![team_id]
                },
                is_enabled: None,
                notes: Vec::new(),
                source_id,
            });
        }
        offset += page.len();
        let total = as_number(field(&body, "totalCount"));
        #[allow(clippy::cast_precision_loss)]
        if page.len() < PAGE_SIZE || total.is_some_and(|total| offset as f64 >= total) {
            break;
        }
        if services.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            has_more = true;
            break;
        }
    }
    Ok(cap_records(Kind::Service, services, notes, has_more))
}

/// `toMinutes`: Opsgenie's `{ timeAmount, timeUnit }` as whole minutes, rounded up.
pub fn to_minutes(delay: &Value) -> i64 {
    let amount = as_number(field(delay, "timeAmount"))
        .unwrap_or(0.0)
        .max(0.0);
    let unit = as_string(field(delay, "timeUnit")).to_lowercase();
    let minutes = match unit.as_str() {
        "days" => amount * 24.0 * 60.0,
        "hours" => amount * 60.0,
        "seconds" => amount / 60.0,
        "miliseconds" | "milliseconds" => amount / 60000.0,
        "micros" | "nanos" => 0.0,
        _ => amount,
    };
    #[allow(clippy::cast_possible_truncation)]
    let whole = minutes.ceil() as i64;
    whole
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::adapters::fixture_api::{
        context, json as ok_json, json_status, FixtureApi,
    };
    use crate::tool_import::catalog::ToolImportCredentials;
    use serde_json::json;

    fn opsgenie_settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::OpsGenie,
            credentials: ToolImportCredentials {
                api_key: "og-secret-key".into(),
                ..ToolImportCredentials::default()
            },
            region: "US".into(),
        }
    }

    #[test]
    fn a_repeat_has_an_interval_and_one_of_no_minutes_is_turned_off() {
        let repeat = |repeat: Value| repeat_of(&json!({ "repeat": repeat }));
        assert_eq!(
            repeat(json!({ "waitInterval": 10, "count": 3 })),
            Some((3, 10.0))
        );
        for off in [
            json!({ "waitInterval": 0, "count": 1 }),
            json!({ "waitInterval": 10, "count": 0 }),
            Value::Null,
        ] {
            assert_eq!(repeat(off.clone()), None, "{off}");
        }
    }

    #[test]
    fn rules_with_the_same_delay_page_together() {
        let people = PeopleIndex::new(&[ImportedPerson {
            source_id: "u1".into(),
            name: "Ann".into(),
            email: Some("ann@example.com".into()),
            is_active: true,
            notes: Vec::new(),
        }]);
        let mut notes = Vec::new();
        let levels = to_levels(
            &[
                json!({"delay": {"timeAmount": 0}, "recipient": {"type": "user", "id": "u1"}}),
                json!({"delay": {"timeAmount": 0}, "recipient": {"type": "team", "id": "t1"}}),
                json!({"delay": {"timeAmount": 10}, "recipient": {"type": "schedule", "id": "s1"}, "notifyType": "next"}),
            ],
            &people,
            &[],
            &mut notes,
            None,
        );
        assert_eq!(levels.len(), 2);
        assert_eq!(levels[0].escalate_after_minutes, 10.0);
        assert_eq!(levels[0].person_source_ids, vec!["u1".to_string()]);
        assert_eq!(levels[0].team_source_ids, vec!["t1".to_string()]);
        assert_eq!(levels[1].schedule_source_ids, vec!["s1".to_string()]);
        assert_eq!(levels[1].escalate_after_minutes, 30.0);
        assert_eq!(notes, vec![note(NoteCode::PolicyNextOnCall)]);
        assert_eq!(
            to_minutes(&json!({"timeAmount": 90, "timeUnit": "seconds"})),
            2
        );
        assert_eq!(
            to_minutes(&json!({"timeAmount": 2, "timeUnit": "days"})),
            2880
        );
        assert_eq!(
            to_minutes(&json!({"timeAmount": 3, "timeUnit": "hours"})),
            180
        );
        assert_eq!(
            to_minutes(&json!({"timeAmount": 120000, "timeUnit": "milliseconds"})),
            2
        );
        assert_eq!(
            to_minutes(&json!({"timeAmount": 60000, "timeUnit": "miliseconds"})),
            1
        );
        assert_eq!(
            to_minutes(&json!({"timeAmount": 500, "timeUnit": "micros"})),
            0
        );
        assert_eq!(
            to_minutes(&json!({"timeAmount": 500, "timeUnit": "nanos"})),
            0
        );
    }

    #[tokio::test]
    async fn read_parses_full_opsgenie_account_rotations_restrictions_and_escalations(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now_ms = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")?.timestamp_millis();
        let api = FixtureApi::new();
        api.route("/v2/account", vec![ok_json(json!({ "data": { "name": "Acme Ops" } }))])
            .route(
                "/v2/users",
                vec![ok_json(json!({
                    "data": [
                        { "id": "", "username": "skip@acme.test" },
                        { "id": "u1", "username": "alice@acme.test", "fullName": "Alice", "blocked": false },
                        { "id": "u2", "username": "bob@acme.test", "fullName": "Bob", "blocked": true }
                    ],
                    "totalCount": 3
                }))],
            )
            .route(
                "/v2/teams",
                vec![ok_json(json!({
                    "data": [
                        { "id": "", "name": "Ignored" },
                        {
                            "id": "t1",
                            "name": "Core",
                            "description": "Core team",
                            "members": [{ "user": { "id": "u1", "username": "alice@acme.test" } }]
                        },
                        { "id": "t2", "name": "Platform" },
                        { "id": "t3", "name": "MissingDetail" }
                    ]
                }))],
            )
            .route(
                "/v2/teams/t2",
                vec![ok_json(json!({
                    "data": { "members": [{ "user": { "id": "u2", "username": "bob@acme.test" } }] }
                }))],
            )
            .route("/v2/teams/t3", vec![json_status(json!({}), 404)])
            .route(
                "/v2/schedules",
                vec![ok_json(json!({
                    "data": [
                        { "id": "", "name": "NoId" },
                        {
                            "id": "s1",
                            "name": "Primary",
                            "description": "Main schedule",
                            "timezone": "America/New_York",
                            "enabled": true,
                            "ownerTeam": { "id": "t1" },
                            "rotations": [
                                {
                                    "id": "r-ended",
                                    "name": "Old Rotation",
                                    "startDate": "2025-01-01T00:00:00Z",
                                    "endDate": "2026-01-01T00:00:00Z",
                                    "type": "weekly",
                                    "length": 1,
                                    "participants": []
                                },
                                {
                                    "id": "r-daily",
                                    "name": "Business Hours",
                                    "startDate": "2026-01-01T09:00:00Z",
                                    "endDate": "2027-01-01T00:00:00Z",
                                    "type": "daily",
                                    "length": 2,
                                    "participants": [
                                        { "type": "user", "id": "u1", "username": "alice@acme.test" },
                                        { "type": "none" },
                                        { "type": "team", "id": "t1" }
                                    ],
                                    "timeRestriction": {
                                        "type": "time-of-day",
                                        "restriction": { "startHour": 9, "startMin": 0, "endHour": 17, "endMin": 30 }
                                    }
                                },
                                {
                                    "id": "",
                                    "name": "",
                                    "startDate": "2026-01-01T09:00:00Z",
                                    "type": "weekly",
                                    "length": 0,
                                    "participants": [{ "type": "user", "username": "bob@acme.test" }],
                                    "timeRestriction": {
                                        "type": "weekday-and-time-of-day",
                                        "restrictions": [
                                            { "startDay": "monday", "endDay": "friday", "startHour": 8, "startMin": 0, "endHour": 18, "endMin": 0 },
                                            { "startDay": "bad", "endDay": "friday", "startHour": 8, "startMin": 0, "endHour": 18, "endMin": 0 }
                                        ]
                                    }
                                },
                                {
                                    "id": "r-arr",
                                    "name": "Fallback Array",
                                    "startDate": "2026-01-01T09:00:00Z",
                                    "type": "hourly",
                                    "length": 4,
                                    "participants": [],
                                    "timeRestriction": {
                                        "type": "time-of-day",
                                        "restriction": null,
                                        "restrictions": [{ "startHour": 10, "startMin": 15, "endHour": 12, "endMin": 45 }]
                                    }
                                }
                            ]
                        },
                        {
                            "id": "s2",
                            "name": "Secondary",
                            "enabled": false,
                            "timezone": ""
                        },
                        { "id": "s3", "name": "ForbiddenRotations", "enabled": true }
                    ]
                }))],
            )
            .route(
                "/v2/schedules/s2/rotations",
                vec![ok_json(json!({
                    "data": [{
                        "id": "r2",
                        "name": "Night",
                        "startDate": "2026-02-01T00:00:00Z",
                        "type": "weekly",
                        "length": 1,
                        "participants": [{ "type": "user", "id": "u1" }],
                        "timeRestriction": { "type": "unknown" }
                    }]
                }))],
            )
            .route("/v2/schedules/s3/rotations", vec![json_status(json!({}), 403)])
            .route(
                "/v2/escalations",
                vec![ok_json(json!({
                    "data": [
                        { "id": "", "name": "Skip" },
                        {
                            "id": "e1",
                            "name": "Primary Esc",
                            "description": "Main escalation",
                            "ownerTeam": { "id": "t1" },
                            "repeat": { "count": 2, "waitInterval": 15 },
                            "rules": [
                                {
                                    "delay": { "timeAmount": 5, "timeUnit": "minutes" },
                                    "condition": "if-not-closed",
                                    "notifyType": "all",
                                    "recipient": { "type": "schedule", "id": "s1" }
                                },
                                {
                                    "delay": { "timeAmount": 10, "timeUnit": "minutes" },
                                    "notifyType": "admins",
                                    "recipient": { "type": "team", "id": "t1" }
                                },
                                {
                                    "delay": { "timeAmount": 10, "timeUnit": "minutes" },
                                    "notifyType": "previous",
                                    "recipient": { "type": "schedule", "id": "s2" }
                                },
                                {
                                    "delay": { "timeAmount": 10, "timeUnit": "minutes" },
                                    "recipient": { "type": "user", "id": "ghost" }
                                },
                                {
                                    "delay": { "timeAmount": 10, "timeUnit": "minutes" },
                                    "recipient": { "type": "other", "id": "x" }
                                }
                            ]
                        }
                    ]
                }))],
            )
            .route(
                "/v1/services",
                vec![ok_json(json!({
                    "data": [
                        { "id": "", "name": "Skip" },
                        { "id": "svc1", "name": "Checkout", "description": "Payments", "teamId": "t1" },
                        { "id": "svc2", "name": "Search" }
                    ],
                    "totalCount": 3
                }))],
            );

        let (ctx, _pacer) = context(&api, now_ms);
        let snap = read(&opsgenie_settings(), &ctx)
            .await
            .map_err(|e| e.message().to_string())?;
        assert_eq!(snap.account_name.as_deref(), Some("Acme Ops"));
        assert_eq!(snap.people.len(), 2);
        assert!(!snap.people[1].is_active);
        assert_eq!(snap.teams.len(), 3);
        assert_eq!(snap.teams[0].member_source_ids, vec!["u1"]);
        assert_eq!(snap.teams[1].member_source_ids, vec!["u2"]);
        assert!(snap.teams[2].member_source_ids.is_empty());
        assert_eq!(snap.schedules.len(), 3);
        assert_eq!(snap.schedules[0].rotations.len(), 3);
        assert!(snap.schedules[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationEnded));
        assert!(snap.schedules[0].rotations[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationEnds));
        assert!(snap.schedules[0].rotations[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationGaps));
        assert!(snap.schedules[0].rotations[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationNonPersonTurns));
        assert!(matches!(
            snap.schedules[0].rotations[0].restriction,
            Some(ImportedRestriction::Daily { .. })
        ));
        assert!(matches!(
            snap.schedules[0].rotations[1].restriction,
            Some(ImportedRestriction::Weekly { .. })
        ));
        assert!(matches!(
            snap.schedules[0].rotations[2].restriction,
            Some(ImportedRestriction::Daily { .. })
        ));
        assert_eq!(snap.schedules[1].timezone, "UTC");
        assert!(!snap.schedules[1].is_enabled);
        assert!(snap.schedules[1]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::TurnedOffInSource));
        assert_eq!(snap.policies.len(), 1);
        assert_eq!(snap.policies[0].repeat_times, 2);
        assert_eq!(snap.policies[0].levels.len(), 2);
        assert_eq!(snap.policies[0].levels[0].escalate_after_minutes, 5.0);
        // The interval of the repeat, and the first rule's delay, which passes again.
        assert_eq!(snap.policies[0].levels[1].escalate_after_minutes, 20.0);
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyWaitsForClose));
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyTeamAdmins));
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyNextOnCall));
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyUnknownTarget));
        assert!(snap.policies[0]
            .notes
            .iter()
            .any(|n| n.code == NoteCode::PolicyFirstStepWaits));
        assert_eq!(snap.services.len(), 2);
        assert_eq!(snap.services[0].owner_team_source_ids, vec!["t1"]);
        assert!(snap.services[1].owner_team_source_ids.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn read_fails_when_all_five_endpoints_are_forbidden_and_tolerates_missing_account(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now_ms = 1_700_000_000_000;
        let api = FixtureApi::new();
        for path in [
            "/v2/account",
            "/v2/users",
            "/v2/teams",
            "/v2/schedules",
            "/v2/escalations",
            "/v1/services",
        ] {
            api.route(path, vec![json_status(json!({}), 403)]);
        }
        let (ctx, _) = context(&api, now_ms);
        let err = read(&opsgenie_settings(), &ctx)
            .await
            .err()
            .ok_or("expected all-403 error")?;
        assert!(
            err.message()
                .contains("could not read anything from Opsgenie"),
            "{}",
            err.message()
        );
        Ok(())
    }
}
