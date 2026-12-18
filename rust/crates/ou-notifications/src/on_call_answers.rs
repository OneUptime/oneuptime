//! What answers an on-call page from a key pressed on a call that another provider than
//! Twilio placed - Sinch, Azure Communication Services, a SIP voice gateway: the incidents
//! domain, which answers it as a key pressed on Twilio's call is answered (the escalation
//! engine), once the server has built it. This crate cannot reach the engine itself, so the
//! server fills an [`OnCallKeypadAnswersRelay`] the notification stores hold.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::DbError;
use uuid::Uuid;

/// Answers an on-call page from a key pressed on its call, as its person.
#[async_trait]
pub trait OnCallKeypadAnswers: Send + Sync + fmt::Debug {
    /// Acknowledges the page the notification `timeline_id` is of: the notification first,
    /// while it has one of `moves_on_from` and at most once, with `status_message`, then the
    /// run and the record, credited to the person. Whether this press acknowledged it.
    async fn acknowledge(
        &self,
        timeline_id: Uuid,
        moves_on_from: &[&str],
        status_message: &str,
    ) -> Result<bool, DbError>;

    /// Passes the page the notification `timeline_id` is of on to the next level, and stops
    /// paging its person. Whether it was passed on.
    async fn pass_on(&self, timeline_id: Uuid) -> Result<bool, DbError>;
}

/// The [`OnCallKeypadAnswers`] the server sets once the incidents domain is built; empty until
/// then, and in a process without it.
#[derive(Clone, Default)]
pub struct OnCallKeypadAnswersRelay(Arc<OnceLock<Arc<dyn OnCallKeypadAnswers>>>);

impl fmt::Debug for OnCallKeypadAnswersRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OnCallKeypadAnswersRelay")
            .field(&self.0.get().is_some())
            .finish()
    }
}

impl OnCallKeypadAnswersRelay {
    /// Sets the answers, once. Whether this call set them.
    pub fn fill(&self, answers: Arc<dyn OnCallKeypadAnswers>) -> bool {
        self.0.set(answers).is_ok()
    }

    /// The answers, once set.
    pub fn get(&self) -> Option<&Arc<dyn OnCallKeypadAnswers>> {
        self.0.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Nobody;

    #[async_trait]
    impl OnCallKeypadAnswers for Nobody {
        async fn acknowledge(&self, _: Uuid, _: &[&str], _: &str) -> Result<bool, DbError> {
            Ok(false)
        }

        async fn pass_on(&self, _: Uuid) -> Result<bool, DbError> {
            Ok(false)
        }
    }

    #[test]
    fn a_relay_is_filled_once_and_shared_by_its_clones() {
        let relay = OnCallKeypadAnswersRelay::default();
        let clone = relay.clone();
        assert!(clone.get().is_none());
        assert!(relay.fill(Arc::new(Nobody)));
        assert!(!relay.fill(Arc::new(Nobody)));
        assert!(clone.get().is_some());
        assert_eq!(format!("{clone:?}"), "OnCallKeypadAnswersRelay(true)");
    }
}
