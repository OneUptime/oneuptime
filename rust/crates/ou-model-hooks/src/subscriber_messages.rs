//! What a status page subscriber created through the model API - by the team on the Dashboard,
//! through the API or by a workflow - is sent, as Node's
//! `StatusPageSubscriberService.onCreateSuccess` sent every new subscriber (#15673): its
//! confirmation, or its welcome. The status page domain sends it, through the relay the app
//! fills once it has built the domain.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::DbError;

/// A subscriber the team is about to add, as the messages it is sent are decided by.
#[derive(Debug, Clone, Copy)]
pub struct AddedSubscriber<'a> {
    /// What it is reached at: each a column of the subscriber's, and what is written to it.
    pub contacts: &'a [(&'static str, String)],
    /// Whether it is confirmed already (`isSubscriptionConfirmed`).
    pub is_confirmed: bool,
    /// Whether it is told that it is subscribed (`sendYouHaveSubscribedMessage`).
    pub is_told: bool,
}

/// The counts that an added subscriber's messages were counted on, by their keys.
#[derive(Debug, Default)]
pub struct CountedMessages(pub Vec<String>);

/// What sends a new status page subscriber its own messages: the status page domain's
/// (`ou-domain-platform`), which the app puts in the [`StatusPageSubscriberMessagesRelay`].
#[async_trait]
pub trait StatusPageSubscriberMessages: Send + Sync {
    /// Counts the messages `subscriber` will be sent, one for each contact that is sent one, with
    /// the sign-ups of the same contact (Node's `assertTeamMaySend`). Refused (`429`) when a
    /// contact was sent enough of them. The team is never counted, and while the counts cannot be
    /// kept nothing is refused.
    async fn count_messages(
        &self,
        subscriber: AddedSubscriber<'_>,
    ) -> Result<CountedMessages, DbError>;

    /// Gives back what [`Self::count_messages`] counted for a subscriber that was not created.
    async fn give_back(&self, counted: CountedMessages);

    /// The jobs that send `subscriber`, which will have the id `subscriber_id`, its messages, to
    /// be queued in the transaction that writes it: they are tried until the messages went out.
    /// None where there is no queue, as in a unit test: [`Self::subscriber_created`] sends them.
    fn jobs_of(
        &self,
        _subscriber_id: &str,
        _subscriber: AddedSubscriber<'_>,
    ) -> Vec<JobWithRecord> {
        Vec::new()
    }

    /// The subscriber `subscriber_id`, just created, is sent what Node sent a new subscriber:
    /// the link that confirms it while it is not confirmed (an email address, a phone number),
    /// else its welcome when it was created to be sent one (`sendYouHaveSubscribedMessage`).
    /// Never fails the create: what cannot be sent is logged.
    async fn subscriber_created(&self, subscriber_id: &str);
}

/// Where the subscribers' hooks find the [`StatusPageSubscriberMessages`]: empty until the app
/// fills it, and nothing is sent meanwhile.
#[derive(Clone, Default)]
pub struct StatusPageSubscriberMessagesRelay(Arc<OnceLock<Arc<dyn StatusPageSubscriberMessages>>>);

impl fmt::Debug for StatusPageSubscriberMessagesRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusPageSubscriberMessagesRelay")
            .field("is_filled", &self.0.get().is_some())
            .finish()
    }
}

impl StatusPageSubscriberMessagesRelay {
    /// An empty relay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Puts `messages` here; `false` when some were put here before, which stay.
    pub fn fill(&self, messages: Arc<dyn StatusPageSubscriberMessages>) -> bool {
        self.0.set(messages).is_ok()
    }

    /// The sender, once there is one.
    pub fn get(&self) -> Option<&Arc<dyn StatusPageSubscriberMessages>> {
        self.0.get()
    }
}
