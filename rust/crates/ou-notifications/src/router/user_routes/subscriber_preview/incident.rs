//! What a notification tells of its incident: of one that exists as the database has it, and of
//! one that is being declared as the form has it, with what declaring it will add.

use chrono::{DateTime, Utc};
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, PgHookRegistry, PgService,
};
use ou_markdown::description_for_visitors;
use ou_model_hooks::wave4_defaults_and_checks::register_wave4_hooks;
use ou_model_hooks::ModelHookDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::custom_fields::CustomFields;
use super::database;
use super::request::IncidentDraft;
use crate::subscriber_messages::is_over_condition;

/// A severity or a state, and the colour the project gave it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Named {
    pub(super) name: String,
    pub(super) color: String,
}

/// A public note as it is posted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Note {
    /// In Markdown.
    pub(super) text: String,
    pub(super) posted_at: DateTime<Utc>,
}

/// What the emails about an incident are filled with.
#[derive(Debug, Clone, Default)]
pub(super) struct Incident {
    /// None before it is declared.
    pub(super) id: Option<Uuid>,
    pub(super) title: String,
    /// In Markdown.
    pub(super) description: String,
    /// The name of its state, which only a note's email names.
    pub(super) state: String,
    /// That state, of one that is declared when it is over: its email says so.
    pub(super) over: Option<Named>,
    pub(super) severity: Named,
    /// The names of its labels, in their order.
    pub(super) labels: Vec<String>,
    pub(super) custom_fields: CustomFields,
    /// The note the notification is about, when it is about one.
    pub(super) note: Option<Note>,
}

impl Incident {
    /// An incident that is being declared, once what it names is found to be the project's and
    /// its values to fit their fields.
    pub(super) async fn of_draft(
        pool: &PgPool,
        service: &PgService,
        project_id: Uuid,
        props: &InteractionProps,
        draft: &IncidentDraft,
    ) -> Result<Self, DbError> {
        let severity = match draft.severity_id {
            Some(id) => severity(pool, project_id, id).await?,
            None => Named::default(),
        };
        let over = match draft.state_id {
            Some(id) => state_if_over(pool, project_id, id).await?,
            None => None,
        };
        let labels = labels(pool, project_id, &draft.label_ids).await?;
        let stored = values_when_declared(service, project_id, props, draft).await?;
        Ok(Self {
            title: draft.title.clone(),
            description: description_for_visitors(Some(&draft.description)),
            over,
            severity,
            labels,
            custom_fields: CustomFields::read(pool, project_id, &stored).await?,
            ..Self::default()
        })
    }

    /// An incident that exists, read as OneUptime: the caller has been found to read it.
    pub(super) async fn stored(pool: &PgPool, project_id: Uuid, id: Uuid) -> Result<Self, DbError> {
        let row = sqlx::query(
            r#"SELECT COALESCE(i."title", '') AS "title", i."description",
                      i."customFields",
                      COALESCE(state."name", '') AS "state",
                      COALESCE(severity."name", '') AS "severity",
                      COALESCE(severity."color", '') AS "severityColor"
               FROM "Incident" i
               LEFT JOIN "IncidentState" state
                 ON state."_id" = i."currentIncidentStateId" AND state."deletedAt" IS NULL
               LEFT JOIN "IncidentSeverity" severity
                 ON severity."_id" = i."incidentSeverityId" AND severity."deletedAt" IS NULL
               WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(database)?
        // Deleted since the caller was found to read it.
        .ok_or_else(|| DbError::NotFound("Incident not found".to_owned()))?;
        let labels = sqlx::query_scalar(
            r#"SELECT label."name"
               FROM "IncidentLabel" its
               JOIN "Label" label ON label."_id" = its."labelId" AND label."deletedAt" IS NULL
               WHERE its."incidentId" = $1
               ORDER BY label."name" ASC"#,
        )
        .bind(id)
        .fetch_all(pool)
        .await
        .map_err(database)?;
        let text = |column: &str| row.try_get::<String, _>(column).map_err(database);
        let description: Option<String> = row.try_get("description").map_err(database)?;
        let stored: Option<Value> = row.try_get("customFields").map_err(database)?;
        let stored = stored.as_ref().and_then(Value::as_object);
        Ok(Self {
            id: Some(id),
            title: text("title")?,
            description: description_for_visitors(description.as_deref()),
            state: text("state")?,
            over: None,
            severity: Named {
                name: text("severity")?,
                color: text("severityColor")?,
            },
            labels,
            custom_fields: CustomFields::read(pool, project_id, stored.unwrap_or(&Map::new()))
                .await?,
            note: None,
        })
    }
}

async fn severity(pool: &PgPool, project_id: Uuid, id: Uuid) -> Result<Named, DbError> {
    let severity: Option<(String, String)> = sqlx::query_as(
        r#"SELECT COALESCE("name", ''), COALESCE("color", '') FROM "IncidentSeverity"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(database)?;
    let (name, color) = severity.ok_or_else(|| {
        DbError::BadData("This incident severity was not found in this project.".to_owned())
    })?;
    Ok(Named { name, color })
}

/// The state `id`, when an incident in it is over.
async fn state_if_over(
    pool: &PgPool,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<Named>, DbError> {
    let is_over = is_over_condition("state");
    let sql = format!(
        r#"SELECT COALESCE(state."name", ''), COALESCE(state."color", ''), {is_over}
           FROM "IncidentState" state
           WHERE state."_id" = $1 AND state."projectId" = $2 AND state."deletedAt" IS NULL"#
    );
    let state: Option<(String, String, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(database)?;
    let (name, color, is_over) = state.ok_or_else(|| {
        DbError::BadData("This incident state was not found in this project.".to_owned())
    })?;
    Ok(is_over.then_some(Named { name, color }))
}

async fn labels(pool: &PgPool, project_id: Uuid, ids: &[Uuid]) -> Result<Vec<String>, DbError> {
    let names: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Label"
           WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "name" ASC"#,
    )
    .bind(ids)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(database)?;
    if names.len() != ids.len() {
        return Err(DbError::BadData(
            "One or more of these labels were not found in this project.".to_owned(),
        ));
    }
    Ok(names)
}

/// The custom field values the incident will be stored with: the form's, refused with why when
/// one does not fit its field, and those a field takes from the incident's monitors. What
/// declares an incident through the API does both, so this asks the same hook, in its order.
async fn values_when_declared(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    draft: &IncidentDraft,
) -> Result<Map<String, Value>, DbError> {
    let missing = || DbError::Database("Incident custom field checks missing".to_owned());
    let mut registry = PgHookRegistry::new();
    register_wave4_hooks(&mut registry, &ModelHookDeps::default())
        .map_err(|error| DbError::Database(error.to_string()))?;
    let checks = registry.get("Incident").ok_or_else(missing)?;
    let context = HookContext {
        service,
        table: find_table("Incident").ok_or_else(missing)?,
    };
    let monitors: Vec<Value> = draft
        .monitor_ids
        .iter()
        .map(|id| json!({ "_id": id }))
        .collect();
    let incident = Map::from_iter([
        ("projectId".to_owned(), json!(project_id)),
        ("customFields".to_owned(), json!(draft.custom_fields)),
        ("monitors".to_owned(), Value::Array(monitors)),
    ]);
    let mut create_by = CreateBy::new(incident, props.clone());
    checks
        .check_create_before_references(context, &mut create_by)
        .await?;
    let checked = checks.on_before_create(context, create_by).await?;
    Ok(match checked.create_by.data.get("customFields") {
        Some(Value::Object(values)) => values.clone(),
        _ => Map::new(),
    })
}
