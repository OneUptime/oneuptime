//! The preview (`ToolImportPlanner`): what each item a read found becomes in
//! the project - created, invited, matched to what the project has, brought
//! over before, or left out and why - from the snapshot, what the project
//! has, and what the person may create. Pure: worked out again on every
//! read of the preview, never stored.
//!
//! It plans the kinds of the tools OneUptime reads (people, teams, services,
//! on-call schedules and policies); the other kinds come only from tools
//! that are refused before they are read.

use super::schedule_rules::{
    group_rotations_into_schedules, group_source_id_key, is_group_source_id_of,
    resolve_imported_timezone,
};
use super::types::{
    item_key, note, note_with, ImportedPerson, ImportedPolicy, ImportedSchedule, ImportedService,
    ImportedTeam, NoteCode, NoteValue, ToolImportAction, ToolImportInviteTeam,
    ToolImportItemSummary, ToolImportNote, ToolImportPlan, ToolImportPlanItem,
    ToolImportResourceKind as Kind, ToolImportSnapshot, TOOL_IMPORT_MAX_ITEMS,
};
use std::collections::{HashMap, HashSet};

/// A record the project has, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingRecord {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
}

/// A record an earlier import of the same tool made (`ToolImportPreviousRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousRecord {
    /// Its kind.
    pub kind: Kind,
    /// The tool's id (a schedule's split groups add `#n`).
    pub source_id: String,
    /// The record.
    pub record_id: String,
    /// False while the import that made it had not finished it.
    pub is_complete: bool,
    /// Whether the project still has it.
    pub still_exists: bool,
}

/// What the project has (`ToolImportProjectState`).
#[derive(Debug, Clone, Default)]
pub struct ProjectState {
    /// Members (and people invited), by email.
    pub member_user_ids_by_email: HashMap<String, String>,
    /// Records of each kind, by name.
    pub existing_by_kind: HashMap<Kind, Vec<ExistingRecord>>,
    /// What earlier imports made.
    pub previous_records: Vec<PreviousRecord>,
}

/// What the person may create (`ToolImportAccess`).
#[derive(Debug, Clone, Default)]
pub struct Access {
    /// Why the person may not create each kind, where they may not.
    pub create_refusals: HashMap<Kind, ToolImportNote>,
    /// Why they may not invite people, where they may not.
    pub invite_refusal: Option<ToolImportNote>,
    /// The teams people may be invited to.
    pub invite_teams: Vec<ToolImportInviteTeam>,
    /// The one picked to start with.
    pub default_invite_team_id: Option<String>,
    /// On the Free plan, a policy keeps one level.
    pub is_limited_to_one_level_per_policy: bool,
}

/// `normalizeImportName`: trimmed, lowercase, one space between words.
pub fn normalize_import_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Kinds where the project may hold only one record of a name.
const UNIQUE_NAME_KINDS: [Kind; 5] = [
    Kind::Service,
    Kind::IncidentSeverity,
    Kind::IncidentState,
    Kind::IncidentRole,
    Kind::IncidentCustomField,
];

/// `buildToolImportPlan`.
pub fn build_plan(
    snapshot: &ToolImportSnapshot,
    state: &ProjectState,
    access: &Access,
) -> ToolImportPlan {
    let mut builder = PlanBuilder {
        snapshot,
        state,
        access,
        items: Vec::new(),
        planned_names: HashMap::new(),
        created_count: 0,
        created_count_by_kind: HashMap::new(),
        referenced_people: HashSet::new(),
    };
    builder.collect_referenced_people();
    for person in &snapshot.people {
        builder.plan_person(person);
    }
    for team in &snapshot.teams {
        builder.plan_team(team);
    }
    for service in &snapshot.services {
        builder.plan_service(service);
    }
    for schedule in &snapshot.schedules {
        builder.plan_schedule(schedule);
    }
    for policy in &snapshot.policies {
        builder.plan_policy(policy);
    }
    ToolImportPlan {
        source: snapshot.source,
        account_name: snapshot.account_name.clone(),
        read_at: snapshot.read_at.clone(),
        items: builder.items,
        invite_teams: access.invite_teams.clone(),
        default_invite_team_id: access.default_invite_team_id.clone(),
        notes: snapshot.notes.clone(),
    }
}

struct PlanBuilder<'a> {
    snapshot: &'a ToolImportSnapshot,
    state: &'a ProjectState,
    access: &'a Access,
    items: Vec<ToolImportPlanItem>,
    planned_names: HashMap<Kind, HashMap<String, String>>,
    created_count: usize,
    created_count_by_kind: HashMap<Kind, usize>,
    referenced_people: HashSet<String>,
}

struct Named<'b> {
    kind: Kind,
    source_id: &'b str,
    name: &'b str,
    notes: Vec<ToolImportNote>,
    summary: ToolImportItemSummary,
    references: Vec<String>,
    match_reason: Option<ToolImportNote>,
}

fn unique_keys(keys: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    keys.into_iter()
        .filter(|key| seen.insert(key.clone()))
        .collect()
}

impl PlanBuilder<'_> {
    fn collect_referenced_people(&mut self) {
        for team in &self.snapshot.teams {
            self.referenced_people
                .extend(team.member_source_ids.iter().cloned());
        }
        for schedule in &self.snapshot.schedules {
            for rotation in &schedule.rotations {
                self.referenced_people
                    .extend(rotation.participant_source_ids.iter().cloned());
            }
        }
        for policy in &self.snapshot.policies {
            for level in &policy.levels {
                self.referenced_people
                    .extend(level.person_source_ids.iter().cloned());
            }
        }
    }

    fn previous(&self, kind: Kind, source_id: &str) -> Option<&PreviousRecord> {
        self.state
            .previous_records
            .iter()
            .find(|record| record.kind == kind && record.source_id == source_id)
    }

    fn new_item(
        &self,
        kind: Kind,
        source_id: &str,
        name: &str,
        notes: Vec<ToolImportNote>,
        summary: ToolImportItemSummary,
        references: Vec<String>,
    ) -> ToolImportPlanItem {
        ToolImportPlanItem {
            key: item_key(kind, source_id),
            kind,
            source_id: source_id.to_string(),
            name: name.to_string(),
            action: ToolImportAction::Skip,
            reason: None,
            notes,
            existing_record_id: None,
            additional_record_ids: None,
            is_selectable: false,
            is_selected_by_default: false,
            summary,
            references,
        }
    }

    fn skip(&mut self, mut item: ToolImportPlanItem, reason: ToolImportNote) {
        item.action = ToolImportAction::Skip;
        item.reason = Some(reason);
        item.is_selectable = false;
        item.is_selected_by_default = false;
        self.items.push(item);
    }

    fn matched(&mut self, mut item: ToolImportPlanItem, record_id: &str, reason: ToolImportNote) {
        item.action = ToolImportAction::Match;
        item.existing_record_id = Some(record_id.to_string());
        item.reason = Some(reason);
        item.is_selectable = false;
        item.is_selected_by_default = false;
        self.items.push(item);
    }

    fn take_capacity(&mut self, kind: Kind) -> bool {
        let used = self.created_count_by_kind.get(&kind).copied().unwrap_or(0);
        let counts = kind.counts_towards_total();
        if used >= kind.max_items() || (counts && self.created_count >= TOOL_IMPORT_MAX_ITEMS) {
            return false;
        }
        self.created_count_by_kind.insert(kind, used + 1);
        if counts {
            self.created_count += 1;
        }
        true
    }

    fn over_limit(&self, kind: Kind) -> ToolImportNote {
        let used = self.created_count_by_kind.get(&kind).copied().unwrap_or(0);
        let limit = if used >= kind.max_items() || !kind.counts_towards_total() {
            kind.max_items()
        } else {
            TOOL_IMPORT_MAX_ITEMS
        };
        note_with(NoteCode::OverLimit, [("limit", NoteValue::from(limit))])
    }

    fn plan_person(&mut self, person: &ImportedPerson) {
        let summary = ToolImportItemSummary {
            email: person.email.clone(),
            ..ToolImportItemSummary::default()
        };
        let mut item = self.new_item(
            Kind::Person,
            &person.source_id,
            &person.name,
            person.notes.clone(),
            summary,
            Vec::new(),
        );
        let Some(email) = &person.email else {
            self.skip(item, note(NoteCode::PersonNoEmail));
            return;
        };
        if !person.is_active {
            self.skip(item, note(NoteCode::PersonDeactivated));
            return;
        }
        if let Some(member) = self.state.member_user_ids_by_email.get(email).cloned() {
            self.matched(item, &member, note(NoteCode::PersonAlreadyMember));
            return;
        }
        if let Some(refusal) = self.access.invite_refusal.clone() {
            self.skip(item, refusal);
            return;
        }
        if self.access.invite_teams.is_empty() {
            self.skip(item, note(NoteCode::PersonNotInvited));
            return;
        }
        if !self.take_capacity(Kind::Person) {
            let limit = self.over_limit(Kind::Person);
            self.skip(item, limit);
            return;
        }
        let is_referenced = self.referenced_people.contains(&person.source_id);
        item.action = ToolImportAction::Invite;
        item.is_selectable = true;
        item.is_selected_by_default = is_referenced;
        if !is_referenced {
            item.notes.push(note(NoteCode::NotOnAnything));
        }
        self.items.push(item);
    }

    fn plan_team(&mut self, team: &ImportedTeam) {
        self.plan_named(Named {
            kind: Kind::Team,
            source_id: &team.source_id,
            name: &team.name,
            notes: team.notes.clone(),
            summary: ToolImportItemSummary {
                member_count: Some(team.member_source_ids.len()),
                ..ToolImportItemSummary::default()
            },
            references: team
                .member_source_ids
                .iter()
                .map(|id| item_key(Kind::Person, id))
                .collect(),
            match_reason: Some(note(NoteCode::TeamNameExists)),
        });
    }

    fn plan_service(&mut self, service: &ImportedService) {
        let index = self.plan_named(Named {
            kind: Kind::Service,
            source_id: &service.source_id,
            name: &service.name,
            notes: service.notes.clone(),
            summary: ToolImportItemSummary::default(),
            references: service
                .owner_team_source_ids
                .iter()
                .map(|id| item_key(Kind::Team, id))
                .collect(),
            match_reason: None,
        });
        if let Some(item) = self.items.get_mut(index) {
            if item.action == ToolImportAction::Create && service.is_enabled == Some(false) {
                item.is_selected_by_default = false;
            }
        }
    }

    fn plan_schedule(&mut self, schedule: &ImportedSchedule) {
        let groups = group_rotations_into_schedules(&schedule.rotations);
        let mut notes = schedule.notes.clone();
        for rotation in &schedule.rotations {
            notes.extend(rotation.notes.iter().cloned());
        }
        if groups.len() > 1 {
            notes.push(note_with(
                NoteCode::ScheduleSplit,
                [("count", NoteValue::from(groups.len()))],
            ));
        }
        let timezone = resolve_imported_timezone(&schedule.timezone);
        if timezone.is_none() {
            notes.push(note_with(
                NoteCode::TimezoneUnknown,
                [("timezone", NoteValue::from(&schedule.timezone))],
            ));
        }
        let mut references = Vec::new();
        for rotation in &schedule.rotations {
            for person in &rotation.participant_source_ids {
                references.push(item_key(Kind::Person, person));
            }
        }
        for team in &schedule.owner_team_source_ids {
            references.push(item_key(Kind::Team, team));
        }
        let index = self.plan_named(Named {
            kind: Kind::OnCallSchedule,
            source_id: &schedule.source_id,
            name: &schedule.name,
            notes,
            summary: ToolImportItemSummary {
                schedule_count: Some(groups.len().max(1)),
                layer_count: Some(schedule.rotations.len()),
                timezone: Some(timezone.unwrap_or_else(|| "UTC".to_string())),
                ..ToolImportItemSummary::default()
            },
            references: unique_keys(references),
            match_reason: None,
        });
        if let Some(item) = self.items.get_mut(index) {
            if item.action == ToolImportAction::Create && !schedule.is_enabled {
                item.is_selected_by_default = false;
            }
        }
    }

    fn plan_policy(&mut self, policy: &ImportedPolicy) {
        let mut notes = policy.notes.clone();
        let names_nobody = policy.levels.iter().all(|level| {
            level.person_source_ids.is_empty()
                && level.team_source_ids.is_empty()
                && level.schedule_source_ids.is_empty()
        });
        if policy.is_unreadable == Some(true) || policy.levels.is_empty() || names_nobody {
            let item = self.new_item(
                Kind::OnCallPolicy,
                &policy.source_id,
                &policy.name,
                notes,
                ToolImportItemSummary {
                    level_count: Some(policy.levels.len()),
                    ..ToolImportItemSummary::default()
                },
                Vec::new(),
            );
            let reason = if policy.is_unreadable == Some(true) {
                NoteCode::PolicyTemplated
            } else {
                NoteCode::NothingToPage
            };
            self.skip(item, note(reason));
            return;
        }
        if self.access.is_limited_to_one_level_per_policy && policy.levels.len() > 1 {
            notes.push(note(NoteCode::PolicyFreePlanOneLevel));
        }
        let mut references = Vec::new();
        for level in &policy.levels {
            references.extend(
                level
                    .person_source_ids
                    .iter()
                    .map(|id| item_key(Kind::Person, id)),
            );
            references.extend(
                level
                    .team_source_ids
                    .iter()
                    .map(|id| item_key(Kind::Team, id)),
            );
            references.extend(
                level
                    .schedule_source_ids
                    .iter()
                    .map(|id| item_key(Kind::OnCallSchedule, id)),
            );
        }
        references.extend(
            policy
                .owner_team_source_ids
                .iter()
                .map(|id| item_key(Kind::Team, id)),
        );
        self.plan_named(Named {
            kind: Kind::OnCallPolicy,
            source_id: &policy.source_id,
            name: &policy.name,
            notes,
            summary: ToolImportItemSummary {
                level_count: Some(policy.levels.len()),
                repeat_times: (policy.repeat_times != 0).then_some(policy.repeat_times),
                ..ToolImportItemSummary::default()
            },
            references: unique_keys(references),
            match_reason: None,
        });
    }

    /// `planNamed`; the index of the item it pushed.
    fn plan_named(&mut self, data: Named<'_>) -> usize {
        let mut item = self.new_item(
            data.kind,
            data.source_id,
            data.name,
            data.notes,
            data.summary,
            data.references,
        );
        let index = self.items.len();
        if let Some(previous) = self.previous(data.kind, data.source_id).cloned() {
            if previous.still_exists {
                item.action = ToolImportAction::AlreadyImported;
                item.existing_record_id = Some(previous.record_id.clone());
                item.reason = Some(note(NoteCode::AlreadyImported));
                let key = group_source_id_key(data.source_id);
                let others: Vec<String> = self
                    .state
                    .previous_records
                    .iter()
                    .filter(|record| {
                        record.kind == data.kind
                            && group_source_id_key(&record.source_id) == key
                            && is_group_source_id_of(&record.source_id, data.source_id)
                            && record.still_exists
                            && record.source_id != data.source_id
                    })
                    .map(|record| record.record_id.clone())
                    .collect();
                if !others.is_empty() {
                    item.additional_record_ids = Some(others);
                }
                self.items.push(item);
                return index;
            }
            item.notes.push(note(NoteCode::ImportedBeforeDeletedSince));
        }
        let wanted = normalize_import_name(data.name);
        let existing = self
            .state
            .existing_by_kind
            .get(&data.kind)
            .and_then(|records| {
                records
                    .iter()
                    .find(|record| normalize_import_name(&record.name) == wanted)
            })
            .cloned();
        if let Some(existing) = existing {
            let reason = data.match_reason.unwrap_or_else(|| {
                note_with(
                    NoteCode::NameExists,
                    [("name", NoteValue::from(&existing.name))],
                )
            });
            self.matched(item, &existing.id, reason);
            return index;
        }
        if let Some(refusal) = self.access.create_refusals.get(&data.kind).cloned() {
            self.skip(item, refusal);
            return index;
        }
        let planned_key = wanted;
        if UNIQUE_NAME_KINDS.contains(&data.kind) {
            if let Some(first) = self
                .planned_names
                .get(&data.kind)
                .and_then(|planned| planned.get(&planned_key))
                .cloned()
            {
                item.action = ToolImportAction::Match;
                item.reason = Some(note_with(
                    NoteCode::NameExists,
                    [("name", NoteValue::from(data.name))],
                ));
                item.references.push(first);
                self.items.push(item);
                return index;
            }
        }
        if !self.take_capacity(data.kind) {
            let limit = self.over_limit(data.kind);
            self.skip(item, limit);
            return index;
        }
        self.planned_names
            .entry(data.kind)
            .or_default()
            .insert(planned_key, item.key.clone());
        item.action = ToolImportAction::Create;
        item.is_selectable = true;
        item.is_selected_by_default = true;
        self.items.push(item);
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::types::{ImportedPolicyLevel, ToolImportSource};

    fn snapshot() -> ToolImportSnapshot {
        let mut snapshot = ToolImportSnapshot::empty(
            ToolImportSource::PagerDuty,
            "2026-01-01T00:00:00.000Z".into(),
        );
        snapshot.people = vec![
            ImportedPerson {
                source_id: "u1".into(),
                name: "Ann".into(),
                email: Some("ann@example.com".into()),
                is_active: true,
                notes: Vec::new(),
            },
            ImportedPerson {
                source_id: "u2".into(),
                name: "Bob".into(),
                email: None,
                is_active: true,
                notes: Vec::new(),
            },
            ImportedPerson {
                source_id: "u3".into(),
                name: "Cy".into(),
                email: Some("cy@example.com".into()),
                is_active: true,
                notes: Vec::new(),
            },
        ];
        snapshot.teams = vec![ImportedTeam {
            source_id: "t1".into(),
            name: "Ops".into(),
            description: None,
            member_source_ids: vec!["u1".into()],
            notes: Vec::new(),
        }];
        snapshot.policies = vec![
            ImportedPolicy {
                source_id: "p1".into(),
                name: "Default".into(),
                description: None,
                owner_team_source_ids: Vec::new(),
                levels: vec![ImportedPolicyLevel {
                    escalate_after_minutes: 30.0,
                    person_source_ids: vec!["u1".into()],
                    team_source_ids: Vec::new(),
                    schedule_source_ids: Vec::new(),
                }],
                repeat_times: 0,
                is_unreadable: None,
                notes: Vec::new(),
            },
            ImportedPolicy {
                source_id: "p2".into(),
                name: "Nobody".into(),
                description: None,
                owner_team_source_ids: Vec::new(),
                levels: Vec::new(),
                repeat_times: 0,
                is_unreadable: None,
                notes: Vec::new(),
            },
        ];
        snapshot
    }

    #[test]
    fn the_preview_says_what_is_made_and_what_is_not() {
        let mut state = ProjectState::default();
        state.existing_by_kind.insert(
            Kind::Team,
            vec![ExistingRecord {
                id: "team-1".into(),
                name: " ops ".into(),
            }],
        );
        let access = Access {
            invite_teams: vec![ToolImportInviteTeam {
                id: "invite".into(),
                name: "Members".into(),
                created_at: None,
            }],
            default_invite_team_id: Some("invite".into()),
            ..Access::default()
        };
        let plan = build_plan(&snapshot(), &state, &access);
        let by_key: HashMap<&str, &ToolImportPlanItem> = plan
            .items
            .iter()
            .map(|item| (item.key.as_str(), item))
            .collect();
        assert_eq!(by_key["Person:u1"].action, ToolImportAction::Invite);
        assert!(by_key["Person:u1"].is_selected_by_default);
        assert_eq!(
            by_key["Person:u2"].reason,
            Some(note(NoteCode::PersonNoEmail))
        );
        assert!(!by_key["Person:u3"].is_selected_by_default);
        assert_eq!(
            by_key["Person:u3"].notes,
            vec![note(NoteCode::NotOnAnything)]
        );
        assert_eq!(by_key["Team:t1"].action, ToolImportAction::Match);
        assert_eq!(
            by_key["Team:t1"].reason,
            Some(note(NoteCode::TeamNameExists))
        );
        assert_eq!(by_key["OnCallPolicy:p1"].action, ToolImportAction::Create);
        assert_eq!(
            by_key["OnCallPolicy:p2"].reason,
            Some(note(NoteCode::NothingToPage))
        );
    }

    #[test]
    fn a_refusal_and_an_earlier_import_are_said() {
        let mut state = ProjectState::default();
        state.previous_records.push(PreviousRecord {
            kind: Kind::OnCallPolicy,
            source_id: "p1".into(),
            record_id: "rec".into(),
            is_complete: true,
            still_exists: true,
        });
        let mut access = Access {
            invite_refusal: Some(note(NoteCode::NoPermission)),
            ..Access::default()
        };
        access.create_refusals.insert(
            Kind::Team,
            note_with(NoteCode::NeedsPlan, [("plan", NoteValue::from("Growth"))]),
        );
        let plan = build_plan(&snapshot(), &state, &access);
        let by_key: HashMap<&str, &ToolImportPlanItem> = plan
            .items
            .iter()
            .map(|item| (item.key.as_str(), item))
            .collect();
        assert_eq!(
            by_key["Person:u1"].reason,
            Some(note(NoteCode::NoPermission))
        );
        assert_eq!(by_key["Team:t1"].action, ToolImportAction::Skip);
        assert_eq!(
            by_key["OnCallPolicy:p1"].action,
            ToolImportAction::AlreadyImported
        );
        assert_eq!(
            by_key["OnCallPolicy:p1"].existing_record_id.as_deref(),
            Some("rec")
        );
    }
}
