//! Whether a Kubernetes cluster's or a resource's own AI settings let OneUptime AI run a
//! command there, asked each time one is queued for its AI agent (Node's
//! `RunnerJobService.getRequiredClusterSwitch`, `getClusterBindingRefusal` and
//! `getResourceBindingRefusal`): somebody who turns AI off stops a run at its next command.
//!
//! - What an investigation reads needs the investigation switch.
//! - A fix's commands need fixes to be on, and so does what a run that plans or makes a fix
//!   reads: it reads what it may fix, whatever the investigation switch says.

use ou_model_hooks::resource_ai_access::AiResourceType;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

/// Where an AI command of a fix comes from (`RunnerJobOrigin.AiRemediation`).
const REMEDIATION_ORIGIN: &str = "AiRemediation";

/// The runs that plan or make a fix (`REMEDIATION_RUN_TYPES`).
const REMEDIATION_RUN_TYPES: [&str; 2] = ["RemediationPlan", "RemediationExecution"];

/// The setting a command needs to be on where it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switch {
    /// AI may investigate there.
    Investigation,
    /// AI may fix what is there, with approval or without.
    Fixes,
}

/// A cluster's or a resource's AI settings as they are now.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AiSettings {
    name: Option<String>,
    is_ai_investigation_enabled: bool,
    ai_remediation_mode: String,
}

impl AiSettings {
    /// Whether `switch` is on. A mode that is none of them is off, as everything reads it.
    fn allows(&self, switch: Switch) -> bool {
        match switch {
            Switch::Investigation => self.is_ai_investigation_enabled,
            Switch::Fixes => ["RequireApproval", "Automatic", "BypassApproval"]
                .contains(&self.ai_remediation_mode.as_str()),
        }
    }
}

/// The setting a command from `origin`, of the run `ai_run_id`, needs to be on.
pub(crate) async fn needed(
    pool: &PgPool,
    project_id: Uuid,
    origin: &str,
    ai_run_id: Option<Uuid>,
) -> Result<Switch, String> {
    if origin == REMEDIATION_ORIGIN {
        return Ok(Switch::Fixes);
    }
    let Some(ai_run_id) = ai_run_id else {
        return Ok(Switch::Investigation);
    };
    let run_type: Option<String> = sqlx::query_scalar(
        r#"SELECT "runType" FROM "AIRun" WHERE "_id" = $1 AND "projectId" = $2"#,
    )
    .bind(ai_run_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to read the AI run of the command: {e}"))?
    .flatten();
    let plans_a_fix =
        run_type.is_some_and(|run_type| REMEDIATION_RUN_TYPES.contains(&run_type.as_str()));
    Ok(if plans_a_fix {
        Switch::Fixes
    } else {
        Switch::Investigation
    })
}

/// The AI settings of the row `id` of `table`, in the project.
async fn settings_of(
    pool: &PgPool,
    table: &'static str,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<AiSettings>, String> {
    let sql = format!(
        r#"SELECT "name", "isAiInvestigationEnabled", "aiRemediationMode" FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let read = |e: sqlx::Error| format!("failed to read what OneUptime AI may do there: {e}");
    let Some(row) = sqlx::query(AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(read)?
    else {
        return Ok(None);
    };
    Ok(Some(AiSettings {
        name: row.try_get("name").map_err(read)?,
        is_ai_investigation_enabled: row.try_get("isAiInvestigationEnabled").map_err(read)?,
        ai_remediation_mode: row.try_get("aiRemediationMode").map_err(read)?,
    }))
}

/// Refuses a kubectl command the cluster's AI settings do not let AI run now.
pub(crate) async fn check_cluster(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    switch: Switch,
) -> Result<(), String> {
    let Some(settings) = settings_of(pool, "KubernetesCluster", project_id, cluster_id).await?
    else {
        return Err(
            "Kubernetes cluster not found or it does not belong to this project.".to_string(),
        );
    };
    if settings.allows(switch) {
        return Ok(());
    }
    let name = settings.name.unwrap_or_default();
    Err(match switch {
        Switch::Investigation => format!(
            "\"Investigate with kubectl\" is turned off for cluster \"{name}\", so this investigation command was not enqueued."
        ),
        Switch::Fixes => format!(
            "AI fixes are turned off for cluster \"{name}\", so this kubectl command was not enqueued."
        ),
    })
}

/// Refuses a command the AI settings of a resource of the stored kind `resource_type` do not
/// let AI run now.
pub(crate) async fn check_resource(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: &str,
    resource_id: Uuid,
    switch: Switch,
) -> Result<(), String> {
    let Some(kind) = AiResourceType::from_name(resource_type) else {
        return Err(format!(
            "A resource command needs a resource type; \"{resource_type}\" is not one."
        ));
    };
    let Some(settings) = settings_of(pool, kind.table(), project_id, resource_id).await? else {
        return Err(format!(
            "{} not found or it does not belong to this project.",
            kind.display_name()
        ));
    };
    if settings.allows(switch) {
        return Ok(());
    }
    let (noun, name) = (kind.sentence_name(), settings.name.unwrap_or_default());
    Err(match switch {
        Switch::Investigation => format!(
            "AI investigation is turned off for {noun} \"{name}\", so this investigation command was not enqueued."
        ),
        Switch::Fixes => format!(
            "AI fixes are turned off for {noun} \"{name}\", so this command was not enqueued."
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixes_are_on_in_every_mode_but_off_and_what_is_no_mode() {
        let settings = |mode: &str, investigation| AiSettings {
            name: None,
            is_ai_investigation_enabled: investigation,
            ai_remediation_mode: mode.to_string(),
        };
        for (mode, is_on) in [
            ("Disabled", false),
            ("RequireApproval", true),
            ("Automatic", true),
            ("BypassApproval", true),
            ("Everything", false),
        ] {
            assert_eq!(settings(mode, false).allows(Switch::Fixes), is_on, "{mode}");
            assert!(!settings(mode, false).allows(Switch::Investigation));
            assert!(settings(mode, true).allows(Switch::Investigation));
        }
    }
}
