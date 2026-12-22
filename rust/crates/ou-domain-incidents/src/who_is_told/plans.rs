//! What an incident's or alert's privacy and label rules do to it before anything is written
//! (`PrivacyRulePlan`, `planRules` of the privacy engines; `LabelRulePlan`, `planRules` of the
//! label engines), on the record a criteria would open, held in memory.

use super::record_rules::{matching_rules, DraftRecord, InheritSource, RecordRule};
use crate::state::DomainError;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The privacy rules that make the record private, in the order they were read
/// (`getPrivacyRulesThatApply(planRules(...))`): none when it is private already - its create
/// asks no rule then - or none matches. A rule whose patterns could not all be read to the end
/// counts as matching in Node; this server's matcher reads every pattern to its end.
pub async fn privacy_rules_that_apply<'a>(
    pool: &PgPool,
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
    is_private: bool,
) -> Result<Vec<&'a RecordRule>, DomainError> {
    if is_private {
        return Ok(Vec::new());
    }
    matching_rules(pool, rules, record).await
}

/// What the matched label rules add (`LabelRulePlan`): every label they name or inherit from
/// the record's monitor, the project's own only, each once, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelPlan {
    /// The labels the plan adds.
    pub label_ids: Vec<String>,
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
    for rule in matched {
        let mut ids: Vec<String> = rule.labels_to_add.clone();
        for source in &rule.inherits_from {
            ids.extend(inherited.get(source).cloned().unwrap_or_default());
        }
        for id in ids {
            if !all.contains(&id) {
                all.push(id);
            }
        }
    }
    if all.is_empty() {
        return Ok(LabelPlan::default());
    }
    let uuids: Vec<Uuid> = all
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let kept: HashSet<String> = sqlx::query_scalar::<_, String>(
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
    Ok(LabelPlan {
        label_ids: all.into_iter().filter(|id| kept.contains(id)).collect(),
    })
}

/// The labels a record holds once its label rules have run (`matchWithLabels`, breaks only):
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
        };
        assert_eq!(
            with_added_labels(&["prod".to_string(), "web".to_string()], &plan),
            vec!["prod".to_string(), "web".to_string(), "db".to_string()]
        );
    }

    #[tokio::test]
    async fn a_record_private_already_asks_no_privacy_rule(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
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
        let applying = privacy_rules_that_apply(&pool, &every, &record, false).await?;
        assert_eq!(applying.len(), 1);
        assert!(privacy_rules_that_apply(&pool, &every, &record, true)
            .await?
            .is_empty());
        Ok(())
    }
}
