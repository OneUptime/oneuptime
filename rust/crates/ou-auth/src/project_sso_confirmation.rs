//! Confirming from the mailbox that a project's single sign-on may sign an
//! account in, on OneUptime's cloud (Node's `ProjectSsoSignInConfirmation`,
//! in `Identity/Utils` and `Identity/API`).
//!
//! The link goes only to the address the provider asserted, never into the
//! sign-in's answer. An account's link carries a UUID token, stored with the
//! account and the provider for 24 hours and one use ([`crate::sso_consent`]),
//! and a signature over it and the address under the token signing key. An
//! address with no account gets a signed claim (`account`) instead, which
//! works for 24 hours, until there is an account at the address.
//!
//! Somebody who confirmed a provider without their account's second step, as
//! everybody did before it was asked for, gets no email: their sign-in is
//! answered with the page itself, which asks for that step and for nothing
//! else ([`LinkKind::SecondStep`]).
//!
//! Confirming says who may sign the account in, and nothing of the project:
//! the sign-in that follows adds its person to it. A link may be older than
//! the day they were removed, and only the provider knows who is in now.
//!
//! Node renders `SsoSignInConfirmation.ejs` with each page's variables; this
//! port answers the same variables as JSON, as its other routes answer.

use crate::account_links::{is_hyphenated_uuid, js_trim};
use crate::account_mail::{ExtendedAccountMail, ExtendedAccountMailKind, PRODUCT_NAME};
use crate::crypto_tokens::{DecodeOptions, JsonWebToken, PasswordHash, TokenSigningKey};
use crate::oidc::is_valid_email;
use crate::request_origin::{EmailReader, RequestOrigin, RequestOriginEmailVars};
use crate::router::{confirm_proved_address, opening_refusal, IdentityAppState};
use crate::saml::{
    cut_to_account_name, filter_project_teams, PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS,
};
use crate::sso_consent::{
    asked_since, quoted, AskedConsent, ConsentProvider, ProviderToConfirm, OIDC, SAML,
};
use crate::store::{IdentityStore, UserRecord};
use crate::AuthError;
use chrono::{DateTime, Duration, Utc};
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_IN_TITLE;
use serde_json::{json, Map, Value};
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// What an account link's signature is made for (`SIGNATURE_PURPOSE`).
pub const PROJECT_SSO_CONFIRMATION_SIGNATURE_PURPOSE: &str = "project-sso-sign-in-confirmation";

/// The same of a link that a sign-in is answered with ([`LinkKind::SecondStep`]).
const SECOND_STEP_SIGNATURE_PURPOSE: &str = "project-sso-second-step";

/// How long such a link works.
const SECOND_STEP_EXPIRY_MINUTES: i64 = 10;

/// The `purpose` of the claim a new account's link carries
/// (`PROJECT_SSO_NEW_ACCOUNT_PURPOSE`).
pub const PROJECT_SSO_NEW_ACCOUNT_PURPOSE: &str = "project-sso-new-account-confirmation";

/// The parameter that carries it (`PROJECT_SSO_NEW_ACCOUNT_PARAMETER`).
pub const PROJECT_SSO_NEW_ACCOUNT_PARAMETER: &str = "account";

/// At most one confirmation email per account (or address) and provider in this
/// time (`PROJECT_SSO_CONFIRMATION_EMAIL_THROTTLE_MS`).
pub const PROJECT_SSO_CONFIRMATION_EMAIL_THROTTLE_SECONDS: u64 = 5 * 60;

/// At most this many in the same time for all the providers of a project, which its admins can
/// add and change as they like.
pub const PROJECT_SSO_CONFIRMATION_EMAILS_PER_PROJECT: u32 = 3;

/// A provider as a confirmation link's address names it: its kind, its project and its id.
pub type LinkAddress<'a> = (&'a str, &'a str, &'a str);

/// How an account is handed a link that asks for its consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// By email. Following it proves that the mailbox is theirs.
    Mailbox,
    /// As the answer to a sign-in through a provider that the account let sign it in, but without
    /// its second step. It asks for that step, and proves nothing else.
    SecondStep,
}

impl LinkKind {
    /// The parameter that carries its token.
    pub fn token_parameter(self) -> &'static str {
        match self {
            Self::Mailbox => "token",
            Self::SecondStep => "secondStep",
        }
    }

    /// What its signature is made for, so that neither kind passes for the other.
    fn signature_purpose(self) -> &'static str {
        match self {
            Self::Mailbox => PROJECT_SSO_CONFIRMATION_SIGNATURE_PURPOSE,
            Self::SecondStep => SECOND_STEP_SIGNATURE_PURPOSE,
        }
    }

    /// The links that still work at `now` were made after this.
    fn made_since(self, now: DateTime<Utc>) -> DateTime<Utc> {
        match self {
            Self::Mailbox => asked_since(now),
            Self::SecondStep => now - Duration::minutes(SECOND_STEP_EXPIRY_MINUTES),
        }
    }
}

/// An account's link as its page is opened with it: its kind, its token, and the signature over
/// that.
pub type SignedLink<'a> = (LinkKind, &'a str, &'a str);

/// The confirmation email's subject.
pub fn confirmation_subject() -> String {
    format!("Confirm single sign-on for your {PRODUCT_NAME} account")
}

/// What a project's name reads as when it has none, or is not there
/// (`getProjectName`).
const UNNAMED_PROJECT: &str = "your organization";

/// How a confirmation page names `project_id` (`getProjectName`): by its
/// name, or as [`UNNAMED_PROJECT`].
pub async fn project_name(state: &IdentityAppState, project_id: &str) -> Result<String, AuthError> {
    let name = state.store.find_project_name(project_id).await?;
    let name = name.filter(|name| !name.is_empty());
    Ok(name.unwrap_or_else(|| UNNAMED_PROJECT.to_string()))
}

/// Where a confirmation ends (`ProjectSsoConfirmationOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSsoConfirmationOutcome {
    /// The project's single sign-on may now sign the account in.
    Confirmed,
    /// Not a link this server sent, or one already used.
    InvalidLink,
    /// A link that is too old: an emailed one past its 24 hours.
    ExpiredLink,
    /// The account is blocked.
    AccountBlocked,
    /// The provider was turned off or removed since the email went.
    ProviderUnavailable,
    /// The provider was set up anew since the email went: it is not the one that asked.
    ProviderChanged,
    /// The provider has no teams of its project to add someone new to.
    NoDefaultTeams,
    /// Nobody opens an account at the address, for the reason given.
    AddressRefused(&'static str),
}

/// `kind` as Node's `isProjectSsoKind` reads it.
pub fn is_project_sso_kind(kind: &str) -> bool {
    kind == SAML || kind == OIDC
}

/// The signature an account's link carries for its token (`getSignature`):
/// hex HMAC-SHA256, under the token signing key, of
/// `purpose:token:kind:projectId:providerId:email`, the account's address
/// last.
pub fn confirmation_signature(
    link: LinkKind,
    key: &TokenSigningKey,
    token: &str,
    (kind, project_id, provider_id): LinkAddress<'_>,
    email: &str,
) -> String {
    let signed = [
        link.signature_purpose(),
        token,
        kind,
        project_id,
        provider_id,
        email,
    ]
    .join(":");
    hex::encode(ou_crypto::derive_purpose_key(key.active_key(), &signed))
}

/// Whether `signature` is the one for these parts, compared in constant time
/// (`isSignatureValid`).
pub fn is_confirmation_signature_valid(
    key: &TokenSigningKey,
    (link, token, signature): SignedLink<'_>,
    address: LinkAddress<'_>,
    email: &str,
) -> bool {
    let expected = confirmation_signature(link, key, token, address, email);
    bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
}

/// The confirmation page's address (`getConfirmationRoute`).
pub fn confirmation_route((kind, project_id, provider_id): LinkAddress<'_>) -> String {
    format!("/identity/sso-sign-in-confirmation/{kind}/{project_id}/{provider_id}")
}

/// Where signing in through the provider starts (`getSignInStartRoute`).
pub(crate) fn sign_in_start_route((kind, project_id, provider_id): LinkAddress<'_>) -> String {
    let start = if kind == SAML { "sso" } else { "oidc" };
    format!("/identity/{start}/{project_id}/{provider_id}")
}

/// Where the last confirmation email to `who` about `provider` is kept in mind.
fn email_slot(who: &str, project_id: &str, provider: &ConsentProvider) -> String {
    let (id, fingerprint) = (&provider.id, &provider.fingerprint);
    format!("project-sso-confirmation-email:{who}:{project_id}:{id}:{fingerprint}")
}

/// Takes the one confirmation email `who` may have now about `provider`, and one of those they
/// may have about all of `project_id`'s (`takeEmailSlot`).
async fn take_email_slot(
    state: &IdentityAppState,
    who: &str,
    project_id: &str,
    provider: &ConsentProvider,
) -> Result<bool, AuthError> {
    let lifetime = std::time::Duration::from_secs(PROJECT_SSO_CONFIRMATION_EMAIL_THROTTLE_SECONDS);
    let take = |slot: String| async move {
        state
            .challenges
            .set_nx(&slot, String::new(), lifetime)
            .await
    };
    if !take(email_slot(who, project_id, provider)).await? {
        return Ok(false);
    }
    for turn in 1..=PROJECT_SSO_CONFIRMATION_EMAILS_PER_PROJECT {
        let slot = format!("project-sso-confirmation-email:{who}:{project_id}:{turn}");
        if take(slot).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Sends `to` the `link` that lets `provider` of a project sign it in. The email says which
/// provider of which project asks, and when and from where `origin` signed in: whoever
/// administers a project can name any address there, so its reader may never have tried to sign
/// in at all.
async fn send_link(
    state: &IdentityAppState,
    mail_kind: ExtendedAccountMailKind,
    (to, link): (&str, String),
    project_id: &str,
    provider: &ProviderToConfirm,
    origin: RequestOriginEmailVars,
) -> Result<(), AuthError> {
    let mail = ExtendedAccountMail {
        kind: mail_kind,
        to: to.to_string(),
        subject: confirmation_subject(),
        link: Some(link),
        home_url: None,
        resource_name: Some(project_name(state, project_id).await?),
        project_id: None,
        origin: Some(origin),
        status_page_delivery: None,
        sso_projects: Vec::new(),
        has_more_sso_projects: false,
        sso_provider: Some(provider.in_words()),
        language: None,
    };
    state.mailer.send_extended(mail).await;
    Ok(())
}

/// Emails `user` a link to confirm that the project's provider may sign it in
/// (`requestConfirmation`), as `origin` just asked. Never fails: a failure is logged, as Node's is.
pub async fn request_confirmation(
    state: &IdentityAppState,
    user: &UserRecord,
    project_id: &str,
    provider: &ProviderToConfirm,
    origin: &RequestOrigin,
) {
    let sent = send_confirmation(state, user, project_id, provider, origin).await;
    if let Err(err) = sent {
        tracing::error!(error = %err, user_id = %user.id, project_id, "A project SSO confirmation email was not sent.");
    }
}

async fn send_confirmation(
    state: &IdentityAppState,
    user: &UserRecord,
    project_id: &str,
    provider: &ProviderToConfirm,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let consent = &provider.consent;
    if !take_email_slot(state, &user.id, project_id, consent).await? {
        return Ok(());
    }
    let asked = ask(state, user, project_id, consent).await?;
    let link = account_link(state, LinkKind::Mailbox, &asked, &user.email);
    let mail_kind = ExtendedAccountMailKind::ConfirmProjectSsoSignIn;
    let origin = RequestOriginEmailVars::written_for(user.email_reader(), Some(origin), Utc::now());
    let mail = (user.email.as_str(), link);
    send_link(state, mail_kind, mail, project_id, provider, origin).await
}

/// Keeps a new link that asks for `user`'s consent to the project's `provider`.
async fn ask(
    state: &IdentityAppState,
    user: &UserRecord,
    project_id: &str,
    provider: &ConsentProvider,
) -> Result<AskedConsent, AuthError> {
    let asked = AskedConsent {
        token: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        project_id: project_id.to_string(),
        provider: provider.clone(),
        asked_at: Utc::now(),
    };
    state.store.ask_project_sso_consent(&asked).await?;
    Ok(asked)
}

/// The address of the page that asks for the second step of `user`, who let the project's
/// `provider` sign them in without it.
pub(crate) async fn second_step_page(
    state: &IdentityAppState,
    user: &UserRecord,
    project_id: &str,
    provider: &ConsentProvider,
) -> Result<String, AuthError> {
    let asked = ask(state, user, project_id, provider).await?;
    Ok(account_link(
        state,
        LinkKind::SecondStep,
        &asked,
        &user.email,
    ))
}

/// The link of `kind` that asks for `asked`, whose account has the address `email`.
pub fn account_link(
    state: &IdentityAppState,
    kind: LinkKind,
    asked: &AskedConsent,
    email: &str,
) -> String {
    let address = (
        asked.provider.kind,
        asked.project_id.as_str(),
        asked.provider.id.as_str(),
    );
    let (token, key) = (&asked.token, &state.config.token_signing_key);
    let signature = confirmation_signature(kind, key, token, address, email);
    let (server, route) = (state.config.server_address(), confirmation_route(address));
    let parameter = kind.token_parameter();
    format!("{server}{route}?{parameter}={token}&signature={signature}")
}

/// Emails an address with no account a link to confirm that the project's
/// provider may set one up and sign it in (`requestConfirmationForNewAccount`),
/// as `origin` just asked. Never fails: a failure is logged, as Node's is.
pub async fn request_confirmation_for_new_account(
    state: &IdentityAppState,
    email: &str,
    name: Option<&str>,
    project_id: &str,
    provider: &ProviderToConfirm,
    origin: &RequestOrigin,
) {
    let sent = send_new_account_confirmation(state, email, name, project_id, provider, origin);
    if let Err(err) = sent.await {
        tracing::error!(error = %err, project_id, "A project SSO confirmation email was not sent.");
    }
}

async fn send_new_account_confirmation(
    state: &IdentityAppState,
    email: &str,
    name: Option<&str>,
    project_id: &str,
    provider: &ProviderToConfirm,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let consent = &provider.consent;
    let who = format!("new:{}", email.to_lowercase());
    if !take_email_slot(state, &who, project_id, consent).await? {
        return Ok(());
    }
    let mut claims = Map::new();
    claims.insert("purpose".into(), PROJECT_SSO_NEW_ACCOUNT_PURPOSE.into());
    claims.insert("email".into(), email.into());
    claims.insert("name".into(), name.unwrap_or_default().into());
    claims.insert("kind".into(), consent.kind.into());
    claims.insert("projectId".into(), project_id.into());
    claims.insert("providerId".into(), consent.id.as_str().into());
    claims.insert(
        "providerFingerprint".into(),
        consent.fingerprint.as_str().into(),
    );
    let key = &state.config.token_signing_key;
    let lifetime = PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS;
    let account = JsonWebToken::sign_json_payload(key, claims, lifetime, None)?;
    let route = confirmation_route((consent.kind, project_id, &consent.id));
    let server = state.config.server_address();
    let link = format!("{server}{route}?{PROJECT_SSO_NEW_ACCOUNT_PARAMETER}={account}");
    let mail_kind = ExtendedAccountMailKind::ConfirmProjectSsoNewAccount;
    // Nobody has an account here: the time is written in UTC.
    let origin =
        RequestOriginEmailVars::written_for(EmailReader::default(), Some(origin), Utc::now());
    send_link(
        state,
        mail_kind,
        (email, link),
        project_id,
        provider,
        origin,
    )
    .await
}

/// What a new account's link claims (`readNewAccountToken`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSsoNewAccount {
    /// The address the provider asserted.
    pub email: String,
    /// The name it asserted, if any.
    pub name: Option<String>,
    /// What the provider was when it did ([`ConsentProvider::fingerprint`]).
    pub provider_fingerprint: String,
    /// Whether the link is past its 24 hours.
    pub is_expired: bool,
}

/// Reads a new account's link for this kind, project and provider: `None`
/// when it is not one this server signed for them (`readNewAccountToken`).
pub fn read_new_account_token(
    key: &TokenSigningKey,
    account: &str,
    address: LinkAddress<'_>,
) -> Option<ProjectSsoNewAccount> {
    let (kind, project_id, provider_id) = address;
    if account.is_empty() || !is_link_address(address) {
        return None;
    }
    let (claims, is_expired) =
        match JsonWebToken::decode_json_payload(key, account, DecodeOptions::default()) {
            Ok(claims) => (claims, false),
            Err(_) => {
                let expired = DecodeOptions {
                    accept_expired: true,
                    now: None,
                };
                (
                    JsonWebToken::decode_json_payload(key, account, expired).ok()?,
                    true,
                )
            }
        };
    let text = |name: &str| claims.get(name).and_then(Value::as_str);
    let same_id = |name: &str, in_path: &str| {
        text(name).is_some_and(|claimed| claimed.to_lowercase() == in_path.to_lowercase())
    };
    let email = text("email").filter(|email| is_valid_email(email))?;
    let is_for_this_link = text("purpose") == Some(PROJECT_SSO_NEW_ACCOUNT_PURPOSE)
        && text("kind") == Some(kind)
        && same_id("projectId", project_id)
        && same_id("providerId", provider_id);
    let name = text("name").map(js_trim).filter(|name| !name.is_empty());
    is_for_this_link.then(|| ProjectSsoNewAccount {
        email: email.to_string(),
        name: name.map(str::to_string),
        provider_fingerprint: text("providerFingerprint").unwrap_or_default().to_string(),
        is_expired,
    })
}

/// Whether `address` is one a link of this server has.
fn is_link_address((kind, project_id, provider_id): LinkAddress<'_>) -> bool {
    is_project_sso_kind(kind) && is_hyphenated_uuid(project_id) && is_hyphenated_uuid(provider_id)
}

/// The enabled provider of this kind and project, with the project's teams it adds somebody new
/// to, or `None` when there is no such provider any more (`findProvider`).
pub(crate) async fn find_provider(
    store: &dyn IdentityStore,
    (kind, project_id, provider_id): LinkAddress<'_>,
) -> Result<Option<(ProviderToConfirm, Vec<String>)>, AuthError> {
    let found = if kind == SAML {
        let provider = store.find_saml_provider(provider_id).await?;
        provider
            .filter(|p| p.is_enabled && p.owner_id.as_deref() == Some(project_id))
            .map(|p| (ProviderToConfirm::from(&p), p.default_team_ids))
    } else {
        let provider = store.find_oidc_provider(provider_id).await?;
        provider
            .filter(|p| p.is_enabled && p.owner_id.as_deref() == Some(project_id))
            .map(|p| (ProviderToConfirm::from(&p), p.default_team_ids))
    };
    let Some((provider, configured)) = found else {
        return Ok(None);
    };
    let valid = store.valid_project_teams(project_id).await?;
    Ok(Some((provider, filter_project_teams(&configured, &valid))))
}

/// An account's link that passed every check and is not spent yet: what its page shows, and what
/// a confirmation holds between checking the link and spending it.
pub struct CheckedLink {
    /// How its account was handed it.
    pub kind: LinkKind,
    token: String,
    /// The account it asks.
    pub user: UserRecord,
    project_id: String,
    /// The provider it asks for.
    pub provider: ProviderToConfirm,
}

impl std::fmt::Debug for CheckedLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedLink")
            .field("kind", &self.kind)
            .field("user_id", &self.user.id)
            .field("project_id", &self.project_id)
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

/// Checks an account's link, without spending it (`confirm`): the page it ends on when it goes no
/// further.
pub async fn check_link(
    state: &IdentityAppState,
    link: SignedLink<'_>,
    address: LinkAddress<'_>,
) -> Result<Result<CheckedLink, ProjectSsoConfirmationOutcome>, AuthError> {
    use ProjectSsoConfirmationOutcome as Outcome;
    let (kind, token, _) = link;
    if !is_link_address(address) || !is_hyphenated_uuid(token) {
        return Ok(Err(Outcome::InvalidLink));
    }
    let store = state.store.as_ref();
    let Some(asked) = store.find_asked_project_sso_consent(token).await? else {
        return Ok(Err(Outcome::InvalidLink));
    };
    let user = store.find_user_by_id(&asked.user_id).await?;
    // The account must still have the address the link was made for, and a OneUptime administrator
    // never signs in through a project's provider.
    let key = &state.config.token_signing_key;
    let is_signed = |u: &UserRecord| is_confirmation_signature_valid(key, link, address, &u.email);
    let Some(user) = user.filter(|u| is_signed(u) && !u.is_master_admin) else {
        return Ok(Err(Outcome::InvalidLink));
    };
    if asked.asked_at <= kind.made_since(Utc::now()) {
        return Ok(Err(Outcome::ExpiredLink));
    }
    if user.is_blocked {
        return Ok(Err(Outcome::AccountBlocked));
    }
    let Some((provider, teams)) = find_provider(store, address).await? else {
        return Ok(Err(Outcome::ProviderUnavailable));
    };
    if provider.consent != asked.provider {
        return Ok(Err(Outcome::ProviderChanged));
    }
    let (_, project_id, _) = address;
    if teams.is_empty() {
        let member = store.has_any_project_membership(project_id, &user.id);
        if !member.await? {
            return Ok(Err(Outcome::NoDefaultTeams));
        }
    }
    let settings = store.get_global_settings().await?;
    let refusal = opening_refusal(state, &settings, &user.email, Some(&user));
    if let Some(refusal) = refusal.await? {
        return Ok(Err(Outcome::AddressRefused(refusal)));
    }
    Ok(Ok(CheckedLink {
        kind,
        token: token.to_string(),
        user,
        project_id: project_id.to_string(),
        provider,
    }))
}

/// Spends a checked link, and lets its provider sign its account in from now on. A link that was
/// spent or ended since it was checked is one already used. `is_second_step_passed` says whether
/// the account's second step was asked for and passed: without it, the consent holds only for an
/// account that has none.
pub async fn spend_link(
    state: &IdentityAppState,
    link: CheckedLink,
    is_second_step_passed: bool,
) -> Result<ProjectSsoConfirmationOutcome, AuthError> {
    let CheckedLink {
        kind,
        token,
        mut user,
        project_id,
        provider,
    } = link;
    let (consent, spends) = (&provider.consent, Some(token.as_str()));
    let store = &state.store;
    let given = store.give_project_sso_consent(
        &project_id,
        &user.id,
        consent,
        is_second_step_passed,
        spends,
    );
    if !given.await? {
        return Ok(ProjectSsoConfirmationOutcome::InvalidLink);
    }
    if kind == LinkKind::SecondStep {
        tracing::info!(user_id = %user.id, project_id, provider_id = %consent.id, "Project SSO sign-in confirmed with the account's second step.");
        return Ok(ProjectSsoConfirmationOutcome::Confirmed);
    }
    confirm_proved_address(state, &mut user).await?;
    // It is used up: when the consent ends as well, the next sign-in sends another.
    let slot = email_slot(&user.id, &project_id, consent);
    if let Err(err) = state.challenges.take(&slot).await {
        tracing::warn!(error = %err, user_id = %user.id, project_id, "The next project SSO confirmation email may have to wait.");
    }
    log_confirmation(&user, &project_id, consent);
    Ok(ProjectSsoConfirmationOutcome::Confirmed)
}

fn log_confirmation(user: &UserRecord, project_id: &str, provider: &ConsentProvider) {
    tracing::info!(user_id = %user.id, project_id, provider_id = %provider.id, "Project SSO sign-in confirmed from the mailbox.");
}

/// Checks a new account's link, without confirming it (`confirmNewAccount`): what it claims and
/// the provider it is about, or the page it ends on. It is not stored: it is used once there is an
/// account at its address, whoever made it.
pub async fn check_new_account_link(
    state: &IdentityAppState,
    account: &str,
    address: LinkAddress<'_>,
) -> Result<
    Result<(ProjectSsoNewAccount, ProviderToConfirm), ProjectSsoConfirmationOutcome>,
    AuthError,
> {
    use ProjectSsoConfirmationOutcome as Outcome;
    let key = &state.config.token_signing_key;
    let Some(claims) = read_new_account_token(key, account, address) else {
        return Ok(Err(Outcome::InvalidLink));
    };
    if claims.is_expired {
        return Ok(Err(Outcome::ExpiredLink));
    }
    let store = state.store.as_ref();
    if store.find_user_by_email(&claims.email).await?.is_some() {
        return Ok(Err(Outcome::InvalidLink));
    }
    let Some((provider, teams)) = find_provider(store, address).await? else {
        return Ok(Err(Outcome::ProviderUnavailable));
    };
    if provider.consent.fingerprint != claims.provider_fingerprint {
        return Ok(Err(Outcome::ProviderChanged));
    }
    if teams.is_empty() {
        return Ok(Err(Outcome::NoDefaultTeams));
    }
    let settings = store.get_global_settings().await?;
    let refusal = opening_refusal(state, &settings, &claims.email, None);
    if let Some(refusal) = refusal.await? {
        return Ok(Err(Outcome::AddressRefused(refusal)));
    }
    Ok(Ok((claims, provider)))
}

/// Confirms a new account's link (`confirmNewAccount`): makes the account, which the provider may
/// sign in from then on.
pub async fn confirm_new_account(
    state: &IdentityAppState,
    account: &str,
    address: LinkAddress<'_>,
) -> Result<ProjectSsoConfirmationOutcome, AuthError> {
    let (claims, provider) = match check_new_account_link(state, account, address).await? {
        Ok(checked) => checked,
        Err(refused) => return Ok(refused),
    };
    let mut user = create_account(state, &claims).await?;
    let (_, project_id, _) = address;
    let (store, consent) = (&state.store, &provider.consent);
    let given = store.give_project_sso_consent(project_id, &user.id, consent, false, None);
    given.await?;
    confirm_proved_address(state, &mut user).await?;
    log_confirmation(&user, project_id, consent);
    Ok(ProjectSsoConfirmationOutcome::Confirmed)
}

/// An account for the address, not yet verified, with a password nobody
/// knows (`UserService.createByEmail`).
async fn create_account(
    state: &IdentityAppState,
    claims: &ProjectSsoNewAccount,
) -> Result<UserRecord, AuthError> {
    state
        .seat_limit_checker
        .assert_seat_available_for_new_user()
        .await?;
    let salt = PasswordHash::generate_salt();
    let secret = &state.config.encryption_secret;
    let hash = PasswordHash::hash(&Uuid::new_v4().to_string(), &salt, secret)?;
    let account = UserRecord {
        id: Uuid::new_v4().to_string(),
        email: claims.email.to_ascii_lowercase(),
        name: claims
            .name
            .as_deref()
            .map(cut_to_account_name)
            .unwrap_or_default()
            .to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: hash,
        password_salt: Some(salt),
        is_password_generated: true,
        is_email_verified: false,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    let saved = match state.store.upsert_user(account).await {
        Ok(saved) => saved,
        Err(error) => {
            // The link was opened twice at the same moment, and the other one made the account.
            let account = state.store.find_user_by_email(&claims.email).await?;
            return account
                .filter(|user| !user.is_blocked && !user.is_master_admin)
                .ok_or(error);
        }
    };
    state.notify_user_created(crate::router::CreatedUserEvent {
        user_id: saved.id.clone(),
        email: saved.email.clone(),
        name: saved.name.clone(),
        company_phone_number: None,
        company_name: None,
        attribution: None,
    });
    Ok(saved)
}

/// The way out for somebody who can no longer pass the second step that a confirmation asks for.
/// Only OneUptime Cloud asks for one, so it is OneUptime's own support that they write to.
const NO_CODE_HINT: &str = "No longer have a code? Ask a Project Owner to clear your sign-in settings, or write to support@oneuptime.com.";

/// Whether a confirmation's page asks for the account's second step too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecondStepAsk<'a> {
    /// The account has none, or the browser passed it when it signed in.
    Not,
    /// It asks for a code.
    Code {
        /// What was wrong with the last one, if there was one.
        refusal: Option<&'a str>,
    },
}

/// The page a checked `link` opens (the GET route's), which asks its account to confirm: it names
/// the project `project_name` and its provider, and posts `fields` back.
pub fn confirm_account_page(
    address: LinkAddress<'_>,
    project_name: &str,
    link: &CheckedLink,
    fields: Value,
    second_step: SecondStepAsk<'_>,
) -> Value {
    let (provider, project) = (link.provider.in_words(), quoted(project_name));
    let (message, again) = match link.kind {
        LinkKind::Mailbox => (
            format!("Allow {provider}, a single sign-on provider of the OneUptime project {project}, to sign you in? It can then sign you in to your whole OneUptime account, not only to this project. You only need to do this once for this provider. If you did not just try to sign in through it, close this page."),
            "open this link again",
        ),
        LinkKind::SecondStep => (
            format!("You use two-factor authentication, so from now on we ask for your second step once for each single sign-on provider. Allow {provider}, a single sign-on provider of the OneUptime project {project}, to go on signing you in to your whole OneUptime account? If you did not just try to sign in through it, close this page."),
            "reload this page",
        ),
    };
    let mut page = json!({
        "title": "Confirm single sign-on.",
        "message": message,
        "formAction": confirmation_route(address),
        "fields": fields,
        "buttonText": "Confirm Sign-In",
    });
    if let SecondStepAsk::Code { refusal } = second_step {
        page["codeLabel"] = "Two-Factor Code".into();
        page["codeHint"] = format!("From your authenticator app, or a backup code. To use a security key, sign in to OneUptime in this browser, then {again}.").into();
        page["noCodeHint"] = NO_CODE_HINT.into();
        page["codeRefusal"] = refusal.unwrap_or_default().into();
    }
    page
}

/// The page asking an address with no account to confirm, naming the
/// project `project_name` and its provider.
pub fn confirm_new_account_page(
    address: LinkAddress<'_>,
    project_name: &str,
    provider: &ProviderToConfirm,
    account: &str,
) -> Value {
    let (provider, project) = (provider.in_words(), quoted(project_name));
    json!({
        "title": "Confirm single sign-on.",
        "message": format!("Allow {provider}, a single sign-on provider of the OneUptime project {project}, to set up your OneUptime account and sign you in? If you did not just try to sign in through it, close this page."),
        "formAction": confirmation_route(address),
        "fields": { PROJECT_SSO_NEW_ACCOUNT_PARAMETER: account },
        "buttonText": "Confirm Sign-In",
    })
}

/// The page that a link of `kind` ends on (the POST route's), for a sign-in that starts at `start`.
pub fn outcome_page(outcome: ProjectSsoConfirmationOutcome, kind: LinkKind, start: &str) -> Value {
    use ProjectSsoConfirmationOutcome as Outcome;
    let is_emailed = kind == LinkKind::Mailbox;
    let (title, message) = match outcome {
        Outcome::Confirmed => (
            "Single sign-on confirmed.",
            "This provider can now sign you in to OneUptime. Continue to finish signing in.",
        ),
        Outcome::InvalidLink if is_emailed => (
            "This link is not valid.",
            "It may already have been used, or the email address on the account may have changed. Sign in with single sign-on again and we will email you a new link.",
        ),
        Outcome::InvalidLink => (
            "This page is no longer valid.",
            "This page may already have been used, or something about your account may have changed since. Sign in with single sign-on again.",
        ),
        Outcome::ExpiredLink if is_emailed => (
            "This link has expired.",
            "Sign in with single sign-on again and we will email you a new link.",
        ),
        Outcome::ExpiredLink => (
            "This page has expired.",
            "You did not confirm within 10 minutes. Sign in with single sign-on again.",
        ),
        Outcome::AccountBlocked => (
            "Account blocked.",
            "Your account has been blocked. Please contact your administrator.",
        ),
        Outcome::ProviderUnavailable if is_emailed => (
            "Single sign-on is not available.",
            "This project's single sign-on has been turned off or removed since this email was sent. Please contact your administrator.",
        ),
        Outcome::ProviderUnavailable => (
            "Single sign-on is not available.",
            "This project's single sign-on has been turned off or removed. Please contact your administrator.",
        ),
        Outcome::ProviderChanged if is_emailed => (
            "This provider has changed.",
            "The project's admins have changed the settings of this single sign-on provider since this email was sent. Sign in with single sign-on again and we will email you a new link.",
        ),
        Outcome::ProviderChanged => (
            "This provider has changed.",
            "The project's admins have just changed the settings of this single sign-on provider. Sign in with single sign-on again and we will email you a link to confirm it.",
        ),
        Outcome::NoDefaultTeams => (
            "No teams added.",
            "No teams have been added to this SSO config. Please contact your admin and have default teams added.",
        ),
        Outcome::AddressRefused(refusal) => (DISPOSABLE_EMAIL_SIGN_IN_TITLE, refusal),
    };
    let goes_on = match outcome {
        Outcome::Confirmed => Some("Continue to sign in"),
        Outcome::InvalidLink | Outcome::ExpiredLink | Outcome::ProviderChanged if !is_emailed => {
            Some("Sign in again")
        }
        _ => None,
    };
    let mut page = json!({ "title": title, "message": message });
    if let Some(text) = goes_on {
        page["linkUrl"] = start.into();
        page["linkText"] = text.into();
    }
    page
}
