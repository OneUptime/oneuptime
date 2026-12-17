//! What a step that contains acts on (`SecurityPlaybookTargets.ts`): the users, hosts, containers
//! or addresses the case's detections are grouped on, and those of the case a threat intel feed
//! knows - never everything a case names. What the project protects is left alone, as is an
//! address that is not a public one or that the case's requests only claimed.

use super::actions::CaseRow;
use super::engine::Run;
use super::result::{Target, TargetReason, TargetState};
use crate::case_matches::{CaseMatches, Reader};
use chrono::Utc;
use ou_db_pg::InteractionProps;
use ou_domain_platform::security_protected_entities::{
    find_protecting_rule, protected_rules, ProtectedEntityRule,
};
use ou_domain_platform::security_signals::entities::{
    entity_as_actionable, infer_security_entity_type, merge_security_entities,
    read_security_entities, SecurityEntity, ENTITY_CONTAINER, ENTITY_IP_ADDRESS, ENTITY_OTHER,
    ENTITY_USER,
};
use ou_domain_platform::security_trusted_proxies::trusted_proxies_of;
use ou_domain_platform::threat_intel_indicators::find_active_indicators;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

/// The most a step acts on (`CONTAINMENT_ENTITY_LIMIT`).
const CONTAINMENT_ENTITY_LIMIT: usize = 10;
const GROUPED_DETECTIONS_LIMIT: i64 = 100;

/// How an entity is compared with another (`securityEntityKey`).
fn key_of(value: &str) -> String {
    value.trim().to_lowercase()
}

/// What a detection says it was grouped on.
#[derive(Debug, Clone, Default)]
struct Grouped {
    value: String,
    entities: Vec<SecurityEntity>,
}

/// What the case's detections are grouped on, each by its kind (`getGroupedOnEntities`).
fn grouped_on(
    grouping_key: &str,
    detections: Vec<Grouped>,
    of_case: &[SecurityEntity],
) -> Vec<SecurityEntity> {
    let of_key = grouping_key
        .trim()
        .strip_prefix("entity:")
        .filter(|value| !value.starts_with("sha256:"))
        .map(|value| Grouped {
            value: value.to_string(),
            entities: Vec::new(),
        });
    let entities: Vec<SecurityEntity> = of_key
        .into_iter()
        .chain(detections)
        .filter(|grouped| !grouped.value.trim().is_empty())
        .map(|grouped| {
            let wanted = key_of(&grouped.value);
            let typed = grouped
                .entities
                .iter()
                .chain(of_case)
                .find(|entity| key_of(&entity.value) == wanted && entity.entity_type != ENTITY_OTHER);
            match typed {
                Some(entity) => SecurityEntity::new(&entity.entity_type, entity.value.trim()),
                None => SecurityEntity::new(
                    infer_security_entity_type(&grouped.value),
                    grouped.value.trim(),
                ),
            }
        })
        .collect();
    merge_security_entities(&[&entities])
}

/// Whether a step may act on `target` as the kind it is (`canActOnSecurityEntity`): never on
/// what a scrub rule hid, nor on OneUptime's own writers.
fn can_act_on(target: &Target) -> bool {
    entity_as_actionable(&SecurityEntity::new(&target.entity_type, &target.value))
        .is_some_and(|entity| entity.entity_type == target.entity_type)
}

/// The targets of the kind `entity_type`, what the project protects marked, and no more than a
/// step acts on (`chooseTargets`).
fn choose(
    entity_type: &str,
    grouped_on: &[SecurityEntity],
    of_case: &[SecurityEntity],
    known_bad: &BTreeSet<String>,
    rules: &[ProtectedEntityRule],
) -> Vec<Target> {
    let mut targets: Vec<Target> = Vec::new();
    let known = of_case
        .iter()
        .filter(|entity| known_bad.contains(&key_of(&entity.value)))
        .map(|entity| (entity, TargetReason::ThreatIntel));
    let candidates = grouped_on
        .iter()
        .map(|entity| (entity, TargetReason::GroupedOn))
        .chain(known);
    for (entity, reason) in candidates {
        let key = key_of(&entity.value);
        let is_new = !key.is_empty() && !targets.iter().any(|target| key_of(&target.value) == key);
        let target = Target::proposed(&entity.entity_type, &entity.value, reason);
        if is_new && entity.entity_type == entity_type && can_act_on(&target) {
            targets.push(target);
        }
    }
    let mut proposed = 0;
    let mut targets = protect(targets, rules);
    targets.retain(|target| {
        proposed += usize::from(target.is_proposed());
        !target.is_proposed() || proposed <= CONTAINMENT_ENTITY_LIMIT
    });
    targets
}

/// The targets with those the project protects marked so, and what cannot be acted on left out
/// (`protect`).
pub fn protect(targets: Vec<Target>, rules: &[ProtectedEntityRule]) -> Vec<Target> {
    targets
        .into_iter()
        .filter(|target| !target.is_proposed() || can_act_on(target))
        .map(|target| {
            if !target.is_proposed() {
                return target;
            }
            match find_protecting_rule(rules, &target.entity_type, &target.value) {
                Some(rule) => Target {
                    state: TargetState::Protected,
                    protected_by: Some(rule.value.clone()),
                    ..target
                },
                None => target,
            }
        })
        .collect()
}

/// The addresses that can be blocked: public ones the case's requests did not only claim
/// (`keepBlockableAddresses`).
fn keep_blockable(targets: Vec<Target>, claimed_only: &BTreeSet<String>) -> Vec<Target> {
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

async fn case_matches(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<Option<CaseMatches>, String> {
    Reader {
        pool: &deps.pool,
        service: &deps.service,
        clickhouse: deps.clickhouse.as_ref(),
        project_id,
        props: &InteractionProps::root(),
    }
    .matches(case_id, Utc::now())
    .await
    .map_err(|error| format!("What the case's detections matched could not be read: {error}"))
}

/// What a step acts on of the kind `entity_type`, chosen from the case as it is now
/// (`selectTargets`).
///
/// # Errors
///
/// When the case's detections, threat intel or the project's protected list cannot be read: a
/// step never guesses what it may act on.
pub async fn select(
    deps: &ExecutorDeps,
    case: &CaseRow,
    entity_type: &str,
) -> Result<Vec<Target>, String> {
    let of_case = merge_security_entities(&[&case.entities]);
    let rows: Vec<(Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "groupValue", "entities" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $3"#,
    )
    .bind(case.project_id)
    .bind(case.id)
    .bind(GROUPED_DETECTIONS_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The case's detections could not be read: {error}"))?;
    let detections = rows
        .into_iter()
        .map(|(value, entities)| Grouped {
            value: value.unwrap_or_default(),
            entities: read_security_entities(entities.as_ref()),
        })
        .collect();
    let values: Vec<String> = of_case
        .iter()
        .filter(|entity| entity.entity_type == entity_type)
        .map(|entity| key_of(&entity.value))
        .collect();
    let known_bad: BTreeSet<String> = match &deps.clickhouse {
        Some(clickhouse) => {
            find_active_indicators(clickhouse, case.project_id, &values, Utc::now())
                .await?
                .iter()
                .map(|indicator| key_of(indicator.matched()))
                .collect()
        }
        None => BTreeSet::new(),
    };
    let rules = protected_rules(&deps.service, &case.project_id.to_string(), entity_type)
        .await
        .map_err(|error| format!("The project's protected list could not be read: {error}"))?;
    let grouped = grouped_on(&case.grouping_key, detections, &of_case);
    let targets = choose(entity_type, &grouped, &of_case, &known_bad, &rules);
    if entity_type != ENTITY_IP_ADDRESS || targets.is_empty() {
        return Ok(targets);
    }
    let matches = case_matches(deps, case.project_id, case.id).await?;
    let claimed_only = matches.map(|matches| matches.claimed_only());
    Ok(keep_blockable(targets, &claimed_only.unwrap_or_default()))
}

/// The targets with each address that came through a proxy nothing vouches for marked with that
/// proxy (`markUnvouchedAddresses`). When the case's requests cannot be read, every address is:
/// a block of them waits for a person.
pub async fn mark_unvouched(deps: &ExecutorDeps, run: &Run, targets: Vec<Target>) -> Vec<Target> {
    let is_address =
        |target: &Target| target.is_proposed() && target.entity_type == ENTITY_IP_ADDRESS;
    if !targets.iter().any(is_address) {
        return targets;
    }
    let unvouched = match case_matches(deps, run.project_id, run.case_id).await {
        Ok(Some(matches)) => {
            let proxies = trusted_proxies_of(deps, run.project_id).await;
            Some(matches.unvouched(&proxies))
        }
        Ok(None) => None,
        Err(error) => {
            tracing::warn!("SecurityPlaybookTargets: could not read the requests of case {} to tell how its addresses were known; a block of them waits for a person. {error}", run.case_id);
            None
        }
    };
    targets
        .into_iter()
        .map(|target| {
            if !is_address(&target) {
                return target;
            }
            let unvouched_proxy = match &unvouched {
                None => Some(String::new()),
                Some(unvouched) => canonical_address(&target.value)
                    .and_then(|address| unvouched.get(&address).cloned()),
            };
            Target {
                unvouched_proxy,
                ..target
            }
        })
        .collect()
}

/// What a kind of target is called: one, many, and one with its article (`nounFor`).
fn noun(entity_type: &str) -> (&'static str, &'static str, &'static str) {
    match entity_type {
        ENTITY_USER => ("user", "users", "a user"),
        ENTITY_CONTAINER => ("container", "containers", "a container"),
        ENTITY_IP_ADDRESS => ("address", "addresses", "an address"),
        _ => ("host", "hosts", "a host"),
    }
}

/// What became of a target, in words (`describeTarget`).
pub fn describe(target: &Target) -> String {
    match target.state {
        TargetState::Protected => {
            if let Some(detail) = target.detail.as_deref().filter(|detail| !detail.is_empty()) {
                let detail = detail.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
                return format!("protected: {detail}");
            }
            match &target.protected_by {
                Some(by) if !by.is_empty() && key_of(by) != key_of(&target.value) => {
                    format!("protected (matches {by})")
                }
                _ => "protected".to_string(),
            }
        }
        TargetState::LeftOut => "left out by the approver".to_string(),
        TargetState::Proposed => match target.unvouched_proxy.as_deref() {
            Some("") => "came through proxies OneUptime can't name: the client may have written it"
                .to_string(),
            Some(proxy) => format!("came through {proxy}, a private address you haven't listed as a proxy: the client may have written it"),
            None if target.reason == TargetReason::ThreatIntel => {
                "known to threat intel".to_string()
            }
            None => "what the case is grouped on".to_string(),
        },
        state => target
            .detail
            .clone()
            .filter(|detail| !detail.is_empty())
            .unwrap_or_else(|| state.as_str().to_lowercase()),
    }
}

/// Each target and what became of it, as a list.
pub fn details(targets: &[Target]) -> MarkdownText {
    let lines: Vec<MarkdownText> = targets
        .iter()
        .map(|target| {
            let (value, said) = (FeedMarkdown::code(&target.value), describe(target));
            FeedMarkdown::builder()
                .markdown(&value)
                .lit(": ")
                .text(&said)
                .build()
        })
        .collect();
    let items: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::bullet_list(&items, None)
}

/// Why a step has nothing to act on (`describeNothingToActOn`).
pub fn nothing_to_act_on(entity_type: &str, targets: &[Target]) -> MarkdownText {
    let (one, many, a_one) = noun(entity_type);
    let kept: Vec<MarkdownText> = targets
        .iter()
        .filter(|target| matches!(target.state, TargetState::Protected | TargetState::LeftOut))
        .map(|target| {
            let (value, said) = (FeedMarkdown::code(&target.value), describe(target));
            FeedMarkdown::builder()
                .markdown(&value)
                .lit(" is ")
                .text(&said)
                .build()
        })
        .collect();
    if kept.is_empty() {
        let why = if entity_type == ENTITY_IP_ADDRESS {
            "No address to act on: no detection of the case is grouped on a public address it did not only claim, and threat intel knows none of its addresses.".to_string()
        } else {
            format!("No {one} to act on: no detection of the case is grouped on {a_one}, and threat intel knows none of its {many}.")
        };
        return FeedMarkdown::builder().text(&why).build();
    }
    let items: Vec<MarkdownArg<'_>> = kept.iter().map(MarkdownArg::Markdown).collect();
    let kept = FeedMarkdown::join(&items, ", ");
    let start = format!("No {one} to act on: ");
    FeedMarkdown::builder()
        .text(&start)
        .markdown(&kept)
        .lit(".")
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(entity_type: &str, value: &str) -> ProtectedEntityRule {
        ProtectedEntityRule {
            entity_type: entity_type.to_string(),
            value: value.to_string(),
        }
    }

    #[test]
    fn a_step_acts_on_what_the_case_is_grouped_on_or_threat_intel_knows() {
        let of_case = [
            SecurityEntity::new("IP Address", "203.0.113.9"),
            SecurityEntity::new("IP Address", "198.51.100.7"),
            SecurityEntity::new("IP Address", "192.0.2.1"),
            SecurityEntity::new("User", "ana"),
        ];
        let grouped = grouped_on(
            "entity:203.0.113.9",
            vec![Grouped {
                value: "Ana".to_string(),
                entities: Vec::new(),
            }],
            &of_case,
        );
        let values: Vec<(&str, &str)> = grouped
            .iter()
            .map(|entity| (entity.entity_type.as_str(), entity.value.as_str()))
            .collect();
        assert_eq!(values, [("IP Address", "203.0.113.9"), ("User", "ana")]);
        let known_bad = BTreeSet::from(["198.51.100.7".to_string()]);
        let rules = [rule("IP Address", "198.51.100.0/24")];
        let targets = choose("IP Address", &grouped, &of_case, &known_bad, &rules);
        let chosen: Vec<(&str, TargetReason, TargetState)> = targets
            .iter()
            .map(|target| (target.value.as_str(), target.reason, target.state))
            .collect();
        assert_eq!(
            chosen,
            [
                ("203.0.113.9", TargetReason::GroupedOn, TargetState::Proposed),
                ("198.51.100.7", TargetReason::ThreatIntel, TargetState::Protected),
            ]
        );
        assert_eq!(describe(&targets[1]), "protected (matches 198.51.100.0/24)");
        // A key that is a hash names nobody.
        assert!(grouped_on("entity:sha256:ab", Vec::new(), &of_case).is_empty());
    }

    #[test]
    fn an_address_a_request_only_claimed_or_a_private_one_is_never_blocked() {
        let target = |value| Target::proposed("IP Address", value, TargetReason::GroupedOn);
        let claimed = BTreeSet::from(["203.0.113.9".to_string()]);
        let kept = keep_blockable(
            vec![target("203.0.113.9"), target("10.0.0.1"), target("198.51.100.7")],
            &claimed,
        );
        assert_eq!(kept, [target("198.51.100.7")]);
    }

    #[test]
    fn nothing_to_act_on_says_why() {
        assert_eq!(
            nothing_to_act_on("User", &[]).as_str(),
            "No user to act on: no detection of the case is grouped on a user, and threat intel knows none of its users."
        );
        let left_out = Target {
            state: TargetState::LeftOut,
            ..Target::proposed("Host", "web-01", TargetReason::GroupedOn)
        };
        assert_eq!(
            nothing_to_act_on("Host", &[left_out]).as_str(),
            "No host to act on: `web-01` is left out by the approver."
        );
    }
}
