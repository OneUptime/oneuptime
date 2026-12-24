//! What the server's log says of a sign-in through one of the server's own providers: why
//! somebody without an account got none, and why somebody joined no team. The person sees only
//! that they need to be invited, and no line names them by more than their id.

use crate::identity_provider_sign_out::GLOBAL_OIDC;
use crate::saml::GlobalSsoNewcomerRefusal;
use crate::store::IdentityStore;

/// The protocol of a provider, as a line names it.
fn protocol_name(provider_type: &str) -> &'static str {
    if provider_type == GLOBAL_OIDC {
        "OpenID Connect"
    } else {
        "SAML"
    }
}

/// Why somebody without an account got none, and what lets people in.
fn reason(refusal: GlobalSsoNewcomerRefusal) -> &'static str {
    match refusal {
        GlobalSsoNewcomerRefusal::InviteFirst => {
            "its \"People without an account\" is \"Must be invited first\". Invite them to a project first"
        }
        GlobalSsoNewcomerRefusal::NoProjectAttached => {
            "no project is attached to it, and people get an account only by joining an attached project, whatever \"People without an account\" says. Attach the projects people should join, with their teams, under Attached Projects on the provider's page in the Admin Dashboard, or invite them to a project first"
        }
        GlobalSsoNewcomerRefusal::NoAttachedProjectHasTeams => {
            "none of its attached projects has teams of that project for people to join. Attach the projects again, with the teams people should join, under Attached Projects on the provider's page in the Admin Dashboard, or invite them to a project first"
        }
    }
}

/// Says why the provider turned away somebody without an account: the guide of single sign-on
/// sends whoever runs the server to this line.
pub(super) fn turned_away(
    provider_type: &str,
    provider_name: &str,
    provider_id: &str,
    refusal: GlobalSsoNewcomerRefusal,
) {
    tracing::info!(
        operator_notice = true,
        "The server's {} provider \"{provider_name}\" ({provider_id}) turned away someone with no account, without making one: {}.",
        protocol_name(provider_type),
        reason(refusal)
    );
}

/// Says that a project has no room for somebody who signed in through a provider attached to it.
pub(super) fn no_room(provider_type: &str, user_id: &str, project_id: &str) {
    tracing::info!(
        "The server's {} provider did not add user {user_id} to project {project_id}: it has no room for another person.",
        protocol_name(provider_type)
    );
}

/// Says which attached projects have teams of another project, as nobody joins those. A sign-in
/// goes on where they cannot be read.
pub(super) async fn teams_of_other_projects(
    store: &dyn IdentityStore,
    provider_type: &str,
    provider_id: &str,
) {
    let found = match store
        .teams_of_other_projects(provider_type, provider_id)
        .await
    {
        Ok(found) => found,
        Err(error) => {
            tracing::debug!(%error, provider_id, "The teams of a provider's attached projects could not be read.");
            return;
        }
    };
    for (project_id, count) in found {
        tracing::warn!(
            "The server's {} provider {provider_id} is attached to project {project_id} with {count} team(s) that are not teams of that project, so nobody who signs in with it joins them. Attach the project again with its own teams.",
            protocol_name(provider_type)
        );
    }
}
