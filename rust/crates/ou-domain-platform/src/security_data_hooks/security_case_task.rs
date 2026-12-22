//! `SecurityCaseTask` model hooks (`SecurityCaseTaskService.ts`): a task has a title, names a step
//! of its case's response plan at most once on the case, is stamped with who finished it and when,
//! and each change to it is on the case's timeline. Who a task is handed to is told, and a task
//! that is a step of the plan has the plan checked at once.

use super::common::{
    enqueue, id_of, now, object, select, table, text_of, truthy_text_of, SecurityDataHookDeps,
};
use super::security_case_feed::{create_security_case_feed_item, SecurityCaseFeedItem};
use super::security_case_lines as lines;
use super::security_case_step_checks::request_check;
use crate::security_case_notifications::task_assigned_job;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_model_hooks::feed::{user_text, GRAY_500, GREEN_500};
use ou_model_hooks::js;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// `SecurityCaseFeedEventType.Task`.
pub const EVENT_TASK: &str = "Task";
const ASSIGNEE_KEYS: [&str; 2] = ["assignedToUserId", "assignedToUser"];
const CASE_KEYS: [&str; 2] = ["securityCaseId", "securityCase"];
const TITLE_MAX_LENGTH: usize = 500;
const STEP_KEY_MAX_LENGTH: usize = 100;

/// A task's title, trimmed (`normalizeTaskTitle`).
fn read_title(value: Option<&Value>) -> Result<String, DbError> {
    let title = js::trim(value.and_then(Value::as_str).unwrap_or_default());
    if title.is_empty() {
        return Err(DbError::BadData(
            "A task needs a title: what has to be done.".to_string(),
        ));
    }
    if js::length(title) > TITLE_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "A task's title can be at most {TITLE_MAX_LENGTH} characters. Keep it to a line, and put the details in a note."
        )));
    }
    Ok(title.to_string())
}

/// The step of the response plan a task is, if any (`normalizeResponseStepKey`).
fn read_step_key(value: Option<&Value>) -> Result<Option<String>, DbError> {
    let key = js::trim(value.and_then(Value::as_str).unwrap_or_default());
    if js::length(key) > STEP_KEY_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "A response plan step's key can be at most {STEP_KEY_MAX_LENGTH} characters."
        )));
    }
    Ok((!key.is_empty()).then(|| key.to_string()))
}

/// Whoever a write hands a task to, under the one column the rest reads; a write that names
/// nobody takes the task off whoever has it.
fn read_assignee(data: &mut PgRow) -> Result<(), DbError> {
    let assignee = relation_id::read_into_id_column(data, &ASSIGNEE_KEYS, "Assignee")?;
    if assignee.is_none() && relation_id::is_present(data, &ASSIGNEE_KEYS) {
        relation_id::stamp(data, &ASSIGNEE_KEYS, None);
    }
    Ok(())
}

/// Where a task's changes are recorded, and who made them.
#[derive(Debug, Clone, Copy)]
struct TaskOf<'a> {
    project_id: &'a str,
    security_case_id: &'a str,
    /// Who the timeline credits.
    author: Option<&'a str>,
    /// Who makes the write.
    actor: Option<&'a str>,
}

impl TaskOf<'_> {
    async fn record(&self, service: &PgService, line: &str, color: &str) {
        create_security_case_feed_item(
            service,
            &SecurityCaseFeedItem {
                project_id: self.project_id,
                security_case_id: self.security_case_id,
                feed_info_in_markdown: line,
                event_type: EVENT_TASK,
                more_information_in_markdown: None,
                display_color: Some(color),
                user_id: self.author,
                posted_at: None,
            },
        )
        .await;
    }
}

/// A person as a line names them.
async fn person_name(
    service: &PgService,
    user_id: &str,
    project_id: &str,
) -> Result<String, DbError> {
    let name = user_text(service, user_id, Some(project_id)).await?;
    Ok(if name.is_empty() {
        "a user".to_string()
    } else {
        name
    })
}

/// The tasks an update or a delete changes, as they were before it.
struct Before(Vec<PgRow>);

/// Model hooks for `SecurityCaseTask` (`SecurityCaseTaskService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityCaseTaskHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityCaseTaskHooks {
    /// The hooks, reaching `deps`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    fn pool(&self) -> Option<&PgPool> {
        self.deps.postgres.as_ref()
    }

    /// Tells `user_id` a task is theirs, unless they took it themselves (`taskAssigned`).
    async fn tell_assignee(&self, task: TaskOf<'_>, task_id: &str, user_id: &str) {
        if let Some(job) = task_assigned_job(
            task.project_id,
            task.security_case_id,
            task_id,
            user_id,
            task.actor,
        ) {
            let what = format!("SecurityCaseTaskHooks: nobody was told of task {task_id}:");
            enqueue(self.pool(), &job, &what).await;
        }
    }

    /// Stamps who finished a task and when, or clears it, without the task's hooks.
    async fn stamp_done(
        &self,
        task_id: &str,
        done_by: Option<Option<&str>>,
    ) -> Result<(), DbError> {
        let Some(pool) = self.pool() else {
            return Err(DbError::Database(
                "the database is not reachable from this process".to_string(),
            ));
        };
        sqlx::query(
            r#"UPDATE "SecurityCaseTask" SET "doneAt" = $2, "doneByUserId" = $3::uuid WHERE "_id" = $1::uuid"#,
        )
        .bind(task_id)
        .bind(done_by.map(|_| now()))
        .bind(done_by.flatten())
        .execute(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(())
    }

    async fn record_created(
        &self,
        service: &PgService,
        task: TaskOf<'_>,
        task_id: &str,
        created: &PgRow,
    ) -> Result<(), DbError> {
        let title = text_of(created, "title").unwrap_or_default();
        let is_done = created.get("isDone") == Some(&Value::Bool(true));
        let assignee = id_of(created, "assignedToUserId");
        if is_done {
            self.stamp_done(task_id, Some(task.actor)).await?;
            task.record(service, &lines::task_done(title), GREEN_500)
                .await;
        } else {
            let name = match &assignee {
                Some(user_id) => Some(person_name(service, user_id, task.project_id).await?),
                None => None,
            };
            task.record(
                service,
                &lines::task_added(title, name.as_deref()),
                GRAY_500,
            )
            .await;
        }
        if let Some(user_id) = &assignee {
            self.tell_assignee(task, task_id, user_id).await;
        }
        if truthy_text_of(created, "responseStepKey").is_some() {
            request_check(self.pool(), task.project_id, task.security_case_id).await;
        }
        Ok(())
    }

    async fn record_changes(
        &self,
        service: &PgService,
        task: TaskOf<'_>,
        task_id: &str,
        before: &PgRow,
        data: &PgRow,
    ) -> Result<(), DbError> {
        let title = text_of(data, "title")
            .or_else(|| text_of(before, "title"))
            .unwrap_or_default();
        if let Some(is_done) = data.get("isDone") {
            let is_done = is_done == &Value::Bool(true);
            if is_done != (before.get("isDone") == Some(&Value::Bool(true))) {
                self.stamp_done(task_id, is_done.then_some(task.actor))
                    .await?;
                let (line, color) = if is_done {
                    (lines::task_done(title), GREEN_500)
                } else {
                    (lines::task_reopened(title), GRAY_500)
                };
                task.record(service, &line, color).await;
                if truthy_text_of(before, "responseStepKey").is_some() {
                    request_check(self.pool(), task.project_id, task.security_case_id).await;
                }
            }
        }
        if data.contains_key("assignedToUserId") {
            let assignee = id_of(data, "assignedToUserId");
            if assignee != id_of(before, "assignedToUserId") {
                let name = match &assignee {
                    Some(user_id) => Some(person_name(service, user_id, task.project_id).await?),
                    None => None,
                };
                let line = lines::task_assigned(title, name.as_deref());
                task.record(service, &line, GRAY_500).await;
                if let Some(user_id) = &assignee {
                    self.tell_assignee(task, task_id, user_id).await;
                }
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for SecurityCaseTaskHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let title = read_title(data.get("title"))?;
        data.insert("title".to_string(), json!(title));
        read_assignee(data)?;
        let Some(key) = read_step_key(data.get("responseStepKey"))? else {
            data.remove("responseStepKey");
            return Ok(OnCreate::new(create_by));
        };
        data.insert("responseStepKey".to_string(), json!(key));
        if let Some(case_id) = relation_id::read_into_id_column(data, &CASE_KEYS, "Security Case")?
        {
            let same_step = ctx
                .service
                .count_by(
                    table("SecurityCaseTask")?,
                    object([
                        ("securityCaseId", json!(case_id)),
                        ("responseStepKey", json!(key)),
                    ]),
                    None,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            if same_step.count > 0 {
                return Err(DbError::BadData(
                    "This step of the response plan is a task on this case already. Tick it off on the case's Tasks page."
                        .to_string(),
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(task_id), Some(project_id), Some(case_id)) = (
            id_of(&created, "_id"),
            id_of(&created, "projectId"),
            id_of(&created, "securityCaseId"),
        ) else {
            return Ok(created);
        };
        let actor = on_create.create_by.props.user_id.as_deref();
        let created_by = id_of(&created, "createdByUserId");
        let task = TaskOf {
            project_id: &project_id,
            security_case_id: &case_id,
            author: created_by.as_deref().or(actor),
            actor,
        };
        if let Err(error) = self
            .record_created(ctx.service, task, &task_id, &created)
            .await
        {
            tracing::error!(error = %error, "SecurityCaseTaskHooks: could not record the new task {task_id}:");
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if data.contains_key("title") {
            let title = read_title(data.get("title"))?;
            data.insert("title".to_string(), json!(title));
        }
        read_assignee(data)?;
        if !data.contains_key("isDone") && !relation_id::is_present(data, &ASSIGNEE_KEYS) {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&[
                    "_id",
                    "projectId",
                    "securityCaseId",
                    "title",
                    "isDone",
                    "assignedToUserId",
                    "responseStepKey",
                ]),
            )
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(Before(rows)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(Before(rows)) = on_update.carry_forward.take::<Before>() else {
            return Ok(());
        };
        let data = &on_update.update_by.data;
        let actor = on_update.update_by.props.user_id.as_deref();
        for (before, task_id) in changed(&rows, updated_ids) {
            let (Some(project_id), Some(case_id)) =
                (id_of(before, "projectId"), id_of(before, "securityCaseId"))
            else {
                continue;
            };
            let task = TaskOf {
                project_id: &project_id,
                security_case_id: &case_id,
                author: actor,
                actor,
            };
            if let Err(error) = self
                .record_changes(ctx.service, task, &task_id, before, data)
                .await
            {
                tracing::error!(error = %error, "SecurityCaseTaskHooks: could not record the changes to task {task_id}:");
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId", "securityCaseId", "title"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(Before(rows)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(Before(rows)) = on_delete.carry_forward.take::<Before>() else {
            return Ok(());
        };
        let actor = on_delete.delete_by.props.user_id.as_deref();
        for (row, _) in changed(&rows, deleted_ids) {
            let (Some(project_id), Some(case_id)) =
                (id_of(row, "projectId"), id_of(row, "securityCaseId"))
            else {
                continue;
            };
            let task = TaskOf {
                project_id: &project_id,
                security_case_id: &case_id,
                author: actor,
                actor,
            };
            let line = lines::task_deleted(text_of(row, "title").unwrap_or_default());
            task.record(ctx.service, &line, GRAY_500).await;
        }
        Ok(())
    }
}

/// The rows of `rows` a write changed, each with its id.
pub(super) fn changed<'a>(
    rows: &'a [PgRow],
    ids: &'a [Uuid],
) -> impl Iterator<Item = (&'a PgRow, String)> {
    rows.iter().filter_map(|row| {
        let id = id_of(row, "_id")?;
        let is_changed = Uuid::parse_str(&id).is_ok_and(|id| ids.contains(&id));
        is_changed.then_some((row, id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_a_line_and_a_step_s_key_short() {
        let title = |text: &str| read_title(Some(&json!(text))).map_err(|error| error.to_string());
        assert_eq!(
            title(" Rotate the key \n"),
            Ok("Rotate the key".to_string())
        );
        assert!(title(" ").is_err_and(|error| error.contains("needs a title")));
        assert!(title(&"t".repeat(501)).is_err_and(|error| error.contains("at most 500")));
        assert!(read_title(None).is_err());
        assert!(matches!(read_step_key(Some(&json!(" "))), Ok(None)));
        assert!(matches!(read_step_key(Some(&json!(" a "))), Ok(Some(key)) if key == "a"));
        assert!(read_step_key(Some(&json!("k".repeat(101)))).is_err());
    }

    #[test]
    fn a_write_that_names_nobody_takes_the_task_off_whoever_has_it() {
        let mut data = object([("assignedToUser", Value::Null)]);
        assert!(read_assignee(&mut data).is_ok());
        assert_eq!(data, object([("assignedToUserId", Value::Null)]));
        let mut data = object([("title", json!("x"))]);
        assert!(read_assignee(&mut data).is_ok());
        assert_eq!(data, object([("title", json!("x"))]));
    }
}
