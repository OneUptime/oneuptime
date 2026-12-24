//! What a change of a record still owes once it is saved, for changes whose own server does it at
//! once: a job goes with the change, in the transaction that saves it
//! ([`ou_db_pg::UpdateBy::jobs`], [`ou_db_pg::DeleteBy::jobs`]), and is held back meanwhile. Once
//! all of it is done the job is taken back. Where a step failed, or the server stopped, the job
//! does what is left, and is tried again until nothing is.

use crate::queues::QueueName;
use crate::JOB_BACKOFF_DELAY_FIELD;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::StepsLeft;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// How long the server that made a change has for it before the job begins.
const HELD_FOR: Duration = Duration::from_secs(60);

/// The wait for the second try, doubled for each one after it: the fifth, which is the last, comes
/// five minutes after the first.
const FIRST_WAIT: Duration = Duration::from_secs(20);

/// The job called `name` that does what a change owes, as `data` says.
pub fn job_of_change(name: &str, data: &impl Serialize) -> JobWithRecord {
    let mut payload = json!({ "jobName": name, "isScheduledRun": false, "data": data });
    payload[JOB_BACKOFF_DELAY_FIELD] = json!(FIRST_WAIT.as_secs() * 1000);
    JobWithRecord {
        queue: QueueName::Worker.as_str(),
        idempotency_key: format!("{name}:{}", Uuid::new_v4()),
        payload,
        held_for: HELD_FOR,
    }
}

/// Ends what the server that made a change did of it: the change's `job` is taken back when no step
/// is `left`, and goes on with those that are now.
pub async fn settle(pool: &PgPool, job: &JobWithRecord, left: &StepsLeft) {
    let settled = if left.are_any() {
        job.let_go(pool).await
    } else {
        job.take_back(pool).await
    };
    if let Err(error) = settled {
        tracing::warn!(
            job = %job.idempotency_key,
            %error,
            "The job that goes on with a change could not be reached: it runs by itself"
        );
    }
}
