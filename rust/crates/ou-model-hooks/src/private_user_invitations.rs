//! What a private user's create carries between its hooks for the invitation it emails
//! (`ou_db_pg::private_user_invitations`, Node's `PrivateUserCreateCarryForward`), and who a write
//! of their address says changed it.

pub use ou_db_pg::private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserAddressChange, PrivateUserAddressChanger,
    PrivateUserInvitation, PrivateUserInvitations, PrivateUserInvitationsRelay,
    PrivateUserResource,
};
use ou_db_pg::private_user_invitations::{
    EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER, EMAIL_ADDRESS_CHANGED_BY_KEY,
};
use ou_db_pg::UpdateBy;
use serde_json::Value;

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
    /// The invitation, where no job sends it: it is sent as the create succeeds.
    pub unsent: Option<PrivateUserInvitation>,
}

/// Who changes the addresses `update_by` writes (`getPrivateUserEmailAddressChanger`): a request's
/// write is the status page's team's, and OneUptime's own the identity provider's when it names it,
/// as SCIM's does.
pub(crate) fn address_changer(update_by: &UpdateBy) -> PrivateUserAddressChanger {
    if !update_by.props.is_root {
        return PrivateUserAddressChanger::StatusPageTeam;
    }
    let named = update_by.misc_data_props.get(EMAIL_ADDRESS_CHANGED_BY_KEY);
    if named.and_then(Value::as_str) == Some(EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER) {
        PrivateUserAddressChanger::IdentityProvider
    } else {
        PrivateUserAddressChanger::OneUptime
    }
}
