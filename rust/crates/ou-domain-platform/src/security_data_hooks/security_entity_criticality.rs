//! `SecurityEntityCriticality` model hooks (`SecurityEntityCriticalityService.ts`): an entry says
//! how much a user, a host, an address or a data store matters, is written one way and listed
//! once, and the project's risk scores are worked out again when the list changes.

use super::common::{
    enqueue, id_of, object, select, table, text_of, truthy_text_of, worker_job,
    SecurityDataHookDeps,
};
use crate::data_security::entity_criticality::is_as_data_security_left_it;
use crate::security_protected_entities::normalize_value;
use crate::security_signals::entities::{
    ENTITY_DATA_STORE, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_model_hooks::js;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

/// The job that works a project's risk scores out again (`SECURITY_ENTITY_RISK_RECOMPUTE_JOB`).
pub const SECURITY_ENTITY_RISK_RECOMPUTE_JOB: &str = "SecurityEntityRisk:RecomputeProject";
/// The entities that have a risk score (`RISK_ENTITY_TYPES`).
pub const RISK_ENTITY_TYPES: [&str; 4] = [
    ENTITY_USER,
    ENTITY_HOST,
    ENTITY_IP_ADDRESS,
    ENTITY_DATA_STORE,
];
/// How much an entity matters (`SecurityEntityCriticality`).
const CRITICALITIES: [&str; 3] = ["Low", "High", "Extreme"];
/// The longest name an entry may be for.
pub(crate) const VALUE_MAX_LENGTH: usize = 500;
const LIMIT_PER_PROJECT: u32 = 10_000;

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The name an entry is for, as the list keeps it (`readValue`).
fn read_value(value: Option<&Value>) -> Result<String, DbError> {
    let text = normalize_value(value.and_then(Value::as_str).unwrap_or_default());
    if text.is_empty() {
        return Err(bad_data("Enter the user's sign-in name, the host's name, the address or the data store the entry is for."));
    }
    if js::length(&text) > VALUE_MAX_LENGTH {
        return Err(bad_data(format!(
            "An entry's value is at most {VALUE_MAX_LENGTH} characters."
        )));
    }
    Ok(text)
}

/// The kind of entity an entry is for; none for any of them (`readType`).
fn read_type(value: Option<&Value>) -> Result<Option<&'static str>, DbError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(value) => RISK_ENTITY_TYPES
            .into_iter()
            .find(|kind| value.as_str() == Some(kind))
            .map(Some)
            .ok_or_else(|| {
                bad_data("An entry is for a User, a Host, an IP Address or a Data Store, or for any of them.")
            }),
    }
}

/// How much the entity matters (`readCriticality`).
fn read_criticality(value: Option<&Value>) -> Result<&'static str, DbError> {
    CRITICALITIES
        .into_iter()
        .find(|criticality| value.and_then(Value::as_str) == Some(criticality))
        .ok_or_else(|| bad_data("Choose how much it matters: Low, High or Extreme."))
}

/// Refuses an entry the project has already, whatever its case (`assertNotListed`). One that Data
/// Security keeps for the same data store is no reason to refuse it: the new entry takes its
/// place.
async fn assert_not_listed(
    ctx: HookContext<'_>,
    project_id: &str,
    entity_type: Option<&str>,
    value: &str,
    except_id: Option<&str>,
) -> Result<(), DbError> {
    let listed = ctx
        .service
        .find_by(
            table("SecurityEntityCriticality")?,
            object([("projectId", json!(project_id))]),
            Some(&select(&[
                "_id",
                "version",
                "value",
                "entityType",
                "createdByActorType",
                "createdByUserId",
                "lastModifiedByActorType",
            ])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let wanted = value.to_lowercase();
    let (data_securitys, others): (Vec<&PgRow>, Vec<&PgRow>) = listed
        .rows
        .iter()
        .filter(|row| {
            text_of(row, "value").unwrap_or_default().to_lowercase() == wanted
                && id_of(row, "_id").as_deref() != except_id
        })
        .partition(|row| is_as_data_security_left_it(row));
    if others
        .iter()
        .any(|row| truthy_text_of(row, "entityType") == entity_type)
    {
        return Err(bad_data(format!("\"{value}\" is already in the list.")));
    }
    if entity_type.is_none_or(|kind| kind == ENTITY_DATA_STORE) {
        for entry in data_securitys {
            // As it was read or not at all: somebody may have made it theirs meanwhile.
            let as_read = ["_id", "version"].map(|column| (column, json!(entry.get(column))));
            let delete = DeleteBy::new(object(as_read), InteractionProps::root_no_hooks());
            ctx.service.delete_by(ctx.table, delete).await?;
        }
    }
    Ok(())
}

/// Whether a job of `key` waits on the worker queue. When that cannot be read none does, and who
/// asks for one says what keeps it from being queued.
async fn waits_already(postgres: Option<&PgPool>, key: &str) -> bool {
    let Some(pool) = postgres else {
        return false;
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "ou_jobs"
               WHERE "queue" = $1 AND "waiting_dedup_key" = $2 AND "status" = 'queued')"#,
    )
    .bind(QueueName::Worker.as_str())
    .bind(key)
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

/// Asks for the project's risk scores to be worked out again after `delay`: once, while that
/// waits (`queueSecurityEntityRiskRecompute`). The one that waits stays at its time, which another
/// ask would bring forward: it reads whatever is written until it runs.
pub(crate) async fn queue_risk_recompute(
    postgres: Option<&PgPool>,
    project_id: &str,
    delay: Duration,
) {
    let key = format!("security-entity-risk-recompute-{project_id}");
    if waits_already(postgres, &key).await {
        return;
    }
    let job = worker_job(
        SECURITY_ENTITY_RISK_RECOMPUTE_JOB,
        json!({ "projectId": project_id }),
        delay,
        Some(key),
    );
    let what = format!(
        "SecurityEntityRisk: could not queue the recompute of project {project_id}'s entity risk:"
    );
    enqueue(postgres, &job, &what).await;
}

/// The projects whose list a write changes.
struct Projects(BTreeSet<String>);

impl Projects {
    fn of(rows: &[PgRow]) -> CarryForward {
        let projects = rows.iter().filter_map(|row| id_of(row, "projectId"));
        CarryForward::new(Self(projects.collect()))
    }
}

/// Model hooks for `SecurityEntityCriticality` (`SecurityEntityCriticalityService`).
#[derive(Debug, Clone, Default)]
pub struct SecurityEntityCriticalityHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityEntityCriticalityHooks {
    /// The hooks, reaching `deps`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    async fn recompute(&self, project_id: &str) {
        queue_risk_recompute(self.deps.postgres.as_ref(), project_id, Duration::ZERO).await;
    }

    async fn recompute_all(&self, carried: &mut CarryForward) {
        if let Some(Projects(projects)) = carried.take::<Projects>() {
            for project_id in projects {
                self.recompute(&project_id).await;
            }
        }
    }
}

#[async_trait]
impl ModelHooks for SecurityEntityCriticalityHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let project_id = id_of(data, "projectId")
            .ok_or_else(|| bad_data("An entity criticality needs a project."))?;
        let value = read_value(data.get("value"))?;
        let entity_type = read_type(data.get("entityType"))?;
        let criticality = read_criticality(data.get("criticality"))?;
        assert_not_listed(ctx, &project_id, entity_type, &value, None).await?;
        data.insert("value".to_string(), json!(value));
        data.insert("entityType".to_string(), json!(entity_type));
        data.insert("criticality".to_string(), json!(criticality));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) = id_of(&created, "projectId") {
            self.recompute(&project_id).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        let value = match data.get("value") {
            Some(value) => Some(read_value(Some(value))?),
            None => None,
        };
        let entity_type = match data.get("entityType") {
            Some(kind) => Some(read_type(Some(kind))?),
            None => None,
        };
        if let Some(value) = &value {
            data.insert("value".to_string(), json!(value));
        }
        if let Some(entity_type) = entity_type {
            data.insert("entityType".to_string(), json!(entity_type));
        }
        if let Some(criticality) = data.get("criticality") {
            let criticality = read_criticality(Some(criticality))?;
            data.insert("criticality".to_string(), json!(criticality));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "projectId", "entityType", "value"]),
            )
            .await?;
        if value.is_some() || entity_type.is_some() {
            for row in &rows {
                let Some(project_id) = id_of(row, "projectId") else {
                    continue;
                };
                let written = match &value {
                    Some(value) => value.clone(),
                    None => read_value(row.get("value"))?,
                };
                let kind = entity_type.unwrap_or_else(|| truthy_text_of(row, "entityType"));
                let id = id_of(row, "_id");
                assert_not_listed(ctx, &project_id, kind, &written, id.as_deref()).await?;
            }
        }
        Ok(OnUpdate::with_carry_forward(update_by, Projects::of(&rows)))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.recompute_all(&mut on_update.carry_forward).await;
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
                &select(&["_id", "projectId"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(delete_by, Projects::of(&rows)))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.recompute_all(&mut on_delete.carry_forward).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_read_whole_or_refused() {
        assert!(matches!(read_value(Some(&json!(" db-** "))), Ok(value) if value == "db-*"));
        assert!(read_value(Some(&json!("  "))).is_err());
        assert!(read_value(Some(&json!("v".repeat(501)))).is_err());
        assert!(matches!(read_type(None), Ok(None)));
        assert!(matches!(read_type(Some(&json!(""))), Ok(None)));
        assert!(matches!(
            read_type(Some(&json!("Data Store"))),
            Ok(Some("Data Store"))
        ));
        assert!(read_type(Some(&json!("Process"))).is_err());
        assert!(matches!(
            read_criticality(Some(&json!("Extreme"))),
            Ok("Extreme")
        ));
        assert!(read_criticality(None).is_err());
    }
}
