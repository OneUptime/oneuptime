//! The end of a change that moves an auto import rule's monitors to another template: the rule
//! gets that template too, once its monitors are on it.

use super::template_change_auth::TemplateChangeActor;
use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use ou_db_pg::metadata::find_table;
use ou_wire::pagination::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// The most monitors one change takes (`MAX_MONITORS_PER_TEMPLATE_CHANGE`).
pub(super) const MAX_MONITORS_PER_CHANGE: usize = LIMIT_PER_PROJECT as usize;

/// What became of the auto import rule whose monitors a change moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RuleMove {
    /// It uses the template now.
    Pointed,
    /// It was left as it is: so many of its devices' monitors are not on the template.
    MonitorsLeft(usize),
    /// It was left as it is, for this reason.
    Refused(String),
}

impl RuleMove {
    /// What the results of the change say of it.
    pub(super) fn as_result(&self) -> (String, Value) {
        let (key, value) = match self {
            Self::Pointed => ("isAutoImportRulePointed", json!(true)),
            Self::MonitorsLeft(left) => ("autoImportRuleMonitorsLeftCount", json!(left)),
            Self::Refused(reason) => ("autoImportRuleError", json!(reason)),
        };
        (key.to_string(), value)
    }
}

/// The template the rule uses, if it uses one: `None` when the rule is gone.
async fn template_of_rule(
    deps: &ExecutorDeps,
    project_id: Uuid,
    rule_id: Uuid,
) -> Result<Option<Option<Uuid>>, HandlerError> {
    sqlx::query_scalar(
        r#"SELECT "monitorTemplateId"
           FROM "NetworkDeviceAutoImportRule"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)
}

/// The monitors the rule's devices have from the template it uses, whoever may see them.
async fn monitors_of_rule(
    deps: &ExecutorDeps,
    project_id: Uuid,
    rule_id: Uuid,
) -> Result<Vec<Uuid>, HandlerError> {
    let Some(rules) = &deps.auto_import_rules else {
        return Err(HandlerError::Failed(
            "This server does not run auto import rules.".to_string(),
        ));
    };
    rules
        .of_rule(project_id, rule_id)
        .await
        .map_err(HandlerError::Failed)
}

/// The monitors the rule made from its old template while the change dealt with those `known`,
/// as far as the person may see them (`addMonitorsTheRuleMadeMeanwhile`). None when the rule
/// uses the change's template, or no template, by now.
pub(super) async fn monitors_made_meanwhile(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    (project_id, rule_id): (Uuid, Uuid),
    target_template_id: Uuid,
    known: &[String],
) -> Result<Vec<String>, HandlerError> {
    let template = template_of_rule(deps, project_id, rule_id).await?.flatten();
    if template.is_none_or(|template| template == target_template_id) {
        return Ok(Vec::new());
    }
    let known: HashSet<String> = known.iter().map(|id| id.to_ascii_lowercase()).collect();
    let made: Vec<String> = monitors_of_rule(deps, project_id, rule_id)
        .await?
        .iter()
        .map(Uuid::to_string)
        .filter(|id| !known.contains(id))
        .take(MAX_MONITORS_PER_CHANGE)
        .collect();
    if made.is_empty() || actor.props().is_root || actor.props().is_master_admin {
        return Ok(made);
    }
    let table = find_table("Monitor")
        .ok_or_else(|| HandlerError::Failed("Monitor table missing from schema.".to_string()))?;
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        (
            "_id".to_string(),
            json!({ "_type": "Includes", "value": made }),
        ),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = deps
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            actor.props(),
            false,
        )
        .await;
    match found {
        Ok(found) => Ok(found
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .map(str::to_string)
            .collect()),
        Err(err) if err.is_refusal() => Ok(Vec::new()),
        Err(err) => Err(failed(err)),
    }
}

/// Points the rule at the template, as the person who asked, once none of its devices'
/// monitors is on its old one (`MonitorTemplateChangeRunner.pointAutoImportRule`).
pub(super) async fn point_auto_import_rule(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    project_id: Uuid,
    rule_id: Uuid,
    target_template_id: Uuid,
) -> Result<RuleMove, HandlerError> {
    let refused = |reason: &str| Ok(RuleMove::Refused(reason.to_string()));
    let Some(current_tpl) = template_of_rule(deps, project_id, rule_id).await? else {
        return refused(
            "The rule was deleted while its monitors moved, so no rule was pointed at the template.",
        );
    };
    if current_tpl == Some(target_template_id) {
        return Ok(RuleMove::Pointed);
    }
    if current_tpl.is_none() {
        return refused(
            "The rule's monitor template was cleared while its monitors moved, so it was left as it is.",
        );
    }

    let left = monitors_of_rule(deps, project_id, rule_id).await?.len();
    if left > 0 {
        return Ok(RuleMove::MonitorsLeft(left));
    }

    let Some(rule_table) = find_table("NetworkDeviceAutoImportRule") else {
        return refused("NetworkDeviceAutoImportRule table missing from schema.");
    };
    let mut patch = Map::new();
    patch.insert(
        "monitorTemplateId".to_string(),
        Value::String(target_template_id.to_string()),
    );
    match deps
        .service
        .update_one_by_id(rule_table, rule_id, patch, None, actor.props())
        .await
    {
        Ok(0) => refused("You do not have permission to update this auto import rule."),
        Ok(_) => Ok(RuleMove::Pointed),
        Err(err) => refused(&err.to_string()),
    }
}
