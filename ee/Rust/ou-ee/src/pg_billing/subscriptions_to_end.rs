//! Card subscriptions that are to end, because a cloud marketplace bills their project from now on
//! or the project is deleted (#17775), or because the project they were made for did not come about
//! (#18868). No project names them, so nothing else would ever end them, and the card would go on
//! being charged. A job does, queued with the move, before the delete or before the project is
//! written, and tried again until the payment provider has ended them.

use crate::billing::{BillingError, BillingProvider};
use crate::plan_change_notices::SubscriptionNotices;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::JOB_BACKOFF_DELAY_FIELD;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use uuid::Uuid;

/// The job that ends them.
pub const END_SUBSCRIPTIONS_JOB: &str = "PaymentProvider:EndSubscriptions";

/// The wait for the second try, doubled for each one after it: the fifth, which is the last, comes
/// thirty hours after the first.
const FIRST_WAIT: Duration = Duration::from_secs(2 * 60 * 60);

/// How long the job of a delete is held: the delete ends the subscriptions itself where it can.
const HELD_FOR_THE_DELETE: Duration = Duration::from_secs(10 * 60);

/// How long the job of a new project is held: the project is written meanwhile, or not at all.
const HELD_FOR_THE_PROJECT: Duration = Duration::from_secs(10 * 60);

/// Why a project's card subscriptions are to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum EndedBy {
    /// A cloud marketplace bills the project from now on.
    Marketplace,
    /// The project is deleted.
    Delete,
    /// The project was to be written after them, and was not.
    NotCreated,
}

impl EndedBy {
    /// What came before, for the people who run the server.
    const fn after(self) -> &'static str {
        match self {
            Self::Marketplace => "the project moved to a cloud marketplace",
            Self::Delete => "the project was deleted",
            Self::NotCreated => "the project could not be created",
        }
    }
}

/// The subscriptions of a project that are to end: what the job is told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubscriptionsToEnd {
    pub(crate) project_id: Uuid,
    pub(crate) subscription_ids: Vec<String>,
    pub(crate) ended_by: EndedBy,
}

impl SubscriptionsToEnd {
    /// Queues the job on `conn`, in the transaction that one is in; none without a subscription.
    pub(crate) async fn queue_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        if self.subscription_ids.is_empty() {
            return Ok(());
        }
        let mut payload = json!({
            "jobName": END_SUBSCRIPTIONS_JOB,
            "isScheduledRun": false,
            "data": self,
        });
        payload[JOB_BACKOFF_DELAY_FIELD] = json!(FIRST_WAIT.as_secs() * 1000);
        let job = JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: format!("end-subscriptions-{}", Uuid::new_v4()),
            payload,
            held_for: match self.ended_by {
                EndedBy::Marketplace => Duration::ZERO,
                EndedBy::Delete => HELD_FOR_THE_DELETE,
                EndedBy::NotCreated => HELD_FOR_THE_PROJECT,
            },
        };
        job.queue_on(conn).await
    }

    /// Whether the project is there and names the subscription: its move or its delete did not come
    /// about, or it was created.
    async fn is_in_use(&self, pool: &PgPool, id: &str) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND $2 IN ("paymentProviderSubscriptionId",
                            "paymentProviderMeteredSubscriptionId"))"#,
        )
        .bind(self.project_id)
        .bind(id)
        .fetch_one(pool)
        .await
    }

    /// Ends the subscription at the payment provider. A marketplace's customer pays by card what
    /// is owed until now, less what was paid ahead.
    async fn end(
        &self,
        provider: Option<&dyn BillingProvider>,
        id: &str,
    ) -> Result<(), BillingError> {
        let provider = provider.ok_or(BillingError::NotEnabled)?;
        match self.ended_by {
            EndedBy::Marketplace => provider.cancel_subscription_with_final_invoice(id).await,
            EndedBy::Delete | EndedBy::NotCreated => provider.cancel_subscription(id).await,
        }
    }
}

/// Runs the job: ends each of its subscriptions that the project does not use any more. One that
/// stays open fails the run, which is then tried again; after the last try the people who run the
/// server read which are left.
pub(crate) async fn end_subscriptions(
    pool: &PgPool,
    provider: Option<&dyn BillingProvider>,
    notices: &SubscriptionNotices,
    run: &WorkerJobContext,
) -> Result<(u64, String), HandlerError> {
    let to_end = SubscriptionsToEnd::deserialize(&run.payload["data"])
        .map_err(|error| HandlerError::Failed(error.to_string()))?;
    let project_id = to_end.project_id;
    let mut ended = 0;
    let mut open = Vec::new();
    let mut why = String::new();
    for id in &to_end.subscription_ids {
        let outcome = match to_end.is_in_use(pool, id).await {
            Ok(true) => continue,
            Ok(false) => to_end.end(provider, id).await.map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        match outcome {
            Ok(()) => ended += 1,
            Err(error) => {
                open.push(id.clone());
                why = error;
            }
        }
    }
    if open.is_empty() {
        let summary = format!("ended {ended} subscription(s) of project {project_id}");
        return Ok((ended, summary));
    }
    let after = to_end.ended_by.after();
    if run.attempt >= run.max_attempts {
        notices.alert_on_subscriptions_pending_cancellation(project_id, after, &open);
    }
    let open = open.join(", ");
    Err(HandlerError::Failed(format!(
        "Subscriptions of project {project_id} are still open after {after}: {open}: {why}"
    )))
}
