//! An incident is investigated once more when an alert opens on its infrastructure (Node's
//! `IncidentFollowUpCheck`, #17972).
//!
//! OneUptime AI investigates an incident the moment it is declared, often minutes before the
//! signals that explain it: a host's CPU alert needs some minutes of metrics. When such an alert
//! opens on a host, a cluster, a database or a service of the incident within half an hour of it,
//! after the investigation read what there was, and the incident is still open, OneUptime AI
//! checks the incident again with that alert in hand, and the report opens with why.
//!
//! It is asked when an alert opens ([`check_incidents_again`]) and when an incident's
//! investigation has ended ([`after_investigation`]), for an alert that opened while it ran. The
//! switches and limits of a new investigation hold for it, and it runs on the LLM provider of the
//! first one; only the wait between two investigations of one monitor does not hold it, since it
//! is the same incident. An incident is checked again once, and the check releases no fix: the
//! first investigation did.
//!
//! Everyone who may see the incident reads which alert it was, so an alert that one of them may
//! not read has nothing checked again.

mod words;

#[cfg(test)]
mod words_tests;

pub(crate) use words::{WhyAgain, CHECKED_AGAIN};

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::read_audience_reader::{
    for_subject, read_readable_ids, ReadAudienceOptions, ReadAudienceSubject,
};
use ou_db_pg::{
    DbError, FindBy, InteractionProps, PgRow, PgService, PgServiceConfig, ReadAudience,
    SqlxPgExecutor,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use crate::ai_memory::{any_of, id_at, select_of, time_at, MemorySubjectKind};
use crate::ai_rules::RuleEntity;
use crate::investigation::{InvestigationServices, InvestigationToRun};
use crate::investigation_context::iso;
use crate::investigation_context::linked_infrastructure::{
    every_resource_of, select_resources, LinkedResource,
};
use crate::investigation_engine::{ActivityEvent, RunActivity};
use crate::investigation_start::{Admission, InvestigationStarter, InvestigationToQueue};
use crate::service::ProjectLlm;

/// How long after an incident an alert on its infrastructure has it checked again. For an
/// incident whose investigation an AI rule made wait, how long after that investigation was
/// finished: it read the alerts that opened during the wait.
const WINDOW_MINUTES: i32 = 30;

/// The most incidents that one alert has checked again.
const MAX_INCIDENTS: usize = 5;

/// The open incidents of a project that an alert which opened at `$2` comes after, newest first:
/// within the window, and after their investigation - the first one, and finished - read what
/// there was. `$4` is the one incident that is asked about, when only one is.
const DUE_INCIDENTS: &str = r#"
WITH candidate AS (
    SELECT "_id" FROM "Incident"
     WHERE "projectId" = $1 AND "createdAt" BETWEEN $2::timestamptz - make_interval(mins => $3) AND $2
    UNION
    SELECT "triggeredByIncidentId" FROM "AIRun"
     WHERE "projectId" = $1 AND "ruleWaitMinutes" IS NOT NULL AND "deletedAt" IS NULL
       AND "completedAt" >= $2 - make_interval(mins => $3)
)
SELECT incident."_id", run."monitorId", run."llmProviderId"
  FROM candidate
  JOIN "Incident" incident ON incident."_id" = candidate."_id"
  JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
 CROSS JOIN LATERAL (
        SELECT * FROM "AIRun" latest
         WHERE latest."triggeredByIncidentId" = incident."_id"
           AND latest."runType" = 'Investigation' AND latest."deletedAt" IS NULL
         ORDER BY latest."createdAt" DESC LIMIT 1) run
 WHERE incident."projectId" = $1 AND incident."deletedAt" IS NULL
   AND ($4::uuid IS NULL OR incident."_id" = $4)
   AND incident."createdAt" <= $2
   AND GREATEST(incident."createdAt", CASE WHEN run."ruleWaitMinutes" > 0 THEN run."completedAt" END)
         >= $2 - make_interval(mins => $3)
   AND state."isResolvedState" IS NOT TRUE
   AND state."order" < ALL (
        SELECT resolved."order" FROM "IncidentState" resolved
         WHERE resolved."projectId" = $1 AND resolved."isResolvedState"
           AND resolved."deletedAt" IS NULL)
   AND run."status" = 'Completed' AND COALESCE(run."startedAt", run."createdAt") < $2
   AND NOT EXISTS (
        SELECT 1 FROM "AIRun" again
         WHERE again."triggeredByIncidentId" = incident."_id"
           AND again."runType" = 'Investigation' AND again."followUpForAlertId" IS NOT NULL
           AND again."deletedAt" IS NULL)
 ORDER BY incident."createdAt" DESC, incident."_id""#;

/// An incident to check again, and what its investigation ran on.
#[derive(Debug, Clone, Copy)]
struct DueIncident {
    id: Uuid,
    monitor_id: Option<Uuid>,
    llm_provider_id: Option<Uuid>,
}

/// An alert that opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OpenedAlert {
    pub(crate) id: Uuid,
    pub(crate) at: DateTime<Utc>,
}

/// Checks the open incidents on the infrastructure of the alert `alert_id`, which just opened,
/// again where OneUptime AI investigated them without it (`onAlertOpened`): the runs queued.
/// Asked once more, it queues nothing twice.
///
/// # Errors
///
/// When it could not be told whether an incident is to be checked again, or a run not be queued.
pub async fn check_incidents_again(
    pool: &PgPool,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Vec<Uuid>, String> {
    let starter = InvestigationStarter {
        pool,
        project_llm,
        server_products: None,
    };
    let opened_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "createdAt" FROM "Alert"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
              AND "isPrivate" IS NOT TRUE"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("could not read the alert: {error}"))?;
    let Some(at) = opened_at else {
        return Ok(Vec::new());
    };
    let alert = OpenedAlert { id: alert_id, at };
    let due = due_incidents(pool, project_id, at, None)
        .await
        .map_err(|error| format!("could not read the incidents to check again: {error}"))?;
    if due.is_empty() {
        return Ok(Vec::new());
    }
    let db = service(pool);
    let on_its_infrastructure = async {
        let read = LinkedRecord::read(&db, MemorySubjectKind::Alert, project_id, alert_id).await?;
        match read {
            Some(alert) => linked_to(&db, project_id, due, &alert.resources).await,
            None => Ok(Vec::new()),
        }
    };
    let incidents = on_its_infrastructure
        .await
        .map_err(|error| format!("could not read what the alert is on: {error}"))?;
    let mut queued = Vec::new();
    for incident in incidents {
        let is_read_by_all = async {
            let readers = readers_of(pool, project_id, incident.id).await?;
            is_read_by_all_readers(&db, alert_id, &readers).await
        };
        if is_read_by_all.await.map_err(readers_unknown)? {
            queued.extend(check_again(&starter, project_id, incident, alert).await?);
        }
    }
    Ok(queued)
}

/// Why the run checks its incident again, which its activity says first. None for a first
/// investigation, nor when it cannot be read: the run then checks the incident as a first one.
pub(crate) async fn why_again(
    pool: &PgPool,
    run: &InvestigationToRun,
    activity: &RunActivity,
) -> Option<WhyAgain> {
    if run.subject_kind != "incident" {
        return None;
    }
    let read = WhyAgain::of_run(pool, run.project_id, run.subject_id, run.run_id).await;
    let again = read.unwrap_or_else(|error| {
        tracing::error!(run_id = %run.run_id, "AI: could not read why an incident is checked again; checking it as a first investigation does: {error}");
        None
    })?;
    activity
        .emit(ActivityEvent {
            event_type: "ProgressLog",
            result_summary: Some(again.activity()),
            ..ActivityEvent::default()
        })
        .await;
    Some(again)
}

/// Has the incident of a run that is over checked again when an alert opened on its
/// infrastructure while the run read.
pub(crate) async fn check_again_if_due(
    services: &InvestigationServices,
    project_id: Uuid,
    run_id: Uuid,
) {
    let starter = InvestigationStarter {
        pool: &services.pool,
        project_llm: services.project_llm.as_deref(),
        server_products: None,
    };
    if let Err(error) = after_investigation(&starter, project_id, run_id).await {
        tracing::error!(%run_id, "AI: could not tell whether an incident is to be checked again: {error}");
    }
}

/// Checks the incident of the investigation `run_id`, which has ended, again when an alert opened
/// on its infrastructure while that ran (`onInvestigationSettled`): the run queued, if one was.
async fn after_investigation(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    run_id: Uuid,
) -> Result<Option<Uuid>, String> {
    let pool = starter.pool;
    let ended: Option<(Uuid, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT incident."_id", COALESCE(run."startedAt", run."createdAt"),
                  GREATEST(incident."createdAt",
                           CASE WHEN run."ruleWaitMinutes" > 0 THEN run."completedAt" END)
                    + make_interval(mins => $3)
             FROM "AIRun" run
             JOIN "Incident" incident ON incident."_id" = run."triggeredByIncidentId"
            WHERE run."_id" = $1 AND run."projectId" = $2 AND run."runType" = 'Investigation'
              AND run."status" = 'Completed' AND run."followUpForAlertId" IS NULL
              AND run."deletedAt" IS NULL AND incident."deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(WINDOW_MINUTES)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("could not read the investigation: {error}"))?;
    let Some((incident_id, read_at, until)) = ended.filter(|(_, read_at, until)| read_at < until)
    else {
        return Ok(None);
    };
    let opened_since = async {
        let db = service(pool);
        let kind = MemorySubjectKind::Incident;
        let Some(incident) = LinkedRecord::read(&db, kind, project_id, incident_id).await? else {
            return Ok(None);
        };
        if incident.resources.is_empty() {
            return Ok(None);
        }
        let readers = readers_of(pool, project_id, incident_id).await?;
        let between = json!({
            "_type": "InBetween", "startValue": iso(read_at), "endValue": iso(until),
            "includesEnd": true,
        });
        first_alert_on(&db, project_id, &incident.resources, between, &readers).await
    };
    let alert = opened_since.await.map_err(|error: DbError| {
        format!("could not read the alerts on the incident's infrastructure: {error}")
    })?;
    let Some(alert) = alert else {
        return Ok(None);
    };
    let due = due_incidents(pool, project_id, alert.at, Some(incident_id))
        .await
        .map_err(|error| format!("could not read the incident to check again: {error}"))?;
    match due.first() {
        Some(incident) => check_again(starter, project_id, *incident, alert).await,
        None => Ok(None),
    }
}

/// Whether `alert_opened_at` still has the incident checked again: asked under the lock that every
/// start of its investigations takes, so that two alerts at once start one check.
pub(crate) async fn is_due(
    db: impl PgExecutor<'_>,
    project_id: Uuid,
    incident_id: Uuid,
    alert_opened_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let due = due_incidents(db, project_id, alert_opened_at, Some(incident_id)).await?;
    Ok(!due.is_empty())
}

/// [`DUE_INCIDENTS`] of an alert that opened at `opened_at`; of `only` that incident, when given.
async fn due_incidents(
    db: impl PgExecutor<'_>,
    project_id: Uuid,
    opened_at: DateTime<Utc>,
    only: Option<Uuid>,
) -> Result<Vec<DueIncident>, sqlx::Error> {
    let due: Vec<(Uuid, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(DUE_INCIDENTS)
        .bind(project_id)
        .bind(opened_at)
        .bind(WINDOW_MINUTES)
        .bind(only)
        .fetch_all(db)
        .await?;
    Ok(due
        .into_iter()
        .map(|(id, monitor_id, llm_provider_id)| DueIncident {
            id,
            monitor_id,
            llm_provider_id,
        })
        .collect())
}

/// Queues the second look at `incident` for `alert`: its run, unless the project's switches or
/// limits say no, or another alert was first (`enqueueIfDue`).
async fn check_again(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    incident: DueIncident,
    alert: OpenedAlert,
) -> Result<Option<Uuid>, String> {
    let run = InvestigationToQueue {
        project_id,
        entity: RuleEntity::Incident,
        subject_id: incident.id,
        // A second look at the incident, with the provider of the first.
        llm_provider_id: incident.llm_provider_id,
        monitor_id: incident.monitor_id,
        rule_wait_minutes: None,
        admission: Admission::AgainFor(alert),
    };
    let run_id = starter.enqueue_second_look(run).await?;
    if let Some(run_id) = run_id {
        tracing::debug!(
            incident_id = %incident.id, alert_id = %alert.id, %run_id,
            "AI: checking an incident again after an alert opened on its infrastructure"
        );
    }
    Ok(run_id)
}

/// An incident or an alert, and the infrastructure it is linked to.
struct LinkedRecord {
    row: PgRow,
    created_at: DateTime<Utc>,
    resources: Vec<LinkedResource>,
}

impl LinkedRecord {
    /// The record as OneUptime itself reads it; none when it is gone.
    async fn read(
        db: &PgService,
        kind: MemorySubjectKind,
        project_id: Uuid,
        id: Uuid,
    ) -> Result<Option<Self>, DbError> {
        let columns: &[&str] = match kind {
            MemorySubjectKind::Incident => &["projectId", "createdAt"],
            MemorySubjectKind::Alert => &[
                "projectId",
                "createdAt",
                "isPrivate",
                "title",
                "alertNumber",
                "alertNumberWithPrefix",
                "rootCause",
            ],
        };
        let mut select = select_of(columns);
        if kind == MemorySubjectKind::Alert {
            select.insert("alertSeverity".to_string(), json!({ "name": true }));
        }
        select_resources(&mut select);
        let row = db
            .find_one_by_id(
                table_of(kind)?,
                id,
                Some(&select),
                &InteractionProps::root(),
            )
            .await?;
        let Some(row) = row.filter(|row| id_at(row, "projectId") == Some(project_id)) else {
            return Ok(None);
        };
        Ok(time_at(&row, "createdAt").map(|created_at| Self {
            created_at,
            resources: every_resource_of(&row, project_id),
            row,
        }))
    }

    fn is_private(&self) -> bool {
        self.row.get("isPrivate") == Some(&Value::Bool(true))
    }

    /// Whether it is linked to `resource`.
    fn is_on(&self, resource: &LinkedResource) -> bool {
        self.resources
            .iter()
            .any(|own| own.id == resource.id && own.kind.relation == resource.kind.relation)
    }
}

/// Those of `incidents` that are linked to any of `resources`, as many as one alert has checked
/// again.
async fn linked_to(
    db: &PgService,
    project_id: Uuid,
    mut incidents: Vec<DueIncident>,
    resources: &[LinkedResource],
) -> Result<Vec<DueIncident>, DbError> {
    let ids: Vec<Uuid> = incidents.iter().map(|incident| incident.id).collect();
    let mut linked: HashSet<Uuid> = HashSet::new();
    for (relation, resource_ids) in by_relation(resources) {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        query.insert("_id".to_string(), any_of(&ids));
        query.insert(relation.to_string(), any_of(&resource_ids));
        let mut find = FindBy::new(query, InteractionProps::root());
        find.select = Some(select_of(&["_id"]));
        find.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let found = db
            .find_with(table_of(MemorySubjectKind::Incident)?, find)
            .await?;
        linked.extend(found.rows.iter().filter_map(|row| id_at(row, "_id")));
    }
    incidents.retain(|incident| linked.contains(&incident.id));
    incidents.truncate(MAX_INCIDENTS);
    Ok(incidents)
}

/// The first alert that opened on any of `resources` `between` two moments, of those that all of
/// `readers` may read (`findFirstNewAlert`).
async fn first_alert_on(
    db: &PgService,
    project_id: Uuid,
    resources: &[LinkedResource],
    between: Value,
    readers: &ReadAudience,
) -> Result<Option<OpenedAlert>, DbError> {
    let mut first: Option<OpenedAlert> = None;
    for (relation, resource_ids) in by_relation(resources) {
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        query.insert(relation.to_string(), any_of(&resource_ids));
        query.insert("createdAt".to_string(), between.clone());
        // A private one is left out, also where the incident names it.
        query.insert(
            "isPrivate".to_string(),
            json!({ "_type": "NotEqualOrNull", "value": true }),
        );
        let mut find = readers.find_by(query);
        find.select = Some(select_of(&["_id", "createdAt"]));
        find.sort = json!({ "createdAt": "ASC" }).as_object().cloned();
        find.limit = 1;
        let found = db
            .find_with(table_of(MemorySubjectKind::Alert)?, find)
            .await?;
        for row in &found.rows {
            let (Some(id), Some(at)) = (id_at(row, "_id"), time_at(row, "createdAt")) else {
                continue;
            };
            if first.is_none_or(|first| at < first.at) {
                first = Some(OpenedAlert { id, at });
            }
        }
    }
    Ok(first)
}

/// The ids of `resources`, by what a record lists them under.
fn by_relation(resources: &[LinkedResource]) -> Vec<(&'static str, Vec<Uuid>)> {
    let mut lists: Vec<(&'static str, Vec<Uuid>)> = Vec::new();
    for resource in resources {
        let relation = resource.kind.relation;
        match lists.iter_mut().find(|(listed, _)| *listed == relation) {
            Some((_, ids)) => ids.push(resource.id),
            None => lists.push((relation, vec![resource.id])),
        }
    }
    lists
}

/// Everyone who may see the incident: they read which alert had it checked again.
async fn readers_of(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<ReadAudience, DbError> {
    let subject = ReadAudienceSubject {
        project_id,
        incident_id: Some(incident_id),
        ..ReadAudienceSubject::default()
    };
    let options = ReadAudienceOptions {
        with_telemetry: false,
        ..ReadAudienceOptions::default()
    };
    for_subject(pool, &subject, options).await
}

/// Whether every one of `readers` may read the alert (`isAlertReadByIncidentReaders`).
async fn is_read_by_all_readers(
    db: &PgService,
    alert_id: Uuid,
    readers: &ReadAudience,
) -> Result<bool, DbError> {
    let id = alert_id.to_string();
    let table = MemorySubjectKind::Alert;
    let readable =
        read_readable_ids(db, name_of(table), std::slice::from_ref(&id), readers).await?;
    Ok(readable.contains(&id))
}

fn readers_unknown(error: DbError) -> String {
    format!("could not tell who may read the alert: {error}")
}

fn name_of(kind: MemorySubjectKind) -> &'static str {
    match kind {
        MemorySubjectKind::Incident => "Incident",
        MemorySubjectKind::Alert => "Alert",
    }
}

fn table_of(kind: MemorySubjectKind) -> Result<&'static PgTableDescriptor, DbError> {
    let name = name_of(kind);
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// The project's records, as OneUptime AI reads them.
fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::without_key(),
    )
}
