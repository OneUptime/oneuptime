//! The owner rules that keep stores owned: which facts several stores' owners rest on (Node's
//! `Utils/DataSecurity/DataStoreOwnerRuleGroups.ts` at `9d77202ce4e`).
//!
//! OneUptime AI proposes each store's owners from its own evidence. Where
//! [`MIN_STORES_FOR_RULE`] or more of those proposals name the same owners and rest on the same
//! fact, that fact is a rule: the next store like them is owned the day it is found.
//!
//! - A cloud tag is a fact a store's owners rest on only where the evidence the proposal rests on
//!   is that tag: "team=payments" names Payments. A tag the stores merely share is never one.
//! - A name's start ("payments-") is one where the stores share it and their owners.
//! - A fact two proposals give different owners for is contested, and no rule is made of it.
//! - A tag is preferred to a name's start, and the facts that cover more stores first; a fact
//!   whose stores another rule of the same owners already covers is left out.
//!
//! Pure.

use super::proposal::{owners_key, NamedOwner, OwnerRef, RuleFact, MIN_STORES_FOR_RULE};
use ou_database_agent::js::locale_compare;
use std::collections::{HashMap, HashSet};

/// The most rules one project is proposed at once (`MAX_DATA_STORE_OWNER_RULE_GROUPS`).
pub const MAX_RULE_GROUPS: usize = 20;

/// A store's proposed owners, as the rules read them (`DataStoreOwnerRuleGroupStore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupStore {
    /// The store.
    pub data_store_id: String,
    /// Its name.
    pub data_store_name: String,
    /// The owners proposed for it, each with its name.
    pub owners: Vec<NamedOwner>,
    /// What a rule could say of it.
    pub facts: Vec<RuleFact>,
    /// The facts of its cloud tags its owners rest on, by [`RuleFact::key`].
    pub rests_on_tag_fact_keys: Vec<String>,
}

/// A fact several stores' owners rest on (`DataStoreOwnerRuleGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleGroup {
    /// The fact.
    pub fact: RuleFact,
    /// The owners its stores' proposals name.
    pub owners: Vec<NamedOwner>,
    /// The stores, by name.
    pub data_store_ids: Vec<String>,
    /// Their names, in the same order.
    pub data_store_names: Vec<String>,
}

struct Bucket<'a> {
    fact: RuleFact,
    owners: Vec<NamedOwner>,
    stores: Vec<&'a GroupStore>,
}

fn key_of(owners: &[NamedOwner]) -> String {
    let refs: Vec<&OwnerRef> = owners.iter().map(|owner| &owner.owner).collect();
    owners_key(refs)
}

/// `getDataStoreOwnerRuleGroups`.
pub fn rule_groups(stores: &[GroupStore]) -> Vec<RuleGroup> {
    // Fact, then the owners its stores' proposals name - each in the order first seen.
    let mut by_fact: Vec<(String, Vec<(String, Bucket<'_>)>)> = Vec::new();
    for store in stores {
        if store.owners.is_empty() {
            continue;
        }
        let owners_key = key_of(&store.owners);
        let mut seen: HashSet<String> = HashSet::new();
        for fact in &store.facts {
            let fact_key = fact.key();
            if seen.contains(&fact_key)
                || (matches!(fact, RuleFact::CloudTag { .. })
                    && !store.rests_on_tag_fact_keys.contains(&fact_key))
            {
                continue;
            }
            seen.insert(fact_key.clone());
            let of_fact = match by_fact.iter_mut().position(|(key, _)| *key == fact_key) {
                Some(at) => &mut by_fact[at].1,
                None => {
                    by_fact.push((fact_key, Vec::new()));
                    let last = by_fact.len() - 1;
                    &mut by_fact[last].1
                }
            };
            match of_fact.iter_mut().find(|(key, _)| *key == owners_key) {
                Some((_, bucket)) => bucket.stores.push(store),
                None => of_fact.push((
                    owners_key.clone(),
                    Bucket {
                        fact: fact.clone(),
                        owners: store.owners.clone(),
                        stores: vec![store],
                    },
                )),
            }
        }
    }

    let mut candidates: Vec<Bucket<'_>> = by_fact
        .into_iter()
        // Contested: two sets of owners for one fact.
        .filter(|(_, of_fact)| of_fact.len() == 1)
        .filter_map(|(_, of_fact)| of_fact.into_iter().next().map(|(_, bucket)| bucket))
        .filter(|bucket| bucket.stores.len() >= MIN_STORES_FOR_RULE)
        .collect();
    let is_tag = |fact: &RuleFact| usize::from(!matches!(fact, RuleFact::CloudTag { .. }));
    // A stable sort, as JavaScript's.
    candidates.sort_by(|left, right| {
        is_tag(&left.fact)
            .cmp(&is_tag(&right.fact))
            .then(right.stores.len().cmp(&left.stores.len()))
            .then_with(|| locale_compare(&left.fact.key(), &right.fact.key()))
    });

    let mut groups: Vec<RuleGroup> = Vec::new();
    let mut covered_by_owners: HashMap<String, HashSet<String>> = HashMap::new();
    for bucket in candidates {
        if groups.len() >= MAX_RULE_GROUPS {
            break;
        }
        let covered = covered_by_owners.entry(key_of(&bucket.owners)).or_default();
        if bucket
            .stores
            .iter()
            .all(|store| covered.contains(&store.data_store_id))
        {
            continue;
        }
        for store in &bucket.stores {
            covered.insert(store.data_store_id.clone());
        }
        let mut sorted = bucket.stores.clone();
        sorted.sort_by(|left, right| locale_compare(&left.data_store_name, &right.data_store_name));
        groups.push(RuleGroup {
            fact: bucket.fact,
            owners: bucket.owners,
            data_store_ids: sorted
                .iter()
                .map(|store| store.data_store_id.clone())
                .collect(),
            data_store_names: sorted
                .iter()
                .map(|store| store.data_store_name.clone())
                .collect(),
        });
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(id: &str, name: &str) -> NamedOwner {
        NamedOwner {
            owner: OwnerRef::team(id),
            name: name.to_string(),
        }
    }

    fn tag(key: &str, value: &str) -> RuleFact {
        RuleFact::CloudTag {
            key: key.to_string(),
            value: value.to_string(),
        }
    }

    fn store(
        id: &str,
        owners: Vec<NamedOwner>,
        facts: Vec<RuleFact>,
        rests_on_tags: bool,
    ) -> GroupStore {
        let rests_on_tag_fact_keys = if rests_on_tags {
            facts
                .iter()
                .filter(|fact| matches!(fact, RuleFact::CloudTag { .. }))
                .map(RuleFact::key)
                .collect()
        } else {
            Vec::new()
        };
        GroupStore {
            data_store_id: id.to_string(),
            data_store_name: format!("payments-{id}"),
            owners,
            facts,
            rests_on_tag_fact_keys,
        }
    }

    #[test]
    fn three_stores_resting_on_one_uncontested_fact_make_a_rule_a_tag_first() {
        let payments = || vec![team("t1", "Payments")];
        let prefix = || RuleFact::NamePrefix {
            prefix: "payments-".to_string(),
        };
        let stores = vec![
            store(
                "c",
                payments(),
                vec![tag("team", "payments"), prefix()],
                true,
            ),
            store(
                "a",
                payments(),
                vec![tag("team", "payments"), prefix()],
                true,
            ),
            store(
                "b",
                payments(),
                vec![tag("team", "payments"), prefix()],
                true,
            ),
            // Shares the prefix and its owners, but its tag is not what they rest on.
            store("d", payments(), vec![tag("env", "prod"), prefix()], false),
        ];
        let groups = rule_groups(&stores);
        assert_eq!(groups.len(), 2, "{groups:?}");
        assert_eq!(groups[0].fact, tag("team", "payments"));
        assert_eq!(groups[0].data_store_ids, vec!["a", "b", "c"]);
        // The prefix covers a store the tag does not: its own rule.
        assert_eq!(groups[1].fact, prefix());
        assert_eq!(groups[1].data_store_ids, vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn a_contested_fact_or_too_few_stores_make_no_rule() {
        let stores = vec![
            store(
                "a",
                vec![team("t1", "Payments")],
                vec![tag("team", "pay")],
                true,
            ),
            store(
                "b",
                vec![team("t1", "Payments")],
                vec![tag("team", "pay")],
                true,
            ),
            store(
                "c",
                vec![team("t2", "Platform")],
                vec![tag("team", "pay")],
                true,
            ),
            store(
                "d",
                vec![team("t2", "Platform")],
                vec![tag("team", "ops")],
                true,
            ),
        ];
        assert!(rule_groups(&stores).is_empty());
    }
}
