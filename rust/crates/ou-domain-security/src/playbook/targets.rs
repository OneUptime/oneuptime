//! Playbook target selection, protection marking, and unvouched proxy checks
//! (Node's `Server/Utils/SecurityPlaybook/SecurityPlaybookTargets.ts` and
//! `SecurityPlaybookContainment.ts`'s `describeTarget` / `describeNothingToActOn`).

use super::actions::{said, CaseRow};
use super::result::{Target, TargetReason, TargetState};
use chrono::Utc;
use ou_domain_platform::security_automatic_response::decide::worker_protected_addresses;
use ou_domain_platform::security_case_matches::{
    build_case_matches_for_root, get_case_claimed_only_addresses, get_case_unvouched_addresses,
};
use ou_domain_platform::security_data_hooks::network_address_block::parse as parse_address_block;
use ou_domain_platform::security_detection::default_ssrf_policy;
use ou_domain_platform::security_protected_addresses::describe_protection;
use ou_domain_platform::security_protected_entities::{
    find_protecting_rule, protected_rules, ProtectedEntityRule,
};
use ou_domain_platform::security_signals::entities::{
    can_act_on_security_entity, infer_security_entity_type, merge_security_entities,
    read_security_entities, SecurityEntity, ENTITY_CONTAINER, ENTITY_IP_ADDRESS, ENTITY_OTHER,
    ENTITY_USER,
};
use ou_domain_platform::security_threat_intel_lookup::find_active_indicators_by_values;
use ou_domain_platform::security_trusted_proxies::read_sources as read_trusted_proxy_sources;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most users, hosts, or addresses one containment step acts on (`CONTAINMENT_ENTITY_LIMIT`).
pub const CONTAINMENT_ENTITY_LIMIT: usize = 10;

/// How many of a case's detections are read for the values they are grouped on
/// (`GROUPED_DETECTIONS_LIMIT`).
const GROUPED_DETECTIONS_LIMIT: i64 = 100;

/// A case's grouping key for an entity: `"entity:"` and the value, case-folded.
const ENTITY_GROUPING_KEY_PREFIX: &str = "entity:";
const HASHED_GROUPING_KEY_PREFIX: &str = "sha256:";

/// One detection's grouping value and entities (`GroupedDetection`).
#[derive(Debug, Clone, Default)]
pub struct GroupedDetection {
    /// What the detection grouped on.
    pub group_value: Option<String>,
    /// Entities on the detection.
    pub entities: Vec<SecurityEntity>,
}

fn entity_key(entity: &SecurityEntity) -> String {
    entity.value.trim().to_lowercase()
}

/// The entities a case's detections are grouped on, typed as the detection or case typed them
/// (`SecurityPlaybookTargets.getGroupedOnEntities`).
pub fn get_grouped_on_entities(
    grouping_key: Option<&str>,
    detections: &[GroupedDetection],
    case_entities: &[SecurityEntity],
) -> Vec<SecurityEntity> {
    let mut values: Vec<(&str, &[SecurityEntity])> = Vec::new();
    let key = grouping_key.map(str::trim).unwrap_or("");
    if let Some(rest) = key.strip_prefix(ENTITY_GROUPING_KEY_PREFIX) {
        if !rest.starts_with(HASHED_GROUPING_KEY_PREFIX) {
            values.push((rest, &[]));
        }
    }
    for detection in detections {
        if let Some(group_val) = detection
            .group_value
            .as_deref()
            .filter(|v| !v.trim().is_empty())
        {
            values.push((group_val, &detection.entities));
        }
    }

    let typed_list: Vec<SecurityEntity> = values
        .into_iter()
        .map(|(value, det_entities)| {
            let wanted = value.trim().to_lowercase();
            let typed = det_entities
                .iter()
                .chain(case_entities.iter())
                .find(|entity| entity_key(entity) == wanted && entity.entity_type != ENTITY_OTHER);
            match typed {
                Some(entity) => SecurityEntity::new(&entity.entity_type, entity.value.trim()),
                None => SecurityEntity::new(infer_security_entity_type(value), value.trim()),
            }
        })
        .collect();

    merge_security_entities(&[&typed_list])
}

/// Marks the targets the protected list covers as `Protected`, and drops proposed targets that
/// no response may act on (`SecurityPlaybookTargets.protect`).
pub fn protect(targets: Vec<Target>, rules: &[ProtectedEntityRule]) -> Vec<Target> {
    targets
        .into_iter()
        .filter(|target| {
            target.state != TargetState::Proposed
                || can_act_on_security_entity(&SecurityEntity::new(
                    &target.entity_type,
                    &target.value,
                ))
        })
        .map(|mut target| {
            if target.state != TargetState::Proposed {
                return target;
            }
            if let Some(rule) = find_protecting_rule(rules, &target.entity_type, &target.value) {
                target.state = TargetState::Protected;
                target.protected_by = Some(rule.value.clone());
            }
            target
        })
        .collect()
}

/// The target rule on what was read: grouped-on entities first, then case entities known to
/// threat intel, filtered to `entity_type` & actionable entities, protected against
/// `protected_rules`, keeping at most [`CONTAINMENT_ENTITY_LIMIT`] proposed targets
/// (`SecurityPlaybookTargets.chooseTargets`).
pub fn choose_targets(
    entity_type: &str,
    grouped_on: &[SecurityEntity],
    case_entities: &[SecurityEntity],
    threat_intel_values: &HashSet<String>,
    protected_rules: &[ProtectedEntityRule],
) -> Vec<Target> {
    let mut order: Vec<String> = Vec::new();
    let mut candidates: HashMap<String, Target> = HashMap::new();

    let mut add = |entity: &SecurityEntity, reason: TargetReason| {
        let key = entity_key(entity);
        if key.is_empty()
            || entity.entity_type != entity_type
            || candidates.contains_key(&key)
            || !can_act_on_security_entity(entity)
        {
            return;
        }
        order.push(key.clone());
        candidates.insert(
            key,
            Target {
                entity_type: entity.entity_type.clone(),
                value: entity.value.trim().to_string(),
                reason,
                state: TargetState::Proposed,
                detail: None,
                protected_by: None,
                undone_by_user_id: None,
                undone_at: None,
                unvouched_proxy: None,
            },
        );
    };

    for entity in grouped_on {
        add(entity, TargetReason::GroupedOn);
    }
    for entity in case_entities {
        if threat_intel_values.contains(&entity_key(entity)) {
            add(entity, TargetReason::ThreatIntel);
        }
    }

    let ordered: Vec<Target> = order
        .into_iter()
        .filter_map(|key| candidates.remove(&key))
        .collect();
    let protected = protect(ordered, protected_rules);

    let mut proposed = 0usize;
    protected
        .into_iter()
        .filter(|target| {
            if target.state != TargetState::Proposed {
                return true;
            }
            proposed += 1;
            proposed <= CONTAINMENT_ENTITY_LIMIT
        })
        .collect()
}

/// Keeps only public addresses that were not only claimed by the case's requests
/// (`SecurityPlaybookTargets.keepBlockableAddresses`).
pub fn keep_blockable_addresses(
    targets: Vec<Target>,
    claimed_only: &HashSet<String>,
) -> Vec<Target> {
    targets
        .into_iter()
        .filter(|target| {
            canonical_address(&target.value).is_some_and(|address| {
                get_security_address_scope(&address) == Some(SecurityAddressScope::Public)
                    && !claimed_only.contains(&address)
            })
        })
        .collect()
}

/// Marks the project's own/protected addresses among proposed targets as `Protected`, with the
/// blocklist's description (`SecurityPlaybookTargets.protectOwnAddresses`). Unread sources stay
/// `Proposed` so the blocklist itself refuses them when acting.
pub async fn protect_own_addresses(
    deps: &ExecutorDeps,
    project_id: Uuid,
    targets: Vec<Target>,
) -> Vec<Target> {
    let protected = worker_protected_addresses(deps);
    let mut marked = Vec::with_capacity(targets.len());

    for mut target in targets {
        let parsed = parse_address_block(&target.value);
        let Some(block) = parsed.filter(|_| target.state == TargetState::Proposed) else {
            marked.push(target);
            continue;
        };
        let check = protected.find_protection(project_id, &block).await;
        if let Some(protection) = check.protection {
            target.state = TargetState::Protected;
            target.detail = Some(describe_protection(&block.text, &protection));
        }
        marked.push(target);
    }

    marked
}

/// Selects the targets a containment step of `entity_type` has on `case`
/// (`SecurityPlaybookTargets.selectTargets`).
///
/// # Errors
///
/// When detections, threat intel, protected rules, or (for IP addresses) case matches cannot be
/// read.
pub async fn select_targets(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case: &CaseRow,
    entity_type: &str,
) -> Result<Vec<Target>, String> {
    let targets = select_targets_by_rule(deps, project_id, case, entity_type).await?;
    if entity_type != ENTITY_IP_ADDRESS {
        return Ok(targets);
    }

    let matches = build_case_matches_for_root(
        &deps.pool,
        deps.clickhouse.as_ref(),
        project_id,
        case.id,
        Utc::now(),
    )
    .await?;
    let claimed_only = get_case_claimed_only_addresses(matches.as_ref());
    let blockable = keep_blockable_addresses(targets, &claimed_only);
    Ok(protect_own_addresses(deps, project_id, blockable).await)
}

async fn select_targets_by_rule(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case: &CaseRow,
    entity_type: &str,
) -> Result<Vec<Target>, String> {
    let case_entities = merge_security_entities(&[&case.entities]);

    let det_rows = sqlx::query(
        r#"SELECT "groupValue", "entities"
           FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(case.id)
    .bind(GROUPED_DETECTIONS_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("Case detections could not be read: {error}"))?;

    let detections: Vec<GroupedDetection> = det_rows
        .iter()
        .map(|row| {
            let group_value: Option<String> = row.try_get("groupValue").ok().flatten();
            let entities_val: Option<Value> = row.try_get("entities").ok().flatten();
            GroupedDetection {
                group_value,
                entities: read_security_entities(entities_val.as_ref()),
            }
        })
        .collect();

    let of_kind_keys: Vec<String> = case_entities
        .iter()
        .filter(|entity| entity.entity_type == entity_type)
        .map(entity_key)
        .collect();

    let threat_intel_values: HashSet<String> = if of_kind_keys.is_empty() {
        HashSet::new()
    } else if let Some(ch) = deps.clickhouse.as_ref() {
        find_active_indicators_by_values(ch, &project_id.to_string(), &of_kind_keys, Utc::now())
            .await?
            .into_iter()
            .map(|indicator| indicator.matched_value().trim().to_lowercase())
            .collect()
    } else {
        HashSet::new()
    };

    let rules = protected_rules(&deps.service, &project_id.to_string(), entity_type)
        .await
        .map_err(|error| format!("Protected entities could not be read: {error}"))?;

    let grouped_on = get_grouped_on_entities(Some(&case.grouping_key), &detections, &case_entities);

    Ok(choose_targets(
        entity_type,
        &grouped_on,
        &case_entities,
        &threat_intel_values,
        &rules,
    ))
}

/// Marks proposed IP address targets whose events arrived through a proxy the project does not
/// vouch for (`SecurityPlaybookTargets.markUnvouchedAddresses`, #11389).
///
/// If the case's requests cannot be read, marks every proposed IP address with `""` (fail toward
/// a person). Clears `unvouched_proxy` if its proxy is vouched for now.
pub async fn mark_unvouched_addresses(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case_id: Uuid,
    targets: Vec<Target>,
) -> Vec<Target> {
    let is_proposed_address = |target: &Target| {
        target.entity_type == ENTITY_IP_ADDRESS && target.state == TargetState::Proposed
    };
    if !targets.iter().any(is_proposed_address) {
        return targets;
    }

    let unvouched = match build_case_matches_for_root(
        &deps.pool,
        deps.clickhouse.as_ref(),
        project_id,
        case_id,
        Utc::now(),
    )
    .await
    {
        Ok(Some(matches)) => {
            let (sources, _complete) =
                read_trusted_proxy_sources(&deps.pool, &default_ssrf_policy(deps), project_id)
                    .await;
            let proxies = sources.proxies();
            Some(get_case_unvouched_addresses(Some(&matches), Some(&proxies)))
        }
        Ok(None) => None,
        Err(error) => {
            tracing::warn!(
                %case_id,
                %error,
                "SecurityPlaybookTargets: could not read the requests of case to tell how its addresses were known; a block of them waits for a person"
            );
            None
        }
    };

    targets
        .into_iter()
        .map(|mut target| {
            if !is_proposed_address(&target) {
                return target;
            }
            let Some(ref map) = unvouched else {
                target.unvouched_proxy = Some(String::new());
                return target;
            };
            let forwarding = canonical_address(&target.value).and_then(|addr| map.get(&addr));
            match forwarding {
                Some(fwd) => {
                    target.unvouched_proxy = Some(fwd.hop.clone());
                }
                None => {
                    target.unvouched_proxy = None;
                }
            }
            target
        })
        .collect()
}

/// What a step result says of a target, after its value (`describeTarget`).
pub fn describe_target(target: &Target) -> String {
    match target.state {
        TargetState::Protected => {
            if let Some(detail) = target.detail.as_deref().filter(|d| !d.is_empty()) {
                let trimmed = detail.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
                return format!("protected: {trimmed}");
            }
            if let Some(by) = target
                .protected_by
                .as_deref()
                .filter(|by| !by.is_empty() && !by.eq_ignore_ascii_case(&target.value))
            {
                return format!("protected (matches {by})");
            }
            "protected".to_string()
        }
        TargetState::LeftOut => "left out by the approver".to_string(),
        TargetState::Proposed => {
            if let Some(proxy) = target.unvouched_proxy.as_deref() {
                return if proxy.is_empty() {
                    "came through proxies OneUptime can't name: the client may have written it"
                        .to_string()
                } else {
                    format!(
                        "came through {proxy}, a private address you haven't listed as a proxy: the client may have written it"
                    )
                };
            }
            if target.reason == TargetReason::ThreatIntel {
                "known to threat intel".to_string()
            } else {
                "what the case is grouped on".to_string()
            }
        }
        _ => target
            .detail
            .clone()
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| target.state.as_str().to_lowercase()),
    }
}

fn noun_for(entity_type: &str) -> (&'static str, &'static str, &'static str) {
    match entity_type {
        ENTITY_USER => ("user", "users", "a user"),
        ENTITY_CONTAINER => ("container", "containers", "a container"),
        ENTITY_IP_ADDRESS => ("address", "addresses", "an address"),
        _ => ("host", "hosts", "a host"),
    }
}

/// What a containment step with nothing left to act on says
/// (`SecurityPlaybookContainment.describeNothingToActOn`).
pub fn describe_nothing_to_act_on(entity_type: &str, targets: &[Target]) -> MarkdownText {
    let (one, many, a_one) = noun_for(entity_type);
    let kept: Vec<&Target> = targets
        .iter()
        .filter(|target| matches!(target.state, TargetState::Protected | TargetState::LeftOut))
        .collect();

    if kept.is_empty() {
        return if entity_type == ENTITY_IP_ADDRESS {
            said(
                &["No address to act on: no detection of the case is grouped on a public address it did not only claim, and threat intel knows none of its addresses."],
                &[],
            )
        } else {
            said(
                &[
                    "No ",
                    " to act on: no detection of the case is grouped on ",
                    ", and threat intel knows none of its ",
                    ".",
                ],
                &[one, a_one, many],
            )
        };
    }

    let items: Vec<MarkdownText> = kept
        .iter()
        .map(|target| {
            let code = FeedMarkdown::code(&target.value);
            let described = describe_target(target);
            FeedMarkdown::template(
                &["", " is ", ""],
                &[MarkdownArg::Markdown(&code), MarkdownArg::Text(&described)],
            )
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, ", ");
    FeedMarkdown::template(
        &["No ", " to act on: ", "."],
        &[MarkdownArg::Text(one), MarkdownArg::Markdown(&joined)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_targets_puts_grouped_on_before_threat_intel_and_applies_protection_and_limit() {
        let grouped = vec![
            SecurityEntity::new(ENTITY_IP_ADDRESS, "35.205.11.131"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.5"),
        ];
        let case_entities = vec![
            SecurityEntity::new(ENTITY_IP_ADDRESS, "35.205.11.131"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.9"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.77"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "[REDACTED]"),
        ];
        let threat_intel: HashSet<String> = ["203.0.113.9".to_string()].into_iter().collect();
        let rules = vec![ProtectedEntityRule {
            entity_type: ENTITY_IP_ADDRESS.to_string(),
            value: "198.51.100.0/24".to_string(),
        }];

        let targets = choose_targets(
            ENTITY_IP_ADDRESS,
            &grouped,
            &case_entities,
            &threat_intel,
            &rules,
        );
        assert_eq!(targets.len(), 3);
        assert_eq!(targets[0].value, "35.205.11.131");
        assert_eq!(targets[0].reason, TargetReason::GroupedOn);
        assert_eq!(targets[0].state, TargetState::Proposed);

        assert_eq!(targets[1].value, "198.51.100.5");
        assert_eq!(targets[1].state, TargetState::Protected);
        assert_eq!(targets[1].protected_by.as_deref(), Some("198.51.100.0/24"));

        assert_eq!(targets[2].value, "203.0.113.9");
        assert_eq!(targets[2].reason, TargetReason::ThreatIntel);
        assert_eq!(targets[2].state, TargetState::Proposed);
    }

    #[test]
    fn keep_blockable_addresses_drops_private_and_claimed_only() {
        let mk = |value: &str| Target {
            entity_type: ENTITY_IP_ADDRESS.to_string(),
            value: value.to_string(),
            reason: TargetReason::GroupedOn,
            state: TargetState::Proposed,
            detail: None,
            protected_by: None,
            undone_by_user_id: None,
            undone_at: None,
            unvouched_proxy: None,
        };
        let claimed: HashSet<String> = ["198.51.100.23".to_string()].into_iter().collect();
        let kept = keep_blockable_addresses(
            vec![mk("35.205.11.131"), mk("10.0.4.12"), mk("198.51.100.23")],
            &claimed,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].value, "35.205.11.131");
    }

    #[test]
    fn describe_nothing_to_act_on_matches_nodes_wording() {
        assert_eq!(
            describe_nothing_to_act_on(ENTITY_IP_ADDRESS, &[]).as_str(),
            "No address to act on: no detection of the case is grouped on a public address it did not only claim, and threat intel knows none of its addresses."
        );
        let protected = Target {
            entity_type: ENTITY_IP_ADDRESS.to_string(),
            value: "35.205.11.131".to_string(),
            reason: TargetReason::GroupedOn,
            state: TargetState::Protected,
            detail: Some("35.205.11.131 is on your protected list.".to_string()),
            protected_by: Some("35.205.11.131".to_string()),
            undone_by_user_id: None,
            undone_at: None,
            unvouched_proxy: None,
        };
        assert_eq!(
            describe_nothing_to_act_on(ENTITY_IP_ADDRESS, &[protected]).as_str(),
            "No address to act on: `35.205.11.131` is protected: 35.205.11.131 is on your protected list."
        );
        assert!(describe_nothing_to_act_on(ENTITY_USER, &[])
            .as_str()
            .contains("No user to act on"));
        assert!(describe_nothing_to_act_on(ENTITY_CONTAINER, &[])
            .as_str()
            .contains("No container to act on"));
        assert!(describe_nothing_to_act_on("Host", &[])
            .as_str()
            .contains("No host to act on"));

        let base = |state: TargetState| Target {
            entity_type: ENTITY_IP_ADDRESS.to_string(),
            value: "35.205.11.131".to_string(),
            reason: TargetReason::GroupedOn,
            state,
            detail: None,
            protected_by: None,
            undone_by_user_id: None,
            undone_at: None,
            unvouched_proxy: None,
        };
        let mut p_by = base(TargetState::Protected);
        p_by.protected_by = Some("35.205.11.0/24".to_string());
        assert_eq!(describe_target(&p_by), "protected (matches 35.205.11.0/24)");
        assert_eq!(describe_target(&base(TargetState::Protected)), "protected");
        assert_eq!(
            describe_target(&base(TargetState::LeftOut)),
            "left out by the approver"
        );
        let mut u_empty = base(TargetState::Proposed);
        u_empty.unvouched_proxy = Some(String::new());
        assert!(describe_target(&u_empty).contains("can't name"));
        let mut u_named = base(TargetState::Proposed);
        u_named.unvouched_proxy = Some("10.0.0.5".to_string());
        assert!(describe_target(&u_named).contains("10.0.0.5"));
        let mut ti = base(TargetState::Proposed);
        ti.reason = TargetReason::ThreatIntel;
        assert_eq!(describe_target(&ti), "known to threat intel");
        assert_eq!(
            describe_target(&base(TargetState::Proposed)),
            "what the case is grouped on"
        );
        assert_eq!(describe_target(&base(TargetState::Done)), "done");
    }
}
