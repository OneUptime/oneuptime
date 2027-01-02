//! Whether single sign-on manages somebody's sign-in (Node's `SsoManagedSignIn`): the settings
//! it refuses them, and what their profile says of it.

use super::*;
use crate::state::ProjectRecord;
use ou_auth::router::{managing_sso_provider_names, names_on_a_profile, SsoManagedBy};

/// Where somebody stands (`SsoManagedSignIn.getStateFor`).
#[derive(Default)]
struct Standing {
    /// Whether the server requires single sign-on of them. Their projects are not read then.
    is_required_by_server: bool,
    /// Their projects that require single sign-on and manage sign-in with it, by name: none
    /// that is blocked, as its providers sign nobody in.
    managing: Vec<ProjectRecord>,
    /// Their projects that leave their sign-in to them, by name.
    others: Vec<ProjectRecord>,
}

impl Standing {
    fn is_managed(&self) -> bool {
        self.is_required_by_server || !self.managing.is_empty() && self.others.is_empty()
    }

    /// Whose providers sign them in, where some of their projects manage it too; none where
    /// nothing does.
    fn managed_by(&self) -> Option<SsoManagedBy> {
        if self.is_required_by_server {
            return Some(SsoManagedBy::Server);
        }
        let ids: Vec<String> = self.managing.iter().map(|p| p.id.clone()).collect();
        (!ids.is_empty()).then_some(SsoManagedBy::Projects(ids))
    }
}

/// Never a master admin's; everybody else's while the server requires single sign-on; otherwise
/// while every project they are in, an invitation not accepted yet included, requires it and
/// manages sign-in with it, and at least one of them is not blocked.
async fn standing_of(state: &CoreDomainState, user: &UserRecord) -> Result<Standing, DomainError> {
    let mut standing = Standing::default();
    if user.is_master_admin {
        return Ok(standing);
    }
    if state.store.get_global_config().await?.require_sso_for_login {
        standing.is_required_by_server = true;
        return Ok(standing);
    }
    let memberships = state.store.list_team_members_for_user(&user.id).await?;
    let project_ids: HashSet<String> = memberships
        .into_iter()
        .map(|membership| membership.project_id.to_ascii_lowercase())
        .collect();
    for project_id in project_ids {
        let project = state.store.get_project(&project_id).await?;
        match project.filter(|project| !project.is_deleted) {
            Some(p) if p.require_sso_for_login && p.manage_sign_in_with_sso => {
                if !p.is_blocked {
                    standing.managing.push(p);
                }
            }
            Some(p) => standing.others.push(p),
            None => {}
        }
    }
    for projects in [&mut standing.managing, &mut standing.others] {
        projects.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    }
    Ok(standing)
}

/// Whether single sign-on manages `user`'s sign-in, so their password, passkeys and two-factor
/// authentication are their identity provider's (Node's `SsoManagedSignIn.isManagedBySso`).
pub(crate) async fn sso_manages_sign_in_of(
    state: &CoreDomainState,
    user: &UserRecord,
) -> Result<bool, DomainError> {
    Ok(standing_of(state, user).await?.is_managed())
}

/// Refuses a change to `user`'s own sign-in while single sign-on manages it
/// (Node's `SsoManagedSignIn.assertMayChangeLocalSignIn`).
pub(crate) async fn assert_may_change_local_sign_in(
    state: &CoreDomainState,
    user: &UserRecord,
) -> Result<(), DomainError> {
    if sso_manages_sign_in_of(state, user).await? {
        return Err(DomainError::BadData(
            SSO_MANAGED_SIGN_IN_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// What User Profile is told about the signed-in person (`GET /user/sign-in-management`, Node's
/// `SsoManagedSignIn.getSignInManagement`): whether their organization manages their sign-in, the
/// providers that sign them in, and - when some of their projects manage it but not every one
/// does - the projects that keep their settings theirs. Nothing where none of them manages it.
pub(super) async fn sign_in_management(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let user = require_user(&state, &uid).await?;
    let standing = standing_of(&state, &user).await?;
    let provider_names = match standing.managed_by() {
        Some(managed_by) => provider_names(&state, &managed_by).await,
        None => return Ok(no_cache_json(answer(false, Vec::new(), Vec::new()))),
    };
    let others = standing.others.iter().map(|project| project.name.clone());
    let others = names_on_a_profile(others);
    Ok(no_cache_json(answer(
        standing.is_managed(),
        provider_names,
        others,
    )))
}

fn answer(is_managed: bool, provider_names: Vec<String>, other_projects: Vec<String>) -> Value {
    json!({
        "isManagedBySso": is_managed,
        "ssoProviderNames": provider_names,
        "localSignInProjectNames": other_projects,
    })
}

/// The names of the providers that sign somebody in. A courtesy: the card says "single sign-on"
/// without them, so names that cannot be read are logged and left out.
async fn provider_names(state: &CoreDomainState, managed_by: &SsoManagedBy) -> Vec<String> {
    let Some(identities) = &state.identities else {
        return Vec::new();
    };
    let names = managing_sso_provider_names(identities.as_ref(), managed_by).await;
    names.unwrap_or_else(|error| {
        tracing::error!(%error, "Could not read the SSO providers for a person's profile; it names none.");
        Vec::new()
    })
}
