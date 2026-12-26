//! The end of a change that moves an auto import rule's monitors to another template: the rule
//! gets that template too, once its monitors are on it.

use super::template_change_auth::TemplateChangeActor;
use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use ou_db_pg::metadata::find_table;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What became of the auto import rule whose monitors a change moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RuleMove {
    /// It uses the template now.
    Pointed,
    /// It was left as it is: so many of its devices' monitors are not on the template.
    MonitorsLeft(i64),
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
    let pool = &deps.pool;
    let current_tpl: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "monitorTemplateId"
           FROM "NetworkDeviceAutoImportRule"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;

    let Some(current_tpl) = current_tpl else {
        return refused(
            "The rule was deleted while its monitors moved, so no rule was pointed at the template.",
        );
    };
    if current_tpl == Some(target_template_id) {
        return Ok(RuleMove::Pointed);
    }
    let Some(old_tpl_id) = current_tpl else {
        return refused(
            "The rule's monitor template was cleared while its monitors moved, so it was left as it is.",
        );
    };

    let left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Monitor"
           WHERE "projectId" = $1
             AND "monitorTemplateId" = $2
             AND "autoProvisionedNetworkDeviceId" IS NOT NULL
             AND "networkAlertPolicyId" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(old_tpl_id)
    .fetch_one(pool)
    .await
    .map_err(failed)?;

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
