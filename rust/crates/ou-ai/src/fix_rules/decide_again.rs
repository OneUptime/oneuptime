//! Decides again how to fix an open incident or alert that OneUptime AI left as it is, once what
//! kept it from it is there (Node's `onSubjectLinksChanged`, `onFixesTurnedOn` and
//! `onAgentConnected`): it was linked to nothing and is now about a cluster or a resource, Fixes
//! were off for one and were turned on, or the AI agent of one was missing and connected. What is
//! decided is what would be of a new record: the project's switches, the AI rules, the mode of
//! each cluster and resource and the most fixes a record gets all count.
//!
//! One record after another, each under the lock of a person's Try again, and only while its
//! newest decision still says what is so no longer. So two causes at the same time decide once,
//! and nothing is decided twice for one cause.

use std::time::Duration as StdDuration;

use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::PgRow;
use ou_model_hooks::resource_ai_access::fix_again::{
    decide_again, Cause, DecideFixesAgain, FixTarget,
};
use ou_model_hooks::resource_ai_access::readiness::{AGENT_NOT_CONNECTED, AGENT_OFFLINE};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use super::decision::{entry, Reason};
use super::try_again::retry_lock;
use super::{decide_and_record, is_product_off, subject_column, subject_of};
use crate::ai_rules::RuleEntity;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::subject::resolved_in_sql;
use crate::auto_remediation::target_access::{
    get_clusters_for_subject, get_resources_for_subject, get_status_for_cluster,
    get_status_for_resource, load_resource_row, TargetRemediationMode,
};
use crate::record_actions::writes_links_to_fix;

/// The most records decided about again because of one cause, those decided about last first
/// (`MAX_SUBJECTS_TRIED_AGAIN_WHEN_FIXES_TURN_ON`): Fixes turned on for a cluster that a hundred
/// open incidents are about do not start a hundred fixes.
const MAX_RECORDS: usize = 25;

/// How long a record's lock is waited for.
const LOCK_WAIT: StdDuration = StdDuration::from_secs(30);

/// Has the workers decide again about each of `ids`, incidents or alerts that `written` was
/// written to, that OneUptime AI had found linked to nothing, when it links them to something a
/// fix can act on (`onSubjectUpdated`). The links are saved by now, so a failure is logged.
pub async fn decide_again_after_linking(
    pool: &PgPool,
    entity: RuleEntity,
    written: &PgRow,
    ids: &[Uuid],
) {
    if !writes_links_to_fix(written) {
        return;
    }
    let linked = |id| match entity {
        RuleEntity::Incident => Cause::IncidentLinked(id),
        RuleEntity::Alert => Cause::AlertLinked(id),
    };
    match linked_to_nothing(pool, entity, ids).await {
        Ok(waiting) => {
            for (project_id, id) in waiting {
                decide_again(pool, project_id, linked(id)).await;
            }
        }
        Err(error) => {
            tracing::error!(?ids, %error, "AI: could not read whether a record that was linked waited for it");
        }
    }
}

/// Those of `ids` whose newest decision says that they are linked to nothing, with their
/// projects.
async fn linked_to_nothing(
    pool: &PgPool,
    entity: RuleEntity,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let column = subject_column(entity);
    sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT newest."projectId", newest."id"
             FROM (SELECT DISTINCT ON ({column}) {column} AS "id", "projectId", "entries"
                     FROM "AutoRemediationDecision"
                    WHERE {column} = ANY($1) AND "stage" = 'Evaluated' AND "deletedAt" IS NULL
                    ORDER BY {column}, "createdAt" DESC) newest
            WHERE newest."entries" @> $2"#
    )))
    .bind(ids)
    .bind(says_linked_to_nothing())
    .fetch_all(pool)
    .await
}

/// Decides again about the records that waited for what `job` says happened, and answers about how
/// many. One that cannot be decided about holds up no other; the error names it.
pub async fn decide_fixes_again(
    pool: &PgPool,
    locks: &Semaphore,
    job: DecideFixesAgain,
) -> Result<usize, String> {
    let DecideFixesAgain { project_id, cause } = job;
    let records = match cause {
        Cause::IncidentLinked(id) => vec![(RuleEntity::Incident, id)],
        Cause::AlertLinked(id) => vec![(RuleEntity::Alert, id)],
        Cause::FixesTurnedOn(_) | Cause::AgentConnected(_) => waiting_for(pool, project_id, cause)
            .await
            .map_err(|error| {
                format!("could not read which incidents and alerts wait for it: {error}")
            })?,
    };
    let (mut decided, mut failed) = (0, Vec::new());
    for (entity, id) in records {
        let record = Waiting {
            pool,
            project_id,
            entity,
            id,
            cause,
        };
        match record.decide_again(locks).await {
            Ok(has_decided) => decided += usize::from(has_decided),
            Err(error) => failed.push(format!("{} {id}: {error}", entity.name())),
        }
    }
    if failed.is_empty() {
        Ok(decided)
    } else {
        Err(format!(
            "could not decide again about {}",
            failed.join("; ")
        ))
    }
}

/// The open incidents and alerts of the project whose newest decision says what `cause` changed,
/// the one decided about last first, at most [`MAX_RECORDS`].
async fn waiting_for(
    pool: &PgPool,
    project_id: Uuid,
    cause: Cause,
) -> Result<Vec<(RuleEntity, Uuid)>, sqlx::Error> {
    let mut waiting: Vec<(DateTime<Utc>, RuleEntity, Uuid)> = Vec::new();
    for entity in [RuleEntity::Incident, RuleEntity::Alert] {
        let (record, column) = (entity.name(), subject_column(entity));
        let is_resolved = resolved_in_sql(entity);
        let rows: Vec<(DateTime<Utc>, Uuid)> = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT decision."createdAt", record."_id"
                 FROM "AutoRemediationDecision" decision
                INNER JOIN "{record}" record
                   ON record."_id" = decision.{column} AND record."projectId" = $1
                  AND record."deletedAt" IS NULL
                WHERE decision."projectId" = $1 AND decision."stage" = 'Evaluated'
                  AND decision."deletedAt" IS NULL AND decision."entries" @> ANY($2)
                  AND NOT EXISTS (
                      SELECT 1 FROM "AutoRemediationDecision" newer
                       WHERE newer.{column} = decision.{column} AND newer."stage" = 'Evaluated'
                         AND newer."deletedAt" IS NULL
                         AND newer."createdAt" > decision."createdAt")
                  AND NOT {is_resolved}
                ORDER BY decision."createdAt" DESC
                LIMIT $3"#
        )))
        .bind(project_id)
        .bind(says(cause))
        .bind(i64::try_from(MAX_RECORDS).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await?;
        waiting.extend(rows.into_iter().map(|(at, id)| (at, entity, id)));
    }
    waiting.sort_by_key(|(at, _, _)| std::cmp::Reverse(*at));
    waiting.truncate(MAX_RECORDS);
    Ok(waiting
        .into_iter()
        .map(|(_, entity, id)| (entity, id))
        .collect())
}

/// What a decision holds that says its record is linked to nothing (`isLinkedToNothing`).
fn says_linked_to_nothing() -> Value {
    json!([
        entry(Reason::ClusterNoneLinked),
        entry(Reason::ResourceNoneLinked)
    ])
}

/// What a decision holds that says what `cause` changed: all the entries of one of these.
fn says(cause: Cause) -> Vec<Value> {
    // An entry about `target`, for a cluster's reason or a resource's.
    let about = |target, of_cluster, of_resource| {
        let (reason, field) = match target {
            FixTarget::KubernetesCluster(_) => (of_cluster, "kubernetesClusterId"),
            FixTarget::Resource(_) => (of_resource, "resourceId"),
        };
        let mut entry = entry(reason);
        entry.insert(field.to_string(), json!(target.id()));
        entry
    };
    match cause {
        Cause::IncidentLinked(_) | Cause::AlertLinked(_) => vec![says_linked_to_nothing()],
        Cause::FixesTurnedOn(target) => {
            let is_off = about(target, Reason::ClusterFixesOff, Reason::ResourceFixesOff);
            vec![json!([is_off])]
        }
        Cause::AgentConnected(target) => [AGENT_NOT_CONNECTED, AGENT_OFFLINE]
            .into_iter()
            .map(|gap| {
                let mut not_ready =
                    about(target, Reason::ClusterNotReady, Reason::ResourceNotReady);
                not_ready.insert("gaps".to_string(), json!([{ "code": gap }]));
                json!([not_ready])
            })
            .collect(),
    }
}

/// A record OneUptime AI left as it is, and what happened since.
struct Waiting<'p> {
    pool: &'p PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
    cause: Cause,
}

impl Waiting<'_> {
    /// Decides about it, if it still waits for the cause; whether it did. It is asked again once
    /// the lock is held (`decideAgainUnderRetryLock`): another cause, or a person, may have had it
    /// decided meanwhile. Without the lock nothing is decided.
    async fn decide_again(&self, locks: &Semaphore) -> Result<bool, String> {
        if !self.still_waits().await? {
            return Ok(false);
        }
        let held = locks
            .lock(retry_lock(self.id, LOCK_WAIT))
            .await
            .map_err(|error| format!("could not take its lock: {error}"))?;
        let has_decided = match self.still_waits().await {
            Ok(true) => decide_and_record(self.pool, self.project_id, self.entity, self.id)
                .await
                .map(|_| true),
            waits => waits,
        };
        if let Err(error) = locks.release(&held).await {
            tracing::error!(project_id = %self.project_id, record_id = %self.id, %error, "AI: could not release the lock of a record that was decided about again");
        }
        has_decided
    }

    /// Whether it waits for the cause: its newest decision says what is so no longer, and it is
    /// open. Nothing is decided about a record of a product that the server has switched off.
    async fn still_waits(&self) -> Result<bool, String> {
        let failed = |error: sqlx::Error| format!("could not read whether it still waits: {error}");
        let Some(entries) = self.said().await.map_err(failed)? else {
            return Ok(false);
        };
        if !self.is_so_no_longer(&entries).await.map_err(failed)? {
            return Ok(false);
        }
        let subject = subject_of(self.entity, self.id);
        if subject.is_resolved(self.pool).await.map_err(failed)? {
            return Ok(false);
        }
        Ok(!is_product_off(self.pool, self.entity).await)
    }

    /// The entries of its newest decision, when they say what the cause changed.
    async fn said(&self) -> Result<Option<Value>, sqlx::Error> {
        let column = subject_column(self.entity);
        sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT newest."entries"
                 FROM (SELECT "entries" FROM "AutoRemediationDecision"
                        WHERE {column} = $1 AND "projectId" = $2 AND "stage" = 'Evaluated'
                          AND "deletedAt" IS NULL
                        ORDER BY "createdAt" DESC LIMIT 1) newest
                WHERE newest."entries" @> ANY($3)"#
        )))
        .bind(self.id)
        .bind(self.project_id)
        .bind(says(self.cause))
        .fetch_optional(self.pool)
        .await
    }

    /// Whether what `entries` say, which the cause changed, is so no longer, read afresh.
    async fn is_so_no_longer(&self, entries: &Value) -> Result<bool, sqlx::Error> {
        let (pool, project_id) = (self.pool, self.project_id);
        let is_on = |mode: TargetRemediationMode| mode != TargetRemediationMode::Disabled;
        match self.cause {
            Cause::IncidentLinked(_) | Cause::AlertLinked(_) => self.is_linked().await,
            Cause::FixesTurnedOn(FixTarget::KubernetesCluster(id)) => {
                let cluster = get_status_for_cluster(pool, project_id, id, None).await?;
                Ok(cluster.is_some_and(|cluster| is_on(cluster.remediation_mode)))
            }
            Cause::FixesTurnedOn(FixTarget::Resource(id)) => {
                let Some(kind) = kind_in(entries, id) else {
                    return Ok(false);
                };
                let unarchived = load_resource_row(pool, project_id, kind, id, true).await?;
                Ok(!kind.is_read_only()
                    && unarchived.is_some_and(|resource| is_on(resource.ai_remediation_mode)))
            }
            Cause::AgentConnected(target) => {
                let gaps = match target {
                    FixTarget::KubernetesCluster(id) => {
                        let cluster = get_status_for_cluster(pool, project_id, id, None).await?;
                        cluster.map(|cluster| cluster.gaps)
                    }
                    FixTarget::Resource(id) => match kind_in(entries, id) {
                        Some(kind) => get_status_for_resource(pool, project_id, kind, id, None)
                            .await?
                            .map(|resource| resource.gaps),
                        None => None,
                    },
                };
                Ok(gaps.is_some_and(|gaps| {
                    !gaps
                        .iter()
                        .any(|gap| [AGENT_NOT_CONNECTED, AGENT_OFFLINE].contains(&gap.code))
                }))
            }
        }
    }

    /// Whether it is about a cluster or a resource that OneUptime AI can reach.
    async fn is_linked(&self) -> Result<bool, sqlx::Error> {
        let (pool, project_id) = (self.pool, self.project_id);
        let subject = subject_of(self.entity, self.id);
        let clusters = get_clusters_for_subject(pool, project_id, subject).await?;
        if !clusters.is_empty() {
            return Ok(true);
        }
        let resources = get_resources_for_subject(pool, project_id, subject).await?;
        Ok(!resources.is_empty())
    }
}

/// The kind of the resource `id`, as the entry about it says.
fn kind_in(entries: &Value, id: Uuid) -> Option<AiResourceType> {
    let id = json!(id);
    let entry = entries
        .as_array()?
        .iter()
        .find(|entry| entry.get("resourceId") == Some(&id))?;
    AiResourceType::from_value(entry.get("resourceType")?.as_str()?)
}
