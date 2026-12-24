//! What an incident's or alert's privacy and label rules do to it before anything is written
//! (`PrivacyRulePlan`, `planRules` of the privacy engines; `LabelRulePlan`, `planRules` of the
//! label engines), on the record a criteria would open, held in memory.

use super::model::Rule;
use super::record_rules::{matching_rules, DraftRecord, InheritSource, RecordRule};
use crate::state::DomainError;
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The privacy rules that make the record private, in the order they were read
/// (`getPrivacyRulesThatApply(planRules(...))`): none when it is private already - its create
/// asks no rule then - or none matches. A rule with a pattern that was stopped is not among them:
/// the create counts it as matching, to be safe (`rules::label_privacy`).
pub fn privacy_rules_that_apply<'a>(
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
    is_private: bool,
) -> Vec<&'a RecordRule> {
    if is_private {
        return Vec::new();
    }
    matching_rules(rules, record)
}

/// One matched label rule, with the labels it brings (`LabelRulePlanEntry`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelRuleAddition {
    /// The rule.
    pub rule: Rule,
    /// The project's labels it names or inherits, each once, in order.
    pub label_ids: Vec<String>,
}

/// What the matched label rules add (`LabelRulePlan`): every label they name or inherit from
/// the record's monitor, the project's own only, each once, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelPlan {
    /// The labels the plan adds.
    pub label_ids: Vec<String>,
    /// Each matched rule, with what it brings.
    pub rules: Vec<LabelRuleAddition>,
}

impl LabelPlan {
    /// The rules that bring a label the record lacked.
    pub fn rules_adding_to(&self, had: &[String]) -> Vec<Rule> {
        self.rules
            .iter()
            .filter(|addition| addition.label_ids.iter().any(|id| !had.contains(id)))
            .map(|addition| addition.rule.clone())
            .collect()
    }
}

/// Whether two matchings are of the same rules, by id, in whatever order (`sameRuleIds`).
pub fn are_same_rules<'a>(
    left: impl IntoIterator<Item = &'a String>,
    right: impl IntoIterator<Item = &'a String>,
) -> bool {
    let left: BTreeSet<String> = left.into_iter().map(|id| id.to_lowercase()).collect();
    let right: BTreeSet<String> = right.into_iter().map(|id| id.to_lowercase()).collect();
    left == right
}

/// The labels the matched label rules add (`LabelRulePlanBuilder.build`): each rule's own, then
/// those of the resources it inherits from, each once - the project's own only.
pub async fn label_plan(
    pool: &PgPool,
    project: Uuid,
    matched: &[&RecordRule],
    inherited: &HashMap<InheritSource, Vec<String>>,
) -> Result<LabelPlan, DomainError> {
    let mut all: Vec<String> = Vec::new();
    let mut rules: Vec<LabelRuleAddition> = Vec::new();
    for rule in matched {
        let mut label_ids: Vec<String> = Vec::new();
        let inherits = rule
            .inherits_from
            .iter()
            .filter_map(|source| inherited.get(source))
            .flatten();
        for id in rule.labels_to_add.iter().chain(inherits) {
            if !label_ids.contains(id) {
                label_ids.push(id.clone());
            }
            if !all.contains(id) {
                all.push(id.clone());
            }
        }
        rules.push(LabelRuleAddition {
            rule: Rule::from(*rule),
            label_ids,
        });
    }
    if all.is_empty() {
        return Ok(LabelPlan::default());
    }
    let uuids: Vec<Uuid> = all
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let of_project: HashSet<String> = sqlx::query_scalar::<_, String>(
        r#"SELECT "_id"::text FROM "Label"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(&uuids)
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| {
        DomainError::Internal(format!(
            "Who is told could not read the project's labels: {error}"
        ))
    })?
    .into_iter()
    .collect();
    let kept = |ids: Vec<String>| -> Vec<String> {
        ids.into_iter()
            .filter(|id| of_project.contains(id))
            .collect()
    };
    Ok(LabelPlan {
        label_ids: kept(all),
        rules: rules
            .into_iter()
            .map(|addition| LabelRuleAddition {
                label_ids: kept(addition.label_ids),
                ..addition
            })
            .collect(),
    })
}

/// The labels a record holds once its label rules have run (`matchWithLabels`):
/// what it had, then each label the plan adds that it lacked.
pub fn with_added_labels(had: &[String], plan: &LabelPlan) -> Vec<String> {
    let mut labels: Vec<String> = had.to_vec();
    for id in &plan.label_ids {
        if !had.contains(id) {
            labels.push(id.clone());
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::who_is_told::model::RecordKind;
    use crate::who_is_told::record_rules::{RuleColumns, RuleMonitor};

    #[test]
    fn the_labels_a_plan_adds_follow_those_the_record_had() {
        let plan = LabelPlan {
            label_ids: vec!["db".to_string(), "prod".to_string()],
            ..LabelPlan::default()
        };
        assert_eq!(
            with_added_labels(&["prod".to_string(), "web".to_string()], &plan),
            vec!["prod".to_string(), "web".to_string(), "db".to_string()]
        );
    }

    #[test]
    fn the_rules_of_a_plan_that_bring_a_new_label_are_named() {
        let brings = |id: &str, labels: &[&str]| LabelRuleAddition {
            rule: Rule {
                id: id.to_string(),
                name: format!("Rule {id}"),
            },
            label_ids: labels.iter().map(|label| label.to_string()).collect(),
        };
        let plan = LabelPlan {
            label_ids: vec!["db".to_string(), "prod".to_string()],
            rules: vec![
                brings("known", &["prod"]),
                brings("new", &["prod", "db"]),
                brings("none", &[]),
            ],
        };
        let named = |had: &[String]| {
            plan.rules_adding_to(had)
                .into_iter()
                .map(|rule| rule.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(named(&["prod".to_string()]), vec!["new"]);
        assert_eq!(named(&[]), vec!["known", "new"]);
    }

    #[test]
    fn two_matchings_of_the_same_rules_are_the_same_in_whatever_order() {
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert!(are_same_rules(&ids(&["a", "B"]), &ids(&["b", "a"])));
        assert!(!are_same_rules(&ids(&["a"]), &ids(&["a", "b"])));
        assert!(!are_same_rules(&ids(&["a", "c"]), &ids(&["a", "b"])));
    }

    #[test]
    fn a_record_private_already_asks_no_privacy_rule() {
        let monitor = RuleMonitor::default();
        let record = DraftRecord {
            kind: RecordKind::Incident,
            title: "Down",
            description: "",
            severity_id: "s",
            label_ids: &[],
            monitor: &monitor,
            owner_ids: None,
        };
        let every = [RecordRule {
            id: "r".to_string(),
            columns: RuleColumns::default(),
            ..RecordRule::default()
        }];
        let applying = privacy_rules_that_apply(&every, &record, false);
        assert_eq!(applying.len(), 1);
        assert!(privacy_rules_that_apply(&every, &record, true).is_empty());
    }
}
