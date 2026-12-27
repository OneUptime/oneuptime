//! The end of a change that unlinks a template's monitors to delete it: the template goes once
//! nothing is linked to it any more.

use super::template_change_auth::TemplateChangeActor;
use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use ou_db_pg::metadata::find_table;
use serde_json::{json, Value};
use uuid::Uuid;

/// What a person reads who may not delete the template once its monitors are unlinked
/// (`MonitorTemplateChangeRunner.assertCanDeleteTemplate`).
pub const DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE: &str =
    "You may not delete monitor templates in this project. Ask a Project Owner or Project Admin.";

/// What became of a template that was to be deleted once its monitors were unlinked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TemplateEnd {
    /// It is gone.
    Deleted,
    /// It was kept: so many monitors are still linked to it.
    StillLinked(i64),
    /// It was kept, for this reason.
    Refused(String),
}

impl TemplateEnd {
    /// What the results of the change say of it.
    pub(super) fn as_result(&self) -> (String, Value) {
        let (key, value) = match self {
            Self::Deleted => ("isTemplateDeleted", json!(true)),
            Self::StillLinked(monitors) => ("templateStillLinkedCount", json!(monitors)),
            Self::Refused(reason) => ("templateDeleteError", json!(reason)),
        };
        (key.to_string(), value)
    }
}

/// Deletes the template as the person who asked, unless a monitor is still linked to it: one
/// they may not change, or one linked meanwhile
/// (`MonitorTemplateChangeRunner.deleteTemplateIfUnlinked`).
pub(super) async fn delete_unlinked_template(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    project_id: Uuid,
    template_id: Uuid,
) -> Result<TemplateEnd, HandlerError> {
    let still_linked: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Monitor"
           WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(template_id)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    if still_linked > 0 {
        return Ok(TemplateEnd::StillLinked(still_linked));
    }
    let table = find_table("MonitorTemplate").ok_or_else(|| {
        HandlerError::Failed("MonitorTemplate table missing from schema.".to_string())
    })?;
    let deleted = deps
        .service
        .delete_one_by_id(table, template_id, false, actor.props())
        .await;
    match deleted {
        Err(err) => return Ok(TemplateEnd::Refused(err.to_string())),
        Ok(deleted) if deleted > 0 => return Ok(TemplateEnd::Deleted),
        Ok(_) => {}
    }
    let is_there: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "MonitorTemplate" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
    )
    .bind(template_id)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(if is_there {
        TemplateEnd::Refused(DELETE_TEMPLATE_WHEN_DONE_REFUSED_MESSAGE.to_string())
    } else {
        TemplateEnd::Deleted
    })
}
