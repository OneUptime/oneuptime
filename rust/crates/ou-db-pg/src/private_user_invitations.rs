//! The invitation a private user the team adds is emailed (Node's `PrivateUserServiceBase` and
//! `StatusPagePrivateUserService`, `onCreatePermitted` and `onCreateSuccess`).
//!
//! A private user of a status page, a dashboard or a form that the team adds - on the
//! Dashboard, with an API key, by a workflow or by SCIM - is emailed an invitation whose link
//! sets their first password, unless they sign in with single sign-on or the resource takes only
//! single sign-on. Each invitation is counted in the resource's project for its address before
//! the private user is written (`PublicMessageRateLimit.assertTeamMaySend`, #10179), and a status
//! page emails one address once an hour at most (`InvitationEmailWindow`, #10259).
//!
//! The hooks run in the model hooks' crate, which sends no mail: they ask a
//! [`PrivateUserInvitations`], which the app puts in the [`PrivateUserInvitationsRelay`] once it
//! has its mail service and its counts. Until then, private users are written with their link
//! and no invitation is sent, as before.

use crate::DbError;
use async_trait::async_trait;
use std::any::Any;
use std::fmt;
use std::sync::{Arc, OnceLock};

/// The kind of resource a private user is a private user of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrivateUserResource {
    /// A status page (`StatusPagePrivateUser`).
    StatusPage,
    /// A dashboard (`DashboardPrivateUser`).
    Dashboard,
    /// A form (`FormPrivateUser`).
    Form,
}

/// What an invitation was counted under, given back when the create ends with nothing sent.
pub struct InvitationCount(pub Box<dyn Any + Send + Sync>);

impl fmt::Debug for InvitationCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InvitationCount")
    }
}

/// Whether an invitation goes out for a private user about to be written.
#[derive(Debug)]
pub enum InvitationDecision {
    /// It goes out once the user is written, counted so.
    Send(InvitationCount),
    /// None goes out: the status page emailed the address within the hour (#10259). The user is
    /// written without a link.
    AlreadySent,
}

/// What a private user's invitation is sent with, once the user is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateUserInvitation {
    /// The kind of resource the user is a private user of.
    pub kind: PrivateUserResource,
    /// The resource.
    pub resource_id: String,
    /// The address the invitation is sent to.
    pub email: String,
    /// The link's token, never stored (its hash is).
    pub token: String,
}

/// What counts and sends the private users' invitations (the app's: its mail service and the
/// message counts).
#[async_trait]
pub trait PrivateUserInvitations: Send + Sync {
    /// Decides on an invitation to `email` before the private user of `kind`'s resource
    /// `resource_id`, of `project_id`, is written: counted in the project for the address. An
    /// error refuses the create, before anything is written (429 past the project's count, 503
    /// past the cap of every project's invitations to the address).
    async fn decide(
        &self,
        kind: PrivateUserResource,
        project_id: &str,
        resource_id: &str,
        email: &str,
    ) -> Result<InvitationDecision, DbError>;

    /// Gives an invitation's count back: its create ended before it was sent.
    async fn give_back(&self, kind: PrivateUserResource, resource_id: &str, count: InvitationCount);

    /// Sends the invitation, once the user is written with the link's hash. A failure is
    /// logged, and fails nothing: the user is written.
    async fn send(&self, invitation: PrivateUserInvitation);
}

/// Where the private users' hooks find the [`PrivateUserInvitations`]: empty until the app fills
/// it.
#[derive(Clone, Default)]
pub struct PrivateUserInvitationsRelay(Arc<OnceLock<Arc<dyn PrivateUserInvitations>>>);

impl fmt::Debug for PrivateUserInvitationsRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateUserInvitationsRelay")
            .field("is_filled", &self.0.get().is_some())
            .finish()
    }
}

impl PrivateUserInvitationsRelay {
    /// An empty relay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Puts `invitations` here; `false` when some were put here before, which stay.
    pub fn fill(&self, invitations: Arc<dyn PrivateUserInvitations>) -> bool {
        self.0.set(invitations).is_ok()
    }

    /// The invitations, once there are some.
    pub fn get(&self) -> Option<&Arc<dyn PrivateUserInvitations>> {
        self.0.get()
    }
}
