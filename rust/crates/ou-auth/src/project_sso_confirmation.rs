//! Confirming from the mailbox that a project's single sign-on may sign an
//! account in, on OneUptime's cloud (Node's `ProjectSsoSignInConfirmation`,
//! in `Identity/Utils` and `Identity/API`).
//!
//! The link goes only to the address the provider asserted, never into the
//! sign-in's answer. An account's link carries a UUID token, stored with the
//! account and the address for 24 hours and one use, and a signature over it
//! under the token signing key. An address with no account gets a signed claim
//! (`account`) instead, which works for 24 hours.
//!
//! Node renders `SsoSignInConfirmation.ejs` with each page's variables; this
//! port answers the same variables as JSON, as its other routes answer.

use crate::account_links::{has_expired, is_hyphenated_uuid, js_trim};
use crate::account_mail::{ExtendedAccountMail, ExtendedAccountMailKind, PRODUCT_NAME};
use crate::crypto_tokens::{DecodeOptions, JsonWebToken, PasswordHash, TokenSigningKey};
use crate::oidc::is_valid_email;
use crate::request_origin::{EmailReader, RequestOrigin, RequestOriginEmailVars};
use crate::router::{
    confirm_proved_address, opening_refusal, refresh_all_permissions, IdentityAppState,
};
use crate::saml::{
    cut_to_account_name, filter_project_teams, SsoTeamMembershipOutcome,
    PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS,
};
use crate::store::{EmailVerificationTokenRecord, IdentityStore, UserRecord};
use crate::AuthError;
use chrono::{Duration, Utc};
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_IN_TITLE;
use serde_json::{json, Map, Value};
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// What an account link's signature is made for (`SIGNATURE_PURPOSE`).
pub const PROJECT_SSO_CONFIRMATION_SIGNATURE_PURPOSE: &str = "project-sso-sign-in-confirmation";

/// The `purpose` of the claim a new account's link carries
/// (`PROJECT_SSO_NEW_ACCOUNT_PURPOSE`).
pub const PROJECT_SSO_NEW_ACCOUNT_PURPOSE: &str = "project-sso-new-account-confirmation";

/// The parameter that carries it (`PROJECT_SSO_NEW_ACCOUNT_PARAMETER`).
pub const PROJECT_SSO_NEW_ACCOUNT_PARAMETER: &str = "account";

/// At most one confirmation email per account (or address) and project in this
/// time (`PROJECT_SSO_CONFIRMATION_EMAIL_THROTTLE_MS`).
pub const PROJECT_SSO_CONFIRMATION_EMAIL_THROTTLE_SECONDS: u64 = 5 * 60;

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
    /// A link past its 24 hours.
    ExpiredLink,
    /// The account is blocked.
    AccountBlocked,
    /// The provider was turned off or removed since the email went.
    ProviderUnavailable,
    /// The provider has no teams of its project to add someone new to.
    NoDefaultTeams,
    /// The project's plan has no room for another person.
    NoRoom,
    /// Nobody opens an account at the address, for the reason given.
    AddressRefused(&'static str),
}

/// `kind` as Node's `isProjectSsoKind` reads it.
pub fn is_project_sso_kind(kind: &str) -> bool {
    kind == "saml" || kind == "oidc"
}

/// The signature an account's link carries for its token (`getSignature`):
/// hex HMAC-SHA256, under the token signing key, of
/// `purpose:token:kind:projectId:providerId`.
pub fn confirmation_signature(
    key: &TokenSigningKey,
    token: &str,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> String {
    let signed = [
        PROJECT_SSO_CONFIRMATION_SIGNATURE_PURPOSE,
        token,
        kind,
        project_id,
        provider_id,
    ]
    .join(":");
    hex::encode(ou_crypto::derive_purpose_key(key.active_key(), &signed))
}

/// Whether `signature` is the one for these parts, compared in constant time
/// (`isSignatureValid`).
pub fn is_confirmation_signature_valid(
    key: &TokenSigningKey,
    token: &str,
    signature: &str,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> bool {
    let expected = confirmation_signature(key, token, kind, project_id, provider_id);
    bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
}

/// The confirmation page's address (`getConfirmationRoute`).
pub fn confirmation_route(kind: &str, project_id: &str, provider_id: &str) -> String {
    format!("/identity/sso-sign-in-confirmation/{kind}/{project_id}/{provider_id}")
}

/// Where signing in through the provider starts (`getSignInStartRoute`).
fn sign_in_start_route(kind: &str, project_id: &str, provider_id: &str) -> String {
    let start = if kind == "saml" { "sso" } else { "oidc" };
    format!("/identity/{start}/{project_id}/{provider_id}")
}

/// Takes the one confirmation email `throttle_key` may have now
/// (`takeEmailSlot`).
async fn take_email_slot(state: &IdentityAppState, throttle_key: &str) -> Result<bool, AuthError> {
    let key = format!("project-sso-confirmation-email:{throttle_key}");
    let lifetime = std::time::Duration::from_secs(PROJECT_SSO_CONFIRMATION_EMAIL_THROTTLE_SECONDS);
    state.challenges.set_nx(&key, String::new(), lifetime).await
}

/// Sends `to` the `link` that lets a project's single sign-on sign it in. The email says which
/// project asks, and when and from where `origin` signed in: whoever administers a project can
/// name any address there, so its reader may never have tried to sign in at all.
async fn send_link(
    state: &IdentityAppState,
    mail_kind: ExtendedAccountMailKind,
    to: &str,
    link: String,
    project_id: &str,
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
    kind: &str,
    project_id: &str,
    provider_id: &str,
    origin: &RequestOrigin,
) {
    let sent = send_confirmation(state, user, kind, project_id, provider_id, origin).await;
    if let Err(err) = sent {
        tracing::error!(error = %err, user_id = %user.id, project_id, "A project SSO confirmation email was not sent.");
    }
}

async fn send_confirmation(
    state: &IdentityAppState,
    user: &UserRecord,
    kind: &str,
    project_id: &str,
    provider_id: &str,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    if !take_email_slot(state, &format!("{}:{project_id}", user.id)).await? {
        return Ok(());
    }
    let token = Uuid::new_v4().to_string();
    let lifetime = Duration::seconds(PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS);
    let record = EmailVerificationTokenRecord {
        token: token.clone(),
        user_id: user.id.clone(),
        email: user.email.clone(),
        expires_at: Utc::now() + lifetime,
        created_at: Utc::now(),
    };
    state.store.save_email_verification_token(record).await?;
    let key = &state.config.token_signing_key;
    let signature = confirmation_signature(key, &token, kind, project_id, provider_id);
    let route = confirmation_route(kind, project_id, provider_id);
    let server = state.config.server_address();
    let link = format!("{server}{route}?token={token}&signature={signature}");
    let mail_kind = ExtendedAccountMailKind::ConfirmProjectSsoSignIn;
    let origin = RequestOriginEmailVars::written_for(user.email_reader(), Some(origin), Utc::now());
    send_link(state, mail_kind, &user.email, link, project_id, origin).await
}

/// Emails an address with no account a link to confirm that the project's
/// provider may set one up and sign it in (`requestConfirmationForNewAccount`),
/// as `origin` just asked. Never fails: a failure is logged, as Node's is.
pub async fn request_confirmation_for_new_account(
    state: &IdentityAppState,
    email: &str,
    name: Option<&str>,
    kind: &str,
    project_id: &str,
    provider_id: &str,
    origin: &RequestOrigin,
) {
    let send = send_new_account_confirmation;
    let sent = send(state, email, name, kind, project_id, provider_id, origin);
    if let Err(err) = sent.await {
        tracing::error!(error = %err, project_id, "A project SSO confirmation email was not sent.");
    }
}

async fn send_new_account_confirmation(
    state: &IdentityAppState,
    email: &str,
    name: Option<&str>,
    kind: &str,
    project_id: &str,
    provider_id: &str,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let throttle_key = format!("new:{}:{project_id}", email.to_lowercase());
    if !take_email_slot(state, &throttle_key).await? {
        return Ok(());
    }
    let mut claims = Map::new();
    claims.insert("purpose".into(), PROJECT_SSO_NEW_ACCOUNT_PURPOSE.into());
    claims.insert("email".into(), email.into());
    claims.insert("name".into(), name.unwrap_or_default().into());
    claims.insert("kind".into(), kind.into());
    claims.insert("projectId".into(), project_id.into());
    claims.insert("providerId".into(), provider_id.into());
    let key = &state.config.token_signing_key;
    let lifetime = PROJECT_SSO_CONFIRMATION_EXPIRY_SECONDS;
    let account = JsonWebToken::sign_json_payload(key, claims, lifetime, None)?;
    let route = confirmation_route(kind, project_id, provider_id);
    let server = state.config.server_address();
    let link = format!("{server}{route}?{PROJECT_SSO_NEW_ACCOUNT_PARAMETER}={account}");
    let mail_kind = ExtendedAccountMailKind::ConfirmProjectSsoNewAccount;
    // Nobody has an account here: the time is written in UTC.
    let origin =
        RequestOriginEmailVars::written_for(EmailReader::default(), Some(origin), Utc::now());
    send_link(state, mail_kind, email, link, project_id, origin).await
}

/// What a new account's link claims (`readNewAccountToken`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSsoNewAccount {
    /// The address the provider asserted.
    pub email: String,
    /// The name it asserted, if any.
    pub name: Option<String>,
    /// Whether the link is past its 24 hours.
    pub is_expired: bool,
}

/// Reads a new account's link for this kind, project and provider: `None`
/// when it is not one this server signed for them (`readNewAccountToken`).
pub fn read_new_account_token(
    key: &TokenSigningKey,
    account: &str,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> Option<ProjectSsoNewAccount> {
    if account.is_empty()
        || !is_project_sso_kind(kind)
        || !is_hyphenated_uuid(project_id)
        || !is_hyphenated_uuid(provider_id)
    {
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
        is_expired,
    })
}

/// The teams of an enabled provider of this kind and project, or `None` when
/// there is no such provider any more (`findProvider`).
async fn find_provider_teams(
    store: &dyn IdentityStore,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> Result<Option<Vec<String>>, AuthError> {
    let configured = if kind == "saml" {
        let provider = store.find_saml_provider(provider_id).await?;
        provider
            .filter(|p| p.is_enabled && p.owner_id.as_deref() == Some(project_id))
            .map(|p| p.default_team_ids)
    } else {
        let provider = store.find_oidc_provider(provider_id).await?;
        provider
            .filter(|p| p.is_enabled && p.owner_id.as_deref() == Some(project_id))
            .map(|p| p.default_team_ids)
    };
    let Some(configured) = configured else {
        return Ok(None);
    };
    let valid = store.valid_project_teams(project_id).await?;
    Ok(Some(filter_project_teams(&configured, &valid)))
}

/// An account's link that passed every check of `confirm` and is not spent
/// yet: what a confirmation holds between checking the link and spending it.
pub struct CheckedLink {
    token: String,
    user: UserRecord,
    project_id: String,
    teams: Vec<String>,
    is_already_member: bool,
}

impl std::fmt::Debug for CheckedLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedLink")
            .field("user_id", &self.user.id)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

/// Confirms an account's link (`confirm`): checks it in Node's order, then
/// spends it before the account joins.
pub async fn confirm(
    state: &IdentityAppState,
    token: &str,
    signature: &str,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> Result<ProjectSsoConfirmationOutcome, AuthError> {
    match check_link(state, token, signature, kind, project_id, provider_id).await? {
        Ok(link) => spend_and_join(state, link).await,
        Err(refused) => Ok(refused),
    }
}

/// Checks an account's link as `confirm` does, without spending it: the
/// page it ends on when it goes no further.
pub async fn check_link(
    state: &IdentityAppState,
    token: &str,
    signature: &str,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> Result<Result<CheckedLink, ProjectSsoConfirmationOutcome>, AuthError> {
    use ProjectSsoConfirmationOutcome as Outcome;
    let key = &state.config.token_signing_key;
    if !is_project_sso_kind(kind)
        || !is_hyphenated_uuid(token)
        || !is_hyphenated_uuid(project_id)
        || !is_hyphenated_uuid(provider_id)
        || !is_confirmation_signature_valid(key, token, signature, kind, project_id, provider_id)
    {
        return Ok(Err(Outcome::InvalidLink));
    }
    let store = state.store.as_ref();
    let Some(saved) = store.find_email_verification_token(token).await? else {
        return Ok(Err(Outcome::InvalidLink));
    };
    if has_expired(saved.expires_at, Utc::now()) {
        return Ok(Err(Outcome::ExpiredLink));
    }
    let user = store.find_user_by_id(&saved.user_id).await?;
    // The account must still have the address the link went to, and a
    // OneUptime administrator never signs in through a project's provider.
    let Some(user) = user.filter(|u| u.email == saved.email && !u.is_master_admin) else {
        return Ok(Err(Outcome::InvalidLink));
    };
    if user.is_blocked {
        return Ok(Err(Outcome::AccountBlocked));
    }
    let Some(teams) = find_provider_teams(store, kind, project_id, provider_id).await? else {
        return Ok(Err(Outcome::ProviderUnavailable));
    };
    let is_already_member = store
        .has_any_project_membership(project_id, &user.id)
        .await?;
    if !is_already_member && teams.is_empty() {
        return Ok(Err(Outcome::NoDefaultTeams));
    }
    let settings = store.get_global_settings().await?;
    let refusal = opening_refusal(state, &settings, &user.email, Some(&user));
    if let Some(refusal) = refusal.await? {
        return Ok(Err(Outcome::AddressRefused(refusal)));
    }
    Ok(Ok(CheckedLink {
        token: token.to_string(),
        user,
        project_id: project_id.to_string(),
        teams,
        is_already_member,
    }))
}

/// Spends a checked link, then lets its account join. A link another request
/// spent first, since it was checked, is one already used (`deleteOneBy`
/// answering other than 1).
pub async fn spend_and_join(
    state: &IdentityAppState,
    link: CheckedLink,
) -> Result<ProjectSsoConfirmationOutcome, AuthError> {
    let store = state.store.as_ref();
    if !store.delete_email_verification_token(&link.token).await? {
        return Ok(ProjectSsoConfirmationOutcome::InvalidLink);
    }
    let CheckedLink {
        user,
        project_id,
        teams,
        is_already_member,
        ..
    } = link;
    join_and_record_consent(state, &user, &project_id, &teams, is_already_member).await
}

/// Confirms a new account's link (`confirmNewAccount`): it is not stored, so
/// it is not spent, and works until it expires, as Node's does.
pub async fn confirm_new_account(
    state: &IdentityAppState,
    account: &str,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> Result<ProjectSsoConfirmationOutcome, AuthError> {
    use ProjectSsoConfirmationOutcome as Outcome;
    let key = &state.config.token_signing_key;
    let Some(claims) = read_new_account_token(key, account, kind, project_id, provider_id) else {
        return Ok(Outcome::InvalidLink);
    };
    if claims.is_expired {
        return Ok(Outcome::ExpiredLink);
    }
    let store = state.store.as_ref();
    let Some(teams) = find_provider_teams(store, kind, project_id, provider_id).await? else {
        return Ok(Outcome::ProviderUnavailable);
    };
    let existing = store.find_user_by_email(&claims.email).await?;
    if existing.as_ref().is_some_and(|u| u.is_master_admin) {
        return Ok(Outcome::InvalidLink);
    }
    if existing.as_ref().is_some_and(|u| u.is_blocked) {
        return Ok(Outcome::AccountBlocked);
    }
    let is_already_member = match existing.as_ref() {
        Some(u) => store.has_any_project_membership(project_id, &u.id).await?,
        None => false,
    };
    if !is_already_member && teams.is_empty() {
        return Ok(Outcome::NoDefaultTeams);
    }
    let settings = store.get_global_settings().await?;
    let refusal = opening_refusal(state, &settings, &claims.email, existing.as_ref());
    if let Some(refusal) = refusal.await? {
        return Ok(Outcome::AddressRefused(refusal));
    }
    let user = match existing {
        Some(u) => u,
        None => create_account(state, &claims).await?,
    };
    join_and_record_consent(state, &user, project_id, &teams, is_already_member).await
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

/// What adding someone to a provider's teams comes to, when it does not add
/// them (`SsoTeamMembershipOutcome`, as `joinAndRecordConsent` reads it).
fn refusal_of(added: SsoTeamMembershipOutcome) -> Option<ProjectSsoConfirmationOutcome> {
    match added {
        SsoTeamMembershipOutcome::Added => None,
        SsoTeamMembershipOutcome::NoRoom => Some(ProjectSsoConfirmationOutcome::NoRoom),
        SsoTeamMembershipOutcome::NoTeams => Some(ProjectSsoConfirmationOutcome::NoDefaultTeams),
    }
}

/// Lets the account into the project, verifies its address - the link proved
/// it - records that the project's provider may sign it in, and builds its
/// permissions again for every server (`joinAndRecordConsent`).
async fn join_and_record_consent(
    state: &IdentityAppState,
    user: &UserRecord,
    project_id: &str,
    teams: &[String],
    is_already_member: bool,
) -> Result<ProjectSsoConfirmationOutcome, AuthError> {
    let store = state.store.as_ref();
    let mut proved = user.clone();
    let _under_way = confirm_proved_address(state, &mut proved).await?;
    let accepted_invitations = store
        .accept_pending_project_invitations(project_id, &user.id)
        .await?;
    if !is_already_member && accepted_invitations == 0 {
        let added = store
            .add_user_to_project_teams(project_id, &user.id, teams)
            .await?;
        if let Some(refusal) = refusal_of(added) {
            return Ok(refusal);
        }
    }
    store
        .grant_project_sso_consent(project_id, &user.id)
        .await?;
    refresh_all_permissions(state, user).await?;
    tracing::info!(user_id = %user.id, project_id, "Project SSO sign-in confirmed from the mailbox.");
    Ok(ProjectSsoConfirmationOutcome::Confirmed)
}

/// The page a link that is not valid shows (`INVALID_LINK_PAGE`).
pub fn invalid_link_page() -> Value {
    json!({
        "title": "This link is not valid.",
        "message": "It may already have been used, or the email address on the account may have changed. Sign in with single sign-on again and we will email you a new link.",
    })
}

/// The page an expired link shows (`EXPIRED_LINK_PAGE`).
pub fn expired_link_page() -> Value {
    json!({
        "title": "This link has expired.",
        "message": "Sign in with single sign-on again and we will email you a new link.",
    })
}

/// The page asking an account to confirm (the GET route's), naming the
/// project `project_name`.
pub fn confirm_account_page(
    (kind, project_id, provider_id): (&str, &str, &str),
    project_name: &str,
    token: &str,
    signature: &str,
) -> Value {
    json!({
        "title": "Confirm single sign-on.",
        "message": format!("Allow the single sign-on of the OneUptime project \"{project_name}\" to sign you in to your OneUptime account? You only need to do this once for this project. If you did not just try to sign in through it, close this page."),
        "formAction": confirmation_route(kind, project_id, provider_id),
        "token": token,
        "signature": signature,
        "buttonText": "Confirm Sign-In",
    })
}

/// The page asking an address with no account to confirm, naming the
/// project `project_name`.
pub fn confirm_new_account_page(
    (kind, project_id, provider_id): (&str, &str, &str),
    project_name: &str,
    account: &str,
) -> Value {
    json!({
        "title": "Confirm single sign-on.",
        "message": format!("Allow the single sign-on of the OneUptime project \"{project_name}\" to set up your OneUptime account and sign you in? If you did not just try to sign in through it, close this page."),
        "formAction": confirmation_route(kind, project_id, provider_id),
        PROJECT_SSO_NEW_ACCOUNT_PARAMETER: account,
        "buttonText": "Confirm Sign-In",
    })
}

/// The page a confirmation ends on (the POST route's).
pub fn outcome_page(
    outcome: ProjectSsoConfirmationOutcome,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> Value {
    match outcome {
        ProjectSsoConfirmationOutcome::Confirmed => json!({
            "title": "Single sign-on confirmed.",
            "message": "This project's single sign-on can now sign you in to OneUptime. Continue to finish signing in.",
            "linkUrl": sign_in_start_route(kind, project_id, provider_id),
            "linkText": "Continue to sign in",
        }),
        ProjectSsoConfirmationOutcome::InvalidLink => invalid_link_page(),
        ProjectSsoConfirmationOutcome::ExpiredLink => expired_link_page(),
        ProjectSsoConfirmationOutcome::AccountBlocked => json!({
            "title": "Account blocked.",
            "message": "Your account has been blocked. Please contact your administrator.",
        }),
        ProjectSsoConfirmationOutcome::ProviderUnavailable => json!({
            "title": "Single sign-on is not available.",
            "message": "This project's single sign-on has been turned off or removed since this email was sent. Please contact your administrator.",
        }),
        ProjectSsoConfirmationOutcome::NoDefaultTeams => json!({
            "title": "No teams added.",
            "message": "No teams have been added to this SSO config. Please contact your admin and have default teams added.",
        }),
        ProjectSsoConfirmationOutcome::NoRoom => json!({
            "title": "No room in this project.",
            "message": "This project's plan has no room for another person, so you were not added to it. Ask an admin of the project to free a seat or change its plan, then sign in again.",
        }),
        ProjectSsoConfirmationOutcome::AddressRefused(refusal) => json!({
            "title": DISPOSABLE_EMAIL_SIGN_IN_TITLE,
            "message": refusal,
        }),
    }
}
