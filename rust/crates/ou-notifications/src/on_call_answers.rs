//! What answers an on-call page from a key pressed on a call that another provider than
//! Twilio placed, and from Acknowledge pressed in a chat on a record somebody else acknowledged:
//! the incidents domain, which answers it as a key pressed on Twilio's call is answered (the
//! escalation engine), once the server has built it. This crate cannot reach the engine itself,
//! so the server fills an [`OnCallKeypadAnswersRelay`] the notification stores hold.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_db_pg::DbError;
use uuid::Uuid;

use crate::chat_members::{ChatMember, ChatRecordKind};
use crate::voice_sms::AlternativeCallGather;

/// How often a call asks again after a key that does nothing: as often as it asks when no key is
/// pressed.
pub const CALL_WRONG_KEY_ASKS: u32 = 2;

/// What counts those keys, in the address of the call's keys.
pub const WRONG_KEYS_PARAM: &str = "wrongKeys";

/// A key somebody pressed on the call that pages them, as the call's provider told it.
#[derive(Debug, Clone, Copy)]
pub struct KeyPress<'a> {
    /// The notification the call is about.
    pub timeline_id: Uuid,
    /// Nothing when the call waited for one in vain.
    pub key: Option<&'a str>,
    /// The query of the address the page gave for its keys: what each of them answers, signed.
    pub answers: &'a str,
    /// What the call speaks: English when it names none.
    pub language: Option<&'a str>,
}

/// What the person hears after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterKey {
    pub said: String,
    /// What they are asked again, after a key that does nothing. Without it, the call ends.
    pub asked_again: Option<AskedAgain>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskedAgain {
    pub question: AlternativeCallGather,
    /// How many keys did nothing so far.
    pub wrong_keys: u32,
}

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

    /// `member` pressed Acknowledge on a record that is acknowledged already: answers the pages
    /// about it that still go out to them, as acknowledging it answers them. How many runs that
    /// was; none for a record that is not acknowledged, or is resolved.
    async fn acknowledge_pressed_late(
        &self,
        member: &ChatMember,
        kind: ChatRecordKind,
        record_id: Uuid,
    ) -> Result<usize, DbError>;

    /// Passes the page the notification `timeline_id` is of on to the next level, and stops
    /// paging its person. Whether it was passed on.
    async fn pass_on(&self, timeline_id: Uuid) -> Result<bool, DbError>;

    /// Resolves the incident or alert that the page the notification `timeline_id` is of is
    /// about, as its person. Nothing when it is resolved then, else why not.
    async fn resolve(&self, timeline_id: Uuid) -> Result<Option<String>, DbError>;

    /// Does what the page said the key does, and gives the words the person hears then. Nothing
    /// when OneUptime did not sign `press.answers` for this page: then nothing is done.
    async fn press(&self, press: KeyPress<'_>) -> Result<Option<AfterKey>, DbError>;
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

    /// The answers, or why no key can answer a page: this process has no incidents domain.
    pub(crate) fn answers(&self) -> Result<&Arc<dyn OnCallKeypadAnswers>, DbError> {
        self.get().ok_or_else(|| {
            DbError::Database("On-call pages cannot be answered on this server.".to_string())
        })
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

        async fn acknowledge_pressed_late(
            &self,
            _: &ChatMember,
            _: ChatRecordKind,
            _: Uuid,
        ) -> Result<usize, DbError> {
            Ok(0)
        }

        async fn pass_on(&self, _: Uuid) -> Result<bool, DbError> {
            Ok(false)
        }

        async fn resolve(&self, _: Uuid) -> Result<Option<String>, DbError> {
            Ok(None)
        }

        async fn press(&self, _: KeyPress<'_>) -> Result<Option<AfterKey>, DbError> {
            Ok(None)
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
