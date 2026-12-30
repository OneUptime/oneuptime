//! A new subscriber's first message (the link that confirms it, or the word that it is
//! subscribed) as a job for each of its contacts, queued in the transaction that writes the
//! subscriber: a mail server that is away for some minutes, or a server that ends right after a
//! sign-up, keeps nobody from being asked to confirm.

use super::*;
use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::JOB_BACKOFF_DELAY_FIELD;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

/// Sends one contact of a new subscriber its first message.
const SEND_FIRST_MESSAGE_JOB: &str = "StatusPageSubscriber:SendFirstMessage";

/// How long the job waits before its second try, and twice as long before each one after: the
/// fifth and last is made half an hour after the first.
const TRIED_AGAIN_AFTER_MS: u64 = 120_000;

static JOBS: [JobSpec; 1] = [JobSpec {
    name: SEND_FIRST_MESSAGE_JOB,
    domain: JobDomain::StatusPage,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// What the job is told. The contact itself and the code of its link are not kept in the queue:
/// they are read when it runs.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FirstMessage {
    subscriber_id: String,
    channel: String,
    kind: SubscriberNotificationKind,
}

/// The jobs that send each of `contacts` of the new subscriber `subscriber_id` its first message,
/// none where there is no queue. `is_confirmed` and `is_told` are the subscriber's.
pub(super) fn jobs_of(
    state: &PlatformDomainState,
    subscriber_id: &str,
    contacts: &[SubscriberContact],
    (is_confirmed, is_told): (bool, bool),
) -> Vec<JobWithRecord> {
    if !state.subscriber_notifier.has_queue() {
        return Vec::new();
    }
    let owed = |contact: &SubscriberContact| {
        let message = FirstMessage {
            subscriber_id: subscriber_id.to_string(),
            channel: contact.channel().to_string(),
            kind: contact.first_message(is_confirmed, is_told)?,
        };
        let mut payload = json!({
            "jobName": SEND_FIRST_MESSAGE_JOB,
            "isScheduledRun": false,
            "data": message,
        });
        payload[JOB_BACKOFF_DELAY_FIELD] = json!(TRIED_AGAIN_AFTER_MS);
        Some(JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: format!(
                "{SEND_FIRST_MESSAGE_JOB}:{subscriber_id}:{}",
                message.channel
            ),
            payload,
            held_for: Duration::ZERO,
        })
    };
    contacts.iter().filter_map(owed).collect()
}

/// Registers the job, which reads and sends through `state`.
pub fn register_first_messages(
    registry: &mut DomainExecutorRegistry,
    state: Arc<PlatformDomainState>,
) {
    registry.register_extra_jobs(&JOBS);
    registry.register_job(SEND_FIRST_MESSAGE_JOB, Arc::new(SendFirstMessage(state)));
}

#[derive(Debug)]
struct SendFirstMessage(Arc<PlatformDomainState>);

#[async_trait]
impl DomainJobExecutor for SendFirstMessage {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let state = &self.0;
        let owed = FirstMessage::deserialize(&ctx.payload["data"]).map_err(|error| {
            HandlerError::failed_because(
                format!("The job's message could not be read: {error}"),
                &error,
            )
        })?;
        let message = still_owed(state, &owed).await.map_err(|error| {
            HandlerError::failed_because(
                format!("The subscriber could not be read: {error}"),
                &error,
            )
        })?;
        let Some(message) = message else {
            return Ok(ended(0, "Nobody is to be sent it any more."));
        };
        let notifier = &state.subscriber_notifier;
        match notifier.deliver_subscriber_message(message).await {
            Ok(()) => Ok(ended(1, "Sent the message.")),
            Err(not_sent) if not_sent.another_try.is_due() => {
                Err(HandlerError::Failed(not_sent.why))
            }
            Err(_) => Ok(ended(0, "The message was refused.")),
        }
    }
}

fn ended(records_processed: u64, summary: &str) -> JobExecutionResult {
    JobExecutionResult {
        records_processed,
        summary: summary.to_string(),
    }
}

/// The message of `owed`, unless its subscriber is not to be sent it any more: it is gone, has
/// unsubscribed, has confirmed meanwhile, or its page sends nothing.
async fn still_owed(
    state: &PlatformDomainState,
    owed: &FirstMessage,
) -> Result<Option<SubscriberNotificationMessage>, PlatformError> {
    let store = &state.store;
    let Some(sub) = store.get_subscriber_full(&owed.subscriber_id).await? else {
        return Ok(None);
    };
    let page_id = &sub.record.status_page_id;
    let Some(policy) = store.get_status_page_subscriber_policy(page_id).await? else {
        return Ok(None);
    };
    let is_silent = policy.is_archived || policy.is_project_blocked;
    if is_silent || !holds_its_contact(&sub, state.config.now()) {
        return Ok(None);
    }
    let (is_confirmed, is_told) = (
        sub.record.is_confirmed,
        sub.send_you_have_subscribed_message,
    );
    let contacts = SubscriberContact::all_of(&sub);
    let contact = contacts.iter().find(|contact| {
        contact.channel() == owed.channel
            && contact.first_message(is_confirmed, is_told) == Some(owed.kind)
    });
    Ok(match contact {
        Some(contact) => first_message_of(state, &sub, &policy, contact, owed.kind).await,
        None => None,
    })
}
