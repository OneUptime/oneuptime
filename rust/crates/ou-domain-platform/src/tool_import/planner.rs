//! The preview (`ToolImportPlanner`): what each item a read found becomes in
//! the project - created, invited, matched to what the project has, brought
//! over before, or left out and why - from the snapshot, what the project
//! has, and what the person may create. Pure: worked out again on every
//! read of the preview, never stored.
//!
//! Every kind is planned, in the order the import makes them
//! ([`Kind::ORDER`]): what a kind refers to is planned before it.

use super::monitors::{
    is_probed, monitor_match_key, monitor_problem, to_monitoring_interval, MonitorProblem,
};
use super::policy_waits::{note_first_wait, noted_first_wait, StepWaits};
use super::schedule_rules::{
    existing_part, group_rotations_into_schedules, group_source_id_key, is_group_source_id_of,
    parts_with_rotations, planned_parts, resolve_imported_timezone, SchedulePart,
};
use super::types::{
    item_key, note, note_with, ImportedIncidentCustomField, ImportedIncidentRole,
    ImportedIncidentRoleKind, ImportedIncidentState, ImportedIncidentStateKind, ImportedMonitor,
    ImportedPerson, ImportedPolicy, ImportedPolicyLevel, ImportedSchedule, ImportedService,
    ImportedStatusPage, ImportedStatusPageSubscriber, ImportedTeam, NoteCode, NoteValue,
    ToolImportAction, ToolImportInviteTeam, ToolImportItemSummary, ToolImportNote, ToolImportPlan,
    ToolImportPlanItem, ToolImportResourceKind as Kind, ToolImportSnapshot, TOOL_IMPORT_MAX_ITEMS,
};
use serde_json::Value;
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

/// A monitor the project has, with what it checks (`ToolImportExistingMonitor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingMonitor {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its type.
    pub monitor_type: String,
    /// [`monitor_match_key`] of what it checks; `None` when it checks no address.
    pub address_key: Option<String>,
}

/// What the project has (`ToolImportProjectState`).
#[derive(Debug, Clone, Default)]
pub struct ProjectState {
    /// Members (and people invited), by email.
    pub member_user_ids_by_email: HashMap<String, String>,
    /// Records of each kind, by name.
    pub existing_by_kind: HashMap<Kind, Vec<ExistingRecord>>,
    /// The incident state OneUptime starts incidents in.
    pub created_incident_state: Option<ExistingRecord>,
    /// The incident state OneUptime ends incidents in.
    pub resolved_incident_state: Option<ExistingRecord>,
    /// The incident role that leads every incident.
    pub primary_incident_role: Option<ExistingRecord>,
    /// What earlier imports made.
    pub previous_records: Vec<PreviousRecord>,
    /// The project's monitors, with what they check.
    pub existing_monitors: Vec<ExistingMonitor>,
    /// Each status page's email subscribers (lowercase), by the page's id (lowercase).
    pub subscriber_emails_by_status_page_id: HashMap<String, HashSet<String>>,
    /// The names of each on-call schedule's layers, by the schedule's id.
    pub layer_names_by_schedule_id: HashMap<String, Vec<String>>,
    /// The ids of the on-call schedules each on-call policy pages, by the policy's id.
    pub schedule_ids_by_policy_id: HashMap<String, HashSet<String>>,
    /// What the project's status pages show, by the page's id.
    pub parts_by_status_page_id: HashMap<String, PageParts>,
}

/// What a status page of the project shows.
#[derive(Debug, Clone, Default)]
pub struct PageParts {
    /// The ids of the monitors on it.
    pub monitor_ids: HashSet<String>,
    /// The tool's ids of the monitors that came over after the page had: no
    /// import has put them on it.
    pub newer_source_ids: HashSet<String>,
}

/// How many more of a kind the project's plan has room for, and its limit
/// (`ToolImportPlanRoom`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRoom {
    /// How many more fit; none (or fewer) when the plan is full.
    pub room: i64,
    /// The plan's limit, for the note.
    pub limit: i64,
    /// The note said when it is full, when not the kind's own.
    pub note_code: Option<NoteCode>,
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
    /// The room the project's plan has, of the kinds it counts.
    pub plan_room_by_kind: HashMap<Kind, PlanRoom>,
    /// Why a monitor that is checked cannot be made, where it cannot.
    pub checked_monitor_refusal: Option<ToolImportNote>,
    /// Why a status page's groups cannot be made, where they cannot.
    pub status_page_group_refusal: Option<ToolImportNote>,
    /// Why a status page cannot come over private, where it cannot. Such a
    /// page is never made public instead: it is not brought over.
    pub private_status_page_refusal: Option<ToolImportNote>,
    /// Why a status page's visitors cannot choose the parts they follow on
    /// the project's plan. The page comes over without the choice, and says so.
    pub subscriber_choice_refusal: Option<ToolImportNote>,
}

/// The plan-limit note of each kind the plan counts (`PLAN_LIMIT_NOTE_CODES`).
fn plan_limit_note_code(kind: Kind) -> Option<NoteCode> {
    match kind {
        Kind::Monitor => Some(NoteCode::MonitorPlanLimit),
        Kind::StatusPage => Some(NoteCode::StatusPagePlanLimit),
        Kind::StatusPageSubscriber => Some(NoteCode::SubscriberPlanLimit),
        _ => None,
    }
}

/// Words a tool adds to a severity's name that OneUptime's own severities
/// spell differently: an imported "Critical" is OneUptime's "Critical
/// Incident" (`SEVERITY_NAME_SUFFIXES`).
const SEVERITY_NAME_SUFFIXES: [&str; 2] = [" incident", " severity"];

/// `severityNameVariants`.
fn severity_name_variants(name: &str) -> Vec<String> {
    let normalized = normalize_import_name(name);
    let mut variants = vec![normalized.clone()];
    for suffix in SEVERITY_NAME_SUFFIXES {
        match normalized.strip_suffix(suffix) {
            Some(stripped) => variants.push(stripped.to_string()),
            None => variants.push(format!("{normalized}{suffix}")),
        }
    }
    variants
}

/// The plan a `NeedsPlan` refusal names (`planOf`).
fn plan_of(refusal: &ToolImportNote) -> String {
    match refusal
        .values
        .as_ref()
        .and_then(|values| values.get("plan"))
    {
        Some(Value::String(plan)) => plan.clone(),
        Some(Value::Number(plan)) if plan.as_f64() != Some(0.0) => plan.to_string(),
        _ => String::new(),
    }
}

/// `normalizeImportName`: trimmed, lowercase, one space between words.
pub fn normalize_import_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Kinds with parts that an import goes on with where an earlier one stopped.
const FINISHED_KINDS: [Kind; 5] = [
    Kind::Team,
    Kind::Service,
    Kind::OnCallSchedule,
    Kind::OnCallPolicy,
    Kind::StatusPage,
];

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
        plan_room_used_by_kind: HashMap::new(),
        referenced_people: HashSet::new(),
        status_page_items: HashMap::new(),
        shown_part_keys: HashMap::new(),
        planned_subscriber_emails: HashMap::new(),
    };
    builder.collect_referenced_people();
    for kind in Kind::ORDER {
        builder.plan_kind(kind);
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

/// What a subscriber needs of the plan item of its status page.
#[derive(Debug, Clone)]
struct PlannedStatusPage {
    name: String,
    action: ToolImportAction,
    existing_record_id: Option<String>,
}

/// Where a part of the tool's page stands on the page in OneUptime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// The page shows it.
    OnPage,
    /// This import puts it there, when its monitor comes over (`is_ticked`: as
    /// it does unless the person unticks it).
    PutThere { is_ticked: bool },
    /// Its monitor is in the project, or will be, and only the person can put
    /// it on the page.
    ByHand,
    /// The page does not show it: its monitor does not come over, or somebody
    /// took it off.
    Absent,
}

struct PlanBuilder<'a> {
    snapshot: &'a ToolImportSnapshot,
    state: &'a ProjectState,
    access: &'a Access,
    items: Vec<ToolImportPlanItem>,
    planned_names: HashMap<Kind, HashMap<String, String>>,
    created_count: usize,
    created_count_by_kind: HashMap<Kind, usize>,
    /// How many of each kind the plan counts this import has taken room for.
    plan_room_used_by_kind: HashMap<Kind, i64>,
    referenced_people: HashSet<String>,
    /// The plan item of each status page read, by its source id.
    status_page_items: HashMap<String, PlannedStatusPage>,
    /// The keys of the parts each page shows once it has come over, by the
    /// page's tool id.
    shown_part_keys: HashMap<String, HashSet<String>>,
    /// The addresses this import subscribes to each page, by the page's source id.
    planned_subscriber_emails: HashMap<String, HashSet<String>>,
}

struct Named<'b> {
    kind: Kind,
    source_id: &'b str,
    name: &'b str,
    notes: Vec<ToolImportNote>,
    summary: ToolImportItemSummary,
    references: Vec<String>,
    match_reason: Option<ToolImportNote>,
    /// The names an existing record may have to be this one; its own name when none.
    name_variants: Option<Vec<String>>,
    /// Why this one item cannot be created, besides the kind's own refusal.
    create_refusal: Option<ToolImportNote>,
}

/// Offers a page that is there when an import can put parts on it that it has
/// never shown, and names them. Those that only the person can put there are
/// named too.
fn offer_new_parts(
    item: &mut ToolImportPlanItem,
    page: &ImportedStatusPage,
    standings: &[Standing],
) {
    if item.action != ToolImportAction::AlreadyImported {
        return;
    }
    // The tool may show a monitor twice on a page, OneUptime shows it once.
    let mut named: HashSet<&str> = HashSet::new();
    for (part, standing) in page.resources.iter().zip(standings) {
        let code = match standing {
            Standing::PutThere { is_ticked } => {
                item.action = ToolImportAction::Create;
                item.is_selectable = true;
                item.is_selected_by_default |= *is_ticked;
                item.reason = None;
                NoteCode::StatusPagePartAdded
            }
            Standing::ByHand => NoteCode::StatusPagePartByHand,
            Standing::OnPage | Standing::Absent => continue,
        };
        if named.insert(&part.monitor_source_id) {
            let name = NoteValue::from(&part.display_name);
            item.notes.push(note_with(code, [("name", name)]));
        }
    }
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

    /// `planKind`: every item of one kind.
    fn plan_kind(&mut self, kind: Kind) {
        let snapshot = self.snapshot;
        match kind {
            Kind::Person => {
                for person in &snapshot.people {
                    self.plan_person(person);
                }
            }
            Kind::Team => {
                for team in &snapshot.teams {
                    self.plan_team(team);
                }
            }
            Kind::Service => {
                for service in &snapshot.services {
                    self.plan_service(service);
                }
            }
            Kind::IncidentSeverity => {
                for severity in &snapshot.incident_severities {
                    self.plan_named(Named {
                        kind,
                        source_id: &severity.source_id,
                        name: &severity.name,
                        notes: severity.notes.clone(),
                        summary: ToolImportItemSummary::default(),
                        references: Vec::new(),
                        match_reason: None,
                        name_variants: Some(severity_name_variants(&severity.name)),
                        create_refusal: None,
                    });
                }
            }
            Kind::IncidentState => {
                for state in &snapshot.incident_states {
                    self.plan_incident_state(state);
                }
            }
            Kind::IncidentRole => {
                for role in &snapshot.incident_roles {
                    self.plan_incident_role(role);
                }
            }
            Kind::IncidentCustomField => {
                for field in &snapshot.incident_custom_fields {
                    self.plan_custom_field(field);
                }
            }
            Kind::OnCallSchedule => {
                for schedule in &snapshot.schedules {
                    self.plan_schedule(schedule);
                }
            }
            Kind::OnCallPolicy => {
                let coming = self.keys_that_come_over();
                for policy in &snapshot.policies {
                    self.plan_policy(policy, &coming);
                }
            }
            Kind::Monitor => self.plan_monitors(&snapshot.monitors),
            Kind::StatusPage => {
                for status_page in &snapshot.status_pages {
                    self.plan_status_page(status_page);
                }
            }
            Kind::StatusPageSubscriber => {
                for subscriber in &snapshot.status_page_subscribers {
                    self.plan_subscriber(subscriber);
                }
            }
        }
    }

    /// The monitors, in the tool's order. The ones that start ticked are
    /// planned first, so a paused monitor - offered unticked - never takes
    /// the plan's last room from one that is on.
    fn plan_monitors(&mut self, monitors: &[ImportedMonitor]) {
        let start = self.items.len();
        for is_paused in [false, true] {
            for monitor in monitors {
                if monitor.is_paused == is_paused {
                    self.plan_monitor(monitor);
                }
            }
        }
        let mut order: HashMap<&str, usize> = HashMap::new();
        for (index, monitor) in monitors.iter().enumerate() {
            order.entry(monitor.source_id.as_str()).or_insert(index);
        }
        let mut planned = self.items.split_off(start);
        planned.sort_by_key(|item| order.get(item.source_id.as_str()).copied().unwrap_or(0));
        self.items.extend(planned);
    }

    /// A monitor. It comes over when OneUptime has a monitor that checks the
    /// same thing at an address it can read; it is the monitor the project
    /// already has when one of the same type and name checks the same
    /// address; and a monitor that is checked counts towards the plan's
    /// monitors, as one made by hand does. A monitor paused in the tool is
    /// offered unticked, and comes over paused.
    fn plan_monitor(&mut self, monitor: &ImportedMonitor) {
        let monitor_type = monitor
            .monitor_type
            .as_deref()
            .filter(|monitor_type| !monitor_type.is_empty());
        let is_checked = monitor_type.is_some_and(|monitor_type| monitor_type != "Manual");
        let summary = ToolImportItemSummary {
            monitor_type: monitor_type.map(ToString::to_string),
            destination: monitor
                .destination
                .clone()
                .filter(|destination| !destination.is_empty()),
            interval_seconds: monitor_type
                .filter(|monitor_type| is_probed(monitor_type))
                .map(|_| to_monitoring_interval(monitor.interval_seconds).seconds),
            ..ToolImportItemSummary::default()
        };
        let mut item = self.new_item(
            Kind::Monitor,
            &monitor.source_id,
            &monitor.name,
            monitor.notes.clone(),
            summary,
            Vec::new(),
        );
        if let Some(reason) = monitor.skip_reason.clone() {
            self.skip(item, reason);
            return;
        }
        match monitor_problem(monitor) {
            Some(MonitorProblem::Type) => {
                self.skip(
                    item,
                    note_with(
                        NoteCode::MonitorTypeNotSupported,
                        [("type", NoteValue::from(&monitor.source_type))],
                    ),
                );
                return;
            }
            Some(MonitorProblem::Address) => {
                self.skip(
                    item,
                    note_with(
                        NoteCode::MonitorAddressUnreadable,
                        [(
                            "address",
                            NoteValue::from(monitor.destination.as_deref().unwrap_or_default()),
                        )],
                    ),
                );
                return;
            }
            None => {}
        }
        if self.take_previous(&mut item) {
            self.items.push(item);
            return;
        }
        let address_key = monitor_match_key(
            monitor_type,
            monitor.destination.as_deref(),
            monitor.port,
            monitor.dns_record_type.as_deref(),
        );
        let wanted = normalize_import_name(&monitor.name);
        let existing = self
            .state
            .existing_monitors
            .iter()
            .find(|candidate| {
                Some(candidate.monitor_type.as_str()) == monitor_type
                    && candidate.address_key == address_key
                    && normalize_import_name(&candidate.name) == wanted
            })
            .cloned();
        if let Some(existing) = existing {
            self.matched(
                item,
                &existing.id,
                note_with(
                    NoteCode::MonitorAlreadyChecked,
                    [("name", NoteValue::from(&existing.name))],
                ),
            );
            return;
        }
        let refusal = self
            .access
            .create_refusals
            .get(&Kind::Monitor)
            .cloned()
            .or_else(|| {
                is_checked
                    .then(|| self.access.checked_monitor_refusal.clone())
                    .flatten()
            });
        if let Some(refusal) = refusal {
            self.skip(item, refusal);
            return;
        }
        // Manual monitors are free: the plan counts the ones that are checked.
        if is_checked {
            if let Some(limit) = self.take_plan_room(Kind::Monitor) {
                self.skip(item, limit);
                return;
            }
        }
        if !self.take_capacity(Kind::Monitor) {
            let limit = self.over_limit(Kind::Monitor);
            self.skip(item, limit);
            return;
        }
        item.action = ToolImportAction::Create;
        item.is_selectable = true;
        item.is_selected_by_default = !monitor.is_paused;
        self.items.push(item);
    }

    /// A status page, with the monitors it shows. It is the page the project
    /// already has when one has its name, and counts towards the plan's
    /// status pages.
    fn plan_status_page(&mut self, status_page: &ImportedStatusPage) {
        let mut notes = status_page.notes.clone();
        let choice_refusal = self.access.subscriber_choice_refusal.clone();
        let group_refusal = self.access.status_page_group_refusal.clone();
        let has_groups = !status_page.groups.is_empty() && group_refusal.is_none();
        // Its visitors chose what to follow: a choice the plan may not include.
        if status_page.allows_subscribers_to_choose_resources == Some(true) {
            if let Some(refusal) = &choice_refusal {
                notes.push(note_with(
                    NoteCode::StatusPageSubscriberChoiceNeedsPlan,
                    [("plan", NoteValue::from(plan_of(refusal)))],
                ));
            }
        }
        // Groups the person or the plan may not make: everything shown ungrouped.
        if !status_page.groups.is_empty() {
            if let Some(refusal) = &group_refusal {
                notes.push(if refusal.code == NoteCode::NeedsPlan {
                    note_with(
                        NoteCode::StatusPageGroupsNeedPlan,
                        [("plan", NoteValue::from(plan_of(refusal)))],
                    )
                } else {
                    note(NoteCode::StatusPageGroupsNotAllowed)
                });
            }
        }
        let index = self.plan_named(Named {
            kind: Kind::StatusPage,
            source_id: &status_page.source_id,
            name: &status_page.name,
            notes,
            summary: ToolImportItemSummary {
                resource_count: Some(status_page.resources.len()),
                group_count: has_groups.then_some(status_page.groups.len()),
                ..ToolImportItemSummary::default()
            },
            references: unique_keys(
                status_page
                    .resources
                    .iter()
                    .map(|resource| item_key(Kind::Monitor, &resource.monitor_source_id))
                    .collect(),
            ),
            match_reason: None,
            name_variants: None,
            // A private page comes over private, or not at all: never public.
            create_refusal: if status_page.is_public {
                None
            } else {
                self.access.private_status_page_refusal.clone()
            },
        });
        let standings = self.standings_on_page(index, status_page);
        if let Some(item) = self.items.get_mut(index) {
            offer_new_parts(item, status_page, &standings);
            let planned = PlannedStatusPage {
                name: item.name.clone(),
                action: item.action,
                existing_record_id: item.existing_record_id.clone(),
            };
            self.status_page_items
                .insert(status_page.source_id.clone(), planned);
        }
        let shown = status_page.resources.iter().zip(standings);
        let shown = shown
            .filter(|(_, standing)| {
                matches!(standing, Standing::OnPage | Standing::PutThere { .. })
            })
            .map(|(part, _)| part.key.clone())
            .collect();
        self.shown_part_keys
            .insert(status_page.source_id.clone(), shown);
    }

    /// Where each part of a tool's page stands, in the page's order.
    fn standings_on_page(&self, index: usize, page: &ImportedStatusPage) -> Vec<Standing> {
        let Some(item) = self.items.get(index) else {
            return Vec::new();
        };
        let monitors: HashMap<&str, &ToolImportPlanItem> = self
            .items
            .iter()
            .filter(|item| item.kind == Kind::Monitor)
            .map(|monitor| (monitor.source_id.as_str(), monitor))
            .collect();
        page.resources
            .iter()
            .map(|part| {
                monitors
                    .get(part.monitor_source_id.as_str())
                    .map_or(Standing::Absent, |monitor| {
                        self.standing_on_page(item, monitor)
                    })
            })
            .collect()
    }

    /// Where the part of a page that shows `monitor` stands. On a page that an
    /// earlier import finished, only what came over after it is new: whatever
    /// else it does not show, somebody took off.
    fn standing_on_page(
        &self,
        page: &ToolImportPlanItem,
        monitor: &ToolImportPlanItem,
    ) -> Standing {
        let put_there = Standing::PutThere {
            is_ticked: monitor.action != ToolImportAction::Create || monitor.is_selected_by_default,
        };
        if monitor.action == ToolImportAction::Skip {
            return Standing::Absent;
        }
        let Some(page_id) = &page.existing_record_id else {
            return put_there;
        };
        let parts = self.state.parts_by_status_page_id.get(page_id);
        let monitor_id = monitor.existing_record_id.as_ref();
        if monitor_id.is_some_and(|id| parts.is_some_and(|parts| parts.monitor_ids.contains(id))) {
            return Standing::OnPage;
        }
        let is_unfinished = self.is_unfinished(page);
        let is_new = is_unfinished
            || monitor.action != ToolImportAction::AlreadyImported
            || parts.is_some_and(|parts| parts.newer_source_ids.contains(&monitor.source_id));
        // The project's own page of that name is used as it is.
        if page.action == ToolImportAction::Match || !is_new {
            return Standing::Absent;
        }
        // Whether a monitor that the project had was ever on the page is not known.
        let is_not_known = !is_unfinished && monitor.action == ToolImportAction::Match;
        if is_not_known || self.access.create_refusals.contains_key(&Kind::StatusPage) {
            return Standing::ByHand;
        }
        put_there
    }

    /// Someone who gets a status page's updates by email. They follow the page
    /// the import brings over (or the one the project has of that name), and
    /// are offered unticked: subscribers come over only when the person ticks
    /// them and confirms they may move them.
    fn plan_subscriber(&mut self, subscriber: &ImportedStatusPageSubscriber) {
        let page = self
            .status_page_items
            .get(&subscriber.status_page_source_id)
            .cloned();
        let mut item = self.new_item(
            Kind::StatusPageSubscriber,
            &subscriber.source_id,
            &subscriber.email,
            subscriber.notes.clone(),
            // The email is the item's name; the summary says whose page.
            ToolImportItemSummary {
                status_page_name: page.as_ref().map(|page| page.name.clone()),
                ..ToolImportItemSummary::default()
            },
            vec![item_key(
                Kind::StatusPage,
                &subscriber.status_page_source_id,
            )],
        );
        if let Some(reason) = subscriber.skip_reason.clone() {
            self.skip(item, reason);
            return;
        }
        let Some(page) = page.filter(|page| page.action != ToolImportAction::Skip) else {
            self.skip(item, note(NoteCode::SubscriberPageLeftOut));
            return;
        };
        if self.take_previous(&mut item) {
            self.items.push(item);
            return;
        }
        // Already following the page the project has: used as they are.
        if let Some(page_id) = &page.existing_record_id {
            let is_subscribed = self
                .state
                .subscriber_emails_by_status_page_id
                .get(&page_id.to_lowercase())
                .is_some_and(|emails| emails.contains(&subscriber.email));
            if is_subscribed {
                self.matched(item, page_id, note(NoteCode::SubscriberAlreadySubscribed));
                return;
            }
        }
        // The same address twice on one page: the first one brings them over.
        let email = subscriber.email.to_lowercase();
        if self
            .planned_subscriber_emails
            .get(&subscriber.status_page_source_id)
            .is_some_and(|emails| emails.contains(&email))
        {
            self.skip(item, note(NoteCode::SubscriberAlreadySubscribed));
            return;
        }
        if let Some(refusal) = self
            .access
            .create_refusals
            .get(&Kind::StatusPageSubscriber)
            .cloned()
        {
            self.skip(item, refusal);
            return;
        }
        if let Some(limit) = self.take_plan_room(Kind::StatusPageSubscriber) {
            self.skip(item, limit);
            return;
        }
        if !self.take_capacity(Kind::StatusPageSubscriber) {
            let limit = self.over_limit(Kind::StatusPageSubscriber);
            self.skip(item, limit);
            return;
        }
        self.planned_subscriber_emails
            .entry(subscriber.status_page_source_id.clone())
            .or_default()
            .insert(email);
        let shown = self.shown_part_keys.get(&subscriber.status_page_source_id);
        let is_shown = |key: &String| shown.is_some_and(|shown| shown.contains(key));
        if !subscriber.resource_keys.iter().all(is_shown) {
            item.notes.push(note(NoteCode::SubscriberFollowsWholePage));
        }
        item.action = ToolImportAction::Create;
        item.is_selectable = true;
        item.is_selected_by_default = false;
        self.items.push(item);
    }

    fn plan_incident_state(&mut self, state: &ImportedIncidentState) {
        let item = self.new_item(
            Kind::IncidentState,
            &state.source_id,
            &state.name,
            state.notes.clone(),
            ToolImportItemSummary::default(),
            Vec::new(),
        );
        if state.kind == ImportedIncidentStateKind::Created {
            if let Some(created) = self.state.created_incident_state.clone() {
                self.matched(
                    item,
                    &created.id,
                    note_with(
                        NoteCode::StateMatchedToCreated,
                        [("state", NoteValue::from(&created.name))],
                    ),
                );
                return;
            }
        }
        if state.kind == ImportedIncidentStateKind::Resolved {
            if let Some(resolved) = self.state.resolved_incident_state.clone() {
                self.matched(
                    item,
                    &resolved.id,
                    note_with(
                        NoteCode::StateMatchedToResolved,
                        [("state", NoteValue::from(&resolved.name))],
                    ),
                );
                return;
            }
        }
        if state.kind != ImportedIncidentStateKind::InProgress {
            self.skip(
                item,
                note_with(
                    NoteCode::StateNotNeeded,
                    [("category", NoteValue::from(&state.source_category))],
                ),
            );
            return;
        }
        self.plan_named(Named {
            kind: Kind::IncidentState,
            source_id: &state.source_id,
            name: &state.name,
            notes: state.notes.clone(),
            summary: ToolImportItemSummary::default(),
            references: Vec::new(),
            match_reason: None,
            name_variants: None,
            create_refusal: None,
        });
    }

    fn plan_incident_role(&mut self, role: &ImportedIncidentRole) {
        let item = self.new_item(
            Kind::IncidentRole,
            &role.source_id,
            &role.name,
            role.notes.clone(),
            ToolImportItemSummary::default(),
            Vec::new(),
        );
        if role.kind == ImportedIncidentRoleKind::Reporter {
            self.skip(item, note(NoteCode::RoleReporter));
            return;
        }
        if role.kind == ImportedIncidentRoleKind::Lead {
            if let Some(primary) = self.state.primary_incident_role.clone() {
                self.matched(
                    item,
                    &primary.id,
                    note_with(
                        NoteCode::RoleMatchedToPrimary,
                        [("role", NoteValue::from(&primary.name))],
                    ),
                );
                return;
            }
        }
        self.plan_named(Named {
            kind: Kind::IncidentRole,
            source_id: &role.source_id,
            name: &role.name,
            notes: role.notes.clone(),
            summary: ToolImportItemSummary::default(),
            references: Vec::new(),
            match_reason: None,
            name_variants: None,
            create_refusal: None,
        });
    }

    fn plan_custom_field(&mut self, field: &ImportedIncidentCustomField) {
        let field_type = field
            .field_type
            .clone()
            .filter(|field_type| !field_type.is_empty());
        let summary = ToolImportItemSummary {
            field_type: field_type.clone(),
            option_count: (!field.options.is_empty()).then_some(field.options.len()),
            ..ToolImportItemSummary::default()
        };
        if field.is_from_catalog || field_type.is_none() {
            let item = self.new_item(
                Kind::IncidentCustomField,
                &field.source_id,
                &field.name,
                field.notes.clone(),
                summary,
                Vec::new(),
            );
            self.skip(
                item,
                note(if field.is_from_catalog {
                    NoteCode::CustomFieldFromCatalog
                } else {
                    NoteCode::CustomFieldTypeNotSupported
                }),
            );
            return;
        }
        self.plan_named(Named {
            kind: Kind::IncidentCustomField,
            source_id: &field.source_id,
            name: &field.name,
            notes: field.notes.clone(),
            summary,
            references: Vec::new(),
            match_reason: None,
            name_variants: None,
            create_refusal: None,
        });
    }

    /// `takePrevious`: an item an earlier import brought over is shown as
    /// such when its record is still there (true: it is dealt with), with a
    /// note when it was deleted since and will be made again.
    fn take_previous(&mut self, item: &mut ToolImportPlanItem) -> bool {
        let Some(previous) = self.previous(item.kind, &item.source_id).cloned() else {
            return false;
        };
        if previous.still_exists {
            item.action = ToolImportAction::AlreadyImported;
            item.existing_record_id = Some(previous.record_id);
            item.reason = Some(note(NoteCode::AlreadyImported));
            return true;
        }
        item.notes.push(note(NoteCode::ImportedBeforeDeletedSince));
        false
    }

    /// `takePlanRoom`: room in the project's plan for one more of a kind it
    /// counts - `None` when there is (and it is taken), else the note saying
    /// the plan is full.
    fn take_plan_room(&mut self, kind: Kind) -> Option<ToolImportNote> {
        let room = self.access.plan_room_by_kind.get(&kind)?;
        let used = self.plan_room_used_by_kind.get(&kind).copied().unwrap_or(0);
        if used >= room.room {
            let code = room
                .note_code
                .or_else(|| plan_limit_note_code(kind))
                .unwrap_or(NoteCode::OverLimit);
            return Some(note_with(code, [("limit", NoteValue::from(room.limit))]));
        }
        self.plan_room_used_by_kind.insert(kind, used + 1);
        None
    }

    fn previous(&self, kind: Kind, source_id: &str) -> Option<&PreviousRecord> {
        self.state
            .previous_records
            .iter()
            .find(|record| record.kind == kind && record.source_id == source_id)
    }

    /// All that earlier imports made of one item: a schedule may have become several.
    fn all_previous(&self, kind: Kind, source_id: &str) -> Vec<&PreviousRecord> {
        let key = group_source_id_key(source_id);
        self.state
            .previous_records
            .iter()
            .filter(|record| {
                record.kind == kind
                    && group_source_id_key(&record.source_id) == key
                    && is_group_source_id_of(&record.source_id, source_id)
            })
            .collect()
    }

    /// Whether an earlier import could not finish an item that is there: a part
    /// of it is unfinished or was never made, or it is a policy without the
    /// schedule that was unfinished then.
    fn is_unfinished(&self, item: &ToolImportPlanItem) -> bool {
        if !FINISHED_KINDS.contains(&item.kind) {
            return false;
        }
        let previous = self.all_previous(item.kind, &item.source_id);
        let is_part_unfinished = previous
            .iter()
            .any(|record| record.still_exists && !record.is_complete);
        is_part_unfinished
            || item.summary.schedule_count.unwrap_or(1) > previous.len()
            || self.lacks_a_schedule(item)
    }

    /// Whether a policy that is there does not page a schedule that it pages in
    /// the tool and that this import goes on with, or not all it will be then.
    fn lacks_a_schedule(&self, policy: &ToolImportPlanItem) -> bool {
        if policy.kind != Kind::OnCallPolicy {
            return false;
        }
        let paged = policy
            .existing_record_id
            .as_ref()
            .and_then(|id| self.state.schedule_ids_by_policy_id.get(id));
        self.items
            .iter()
            .filter(|item| {
                item.kind == Kind::OnCallSchedule
                    && item.action == ToolImportAction::Create
                    && policy.references.contains(&item.key)
            })
            .any(|schedule| {
                let Some(first) = &schedule.existing_record_id else {
                    return false;
                };
                let others = schedule.additional_record_ids.iter().flatten();
                let is_paged = std::iter::once(first)
                    .chain(others)
                    .any(|id| paged.is_some_and(|paged| paged.contains(id)));
                let made = self.all_previous(schedule.kind, &schedule.source_id).len();
                !is_paged || schedule.summary.schedule_count.unwrap_or(1) > made
            })
    }

    /// An item that is there from an earlier import: used as it is, or gone on
    /// with when that import could not finish it.
    fn plan_what_is_there(&self, item: &mut ToolImportPlanItem) {
        item.action = ToolImportAction::AlreadyImported;
        if !self.is_unfinished(item) {
            item.reason = Some(note(NoteCode::AlreadyImported));
            return;
        }
        if let Some(refusal) = self.access.create_refusals.get(&item.kind) {
            item.reason = Some(note(NoteCode::UnfinishedStays));
            item.notes.push(refusal.clone());
            return;
        }
        item.action = ToolImportAction::Create;
        item.is_selectable = true;
        item.is_selected_by_default = true;
        item.notes.push(note(NoteCode::UnfinishedIsCompleted));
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
            name_variants: None,
            create_refusal: None,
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
            name_variants: None,
            create_refusal: None,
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
            name_variants: None,
            create_refusal: None,
        });
        if let Some(item) = self.items.get_mut(index) {
            if item.action == ToolImportAction::Create && !schedule.is_enabled {
                item.is_selected_by_default = false;
            }
        }
    }

    /// What a step pages that is meant for some rotations of a schedule only:
    /// a note for each OneUptime schedule that has other rotations on it too.
    fn shared_rotation_notes(&self, schedule_id: &str, keys: &[String]) -> Vec<ToolImportNote> {
        let schedules = &self.snapshot.schedules;
        let schedule = schedules.iter().find(|item| item.source_id == schedule_id);
        let item = (self.items.iter())
            .find(|item| item.kind == Kind::OnCallSchedule && item.source_id == schedule_id);
        let (Some(schedule), Some(item)) = (schedule, item) else {
            return Vec::new();
        };
        let parts: Vec<SchedulePart> = match item.action {
            ToolImportAction::Skip => return Vec::new(),
            ToolImportAction::Create | ToolImportAction::Invite => planned_parts(schedule),
            ToolImportAction::Match | ToolImportAction::AlreadyImported => {
                (item.existing_record_id.iter())
                    .chain(item.additional_record_ids.iter().flatten())
                    .map(|id| self.schedule_in_project(schedule, id))
                    .collect()
            }
        };
        let names: Vec<&str> = keys
            .iter()
            .map(|key| {
                let rotation = schedule.rotations.iter().find(|one| &one.key == key);
                rotation.map_or(key.as_str(), |rotation| rotation.name.as_str())
            })
            .collect();
        parts_with_rotations(&parts, keys)
            .into_iter()
            .filter(|(_, is_shared)| *is_shared)
            .map(|(part, _)| {
                note_with(
                    NoteCode::PolicyOneRotation,
                    [
                        ("rotation", NoteValue::from(names.join(", "))),
                        ("schedule", NoteValue::from(&part.known_by)),
                    ],
                )
            })
            .collect()
    }

    /// The project's schedule `id`, as (a part of) `schedule`.
    fn schedule_in_project(&self, schedule: &ImportedSchedule, id: &str) -> SchedulePart {
        let existing = self.state.existing_by_kind.get(&Kind::OnCallSchedule);
        let name = existing
            .and_then(|records| records.iter().find(|record| record.id == id))
            .map_or(&schedule.name, |record| &record.name);
        let layer_names = self.state.layer_names_by_schedule_id.get(id);
        existing_part(
            schedule,
            name.clone(),
            layer_names.map_or(&[][..], Vec::as_slice),
        )
    }

    /// The keys of the items planned so far that are not left out.
    fn keys_that_come_over(&self) -> HashSet<String> {
        self.items
            .iter()
            .filter(|item| item.action != ToolImportAction::Skip)
            .map(|item| item.key.clone())
            .collect()
    }

    /// `coming`: the keys of the people, teams and schedules that come over.
    fn plan_policy(&mut self, policy: &ImportedPolicy, coming: &HashSet<String>) {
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
        for level in &policy.levels {
            for (schedule_id, keys) in &level.rotation_keys_by_schedule {
                for shared in self.shared_rotation_notes(schedule_id, keys) {
                    if !notes.contains(&shared) {
                        notes.push(shared);
                    }
                }
            }
        }
        if self.access.is_limited_to_one_level_per_policy && policy.levels.len() > 1 {
            notes.push(note(NoteCode::PolicyFreePlanOneLevel));
        }
        let targets: Vec<Vec<String>> = policy.levels.iter().map(target_keys).collect();
        let steps: Vec<(f64, bool)> = policy
            .levels
            .iter()
            .zip(&targets)
            .map(|(level, keys)| {
                let pages_somebody = keys.iter().any(|key| coming.contains(key));
                (level.escalate_after_minutes, pages_somebody)
            })
            .collect();
        if steps.iter().any(|(_, pages_somebody)| *pages_somebody) {
            let waits = StepWaits::new(&steps, policy.repeat_times > 0);
            let minutes = noted_first_wait(&notes) + waits.before_first;
            note_first_wait(&mut notes, minutes);
        }
        let mut references: Vec<String> = targets.into_iter().flatten().collect();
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
            name_variants: None,
            create_refusal: None,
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
        let mut others: Vec<String> = Vec::new();
        if let Some(previous) = self.previous(data.kind, data.source_id).cloned() {
            others = self
                .all_previous(data.kind, data.source_id)
                .into_iter()
                .filter(|record| record.still_exists && record.source_id != data.source_id)
                .map(|record| record.record_id.clone())
                .collect();
            if previous.still_exists {
                item.existing_record_id = Some(previous.record_id);
                item.additional_record_ids = (!others.is_empty()).then_some(others);
                self.plan_what_is_there(&mut item);
                self.items.push(item);
                return index;
            }
            item.notes.push(note(NoteCode::ImportedBeforeDeletedSince));
        }
        let wanted = normalize_import_name(data.name);
        let variants = data.name_variants.unwrap_or_else(|| vec![wanted.clone()]);
        let existing = self
            .state
            .existing_by_kind
            .get(&data.kind)
            .and_then(|records| {
                records
                    .iter()
                    .find(|record| variants.contains(&normalize_import_name(&record.name)))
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
        if let Some(refusal) = self
            .access
            .create_refusals
            .get(&data.kind)
            .cloned()
            .or(data.create_refusal)
        {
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
        if let Some(limit) = self.take_plan_room(data.kind) {
            self.skip(item, limit);
            return index;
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
        // What it became besides the one that was deleted stays, and is not made twice.
        item.additional_record_ids = (!others.is_empty()).then_some(others);
        item.action = ToolImportAction::Create;
        item.is_selectable = true;
        item.is_selected_by_default = true;
        self.items.push(item);
        index
    }
}

/// The keys of the items a level pages.
fn target_keys(level: &ImportedPolicyLevel) -> Vec<String> {
    let people = level.person_source_ids.iter();
    let teams = level.team_source_ids.iter();
    let schedules = level.schedule_source_ids.iter();
    (people.map(|id| item_key(Kind::Person, id)))
        .chain(teams.map(|id| item_key(Kind::Team, id)))
        .chain(schedules.map(|id| item_key(Kind::OnCallSchedule, id)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::types::{
        ImportedIncidentSeverity, ImportedRestriction, ImportedRotation, ImportedStatusPageGroup,
        ImportedStatusPageResource, ImportedWeeklyWindow, ToolImportSource,
    };
    use std::collections::BTreeMap;

    /// `normalizeImportName`: two records are of one name whatever its case and its spaces.
    #[test]
    fn a_name_is_compared_without_its_case_and_its_spare_spaces() {
        assert_eq!(normalize_import_name("  Ops  Team "), "ops team");
        assert_eq!(normalize_import_name("ops\tteam"), "ops team");
        assert_eq!(normalize_import_name("   "), "");
    }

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
                    rotation_keys_by_schedule: BTreeMap::new(),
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

    // ---- Monitors, status pages and subscribers (`ToolImportPlannerMonitoring.test.ts`).

    fn monitor(source_id: &str) -> ImportedMonitor {
        ImportedMonitor {
            source_id: source_id.into(),
            name: format!("Site {source_id}"),
            source_type: "http".into(),
            monitor_type: Some("Website".into()),
            destination: Some(format!("https://site-{source_id}.example.com")),
            interval_seconds: Some(300.0),
            ..ImportedMonitor::default()
        }
    }

    fn manual(source_id: &str) -> ImportedMonitor {
        ImportedMonitor {
            monitor_type: Some("Manual".into()),
            destination: None,
            ..monitor(source_id)
        }
    }

    fn status_page(source_id: &str, monitor_source_ids: &[&str]) -> ImportedStatusPage {
        ImportedStatusPage {
            source_id: source_id.into(),
            name: format!("Page {source_id}"),
            description: None,
            page_title: None,
            page_description: None,
            is_public: true,
            history_days: None,
            allows_email_subscribers: None,
            allows_subscribers_to_choose_resources: None,
            is_hidden_from_search_engines: None,
            groups: Vec::new(),
            resources: monitor_source_ids
                .iter()
                .map(|id| ImportedStatusPageResource {
                    key: (*id).into(),
                    monitor_source_id: (*id).into(),
                    group_key: None,
                    display_name: format!("Site {id}"),
                    display_description: None,
                    show_uptime_percent: true,
                    show_status_history_chart: true,
                })
                .collect(),
            notes: Vec::new(),
        }
    }

    fn subscriber(source_id: &str, status_page_source_id: &str) -> ImportedStatusPageSubscriber {
        ImportedStatusPageSubscriber {
            source_id: source_id.into(),
            email: format!("{source_id}@example.com"),
            status_page_source_id: status_page_source_id.into(),
            resource_keys: Vec::new(),
            skip_reason: None,
            notes: Vec::new(),
        }
    }

    fn uptime_snapshot() -> ToolImportSnapshot {
        ToolImportSnapshot::empty(
            ToolImportSource::UptimeRobot,
            "2026-01-01T00:00:00.000Z".into(),
        )
    }

    fn with_plan_room(kind: Kind, room: i64, limit: i64) -> Access {
        let mut access = Access::default();
        access.plan_room_by_kind.insert(
            kind,
            PlanRoom {
                room,
                limit,
                note_code: None,
            },
        );
        access
    }

    fn found<'p>(plan: &'p ToolImportPlan, kind: Kind, source_id: &str) -> &'p ToolImportPlanItem {
        let key = item_key(kind, source_id);
        plan.items
            .iter()
            .find(|item| item.key == key)
            .unwrap_or_else(|| unreachable!("no item {key} in the plan"))
    }

    fn actions(plan: &ToolImportPlan) -> Vec<(String, ToolImportAction)> {
        plan.items
            .iter()
            .map(|item| (item.source_id.clone(), item.action))
            .collect()
    }

    #[test]
    fn a_monitor_oneuptime_checks_the_same_way_is_created_ticked_saying_what_it_checks() {
        let mut snapshot = uptime_snapshot();
        let mut every_three_minutes = monitor("2");
        every_three_minutes.interval_seconds = Some(180.0);
        let heartbeat = ImportedMonitor {
            monitor_type: Some("Incoming Request".into()),
            destination: None,
            interval_seconds: Some(86_400.0),
            ..monitor("3")
        };
        let paused = ImportedMonitor {
            is_paused: true,
            ..monitor("5")
        };
        snapshot.monitors = vec![
            monitor("1"),
            every_three_minutes,
            heartbeat,
            manual("4"),
            paused,
        ];
        let plan = build_plan(&snapshot, &ProjectState::default(), &Access::default());
        let first = found(&plan, Kind::Monitor, "1");
        assert_eq!(first.action, ToolImportAction::Create);
        assert!(first.is_selectable && first.is_selected_by_default);
        assert_eq!(
            first.summary,
            ToolImportItemSummary {
                monitor_type: Some("Website".into()),
                destination: Some("https://site-1.example.com".into()),
                interval_seconds: Some(300),
                ..ToolImportItemSummary::default()
            }
        );
        // Every three minutes: OneUptime's closest is every two.
        assert_eq!(
            found(&plan, Kind::Monitor, "2").summary.interval_seconds,
            Some(120)
        );
        // Heartbeats and manual monitors are not checked on an interval.
        assert_eq!(
            found(&plan, Kind::Monitor, "3").summary,
            ToolImportItemSummary {
                monitor_type: Some("Incoming Request".into()),
                ..ToolImportItemSummary::default()
            }
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "4").action,
            ToolImportAction::Create
        );
        // Paused in the tool: offered unticked.
        let paused = found(&plan, Kind::Monitor, "5");
        assert_eq!(paused.action, ToolImportAction::Create);
        assert!(paused.is_selectable && !paused.is_selected_by_default);
    }

    #[test]
    fn a_check_or_an_address_oneuptime_cannot_take_is_named_in_the_tools_words() {
        let mut snapshot = uptime_snapshot();
        let port = |id: &str, port: Option<i64>| ImportedMonitor {
            monitor_type: Some("Port".into()),
            destination: Some("db.example.com".into()),
            port,
            ..monitor(id)
        };
        snapshot.monitors = vec![
            ImportedMonitor {
                monitor_type: None,
                source_type: "UDP".into(),
                ..monitor("udp")
            },
            ImportedMonitor {
                monitor_type: None,
                source_type: "port".into(),
                skip_reason: Some(note(NoteCode::MonitorUpsideDown)),
                ..monitor("upside-down")
            },
            ImportedMonitor {
                monitor_type: Some("Kubernetes".into()),
                ..monitor("kubernetes")
            },
            ImportedMonitor {
                destination: Some("ftp://files.example.com".into()),
                ..monitor("ftp")
            },
            ImportedMonitor {
                destination: Some(String::new()),
                ..monitor("empty")
            },
            port("no-port", None),
            port("big-port", Some(70_000)),
            ImportedMonitor {
                monitor_type: Some("DNS".into()),
                destination: Some("not a name!".into()),
                ..monitor("dns")
            },
            ImportedMonitor {
                monitor_type: Some("Ping".into()),
                destination: Some("10.0.0.1".into()),
                ..monitor("ping")
            },
        ];
        let plan = build_plan(&snapshot, &ProjectState::default(), &Access::default());
        let udp = found(&plan, Kind::Monitor, "udp");
        assert_eq!(udp.action, ToolImportAction::Skip);
        assert!(!udp.is_selectable);
        assert_eq!(
            udp.reason,
            Some(note_with(
                NoteCode::MonitorTypeNotSupported,
                [("type", NoteValue::from("UDP"))]
            ))
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "upside-down").reason,
            Some(note(NoteCode::MonitorUpsideDown))
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "kubernetes")
                .reason
                .as_ref()
                .map(|reason| reason.code),
            Some(NoteCode::MonitorTypeNotSupported)
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "ftp").reason,
            Some(note_with(
                NoteCode::MonitorAddressUnreadable,
                [("address", NoteValue::from("ftp://files.example.com"))]
            ))
        );
        for id in ["empty", "no-port", "big-port", "dns"] {
            let item = found(&plan, Kind::Monitor, id);
            assert_eq!(item.action, ToolImportAction::Skip, "{id}");
            assert_eq!(
                item.reason.as_ref().map(|reason| reason.code),
                Some(NoteCode::MonitorAddressUnreadable),
                "{id}"
            );
        }
        assert_eq!(
            found(&plan, Kind::Monitor, "ping").action,
            ToolImportAction::Create
        );
        // Nothing is dropped.
        assert_eq!(plan.items.len(), 9);
    }

    #[test]
    fn the_projects_own_monitor_is_used_when_its_type_name_and_address_all_match() {
        let existing = |id: &str,
                        name: &str,
                        monitor_type: &str,
                        destination: &str,
                        port: Option<i64>,
                        record: Option<&str>| {
            ExistingMonitor {
                id: id.into(),
                name: name.into(),
                monitor_type: monitor_type.into(),
                address_key: monitor_match_key(Some(monitor_type), Some(destination), port, record),
            }
        };
        let state = ProjectState {
            existing_monitors: vec![
                existing(
                    "m-home",
                    "Home page",
                    "Website",
                    "https://EXAMPLE.com",
                    None,
                    None,
                ),
                existing(
                    "m-db",
                    "Database",
                    "Port",
                    "db.example.com",
                    Some(5432),
                    None,
                ),
                existing("m-mx", "Mail", "DNS", "example.com", None, Some("MX")),
            ],
            ..ProjectState::default()
        };
        let with = |id: &str, name: &str, monitor_type: &str, destination: &str| ImportedMonitor {
            name: name.into(),
            monitor_type: Some(monitor_type.into()),
            destination: Some(destination.into()),
            ..monitor(id)
        };
        let mut snapshot = uptime_snapshot();
        snapshot.monitors = vec![
            // Case and a trailing slash aside, the same check.
            with("1", " home  PAGE ", "Website", "https://example.com/"),
            with("2", "Home page", "Website", "https://example.org"),
            with("3", "Home page", "API", "https://example.com"),
            with("4", "Front page", "Website", "https://example.com"),
            ImportedMonitor {
                port: Some(5432),
                ..with("5", "Database", "Port", "DB.example.com")
            },
            ImportedMonitor {
                port: Some(5433),
                ..with("6", "Database", "Port", "db.example.com")
            },
            ImportedMonitor {
                dns_record_type: Some("MX".into()),
                ..with("7", "Mail", "DNS", "example.com.")
            },
            ImportedMonitor {
                dns_record_type: Some("TXT".into()),
                ..with("8", "Mail", "DNS", "example.com")
            },
        ];
        let plan = build_plan(&snapshot, &state, &Access::default());
        let home = found(&plan, Kind::Monitor, "1");
        assert_eq!(home.action, ToolImportAction::Match);
        assert_eq!(home.existing_record_id.as_deref(), Some("m-home"));
        assert!(!home.is_selectable);
        assert_eq!(
            home.reason,
            Some(note_with(
                NoteCode::MonitorAlreadyChecked,
                [("name", NoteValue::from("Home page"))]
            ))
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "5")
                .existing_record_id
                .as_deref(),
            Some("m-db")
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "7")
                .existing_record_id
                .as_deref(),
            Some("m-mx")
        );
        for id in ["2", "3", "4", "6", "8"] {
            assert_eq!(
                found(&plan, Kind::Monitor, id).action,
                ToolImportAction::Create,
                "{id}"
            );
        }
    }

    #[test]
    fn the_plans_room_counts_monitors_that_are_checked_and_a_paused_one_never_takes_the_last() {
        let mut snapshot = uptime_snapshot();
        snapshot.monitors = vec![
            monitor("1"),
            manual("2"),
            monitor("3"),
            monitor("4"),
            manual("5"),
        ];
        let plan = build_plan(
            &snapshot,
            &ProjectState::default(),
            &with_plan_room(Kind::Monitor, 2, 5),
        );
        assert_eq!(
            actions(&plan),
            vec![
                ("1".to_string(), ToolImportAction::Create),
                ("2".to_string(), ToolImportAction::Create),
                ("3".to_string(), ToolImportAction::Create),
                ("4".to_string(), ToolImportAction::Skip),
                ("5".to_string(), ToolImportAction::Create),
            ]
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "4").reason,
            Some(note_with(
                NoteCode::MonitorPlanLimit,
                [("limit", NoteValue::from(5_i64))]
            ))
        );
        // A plan of its own says its own limit.
        let mut own = with_plan_room(Kind::Monitor, 0, 3);
        if let Some(room) = own.plan_room_by_kind.get_mut(&Kind::Monitor) {
            room.note_code = Some(NoteCode::MonitorLimitReached);
        }
        let plan = build_plan(&snapshot, &ProjectState::default(), &own);
        assert_eq!(
            found(&plan, Kind::Monitor, "1").reason,
            Some(note_with(
                NoteCode::MonitorLimitReached,
                [("limit", NoteValue::from(3_i64))]
            ))
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "2").action,
            ToolImportAction::Create
        );

        let paused = |id: &str| ImportedMonitor {
            is_paused: true,
            ..monitor(id)
        };
        snapshot.monitors = vec![paused("1"), monitor("2"), paused("3"), monitor("4")];
        let plan = build_plan(
            &snapshot,
            &ProjectState::default(),
            &with_plan_room(Kind::Monitor, 2, 10),
        );
        // The tool's order is kept.
        assert_eq!(
            actions(&plan),
            vec![
                ("1".to_string(), ToolImportAction::Skip),
                ("2".to_string(), ToolImportAction::Create),
                ("3".to_string(), ToolImportAction::Skip),
                ("4".to_string(), ToolImportAction::Create),
            ]
        );
    }

    #[test]
    fn a_status_page_names_the_monitors_it_shows_and_says_what_the_plan_does_not_allow() {
        let mut snapshot = uptime_snapshot();
        snapshot.monitors = vec![monitor("1"), monitor("2")];
        let mut grouped = status_page("p1", &["1", "2", "1"]);
        grouped.groups = vec![
            ImportedStatusPageGroup {
                key: "g1".into(),
                name: "Website".into(),
                description: None,
            },
            ImportedStatusPageGroup {
                key: "g2".into(),
                name: "API".into(),
                description: None,
            },
        ];
        let mut private = status_page("private", &[]);
        private.is_public = false;
        let mut choosing = status_page("choosing", &[]);
        choosing.allows_subscribers_to_choose_resources = Some(true);
        let mut matched = status_page("matched", &[]);
        matched.name = "acme STATUS".into();
        matched.is_public = false;
        snapshot.status_pages = vec![
            grouped,
            status_page("flat", &[]),
            private,
            choosing,
            matched,
        ];
        let mut state = ProjectState::default();
        state.existing_by_kind.insert(
            Kind::StatusPage,
            vec![ExistingRecord {
                id: "sp-1".into(),
                name: "Acme status".into(),
            }],
        );

        let plan = build_plan(&snapshot, &state, &Access::default());
        let page = found(&plan, Kind::StatusPage, "p1");
        assert_eq!(page.action, ToolImportAction::Create);
        assert!(page.is_selectable && page.is_selected_by_default);
        assert_eq!(page.summary.resource_count, Some(3));
        assert_eq!(page.summary.group_count, Some(2));
        // Each monitor once: ticking the page ticks them too.
        assert_eq!(
            page.references,
            vec![item_key(Kind::Monitor, "1"), item_key(Kind::Monitor, "2")]
        );
        let flat = found(&plan, Kind::StatusPage, "flat");
        assert_eq!(
            flat.summary,
            ToolImportItemSummary {
                resource_count: Some(0),
                ..ToolImportItemSummary::default()
            }
        );
        let matched = found(&plan, Kind::StatusPage, "matched");
        assert_eq!(matched.action, ToolImportAction::Match);
        assert_eq!(matched.existing_record_id.as_deref(), Some("sp-1"));
        assert_eq!(
            matched.reason,
            Some(note_with(
                NoteCode::NameExists,
                [("name", NoteValue::from("Acme status"))]
            ))
        );
        assert!(found(&plan, Kind::StatusPage, "choosing").notes.is_empty());

        let growth = note_with(NoteCode::NeedsPlan, [("plan", NoteValue::from("Growth"))]);
        let refused = Access {
            private_status_page_refusal: Some(growth.clone()),
            subscriber_choice_refusal: Some(note_with(
                NoteCode::NeedsPlan,
                [("plan", NoteValue::from("Scale"))],
            )),
            status_page_group_refusal: Some(growth.clone()),
            ..Access::default()
        };
        let plan = build_plan(&snapshot, &state, &refused);
        // A private page comes over private or not at all.
        let private = found(&plan, Kind::StatusPage, "private");
        assert_eq!(private.action, ToolImportAction::Skip);
        assert_eq!(private.reason, Some(growth));
        // The project's own page of that name is that page, whatever its plan.
        assert_eq!(
            found(&plan, Kind::StatusPage, "matched").action,
            ToolImportAction::Match
        );
        let choosing = found(&plan, Kind::StatusPage, "choosing");
        assert_eq!(choosing.action, ToolImportAction::Create);
        assert_eq!(
            choosing.notes,
            vec![note_with(
                NoteCode::StatusPageSubscriberChoiceNeedsPlan,
                [("plan", NoteValue::from("Scale"))]
            )]
        );
        // No groups will be made: the summary does not count them.
        let page = found(&plan, Kind::StatusPage, "p1");
        assert_eq!(page.summary.group_count, None);
        assert_eq!(
            page.notes,
            vec![note_with(
                NoteCode::StatusPageGroupsNeedPlan,
                [("plan", NoteValue::from("Growth"))]
            )]
        );
        assert!(found(&plan, Kind::StatusPage, "flat").notes.is_empty());
        let not_allowed = Access {
            status_page_group_refusal: Some(note(NoteCode::NoPermission)),
            ..Access::default()
        };
        let plan = build_plan(&snapshot, &state, &not_allowed);
        assert_eq!(
            found(&plan, Kind::StatusPage, "p1").notes,
            vec![note(NoteCode::StatusPageGroupsNotAllowed)]
        );

        // The plan's room counts status pages.
        let plan = build_plan(&snapshot, &state, &with_plan_room(Kind::StatusPage, 1, 1));
        assert_eq!(
            found(&plan, Kind::StatusPage, "p1").action,
            ToolImportAction::Create
        );
        assert_eq!(
            found(&plan, Kind::StatusPage, "flat").reason,
            Some(note_with(
                NoteCode::StatusPagePlanLimit,
                [("limit", NoteValue::from(1_i64))]
            ))
        );
    }

    #[test]
    fn a_subscriber_is_offered_unticked_on_the_page_that_comes_over_once_per_page() {
        let mut snapshot = uptime_snapshot();
        snapshot.status_pages = vec![status_page("p1", &[]), status_page("p2", &[])];
        let mut unconfirmed = subscriber("bob", "p1");
        unconfirmed.skip_reason = Some(note(NoteCode::SubscriberNotConfirmed));
        let mut twice = subscriber("ann-2", "p1");
        twice.email = "ANN@example.com".into();
        let mut first = subscriber("ann-1", "p1");
        first.email = "ann@example.com".into();
        let mut other_page = subscriber("ann-3", "p2");
        other_page.email = "ann@example.com".into();
        snapshot.status_page_subscribers = vec![
            subscriber("cy", "p1"),
            unconfirmed,
            subscriber("carol", "missing"),
            first,
            twice,
            other_page,
        ];
        let plan = build_plan(&snapshot, &ProjectState::default(), &Access::default());
        let cy = found(&plan, Kind::StatusPageSubscriber, "cy");
        assert_eq!(cy.name, "cy@example.com");
        assert_eq!(cy.action, ToolImportAction::Create);
        // Only with the person's tick and their word.
        assert!(cy.is_selectable && !cy.is_selected_by_default);
        assert_eq!(cy.summary.status_page_name.as_deref(), Some("Page p1"));
        assert_eq!(cy.references, vec![item_key(Kind::StatusPage, "p1")]);
        assert_eq!(
            found(&plan, Kind::StatusPageSubscriber, "bob").reason,
            Some(note(NoteCode::SubscriberNotConfirmed))
        );
        let carol = found(&plan, Kind::StatusPageSubscriber, "carol");
        assert_eq!(carol.reason, Some(note(NoteCode::SubscriberPageLeftOut)));
        assert_eq!(carol.summary, ToolImportItemSummary::default());
        assert_eq!(
            found(&plan, Kind::StatusPageSubscriber, "ann-1").action,
            ToolImportAction::Create
        );
        let twice = found(&plan, Kind::StatusPageSubscriber, "ann-2");
        assert_eq!(twice.action, ToolImportAction::Skip);
        assert_eq!(
            twice.reason,
            Some(note(NoteCode::SubscriberAlreadySubscribed))
        );
        assert_eq!(
            found(&plan, Kind::StatusPageSubscriber, "ann-3").action,
            ToolImportAction::Create
        );

        // The page itself is refused: so are its subscribers.
        let mut refusals = Access::default();
        refusals
            .create_refusals
            .insert(Kind::StatusPage, note(NoteCode::NoPermission));
        let plan = build_plan(&snapshot, &ProjectState::default(), &refusals);
        assert_eq!(
            found(&plan, Kind::StatusPageSubscriber, "cy").reason,
            Some(note(NoteCode::SubscriberPageLeftOut))
        );

        // The plan's room and the person's permissions count subscribers.
        let plan = build_plan(
            &snapshot,
            &ProjectState::default(),
            &with_plan_room(Kind::StatusPageSubscriber, 1, 100),
        );
        assert_eq!(
            found(&plan, Kind::StatusPageSubscriber, "ann-1").reason,
            Some(note_with(
                NoteCode::SubscriberPlanLimit,
                [("limit", NoteValue::from(100_i64))]
            ))
        );
        let mut refusals = Access::default();
        refusals
            .create_refusals
            .insert(Kind::StatusPageSubscriber, note(NoteCode::NoPermission));
        let plan = build_plan(&snapshot, &ProjectState::default(), &refusals);
        assert_eq!(
            found(&plan, Kind::StatusPageSubscriber, "cy").reason,
            Some(note(NoteCode::NoPermission))
        );
    }

    #[test]
    fn someone_already_following_the_projects_page_is_that_subscriber() {
        let mut snapshot = uptime_snapshot();
        snapshot.status_pages = vec![status_page("p1", &[])];
        snapshot.status_page_subscribers = vec![subscriber("ann", "p1"), subscriber("bob", "p1")];
        let mut state = ProjectState::default();
        state.existing_by_kind.insert(
            Kind::StatusPage,
            vec![ExistingRecord {
                id: "SP-1".into(),
                name: "Page p1".into(),
            }],
        );
        state.subscriber_emails_by_status_page_id.insert(
            "sp-1".into(),
            HashSet::from(["ann@example.com".to_string()]),
        );
        let plan = build_plan(&snapshot, &state, &Access::default());
        let ann = found(&plan, Kind::StatusPageSubscriber, "ann");
        assert_eq!(ann.action, ToolImportAction::Match);
        assert_eq!(ann.existing_record_id.as_deref(), Some("SP-1"));
        assert_eq!(
            ann.reason,
            Some(note(NoteCode::SubscriberAlreadySubscribed))
        );
        // Someone new to that page joins it.
        assert_eq!(
            found(&plan, Kind::StatusPageSubscriber, "bob").action,
            ToolImportAction::Create
        );
    }

    // ---- A page that came over before.

    /// The plan of the page "p1", which shows m1 to m5, in a project where an earlier import made
    /// it with m1 to m3 on it, and somebody took m3 off since. m4 has come over since then, and m5
    /// was never read before.
    fn page_again(
        is_complete: bool,
        change: impl FnOnce(&mut ToolImportSnapshot, &mut ProjectState),
        access: &Access,
    ) -> ToolImportPlan {
        let mut snapshot = uptime_snapshot();
        let monitors = ["m1", "m2", "m3", "m4", "m5"];
        snapshot.monitors = monitors.map(monitor).to_vec();
        snapshot.status_pages = vec![status_page("p1", &monitors)];
        let mut state = ProjectState::default();
        let made = monitors[..4].iter().map(|id| (Kind::Monitor, *id, true));
        for (kind, id, is_complete) in made.chain([(Kind::StatusPage, "p1", is_complete)]) {
            state.previous_records.push(PreviousRecord {
                kind,
                source_id: id.into(),
                record_id: format!("record of {id}"),
                is_complete,
                still_exists: true,
            });
        }
        let parts = PageParts {
            monitor_ids: HashSet::from(["record of m1".to_string(), "record of m2".to_string()]),
            newer_source_ids: HashSet::from(["m4".to_string()]),
        };
        state
            .parts_by_status_page_id
            .insert("record of p1".into(), parts);
        change(&mut snapshot, &mut state);
        build_plan(&snapshot, &state, access)
    }

    fn about_parts(code: NoteCode, names: &[&str]) -> Vec<ToolImportNote> {
        names
            .iter()
            .map(|name| note_with(code, [("name", NoteValue::from(*name))]))
            .collect()
    }

    #[test]
    fn a_page_is_offered_what_was_added_to_it_since_it_came_over() {
        let plan = page_again(true, |_, _| {}, &Access::default());
        let page = found(&plan, Kind::StatusPage, "p1");
        assert_eq!(page.action, ToolImportAction::Create);
        assert!(page.is_selectable && page.is_selected_by_default);
        assert_eq!(page.existing_record_id.as_deref(), Some("record of p1"));
        assert_eq!(page.reason, None);
        // Not m3, which somebody took off.
        let added = about_parts(NoteCode::StatusPagePartAdded, &["Site m4", "Site m5"]);
        assert_eq!(page.notes, added);

        // Nothing is new: it is there.
        let plan = page_again(
            true,
            |snapshot, state| {
                snapshot.monitors.truncate(3);
                snapshot.status_pages[0].resources.truncate(3);
                state.previous_records.retain(|made| made.source_id != "m4");
            },
            &Access::default(),
        );
        let page = found(&plan, Kind::StatusPage, "p1");
        assert_eq!(page.action, ToolImportAction::AlreadyImported);
        assert_eq!(page.reason, Some(note(NoteCode::AlreadyImported)));
        assert!(!page.is_selectable && page.notes.is_empty());

        // A paused monitor starts unticked, and so does the page that only lacks that one.
        let plan = page_again(
            true,
            |snapshot, state| {
                snapshot.monitors[4].is_paused = true;
                if let Some(parts) = state.parts_by_status_page_id.get_mut("record of p1") {
                    parts.monitor_ids.insert("record of m4".into());
                }
            },
            &Access::default(),
        );
        let page = found(&plan, Kind::StatusPage, "p1");
        assert!(page.is_selectable && !page.is_selected_by_default);
        let added = about_parts(NoteCode::StatusPagePartAdded, &["Site m5"]);
        assert_eq!(page.notes, added);
    }

    #[test]
    fn a_page_that_was_not_finished_gets_all_it_lacks() {
        let plan = page_again(false, |_, _| {}, &Access::default());
        let page = found(&plan, Kind::StatusPage, "p1");
        assert_eq!(page.action, ToolImportAction::Create);
        assert!(page.is_selectable && page.is_selected_by_default);
        assert_eq!(page.notes, vec![note(NoteCode::UnfinishedIsCompleted)]);
    }

    #[test]
    fn what_an_import_cannot_put_on_a_page_is_named_to_be_added_by_hand() {
        // m5 is a monitor that the project has: whether it was ever on the page is not known.
        let plan = page_again(
            true,
            |snapshot, state| {
                snapshot.monitors.remove(3);
                state.existing_monitors.push(ExistingMonitor {
                    id: "own".into(),
                    name: "Site m5".into(),
                    monitor_type: "Website".into(),
                    address_key: monitor_match_key(
                        Some("Website"),
                        Some("https://site-m5.example.com"),
                        None,
                        None,
                    ),
                });
            },
            &Access::default(),
        );
        assert_eq!(
            found(&plan, Kind::Monitor, "m5").action,
            ToolImportAction::Match
        );
        let page = found(&plan, Kind::StatusPage, "p1");
        assert_eq!(page.action, ToolImportAction::AlreadyImported);
        let by_hand = about_parts(NoteCode::StatusPagePartByHand, &["Site m5"]);
        assert_eq!(page.notes, by_hand);

        // Whoever may not make a page puts nothing on one.
        let mut access = Access::default();
        access
            .create_refusals
            .insert(Kind::StatusPage, note(NoteCode::NoPermission));
        let plan = page_again(true, |_, _| {}, &access);
        let page = found(&plan, Kind::StatusPage, "p1");
        assert!(!page.is_selectable);
        let by_hand = about_parts(NoteCode::StatusPagePartByHand, &["Site m4", "Site m5"]);
        assert_eq!(page.notes, by_hand);
    }

    #[test]
    fn a_subscriber_whose_parts_the_page_does_not_all_show_follows_the_whole_page() {
        let plan = page_again(
            true,
            |snapshot, _| {
                let following = |id: &str, keys: &[&str]| ImportedStatusPageSubscriber {
                    resource_keys: keys.iter().map(|key| (*key).to_string()).collect(),
                    ..subscriber(id, "p1")
                };
                snapshot.status_page_subscribers = vec![
                    following("all", &[]),
                    following("there", &["m1", "m2"]),
                    following("coming", &["m1", "m4", "m5"]),
                    following("gone", &["m1", "m3"]),
                    following("never", &["m9"]),
                ];
            },
            &Access::default(),
        );
        let follows_the_page = |id| {
            let subscriber = found(&plan, Kind::StatusPageSubscriber, id);
            assert_eq!(subscriber.action, ToolImportAction::Create);
            subscriber.notes == vec![note(NoteCode::SubscriberFollowsWholePage)]
        };
        assert_eq!(
            ["all", "there", "coming", "gone", "never"].map(follows_the_page),
            [false, false, false, true, true]
        );
    }

    #[test]
    fn incident_settings_are_matched_by_what_they_mean_and_made_when_new() {
        let mut snapshot = uptime_snapshot();
        snapshot.incident_severities = vec![ImportedIncidentSeverity {
            source_id: "sev1".into(),
            name: "Critical Incident".into(),
            description: None,
            order: 1,
            notes: Vec::new(),
        }];
        let state_of = |id: &str, kind: ImportedIncidentStateKind| ImportedIncidentState {
            source_id: id.into(),
            name: format!("State {id}"),
            description: None,
            kind,
            source_category: "live".into(),
            order: 1,
            notes: Vec::new(),
        };
        snapshot.incident_states = vec![
            state_of("triage", ImportedIncidentStateKind::Created),
            state_of("fixing", ImportedIncidentStateKind::InProgress),
            state_of("closed", ImportedIncidentStateKind::Resolved),
            state_of("declined", ImportedIncidentStateKind::NotNeeded),
        ];
        let role_of = |id: &str, kind: ImportedIncidentRoleKind| ImportedIncidentRole {
            source_id: id.into(),
            name: format!("Role {id}"),
            description: None,
            kind,
            notes: Vec::new(),
        };
        snapshot.incident_roles = vec![
            role_of("lead", ImportedIncidentRoleKind::Lead),
            role_of("reporter", ImportedIncidentRoleKind::Reporter),
            role_of("scribe", ImportedIncidentRoleKind::Custom),
        ];
        let field_of = |id: &str, field_type: Option<&str>, is_from_catalog: bool| {
            ImportedIncidentCustomField {
                source_id: id.into(),
                name: format!("Field {id}"),
                description: None,
                field_type: field_type.map(ToString::to_string),
                options: vec!["a".into(), "b".into()],
                is_from_catalog,
                notes: Vec::new(),
            }
        };
        snapshot.incident_custom_fields = vec![
            field_of("team", Some("Dropdown"), false),
            field_of("catalog", Some("Dropdown"), true),
            field_of("odd", None, false),
        ];
        let mut state = ProjectState::default();
        state.existing_by_kind.insert(
            Kind::IncidentSeverity,
            vec![ExistingRecord {
                id: "sev-critical".into(),
                name: "Critical".into(),
            }],
        );
        let existing = |id: &str, name: &str| {
            Some(ExistingRecord {
                id: id.into(),
                name: name.into(),
            })
        };
        state.created_incident_state = existing("st-created", "Identified");
        state.resolved_incident_state = existing("st-resolved", "Resolved");
        state.primary_incident_role = existing("role-commander", "Incident Commander");
        let plan = build_plan(&snapshot, &state, &Access::default());

        // "Critical Incident" is the project's "Critical".
        let severity = found(&plan, Kind::IncidentSeverity, "sev1");
        assert_eq!(severity.action, ToolImportAction::Match);
        assert_eq!(severity.existing_record_id.as_deref(), Some("sev-critical"));
        let triage = found(&plan, Kind::IncidentState, "triage");
        assert_eq!(triage.existing_record_id.as_deref(), Some("st-created"));
        assert_eq!(
            triage.reason,
            Some(note_with(
                NoteCode::StateMatchedToCreated,
                [("state", NoteValue::from("Identified"))]
            ))
        );
        assert_eq!(
            found(&plan, Kind::IncidentState, "closed")
                .existing_record_id
                .as_deref(),
            Some("st-resolved")
        );
        assert_eq!(
            found(&plan, Kind::IncidentState, "fixing").action,
            ToolImportAction::Create
        );
        assert_eq!(
            found(&plan, Kind::IncidentState, "declined").reason,
            Some(note_with(
                NoteCode::StateNotNeeded,
                [("category", NoteValue::from("live"))]
            ))
        );
        assert_eq!(
            found(&plan, Kind::IncidentRole, "lead")
                .existing_record_id
                .as_deref(),
            Some("role-commander")
        );
        assert_eq!(
            found(&plan, Kind::IncidentRole, "reporter").reason,
            Some(note(NoteCode::RoleReporter))
        );
        assert_eq!(
            found(&plan, Kind::IncidentRole, "scribe").action,
            ToolImportAction::Create
        );
        let team = found(&plan, Kind::IncidentCustomField, "team");
        assert_eq!(team.action, ToolImportAction::Create);
        assert_eq!(team.summary.field_type.as_deref(), Some("Dropdown"));
        assert_eq!(team.summary.option_count, Some(2));
        assert_eq!(
            found(&plan, Kind::IncidentCustomField, "catalog").reason,
            Some(note(NoteCode::CustomFieldFromCatalog))
        );
        assert_eq!(
            found(&plan, Kind::IncidentCustomField, "odd").reason,
            Some(note(NoteCode::CustomFieldTypeNotSupported))
        );
    }

    #[test]
    fn disabled_services_and_split_or_unknown_tz_schedules_are_planned_with_notes() {
        let mut snap =
            ToolImportSnapshot::empty(ToolImportSource::PagerDuty, "2026-06-01T00:00:00Z".into());
        snap.services.push(ImportedService {
            source_id: "svc-off".into(),
            name: "Paused Service".into(),
            description: None,
            owner_team_source_ids: vec!["t1".into()],
            is_enabled: Some(false),
            notes: Vec::new(),
        });
        snap.schedules.push(ImportedSchedule {
            source_id: "sched-split".into(),
            name: "Split Schedule".into(),
            description: None,
            timezone: "Mars/Olympus".into(),
            is_enabled: false,
            owner_team_source_ids: vec!["t1".into()],
            rotations: vec![
                ImportedRotation {
                    key: "r1".into(),
                    name: "Primary".into(),
                    starts_at: "2026-01-01T00:00:00Z".into(),
                    first_hand_off_at: None,
                    interval_type: "Week".into(),
                    interval_count: 1,
                    restriction: None,
                    participant_source_ids: vec!["p1".into()],
                    precedence: None,
                    notes: vec![note(NoteCode::RotationApproximated)],
                },
                ImportedRotation {
                    key: "r2".into(),
                    name: "Secondary".into(),
                    starts_at: "2026-01-01T00:00:00Z".into(),
                    first_hand_off_at: None,
                    interval_type: "Week".into(),
                    interval_count: 1,
                    restriction: None,
                    participant_source_ids: vec!["p2".into()],
                    precedence: None,
                    notes: Vec::new(),
                },
            ],
            notes: Vec::new(),
        });
        let plan = build_plan(&snap, &ProjectState::default(), &Access::default());
        let svc = found(&plan, Kind::Service, "svc-off");
        assert_eq!(svc.action, ToolImportAction::Create);
        assert!(!svc.is_selected_by_default);
        let sched = found(&plan, Kind::OnCallSchedule, "sched-split");
        assert_eq!(sched.action, ToolImportAction::Create);
        assert!(!sched.is_selected_by_default);
        assert!(sched
            .notes
            .iter()
            .any(|n| n.code == NoteCode::TimezoneUnknown));
        assert!(sched
            .notes
            .iter()
            .any(|n| n.code == NoteCode::ScheduleSplit));
        assert!(sched
            .notes
            .iter()
            .any(|n| n.code == NoteCode::RotationApproximated));
        assert_eq!(sched.summary.timezone.as_deref(), Some("UTC"));
        assert!(sched.summary.schedule_count.unwrap_or(0) >= 2);
    }

    // ---- A step that pages one rotation of a schedule.

    fn rotation(key: &str, name: &str, from: &str, to: &str) -> ImportedRotation {
        ImportedRotation {
            key: key.into(),
            name: name.into(),
            starts_at: "2026-01-05T00:00:00Z".into(),
            first_hand_off_at: None,
            interval_type: "Week".into(),
            interval_count: 1,
            restriction: (from != to).then(|| ImportedRestriction::Weekly {
                windows: vec![ImportedWeeklyWindow {
                    start_day: from.into(),
                    start_time: "00:00".into(),
                    end_day: to.into(),
                    end_time: "00:00".into(),
                }],
            }),
            participant_source_ids: vec!["u1".into()],
            precedence: None,
            notes: Vec::new(),
        }
    }

    /// The schedule "Platform": Primary is on call round the clock, and beside
    /// it either Weekdays or Weekend. Each step of the policy pages the
    /// rotations `steps` names for it.
    fn steps_of_one_rotation(steps: &[&[&str]]) -> ToolImportSnapshot {
        let mut snapshot = ToolImportSnapshot::empty(
            ToolImportSource::IncidentIo,
            "2026-06-01T00:00:00.000Z".into(),
        );
        snapshot.schedules.push(ImportedSchedule {
            source_id: "s1".into(),
            name: "Platform".into(),
            description: None,
            timezone: "UTC".into(),
            is_enabled: true,
            owner_team_source_ids: Vec::new(),
            rotations: vec![
                rotation("r-primary", "Primary", "Monday", "Monday"),
                rotation("r-weekdays", "Weekdays", "Monday", "Saturday"),
                rotation("r-weekend", "Weekend", "Saturday", "Monday"),
            ],
            notes: Vec::new(),
        });
        snapshot.policies.push(ImportedPolicy {
            source_id: "p1".into(),
            name: "Urgent".into(),
            description: None,
            owner_team_source_ids: Vec::new(),
            levels: steps
                .iter()
                .map(|keys| ImportedPolicyLevel {
                    escalate_after_minutes: 5.0,
                    person_source_ids: Vec::new(),
                    team_source_ids: Vec::new(),
                    schedule_source_ids: vec!["s1".into()],
                    rotation_keys_by_schedule: BTreeMap::from([(
                        "s1".to_string(),
                        keys.iter().map(|key| (*key).to_string()).collect(),
                    )]),
                })
                .collect(),
            repeat_times: 0,
            is_unreadable: None,
            notes: Vec::new(),
        });
        snapshot
    }

    fn also_pages(rotation: &str, schedule: &str) -> ToolImportNote {
        note_with(
            NoteCode::PolicyOneRotation,
            [
                ("rotation", NoteValue::from(rotation)),
                ("schedule", NoteValue::from(schedule)),
            ],
        )
    }

    #[test]
    fn a_step_for_one_rotation_says_when_others_are_on_its_schedule() {
        let said = |steps: &[&[&str]], state: &ProjectState| {
            let plan = build_plan(&steps_of_one_rotation(steps), state, &Access::default());
            found(&plan, Kind::OnCallPolicy, "p1").notes.clone()
        };
        let empty = ProjectState::default();
        // Primary has a schedule of its own; Weekdays and Weekend share one.
        assert_eq!(said(&[&["r-primary"]], &empty), Vec::new());
        assert_eq!(said(&[&["r-weekdays", "r-weekend"]], &empty), Vec::new());
        assert_eq!(
            said(&[&["r-primary"], &["r-weekend"], &["r-weekend"]], &empty),
            vec![also_pages("Weekend", "Platform (Weekdays)")]
        );
        // One the schedule does not have pages everybody on call in it, and says so.
        assert_eq!(
            said(&[&["r-gone"]], &empty),
            vec![
                also_pages("r-gone", "Platform"),
                also_pages("r-gone", "Platform (Weekdays)"),
            ]
        );

        // The schedules an earlier import made are known by the names of their layers.
        let mut state = ProjectState::default();
        for (source_id, record_id, name, layers) in [
            ("s1", "one", "Platform", vec!["Primary"]),
            (
                "s1#2",
                "two",
                "Platform (Weekdays)",
                vec!["Weekdays", "Weekend"],
            ),
        ] {
            state.previous_records.push(PreviousRecord {
                kind: Kind::OnCallSchedule,
                source_id: source_id.into(),
                record_id: record_id.into(),
                is_complete: true,
                still_exists: true,
            });
            let schedules = state.existing_by_kind.entry(Kind::OnCallSchedule);
            schedules.or_default().push(ExistingRecord {
                id: record_id.into(),
                name: name.into(),
            });
            state.layer_names_by_schedule_id.insert(
                record_id.into(),
                layers.into_iter().map(ToString::to_string).collect(),
            );
        }
        assert_eq!(said(&[&["r-primary"]], &state), Vec::new());
        assert_eq!(
            said(&[&["r-weekend"]], &state),
            vec![also_pages("Weekend", "Platform (Weekdays)")]
        );

        // A schedule of the project that only has the name pages whoever is on call in it.
        state.previous_records.clear();
        assert_eq!(said(&[&["r-primary"]], &state), Vec::new());
        assert_eq!(
            said(&[&["r-weekend"]], &state),
            vec![also_pages("Weekend", "Platform")]
        );
    }

    #[test]
    fn a_policy_says_how_long_its_first_page_waits_in_the_tool() {
        let mut state = ProjectState::default();
        state
            .member_user_ids_by_email
            .insert("ann@example.com".into(), "user-ann".into());
        let said = |first_wait: f64, steps: &[(f64, &[&str])]| {
            let mut snapshot = snapshot();
            let policy = &mut snapshot.policies[0];
            note_first_wait(&mut policy.notes, first_wait);
            policy.levels = steps
                .iter()
                .map(|(minutes, people)| ImportedPolicyLevel {
                    escalate_after_minutes: *minutes,
                    person_source_ids: people.iter().map(|id| (*id).to_string()).collect(),
                    team_source_ids: Vec::new(),
                    schedule_source_ids: Vec::new(),
                    rotation_keys_by_schedule: BTreeMap::new(),
                })
                .collect();
            let plan = build_plan(&snapshot, &state, &Access::default());
            found(&plan, Kind::OnCallPolicy, "p1").notes.clone()
        };
        let waits = |minutes: f64| {
            let minutes = [("minutes", NoteValue::from(minutes))];
            vec![note_with(NoteCode::PolicyFirstStepWaits, minutes)]
        };
        assert_eq!(said(0.0, &[(5.0, &["u1"]), (10.0, &[])]), Vec::new());
        // Nobody is on the first step, and the person of the second has no address.
        assert_eq!(
            said(0.0, &[(5.0, &[]), (10.0, &["u2"]), (3.0, &["u1"])]),
            waits(15.0)
        );
        // Beside what the tool waits before its first step.
        assert_eq!(said(2.0, &[(5.0, &[]), (3.0, &["u1"])]), waits(7.0));
        assert_eq!(said(2.0, &[(3.0, &["u1"])]), waits(2.0));
        // With nobody to page there is no first page.
        assert_eq!(said(0.0, &[(5.0, &["u2"]), (3.0, &["u2"])]), Vec::new());
    }

    // ---- What an earlier import could not finish.

    /// What an earlier import made: its kind, its id in the tool, the record's id, and whether it
    /// was finished.
    type Made = (Kind, &'static str, &'static str, bool);

    const TEAM: Made = (Kind::Team, "t1", "team", true);
    /// The two schedules that "Platform" becomes.
    const FIRST: Made = (Kind::OnCallSchedule, "s1", "one", true);
    const SECOND: Made = (Kind::OnCallSchedule, "s1#2", "two", true);
    const POLICY: Made = (Kind::OnCallPolicy, "p1", "policy", true);

    fn unfinished((kind, source_id, record_id, _): Made) -> Made {
        (kind, source_id, record_id, false)
    }

    /// The plan of a team, a schedule that becomes two, and a policy that pages it, in a project
    /// where earlier imports made `made` and the policy pages the schedules `paged`.
    fn planned_again(made: &[Made], paged: &[&str], access: &Access) -> ToolImportPlan {
        let mut snapshot = steps_of_one_rotation(&[&["r-primary", "r-weekend"]]);
        snapshot.teams.push(ImportedTeam {
            source_id: "t1".into(),
            name: "Ops".into(),
            description: None,
            member_source_ids: Vec::new(),
            notes: Vec::new(),
        });
        let mut state = ProjectState::default();
        for (kind, source_id, record_id, is_complete) in made {
            state.previous_records.push(PreviousRecord {
                kind: *kind,
                source_id: (*source_id).into(),
                record_id: (*record_id).into(),
                is_complete: *is_complete,
                still_exists: true,
            });
        }
        let paged = paged.iter().map(|id| (*id).to_string()).collect();
        state
            .schedule_ids_by_policy_id
            .insert("policy".into(), paged);
        build_plan(&snapshot, &state, access)
    }

    #[test]
    fn what_an_earlier_import_could_not_finish_is_offered_again() {
        // Whether the import goes on with the team, the schedule and the policy.
        let goes_on_with = |made: &[Made], paged: &[&str]| {
            let plan = planned_again(made, paged, &Access::default());
            [TEAM, FIRST, POLICY].map(|(kind, source_id, record_id, _)| {
                let item = found(&plan, kind, source_id);
                assert_eq!(item.existing_record_id.as_deref(), Some(record_id));
                let is_offered = item.action == ToolImportAction::Create;
                let says_so = item.notes.contains(&note(NoteCode::UnfinishedIsCompleted));
                assert_eq!(says_so, is_offered);
                assert_eq!(item.is_selectable, is_offered);
                assert_eq!(item.is_selected_by_default, is_offered);
                if !is_offered {
                    assert_eq!(item.action, ToolImportAction::AlreadyImported);
                    assert_eq!(item.reason, Some(note(NoteCode::AlreadyImported)));
                }
                is_offered
            })
        };
        let both = ["one", "two"];
        let (team, schedule) = ([true, false, false], [false, true, false]);
        assert_eq!(
            goes_on_with(&[TEAM, FIRST, SECOND, POLICY], &both),
            [false; 3]
        );
        assert_eq!(
            goes_on_with(&[unfinished(TEAM), FIRST, SECOND, POLICY], &both),
            team
        );
        assert_eq!(
            goes_on_with(&[TEAM, unfinished(FIRST), SECOND, POLICY], &both),
            schedule
        );
        assert_eq!(
            goes_on_with(&[TEAM, FIRST, unfinished(SECOND), POLICY], &both),
            schedule
        );
        assert_eq!(
            goes_on_with(&[TEAM, FIRST, SECOND, unfinished(POLICY)], &both),
            [false, false, true]
        );
        // The second of the two was never made, so the policy cannot page it yet.
        assert_eq!(
            goes_on_with(&[TEAM, FIRST, POLICY], &["one"]),
            [false, true, true]
        );
        // The policy came over without the schedule, which was unfinished then.
        assert_eq!(
            goes_on_with(&[TEAM, unfinished(FIRST), SECOND, POLICY], &[]),
            [false, true, true]
        );
        // Somebody took a finished schedule off the policy: it stays off.
        assert_eq!(
            goes_on_with(&[TEAM, FIRST, SECOND, POLICY], &[]),
            [false; 3]
        );
    }

    #[test]
    fn the_schedules_that_one_became_are_known_to_the_next_import() {
        let made = [FIRST, unfinished(SECOND)];
        let plan = planned_again(&made, &[], &Access::default());
        let schedule = found(&plan, Kind::OnCallSchedule, "s1");
        assert_eq!(schedule.existing_record_id.as_deref(), Some("one"));
        assert_eq!(
            schedule.additional_record_ids,
            Some(vec!["two".to_string()])
        );

        // When the first was deleted since, the second is not made twice.
        let mut state = ProjectState::default();
        for ((kind, source_id, record_id, is_complete), still_exists) in
            [(FIRST, false), (SECOND, true)]
        {
            state.previous_records.push(PreviousRecord {
                kind,
                source_id: source_id.into(),
                record_id: record_id.into(),
                is_complete,
                still_exists,
            });
        }
        let snapshot = steps_of_one_rotation(&[&["r-primary"]]);
        let plan = build_plan(&snapshot, &state, &Access::default());
        let schedule = found(&plan, Kind::OnCallSchedule, "s1");
        assert_eq!(schedule.action, ToolImportAction::Create);
        assert_eq!(schedule.existing_record_id, None);
        assert_eq!(
            schedule.additional_record_ids,
            Some(vec!["two".to_string()])
        );
        assert!(schedule
            .notes
            .contains(&note(NoteCode::ImportedBeforeDeletedSince)));
    }

    #[test]
    fn what_may_not_be_finished_stays_as_it_is_and_says_so() {
        let refusal = note_with(NoteCode::NeedsPlan, [("plan", NoteValue::from("Growth"))]);
        let mut access = Access::default();
        access.create_refusals.insert(Kind::Team, refusal.clone());
        let plan = planned_again(&[unfinished(TEAM)], &[], &access);
        let team = found(&plan, Kind::Team, "t1");
        assert_eq!(team.action, ToolImportAction::AlreadyImported);
        assert_eq!(team.existing_record_id.as_deref(), Some("team"));
        assert_eq!(team.reason, Some(note(NoteCode::UnfinishedStays)));
        assert_eq!(team.notes, vec![refusal]);
        assert!(!team.is_selectable && !team.is_selected_by_default);
    }

    #[test]
    fn items_past_per_kind_or_total_import_cap_report_over_limit() {
        // Exceed Kind::IncidentSeverity's per-kind limit (`max_items()`) -> OverLimit note.
        let mut snap = ToolImportSnapshot::empty(
            ToolImportSource::PagerDuty,
            "2026-01-01T00:00:00.000Z".into(),
        );
        let sev_limit = Kind::IncidentSeverity.max_items();
        snap.incident_severities = (0..=sev_limit)
            .map(|i| ImportedIncidentSeverity {
                source_id: format!("sev-{i}"),
                name: format!("Severity {i}"),
                description: None,
                order: (i + 1) as i64,
                notes: Vec::new(),
            })
            .collect();
        let plan = build_plan(&snap, &ProjectState::default(), &Access::default());
        let overflow = found(&plan, Kind::IncidentSeverity, &format!("sev-{sev_limit}"));
        assert_eq!(overflow.action, ToolImportAction::Skip);
        assert_eq!(
            overflow.reason,
            Some(note_with(
                NoteCode::OverLimit,
                [("limit", NoteValue::from(sev_limit))]
            ))
        );
    }
}
