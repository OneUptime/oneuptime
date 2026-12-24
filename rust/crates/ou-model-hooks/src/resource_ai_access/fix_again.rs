//! Has OneUptime AI decide again how to fix the open incidents and alerts it left as they are,
//! once what kept it from them is there: somebody linked one to what it is about, Fixes were
//! turned on for a Kubernetes cluster or a resource, or its AI agent connected.
//!
//! A job of the workers decides (`ou_ai::decide_fixes_again`): nobody who saves a setting, and no
//! agent that registers, waits for it, and a server that restarts meanwhile does not lose it.

use super::settings::{self, Place};
use ou_db_pg::PgRow;
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

/// The job. The app runs it.
pub const DECIDE_FIXES_AGAIN_JOB: &str = "AutoRemediation:DecideAgain";

/// What OneUptime AI fixes things on, by its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FixTarget {
    /// A Kubernetes cluster.
    KubernetesCluster(Uuid),
    /// A resource that an AI agent of its kind serves.
    Resource(Uuid),
}

impl FixTarget {
    /// The one with this `id` among those of `place`.
    pub const fn in_place(place: Place, id: Uuid) -> Self {
        match place {
            Place::KubernetesCluster => Self::KubernetesCluster(id),
            Place::Resource(_) => Self::Resource(id),
        }
    }

    /// Its id.
    pub const fn id(self) -> Uuid {
        match self {
            Self::KubernetesCluster(id) | Self::Resource(id) => id,
        }
    }
}

/// What happened since OneUptime AI decided about a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cause {
    /// What this incident is linked to was written.
    IncidentLinked(Uuid),
    /// What this alert is linked to was written.
    AlertLinked(Uuid),
    /// Fixes were turned on for a cluster or a resource.
    FixesTurnedOn(FixTarget),
    /// The AI agent of a cluster or a resource registered, or reported again after it had stopped.
    AgentConnected(FixTarget),
}

/// The data of the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideFixesAgain {
    /// The project it happened in.
    pub project_id: Uuid,
    /// What happened.
    pub cause: Cause,
}

/// Queues the job, once however often the same thing happens before a worker takes it. What
/// happened is saved by now, so a failure is logged: the records wait for a person's Try again
/// then.
pub async fn decide_again(pool: &PgPool, project_id: Uuid, cause: Cause) {
    let data = json!(DecideFixesAgain { project_id, cause });
    let key = format!("{DECIDE_FIXES_AGAIN_JOB}:{data}");
    let job = json!({ "jobName": DECIDE_FIXES_AGAIN_JOB, "data": data });
    let mut job = EnqueueJob::new("Worker", job);
    job.waiting_dedup_key = Some(key);
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::error!(%project_id, ?cause, %error, "Could not have OneUptime AI decide again how to fix the records that waited for this");
    }
}

/// Decides again for each of `ids`, places of the kind `place`, when `written` turned their Fixes
/// on. Whether they were on before does not matter: only a record they were off for is decided
/// again.
pub(crate) async fn after_settings_were_written(
    pool: Option<&PgPool>,
    place: Place,
    written: &PgRow,
    ids: &[Uuid],
) {
    let Some(pool) = pool.filter(|_| settings::turns_fixes_on(written)) else {
        return;
    };
    let projects: Result<Vec<(Uuid, Uuid)>, sqlx::Error> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT "projectId", "_id" FROM "{}"
               WHERE "_id" = ANY($1) AND "projectId" IS NOT NULL AND "deletedAt" IS NULL"#,
        place.table()
    )))
    .bind(ids)
    .fetch_all(pool)
    .await;
    match projects {
        Ok(places) => {
            for (project_id, id) in places {
                let target = FixTarget::in_place(place, id);
                decide_again(pool, project_id, Cause::FixesTurnedOn(target)).await;
            }
        }
        Err(error) => {
            tracing::error!(?ids, %error, "Could not read whose Fixes were turned on, so nothing that waited for them is decided again");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_job_says_what_happened_and_where() {
        let (project_id, id) = (Uuid::new_v4(), Uuid::new_v4());
        let cluster = FixTarget::KubernetesCluster(id);
        let resource = FixTarget::Resource(id);
        for (cause, said) in [
            (Cause::IncidentLinked(id), json!({ "IncidentLinked": id })),
            (Cause::AlertLinked(id), json!({ "AlertLinked": id })),
            (
                Cause::FixesTurnedOn(cluster),
                json!({ "FixesTurnedOn": { "KubernetesCluster": id } }),
            ),
            (
                Cause::AgentConnected(resource),
                json!({ "AgentConnected": { "Resource": id } }),
            ),
        ] {
            let job = DecideFixesAgain { project_id, cause };
            let data = json!({ "projectId": project_id, "cause": said });
            assert_eq!(json!(job), data);
            let read = serde_json::from_value::<DecideFixesAgain>(data);
            assert_eq!(read.ok(), Some(job));
        }
    }
}
