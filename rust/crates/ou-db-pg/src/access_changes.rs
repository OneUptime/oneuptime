//! The changes to who may do what that every server is told of (Node's
//! `RealtimeAccessChanges`), named for every crate whose writes make them: the identity routes,
//! the model hooks, the routes of each domain. What a write calls once it has made one is an
//! [`AccessChangeAnnouncer`]; `ou-base-api`'s `PgAuthResolver` is the one that tells Node's
//! servers and this app's, in Node's own messages. What is built before that announcer is
//! announces through an [`AccessChangeRelay`], which the app fills with it once it is built.

use async_trait::async_trait;
use std::fmt;
use std::sync::{Arc, OnceLock};

/// A change to who may do what, as Node names it (`RealtimeAccessChange`). Every id is a UUID,
/// as Node's ids are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessChange {
    /// Someone's teams, or their teams' permissions, changed: `user_id`'s in `project_id`; in
    /// every project of theirs, without `project_id`; or every member's of `project_id`, without
    /// `user_id`.
    PermissionsChanged {
        /// Whose, or every member's of the project.
        user_id: Option<String>,
        /// In which project, or in every one of theirs.
        project_id: Option<String>,
    },
    /// Someone's account changed: blocked or unblocked, made or no longer a master admin, or
    /// deleted.
    AccountChanged {
        /// Whose.
        user_id: String,
    },
    /// Sessions ended: these, or every session of a person.
    SessionsEnded {
        /// Every session of this person.
        user_id: Option<String>,
        /// These sessions (`UserSession` ids).
        session_ids: Option<Vec<String>>,
    },
    /// A project's sign-in rules changed (Require SSO, the provider it pins, one of its SSO
    /// providers turned off, on or deleted); or, without a project, the server's (its Require
    /// SSO, a global provider or one of its attachments).
    SignInRulesChanged {
        /// Which project's, or the server's.
        project_id: Option<String>,
    },
    /// A master admin blocked or unblocked a project.
    ProjectBlockChanged {
        /// Which.
        project_id: String,
    },
    /// A master admin changed how long sign-ins last.
    SessionLengthsChanged,
    /// What a project uses changed: its pages ask for its products again, and nothing else
    /// changes.
    ProjectUsageChanged {
        /// Which.
        project_id: String,
    },
    /// The master API key was made, rotated, hashed, or turned on or off.
    MasterApiKeyChanged,
    /// Anything may have changed, for everybody: a backup was restored, or a server missed what
    /// was told meanwhile. A server of an older release does not know it, and catches up as what
    /// it keeps runs out.
    AllAccessChanged,
}

/// What a write that changes access calls once it is done (`RealtimeAccessChanges.announce`):
/// the change holds on this server at once, and every other server, Node's too, is told.
#[async_trait]
pub trait AccessChangeAnnouncer: Send + Sync {
    /// Announces `change`. Never fails the write that made it: a change other servers cannot be
    /// told of is logged, and they catch up as what they keep runs out.
    async fn announce(&self, change: AccessChange);
}

/// An [`AccessChangeAnnouncer`] that hands every change to the announcer it is filled with
/// ([`relay_to`](Self::relay_to)), for what is built before that announcer is: the app
/// registers the models' hooks, which announce the changes they make, before it builds the
/// `PgAuthResolver` that tells the servers. Every clone shares the one fill.
#[derive(Clone, Default)]
pub struct AccessChangeRelay {
    announcer: Arc<OnceLock<Arc<dyn AccessChangeAnnouncer>>>,
}

impl AccessChangeRelay {
    /// A relay not filled yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay: every change announced through it from now on goes to `announcer`.
    /// Only the first fill holds; a second is refused (`false`), and said in the log.
    pub fn relay_to(&self, announcer: Arc<dyn AccessChangeAnnouncer>) -> bool {
        let filled = self.announcer.set(announcer).is_ok();
        if !filled {
            tracing::warn!("the access changes' relay is filled already: another is refused");
        }
        filled
    }

    /// Whether the relay is filled.
    pub fn is_filled(&self) -> bool {
        self.announcer.get().is_some()
    }
}

impl fmt::Debug for AccessChangeRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessChangeRelay")
            .field("filled", &self.is_filled())
            .finish()
    }
}

#[async_trait]
impl AccessChangeAnnouncer for AccessChangeRelay {
    /// Hands `change` to the announcer the relay is filled with, and waits for it, so the change
    /// holds on this server before the write goes on, as Node's announce does. Before the fill
    /// there is no one to tell: the change is said in the log and dropped, and the write that
    /// made it stands.
    async fn announce(&self, change: AccessChange) {
        match self.announcer.get() {
            Some(announcer) => announcer.announce(change).await,
            None => tracing::warn!(
                ?change,
                "an access change was made before this server could announce it: it is not announced"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    /// The changes it was told, in order.
    #[derive(Default)]
    struct Told(Mutex<Vec<AccessChange>>);

    #[async_trait]
    impl AccessChangeAnnouncer for Told {
        async fn announce(&self, change: AccessChange) {
            self.0.lock().push(change);
        }
    }

    #[tokio::test]
    async fn a_relay_hands_each_change_on_once_filled_and_drops_those_before(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let relay = AccessChangeRelay::new();
        let clone = relay.clone();
        assert!(!relay.is_filled());
        assert_eq!(format!("{relay:?}"), "AccessChangeRelay { filled: false }");
        // Before the fill: no one to tell, and nothing fails.
        relay.announce(AccessChange::SessionLengthsChanged).await;

        let first = Arc::new(Told::default());
        assert!(clone.relay_to(first.clone()));
        // The first fill holds, for every clone.
        let second = Arc::new(Told::default());
        assert!(!relay.relay_to(second.clone()));
        assert!(relay.is_filled());
        assert_eq!(format!("{clone:?}"), "AccessChangeRelay { filled: true }");
        relay.announce(AccessChange::MasterApiKeyChanged).await;
        let project = AccessChange::ProjectUsageChanged {
            project_id: "7d1e2f30-0000-4000-8000-000000000001".to_string(),
        };
        clone.announce(project.clone()).await;
        assert_eq!(
            *first.0.lock(),
            vec![AccessChange::MasterApiKeyChanged, project]
        );
        assert!(second.0.lock().is_empty());
        Ok(())
    }
}
