//! What a notice has done so far, kept in its job: a try after a failure, or after the server was
//! stopped, goes on from there. Whom it told is kept on a row for each of them
//! (`OwnerNotificationDelivery`, by the notice's id), so nobody hears of it twice.

use super::{CaseIds, CaseRow, NotificationKind};
use chrono::Utc;
use ou_jobs::EnqueueJob;
use ou_workers::executors::owner_notifications::DeliveryRowParams;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// Where a job's payload keeps its notice, beside its `data`.
const NOTICE: &str = "notice";

/// How often a notice is tried: 5 seconds after the first time and twice as long after each
/// further one, so for about 20 minutes.
const TRIES: i32 = 9;

/// The priority a notice marked its case as told at, and the one it was marked with before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Marked {
    pub(super) at: Uuid,
    pub(super) before: Option<Uuid>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Done {
    marked: Option<Marked>,
    is_in_channels: bool,
}

/// A notice as its job keeps it.
#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    id: Uuid,
    #[serde(flatten)]
    done: Done,
}

/// The notice a run of the job sends.
#[derive(Debug)]
pub(crate) struct Notice {
    id: Uuid,
    kind: NotificationKind,
    /// Whether a job keeps it. One that is handed over by itself has one try.
    is_kept: bool,
    done: Mutex<Done>,
}

/// The name of the job of the notice `id` in its queue.
fn job_key(id: Uuid) -> String {
    format!("security-case-notice:{id}")
}

/// Has `job` keep a notice of its own, and be tried again when not all of it could be sent.
pub(super) fn keep_in(job: &mut EnqueueJob) {
    let id = Uuid::new_v4();
    if let Value::Object(payload) = &mut job.payload {
        payload.insert(NOTICE.to_string(), json!({ "id": id }));
    }
    job.idempotency_key = Some(job_key(id));
    job.max_attempts = TRIES;
}

impl Notice {
    /// The notice of `kind` that the job of `payload` keeps.
    pub(super) fn of(payload: &Value, kind: NotificationKind) -> Self {
        let kept = payload
            .get(NOTICE)
            .and_then(|notice| Kept::deserialize(notice).ok());
        let is_kept = kept.is_some();
        let kept = kept.unwrap_or_else(|| Kept {
            id: Uuid::new_v4(),
            done: Done::default(),
        });
        Self {
            id: kept.id,
            kind,
            is_kept,
            done: Mutex::new(kept.done),
        }
    }

    pub(super) const fn id(&self) -> Uuid {
        self.id
    }

    /// What its rows are of (`OwnerNotificationDelivery.kind`).
    pub(super) const fn delivery_kind(&self) -> &'static str {
        match self.kind {
            NotificationKind::PriorityReached => "SecurityCasePriorityReached",
            NotificationKind::Assigned => "SecurityCaseAssigned",
            NotificationKind::ApprovalRequested => "SecurityCaseApprovalRequested",
            NotificationKind::TargetAlert => "SecurityCaseTargetAlert",
            NotificationKind::TaskAssigned => "SecurityCaseTaskAssigned",
            NotificationKind::StepRegressed => "SecurityCaseStepRegressed",
            NotificationKind::AiHandedOff => "SecurityCaseAiHandedOff",
        }
    }

    /// The row that says whether `user_id` was told.
    pub(super) fn row_of(&self, ids: CaseIds, user_id: Uuid) -> DeliveryRowParams {
        DeliveryRowParams {
            project_id: ids.project_id,
            kind: self.delivery_kind(),
            resource_id: ids.case_id,
            event_id: self.id,
            occurrence: 1,
            user_id,
            is_project_owner: false,
            writes_feed: true,
            now: Utc::now(),
        }
    }

    /// What an earlier try marked the case with.
    pub(super) fn marked(&self) -> Option<Marked> {
        self.done.lock().marked
    }

    /// Marks `case` as told at `priority`, and keeps that with the notice in the same transaction:
    /// a further try finds the case marked by this very notice, and goes on. False when another
    /// notice was first.
    pub(super) async fn mark(
        &self,
        pool: &PgPool,
        case: &CaseRow,
        priority: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let marked = Marked {
            at: priority,
            before: case.notified_priority_id,
        };
        let mut transaction = pool.begin().await?;
        let claimed = sqlx::query(
            r#"UPDATE "SecurityCase" SET "notifiedSecurityCasePriorityId" = $2
               WHERE "_id" = $1 AND "notifiedSecurityCasePriorityId" IS NOT DISTINCT FROM $3"#,
        )
        .bind(case.id)
        .bind(marked.at)
        .bind(marked.before)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(false);
        }
        let done = Done {
            marked: Some(marked),
            ..*self.done.lock()
        };
        self.keep(&mut transaction, done).await?;
        transaction.commit().await?;
        *self.done.lock() = done;
        Ok(true)
    }

    /// Whether an earlier try posted it to the channels.
    pub(super) fn is_in_channels(&self) -> bool {
        self.done.lock().is_in_channels
    }

    /// Keeps that the channels have it, so that no further try posts it again.
    pub(super) async fn note_in_channels(&self, pool: &PgPool) {
        let done = Done {
            is_in_channels: true,
            ..*self.done.lock()
        };
        let kept = async {
            let mut connection = pool.acquire().await?;
            self.keep(&mut connection, done).await
        };
        if let Err(error) = kept.await {
            tracing::error!(
                notice = %self.id, %error,
                "SecurityCaseNotifications: could not note that the channels have a notice; a further try of it posts it again"
            );
        }
        *self.done.lock() = done;
    }

    async fn keep(&self, connection: &mut PgConnection, done: Done) -> Result<(), sqlx::Error> {
        if !self.is_kept {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "payload" = jsonb_set("payload", ARRAY[$3], $4)
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')"#,
        )
        .bind(QueueName::Worker.as_str())
        .bind(job_key(self.id))
        .bind(NOTICE)
        .bind(json!(Kept { id: self.id, done }))
        .execute(connection)
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_keeps_its_notice_beside_what_it_is_told() {
        let mut job = EnqueueJob::new("Worker", json!({ "data": { "kind": "Assigned" } }));
        keep_in(&mut job);
        let first = Notice::of(&job.payload, NotificationKind::Assigned);
        assert_eq!(job.idempotency_key, Some(job_key(first.id())));
        assert_eq!(job.payload["data"], json!({ "kind": "Assigned" }));
        assert!(first.is_kept && first.marked().is_none() && !first.is_in_channels());

        let done = Done {
            marked: Some(Marked {
                at: Uuid::from_u128(1),
                before: None,
            }),
            is_in_channels: true,
        };
        job.payload[NOTICE] = json!(Kept {
            id: first.id(),
            done
        });
        let next = Notice::of(&job.payload, NotificationKind::Assigned);
        assert_eq!((next.id(), *next.done.lock()), (first.id(), done));

        let handed_over = Notice::of(&json!({ "data": {} }), NotificationKind::Assigned);
        assert!(!handed_over.is_kept && handed_over.marked().is_none());
    }
}
