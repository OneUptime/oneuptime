//! An invitation's single-use link to its project's single sign-on, for
//! someone who has signed up already (Node's `InvitationSsoSignInLink` and
//! `InvitationSsoSignIn`, #10178).
//!
//! On OneUptime's cloud a project's provider signs an account in only once
//! its mailbox has confirmed that it may. An invitation into a project whose
//! single sign-on manages its people's sign-in gives someone who has signed
//! up a link of their own: a UUID token, stored as an emailed link for the
//! account and the invited address for as long as an invitation's sign-up
//! link, and a signature over it, this purpose and the project under the
//! token signing key. The project's SSO page posts the link back as its
//! person picks a provider, and the server takes it, once, as the mailbox's
//! confirmation. Only the invited mailbox is sent the link, and every ask is
//! answered alike.

use crate::account_links::{has_expired, is_hyphenated_uuid, js_trim};
use crate::crypto_tokens::TokenSigningKey;
use crate::router::{refresh_all_permissions, IdentityAppState};
use crate::store::{EmailVerificationTokenRecord, IdentityStore, InvitationRecord, UserRecord};
use crate::{AuthConfig, AuthError};
use chrono::{Duration, Utc};
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// What a link's signature is made for: nothing else is signed with it
/// (`INVITATION_SSO_SIGN_IN_PURPOSE`).
pub const INVITATION_SSO_SIGN_IN_PURPOSE: &str = "invitation-project-sso-sign-in";

/// How long a link lives: as long as an invitation's sign-up link
/// (`INVITATION_SSO_SIGN_IN_EXPIRY_IN_DAYS`, `REGISTRATION_TOKEN_EXPIRY_IN_DAYS`).
pub const INVITATION_SSO_SIGN_IN_EXPIRY_DAYS: i64 = 7;

/// The query parameter of the project's SSO page that carries the link's
/// token (`INVITATION_SSO_TOKEN_PARAMETER`).
pub const INVITATION_SSO_TOKEN_PARAMETER: &str = "invitation";

/// The query parameter that carries its signature
/// (`INVITATION_SSO_SIGNATURE_PARAMETER`).
pub const INVITATION_SSO_SIGNATURE_PARAMETER: &str = "signature";

/// Where an ask with a link ends (`SignUpInvitationSsoOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationSsoSignInOutcome {
    /// The link was spent and the project's single sign-on may sign the account in.
    Confirmed,
    /// A self-hosted server asks no mailbox.
    NotNeeded,
    /// The request did not name a token, a signature and a project as the server writes them.
    LinkNotAsked,
    /// The signature is not the server's, for this purpose, token and project.
    LinkNotSigned,
    /// The token is not a stored link, or has expired, or its account is gone.
    LinkNotLive,
    /// The account no longer has the address the link was sent to.
    AccountMoved,
    /// The account is blocked.
    Blocked,
    /// A OneUptime administrator never signs in through a project's provider.
    Administrator,
    /// No invitation into the project waits for the account.
    NoInvitationWaiting,
    /// Single sign-on would not manage the account's sign-in once in the project.
    NotManagedBySso,
    /// The project has no provider of its own turned on.
    NoProjectProvider,
    /// Another request spent the link after this one read it.
    LinkSpentMeanwhile,
    /// No invitation was accepted, so no consent was recorded.
    NotJoined,
    /// The server could not finish.
    Failed,
}

impl InvitationSsoSignInOutcome {
    /// What the server's log says of it, in Node's words.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::NotNeeded => "this server signs people in through a project's single sign-on without asking their mailbox",
            Self::LinkNotAsked => "the request did not name a link's token, its signature and a project",
            Self::LinkNotSigned => "the link's signature is not the server's, for this project",
            Self::LinkNotLive => "the link's token is not live for the address",
            Self::AccountMoved => "the account's address is no longer the one the link was sent to",
            Self::Blocked => "the account is blocked",
            Self::Administrator => "the account is a OneUptime administrator's",
            Self::NoInvitationWaiting => "no invitation into the project waits for the account",
            Self::NotManagedBySso => "single sign-on would not manage the person's sign-in once they join the project",
            Self::NoProjectProvider => "the project has no provider of its own turned on",
            Self::LinkSpentMeanwhile => "another request spent the link first",
            Self::NotJoined => "no invitation was accepted, so no consent was recorded",
            Self::Failed => "the server could not finish",
        }
    }
}

/// The signature that binds a token to this purpose and the project
/// (`getSignature`): hex HMAC-SHA256, under the token signing key, of
/// `purpose:token:projectId`, both lower-cased.
pub fn invitation_sso_sign_in_signature(
    key: &TokenSigningKey,
    token: &str,
    project_id: &str,
) -> String {
    let signed = [
        INVITATION_SSO_SIGN_IN_PURPOSE,
        &token.to_lowercase(),
        &project_id.to_lowercase(),
    ]
    .join(":");
    hex::encode(ou_crypto::derive_purpose_key(key.active_key(), &signed))
}

/// Whether `signature` is the server's for this token and project, compared
/// in constant time (`isSignatureValid`).
pub fn is_invitation_sso_sign_in_signature_valid(
    key: &TokenSigningKey,
    token: &str,
    signature: &str,
    project_id: &str,
) -> bool {
    let expected = invitation_sso_sign_in_signature(key, token, project_id);
    bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
}

/// Mints a link for an account and the address it is invited at, into the
/// project, and gives back the project's SSO page with it (`mint`,
/// `getPageUrl`): `<server>/accounts/sso/<projectId>?invitation=<token>&signature=<signature>`.
/// The caller puts it in the invitation email to that address, and nowhere
/// else: never into an answer or a log.
pub async fn mint_invitation_sso_sign_in_link(
    store: &dyn IdentityStore,
    config: &AuthConfig,
    user_id: &str,
    email: &str,
    project_id: &str,
) -> Result<String, AuthError> {
    let token = Uuid::new_v4().to_string();
    store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: token.clone(),
            user_id: user_id.to_string(),
            email: email.to_string(),
            expires_at: Utc::now() + Duration::days(INVITATION_SSO_SIGN_IN_EXPIRY_DAYS),
            created_at: Utc::now(),
        })
        .await?;
    let signature = invitation_sso_sign_in_signature(&config.token_signing_key, &token, project_id);
    Ok(format!(
        "{}/accounts/sso/{project_id}?{INVITATION_SSO_TOKEN_PARAMETER}={token}&{INVITATION_SSO_SIGNATURE_PARAMETER}={signature}",
        config.server_address()
    ))
}

/// A link every check has passed, not spent yet.
pub struct CheckedInvitationLink {
    token: String,
    user: UserRecord,
    project_id: String,
}

/// Never prints the link's token: whoever holds it, with its signature,
/// confirms the project's single sign-on for the account.
impl std::fmt::Debug for CheckedInvitationLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedInvitationLink")
            .field("user_id", &self.user.id)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

/// Takes a link as its mailbox's confirmation of the project's single
/// sign-on (`InvitationSsoSignIn.confirm`). Never fails: what came of it, a
/// failure included, is said only in the server's log, by project
/// (`confirmAndLog`), and the route answers every ask alike.
pub async fn confirm(
    state: &IdentityAppState,
    token: &str,
    signature: &str,
    project_id: &str,
) -> InvitationSsoSignInOutcome {
    use InvitationSsoSignInOutcome as Outcome;
    let checked = check_link(state, token, signature, project_id).await;
    let outcome = match checked {
        Ok(Ok(link)) => spend_link(state, link).await,
        Ok(Err(refused)) => Ok(refused),
        Err(err) => Err(err),
    }
    .unwrap_or_else(|err| {
        tracing::error!(error = %err, "An invitation's link could not be checked.");
        Outcome::Failed
    });
    // A confirmation is logged as it is recorded (`spend_link`).
    if !matches!(outcome, Outcome::Confirmed | Outcome::NotNeeded) {
        let project_id = js_trim(project_id);
        let project = if is_hyphenated_uuid(project_id) {
            format!("project {project_id}")
        } else {
            "a project".to_string()
        };
        tracing::info!(outcome = %outcome.as_str(), "An invitation's link did not confirm the single sign-on of {project}: {}.", outcome.as_str());
    }
    outcome
}

/// Reads everything that can refuse a link, before anything is written
/// (`confirmOrSayWhyNot`, then `confirmProjectSsoForAccount` up to spending):
///
/// - this is OneUptime's cloud: a self-hosted server asks no mailbox;
/// - the request names a token, a signature and a project, each as the
///   server writes them, and the signature is the server's - checked before
///   anything is read;
/// - the token is a stored link, not expired, whose account still has the
///   address the link went to, is not blocked and is no administrator's;
/// - an invitation into the project waits for the account, its sign-in would
///   be managed by the project's single sign-on once in it, and the project
///   has a provider of its own turned on.
///
/// This store keeps an invitation by the address it went to, not by
/// account, so the account's invitations are those to its address: the
/// link's, as checked above.
pub async fn check_link(
    state: &IdentityAppState,
    token: &str,
    signature: &str,
    project_id: &str,
) -> Result<Result<CheckedInvitationLink, InvitationSsoSignInOutcome>, AuthError> {
    use InvitationSsoSignInOutcome as Outcome;
    if !state.config.is_billing_enabled {
        return Ok(Err(Outcome::NotNeeded));
    }
    let (token, signature, project_id) = (js_trim(token), js_trim(signature), js_trim(project_id));
    if !is_hyphenated_uuid(token)
        || !is_signature_shape(signature)
        || !is_hyphenated_uuid(project_id)
    {
        return Ok(Err(Outcome::LinkNotAsked));
    }
    let key = &state.config.token_signing_key;
    if !is_invitation_sso_sign_in_signature_valid(key, token, signature, project_id) {
        return Ok(Err(Outcome::LinkNotSigned));
    }
    let project_id = project_id.to_ascii_lowercase();
    let store = state.store.as_ref();
    let link = store.find_email_verification_token(token).await?;
    let Some(link) = link.filter(|link| !has_expired(link.expires_at, Utc::now())) else {
        return Ok(Err(Outcome::LinkNotLive));
    };
    let Some(user) = store.find_user_by_id(&link.user_id).await? else {
        return Ok(Err(Outcome::LinkNotLive));
    };
    if user.email.to_lowercase() != link.email.to_lowercase() {
        return Ok(Err(Outcome::AccountMoved));
    }
    if user.is_blocked {
        return Ok(Err(Outcome::Blocked));
    }
    if user.is_master_admin {
        return Ok(Err(Outcome::Administrator));
    }
    let invitations = store.find_pending_invitations(&user.email).await?;
    if !invitations.iter().any(|i| is_into(i, &project_id)) {
        return Ok(Err(Outcome::NoInvitationWaiting));
    }
    if !is_managed_by_projects_once_in(store, &user, &invitations, &project_id).await? {
        return Ok(Err(Outcome::NotManagedBySso));
    }
    let has_saml = !store
        .list_scoped_saml_providers(&project_id)
        .await?
        .is_empty();
    if !has_saml
        && store
            .list_scoped_oidc_providers(&project_id)
            .await?
            .is_empty()
    {
        return Ok(Err(Outcome::NoProjectProvider));
    }
    Ok(Ok(CheckedInvitationLink {
        token: link.token,
        user,
        project_id,
    }))
}

/// Spends a checked link first, so of two requests racing on one link only
/// the one whose spend removed it goes on; then accepts the account's
/// invitations into the project, verifies its address - the spent link
/// proved the mailbox - and records its consent. With no invitation
/// accepted, none is recorded (`confirmProjectSsoForAccount`).
///
/// Where Node logs an acceptance that failed and answers `NotJoined`, this
/// fails (`Failed`): either way the link is spent and no consent recorded.
/// With consent recorded, the account's permissions are built again for
/// every server.
pub async fn spend_link(
    state: &IdentityAppState,
    link: CheckedInvitationLink,
) -> Result<InvitationSsoSignInOutcome, AuthError> {
    use InvitationSsoSignInOutcome as Outcome;
    let store = state.store.as_ref();
    if !store.delete_email_verification_token(&link.token).await? {
        return Ok(Outcome::LinkSpentMeanwhile);
    }
    let CheckedInvitationLink {
        user, project_id, ..
    } = link;
    let waiting: Vec<InvitationRecord> = store
        .find_pending_invitations(&user.email)
        .await?
        .into_iter()
        .filter(|i| is_into(i, &project_id))
        .collect();
    for invitation in &waiting {
        store.accept_invitation(&invitation.token, &user.id).await?;
    }
    if !user.is_email_verified {
        let mut verified = user.clone();
        verified.is_email_verified = true;
        store.upsert_user(verified).await?;
    }
    if waiting.is_empty() {
        return Ok(Outcome::NotJoined);
    }
    store
        .grant_project_sso_consent(&project_id, &user.id)
        .await?;
    refresh_all_permissions(state, &user).await?;
    tracing::info!(user_id = %user.id, project_id = %project_id, "An invitation's link confirmed its project's single sign-on from the mailbox");
    Ok(Outcome::Confirmed)
}

/// What a link's signature is written as: an HMAC-SHA256 in lower-case hex.
fn is_signature_shape(signature: &str) -> bool {
    signature.len() == 64
        && signature
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_into(invitation: &InvitationRecord, project_id: &str) -> bool {
    invitation.project_id.eq_ignore_ascii_case(project_id)
}

/// Whether the account's sign-in would be managed by its projects' single
/// sign-on once it is in `project_id` (`SsoManagedSignIn.getManagedByOnceIn`
/// answering `Projects`): not when the server itself requires single sign-on
/// (that is the server's), and only when that project and every other one
/// the account is in or invited to requires single sign-on and manages its
/// people's sign-in with it. Someone who also belongs to a project that does
/// not keeps their own sign-in. The account is no administrator's here.
async fn is_managed_by_projects_once_in(
    store: &dyn IdentityStore,
    user: &UserRecord,
    invitations: &[InvitationRecord],
    project_id: &str,
) -> Result<bool, AuthError> {
    if store.get_global_settings().await?.is_sso_required {
        return Ok(false);
    }
    let mut projects = store.user_projects(&user.id).await?;
    projects.extend(invitations.iter().map(|i| i.project_id.clone()));
    projects.insert(project_id.to_string());
    for project in &projects {
        if !store.manages_sign_in_with_sso(project).await? {
            return Ok(false);
        }
    }
    Ok(true)
}
