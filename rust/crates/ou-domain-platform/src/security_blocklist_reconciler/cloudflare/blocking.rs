//! Cloudflare account/zone reader, mechanism selection, and list/access-rule mutator.

use super::client::*;
use super::*;
use crate::security_blocklist_reconciler::types::{
    format_en_us_number, BlockEntry, DestinationError, HeldItem, WriteResult,
};
use crate::security_data_hooks::security_block_rules::{read_asn, Action};
use chrono::{DateTime, Utc};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

const MAX_ACCESS_RULE_PAGES: u64 = 100;

// ============================================================================
// CloudflareBlocking Logic
// ============================================================================

pub(super) struct ZoneReading {
    pub(super) zone: CfZone,
    pub(super) plan: CloudflarePlan,
    pub(super) ruleset: Option<CfRuleset>,
    pub(super) oneuptime_rules: HashMap<String, CfRule>,
    pub(super) skip_addresses: Vec<String>,
}

pub(super) struct AccountReading {
    pub(super) plan: CloudflarePlan,
    pub(super) zones: Vec<ZoneReading>,
    pub(super) lists: HashMap<String, CfList>,
    pub(super) foreign_list_names: Vec<String>,
    pub(super) customer_list_count: usize,
    pub(super) customer_list_items: usize,
}

pub(super) fn rule_state(
    action: Action,
    rule: Option<&CfRule>,
    was_set_up: bool,
) -> CloudflareRuleState {
    let Some(rule) = rule else {
        return if was_set_up {
            CloudflareRuleState::Deleted
        } else {
            CloudflareRuleState::NotSetUp
        };
    };
    if !rule.enabled {
        return CloudflareRuleState::TurnedOff;
    }
    let normalized_expr = rule
        .expression
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if normalized_expr != block_rule_expression(action) || rule.action != block_rule_action(action)
    {
        return CloudflareRuleState::Changed;
    }
    CloudflareRuleState::Enforcing
}

pub(super) fn choose_mechanisms(
    reading: &AccountReading,
    previous: Option<&BlockingStatus>,
    account_id: &str,
) -> HashMap<String, MechanismChoice> {
    let list_limit = reading.plan.lists_limit();
    let mut lists_left =
        list_limit.saturating_sub(reading.customer_list_count + reading.lists.len());
    let mut rules_left: HashMap<String, usize> = reading
        .zones
        .iter()
        .map(|z| {
            let used = z.ruleset.as_ref().map_or(0, |r| r.rules.len());
            (
                z.zone.id.clone(),
                z.plan.custom_rules_per_zone().saturating_sub(used),
            )
        })
        .collect();

    let mut choices: HashMap<String, MechanismChoice> = HashMap::new();
    for action in ADDRESS_ACTIONS {
        let act_key = action.as_str().to_string();
        let has_list = reading.lists.contains_key(&act_key);
        if !has_list && lists_left == 0 {
            choices.insert(
                act_key,
                MechanismChoice {
                    mechanism: CloudflareMechanism::AccessRules,
                    reason: Some(AccessRulesReason::NoListLeft),
                    plan: Some(reading.plan),
                    lists: Some(list_limit),
                    zone_name: None,
                    rules_used: None,
                    rules_limit: None,
                },
            );
            continue;
        }
        let full_zone = reading.zones.iter().find(|z| {
            !z.oneuptime_rules.contains_key(&act_key)
                && rules_left.get(&z.zone.id).copied().unwrap_or(0) == 0
        });
        if let Some(fz) = full_zone {
            choices.insert(
                act_key,
                MechanismChoice {
                    mechanism: CloudflareMechanism::AccessRules,
                    reason: Some(AccessRulesReason::NoRuleLeft),
                    plan: None,
                    lists: None,
                    zone_name: Some(fz.zone.name.clone()),
                    rules_used: Some(fz.ruleset.as_ref().map_or(0, |r| r.rules.len())),
                    rules_limit: Some(fz.plan.custom_rules_per_zone()),
                },
            );
            continue;
        }
        if !has_list {
            lists_left = lists_left.saturating_sub(1);
        }
        for z in &reading.zones {
            if !z.oneuptime_rules.contains_key(&act_key) {
                if let Some(rem) = rules_left.get_mut(&z.zone.id) {
                    *rem = rem.saturating_sub(1);
                }
            }
        }
        choices.insert(
            act_key,
            MechanismChoice {
                mechanism: CloudflareMechanism::List,
                reason: None,
                plan: None,
                lists: None,
                zone_name: None,
                rules_used: None,
                rules_limit: None,
            },
        );
    }

    if let Some(prev) = previous.filter(|p| p.account_id == account_id) {
        for action in ADDRESS_ACTIONS {
            if let Some(kept) = action_status(Some(prev), action) {
                choices.insert(action.as_str().to_string(), kept.choice.clone());
            }
        }
    }
    choices
}

pub(super) struct CloudflareBlocking {
    pub(super) client: CloudflareBlockingClient,
    pub(super) project_id: Uuid,
    pub(super) account_id: String,
    pub(super) read_zone_ids: Vec<String>,
    pub(super) block_zone_ids: Vec<String>,
    pub(super) now: DateTime<Utc>,
    pub(super) fast_polling: bool,
}

impl std::fmt::Debug for CloudflareBlocking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareBlocking")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl CloudflareBlocking {
    pub(super) fn read_zone(&self, zone: CfZone, ruleset: Option<CfRuleset>) -> ZoneReading {
        let mut oneuptime_rules = HashMap::new();
        let mut skip_addresses = Vec::new();
        for rule in ruleset.iter().flat_map(|rs| rs.rules.iter()) {
            if let Some(action) = ADDRESS_ACTIONS
                .iter()
                .copied()
                .find(|a| block_rule_ref(*a) == rule.r#ref)
            {
                oneuptime_rules.insert(action.as_str().to_string(), rule.clone());
                continue;
            }
            if rule.action == "skip" && rule.enabled {
                for addr in read_skip_rule_addresses(&rule.expression) {
                    if !skip_addresses.contains(&addr) {
                        skip_addresses.push(addr);
                    }
                }
            }
        }
        let plan = CloudflarePlan::from_legacy_id(&zone.plan_legacy_id);
        ZoneReading {
            zone,
            plan,
            ruleset,
            oneuptime_rules,
            skip_addresses,
        }
    }

    pub(super) async fn read_account(&self) -> Result<AccountReading, DestinationError> {
        let all_zones = self
            .client
            .list_zones(&self.account_id)
            .await
            .map_err(|e| DestinationError::plain(e.message))?;
        let active: Vec<CfZone> = all_zones
            .iter()
            .filter(|z| z.status.is_empty() || z.status == "active")
            .cloned()
            .collect();
        let read: Vec<CfZone> = if self.read_zone_ids.is_empty() {
            active
        } else {
            active
                .into_iter()
                .filter(|z| self.read_zone_ids.contains(&z.id.to_lowercase()))
                .collect()
        };
        let chosen: Vec<CfZone> = if self.block_zone_ids.is_empty() {
            read
        } else {
            read.into_iter()
                .filter(|z| self.block_zone_ids.contains(&z.id.to_lowercase()))
                .collect()
        };

        let raw_lists = self.client.list_lists(&self.account_id).await.map_err(|e| {
            if e.kind == CfErrorKind::MissingPermission {
                DestinationError::plain(format!(
                    "The API token cannot read the account's lists: give it {LIST_EDIT_PERMISSION}. {}",
                    e.message
                ))
            } else {
                DestinationError::plain(e.message)
            }
        })?;

        let mut lists = HashMap::new();
        let mut foreign_list_names = Vec::new();
        let mut customer_list_count = 0usize;
        let mut customer_list_items = 0usize;
        let project_lower = self.project_id.to_string().to_lowercase();

        for list in raw_lists {
            let matched = ADDRESS_ACTIONS
                .iter()
                .copied()
                .find(|a| block_list_name(*a) == list.name);
            let Some(action) = matched else {
                customer_list_count += 1;
                customer_list_items += list.num_items;
                continue;
            };
            if read_list_project_id(&list.description).as_deref() != Some(project_lower.as_str()) {
                foreign_list_names.push(list.name);
                customer_list_count += 1;
                customer_list_items += list.num_items;
                continue;
            }
            lists.insert(action.as_str().to_string(), list);
        }

        let mut zones = Vec::with_capacity(chosen.len());
        for z in chosen {
            let ruleset = self
                .client
                .get_custom_rules_entrypoint(&z.id)
                .await
                .map_err(|e| {
                    if e.kind == CfErrorKind::MissingPermission {
                        DestinationError::plain(format!(
                            "The API token cannot read the custom rules of {}: give it {WAF_EDIT_PERMISSION} on that zone. {}",
                            z.name, e.message
                        ))
                    } else {
                        DestinationError::plain(e.message)
                    }
                })?;
            zones.push(self.read_zone(z, ruleset));
        }

        let plan = all_zones
            .iter()
            .map(|z| CloudflarePlan::from_legacy_id(&z.plan_legacy_id))
            .max()
            .unwrap_or(CloudflarePlan::Free);

        Ok(AccountReading {
            plan,
            zones,
            lists,
            foreign_list_names,
            customer_list_count,
            customer_list_items,
        })
    }

    pub(super) async fn set_up_zone(
        &self,
        zr: &mut ZoneReading,
        mechanisms: &HashMap<String, MechanismChoice>,
    ) -> Result<(), DestinationError> {
        let actions: Vec<Action> = ADDRESS_ACTIONS
            .iter()
            .copied()
            .filter(|a| {
                mechanisms
                    .get(a.as_str())
                    .is_some_and(|c| c.mechanism == CloudflareMechanism::List)
            })
            .collect();
        if actions.is_empty() {
            return Ok(());
        }

        let map_err = |e: CfApiError, zone_name: &str| -> DestinationError {
            match e.kind {
                CfErrorKind::LimitReached => DestinationError::plain(format!(
                    "{zone_name} has no custom rule left for OneUptime's rule. Delete a custom rule you no longer use in Cloudflare, then select Put It Back. {}",
                    e.message
                )),
                CfErrorKind::MissingPermission => DestinationError::plain(format!(
                    "The API token cannot change the custom rules of {zone_name}: give it {WAF_EDIT_PERMISSION} on that zone. {}",
                    e.message
                )),
                _ => DestinationError::plain(e.message),
            }
        };

        if zr.ruleset.is_none() {
            let created = self
                .client
                .create_custom_rules_entrypoint(&zr.zone.id, &actions)
                .await
                .map_err(|e| map_err(e, &zr.zone.name))?;
            *zr = self.read_zone(zr.zone.clone(), Some(created));
            return Ok(());
        }

        for action in actions {
            let existing = zr.oneuptime_rules.get(action.as_str()).cloned();
            if rule_state(action, existing.as_ref(), false) == CloudflareRuleState::Enforcing {
                continue;
            }
            let ruleset_id = zr
                .ruleset
                .as_ref()
                .map(|rs| rs.id.clone())
                .unwrap_or_default();
            let updated = match existing {
                Some(r) => self
                    .client
                    .update_custom_rule(&zr.zone.id, &ruleset_id, &r.id, action)
                    .await
                    .map_err(|e| map_err(e, &zr.zone.name))?,
                None => self
                    .client
                    .add_custom_rule(&zr.zone.id, &ruleset_id, action)
                    .await
                    .map_err(|e| map_err(e, &zr.zone.name))?,
            };
            *zr = self.read_zone(zr.zone.clone(), Some(updated));
        }
        Ok(())
    }

    pub(super) async fn take_rules_out_of_zone(
        &self,
        zone_id: &str,
    ) -> Result<(), DestinationError> {
        let ruleset = self
            .client
            .get_custom_rules_entrypoint(zone_id)
            .await
            .map_err(|e| DestinationError::plain(e.message))?;
        let Some(rs) = ruleset else {
            return Ok(());
        };
        for rule in &rs.rules {
            let is_ours = ADDRESS_ACTIONS
                .iter()
                .any(|a| block_rule_ref(*a) == rule.r#ref);
            if is_ours {
                if let Err(err) = self
                    .client
                    .delete_custom_rule(zone_id, &rs.id, &rule.id)
                    .await
                {
                    if err.kind != CfErrorKind::NotFound {
                        return Err(DestinationError::plain(err.message));
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn describe(
        &self,
        reading: &AccountReading,
        mechanisms: &HashMap<String, MechanismChoice>,
        previous: Option<&BlockingStatus>,
        setup_done_for: Option<String>,
    ) -> BlockingStatus {
        let zones: Vec<ZoneStatus> = reading
            .zones
            .iter()
            .map(|zr| {
                let before = previous.and_then(|p| p.zones.iter().find(|z| z.id == zr.zone.id));
                let mut rules = Vec::new();
                for action in ADDRESS_ACTIONS {
                    if !mechanisms
                        .get(action.as_str())
                        .is_some_and(|c| c.mechanism == CloudflareMechanism::List)
                    {
                        continue;
                    }
                    let rule = zr.oneuptime_rules.get(action.as_str());
                    let prev_rule_id = before.and_then(|b| {
                        b.rules
                            .iter()
                            .find(|r| r.action == action.as_str())
                            .and_then(|r| r.rule_id.clone())
                    });
                    let was_set_up = prev_rule_id.is_some();
                    rules.push(ZoneRuleStatus {
                        action: action.as_str().to_string(),
                        state: rule_state(action, rule, was_set_up),
                        rule_id: rule.map(|r| r.id.clone()).or(prev_rule_id),
                    });
                }
                ZoneStatus {
                    id: zr.zone.id.clone(),
                    name: zr.zone.name.clone(),
                    plan: zr.plan,
                    rules_used: zr.ruleset.as_ref().map_or(0, |r| r.rules.len()),
                    rules_limit: zr.plan.custom_rules_per_zone(),
                    rules,
                    skip_addresses: (!zr.skip_addresses.is_empty())
                        .then(|| zr.skip_addresses.clone()),
                }
            })
            .collect();

        let actions: Vec<ActionStatus> = ADDRESS_ACTIONS
            .iter()
            .map(|action| {
                let choice = mechanisms
                    .get(action.as_str())
                    .cloned()
                    .unwrap_or(MechanismChoice {
                        mechanism: CloudflareMechanism::List,
                        reason: None,
                        plan: None,
                        lists: None,
                        zone_name: None,
                        rules_used: None,
                        rules_limit: None,
                    });
                let list = reading.lists.get(action.as_str());
                let is_in_place =
                    choice.mechanism == CloudflareMechanism::AccessRules || list.is_some();
                ActionStatus {
                    action: action.as_str().to_string(),
                    choice,
                    list_id: list.map(|l| l.id.clone()),
                    is_in_place,
                }
            })
            .collect();

        let uses_lists = actions
            .iter()
            .any(|a| a.choice.mechanism == CloudflareMechanism::List);
        let uses_access = actions
            .iter()
            .any(|a| a.choice.mechanism == CloudflareMechanism::AccessRules);
        let limit = if uses_lists && !uses_access {
            Some(
                reading
                    .plan
                    .list_items_limit()
                    .saturating_sub(reading.customer_list_items),
            )
        } else if uses_access && !uses_lists {
            Some(CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT)
        } else {
            None
        };
        let list_items: usize = ADDRESS_ACTIONS
            .iter()
            .map(|a| reading.lists.get(a.as_str()).map_or(0, |l| l.num_items))
            .sum();

        BlockingStatus {
            checked_at: self
                .now
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            account_id: self.account_id.clone(),
            plan: reading.plan,
            actions,
            zones,
            usage: UsageStatus {
                items: if uses_access {
                    previous.map_or(list_items, |p| p.usage.items)
                } else {
                    list_items
                },
                limit,
            },
            setup_done_for: setup_done_for
                .or_else(|| previous.and_then(|p| p.setup_done_for.clone())),
            removal_done_for: previous.and_then(|p| p.removal_done_for.clone()),
            removal_left: None,
            error: None,
            error_at: None,
        }
    }

    pub(super) async fn set_up(
        &self,
        previous: Option<&BlockingStatus>,
        zone_ids: Option<&[String]>,
        requested_at: Option<&str>,
    ) -> Result<BlockingStatus, DestinationError> {
        let mut reading = self.read_account().await?;
        if !reading.foreign_list_names.is_empty() {
            return Err(DestinationError::plain(format!(
                "{} already exists in this Cloudflare account, and another OneUptime project or a person made it. OneUptime never changes a list it did not make for this project: rename or delete that list in Cloudflare, or turn blocking off in the project that made it.",
                reading.foreign_list_names.join(" and ")
            )));
        }

        let mechanisms = choose_mechanisms(&reading, previous, &self.account_id);
        for action in ADDRESS_ACTIONS {
            let key = action.as_str();
            if mechanisms
                .get(key)
                .is_some_and(|c| c.mechanism == CloudflareMechanism::List)
                && !reading.lists.contains_key(key)
            {
                let created = self
                    .client
                    .create_list(
                        &self.account_id,
                        block_list_name(action),
                        &list_description(self.project_id),
                    )
                    .await
                    .map_err(|e| {
                        if e.kind == CfErrorKind::LimitReached {
                            DestinationError::plain(format!(
                                "Your Cloudflare plan has no list left for {}. Delete a list you no longer use in Cloudflare, then select Put It Back. {}",
                                block_list_name(action),
                                e.message
                            ))
                        } else {
                            DestinationError::plain(e.message)
                        }
                    })?;
                reading.lists.insert(key.to_string(), created);
            }
        }

        for zr in &mut reading.zones {
            if let Some(filter) = zone_ids.filter(|f| !f.is_empty()) {
                if !filter.contains(&zr.zone.id.to_lowercase()) {
                    continue;
                }
            }
            self.set_up_zone(zr, &mechanisms).await?;
        }

        // Take OneUptime rules out of zones no longer chosen.
        let chosen: HashSet<&str> = reading.zones.iter().map(|z| z.zone.id.as_str()).collect();
        if let Some(prev) = previous {
            for z in &prev.zones {
                if !chosen.contains(z.id.as_str()) {
                    self.take_rules_out_of_zone(&z.id).await?;
                }
            }
        }

        Ok(self.describe(
            &reading,
            &mechanisms,
            previous,
            requested_at.map(str::to_string),
        ))
    }

    pub(super) async fn check(
        &self,
        previous: Option<&BlockingStatus>,
    ) -> Result<BlockingStatus, DestinationError> {
        let mut reading = self.read_account().await?;
        let mechanisms = choose_mechanisms(&reading, previous, &self.account_id);
        let known: HashSet<String> = previous
            .map(|p| p.zones.iter().map(|z| z.id.clone()).collect())
            .unwrap_or_default();
        let mut failures = Vec::new();
        for zr in &mut reading.zones {
            if previous.is_none() || known.contains(&zr.zone.id) {
                continue;
            }
            if let Err(err) = self.set_up_zone(zr, &mechanisms).await {
                failures.push(err.message);
            }
        }
        let mut status = self.describe(&reading, &mechanisms, previous, None);
        if !failures.is_empty() {
            status.error = Some(failures.join(" "));
            status.error_at = Some(status.checked_at.clone());
        }
        Ok(status)
    }

    pub(super) async fn read_oneuptime_access_rules(
        &self,
        action: Action,
    ) -> Result<Vec<CfAccessRule>, CfApiError> {
        let mode = access_rule_mode(action);
        let mut out = Vec::new();
        let mut page = 1_u64;
        loop {
            let (rules, total_pages) = self
                .client
                .list_access_rules(&self.account_id, page, mode)
                .await?;
            let count = rules.len();
            for r in rules {
                if r.mode == mode && is_oneuptime_comment(&r.notes) {
                    out.push(r);
                }
            }
            if page >= total_pages || page >= MAX_ACCESS_RULE_PAGES || count == 0 {
                return Ok(out);
            }
            page += 1;
        }
    }

    pub(super) async fn read_oneuptime_asn_access_rules(
        &self,
        action: Action,
    ) -> Result<Vec<CfAccessRule>, DestinationError> {
        match self.read_oneuptime_access_rules(action).await {
            Ok(rules) => Ok(rules.into_iter().filter(|r| r.target == "asn").collect()),
            Err(err) if err.kind == CfErrorKind::MissingPermission => Ok(Vec::new()),
            Err(err) => Err(DestinationError::plain(err.message)),
        }
    }

    pub(super) async fn read_held(
        &self,
        status: &BlockingStatus,
    ) -> Result<Vec<HeldItem>, DestinationError> {
        let mut held = Vec::new();
        for action in ADDRESS_ACTIONS {
            let Some(entry) = action_status(Some(status), action) else {
                continue;
            };
            if entry.choice.mechanism == CloudflareMechanism::List {
                for rule in self.read_oneuptime_asn_access_rules(action).await? {
                    held.push(HeldItem {
                        value: as_block_value(&rule.value),
                        action: action.as_str().to_string(),
                        provider_ref: Some(rule.id),
                        confirmed_at: None,
                        is_propagating: false,
                        expires_at: None,
                        not_in_force_reason: None,
                        not_in_force_sentence: None,
                    });
                }
            }
            if !entry.is_in_place {
                continue;
            }
            if entry.choice.mechanism == CloudflareMechanism::List {
                let Some(list_id) = entry.list_id.as_deref() else {
                    continue;
                };
                let not_in_force = describe_rule_problems(status, action);
                let (items, _) = self
                    .client
                    .list_list_items(&self.account_id, list_id)
                    .await
                    .map_err(|e| DestinationError::plain(e.message))?;
                for item in items {
                    if !is_oneuptime_comment(&item.comment) {
                        continue;
                    }
                    held.push(HeldItem {
                        value: as_block_value(&item.ip),
                        action: action.as_str().to_string(),
                        provider_ref: Some(item.id),
                        confirmed_at: None,
                        is_propagating: false,
                        expires_at: None,
                        not_in_force_reason: not_in_force.clone(),
                        not_in_force_sentence: None,
                    });
                }
                continue;
            }
            let rules = self
                .read_oneuptime_access_rules(action)
                .await
                .map_err(|e| DestinationError::plain(e.message))?;
            for rule in rules {
                held.push(HeldItem {
                    value: as_block_value(&rule.value),
                    action: action.as_str().to_string(),
                    provider_ref: Some(rule.id),
                    confirmed_at: None,
                    is_propagating: false,
                    expires_at: None,
                    not_in_force_reason: None,
                    not_in_force_sentence: None,
                });
            }
        }
        Ok(held)
    }

    pub(super) async fn run_bulk_op<F, Fut>(
        &self,
        mut send_op: F,
    ) -> Result<CfBulkOperation, DestinationError>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<String, CfApiError>>,
    {
        let mut waited_busy = 0_u64;
        let busy_step = if self.fast_polling { 10 } else { 5_000 };
        let busy_max = if self.fast_polling {
            100
        } else {
            CLOUDFLARE_BUSY_WAIT_MS
        };

        let op_id = loop {
            match send_op().await {
                Ok(id) => break id,
                Err(err) if err.kind == CfErrorKind::Busy && waited_busy < busy_max => {
                    waited_busy += busy_step;
                    tokio::time::sleep(Duration::from_millis(busy_step)).await;
                }
                Err(err) if err.kind == CfErrorKind::MissingPermission => {
                    return Err(DestinationError::plain(format!(
                        "The API token cannot change the lists: give it {LIST_EDIT_PERMISSION}. {}",
                        err.message
                    )));
                }
                Err(err) if err.kind == CfErrorKind::Busy => {
                    return Err(DestinationError::plain(format!(
                        "Another change to this Cloudflare account's lists was still running after {} seconds: Cloudflare runs one at a time. OneUptime tries again shortly. {}",
                        CLOUDFLARE_BUSY_WAIT_MS / 1000,
                        err.message
                    )));
                }
                Err(err) => return Err(DestinationError::plain(err.message)),
            }
        };

        let mut waited = 0_u64;
        let mut step = if self.fast_polling { 10_u64 } else { 500_u64 };
        let max_wait = if self.fast_polling {
            500_u64
        } else {
            CLOUDFLARE_OPERATION_WAIT_MS
        };
        loop {
            let op = self
                .client
                .get_bulk_operation(&self.account_id, &op_id)
                .await
                .map_err(|e| DestinationError::plain(e.message))?;
            if op.status == "completed" || op.status == "failed" || waited >= max_wait {
                return Ok(op);
            }
            tokio::time::sleep(Duration::from_millis(step)).await;
            waited += step;
            step = (step * 2).min(if self.fast_polling { 50 } else { 4_000 });
        }
    }

    pub(super) async fn add_to_list(
        &self,
        list_id: &str,
        action: Action,
        entries: &[&BlockEntry],
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::with_capacity(entries.len());
        for batch in entries.chunks(CLOUDFLARE_ITEMS_PER_OPERATION) {
            let items: Vec<(String, String)> = batch
                .iter()
                .map(|e| (e.value.clone(), e.comment.clone()))
                .collect();
            let op = self
                .run_bulk_op(|| {
                    self.client
                        .add_list_items(&self.account_id, list_id, &items)
                })
                .await?;
            let failure = (op.status == "failed").then(|| {
                let lower = op.error.to_lowercase();
                if lower.contains("exceed")
                    || lower.contains("maximum")
                    || lower.contains("limit")
                    || lower.contains("full")
                {
                    format!(
                        "{} is full: your Cloudflare plan holds no more list items. {}",
                        block_list_name(action),
                        op.error
                    )
                } else {
                    format!(
                        "Cloudflare did not add it to {}: {}",
                        block_list_name(action),
                        if op.error.is_empty() {
                            "the operation failed"
                        } else {
                            op.error.as_str()
                        }
                    )
                }
            });
            for e in batch {
                results.push(WriteResult {
                    value: e.value.clone(),
                    action: action.as_str().to_string(),
                    is_done: failure.is_none(),
                    provider_ref: None,
                    error: failure.clone(),
                    error_sentence: None,
                });
            }
        }
        Ok(results)
    }

    pub(super) async fn add_access_rules(
        &self,
        action: Action,
        entries: &[&BlockEntry],
        permission_is_per_item: bool,
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::with_capacity(entries.len());
        for entry in entries {
            let Some((target, value)) = to_access_rule_config(&entry.value) else {
                results.push(WriteResult {
                    value: entry.value.clone(),
                    action: action.as_str().to_string(),
                    is_done: false,
                    provider_ref: None,
                    error: Some("Cloudflare's IP Access Rules cannot hold it".to_string()),
                    error_sentence: None,
                });
                continue;
            };
            match self
                .client
                .create_access_rule(
                    &self.account_id,
                    access_rule_mode(action),
                    target,
                    &value,
                    &entry.comment,
                )
                .await
            {
                Ok(rule) => results.push(WriteResult {
                    value: entry.value.clone(),
                    action: action.as_str().to_string(),
                    is_done: true,
                    provider_ref: Some(rule.id),
                    error: None,
                    error_sentence: None,
                }),
                Err(err)
                    if matches!(
                        err.kind,
                        CfErrorKind::LimitReached | CfErrorKind::BadRequest
                    ) =>
                {
                    let msg = if err.kind == CfErrorKind::LimitReached {
                        format!(
                            "Cloudflare's IP Access Rules are full ({}). {}",
                            format_en_us_number(CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT),
                            err.message
                        )
                    } else {
                        err.message
                    };
                    results.push(WriteResult {
                        value: entry.value.clone(),
                        action: action.as_str().to_string(),
                        is_done: false,
                        provider_ref: None,
                        error: Some(msg),
                        error_sentence: None,
                    });
                }
                Err(err) if err.kind == CfErrorKind::MissingPermission => {
                    let msg = format!(
                        "The API token cannot add IP Access Rules: give it {ACCESS_RULES_EDIT_PERMISSION}. {}",
                        err.message
                    );
                    if permission_is_per_item {
                        results.push(WriteResult {
                            value: entry.value.clone(),
                            action: action.as_str().to_string(),
                            is_done: false,
                            provider_ref: None,
                            error: Some(msg),
                            error_sentence: None,
                        });
                    } else {
                        return Err(DestinationError::plain(msg));
                    }
                }
                Err(err) => return Err(DestinationError::plain(err.message)),
            }
        }
        Ok(results)
    }

    pub(super) async fn add(
        &self,
        entries: &[BlockEntry],
        status: &BlockingStatus,
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::new();
        for action in ADDRESS_ACTIONS {
            let of_action_all: Vec<&BlockEntry> =
                entries.iter().filter(|e| e.action == action).collect();
            let networks: Vec<&BlockEntry> = of_action_all
                .iter()
                .copied()
                .filter(|e| read_asn(&e.value).is_some())
                .collect();
            let addresses: Vec<&BlockEntry> = of_action_all
                .iter()
                .copied()
                .filter(|e| read_asn(&e.value).is_none())
                .collect();
            let act_status = action_status(Some(status), action);

            if !networks.is_empty() {
                if act_status.is_some() {
                    results.extend(self.add_access_rules(action, &networks, true).await?);
                } else {
                    for e in networks {
                        results.push(WriteResult {
                            value: e.value.clone(),
                            action: action.as_str().to_string(),
                            is_done: false,
                            provider_ref: None,
                            error: Some("blocking at Cloudflare is not set up yet".to_string()),
                            error_sentence: None,
                        });
                    }
                }
            }
            if addresses.is_empty() {
                continue;
            }
            let Some(entry) = act_status.filter(|e| e.is_in_place) else {
                for e in addresses {
                    results.push(WriteResult {
                        value: e.value.clone(),
                        action: action.as_str().to_string(),
                        is_done: false,
                        provider_ref: None,
                        error: Some(format!(
                            "{} is not set up in Cloudflare",
                            block_list_name(action)
                        )),
                        error_sentence: None,
                    });
                }
                continue;
            };
            if entry.choice.mechanism == CloudflareMechanism::List {
                if let Some(list_id) = entry.list_id.as_deref() {
                    results.extend(self.add_to_list(list_id, action, &addresses).await?);
                    continue;
                }
            }
            results.extend(self.add_access_rules(action, &addresses, false).await?);
        }
        Ok(results)
    }

    pub(super) async fn remove_access_rule(
        &self,
        item: &HeldItem,
        action: Action,
    ) -> Result<WriteResult, DestinationError> {
        let Some(ref_id) = item.provider_ref.as_deref().filter(|s| !s.is_empty()) else {
            return Ok(WriteResult {
                value: item.value.clone(),
                action: action.as_str().to_string(),
                is_done: false,
                provider_ref: None,
                error: Some("Cloudflare's reference to it was not read".to_string()),
                error_sentence: None,
            });
        };
        if let Err(err) = self
            .client
            .delete_access_rule(&self.account_id, ref_id)
            .await
        {
            if err.kind != CfErrorKind::NotFound {
                return Err(DestinationError::plain(err.message));
            }
        }
        Ok(WriteResult {
            value: item.value.clone(),
            action: action.as_str().to_string(),
            is_done: true,
            provider_ref: None,
            error: None,
            error_sentence: None,
        })
    }

    pub(super) async fn remove(
        &self,
        items: &[HeldItem],
        status: &BlockingStatus,
    ) -> Result<Vec<WriteResult>, DestinationError> {
        let mut results = Vec::new();
        for action in ADDRESS_ACTIONS {
            let of_action: Vec<&HeldItem> = items
                .iter()
                .filter(|i| i.action == action.as_str())
                .collect();
            for item in of_action
                .iter()
                .copied()
                .filter(|i| read_asn(&i.value).is_some())
            {
                results.push(self.remove_access_rule(item, action).await?);
            }
            let addresses: Vec<&HeldItem> = of_action
                .into_iter()
                .filter(|i| read_asn(&i.value).is_none())
                .collect();
            if addresses.is_empty() {
                continue;
            }
            let mut with_ref = Vec::new();
            for item in addresses {
                if item.provider_ref.as_deref().is_some_and(|s| !s.is_empty()) {
                    with_ref.push(item);
                } else {
                    results.push(WriteResult {
                        value: item.value.clone(),
                        action: action.as_str().to_string(),
                        is_done: false,
                        provider_ref: None,
                        error: Some("Cloudflare's reference to it was not read".to_string()),
                        error_sentence: None,
                    });
                }
            }
            let entry = action_status(Some(status), action);
            if let Some(list_id) = entry
                .filter(|e| e.choice.mechanism == CloudflareMechanism::List)
                .and_then(|e| e.list_id.as_deref())
            {
                for batch in with_ref.chunks(CLOUDFLARE_ITEMS_PER_OPERATION) {
                    let ids: Vec<String> = batch
                        .iter()
                        .filter_map(|i| i.provider_ref.clone())
                        .collect();
                    let op = self
                        .run_bulk_op(|| {
                            self.client
                                .delete_list_items(&self.account_id, list_id, &ids)
                        })
                        .await?;
                    let failed_msg = (op.status == "failed").then(|| {
                        format!(
                            "Cloudflare did not remove it from {}: {}",
                            block_list_name(action),
                            if op.error.is_empty() {
                                "the operation failed"
                            } else {
                                op.error.as_str()
                            }
                        )
                    });
                    for item in batch {
                        results.push(WriteResult {
                            value: item.value.clone(),
                            action: action.as_str().to_string(),
                            is_done: failed_msg.is_none(),
                            provider_ref: None,
                            error: failed_msg.clone(),
                            error_sentence: None,
                        });
                    }
                }
                continue;
            }
            for item in with_ref {
                results.push(self.remove_access_rule(item, action).await?);
            }
        }
        Ok(results)
    }

    pub(super) async fn tear_down(
        &self,
        previous: Option<&BlockingStatus>,
        budget_ms: i64,
    ) -> Result<(bool, usize, Vec<String>), DestinationError> {
        let started = std::time::Instant::now();
        let reading = self.read_account().await?;

        let mut zone_ids: HashSet<String> =
            reading.zones.iter().map(|z| z.zone.id.clone()).collect();
        if let Some(prev) = previous {
            for z in &prev.zones {
                zone_ids.insert(z.id.clone());
            }
        }
        for zid in zone_ids {
            self.take_rules_out_of_zone(&zid).await?;
        }

        let mut kept_lists = Vec::new();
        for action in ADDRESS_ACTIONS {
            let Some(list) = reading.lists.get(action.as_str()) else {
                continue;
            };
            let (items, truncated) = self
                .client
                .list_list_items(&self.account_id, &list.id)
                .await
                .map_err(|e| DestinationError::plain(e.message))?;
            let ours: Vec<&CfListItem> = items
                .iter()
                .filter(|i| is_oneuptime_comment(&i.comment))
                .collect();
            for batch in ours.chunks(CLOUDFLARE_ITEMS_PER_OPERATION) {
                let ids: Vec<String> = batch.iter().map(|i| i.id.clone()).collect();
                let op = self
                    .run_bulk_op(|| {
                        self.client
                            .delete_list_items(&self.account_id, &list.id, &ids)
                    })
                    .await?;
                if op.status == "failed" {
                    return Err(DestinationError::plain(format!(
                        "Cloudflare did not remove OneUptime's addresses from {}: {}",
                        list.name,
                        if op.error.is_empty() {
                            "the operation failed"
                        } else {
                            op.error.as_str()
                        }
                    )));
                }
                if op.status != "completed" {
                    return Ok((false, ours.len(), kept_lists));
                }
            }
            if items.len() > ours.len() || truncated {
                kept_lists.push(list.name.clone());
                continue;
            }
            if let Err(err) = self.client.delete_list(&self.account_id, &list.id).await {
                if err.kind != CfErrorKind::NotFound {
                    return Err(DestinationError::plain(err.message));
                }
            }
        }

        let mut left = 0usize;
        for action in ADDRESS_ACTIONS {
            let rules = match self.read_oneuptime_access_rules(action).await {
                Ok(r) => r,
                Err(err) if err.kind == CfErrorKind::MissingPermission => continue,
                Err(err) => return Err(DestinationError::plain(err.message)),
            };
            for rule in rules {
                if started.elapsed().as_millis() as i64 >= budget_ms {
                    left += 1;
                    continue;
                }
                match self
                    .client
                    .delete_access_rule(&self.account_id, &rule.id)
                    .await
                {
                    Ok(()) => {}
                    Err(err) if err.kind == CfErrorKind::NotFound => {}
                    Err(err) if err.kind == CfErrorKind::RateLimited => left += 1,
                    Err(err) => return Err(DestinationError::plain(err.message)),
                }
            }
        }
        Ok((left == 0, left, kept_lists))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_security_connectors::transport::{
        ConnectorTransport, HttpRequest, HttpResponse, TransportError,
    };
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Debug)]
    struct HugeTotalPagesTransport {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl ConnectorTransport for HugeTotalPagesTransport {
        async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [{
                        "id": format!("rule-{n}"),
                        "mode": "block",
                        "notes": "OneUptime blocklist",
                        "configuration": { "target": "ip", "value": "203.0.113.1" }
                    }],
                    "result_info": { "total_pages": 999_999 }
                })
                .to_string(),
                BTreeMap::new(),
            ))
        }
    }

    #[tokio::test]
    async fn read_oneuptime_access_rules_caps_pages_on_huge_total_pages() -> Result<(), String> {
        let transport = Arc::new(HugeTotalPagesTransport {
            calls: AtomicUsize::new(0),
        });
        let client = CloudflareBlockingClient::new("tok".to_string(), transport.clone());
        let blocking = CloudflareBlocking {
            client,
            project_id: Uuid::new_v4(),
            account_id: "acct-1".to_string(),
            read_zone_ids: Vec::new(),
            block_zone_ids: Vec::new(),
            now: Utc::now(),
            fast_polling: true,
        };
        let rules = blocking
            .read_oneuptime_access_rules(Action::Block)
            .await
            .map_err(|e| e.message)?;
        assert_eq!(
            transport.calls.load(Ordering::SeqCst),
            MAX_ACCESS_RULE_PAGES as usize
        );
        assert_eq!(rules.len(), MAX_ACCESS_RULE_PAGES as usize);
        Ok(())
    }
}
