//! Which of a view's groups takes a cost, worked out here rather than in ClickHouse
//! (`Types/Cloud/CloudCostRules`' matcher): for what the costs table does not hold - a custom
//! line item on an account, a namespace of a Kubernetes cluster - and for the editor's
//! warning of a group an earlier one leaves nothing.
//!
//! [`crate::cloud_cost::rules`] compiles the same rules for the costs in the table.

use crate::cloud_cost::rules::{Condition, Field, Operator, Rule};
use std::collections::{BTreeMap, BTreeSet};

/// What a cost carries that a rule can read (`CloudCostFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CostFacts {
    /// The account's ID in OneUptime.
    pub cloud_account_id: String,
    /// aws, azure or gcp.
    pub provider: String,
    /// The service billed.
    pub service: String,
    /// The Region.
    pub region: String,
    /// The resource billed.
    pub resource_id: String,
    /// Its tags - or a namespace's labels.
    pub tags: BTreeMap<String, String>,
    /// The teams that own the resource: the cost is split evenly between them.
    pub owner_team_ids: Vec<String>,
    /// The labels of the resource and of its account.
    pub label_ids: Vec<String>,
    /// The App Platforms environments it is of.
    pub environment_ids: Vec<String>,
    /// The apps it is of.
    pub app_ids: Vec<String>,
    /// The Kubernetes cluster a part of it is for.
    pub kubernetes_cluster_id: String,
    /// The namespace of that cluster.
    pub kubernetes_namespace: String,
}

/// Where a part of a cost went: a group's place in the view, or `None` for the unallocated
/// spend, with the part's share of the cost (`CloudCostPartPlacement`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// The group's place.
    pub group: Option<usize>,
    /// 1, or 1/N of a resource with N owner teams.
    pub share: f64,
}

fn lower(text: &str) -> String {
    text.to_lowercase()
}

/// The text a field reads of a cost, in lower case (`readText`).
fn text_of(facts: &CostFacts, owner_team_id: &str, condition: &Condition) -> String {
    match condition.field {
        Field::Account => lower(&facts.cloud_account_id),
        Field::Provider => lower(&facts.provider),
        Field::Service => lower(&facts.service),
        Field::Region => lower(&facts.region),
        Field::Resource => lower(&facts.resource_id),
        Field::Tag => condition
            .key
            .as_deref()
            .and_then(|key| facts.tags.get(key))
            .map(|value| lower(value))
            .unwrap_or_default(),
        Field::OwnerTeam => lower(owner_team_id),
        Field::KubernetesCluster => lower(&facts.kubernetes_cluster_id),
        Field::KubernetesNamespace => lower(&facts.kubernetes_namespace),
        Field::Label | Field::Environment | Field::App => String::new(),
    }
}

/// The set a field reads of a cost: its labels, environments or apps (`readSet`).
fn set_of(facts: &CostFacts, field: Field) -> Option<&[String]> {
    match field {
        Field::Label => Some(&facts.label_ids),
        Field::Environment => Some(&facts.environment_ids),
        Field::App => Some(&facts.app_ids),
        _ => None,
    }
}

/// Whether a text holds one of the values, by the operator's kind of match.
fn holds_one(text: &str, values: &[String], operator: Operator) -> bool {
    values.iter().any(|value| {
        let asked = lower(value);
        match operator {
            Operator::Is | Operator::IsNot => text == asked,
            Operator::Contains | Operator::DoesNotContain => text.contains(&asked),
            Operator::StartsWith => text.starts_with(&asked),
            Operator::EndsWith => text.ends_with(&asked),
            Operator::Exists | Operator::DoesNotExist => false,
        }
    })
}

/// Whether a part of a cost meets a condition (`matchesCloudCostCondition`).
fn meets(facts: &CostFacts, owner_team_id: &str, condition: &Condition) -> bool {
    let holds = match condition.operator {
        Operator::Exists | Operator::DoesNotExist => {
            !text_of(facts, owner_team_id, condition).is_empty()
        }
        operator => match set_of(facts, condition.field) {
            Some(set) => set.iter().any(|item| {
                condition
                    .values
                    .iter()
                    .any(|value| lower(value) == lower(item))
            }),
            None => holds_one(
                &text_of(facts, owner_team_id, condition),
                &condition.values,
                operator,
            ),
        },
    };
    holds != condition.operator.is_negated()
}

/// Whether a part of a cost meets any of the rules: all of its conditions.
fn meets_any(facts: &CostFacts, owner_team_id: &str, rules: &[Rule]) -> bool {
    rules.iter().any(|rule| {
        !rule.conditions.is_empty()
            && rule
                .conditions
                .iter()
                .all(|condition| meets(facts, owner_team_id, condition))
    })
}

/// Where a cost goes in a view (`placeCloudCost`): to the first group whose rules match it,
/// part by part - a resource several teams own split evenly between them. The shares always
/// add up to 1: a part no group matches is unallocated.
pub fn place_cost(groups: &[&[Rule]], facts: &CostFacts) -> Vec<Placement> {
    let mut seen = BTreeSet::new();
    let mut owners: Vec<String> = facts
        .owner_team_ids
        .iter()
        .map(|id| lower(id).trim().to_string())
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .collect();
    if owners.is_empty() {
        owners.push(String::new());
    }
    let share = 1.0 / owners.len() as f64;
    owners
        .iter()
        .map(|owner| Placement {
            group: groups
                .iter()
                .position(|rules| meets_any(facts, owner, rules)),
            share,
        })
        .collect()
}

/// Whether everything `narrower` matches, `wider` matches too (`conditionImplies`). It errs
/// on the side of saying no.
fn implies(narrower: &Condition, wider: &Condition) -> bool {
    if narrower.field != wider.field || (narrower.field == Field::Tag && narrower.key != wider.key)
    {
        return false;
    }
    let narrow: Vec<String> = narrower.values.iter().map(|value| lower(value)).collect();
    let wide: Vec<String> = wider.values.iter().map(|value| lower(value)).collect();
    let holds_wide = |text: &String| {
        wide.iter().any(|value| match wider.operator {
            Operator::Contains => text.contains(value),
            Operator::StartsWith => text.starts_with(value),
            _ => text.ends_with(value),
        })
    };
    match wider.operator {
        // Any value the narrower one asks for, none of them empty, carries the tag.
        Operator::Exists => match narrower.operator {
            Operator::Exists => true,
            Operator::Is | Operator::Contains | Operator::StartsWith | Operator::EndsWith => {
                narrow.iter().all(|value| !value.is_empty())
            }
            _ => false,
        },
        Operator::DoesNotExist => match narrower.operator {
            Operator::DoesNotExist => true,
            Operator::Is => narrow.iter().all(String::is_empty),
            _ => false,
        },
        Operator::Is => {
            narrower.operator == Operator::Is && narrow.iter().all(|value| wide.contains(value))
        }
        Operator::IsNot => match narrower.operator {
            Operator::IsNot => wide.iter().all(|value| narrow.contains(value)),
            Operator::Is => narrow.iter().all(|value| !wide.contains(value)),
            _ => false,
        },
        Operator::Contains | Operator::StartsWith | Operator::EndsWith => {
            let reads_its_text = narrower.operator == Operator::Is
                || narrower.operator == wider.operator
                || (wider.operator == Operator::Contains
                    && matches!(narrower.operator, Operator::StartsWith | Operator::EndsWith));
            reads_its_text && narrow.iter().all(holds_wide)
        }
        Operator::DoesNotContain => {
            narrower.operator == Operator::DoesNotContain
                && wide
                    .iter()
                    .all(|value| narrow.iter().any(|asked| asked.contains(value)))
        }
    }
}

/// Whether every cost the later rule matches, the earlier one matches too (`ruleCovers`).
fn covers(earlier: &Rule, later: &Rule) -> bool {
    !earlier.conditions.is_empty()
        && earlier.conditions.iter().all(|wider| {
            later
                .conditions
                .iter()
                .any(|narrower| implies(narrower, wider))
        })
}

/// The groups none of whose rules can ever take a cost, each with the earlier group whose
/// rules take everything its first rule would (`findCloudCostGroupsThatNeverMatch`).
pub fn groups_that_never_match(groups: &[&[Rule]]) -> BTreeMap<usize, usize> {
    let mut shadows = BTreeMap::new();
    for (place, rules) in groups.iter().enumerate() {
        let covered_by: Option<Vec<usize>> = rules
            .iter()
            .map(|rule| {
                groups
                    .iter()
                    .take(place)
                    .position(|earlier| earlier.iter().any(|wider| covers(wider, rule)))
            })
            .collect();
        if let Some(first) = covered_by.and_then(|places| places.first().copied()) {
            shadows.insert(place, first);
        }
    }
    shadows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_cost::rules::read_rules;
    use serde_json::{json, Value};

    fn rules(value: Value) -> Vec<Rule> {
        read_rules(Some(&value)).unwrap_or_default()
    }

    fn rule(conditions: Value) -> Vec<Rule> {
        rules(json!([{ "conditions": conditions }]))
    }

    fn facts() -> CostFacts {
        CostFacts {
            cloud_account_id: "AAAA".to_string(),
            provider: "aws".to_string(),
            service: "Amazon EC2".to_string(),
            region: "eu-west-1".to_string(),
            tags: BTreeMap::from([("team".to_string(), "Payments".to_string())]),
            ..CostFacts::default()
        }
    }

    #[test]
    fn a_cost_goes_to_the_first_group_that_matches_it() {
        let ec2 = rule(json!([{"field": "service", "operator": "contains", "values": ["ec2"]}]));
        let payments = rule(
            json!([{"field": "tag", "operator": "is", "key": "team", "values": ["payments"]}]),
        );
        let untagged = rule(json!([{"field": "tag", "operator": "doesNotExist", "key": "team"}]));
        let place = |groups: &[&[Rule]], facts: &CostFacts| {
            place_cost(groups, facts)
                .iter()
                .map(|part| part.group)
                .collect::<Vec<_>>()
        };
        assert_eq!(place(&[&payments, &ec2], &facts()), [Some(0)]);
        assert_eq!(place(&[&ec2, &payments], &facts()), [Some(0)]);
        assert_eq!(place(&[&untagged, &payments], &facts()), [Some(1)]);
        assert_eq!(place(&[&untagged, &[]], &facts()), [None]);
        // A tag's key is matched as the cloud writes it.
        let other_case = rule(
            json!([{"field": "tag", "operator": "is", "key": "Team", "values": ["payments"]}]),
        );
        assert_eq!(place(&[&other_case], &facts()), [None]);
    }

    #[test]
    fn every_condition_of_a_rule_must_match() {
        let both = rule(json!([
            {"field": "region", "operator": "startsWith", "values": ["EU-"]},
            {"field": "provider", "operator": "isNot", "values": ["azure", "gcp"]},
            {"field": "service", "operator": "endsWith", "values": ["EC2"]},
            {"field": "service", "operator": "doesNotContain", "values": ["S3"]}
        ]));
        assert_eq!(place_cost(&[&both], &facts())[0].group, Some(0));
        let elsewhere = CostFacts {
            region: "us-east-1".to_string(),
            ..facts()
        };
        assert_eq!(place_cost(&[&both], &elsewhere)[0].group, None);
    }

    #[test]
    fn a_resource_two_teams_own_is_split_between_them() {
        let team = "0b6f3f9e-4d6c-4f43-9a8e-3c2f1d0e9b7a";
        let of_team = rule(json!([{"field": "ownerTeam", "operator": "is", "values": [team]}]));
        let owned = CostFacts {
            owner_team_ids: vec![team.to_uppercase(), "other".to_string(), team.to_string()],
            ..facts()
        };
        assert_eq!(
            place_cost(&[&of_team], &owned),
            [
                Placement {
                    group: Some(0),
                    share: 0.5
                },
                Placement {
                    group: None,
                    share: 0.5
                }
            ]
        );
        // A rule that does not ask about owners still takes every part.
        let ec2 = rule(json!([{"field": "service", "operator": "is", "values": ["amazon ec2"]}]));
        assert!(place_cost(&[&ec2], &owned)
            .iter()
            .all(|part| part.group == Some(0)));
    }

    #[test]
    fn a_label_matches_any_the_cost_carries() {
        let label = "1b6f3f9e-4d6c-4f43-9a8e-3c2f1d0e9b7a";
        let labelled = rule(json!([{"field": "label", "operator": "is", "values": [label]}]));
        let not_labelled =
            rule(json!([{"field": "label", "operator": "isNot", "values": [label]}]));
        let cost = CostFacts {
            label_ids: vec!["x".to_string(), label.to_uppercase()],
            ..facts()
        };
        assert_eq!(place_cost(&[&labelled], &cost)[0].group, Some(0));
        assert_eq!(place_cost(&[&not_labelled], &cost)[0].group, None);
        assert_eq!(place_cost(&[&not_labelled], &facts())[0].group, Some(0));
    }

    #[test]
    fn a_group_whose_rules_an_earlier_one_covers_never_takes_a_cost() {
        let wide = rule(json!([{"field": "service", "operator": "is", "values": ["EC2", "S3"]}]));
        let narrow = rule(json!([
            {"field": "service", "operator": "is", "values": ["ec2"]},
            {"field": "region", "operator": "is", "values": ["eu-west-1"]}
        ]));
        let tagged = rule(json!([{"field": "tag", "operator": "exists", "key": "team"}]));
        let payments = rule(
            json!([{"field": "tag", "operator": "is", "key": "team", "values": ["payments"]}]),
        );
        let amazon =
            rule(json!([{"field": "service", "operator": "contains", "values": ["amazon"]}]));
        let s3 =
            rule(json!([{"field": "service", "operator": "startsWith", "values": ["Amazon S3"]}]));
        assert_eq!(
            groups_that_never_match(&[&wide, &narrow, &tagged, &payments, &amazon, &s3]),
            BTreeMap::from([(1, 0), (3, 2), (5, 4)])
        );
        // The other way round each still takes something.
        assert!(
            groups_that_never_match(&[&narrow, &wide, &payments, &tagged, &s3, &amazon]).is_empty()
        );
        // A group with no rules yet is not one that can never match.
        assert!(groups_that_never_match(&[&wide, &[]]).is_empty());
    }
}
