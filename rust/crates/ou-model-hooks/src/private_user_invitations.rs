//! What a private user's create carries between its hooks for the invitation it emails
//! (`ou_db_pg::private_user_invitations`, Node's `PrivateUserCreateCarryForward`).

pub use ou_db_pg::private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserInvitation, PrivateUserInvitations,
    PrivateUserInvitationsRelay, PrivateUserResource,
};

/// What a private user's create carries from its permission check to its end: the invitation's
/// count, given back when the create ends before the invitation is sent.
#[derive(Debug)]
pub(crate) struct InvitationCarry {
    /// Whether the invitation goes out, and its count.
    pub decision: Option<InvitationDecision>,
    /// The resource it is for.
    pub resource_id: String,
    /// Set as the create succeeds: from then on the invitation may have gone out.
    pub is_sending: bool,
}
