//! The changes to who may do what that every server is told of (Node's
//! `RealtimeAccessChanges`), named for every crate whose writes make them: the identity routes,
//! the model hooks, the routes of each domain. What a write calls once it has made one is an
//! [`AccessChangeAnnouncer`]; `ou-base-api`'s `PgAuthResolver` is the one that tells Node's
//! servers and this app's, in Node's own messages.

use async_trait::async_trait;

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
}

/// What a write that changes access calls once it is done (`RealtimeAccessChanges.announce`):
/// the change holds on this server at once, and every other server, Node's too, is told.
#[async_trait]
pub trait AccessChangeAnnouncer: Send + Sync {
    /// Announces `change`. Never fails the write that made it: a change other servers cannot be
    /// told of is logged, and they catch up as what they keep runs out.
    async fn announce(&self, change: AccessChange);
}
