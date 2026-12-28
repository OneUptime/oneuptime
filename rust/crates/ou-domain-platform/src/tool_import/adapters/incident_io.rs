//! incident.io (`IncidentIoAdapter`): reads an organisation through
//! incident.io's public API, with an API key from Settings > API keys.
//!
//! A key with only the "view" roles is enough - an import never writes to
//! incident.io. The API is documented at
//! <https://docs.incident.io/api-reference>; the read asks for the key's
//! account (`/v1/identity`), people (`/v2/users`), teams with their members
//! (`/v3/teams`), schedules with their rotations (`/v2/schedules`),
//! escalation paths (`/v2/escalation_paths`), severities (`/v1/severities`),
//! incident statuses (`/v1/incident_statuses`), incident roles
//! (`/v2/incident_roles`), custom fields (`/v2/custom_fields`) with their
//! options (`/v1/custom_field_options`), and the catalog's services
//! (`/v3/catalog_types`, `/v3/catalog_entries`). Auth is
//! `Authorization: Bearer <key>`. Lists are cursor paged: each page's
//! `pagination_meta.after` is the next page's `after`, until a page has none.
//!
//! How incident.io's ideas map. A rotation is a layer. A rotation is kept in
//! versions, each in effect from its `effective_from`: the version in effect
//! now is brought over, and a change scheduled for later is noted. A rotation
//! with several layers has that many people on call at once, taking the next
//! people in its list each turn: each layer is brought over as a line of its
//! own ([`concurrent_layer_order`]). Working intervals are the rotation's
//! restriction: the same hours every day are a daily window, anything else
//! weekly windows. An escalation path's level nodes are levels: a delay node
//! adds to the wait before the next level, a repeat node repeats the policy,
//! and a branch on a condition brings over its first branch, with a note. A
//! level that pages one rota of a schedule names that rota's rotations.

use super::DEFAULT_ESCALATE_AFTER_IN_MINUTES;
use crate::tool_import::http::{ReadError, ToolImportHttpClient};
use crate::tool_import::schedule_rules::{
    concurrent_layer_order, format_time_of_day, iso, next_day_of_week, parse_time_of_day,
    to_day_of_week, to_event_interval,
};
use crate::tool_import::support::{
    as_array, as_boolean, as_number, as_string, cap_records, clean_description, clean_email,
    clean_name, clean_time, create_client, field, optional_list, to_fatal_read_error,
    unique_strings, PeopleIndex, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedIncidentCustomField, ImportedIncidentRole, ImportedIncidentRoleKind,
    ImportedIncidentSeverity, ImportedIncidentState, ImportedIncidentStateKind, ImportedPerson,
    ImportedPolicy, ImportedPolicyLevel, ImportedRestriction, ImportedRotation, ImportedSchedule,
    ImportedService, ImportedTeam, ImportedWeeklyWindow, NoteCode, NoteValue, ToolImportNote,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
    TOOL_IMPORT_MAX_CUSTOM_FIELD_OPTIONS, TOOL_IMPORT_MAX_LEVELS_PER_POLICY,
    TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

const PAGE_SIZE: usize = 100;
/// The escalation paths list documents a maximum page size of 25.
const ESCALATION_PATH_PAGE_SIZE: usize = 25;
const OPTION_PAGE_SIZE: usize = 250;
const KEY_ADVICE: &str = "Check that you copied the whole key, and that the key may view your organisation's data, schedules, on-call and catalog.";

fn millis_of(time: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|at| at.with_timezone(&Utc).timestamp_millis())
}

/// Reads an incident.io organisation.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::IncidentIo, String::new());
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

        context.reading(Kind::IncidentSeverity).await;
        let severities = read_severities(&mut client).await;
        snapshot.incident_severities =
            optional_list(Kind::IncidentSeverity, &mut snapshot.notes, severities)?;

        context.reading(Kind::IncidentState).await;
        let states = read_statuses(&mut client).await;
        snapshot.incident_states = optional_list(Kind::IncidentState, &mut snapshot.notes, states)?;

        context.reading(Kind::IncidentRole).await;
        let roles = read_roles(&mut client).await;
        snapshot.incident_roles = optional_list(Kind::IncidentRole, &mut snapshot.notes, roles)?;

        context.reading(Kind::IncidentCustomField).await;
        let custom_fields = read_custom_fields(&mut client).await;
        snapshot.incident_custom_fields = optional_list(
            Kind::IncidentCustomField,
            &mut snapshot.notes,
            custom_fields,
        )?;
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, "incident.io", KEY_ADVICE))?;
    let unreadable = snapshot
        .notes
        .iter()
        .filter(|item| item.code == NoteCode::CouldNotRead)
        .count();
    if unreadable >= 9 {
        return Err(ReadError::Read(format!(
            "The API key could not read anything from incident.io. {KEY_ADVICE}"
        )));
    }
    snapshot.read_at =
        iso(DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now));
    Ok(snapshot)
}

/// `readAccountName`: the organisation, from the dashboard address the
/// identity endpoint gives (`https://app.incident.io/<organisation>`), or the
/// key's name. The endpoint also checks the key, before anything else is read.
async fn read_account_name(client: &mut ToolImportHttpClient) -> Result<Option<String>, ReadError> {
    let body = client.get_json("/v1/identity", &[]).await?;
    let identity = field(&body, "identity");
    let dashboard_url = as_string(field(identity, "dashboard_url"));
    if !dashboard_url.is_empty() {
        // Not an address: the key's name is used instead.
        if let Ok(url) = url::Url::parse(&dashboard_url) {
            let organisation = url
                .path()
                .split('/')
                .find(|part| !part.is_empty())
                .unwrap_or_default()
                .to_string();
            if !organisation.is_empty() {
                return Ok(Some(clean_name(&Value::String(organisation), "")));
            }
        }
    }
    let name = clean_name(field(identity, "name"), "");
    Ok((!name.is_empty()).then_some(name))
}

/// `readPaged`: every record of a cursor-paged list - `field_name` of each
/// page, following `pagination_meta.after` until a page has none (or repeats
/// itself). At most `TOOL_IMPORT_MAX_RECORDS_PER_KIND` records; the flag says
/// when there were more.
async fn read_paged(
    client: &mut ToolImportHttpClient,
    path: &str,
    field_name: &str,
    page_size: usize,
    query: &[(&str, String)],
) -> Result<(Vec<Value>, bool), ReadError> {
    let mut records: Vec<Value> = Vec::new();
    let mut after: Option<String> = None;
    let mut seen_cursors: HashSet<String> = HashSet::new();
    loop {
        let mut page_query: Vec<(&str, String)> = query.to_vec();
        page_query.push(("page_size", page_size.to_string()));
        if let Some(after) = &after {
            page_query.push(("after", after.clone()));
        }
        let body = client.get_json(path, &page_query).await?;
        let page = as_array(field(&body, field_name));
        records.extend(page.iter().cloned());
        let next = as_string(field(field(&body, "pagination_meta"), "after"));
        if next.is_empty() || page.is_empty() || seen_cursors.contains(&next) {
            return Ok((records, false));
        }
        if records.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            return Ok((records, true));
        }
        seen_cursors.insert(next.clone());
        after = Some(next);
    }
}

async fn read_people(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPerson>, ReadError> {
    let (records, has_more) = read_paged(client, "/v2/users", "users", PAGE_SIZE, &[]).await?;
    let mut people = Vec::new();
    for user in &records {
        let source_id = as_string(field(user, "id"));
        if source_id.is_empty() {
            continue;
        }
        let email = clean_email(field(user, "email"));
        people.push(ImportedPerson {
            name: clean_name(field(user, "name"), email.as_deref().unwrap_or(&source_id)),
            source_id,
            email,
            is_active: as_boolean(field(user, "is_active"), true),
            notes: Vec::new(),
        });
    }
    Ok(cap_records(Kind::Person, people, notes, has_more))
}

async fn read_teams(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedTeam>, ReadError> {
    let (records, has_more) = read_paged(client, "/v3/teams", "teams", PAGE_SIZE, &[]).await?;
    let mut teams = Vec::new();
    for team in &records {
        let source_id = as_string(field(team, "id"));
        if source_id.is_empty() {
            continue;
        }
        let members: Vec<String> = as_array(field(team, "members"))
            .iter()
            .filter_map(|member| {
                people.find(
                    &as_string(field(member, "id")),
                    &as_string(field(member, "email")),
                )
            })
            .collect();
        teams.push(ImportedTeam {
            name: clean_name(field(team, "name"), &source_id),
            description: None,
            member_source_ids: unique_strings(members),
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
    let (records, has_more) =
        read_paged(client, "/v2/schedules", "schedules", PAGE_SIZE, &[]).await?;
    let mut schedules = Vec::new();
    for schedule in &records {
        let source_id = as_string(field(schedule, "id"));
        if source_id.is_empty() {
            continue;
        }
        let mut schedule_notes = Vec::new();
        // Each rotation's versions, by its id, in the order the ids first appear.
        let mut versions_by_id: Vec<(String, Vec<&Value>)> = Vec::new();
        for rotation in as_array(field(field(schedule, "config"), "rotations")) {
            let rotation_id = as_string(field(rotation, "id"));
            if rotation_id.is_empty() {
                continue;
            }
            match versions_by_id.iter_mut().find(|(id, _)| *id == rotation_id) {
                Some((_, versions)) => versions.push(rotation),
                None => versions_by_id.push((rotation_id, vec![rotation])),
            }
        }
        let mut rotations = Vec::new();
        for (rotation_id, versions) in &versions_by_id {
            rotations.extend(to_rotations(
                rotation_id,
                versions,
                people,
                now,
                &mut schedule_notes,
            ));
        }
        let timezone = as_string(field(schedule, "timezone"));
        schedules.push(ImportedSchedule {
            name: clean_name(field(schedule, "name"), &source_id),
            description: None,
            timezone: if timezone.is_empty() {
                "UTC".to_string()
            } else {
                timezone
            },
            is_enabled: true,
            owner_team_source_ids: unique_strings(
                as_array(field(schedule, "team_ids")).iter().map(as_string),
            ),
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

/// When a version of a rotation takes effect, in epoch ms: none for a
/// rotation's first version, which has no `effective_from` - it always applied.
fn effective_from(version: &Value) -> Option<i64> {
    clean_time(field(version, "effective_from")).and_then(|time| millis_of(&time))
}

/// `toRotations`: a rotation's version in effect now, as one line of turns
/// per layer.
fn to_rotations(
    rotation_id: &str,
    versions: &[&Value],
    people: &PeopleIndex,
    now: i64,
    schedule_notes: &mut Vec<ToolImportNote>,
) -> Vec<ImportedRotation> {
    let mut versions: Vec<&Value> = versions.to_vec();
    versions.sort_by_key(|version| effective_from(version));
    // The versions in effect are the first ones, in order: the last of them is now's.
    let in_effect = versions
        .iter()
        .rposition(|version| effective_from(version) <= Some(now));
    let current_index = in_effect.unwrap_or(0);
    let Some(current) = versions.get(current_index).copied() else {
        return Vec::new();
    };
    let name = clean_name(field(current, "name"), rotation_id);
    let mut notes = Vec::new();
    if in_effect.is_none() {
        notes.push(note_with(
            NoteCode::RotationNotStarted,
            [
                ("rotation", NoteValue::from(&name)),
                (
                    "date",
                    NoteValue::from(
                        clean_time(field(current, "effective_from")).unwrap_or_default(),
                    ),
                ),
            ],
        ));
    }
    let current_from = effective_from(current);
    for (index, later) in versions.iter().enumerate() {
        if index != current_index && effective_from(later) > current_from {
            notes.push(note_with(
                NoteCode::RotationScheduledChange,
                [
                    ("rotation", NoteValue::from(&name)),
                    (
                        "date",
                        NoteValue::from(
                            clean_time(field(later, "effective_from")).unwrap_or_default(),
                        ),
                    ),
                ],
            ));
        }
    }
    let Some(starts_at) = clean_time(field(current, "handover_start_at")) else {
        return Vec::new();
    };
    let handovers = as_array(field(current, "handovers"));
    let first_handover = handovers.first().unwrap_or(&Value::Null);
    if handovers.len() > 1 {
        notes.push(note_with(
            NoteCode::RotationUnevenShifts,
            [("rotation", NoteValue::from(&name))],
        ));
    }
    let interval_type = to_event_interval(field(first_handover, "interval_type")).unwrap_or("Week");
    #[allow(clippy::cast_possible_truncation)]
    let interval_count = (as_number(field(first_handover, "interval"))
        .filter(|count| *count != 0.0)
        .unwrap_or(1.0)
        .floor() as i64)
        .max(1);
    let participants: Vec<String> = as_array(field(current, "users"))
        .iter()
        .filter_map(|user| {
            people.find(
                &as_string(field(user, "id")),
                &as_string(field(user, "email")),
            )
        })
        .collect();
    let working_intervals = as_array(field(current, "working_intervals"));
    let restriction = to_restriction(if working_intervals.is_empty() {
        as_array(field(current, "working_interval"))
    } else {
        working_intervals
    });
    let layers = as_array(field(current, "layers"));
    if layers.len() <= 1 {
        return vec![ImportedRotation {
            key: rotation_id.to_string(),
            name,
            starts_at,
            first_hand_off_at: None,
            interval_type: interval_type.to_string(),
            interval_count,
            restriction,
            participant_source_ids: participants,
            precedence: None,
            notes,
        }];
    }
    schedule_notes.push(note_with(
        NoteCode::RotationLayers,
        [
            ("rotation", NoteValue::from(&name)),
            ("count", NoteValue::from(layers.len())),
        ],
    ));
    let mut rotations = Vec::new();
    for (index, layer) in layers.iter().enumerate() {
        let order = concurrent_layer_order(&participants, layers.len(), index);
        if order.is_empty() {
            continue;
        }
        let layer_name = clean_name(field(layer, "name"), &format!("Layer {}", index + 1));
        let layer_id = as_string(field(layer, "id"));
        let layer_key = if layer_id.is_empty() {
            (index + 1).to_string()
        } else {
            layer_id
        };
        rotations.push(ImportedRotation {
            key: format!("{rotation_id}:{layer_key}"),
            name: clean_name(&Value::String(format!("{name} ({layer_name})")), &name),
            starts_at: starts_at.clone(),
            first_hand_off_at: None,
            interval_type: interval_type.to_string(),
            interval_count,
            restriction: restriction.clone(),
            participant_source_ids: order,
            precedence: None,
            // What the rotation's version says is said once, on its first line.
            notes: if index == 0 {
                std::mem::take(&mut notes)
            } else {
                Vec::new()
            },
        });
    }
    rotations
}

/// `toRestriction`: working intervals (`{ weekday, start_time, end_time }`
/// each) as a restriction - the same window on all seven days is a daily
/// one, anything else one weekly window per interval. An interval that ends
/// before it starts runs past midnight into the next day.
fn to_restriction(intervals: &[Value]) -> Option<ImportedRestriction> {
    let mut windows: Vec<ImportedWeeklyWindow> = Vec::new();
    for interval in intervals {
        let day = to_day_of_week(field(interval, "weekday"));
        let start = parse_time_of_day(&as_string(field(interval, "start_time")));
        let end = parse_time_of_day(&as_string(field(interval, "end_time")));
        let (Some(day), Some(start), Some(end)) = (day, start, end) else {
            continue;
        };
        // Midnight, or an end before the start, is the next day's.
        let ends_next_day = end == 0 || end <= start;
        let end_day = if ends_next_day {
            next_day_of_week(day)
        } else {
            day
        };
        windows.push(ImportedWeeklyWindow {
            start_day: day.to_string(),
            start_time: format_time_of_day(start),
            end_day: end_day.to_string(),
            end_time: format_time_of_day(end),
        });
    }
    let first = windows.first()?;
    let days: HashSet<&str> = windows
        .iter()
        .map(|window| window.start_day.as_str())
        .collect();
    let is_same_every_day = windows.len() == 7
        && days.len() == 7
        && windows.iter().all(|window| {
            window.start_time == first.start_time
                && window.end_time == first.end_time
                && (window.end_day == window.start_day) == (first.end_day == first.start_day)
        });
    if is_same_every_day {
        return Some(ImportedRestriction::Daily {
            start_time: first.start_time.clone(),
            end_time: first.end_time.clone(),
        });
    }
    Some(ImportedRestriction::Weekly { windows })
}

async fn read_policies(
    client: &mut ToolImportHttpClient,
    people: &PeopleIndex,
    schedules: &[ImportedSchedule],
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedPolicy>, ReadError> {
    let (records, has_more) = read_paged(
        client,
        "/v2/escalation_paths",
        "escalation_paths",
        ESCALATION_PATH_PAGE_SIZE,
        &[],
    )
    .await?;
    let mut policies = Vec::new();
    for path in &records {
        let source_id = as_string(field(path, "id"));
        if source_id.is_empty() {
            continue;
        }
        let nodes = as_array(field(path, "path"));
        let is_templated = as_string(field(path, "kind")).to_lowercase() == "templated"
            || (nodes.is_empty() && !as_string(field(path, "template_id")).is_empty());
        let mut flattened = if is_templated {
            FlattenedPath::default()
        } else {
            PathFlattener::new(people, schedules).flatten(nodes)
        };
        flattened.levels.truncate(TOOL_IMPORT_MAX_LEVELS_PER_POLICY);
        policies.push(ImportedPolicy {
            name: clean_name(field(path, "name"), &source_id),
            description: None,
            owner_team_source_ids: unique_strings(
                as_array(field(path, "team_ids")).iter().map(as_string),
            ),
            levels: flattened.levels,
            repeat_times: flattened.repeat_times,
            is_unreadable: Some(is_templated),
            notes: flattened.notes,
            source_id,
        });
    }
    Ok(cap_records(Kind::OnCallPolicy, policies, notes, has_more))
}

/// What an escalation path flattens to (`FlattenedPath`), with what was
/// noted on the way.
#[derive(Debug, Default)]
struct FlattenedPath {
    levels: Vec<ImportedPolicyLevel>,
    repeat_times: i64,
    notes: Vec<ToolImportNote>,
}

/// `PathFlattener`: an escalation path's nodes, in order, as levels.
/// Branches are followed into their first ("then") branch, so a path always
/// becomes a straight list of levels; everything that cannot be one is noted
/// once.
#[derive(Debug)]
struct PathFlattener<'a> {
    people: &'a PeopleIndex,
    schedules: &'a [ImportedSchedule],
    notes: Vec<ToolImportNote>,
    levels: Vec<ImportedPolicyLevel>,
    /// The nodes up to the first level, that one too, each with how long the path has waited when
    /// it comes to it.
    until_first_level: Vec<(String, f64)>,
    repeat_times: i64,
    wait_before_first_level_minutes: f64,
}

impl<'a> PathFlattener<'a> {
    fn new(people: &'a PeopleIndex, schedules: &'a [ImportedSchedule]) -> Self {
        Self {
            people,
            schedules,
            notes: Vec::new(),
            levels: Vec::new(),
            until_first_level: Vec::new(),
            repeat_times: 0,
            wait_before_first_level_minutes: 0.0,
        }
    }

    fn flatten(mut self, nodes: &[Value]) -> FlattenedPath {
        self.walk(nodes);
        if self.wait_before_first_level_minutes > 0.0 && !self.levels.is_empty() {
            self.notes.push(note_with(
                NoteCode::PolicyFirstStepWaits,
                [(
                    "minutes",
                    NoteValue::from(self.wait_before_first_level_minutes),
                )],
            ));
        }
        FlattenedPath {
            levels: self.levels,
            repeat_times: self.repeat_times,
            notes: self.notes,
        }
    }

    /// `note`: `item`, unless the same note was made already. Until the walk
    /// is done every note goes through here, so the notes are what was noted.
    fn note_once(&mut self, item: ToolImportNote) {
        if !self.notes.contains(&item) {
            self.notes.push(item);
        }
    }

    fn walk(&mut self, nodes: &[Value]) {
        for node in nodes {
            if self.levels.is_empty() {
                let reached = (
                    as_string(field(node, "id")),
                    self.wait_before_first_level_minutes,
                );
                self.until_first_level.push(reached);
            }
            match as_string(field(node, "type")).to_lowercase().as_str() {
                "level" => self.add_level(field(node, "level")),
                "delay" => {
                    let delay = field(node, "delay");
                    let minutes = (as_number(field(delay, "delay_seconds"))
                        .unwrap_or(0.0)
                        .max(0.0)
                        / 60.0)
                        .ceil();
                    if !as_string(field(delay, "delay_interval_condition")).is_empty() {
                        self.note_once(note(NoteCode::PolicyWorkingHours));
                    }
                    match self.levels.last_mut() {
                        Some(last) => last.escalate_after_minutes += minutes,
                        None => self.wait_before_first_level_minutes += minutes,
                    }
                }
                "notify_channel" => self.note_once(note(NoteCode::PolicyChannelStep)),
                "if_else" => {
                    let branch = field(node, "if_else");
                    let condition = as_array(field(branch, "conditions"))
                        .first()
                        .unwrap_or(&Value::Null);
                    let subject = field(condition, "subject");
                    let mut label = as_string(field(subject, "label"));
                    if label.is_empty() {
                        label = as_string(field(subject, "reference"));
                    }
                    if label.is_empty() {
                        label = "a condition".to_string();
                    }
                    self.note_once(note_with(
                        NoteCode::PolicyBranch,
                        [("condition", NoteValue::from(label))],
                    ));
                    self.walk(as_array(field(branch, "then_path")));
                }
                "repeat" => {
                    let repeat = field(node, "repeat");
                    #[allow(clippy::cast_possible_truncation)]
                    let repeat_times = as_number(field(repeat, "repeat_times"))
                        .unwrap_or(0.0)
                        .floor()
                        .max(0.0) as i64;
                    self.repeat_times = repeat_times;
                    let to_node = as_string(field(repeat, "to_node"));
                    if !to_node.is_empty() {
                        self.start_again_at(&to_node);
                    }
                    // Nothing after a repeat node runs.
                    return;
                }
                "escalation_path" => self.note_once(note(NoteCode::PolicyHandsOver)),
                _ => {}
            }
        }
    }

    /// A repeat goes back to `to_node`. From the first level, or from a node before it, the whole
    /// path is run again, as a policy is, and what it waits from there to that level passes again:
    /// the last level waits for it. A repeat from a later level is noted.
    fn start_again_at(&mut self, to_node: &str) {
        let Some(last) = self.levels.last_mut() else {
            return;
        };
        match (self.until_first_level.iter()).find(|(node_id, _)| node_id == to_node) {
            Some((_, waited)) => {
                last.escalate_after_minutes += self.wait_before_first_level_minutes - waited;
            }
            None => self.note_once(note(NoteCode::PolicyRepeatsFromLater)),
        }
    }

    fn add_level(&mut self, level: &Value) {
        let ack_seconds = as_number(field(level, "time_to_ack_seconds"));
        if !as_string(field(level, "time_to_ack_interval_condition")).is_empty() {
            self.note_once(note(NoteCode::PolicyWorkingHours));
        }
        if as_boolean(field(field(level, "round_robin_config"), "enabled"), false) {
            self.note_once(note(NoteCode::PolicyRoundRobin));
        }
        if as_number(field(field(level, "retry_config"), "attempts")).unwrap_or(0.0) > 1.0 {
            self.note_once(note(NoteCode::PolicyLevelRepeats));
        }
        let mut built = ImportedPolicyLevel {
            escalate_after_minutes: match ack_seconds {
                Some(seconds) if seconds > 0.0 => (seconds / 60.0).ceil().max(1.0),
                _ => DEFAULT_ESCALATE_AFTER_IN_MINUTES,
            },
            person_source_ids: Vec::new(),
            team_source_ids: Vec::new(),
            schedule_source_ids: Vec::new(),
            rotation_keys_by_schedule: BTreeMap::new(),
        };
        for target in as_array(field(level, "targets")) {
            let kind = as_string(field(target, "type")).to_lowercase();
            let id = as_string(field(target, "id"));
            match kind.as_str() {
                "user" => match self.people.find(&id, "") {
                    Some(person) => built.person_source_ids.push(person),
                    None => self.note_once(note(NoteCode::PolicyUnknownTarget)),
                },
                "schedule" => self.add_schedule_target(&mut built, target),
                "slack_channel" | "msteams_channel" => {
                    self.note_once(note(NoteCode::PolicyChannelStep));
                }
                _ => self.note_once(note(NoteCode::PolicyUnknownTarget)),
            }
        }
        built.person_source_ids = unique_strings(built.person_source_ids);
        built.schedule_source_ids = unique_strings(built.schedule_source_ids);
        for keys in built.rotation_keys_by_schedule.values_mut() {
            *keys = unique_strings(std::mem::take(keys));
        }
        self.levels.push(built);
    }

    /// `addScheduleTarget`: a schedule target, by what it pages - whoever is
    /// on call (the schedule), whoever is on call next (the schedule, noted),
    /// or everyone in it (those people, by name). Each of them can be meant of
    /// one rota of the schedule alone.
    fn add_schedule_target(&mut self, level: &mut ImportedPolicyLevel, target: &Value) {
        let schedule_id = as_string(field(target, "id"));
        let mode = as_string(field(target, "schedule_mode")).to_lowercase();
        let rota_id = as_string(field(target, "selected_rota_id"));
        if schedule_id.is_empty() {
            return;
        }
        let schedule = self
            .schedules
            .iter()
            .find(|candidate| candidate.source_id == schedule_id);
        // The rotations it is about, of those the schedule has.
        let is_of_one_rota = mode.ends_with("_for_rota") && !rota_id.is_empty();
        let rotations: Vec<&ImportedRotation> = schedule
            .iter()
            .flat_map(|schedule| &schedule.rotations)
            .filter(|rotation| {
                !is_of_one_rota || rotation.key.split(':').next() == Some(rota_id.as_str())
            })
            .collect();
        if schedule.is_some() && (mode == "all_users" || mode == "all_users_for_rota") {
            for rotation in rotations {
                level
                    .person_source_ids
                    .extend(rotation.participant_source_ids.iter().cloned());
            }
            return;
        }
        if mode == "next_on_call" || mode == "next_on_call_for_rota" {
            self.note_once(note(NoteCode::PolicyNextOnCall));
        }
        let is_paged_whole = level.schedule_source_ids.contains(&schedule_id)
            && !level.rotation_keys_by_schedule.contains_key(&schedule_id);
        if is_paged_whole {
            return;
        }
        if schedule.is_some_and(|schedule| rotations.len() < schedule.rotations.len()) {
            let keys = level
                .rotation_keys_by_schedule
                .entry(schedule_id.clone())
                .or_default();
            if rotations.is_empty() {
                // One the schedule does not have: the preview says what is paged instead.
                keys.push(rota_id);
            } else {
                keys.extend(rotations.iter().map(|rotation| rotation.key.clone()));
            }
        } else {
            level.rotation_keys_by_schedule.remove(&schedule_id);
        }
        level.schedule_source_ids.push(schedule_id);
    }
}

/// `readServices`: services are the catalog's entries of every catalog type
/// incident.io files under "service". An archived entry is left out.
async fn read_services(
    client: &mut ToolImportHttpClient,
    notes: &mut Vec<ToolImportNote>,
) -> Result<Vec<ImportedService>, ReadError> {
    let body = client.get_json("/v3/catalog_types", &[]).await?;
    let mut services = Vec::new();
    let mut has_more = false;
    let service_types = as_array(field(&body, "catalog_types"))
        .iter()
        .filter(|catalog_type| {
            as_array(field(catalog_type, "categories"))
                .iter()
                .any(|category| as_string(category).to_lowercase() == "service")
        });
    for catalog_type in service_types {
        let type_id = as_string(field(catalog_type, "id"));
        if type_id.is_empty() {
            continue;
        }
        let (records, more) = read_paged(
            client,
            "/v3/catalog_entries",
            "catalog_entries",
            OPTION_PAGE_SIZE,
            &[("catalog_type_id", type_id)],
        )
        .await?;
        has_more = has_more || more;
        for entry in &records {
            let source_id = as_string(field(entry, "id"));
            if source_id.is_empty() || !as_string(field(entry, "archived_at")).is_empty() {
                continue;
            }
            services.push(ImportedService {
                name: clean_name(field(entry, "name"), &source_id),
                description: None,
                owner_team_source_ids: Vec::new(),
                is_enabled: None,
                notes: Vec::new(),
                source_id,
            });
        }
        if services.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            has_more = true;
            break;
        }
    }
    Ok(cap_records(Kind::Service, services, notes, has_more))
}

/// `asNumber(record.rank) || 0`.
fn rank_of(record: &Value) -> f64 {
    as_number(field(record, "rank")).unwrap_or(0.0)
}

async fn read_severities(
    client: &mut ToolImportHttpClient,
) -> Result<Vec<ImportedIncidentSeverity>, ReadError> {
    let body = client.get_json("/v1/severities", &[]).await?;
    let mut severities: Vec<&Value> = as_array(field(&body, "severities"))
        .iter()
        .filter(|severity| !as_string(field(severity, "id")).is_empty())
        .collect();
    // incident.io ranks the least severe lowest; OneUptime orders the most severe first.
    severities.sort_by(|first, second| {
        rank_of(second)
            .partial_cmp(&rank_of(first))
            .unwrap_or(Ordering::Equal)
    });
    Ok(severities
        .iter()
        .zip(1_i64..)
        .map(|(severity, order)| {
            let source_id = as_string(field(severity, "id"));
            ImportedIncidentSeverity {
                name: clean_name(field(severity, "name"), &source_id),
                description: clean_description(field(severity, "description")),
                order,
                notes: Vec::new(),
                source_id,
            }
        })
        .collect())
}

async fn read_statuses(
    client: &mut ToolImportHttpClient,
) -> Result<Vec<ImportedIncidentState>, ReadError> {
    let body = client.get_json("/v1/incident_statuses", &[]).await?;
    let mut statuses: Vec<&Value> = as_array(field(&body, "incident_statuses"))
        .iter()
        .filter(|status| !as_string(field(status, "id")).is_empty())
        .collect();
    statuses.sort_by(|first, second| {
        rank_of(first)
            .partial_cmp(&rank_of(second))
            .unwrap_or(Ordering::Equal)
    });
    Ok(statuses
        .iter()
        .zip(1_i64..)
        .map(|(status, order)| {
            let source_id = as_string(field(status, "id"));
            let category = as_string(field(status, "category")).to_lowercase();
            ImportedIncidentState {
                name: clean_name(field(status, "name"), &source_id),
                description: clean_description(field(status, "description")),
                kind: to_state_kind(&category),
                source_category: category,
                order,
                notes: Vec::new(),
                source_id,
            }
        })
        .collect())
}

async fn read_roles(
    client: &mut ToolImportHttpClient,
) -> Result<Vec<ImportedIncidentRole>, ReadError> {
    let body = client.get_json("/v2/incident_roles", &[]).await?;
    Ok(as_array(field(&body, "incident_roles"))
        .iter()
        .filter(|role| !as_string(field(role, "id")).is_empty())
        .map(|role| {
            let source_id = as_string(field(role, "id"));
            ImportedIncidentRole {
                name: clean_name(field(role, "name"), &source_id),
                description: clean_description(field(role, "description"))
                    .or_else(|| clean_description(field(role, "instructions"))),
                kind: match as_string(field(role, "role_type")).to_lowercase().as_str() {
                    "lead" => ImportedIncidentRoleKind::Lead,
                    "reporter" => ImportedIncidentRoleKind::Reporter,
                    _ => ImportedIncidentRoleKind::Custom,
                },
                notes: Vec::new(),
                source_id,
            }
        })
        .collect())
}

/// `asNumber(option.sort_key) || 0`.
fn sort_key_of(option: &Value) -> f64 {
    as_number(field(option, "sort_key")).unwrap_or(0.0)
}

async fn read_custom_fields(
    client: &mut ToolImportHttpClient,
) -> Result<Vec<ImportedIncidentCustomField>, ReadError> {
    let body = client.get_json("/v2/custom_fields", &[]).await?;
    let mut custom_fields = Vec::new();
    for custom_field in as_array(field(&body, "custom_fields")) {
        let source_id = as_string(field(custom_field, "id"));
        if source_id.is_empty() {
            continue;
        }
        let field_type =
            to_custom_field_type(&as_string(field(custom_field, "field_type")).to_lowercase());
        let is_from_catalog = !as_string(field(custom_field, "catalog_type_id")).is_empty();
        let mut notes = Vec::new();
        let mut options: Vec<String> = Vec::new();
        if !is_from_catalog && matches!(field_type, Some("Dropdown" | "MultiSelectDropdown")) {
            let (records, _) = read_paged(
                client,
                "/v1/custom_field_options",
                "custom_field_options",
                OPTION_PAGE_SIZE,
                &[("custom_field_id", source_id.clone())],
            )
            .await?;
            let mut sorted: Vec<&Value> = records.iter().collect();
            sorted.sort_by(|first, second| {
                sort_key_of(first)
                    .partial_cmp(&sort_key_of(second))
                    .unwrap_or(Ordering::Equal)
            });
            options = unique_strings(
                sorted
                    .iter()
                    .map(|option| as_string(field(option, "value"))),
            );
            if options.len() > TOOL_IMPORT_MAX_CUSTOM_FIELD_OPTIONS {
                notes.push(note_with(
                    NoteCode::CustomFieldOptionsTrimmed,
                    [(
                        "count",
                        NoteValue::from(TOOL_IMPORT_MAX_CUSTOM_FIELD_OPTIONS),
                    )],
                ));
                options.truncate(TOOL_IMPORT_MAX_CUSTOM_FIELD_OPTIONS);
            }
        }
        custom_fields.push(ImportedIncidentCustomField {
            name: clean_name(field(custom_field, "name"), &source_id),
            description: clean_description(field(custom_field, "description")),
            field_type: field_type.map(str::to_string),
            options,
            is_from_catalog,
            notes,
            source_id,
        });
    }
    Ok(custom_fields)
}

/// `toStateKind`: what OneUptime makes of an incident status of `category`
/// (incident.io's word, lowercase) - where incidents start, one of the states
/// they are worked in, where they end, or one OneUptime does not need.
pub fn to_state_kind(category: &str) -> ImportedIncidentStateKind {
    match category {
        "triage" => ImportedIncidentStateKind::Created,
        "live" | "active" | "paused" => ImportedIncidentStateKind::InProgress,
        "closed" => ImportedIncidentStateKind::Resolved,
        _ => ImportedIncidentStateKind::NotNeeded,
    }
}

/// `toCustomFieldType`: OneUptime's custom field type (`CustomFieldType`)
/// for an incident.io field type (lowercase), or none for a type OneUptime
/// has no field for - a type incident.io adds later is not guessed.
pub fn to_custom_field_type(field_type: &str) -> Option<&'static str> {
    match field_type {
        "single_select" => Some("Dropdown"),
        "multi_select" => Some("MultiSelectDropdown"),
        "text" | "link" => Some("Text"),
        "numeric" => Some("Number"),
        _ => None,
    }
}

/// The incident.io adapter against a fixture incident.io (`IncidentIoAdapter.test.ts`).
///
/// The fixture answers in the shapes of incident.io's OpenAPI definition. The
/// tests check what an organisation becomes in OneUptime's words - people,
/// teams, rotations with concurrent layers and working intervals, escalation
/// paths with delays, branches and repeats, severities, statuses, roles,
/// custom fields and the catalog's services - and how the read holds up when
/// the key is refused, a list is forbidden, or incident.io rate limits.
/// Nothing here reaches a real incident.io.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::adapters::fixture_api::{
        answer_with, context, json, json_status, json_with_headers, response, FixtureApi,
    };
    use crate::tool_import::adapters::incident_io_fixtures::{
        incident_io_api, incident_io_error, incident_io_users, page, AFFECTED_AREA_FIELD_ID,
        CHANNEL_ONLY_PATH_ID, CUSTOMERS_FIELD_ID, DAN_ID, IMPACT_FIELD_ID, INCIDENT_IO_KEY,
        LISA_ID, MARTHA_ID, PLATFORM_TEAM_ID, PRIMARY_ROTATION_ID, PRIMARY_SCHEDULE_ID, RORY_ID,
        SUPPORT_ROTATION_ID, SUPPORT_SCHEDULE_ID, TEAM_FIELD_ID, TEMPLATED_PATH_ID,
        TICKET_FIELD_ID, URGENT_PATH_ID,
    };
    use crate::tool_import::catalog::{ToolImportCredentials, INCIDENT_IO_HOST};
    use serde_json::json as value;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// 2026-10-08T12:00:00Z, the tests' now.
    const NOW_MS: i64 = 1_791_460_800_000;

    fn settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::IncidentIo,
            credentials: ToolImportCredentials {
                api_key: INCIDENT_IO_KEY.to_string(),
                ..ToolImportCredentials::default()
            },
            region: String::new(),
        }
    }

    /// Node's `read(api)`: the organisation, read through `api` at `NOW_MS`.
    async fn read_from(api: &Arc<FixtureApi>) -> Result<ToolImportSnapshot, String> {
        let (context, _) = context(api, NOW_MS);
        read(&settings(), &context)
            .await
            .map_err(|error| error.message().to_string())
    }

    /// The organisation, with `/v2/schedules` answering one schedule of `rotations`.
    fn with_one_schedule(id: &str, name: &str, rotations: Value) -> Arc<FixtureApi> {
        let api = incident_io_api();
        api.route(
            "/v2/schedules",
            vec![json(page(
                "schedules",
                vec![value!({
                    "id": id,
                    "name": name,
                    "timezone": "UTC",
                    "team_ids": [],
                    "config": { "rotations": rotations }
                })],
                None,
            ))],
        );
        api
    }

    fn schedule_of<'s>(
        snapshot: &'s ToolImportSnapshot,
        id: &str,
    ) -> Result<&'s ImportedSchedule, String> {
        snapshot
            .schedules
            .iter()
            .find(|schedule| schedule.source_id == id)
            .ok_or_else(|| format!("no schedule {id}"))
    }

    fn policy_of<'s>(
        snapshot: &'s ToolImportSnapshot,
        id: &str,
    ) -> Result<&'s ImportedPolicy, String> {
        snapshot
            .policies
            .iter()
            .find(|policy| policy.source_id == id)
            .ok_or_else(|| format!("no policy {id}"))
    }

    fn codes(notes: &[ToolImportNote]) -> Vec<NoteCode> {
        notes.iter().map(|item| item.code).collect()
    }

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|id| (*id).to_string()).collect()
    }

    fn person(source_id: &str, name: &str, email: &str, is_active: bool) -> ImportedPerson {
        ImportedPerson {
            source_id: source_id.to_string(),
            name: name.to_string(),
            email: Some(email.to_string()),
            is_active,
            notes: Vec::new(),
        }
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

    // ---- What an incident.io organisation becomes.

    #[tokio::test]
    async fn the_organisation_is_named_from_the_keys_dashboard_address() -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        assert_eq!(snapshot.account_name.as_deref(), Some("acme"));
        Ok(())
    }

    #[tokio::test]
    async fn without_a_dashboard_address_the_organisation_is_the_keys_name() -> TestResult {
        let api = incident_io_api();
        api.route(
            "/v1/identity",
            vec![json(
                value!({ "identity": { "name": "OneUptime import", "roles": ["viewer"] } }),
            )],
        );
        let snapshot = read_from(&api).await?;
        assert_eq!(snapshot.account_name.as_deref(), Some("OneUptime import"));
        Ok(())
    }

    #[tokio::test]
    async fn people_keep_their_id_and_name_with_a_lowercase_email_and_someone_deactivated_reads_as_inactive(
    ) -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        assert_eq!(
            snapshot.people,
            vec![
                person(LISA_ID, "Lisa Karlin Curtis", "lisa@incident.io", true),
                person(MARTHA_ID, "Martha Lambert", "martha@incident.io", true),
                person(RORY_ID, "Rory Bain", "rory@incident.io", true),
                person(DAN_ID, "Dan Gone", "dan@incident.io", false),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn teams_keep_the_members_that_are_people_of_the_organisation() -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        assert_eq!(
            snapshot.teams,
            vec![ImportedTeam {
                source_id: PLATFORM_TEAM_ID.to_string(),
                name: "Platform".to_string(),
                description: None,
                member_source_ids: ids(&[LISA_ID, RORY_ID]),
                notes: Vec::new(),
            }]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_rotation_with_two_layers_is_two_lines_of_turns_each_taking_the_next_people_in_the_list(
    ) -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let schedule = schedule_of(&snapshot, PRIMARY_SCHEDULE_ID)?;
        assert_eq!(schedule.timezone, "Europe/London");
        assert_eq!(schedule.owner_team_source_ids, ids(&[PLATFORM_TEAM_ID]));
        assert!(
            schedule.notes.contains(&note_with(
                NoteCode::RotationLayers,
                [
                    ("rotation", NoteValue::from("Primary rota")),
                    ("count", NoteValue::from(2_usize)),
                ],
            )),
            "{:?}",
            schedule.notes
        );
        let lines: Vec<(String, String, Vec<String>)> = schedule
            .rotations
            .iter()
            .map(|rotation| {
                (
                    rotation.key.clone(),
                    rotation.name.clone(),
                    rotation.participant_source_ids.clone(),
                )
            })
            .collect();
        assert_eq!(
            lines,
            vec![
                (
                    format!("{PRIMARY_ROTATION_ID}:primary"),
                    "Primary rota (Primary)".to_string(),
                    // Turn 1: Lisa and Martha; turn 2: Rory and Lisa; turn 3: Martha and Rory.
                    ids(&[LISA_ID, RORY_ID, MARTHA_ID]),
                ),
                (
                    format!("{PRIMARY_ROTATION_ID}:secondary"),
                    "Primary rota (Secondary)".to_string(),
                    ids(&[MARTHA_ID, LISA_ID, RORY_ID]),
                ),
            ]
        );
        for rotation in &schedule.rotations {
            assert_eq!(rotation.starts_at, "2024-05-06T09:00:00.000Z");
            assert_eq!(rotation.interval_type, "Week");
            assert_eq!(rotation.interval_count, 1);
            assert!(rotation.restriction.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_version_of_a_rotation_in_effect_now_is_brought_over_and_a_change_scheduled_for_later_is_noted(
    ) -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let rotation = schedule_of(&snapshot, PRIMARY_SCHEDULE_ID)?
            .rotations
            .first()
            .ok_or("a rotation")?;
        assert!(
            rotation.notes.contains(&note_with(
                NoteCode::RotationScheduledChange,
                [
                    ("rotation", NoteValue::from("Primary rota")),
                    ("date", NoteValue::from("2099-01-01T09:00:00.000Z")),
                ],
            )),
            "{:?}",
            rotation.notes
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_rotation_whose_only_version_starts_later_is_brought_over_as_it_will_be_with_a_note(
    ) -> TestResult {
        let api = with_one_schedule(
            "s-future",
            "Future",
            value!([{
                "id": "r-future",
                "name": "Later",
                "effective_from": "2099-03-01T00:00:00Z",
                "handover_start_at": "2099-03-01T00:00:00Z",
                "handovers": [{ "interval": 1, "interval_type": "daily" }],
                "layers": [{ "id": "l", "name": "Layer 1" }],
                "users": [{ "id": LISA_ID, "name": "Lisa" }],
                "working_intervals": []
            }]),
        );
        let snapshot = read_from(&api).await?;
        let rotation = snapshot
            .schedules
            .first()
            .and_then(|schedule| schedule.rotations.first())
            .ok_or("a rotation")?;
        assert_eq!(
            rotation.notes,
            vec![note_with(
                NoteCode::RotationNotStarted,
                [
                    ("rotation", NoteValue::from("Later")),
                    ("date", NoteValue::from("2099-03-01T00:00:00.000Z")),
                ],
            )]
        );
        assert_eq!(rotation.interval_type, "Day");
        Ok(())
    }

    #[tokio::test]
    async fn working_intervals_on_some_days_are_weekly_windows_and_uneven_handovers_are_noted(
    ) -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let rotation = schedule_of(&snapshot, SUPPORT_SCHEDULE_ID)?
            .rotations
            .first()
            .ok_or("a rotation")?;
        assert_eq!(rotation.key, SUPPORT_ROTATION_ID);
        assert_eq!(rotation.interval_type, "Day");
        assert_eq!(rotation.interval_count, 1);
        assert_eq!(rotation.participant_source_ids, ids(&[MARTHA_ID, DAN_ID]));
        assert_eq!(codes(&rotation.notes), vec![NoteCode::RotationUnevenShifts]);
        assert_eq!(
            rotation.restriction,
            Some(ImportedRestriction::Weekly {
                windows: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"]
                    .iter()
                    .map(|day| window(day, "09:00", day, "17:00"))
                    .collect(),
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_same_hours_on_all_seven_days_are_a_daily_window_and_an_interval_past_midnight_ends_the_next_day(
    ) -> TestResult {
        let every_day: Vec<Value> = [
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
        ]
        .iter()
        .map(|weekday| value!({ "weekday": weekday, "start_time": "08:00", "end_time": "20:00" }))
        .collect();
        let api = with_one_schedule(
            "s-hours",
            "Hours",
            value!([
                {
                    "id": "r-day",
                    "name": "Every day",
                    "handover_start_at": "2026-01-05T08:00:00Z",
                    "handovers": [{ "interval": 1, "interval_type": "weekly" }],
                    "layers": [{ "id": "l", "name": "Layer 1" }],
                    "users": [{ "id": LISA_ID, "name": "Lisa" }],
                    "working_intervals": every_day
                },
                {
                    "id": "r-night",
                    "name": "Nights",
                    "handover_start_at": "2026-01-05T08:00:00Z",
                    "handovers": [{ "interval": 1, "interval_type": "weekly" }],
                    "layers": [{ "id": "l", "name": "Layer 1" }],
                    "users": [{ "id": RORY_ID, "name": "Rory" }],
                    "working_intervals": [
                        { "weekday": "friday", "start_time": "22:00", "end_time": "06:00" },
                        { "weekday": "saturday", "start_time": "18:00", "end_time": "00:00" }
                    ]
                }
            ]),
        );
        let snapshot = read_from(&api).await?;
        let schedule = snapshot.schedules.first().ok_or("a schedule")?;
        let restrictions: Vec<Option<ImportedRestriction>> = schedule
            .rotations
            .iter()
            .map(|rotation| rotation.restriction.clone())
            .collect();
        assert_eq!(
            restrictions,
            vec![
                Some(ImportedRestriction::Daily {
                    start_time: "08:00".to_string(),
                    end_time: "20:00".to_string(),
                }),
                Some(ImportedRestriction::Weekly {
                    windows: vec![
                        window("Friday", "22:00", "Saturday", "06:00"),
                        window("Saturday", "18:00", "Sunday", "00:00"),
                    ],
                }),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_escalation_paths_levels_delays_branch_and_repeat_become_levels_and_a_repeat_count(
    ) -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let policy = policy_of(&snapshot, URGENT_PATH_ID)?;
        assert_eq!(policy.name, "Urgent Support");
        assert_eq!(policy.owner_team_source_ids, ids(&[PLATFORM_TEAM_ID]));
        assert_eq!(policy.repeat_times, 3);
        assert_eq!(policy.is_unreadable, Some(false));
        assert_eq!(
            policy.levels,
            vec![
                // Five minutes to acknowledge, plus the two-minute delay after it.
                ImportedPolicyLevel {
                    escalate_after_minutes: 7.0,
                    person_source_ids: Vec::new(),
                    team_source_ids: Vec::new(),
                    schedule_source_ids: ids(&[PRIMARY_SCHEDULE_ID]),
                    rotation_keys_by_schedule: BTreeMap::new(),
                },
                // The first branch: Rory, and everyone in the Support schedule.
                ImportedPolicyLevel {
                    escalate_after_minutes: 15.0,
                    person_source_ids: ids(&[RORY_ID, MARTHA_ID, DAN_ID]),
                    team_source_ids: Vec::new(),
                    schedule_source_ids: Vec::new(),
                    rotation_keys_by_schedule: BTreeMap::new(),
                },
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_level_for_one_rota_names_the_rotations_it_pages() -> TestResult {
        let rota = |id: &str, name: &str, layers: &[&str]| {
            value!({
                "id": id,
                "name": name,
                "handover_start_at": "2026-01-05T08:00:00Z",
                "handovers": [{ "interval": 1, "interval_type": "weekly" }],
                "layers": layers
                    .iter()
                    .map(|layer| value!({ "id": layer, "name": layer }))
                    .collect::<Vec<_>>(),
                "users": [
                    { "id": LISA_ID, "name": "Lisa" },
                    { "id": RORY_ID, "name": "Rory" }
                ],
                "working_intervals": []
            })
        };
        let api = with_one_schedule(
            "s-platform",
            "Platform",
            value!([
                rota("r-primary", "Primary", &["l1"]),
                rota("r-secondary", "Secondary", &["l1", "l2"])
            ]),
        );
        let target = |mode: &str, rota: Option<&str>| {
            let mut target = value!({
                "type": "schedule", "id": "s-platform", "schedule_mode": mode, "urgency": "high"
            });
            if let Some(rota) = rota {
                target["selected_rota_id"] = value!(rota);
            }
            target
        };
        let level = |targets: Vec<Value>| {
            value!({
                "id": "n", "type": "level",
                "level": { "targets": targets, "time_to_ack_seconds": 300 }
            })
        };
        api.route(
            "/v2/escalation_paths",
            vec![json(page(
                "escalation_paths",
                vec![value!({
                    "id": "p-rotas",
                    "name": "By rota",
                    "kind": "standalone",
                    "team_ids": [],
                    "path": [
                        level(vec![target("currently_on_call_for_rota", Some("r-primary"))]),
                        level(vec![target("next_on_call_for_rota", Some("r-secondary"))]),
                        level(vec![target("currently_on_call", None)]),
                        level(vec![
                            target("currently_on_call_for_rota", Some("r-primary")),
                            target("currently_on_call", None),
                            target("currently_on_call_for_rota", Some("r-secondary"))
                        ]),
                        level(vec![target("currently_on_call_for_rota", Some("r-gone"))]),
                        level(vec![target("all_users_for_rota", Some("r-primary"))])
                    ]
                })],
                None,
            ))],
        );
        let snapshot = read_from(&api).await?;
        let policy = policy_of(&snapshot, "p-rotas")?;
        assert_eq!(codes(&policy.notes), vec![NoteCode::PolicyNextOnCall]);
        let paged: Vec<(Vec<String>, Vec<String>)> = policy
            .levels
            .iter()
            .map(|level| {
                (
                    level.schedule_source_ids.clone(),
                    level
                        .rotation_keys_by_schedule
                        .get("s-platform")
                        .cloned()
                        .unwrap_or_default(),
                )
            })
            .collect();
        let schedule = ids(&["s-platform"]);
        assert_eq!(
            paged,
            vec![
                (schedule.clone(), ids(&["r-primary"])),
                (schedule.clone(), ids(&["r-secondary:l1", "r-secondary:l2"])),
                // The whole schedule, also where one of its rotas is named beside it.
                (schedule.clone(), Vec::new()),
                (schedule.clone(), Vec::new()),
                (schedule, ids(&["r-gone"])),
                (Vec::new(), Vec::new()),
            ]
        );
        assert_eq!(
            policy.levels.last().map(|level| &level.person_source_ids),
            Some(&ids(&[LISA_ID, RORY_ID]))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_level_for_the_only_rota_of_a_schedule_pages_the_schedule() -> TestResult {
        let api = with_one_schedule(
            "s-platform",
            "Platform",
            value!([{
                "id": "r-primary",
                "name": "Primary",
                "handover_start_at": "2026-01-05T08:00:00Z",
                "handovers": [{ "interval": 1, "interval_type": "weekly" }],
                "layers": [{ "id": "l1", "name": "Layer 1" }],
                "users": [{ "id": LISA_ID, "name": "Lisa" }],
                "working_intervals": []
            }]),
        );
        api.route(
            "/v2/escalation_paths",
            vec![json(page(
                "escalation_paths",
                vec![value!({
                    "id": "p-rota",
                    "name": "By rota",
                    "kind": "standalone",
                    "team_ids": [],
                    "path": [{
                        "id": "n", "type": "level",
                        "level": {
                            "targets": [{
                                "type": "schedule",
                                "id": "s-platform",
                                "schedule_mode": "currently_on_call_for_rota",
                                "selected_rota_id": "r-primary"
                            }]
                        }
                    }]
                })],
                None,
            ))],
        );
        let snapshot = read_from(&api).await?;
        let level = policy_of(&snapshot, "p-rota")?
            .levels
            .first()
            .ok_or("a level")?;
        assert_eq!(level.schedule_source_ids, ids(&["s-platform"]));
        assert_eq!(level.rotation_keys_by_schedule, BTreeMap::new());
        Ok(())
    }

    #[tokio::test]
    async fn what_an_escalation_path_cannot_carry_over_exactly_is_noted_once_each() -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let policy = policy_of(&snapshot, URGENT_PATH_ID)?;
        assert_eq!(
            policy.notes,
            vec![
                note(NoteCode::PolicyChannelStep),
                note_with(
                    NoteCode::PolicyBranch,
                    [("condition", NoteValue::from("Alert priority"))],
                ),
                note(NoteCode::PolicyRoundRobin),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_path_built_from_a_template_cannot_be_read_and_one_that_only_posts_to_a_channel_pages_nobody(
    ) -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let templated = policy_of(&snapshot, TEMPLATED_PATH_ID)?;
        assert_eq!(templated.is_unreadable, Some(true));
        assert!(templated.levels.is_empty());
        let channel_only = policy_of(&snapshot, CHANNEL_ONLY_PATH_ID)?;
        assert_eq!(channel_only.is_unreadable, Some(false));
        assert!(channel_only.levels.is_empty());
        assert_eq!(channel_only.notes, vec![note(NoteCode::PolicyChannelStep)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_repeat_from_a_later_level_a_hand_over_to_another_path_the_next_person_on_call_and_a_working_hours_wait_are_noted(
    ) -> TestResult {
        let api = incident_io_api();
        api.route(
            "/v2/escalation_paths",
            vec![json(page(
                "escalation_paths",
                vec![value!({
                    "id": "p-odd",
                    "name": "Odd",
                    "kind": "standalone",
                    "team_ids": [],
                    "path": [
                        {
                            "id": "n1",
                            "type": "delay",
                            "delay": {
                                "delay_seconds": 600,
                                "delay_interval_condition": "active",
                                "delay_weekday_interval_config_id": "wh"
                            }
                        },
                        {
                            "id": "n2",
                            "type": "level",
                            "level": {
                                "targets": [{
                                    "id": PRIMARY_SCHEDULE_ID,
                                    "type": "schedule",
                                    "schedule_mode": "next_on_call",
                                    "urgency": "high"
                                }],
                                "time_to_ack_seconds": 61,
                                "retry_config": { "attempts": 3, "interval_seconds": 300 }
                            }
                        },
                        {
                            "id": "n3",
                            "type": "level",
                            "level": { "targets": [{ "id": LISA_ID, "type": "user", "urgency": "high" }] }
                        },
                        {
                            "id": "n4",
                            "type": "escalation_path",
                            "escalation_path": { "escalation_path_id": URGENT_PATH_ID }
                        },
                        { "id": "n5", "type": "repeat", "repeat": { "repeat_times": 2, "to_node": "n3" } }
                    ]
                })],
                None,
            ))],
        );
        let snapshot = read_from(&api).await?;
        let policy = snapshot.policies.first().ok_or("a policy")?;
        let minutes: Vec<f64> = policy
            .levels
            .iter()
            .map(|level| level.escalate_after_minutes)
            .collect();
        assert_eq!(minutes, vec![2.0, 30.0]);
        assert_eq!(
            codes(&policy.notes),
            vec![
                NoteCode::PolicyWorkingHours,
                NoteCode::PolicyLevelRepeats,
                NoteCode::PolicyNextOnCall,
                NoteCode::PolicyHandsOver,
                NoteCode::PolicyRepeatsFromLater,
                NoteCode::PolicyFirstStepWaits,
            ]
        );
        assert_eq!(policy.repeat_times, 2);
        Ok(())
    }

    #[test]
    fn a_path_that_waits_first_waits_again_each_time_it_repeats() {
        let people = PeopleIndex::new(&[]);
        let delay = |id: &str, seconds: i64| value!({ "id": id, "type": "delay", "delay": { "delay_seconds": seconds } });
        let level = |id: &str, seconds: i64| value!({ "id": id, "type": "level", "level": { "time_to_ack_seconds": seconds } });
        // Pages ten minutes after the alert, and five minutes later somebody else.
        let repeated_from = |to_node: &str| {
            let repeat = value!({ "repeat_times": 2, "to_node": to_node });
            let path = PathFlattener::new(&people, &[]).flatten(&[
                delay("n1", 420),
                delay("n2", 180),
                level("n3", 300),
                level("n4", 900),
                value!({ "id": "n5", "type": "repeat", "repeat": repeat }),
            ]);
            let waits = path.levels.iter().map(|level| level.escalate_after_minutes);
            (waits.collect::<Vec<_>>(), codes(&path.notes))
        };
        let first_step_waits = vec![NoteCode::PolicyFirstStepWaits];
        for (to_node, last_wait) in [("n1", 25.0), ("n2", 18.0), ("n3", 15.0)] {
            assert_eq!(
                repeated_from(to_node),
                (vec![5.0, last_wait], first_step_waits.clone()),
                "{to_node}"
            );
        }
        // OneUptime has no repeat from a later step: it says so, and waits what the level does.
        assert_eq!(
            repeated_from("n4"),
            (
                vec![5.0, 15.0],
                vec![
                    NoteCode::PolicyRepeatsFromLater,
                    NoteCode::PolicyFirstStepWaits
                ]
            )
        );
    }

    #[tokio::test]
    async fn severities_are_ordered_most_severe_first() -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let severities: Vec<(&str, i64)> = snapshot
            .incident_severities
            .iter()
            .map(|severity| (severity.name.as_str(), severity.order))
            .collect();
        assert_eq!(
            severities,
            vec![("Critical", 1), ("Major", 2), ("Minor", 3)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn statuses_say_whether_oneuptime_starts_works_or_ends_an_incident_in_them() -> TestResult
    {
        let snapshot = read_from(&incident_io_api()).await?;
        let states: Vec<(&str, ImportedIncidentStateKind, &str)> = snapshot
            .incident_states
            .iter()
            .map(|state| {
                (
                    state.name.as_str(),
                    state.kind,
                    state.source_category.as_str(),
                )
            })
            .collect();
        assert_eq!(
            states,
            vec![
                ("Triage", ImportedIncidentStateKind::Created, "triage"),
                (
                    "Investigating",
                    ImportedIncidentStateKind::InProgress,
                    "live"
                ),
                ("Fixing", ImportedIncidentStateKind::InProgress, "live"),
                (
                    "Post-incident",
                    ImportedIncidentStateKind::NotNeeded,
                    "learning"
                ),
                ("Closed", ImportedIncidentStateKind::Resolved, "closed"),
                ("Declined", ImportedIncidentStateKind::NotNeeded, "declined"),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn roles_keep_their_kind_and_a_role_without_a_description_takes_its_instructions(
    ) -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        let roles: Vec<(&str, ImportedIncidentRoleKind, Option<&str>)> = snapshot
            .incident_roles
            .iter()
            .map(|role| (role.name.as_str(), role.kind, role.description.as_deref()))
            .collect();
        assert_eq!(
            roles,
            vec![
                (
                    "Incident Lead",
                    ImportedIncidentRoleKind::Lead,
                    Some("The person currently coordinating the incident"),
                ),
                (
                    "Reporter",
                    ImportedIncidentRoleKind::Reporter,
                    Some("The person who reported the incident"),
                ),
                (
                    "Communications Lead",
                    ImportedIncidentRoleKind::Custom,
                    Some("Keep customers informed"),
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn custom_fields_get_oneuptimes_type_and_a_dropdown_its_options_in_their_order(
    ) -> TestResult {
        let api = incident_io_api();
        let snapshot = read_from(&api).await?;
        let by_id = |id: &str| {
            snapshot
                .incident_custom_fields
                .iter()
                .find(|candidate| candidate.source_id == id)
                .ok_or_else(|| format!("no custom field {id}"))
        };
        let affected_area = by_id(AFFECTED_AREA_FIELD_ID)?;
        assert_eq!(affected_area.field_type.as_deref(), Some("Dropdown"));
        assert_eq!(affected_area.options, ids(&["Product", "Billing"]));
        assert!(!affected_area.is_from_catalog);
        let customers = by_id(CUSTOMERS_FIELD_ID)?;
        assert_eq!(customers.field_type.as_deref(), Some("MultiSelectDropdown"));
        assert_eq!(customers.options, ids(&["Acme"]));
        assert_eq!(by_id(TICKET_FIELD_ID)?.field_type.as_deref(), Some("Text"));
        assert_eq!(
            by_id(IMPACT_FIELD_ID)?.field_type.as_deref(),
            Some("Number")
        );
        let team = by_id(TEAM_FIELD_ID)?;
        assert!(team.is_from_catalog);
        assert!(team.options.is_empty());

        // A field whose choices come from the catalog has no options to read.
        let asked: Vec<Option<String>> = api
            .calls_to("/v1/custom_field_options")
            .iter()
            .map(|url| FixtureApi::query_of(url, "custom_field_id"))
            .collect();
        assert_eq!(
            asked,
            vec![
                Some(AFFECTED_AREA_FIELD_ID.to_string()),
                Some(CUSTOMERS_FIELD_ID.to_string()),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn services_are_the_catalogs_service_entries_archived_ones_left_out() -> TestResult {
        let api = incident_io_api();
        let snapshot = read_from(&api).await?;
        let names: Vec<&str> = snapshot
            .services
            .iter()
            .map(|service| service.name.as_str())
            .collect();
        assert_eq!(names, vec!["API", "Web app"]);
        assert_eq!(api.calls_to("/v3/catalog_entries").len(), 1);
        Ok(())
    }

    // ---- The requests it makes.

    #[tokio::test]
    async fn every_request_goes_to_api_incident_io_with_the_bearer_key() -> TestResult {
        let api = incident_io_api();
        read_from(&api).await?;
        let requests = api.requests();
        assert!(!requests.is_empty());
        let bearer = format!("Bearer {INCIDENT_IO_KEY}");
        for request in &requests {
            let url = url::Url::parse(&request.url)?;
            assert_eq!(url.host_str(), Some(INCIDENT_IO_HOST), "{}", request.url);
            let authorization = request
                .headers
                .iter()
                .find(|(name, _)| name == "Authorization")
                .map(|(_, header)| header.as_str());
            assert_eq!(authorization, Some(bearer.as_str()), "{}", request.url);
        }
        Ok(())
    }

    #[tokio::test]
    async fn lists_are_followed_page_by_page_through_pagination_meta_after() -> TestResult {
        let api = incident_io_api();
        api.route(
            "/v2/users",
            vec![answer_with(|_, url| {
                let mut first = incident_io_users();
                let rest = first.split_off(2);
                if FixtureApi::query_of(url, "after").as_deref() == Some("cursor-2") {
                    response(page("users", rest, None), 200)
                } else {
                    response(page("users", first, Some("cursor-2")), 200)
                }
            })],
        );
        let snapshot = read_from(&api).await?;
        assert_eq!(snapshot.people.len(), 4);
        let afters: Vec<Option<String>> = api
            .calls_to("/v2/users")
            .iter()
            .map(|url| FixtureApi::query_of(url, "after"))
            .collect();
        assert_eq!(afters, vec![None, Some("cursor-2".to_string())]);
        Ok(())
    }

    #[tokio::test]
    async fn a_cursor_that_comes_back_again_ends_the_list_instead_of_looping() -> TestResult {
        let api = incident_io_api();
        api.route(
            "/v2/users",
            vec![json(page(
                "users",
                incident_io_users(),
                Some("same-cursor"),
            ))],
        );
        read_from(&api).await?;
        assert_eq!(api.calls_to("/v2/users").len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn escalation_paths_are_read_25_at_a_time_the_most_the_api_allows() -> TestResult {
        let api = incident_io_api();
        read_from(&api).await?;
        let calls = api.calls_to("/v2/escalation_paths");
        let first = calls.first().ok_or("a request for the escalation paths")?;
        assert_eq!(
            FixtureApi::query_of(first, "page_size").as_deref(),
            Some("25")
        );
        Ok(())
    }

    // ---- When incident.io says no.

    #[tokio::test]
    async fn a_refused_key_stops_the_read_before_anything_else_is_read() -> TestResult {
        let api = incident_io_api();
        api.route(
            "/v1/identity",
            vec![json_status(incident_io_error(401, "Invalid API key"), 401)],
        );
        let (context, _) = context(&api, NOW_MS);
        let error = read(&settings(), &context)
            .await
            .err()
            .ok_or("the read was refused")?;
        assert!(matches!(error, ReadError::Read(_)), "{error:?}");
        assert!(
            error
                .message()
                .contains("incident.io did not accept the API key"),
            "{}",
            error.message()
        );
        assert!(!error.message().contains(INCIDENT_IO_KEY));
        assert!(api.calls_to("/v2/users").is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_list_the_keys_roles_do_not_cover_is_a_note_and_the_rest_is_still_read() -> TestResult
    {
        let api = incident_io_api();
        api.route(
            "/v2/escalation_paths",
            vec![json_status(incident_io_error(403, "Missing scope"), 403)],
        );
        let snapshot = read_from(&api).await?;
        assert!(snapshot.policies.is_empty());
        assert_eq!(
            snapshot.notes,
            vec![note_with(
                NoteCode::CouldNotRead,
                [("kind", NoteValue::from(Kind::OnCallPolicy.as_str()))],
            )]
        );
        assert_eq!(snapshot.schedules.len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_key_that_may_read_none_of_the_lists_could_read_nothing() -> TestResult {
        let api = incident_io_api();
        for path in [
            "/v2/users",
            "/v3/teams",
            "/v2/schedules",
            "/v2/escalation_paths",
            "/v3/catalog_types",
            "/v1/severities",
            "/v1/incident_statuses",
            "/v2/incident_roles",
            "/v2/custom_fields",
        ] {
            api.route(
                path,
                vec![json_status(incident_io_error(403, "Missing scope"), 403)],
            );
        }
        let (context, _) = context(&api, NOW_MS);
        let error = read(&settings(), &context)
            .await
            .err()
            .ok_or("the read failed")?;
        assert_eq!(
            error,
            ReadError::Read(format!(
                "The API key could not read anything from incident.io. {KEY_ADVICE}"
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_429_waits_until_the_rate_limit_resets_then_reads_on() -> TestResult {
        let api = incident_io_api();
        let reset_at = (NOW_MS / 1000 + 20).to_string();
        api.route(
            "/v1/severities",
            vec![
                json_with_headers(
                    incident_io_error(429, "Rate limit reached"),
                    429,
                    &[
                        ("x-ratelimit-reset", reset_at.as_str()),
                        ("x-ratelimit-limit", "1200"),
                        ("x-ratelimit-remaining", "0"),
                    ],
                ),
                json(value!({ "severities": [] })),
            ],
        );
        let (mut context, pacer) = context(&api, NOW_MS);
        context.deadline_at_ms = NOW_MS + 60 * 60 * 1000;
        read(&settings(), &context)
            .await
            .map_err(|error| error.message().to_string())?;
        assert_eq!(pacer.waits(), vec![20_000]);
        Ok(())
    }

    #[tokio::test]
    async fn a_region_given_for_a_tool_with_one_api_is_refused() -> TestResult {
        let (context, _) = context(&incident_io_api(), NOW_MS);
        let settings = ReadSettings {
            region: "EU".to_string(),
            ..settings()
        };
        let error = read(&settings, &context)
            .await
            .err()
            .ok_or("the read was refused")?;
        assert!(matches!(error, ReadError::Read(_)), "{error:?}");
        Ok(())
    }

    #[tokio::test]
    async fn the_snapshot_never_holds_the_key() -> TestResult {
        let snapshot = read_from(&incident_io_api()).await?;
        assert!(!serde_json::to_string(&snapshot)?.contains(INCIDENT_IO_KEY));
        Ok(())
    }

    // ---- incident.io's words in OneUptime's.

    #[test]
    fn each_status_category_says_what_oneuptime_does_with_an_incident_in_it() {
        for (category, kind) in [
            ("triage", ImportedIncidentStateKind::Created),
            ("live", ImportedIncidentStateKind::InProgress),
            ("active", ImportedIncidentStateKind::InProgress),
            ("paused", ImportedIncidentStateKind::InProgress),
            ("closed", ImportedIncidentStateKind::Resolved),
            ("learning", ImportedIncidentStateKind::NotNeeded),
            ("declined", ImportedIncidentStateKind::NotNeeded),
            ("merged", ImportedIncidentStateKind::NotNeeded),
            ("canceled", ImportedIncidentStateKind::NotNeeded),
        ] {
            assert_eq!(to_state_kind(category), kind, "a {category} status");
        }
    }

    #[test]
    fn each_field_type_is_the_custom_field_type_oneuptime_gives_it() {
        for (field_type, custom_field_type) in [
            ("single_select", "Dropdown"),
            ("multi_select", "MultiSelectDropdown"),
            ("text", "Text"),
            ("link", "Text"),
            ("numeric", "Number"),
        ] {
            assert_eq!(
                to_custom_field_type(field_type),
                Some(custom_field_type),
                "a {field_type} field"
            );
        }
    }

    #[test]
    fn a_field_type_incident_io_adds_later_is_not_guessed() {
        assert!(to_custom_field_type("hologram").is_none());
    }
}
