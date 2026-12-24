//! Serialization and per-record RBAC redaction helpers for PostgreSQL-backed `WhoIsToldAPI`
//! cards (`#16606`).

use super::who_is_told_pg::{
    match_event_workspace_rules, match_monitor_workspace_rules, LoadedDependency,
    LoadedMaintenanceWindow, LoadedStatusPage, LoadedWorkflow, LoadedWorkspaceRule,
};
use super::*;
use crate::who_is_told::criteria::MonitorOfChain;
use crate::who_is_told::model::{
    break_message, breaks_for_reader, Break, BreakChannel, BreakKind, Channels, NotPagedCode,
    OwnerNotReached, Person, Policy, RecordKind, Rule,
};
use crate::who_is_told::reader::HiddenFromCaller;
use crate::who_is_told::resolve::{ResolvedCardCriteria, ResolvedCardEvent, ResolvedMonitorCard};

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

fn collect_event_ref_ids(ev: &ResolvedCardEvent, tables: &mut HashMap<&'static str, Vec<String>>) {
    let (owner_tbl, oncall_tbl, priv_tbl, group_tbl) = match ev.event.kind {
        RecordKind::Incident => (
            "IncidentOwnerRule",
            "IncidentOnCallRule",
            "IncidentPrivacyRule",
            "IncidentGroupingRule",
        ),
        RecordKind::Alert => (
            "AlertOwnerRule",
            "AlertOnCallRule",
            "AlertPrivacyRule",
            "AlertGroupingRule",
        ),
    };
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
        tables.entry(group_tbl).or_default().push(gr.id.clone());
    }
    if let Some(ref meta) = ev.grouping_rule_meta {
        for p in &meta.episode_policies {
            tables
                .entry("OnCallDutyPolicy")
                .or_default()
                .push(p.id.clone());
        }
    }
    for r in &ev.owner_rules {
        tables.entry(owner_tbl).or_default().push(r.id.clone());
    }
    for r in &ev.on_call_rules {
        tables.entry(oncall_tbl).or_default().push(r.id.clone());
    }
    for r in &ev.privacy_rules {
        tables.entry(priv_tbl).or_default().push(r.id.clone());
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
    pub(super) project_owner_names: &'a [String],
    pub(super) monitor_owner_users: &'a [String],
    pub(super) monitor_owner_teams: &'a [String],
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
                st_id,
                ctx.readable,
            );
            for wr in &status_ws_rules {
                if let Some(id) = wr.get("id").and_then(Value::as_str) {
                    acc.workspace_rule_ids.insert(id.to_lowercase());
                }
            }
            if !status_ws_rules.is_empty() {
                obj.insert(
                    "statusWorkspaceRules".to_string(),
                    Value::Array(status_ws_rules),
                );
            }
        }
        let (src, users, teams) =
            if !ctx.monitor_owner_users.is_empty() || !ctx.monitor_owner_teams.is_empty() {
                (
                    "MonitorOwners",
                    ctx.monitor_owner_users,
                    ctx.monitor_owner_teams,
                )
            } else {
                ("ProjectOwners", ctx.project_owner_names, &[][..])
            };
        obj.insert(
            "statusOwners".to_string(),
            json!({
                "source": src,
                "userNames": users,
                "teamNames": teams,
            }),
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

fn serialize_person(person: &Person) -> Value {
    let mut obj = Map::new();
    obj.insert("userId".to_string(), json!(person.user_id));
    obj.insert("name".to_string(), json!(person.name));
    obj.insert(
        "channels".to_string(),
        json!(person
            .channels
            .iter()
            .map(|c| c.as_str())
            .collect::<Vec<_>>()),
    );
    obj.insert("isFallback".to_string(), json!(person.is_fallback));
    obj.insert("isReachable".to_string(), json!(person.is_reachable));
    if let Some(problem) = person.problem {
        obj.insert("problem".to_string(), json!(problem.as_str()));
    }
    Value::Object(obj)
}

fn not_paged_label(code: NotPagedCode) -> &'static str {
    match code {
        NotPagedCode::PolicyHasNoLevels => "Policy has no escalation levels.",
        NotPagedCode::LevelNamesNobody => "Escalation level names nobody.",
        NotPagedCode::TeamHasNoMembers => "Team has no members.",
        NotPagedCode::NobodyNextInRotation => "Schedule has nobody next in rotation.",
        NotPagedCode::NobodyOnCall => "Schedule has nobody on call right now.",
        NotPagedCode::OffHours => "Schedule is in off-hours right now.",
        NotPagedCode::AwayWithNobodyCovering => "Responder is away with nobody covering.",
        NotPagedCode::NotProjectMember => "Target is not a member of this project.",
    }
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
        .map(|lvl| {
            json!({
                "order": lvl.order,
                "people": lvl.people.iter().map(serialize_person).collect::<Vec<_>>(),
                "notPaged": lvl.not_paged.iter().map(|c| not_paged_label(*c)).collect::<Vec<_>>(),
                "notPagedCodes": lvl.not_paged.iter().map(|c| json!({
                    "code": c.as_str(),
                    "message": not_paged_label(*c),
                })).collect::<Vec<_>>(),
            })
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
    obj.insert("levelCount".to_string(), json!(policy.level_count));
    obj.insert(
        "people".to_string(),
        Value::Array(policy.people.iter().map(serialize_person).collect()),
    );
    obj.insert(
        "notPaged".to_string(),
        json!(policy
            .not_paged
            .iter()
            .map(|c| not_paged_label(*c))
            .collect::<Vec<_>>()),
    );
    obj.insert(
        "notPagedCodes".to_string(),
        json!(policy
            .not_paged
            .iter()
            .map(|c| json!({ "code": c.as_str(), "message": not_paged_label(*c) }))
            .collect::<Vec<_>>()),
    );
    obj.insert("laterLevels".to_string(), Value::Array(later_levels));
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
    owner_rule_table: &'static str,
    readable: &ReadableIdSets,
) -> Value {
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(item.kind.as_str()));
    obj.insert("id".to_string(), json!(item.id));
    obj.insert("name".to_string(), json!(item.name));
    obj.insert("problem".to_string(), json!(item.problem.as_str()));
    obj.insert("addedBy".to_string(), json!(item.added_by.as_str()));
    if let Some(ref r) = item.rule {
        let name = if readable.can_read(owner_rule_table, &r.id) {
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

fn serialize_event(
    ev: &ResolvedCardEvent,
    ctx: &SerializeCtx<'_>,
    acc: &mut CardSerializationAcc,
) -> Value {
    let is_hidden = ctx.hidden.is_hidden(&ev.event);
    let mut obj = Map::new();
    obj.insert("kind".to_string(), json!(ev.event.kind.as_str()));
    let (owner_tbl, oncall_tbl, priv_tbl, group_tbl) = match ev.event.kind {
        RecordKind::Incident => (
            "IncidentOwnerRule",
            "IncidentOnCallRule",
            "IncidentPrivacyRule",
            "IncidentGroupingRule",
        ),
        RecordKind::Alert => (
            "AlertOwnerRule",
            "AlertOnCallRule",
            "AlertPrivacyRule",
            "AlertGroupingRule",
        ),
    };
    let privacy_rules = || serialize_rule_list(&ev.privacy_rules, priv_tbl, ctx.readable);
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

    if !ev.template_id.is_empty() {
        obj.insert("id".to_string(), json!(ev.template_id));
    }
    if !ev.severity_id.is_empty() {
        obj.insert("severityId".to_string(), json!(ev.severity_id));
    }
    obj.insert("title".to_string(), json!(ev.title));
    obj.insert("severityName".to_string(), json!(ev.severity_name));

    let (owner_users, owner_teams): (Vec<String>, Vec<String>) =
        if ev.owners_source == "ProjectOwners" {
            (ctx.project_owner_names.to_vec(), Vec::new())
        } else {
            let users = ev
                .event
                .owner_ids
                .user_ids
                .iter()
                .filter_map(|id| ctx.user_names.get(&id.to_lowercase()).cloned())
                .collect();
            let teams = ev
                .event
                .owner_ids
                .team_ids
                .iter()
                .filter_map(|id| ctx.team_names.get(&id.to_lowercase()).cloned())
                .collect();
            (users, teams)
        };
    let mut owners_obj = Map::new();
    owners_obj.insert("source".to_string(), json!(ev.owners_source));
    owners_obj.insert("userNames".to_string(), json!(owner_users));
    owners_obj.insert("teamNames".to_string(), json!(owner_teams));
    if !ev.event.owners_not_reached.is_empty() {
        owners_obj.insert(
            "notReached".to_string(),
            Value::Array(
                ev.event
                    .owners_not_reached
                    .iter()
                    .map(|nr| serialize_owner_not_reached(nr, owner_tbl, ctx.readable))
                    .collect(),
            ),
        );
    }
    obj.insert("owners".to_string(), Value::Object(owners_obj));
    obj.insert(
        "ownerRules".to_string(),
        Value::Array(serialize_rule_list(
            &ev.owner_rules,
            owner_tbl,
            ctx.readable,
        )),
    );
    obj.insert(
        "rules".to_string(),
        Value::Array(serialize_rule_list(
            &ev.on_call_rules,
            oncall_tbl,
            ctx.readable,
        )),
    );
    let policies_json: Vec<Value> = ev
        .event
        .policies
        .iter()
        .map(|p| serialize_policy(p, ctx.readable, acc))
        .collect();
    obj.insert("policies".to_string(), Value::Array(policies_json));

    let show_status_pages = ev.shows_on_status_pages && !ev.event.is_private;
    let status_pages_json: Vec<Value> = if show_status_pages {
        ctx.status_pages
            .iter()
            .map(|sp| {
                let sp_name = if ctx.readable.can_read("StatusPage", &sp.id) {
                    sp.name.as_str()
                } else {
                    ""
                };
                let mut sp_obj = Map::new();
                sp_obj.insert("id".to_string(), json!(sp.id));
                sp_obj.insert("name".to_string(), json!(sp_name));
                if !sp.groups.is_empty() {
                    let groups: Vec<Value> = sp
                        .groups
                        .iter()
                        .map(|(gid, gname)| {
                            let n = if ctx.readable.can_read("MonitorGroup", gid) {
                                gname.as_str()
                            } else {
                                ""
                            };
                            json!({ "id": gid, "name": n })
                        })
                        .collect();
                    sp_obj.insert("groups".to_string(), Value::Array(groups));
                }
                Value::Object(sp_obj)
            })
            .collect()
    } else {
        Vec::new()
    };
    obj.insert("statusPages".to_string(), Value::Array(status_pages_json));

    if ev.event.is_private {
        obj.insert("isPrivate".to_string(), json!(true));
        if !ev.privacy_rules.is_empty() {
            obj.insert("privacyRules".to_string(), Value::Array(privacy_rules()));
        }
        if ev.shows_on_status_pages && !ctx.status_pages.is_empty() {
            obj.insert("isPrivateOffStatusPages".to_string(), json!(true));
        }
    }

    let ws_rules = match_event_workspace_rules(ctx.workspace_rules, ctx.monitor, ev, ctx.readable);
    for wr in &ws_rules {
        if let Some(id) = wr.get("id").and_then(Value::as_str) {
            acc.workspace_rule_ids.insert(id.to_lowercase());
        }
    }
    if !ws_rules.is_empty() {
        obj.insert("workspaceRules".to_string(), Value::Array(ws_rules));
    }

    if let (Some(gr), Some(meta)) = (&ev.event.grouping_rule, &ev.grouping_rule_meta) {
        let gr_name = if ctx.readable.can_read(group_tbl, &gr.id) {
            meta.name.as_str()
        } else {
            ""
        };
        let ep_named =
            serialize_rule_list(&meta.episode_policies, "OnCallDutyPolicy", ctx.readable);
        let ep_rules_tbl = match ev.event.kind {
            RecordKind::Incident => "IncidentEpisodeOnCallRule",
            RecordKind::Alert => "AlertEpisodeOnCallRule",
        };
        let ep_obj = gr.episode.as_ref().map(|ep| {
            json!({
                "rules": serialize_rule_list(&meta.episode_rules, ep_rules_tbl, ctx.readable),
                "policies": ep
                    .policies
                    .iter()
                    .map(|p| serialize_policy(p, ctx.readable, acc))
                    .collect::<Vec<_>>(),
            })
        });
        let mut gr_obj = Map::new();
        gr_obj.insert("id".to_string(), json!(gr.id));
        gr_obj.insert("name".to_string(), json!(gr_name));
        gr_obj.insert("kind".to_string(), json!(ev.event.kind.as_str()));
        gr_obj.insert("episodePolicies".to_string(), Value::Array(ep_named));
        if let Some(ep) = ep_obj {
            gr_obj.insert("episode".to_string(), ep);
        }
        obj.insert("groupingRule".to_string(), Value::Object(gr_obj));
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
    breaks_for_reader(&card.chain, &|event| hidden.is_hidden(event))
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
