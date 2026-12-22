//! What a status page subscriber created through the model API - by the team on the Dashboard,
//! through the API or by a workflow - is sent, as Node's
//! `StatusPageSubscriberService.onCreateSuccess` sent every new subscriber (#15673): its
//! confirmation, or its welcome. The status page domain sends it, through the relay the app
//! fills once it has built the domain.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;

/// What sends a new status page subscriber its own messages: the status page domain's
/// (`ou-domain-platform`), which the app puts in the [`StatusPageSubscriberMessagesRelay`].
#[async_trait]
pub trait StatusPageSubscriberMessages: Send + Sync {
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
