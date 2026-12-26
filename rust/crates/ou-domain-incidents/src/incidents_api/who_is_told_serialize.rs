//! Serialization and per-record RBAC redaction helpers for PostgreSQL-backed `WhoIsToldAPI`
//! cards (`#16606`).

use super::who_is_told_pg::{
    match_episode_workspace_rules, match_event_workspace_rules, match_monitor_workspace_rules,
    FirstStates, LoadedDependency, LoadedMaintenanceWindow, LoadedStatusPage, LoadedWorkflow,
    LoadedWorkspaceRule,
};
use super::*;
use crate::who_is_told::criteria::MonitorOfChain;
use crate::who_is_told::model::{
    break_message, breaks_for_reader, can_channel_send_now, Break, BreakChannel, BreakKind,
    Channels, Episode, GroupingRule, OwnerAddedBy, OwnerNotReached, OwnersSource, Person, Policy,
    RecordKind, Rule,
};
use crate::who_is_told::owners::EmailedOwners;
use crate::who_is_told::reader::HiddenFromCaller;
use crate::who_is_told::resolve::{
    ResolvedCardCriteria, ResolvedCardEvent, ResolvedCardGroupingMeta, ResolvedMonitorCard,
};
use crate::who_is_told::targets::NotPaged;

/// People by ID, each with their name.
type NamedPeople = Vec<(String, String)>;

#[derive(Default)]
pub(super) struct ReadableIdSets {
    by_table: HashMap<&'static str, HashSet<String>>,
}

impl ReadableIdSets {
    pub(super) fn can_read(&self, table: &'static str, id: &str) -> bool {
        self.by_table
            .get(table)
            .is_some_and(|set| set.contains(&id.to_lowercase()))
    }
}

pub(super) struct ReadableIdInputs<'a> {
    pub(super) state: &'a IncidentsDomainState,
    pub(super) props: &'a InteractionProps,
    pub(super) project_id: &'a str,
    pub(super) card: &'a ResolvedMonitorCard,
    pub(super) status_pages: &'a [LoadedStatusPage],
    pub(super) workspace_rules: &'a [LoadedWorkspaceRule],
    pub(super) workflows: &'a [LoadedWorkflow],
    pub(super) dependencies: &'a [LoadedDependency],
    pub(super) maintenance_windows: &'a [LoadedMaintenanceWindow],
}

/// Which of `ids` the caller may read, asked as they would list them: none of a kind they may
/// not read at all.
pub(crate) async fn find_readable_ids_via_pg(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    table_name: &str,
    ids: &[String],
) -> Result<HashSet<String>, DomainError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let unique: Vec<String> = {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for id in ids {
            if Uuid::parse_str(id).is_ok() && seen.insert(id.to_lowercase()) {
                out.push(id.clone());
            }
        }
        out
    };
    if unique.is_empty() {
        return Ok(HashSet::new());
    }
    let Some(service) = pg_service_for_request(state) else {
        return Ok(unique.into_iter().map(|s| s.to_lowercase()).collect());
    };
    let Some(table) = find_table(table_name) else {
        return Ok(HashSet::new());
    };
    let mut caller_props = props.clone();
    caller_props.tenant_id = Some(project_id.to_string());
    caller_props.is_multi_tenant_request = false;
    let query = Map::from_iter([
        (
            "_id".to_string(),
            json!({ "_type": "Includes", "value": unique }),
        ),
        ("projectId".to_string(), json!(project_id)),
    ]);
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    match service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            u32::try_from(unique.len()).unwrap_or(u32::MAX),
            &caller_props,
            false,
        )
        .await
    {
        Ok(res) => Ok(res
            .rows
            .iter()
            .filter_map(|r| r.get("_id").and_then(Value::as_str).map(str::to_lowercase))
            .collect()),
        // What could not be read is not what may not be read.
        Err(
            error @ (DbError::Database(_)
            | DbError::QueryTimeout(_)
            | DbError::ServiceUnavailable(_)),
        ) => Err(error.into()),
        Err(_) => Ok(HashSet::new()),
    }
}

/// The tables a card's rules of one kind of record are kept in.
struct RuleTables {
    owner: &'static str,
    on_call: &'static str,
    privacy: &'static str,
    label: &'static str,
    grouping: &'static str,
    episode_on_call: &'static str,
    episode_privacy: &'static str,
    episode_label: &'static str,
    episode_owner: &'static str,
}

fn rule_tables(kind: RecordKind) -> RuleTables {
    match kind {
        RecordKind::Incident => RuleTables {
            owner: "IncidentOwnerRule",
            on_call: "IncidentOnCallRule",
            privacy: "IncidentPrivacyRule",
            label: "IncidentLabelRule",
            grouping: "IncidentGroupingRule",
            episode_on_call: "IncidentEpisodeOnCallRule",
            episode_privacy: "IncidentEpisodePrivacyRule",
            episode_label: "IncidentEpisodeLabelRule",
            episode_owner: "IncidentEpisodeOwnerRule",
        },
        RecordKind::Alert => RuleTables {
            owner: "AlertOwnerRule",
            on_call: "AlertOnCallRule",
            privacy: "AlertPrivacyRule",
            label: "AlertLabelRule",
            grouping: "AlertGroupingRule",
            episode_on_call: "AlertEpisodeOnCallRule",
            episode_privacy: "AlertEpisodePrivacyRule",
            episode_label: "AlertEpisodeLabelRule",
            episode_owner: "AlertEpisodeOwnerRule",
        },
    }
}

impl RuleTables {
    /// Where the rule that names an owner is kept.
    fn naming_owner(&self, added_by: OwnerAddedBy) -> &'static str {
        match added_by {
            OwnerAddedBy::GroupingRule => self.grouping,
            OwnerAddedBy::EpisodeOwnerRule => self.episode_owner,
            OwnerAddedBy::OwnerRule | OwnerAddedBy::Criteria | OwnerAddedBy::NetworkDevice => {
                self.owner
            }
        }
    }
}

fn collect_event_ref_ids(ev: &ResolvedCardEvent, tables: &mut HashMap<&'static str, Vec<String>>) {
    let of = rule_tables(ev.event.kind);
    let pols = tables.entry("OnCallDutyPolicy").or_default();
    for p in &ev.event.policies {
        pols.push(p.id.clone());
    }
    if let Some(ref gr) = ev.event.grouping_rule {
        if let Some(ref ep) = gr.episode {
            for p in &ep.policies {
                pols.push(p.id.clone());
            }
        }
        tables.entry(of.grouping).or_default().push(gr.id.clone());
    }
    let mut named: Vec<(&'static str, &[Rule])> = vec![
        (of.owner, &ev.owner_rules),
        (of.on_call, &ev.on_call_rules),
        (of.privacy, &ev.privacy_rules),
        (of.label, &ev.label_rules),
    ];
    if let Some(ref meta) = ev.grouping_rule_meta {
        named.extend([
            ("OnCallDutyPolicy", meta.episode_policies.as_slice()),
            (of.episode_on_call, &meta.episode_rules),
            (of.episode_privacy, &meta.privacy_rules),
            (of.episode_label, &meta.label_rules),
            (of.episode_owner, &meta.owners.owner_rules),
        ]);
    }
    for (table, rules) in named {
        tables
            .entry(table)
            .or_default()
            .extend(rules.iter().map(|rule| rule.id.clone()));
    }
    // A rule that adds only owners no email reaches is named beside them.
    for owner in ev.event.all_owners_not_reached() {
        if let Some(rule) = &owner.rule {
            let table = tables.entry(of.naming_owner(owner.added_by)).or_default();
            table.push(rule.id.clone());
        }
    }
    if let Some(ref decl) = ev.declares {
        tables
            .entry("AlertIncidentRule")
            .or_default()
            .push(decl.rule.id.clone());
        collect_event_ref_ids(&decl.incident, tables);
    }
}

pub(super) async fn collect_readable_ids(
    inputs: ReadableIdInputs<'_>,
) -> Result<ReadableIdSets, DomainError> {
    let mut wanted: HashMap<&'static str, Vec<String>> = HashMap::new();
    for crit in &inputs.card.criteria {
        for ev in &crit.events {
            collect_event_ref_ids(ev, &mut wanted);
        }
    }
    for sp in inputs.status_pages {
        wanted.entry("StatusPage").or_default().push(sp.id.clone());
        for (gid, _) in &sp.groups {
            wanted.entry("MonitorGroup").or_default().push(gid.clone());
        }
    }
    for wr in inputs.workspace_rules {
        wanted
            .entry("WorkspaceNotificationRule")
            .or_default()
            .push(wr.id.clone());
    }
    for wf in inputs.workflows {
        wanted.entry("Workflow").or_default().push(wf.id.clone());
    }
    for dep in inputs.dependencies {
        wanted
            .entry("Monitor")
            .or_default()
            .push(dep.monitor_id.clone());
    }
    for mw in inputs.maintenance_windows {
        wanted
            .entry("ScheduledMaintenance")
            .or_default()
            .push(mw.id.clone());
    }

    let mut sets = ReadableIdSets::default();
    for (table, ids) in wanted {
        let allowed =
            find_readable_ids_via_pg(inputs.state, inputs.props, inputs.project_id, table, &ids)
                .await?;
        sets.by_table.insert(table, allowed);
    }
    Ok(sets)
}

pub(super) struct SerializeCtx<'a> {
    pub(super) monitor: &'a MonitorOfChain,
    pub(super) hidden: &'a HiddenFromCaller,
    pub(super) readable: &'a ReadableIdSets,
    pub(super) status_colors: &'a HashMap<String, String>,
    pub(super) channels: &'a Channels,
    /// The project's owners, by id and name.
    pub(super) project_owners: &'a [(String, String)],
    /// The people who own the monitor, by name: themselves, or as members of a team that does.
    pub(super) monitor_owners: &'a [String],
    /// Whom the monitor's lists of owners name, by id: the people, then the teams.
    pub(super) monitor_owner_ids: &'a [String],
    pub(super) first_states: &'a FirstStates,
    pub(super) user_names: &'a HashMap<String, String>,
    pub(super) team_names: &'a HashMap<String, String>,
    pub(super) status_pages: &'a [LoadedStatusPage],
    pub(super) workspace_rules: &'a [LoadedWorkspaceRule],
}

#[derive(Default)]
pub(super) struct CardSerializationAcc {
    pub(super) compat_policies: Vec<Value>,
    pub(super) seen_compat_policies: HashSet<String>,
    pub(super) visible_policy_names: Vec<String>,
    pub(super) seen_policy_names: HashSet<String>,
    pub(super) has_hidden_policy: bool,
    pub(super) reachable_user_ids: HashSet<String>,
    pub(super) workspace_rule_ids: HashSet<String>,
}

impl CardSerializationAcc {
    /// Counts chat rules that post, each once.
    fn count_workspace_rules(&mut self, rules: &[Value]) {
        let ids = rules.iter().filter_map(|rule| rule.get("id")?.as_str());
        self.workspace_rule_ids.extend(ids.map(str::to_lowercase));
    }
}

pub(super) fn serialize_criteria(
    crit: &ResolvedCardCriteria,
    ctx: &SerializeCtx<'_>,
    acc: &mut CardSerializationAcc,
) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_string(), json!(crit.id));
    obj.insert("name".to_string(), json!(crit.name));
    if let Some(ref st_name) = crit.status_name {
        obj.insert("statusName".to_string(), json!(st_name));
        if let Some(ref st_id) = crit.status_id {
            if let Some(color) = ctx.status_colors.get(&st_id.to_lowercase()) {
                obj.insert("statusColor".to_string(), json!(color));
            }
            let status_ws_rules = match_monitor_workspace_rules(
                ctx.workspace_rules,
                ctx.monitor,
                ctx.monitor_owner_ids,
                st_id,
                ctx.readable,
            );
            acc.count_workspace_rules(&status_ws_rules);
            if !status_ws_rules.is_empty() {
                obj.insert(
                    "statusWorkspaceRules".to_string(),
                    Value::Array(status_ws_rules),
                );
            }
        }
        let (source, names) = if ctx.monitor_owners.is_empty() {
            let names = ctx.project_owners.iter().map(|(_, name)| name.as_str());
            (OwnersSource::ProjectOwners, names_once(names))
        } else {
            let names = ctx.monitor_owners.iter().map(String::as_str);
            (OwnersSource::MonitorOwners, names_once(names))
        };
        obj.insert(
            "statusOwners".to_string(),
            json!({ "source": source.as_str(), "userNames": names, "teamNames": [] }),
        );
    }
    let events: Vec<Value> = crit
        .events
        .iter()
        .map(|ev| serialize_event(ev, ctx, acc))
        .collect();
    obj.insert("events".to_string(), Value::Array(events));
    Value::Object(obj)
}

fn serialize_rule_list(
    rules: &[Rule],
    table: &'static str,
    readable: &ReadableIdSets,
) -> Vec<Value> {
    rules
        .iter()
        .map(|r| {
            let name = if readable.can_read(table, &r.id) {
                r.name.as_str()
            } else {
                ""
            };
            json!({ "id": r.id, "name": name })
        })
        .collect()
}

/// Names, each once, in their order; empty ones left out.
fn names_once<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut once: Vec<&str> = Vec::new();
    for name in names {
        if !name.is_empty() && !once.contains(&name) {
            once.push(name);
        }
    }
    once
}

fn serialize_person(person: &Person) -> Value {
    let mut obj = Map::new();
    obj.insert("userId".to_string(), json!(person.user_id));
    obj.insert("name".to_string(), json!(person.name));
    if let Some(through) = &person.reached_through {
        obj.insert("reachedThrough".to_string(), json!(through.text()));
        obj.insert("reachedThroughCode".to_string(), through.to_json());
    }
    for (key, channels) in [
        ("channels", &person.channels),
        ("channelsAtOnce", &person.channels_at_once),
    ] {
        let channels: Vec<&str> = channels.iter().map(|channel| channel.as_str()).collect();
        obj.insert(key.to_string(), json!(channels));
    }
    obj.insert("isFallback".to_string(), json!(person.is_fallback));
    obj.insert("isReachable".to_string(), json!(person.is_reachable));
    if let Some(problem) = person.problem {
        obj.insert("problem".to_string(), json!(problem.as_str()));
    }
    Value::Object(obj)
}

/// Whom a level reaches, and why each of its targets that reaches nobody does: in sentences, and
/// as codes a page words in its reader's language.
fn insert_reach(obj: &mut Map<String, Value>, people: &[Person], not_paged: &[NotPaged]) {
    let people = people.iter().map(serialize_person).collect();
    let messages = not_paged.iter().map(|reason| json!(reason.message()));
    let codes = not_paged.iter().map(NotPaged::to_json).collect();
    obj.insert("people".to_string(), Value::Array(people));
    obj.insert("notPaged".to_string(), Value::Array(messages.collect()));
    obj.insert("notPagedCodes".to_string(), Value::Array(codes));
}

fn serialize_policy(
    policy: &Policy,
    readable: &ReadableIdSets,
    acc: &mut CardSerializationAcc,
) -> Value {
    let is_hidden = !readable.can_read("OnCallDutyPolicy", &policy.id);
    if is_hidden {
        acc.has_hidden_policy = true;
        return json!({
            "id": policy.id,
            "name": "",
            "isHidden": true,
            "isNamedByCriteria": policy.is_named_by_criteria,
            "ruleIds": policy.rule_ids,
            "levelCount": 0,
            "people": [],
            "notPaged": [],
            "notPagedCodes": [],
        });
    }
    if acc.seen_policy_names.insert(policy.id.to_lowercase()) && !policy.name.is_empty() {
        acc.visible_policy_names.push(policy.name.clone());
    }
    for person in &policy.people {
        if person.is_reachable {
            acc.reachable_user_ids.insert(person.user_id.to_lowercase());
        }
    }
    if acc.seen_compat_policies.insert(policy.id.to_lowercase()) {
        acc.compat_policies.push(json!({
            "policyId": policy.id,
            "policyName": policy.name,
            "levelCount": policy.level_count,
        }));
    }
    let later_levels: Vec<Value> = policy
        .later_levels
        .iter()
        .map(|level| {
            let mut obj = Map::new();
            obj.insert("order".to_string(), json!(level.order));
            if let Some(minutes) = level.escalate_after_in_minutes {
                obj.insert("escalateAfterInMinutes".to_string(), json!(minutes));
            }
            insert_reach(&mut obj, &level.people, &level.not_paged);
            Value::Object(obj)
        })
        .collect();
    let mut obj = Map::new();
    obj.insert("id".to_string(), json!(policy.id));
    obj.insert("name".to_string(), json!(policy.name));
    obj.insert("isHidden".to_string(), json!(false));
    obj.insert(
        "isNamedByCriteria".to_string(),
        json!(policy.is_named_by_criteria),
    );
    obj.insert("ruleIds".to_string(), json!(policy.rule_ids));
    obj.insert("pagesAtOnce".to_string(), json!(policy.pages_at_once));
    obj.insert("levelCount".to_string(), json!(policy.level_count));
    insert_reach(&mut obj, &policy.people, &policy.not_paged);
    if !later_levels.is_empty() {
        obj.insert("laterLevels".to_string(), Value::Array(later_levels));
    }
    if let Some(rp) = policy.repeat_policy {
        obj.insert(
            "repeatPolicy".to_string(),
            json!({
                "isEnabled": rp.is_enabled,
                "repeatTimes": rp.repeat_times,
                "isBroken": rp.is_broken,
            }),
        );
    }
    Value::Object(obj)
}

fn serialize_owner_not_reached(
    item: &OwnerNotReached,
    of: &RuleTables,
    readable: &ReadableIdSets,
) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(item.kind.as_str()));
    obj.insert("id".to_string(), json!(item.id));
    obj.insert("name".to_string(), json!(item.name));
    obj.insert("problem".to_string(), json!(item.problem.as_str()));
    obj.insert("addedBy".to_string(), json!(item.added_by.as_str()));
    if let Some(ref r) = item.rule {
        let name = if readable.can_read(of.naming_owner(item.added_by), &r.id) {
            r.name.as_str()
        } else {
            ""
        };
        obj.insert("rule".to_string(), json!({ "id": r.id, "name": name }));
    }
    if let Some(ref dev) = item.network_device_id {
        obj.insert("networkDeviceId".to_string(), json!(dev));
    }
    Value::Object(obj)
}

/// Whom the Created email of a record that runs `policies` tells, as its reader may see it
/// (`getWhoIsToldOwnersAsTold`, #8860). The email leaves out each owner a page has reached by the
/// time it is sent, so one whom a policy pages as the record opens, by something that goes out now,
/// is said to be paged and not to be emailed; a team stays while the email reaches a member of it.
/// Whom a policy pages that the reader may not read is not said, nor who the owners are that come
/// from a resource they may not read: only that the email reaches others.
fn serialize_emailed(
    emailed: &EmailedOwners,
    policies: &[Policy],
    ctx: &SerializeCtx<'_>,
) -> Map<String, Value> {
    let paged_at_once: HashSet<String> = policies
        .iter()
        .filter(|policy| {
            policy.pages_at_once && ctx.readable.can_read("OnCallDutyPolicy", &policy.id)
        })
        .flat_map(|policy| &policy.people)
        .filter(|person| {
            let mut at_once = person.channels_at_once.iter();
            person.is_reachable
                && at_once.any(|channel| can_channel_send_now(*channel, ctx.channels))
        })
        .map(|person| person.user_id.to_lowercase())
        .collect();
    let is_paged = |id: &str| paged_at_once.contains(&id.to_lowercase());
    let named = |id: &'_ String| {
        let name = ctx.user_names.get(&id.to_lowercase()).cloned();
        (id.clone(), name.unwrap_or_default())
    };
    // Everyone the email is addressed to, and those of them it names.
    let (recipients, owners): (NamedPeople, NamedPeople) =
        if emailed.source == OwnersSource::ProjectOwners {
            (ctx.project_owners.to_vec(), ctx.project_owners.to_vec())
        } else {
            let recipients = emailed.recipients.iter().map(|owner| named(&owner.user_id));
            (
                recipients.collect(),
                emailed.user_ids.iter().map(named).collect(),
            )
        };
    let user_names = names_once(
        owners
            .iter()
            .filter(|(id, _)| !is_paged(id))
            .map(|(_, name)| name.as_str()),
    );
    let team_names = names_once(
        emailed
            .team_ids
            .iter()
            .filter(|team| {
                emailed
                    .recipients
                    .iter()
                    .any(|owner| owner.team_ids.contains(team) && !is_paged(&owner.user_id))
            })
            .filter_map(|team| ctx.team_names.get(&team.to_lowercase()))
            .map(String::as_str),
    );
    let mut obj = Map::new();
    obj.insert("source".to_string(), json!(emailed.source.as_str()));
    obj.insert("userNames".to_string(), json!(user_names));
    obj.insert("teamNames".to_string(), json!(team_names));
    let mut others = emailed.hidden_recipients.iter();
    if others.any(|id| !is_paged(id)) {
        obj.insert("hasHiddenOwners".to_string(), json!(true));
    }
    let paged_owners: Vec<Value> = recipients
        .iter()
        .filter(|(id, _)| is_paged(id))
        .map(|(id, name)| json!({ "userId": id, "name": name }))
        .collect();
    if !paged_owners.is_empty() {
        obj.insert("pagedOwners".to_string(), Value::Array(paged_owners));
    }
    obj
}

/// Whom the Created email of an incident, an alert or an episode tells, and the owners it never
/// reaches.
fn serialize_owners(
    emailed: &EmailedOwners,
    policies: &[Policy],
    not_reached: &[OwnerNotReached],
    of: &RuleTables,
    ctx: &SerializeCtx<'_>,
) -> Value {
    let mut obj = serialize_emailed(emailed, policies, ctx);
    if !not_reached.is_empty() {
        let not_reached = not_reached
            .iter()
            .map(|owner| serialize_owner_not_reached(owner, of, ctx.readable))
            .collect();
        obj.insert("notReached".to_string(), Value::Array(not_reached));
    }
    Value::Object(obj)
}

/// The owners of an alert that make its on-call rules match, by name (`getOwnerMatches`): what a
/// rule asks is said only to who may read the rule.
fn serialize_owner_matches(ev: &ResolvedCardEvent, ctx: &SerializeCtx<'_>) -> Vec<Value> {
    let on_call_rules = rule_tables(ev.event.kind).on_call;
    ev.owner_matches
        .iter()
        .filter(|found| ctx.readable.can_read(on_call_rules, &found.rule_id))
        .filter_map(|found| {
            let names = names_once(found.owner_ids.iter().filter_map(|id| {
                let id = id.to_lowercase();
                let name = ctx.team_names.get(&id).or_else(|| ctx.user_names.get(&id));
                name.map(String::as_str)
            }));
            (!names.is_empty()).then(|| json!({ "ruleId": found.rule_id, "ownerNames": names }))
        })
        .collect()
}

/// The status pages with the monitor on them that `shows` keeps, each with the monitor groups it
/// shows the monitor through.
fn serialize_status_pages(
    ctx: &SerializeCtx<'_>,
    shows: fn(&LoadedStatusPage) -> bool,
) -> Vec<Value> {
    let named = |table: &'static str, id: &str, name: &str| {
        let is_readable = ctx.readable.can_read(table, id);
        let mut named = Map::new();
        named.insert("id".to_string(), json!(id));
        let name = if is_readable { name } else { "" };
        named.insert("name".to_string(), json!(name));
        named
    };
    ctx.status_pages
        .iter()
        .filter(|page| shows(page))
        .map(|page| {
            let mut shown = named("StatusPage", &page.id, &page.name);
            if !page.groups.is_empty() {
                let groups = page.groups.iter();
                let groups = groups.map(|(id, name)| named("MonitorGroup", id, name));
                shown.insert("groups".to_string(), groups.collect());
            }
            Value::Object(shown)
        })
        .collect()
}

/// The grouping rule that groups an incident or alert, and the episode it opens for it. Of an
/// episode that is hidden from the reader the rule does not say whom it pages.
fn serialize_grouping_rule(
    ev: &ResolvedCardEvent,
    rule: &GroupingRule,
    meta: &ResolvedCardGroupingMeta,
    ctx: &SerializeCtx<'_>,
    acc: &mut CardSerializationAcc,
) -> Value {
    let kind = ev.event.kind;
    let of = rule_tables(kind);
    let name = if ctx.readable.can_read(of.grouping, &rule.id) {
        meta.name.as_str()
    } else {
        ""
    };
    let episode = rule.episode.as_ref();
    let hides_episode = episode.is_some_and(|it| ctx.hidden.is_hidden(it.readership()));
    let named_policies = if hides_episode {
        Vec::new()
    } else {
        serialize_rule_list(&meta.episode_policies, "OnCallDutyPolicy", ctx.readable)
    };
    let mut obj = Map::new();
    obj.insert("id".to_string(), json!(rule.id));
    obj.insert("name".to_string(), json!(name));
    obj.insert("kind".to_string(), json!(kind.as_str()));
    obj.insert("episodePolicies".to_string(), Value::Array(named_policies));
    if rule.notifies_on_episode_only {
        obj.insert("notifiesOnEpisodeOnly".to_string(), json!(true));
    }
    if let Some(episode) = episode {
        let records_to_open = rule.records_to_open;
        let mut episode = if hides_episode {
            serialize_hidden_episode(ev, meta, ctx.readable)
        } else {
            serialize_episode(ev, episode, meta, ctx, acc)
        };
        if records_to_open > 1 {
            episode.insert("recordsToOpen".to_string(), json!(records_to_open));
        }
        obj.insert("episode".to_string(), Value::Object(episode));
    }
    Value::Object(obj)
}

/// The episode a grouping rule opens for `ev`, to a reader from whom it is hidden: that it opens,
/// how bad it is, which is as bad as what opens it, and what makes it private. Nothing of whom it
/// tells.
fn serialize_hidden_episode(
    ev: &ResolvedCardEvent,
    meta: &ResolvedCardGroupingMeta,
    readable: &ReadableIdSets,
) -> Map<String, Value> {
    let table = rule_tables(ev.event.kind).episode_privacy;
    let privacy_rules = serialize_rule_list(&meta.privacy_rules, table, readable);
    Map::from_iter([
        ("severityName".to_string(), json!(ev.severity_name)),
        ("rules".to_string(), json!([])),
        ("policies".to_string(), json!([])),
        ("isPrivate".to_string(), json!(true)),
        ("privacyRules".to_string(), Value::Array(privacy_rules)),
        ("isHidden".to_string(), json!(true)),
    ])
}

/// The episode a grouping rule opens for `ev`, and whom it tells.
fn serialize_episode(
    ev: &ResolvedCardEvent,
    episode: &Episode,
    meta: &ResolvedCardGroupingMeta,
    ctx: &SerializeCtx<'_>,
    acc: &mut CardSerializationAcc,
) -> Map<String, Value> {
    let kind = ev.event.kind;
    let of = rule_tables(kind);
    let mut obj = Map::new();
    let rules = serialize_rule_list(&meta.episode_rules, of.episode_on_call, ctx.readable);
    obj.insert("rules".to_string(), Value::Array(rules));
    let policies = episode
        .policies
        .iter()
        .map(|policy| serialize_policy(policy, ctx.readable, acc))
        .collect();
    obj.insert("policies".to_string(), Value::Array(policies));
    if !meta.label_rules.is_empty() {
        let rules = serialize_rule_list(&meta.label_rules, of.episode_label, ctx.readable);
        obj.insert("labelRules".to_string(), Value::Array(rules));
    }
    let owners = serialize_owners(
        &meta.owners.emailed,
        &episode.policies,
        &episode.owners_not_reached,
        &of,
        ctx,
    );
    obj.insert("owners".to_string(), owners);
    let rules = serialize_rule_list(&meta.owners.owner_rules, of.episode_owner, ctx.readable);
    obj.insert("ownerRules".to_string(), Value::Array(rules));
    // An episode shows on a page through an incident in it that may show there.
    if meta.shows_on_status_pages && ev.shows_on_status_pages && !ev.event.is_private {
        let pages = serialize_status_pages(ctx, |page| page.shows_episodes);
        if !pages.is_empty() && episode.is_private {
            obj.insert("isPrivateOffStatusPages".to_string(), json!(true));
        } else if !pages.is_empty() {
            obj.insert("statusPages".to_string(), Value::Array(pages));
        }
    }
    let rules = match_episode_workspace_rules(
        ctx.workspace_rules,
        ctx.first_states,
        kind,
        meta,
        ctx.readable,
    );
    acc.count_workspace_rules(&rules);
    if !rules.is_empty() {
        obj.insert("workspaceRules".to_string(), Value::Array(rules));
    }
    obj
}

fn serialize_event(
    ev: &ResolvedCardEvent,
    ctx: &SerializeCtx<'_>,
    acc: &mut CardSerializationAcc,
) -> Value {
    let is_hidden = ctx.hidden.is_hidden(ev.event.readership());
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(ev.event.kind.as_str()));
    let of = rule_tables(ev.event.kind);
    let privacy_rules = || serialize_rule_list(&ev.privacy_rules, of.privacy, ctx.readable);
    if is_hidden {
        // That it opens, how bad it is and what makes it private: nothing of whom it tells.
        obj.insert("title".to_string(), json!(""));
        obj.insert("severityName".to_string(), json!(ev.severity_name));
        obj.insert(
            "owners".to_string(),
            json!({ "source": "Named", "userNames": [], "teamNames": [] }),
        );
        obj.insert("ownerRules".to_string(), json!([]));
        obj.insert("rules".to_string(), json!([]));
        obj.insert("policies".to_string(), json!([]));
        obj.insert("statusPages".to_string(), json!([]));
        obj.insert("isPrivate".to_string(), json!(true));
        obj.insert("privacyRules".to_string(), Value::Array(privacy_rules()));
        obj.insert("isHidden".to_string(), json!(true));
        return Value::Object(obj);
    }

    obj.insert("id".to_string(), json!(ev.template_id));
    if !ev.severity_id.is_empty() {
        obj.insert("severityId".to_string(), json!(ev.severity_id));
    }
    obj.insert("title".to_string(), json!(ev.title));
    obj.insert("severityName".to_string(), json!(ev.severity_name));

    let owners = serialize_owners(
        &ev.emailed,
        &ev.event.policies,
        &ev.event.owners_not_reached,
        &of,
        ctx,
    );
    obj.insert("owners".to_string(), owners);
    let owner_matches = serialize_owner_matches(ev, ctx);
    if !owner_matches.is_empty() {
        obj.insert("ownerMatches".to_string(), Value::Array(owner_matches));
    }
    for (key, table, rules) in [
        ("ownerRules", of.owner, &ev.owner_rules),
        ("rules", of.on_call, &ev.on_call_rules),
    ] {
        let rules = serialize_rule_list(rules, table, ctx.readable);
        obj.insert(key.to_string(), Value::Array(rules));
    }
    if !ev.label_rules.is_empty() {
        let rules = serialize_rule_list(&ev.label_rules, of.label, ctx.readable);
        obj.insert("labelRules".to_string(), Value::Array(rules));
    }
    let policies_json: Vec<Value> = ev
        .event
        .policies
        .iter()
        .map(|p| serialize_policy(p, ctx.readable, acc))
        .collect();
    obj.insert("policies".to_string(), Value::Array(policies_json));

    let mut pages = if ev.shows_on_status_pages {
        serialize_status_pages(ctx, |page| page.shows_incidents)
    } else {
        Vec::new()
    };
    if ev.event.is_private {
        obj.insert("isPrivate".to_string(), json!(true));
        obj.insert("privacyRules".to_string(), Value::Array(privacy_rules()));
        if !pages.is_empty() {
            obj.insert("isPrivateOffStatusPages".to_string(), json!(true));
            pages.clear();
        }
    }
    obj.insert("statusPages".to_string(), Value::Array(pages));

    // No chat hears of an alert that is left to its episode.
    let ws_rules = if ev.event.is_left_to_episode() {
        Vec::new()
    } else {
        match_event_workspace_rules(
            ctx.workspace_rules,
            ctx.monitor,
            ctx.first_states,
            ev,
            ctx.readable,
        )
    };
    acc.count_workspace_rules(&ws_rules);
    if !ws_rules.is_empty() {
        obj.insert("workspaceRules".to_string(), Value::Array(ws_rules));
    }

    if let (Some(rule), Some(meta)) = (&ev.event.grouping_rule, &ev.grouping_rule_meta) {
        let rule = serialize_grouping_rule(ev, rule, meta, ctx, acc);
        obj.insert("groupingRule".to_string(), rule);
    }

    if let Some(ref decl) = ev.declares {
        let rule_name = if ctx.readable.can_read("AlertIncidentRule", &decl.rule.id) {
            decl.rule.name.as_str()
        } else {
            ""
        };
        obj.insert(
            "declares".to_string(),
            json!({
                "rule": { "id": decl.rule.id, "name": rule_name },
                "waitInMinutes": decl.wait_in_minutes,
                "incident": serialize_event(&decl.incident, ctx, acc),
            }),
        );
    }

    Value::Object(obj)
}

pub(super) fn serialize_channels(ch: &Channels) -> Value {
    let mut obj = Map::new();
    obj.insert("isBillingEnabled".to_string(), json!(ch.is_billing_enabled));
    obj.insert("isSmsOn".to_string(), json!(ch.is_sms_on));
    obj.insert("isCallOn".to_string(), json!(ch.is_call_on));
    obj.insert("isWhatsAppOn".to_string(), json!(ch.is_whatsapp_on));
    obj.insert("isTelegramOn".to_string(), json!(ch.is_telegram_on));
    obj.insert(
        "hasOwnTwilioForSms".to_string(),
        json!(ch.has_own_twilio_for_sms),
    );
    obj.insert(
        "hasOwnTwilioForCalls".to_string(),
        json!(ch.has_own_twilio_for_calls),
    );
    if let Some(bal) = ch.balance_in_usd_cents {
        obj.insert("balanceInUSDCents".to_string(), json!(bal));
    }
    if let Some(ar) = ch.is_auto_recharge_on {
        obj.insert("isAutoRechargeOn".to_string(), json!(ar));
    }
    obj.insert(
        "serverCanSendEmail".to_string(),
        json!(ch.server_can_send_email),
    );
    obj.insert(
        "serverCanSendSms".to_string(),
        json!(ch.server_can_send_sms),
    );
    obj.insert("serverCanCall".to_string(), json!(ch.server_can_call));
    Value::Object(obj)
}

/// The chain's breaks as the reader may see them (`redactWhoIsTold`): worked out again without
/// the records that are hidden from them. Of a policy they may not read a break says that it is
/// broken, and neither its name nor whom it pages.
pub(super) fn serialize_breaks(
    card: &ResolvedMonitorCard,
    hidden: &HiddenFromCaller,
    readable: &ReadableIdSets,
) -> Vec<Value> {
    breaks_for_reader(&card.chain, &|record| hidden.is_hidden(record))
        .into_iter()
        .filter_map(|mut brk| {
            let may_read_policy = brk
                .policy_id
                .as_deref()
                .is_none_or(|id| readable.can_read("OnCallDutyPolicy", id));
            if !may_read_policy {
                if brk.kind == BreakKind::PersonUnreachable {
                    return None;
                }
                brk.policy_name = None;
                brk.message = break_message(&brk);
            }
            Some(serialize_break(&brk))
        })
        .collect()
}

fn serialize_break(b: &Break) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(b.kind.as_str()));
    obj.insert("message".to_string(), json!(b.message));
    obj.insert("fix".to_string(), json!(b.fix.as_str()));
    if let Some(rk) = b.record_kind {
        obj.insert("recordKind".to_string(), json!(rk.as_str()));
    }
    if let Some(ref pid) = b.policy_id {
        obj.insert("policyId".to_string(), json!(pid));
    }
    if let Some(ref pname) = b.policy_name {
        obj.insert("policyName".to_string(), json!(pname));
    }
    if let Some(order) = b.level_order {
        obj.insert("levelOrder".to_string(), json!(order));
    }
    if let Some(ref uid) = b.user_id {
        obj.insert("userId".to_string(), json!(uid));
    }
    if let Some(ref uname) = b.user_name {
        obj.insert("userName".to_string(), json!(uname));
    }
    if let Some(prob) = b.problem {
        obj.insert("problem".to_string(), json!(prob.as_str()));
    }
    if let Some(ch) = b.channel {
        let ch_str = match ch {
            BreakChannel::Page(c) => c.as_str(),
            BreakChannel::Server(s) => s.as_str(),
        };
        obj.insert("channel".to_string(), json!(ch_str));
    }
    Value::Object(obj)
}
