//! CLEARING THE SIGN-IN SETTINGS PEOPLE SAVED IN ONEUPTIME (Node's `LocalSignInClearing`
//! and `ProjectSignInClearing`, issues #9762, #9820 and #9993).
//!
//! A person's password (with any reset or sign-in link sent), passkeys and security keys,
//! authenticator apps, backup codes and two-factor authentication go, and their sessions not
//! signed in with single sign-on end: for one person at a master admin's say-so, for
//! everyone the server's SSO requirement covers, or by an organization for its own people.
//! Each person something was removed from is emailed what was removed and how they sign in
//! now (#9818), by a job a worker sends (#9991,
//! `ou_workers::executors::sign_in_settings_cleared`): the clear never waits for the mail
//! service, nor fails with it.
//!
//! AN ORGANIZATION'S OWN CLEAR (#9820). An account can belong to several organizations, and
//! one organization never decides about a credential somebody uses for another's projects.
//! So an owner of a project that requires SSO and manages sign-in with it may clear exactly
//! the people ([`find_clearable`]) who joined it, are not master admins nor the owner, have
//! something saved, and whose every project - an invitation not accepted yet included -
//! requires SSO, manages sign-in with it, and is one the owner holds Project Owner in by
//! their own permission rows.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::InteractionProps;
use ou_workers::executors::sign_in_settings_cleared::{
    notify, LocalSignInSettings, SignInSettingsClearedBy, SignInSettingsClearedEmail,
};
use uuid::Uuid;

use crate::state::{CoreDomainState, UserRecord};
use crate::{holds_any_of, DomainError};

/// The permission an organization's clear is an owner's by.
const PROJECT_OWNER: &str = "ProjectOwner";

/// What `user` has saved to sign in with, at `now_ms` (`LocalSignInClearing.readSettings`):
/// each thing the count of people with settings saved counts them for, so a clear never
/// reports less than it counted - a password reset link that still works included.
pub(crate) fn saved_settings_of(user: &UserRecord, now_ms: i64) -> LocalSignInSettings {
    let count = |len: usize| u64::try_from(len).unwrap_or(u64::MAX);
    LocalSignInSettings {
        has_password: user
            .password_hash
            .as_deref()
            .is_some_and(|hash| !hash.is_empty()),
        has_password_reset_link: user.reset_password_token_hash.is_some()
            && user
                .reset_password_expires_at_ms
                .is_some_and(|expires| expires > now_ms),
        is_two_factor_auth_enabled: user.enable_two_factor_auth,
        authenticator_app_count: count(user.totp_authenticators.len()),
        passkey_and_security_key_count: count(user.webauthn_credentials.len()),
        backup_code_count: count(user.backup_code_hashes.len()),
    }
}

/// Forgets every way `user` saved to sign in (`LocalSignInClearing.clearPeople`): the
/// password with any reset or sign-in link sent, every authenticator app, passkey,
/// security key and backup code, two-factor authentication turned off; and the sessions
/// they signed in to without single sign-on end, as the store writes them.
pub(crate) fn clear_saved_settings(user: &mut UserRecord) {
    user.password_hash = None;
    user.password_salt = None;
    user.is_password_generated = false;
    user.has_local_sign_in = false;
    user.reset_password_token_hash = None;
    user.reset_password_expires_at_ms = None;
    user.enable_two_factor_auth = false;
    user.totp_authenticators.clear();
    user.backup_code_hashes.clear();
    user.backup_codes_total_count = 0;
    user.backup_codes_generated_at_ms = None;
    user.webauthn_credentials.clear();
    user.sessions_without_sso = 0;
}

/// The email that tells `user_id` what a clear by `cleared_by` removed, now: none for an
/// id that is no account's.
pub(crate) fn cleared_email(
    state: &CoreDomainState,
    user_id: &str,
    cleared: LocalSignInSettings,
    cleared_by: SignInSettingsClearedBy,
) -> Option<SignInSettingsClearedEmail> {
    Some(SignInSettingsClearedEmail {
        user_id: Uuid::parse_str(user_id.trim()).ok()?,
        cleared_by,
        cleared_at: DateTime::<Utc>::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now),
        cleared,
    })
}

/// Tells each person cleared what was removed and how they sign in now
/// (`SignInSettingsClearedEmail.notify`): one job each, queued for a worker to send, so the
/// clear never waits for the mail service or fails with it. Only those something was
/// removed from; nothing where no PostgreSQL keeps the server's queues.
pub(crate) async fn email_the_cleared(
    state: &CoreDomainState,
    emails: &[SignInSettingsClearedEmail],
) {
    if emails.is_empty() {
        return;
    }
    match state.store.pg_pool() {
        Some(pool) => notify(pool, emails).await,
        None => tracing::warn!(
            people = emails.len(),
            "The emails saying their sign-in settings were cleared were not queued: this server keeps no queue."
        ),
    }
}

/// Whether `text` is a user id as `ObjectID.isValidUUID` reads one: 8, 4, 4, 4 and 12
/// hexadecimal digits, joined by hyphens, either case - nothing around them.
pub(crate) fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Whether `props` may clear their people's saved sign-in settings in `project_id`
/// (`assertSignInClearingOwner`): a Project Owner of it by their own permission rows,
/// never by master-admin standing.
pub(crate) fn is_sign_in_clearing_owner(props: &InteractionProps, project_id: &str) -> bool {
    props.user_id.is_some() && holds_any_of(props, project_id, &[PROJECT_OWNER])
}

/// The members of `project_id` among `asked` - every member when `asked` is `None` - who
/// joined it (an invitation not accepted is nobody's to clear), each once, the owner left
/// out (`readMemberIds`, `readMembersAmong`).
pub(crate) async fn members_of(
    state: &CoreDomainState,
    project_id: &str,
    owner_id: &str,
    asked: Option<&HashSet<String>>,
) -> Result<Vec<String>, DomainError> {
    let owner = owner_id.trim().to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut members = Vec::new();
    for member in state.store.list_team_members_in_project(project_id).await? {
        let Some(user_id) = member.user_id.as_deref().map(str::to_ascii_lowercase) else {
            continue;
        };
        if !member.has_accepted_invitation
            || user_id == owner
            || asked.is_some_and(|asked| !asked.contains(&user_id))
            || !seen.insert(user_id.clone())
        {
            continue;
        }
        members.push(user_id);
    }
    Ok(members)
}

/// Of `candidates`, the people `owner_id` may clear (`ProjectSignInClearing.findClearable`),
/// each with what they have saved: not the owner, not a master admin, not a deleted account,
/// with something saved, and every project of theirs - an invitation not accepted yet
/// included - one that requires SSO, manages sign-in with it, and that the owner owns. A
/// project that is gone manages nobody's sign-in, so a membership left in one keeps their
/// settings theirs.
pub(crate) async fn find_clearable(
    state: &CoreDomainState,
    props: &InteractionProps,
    owner_id: &str,
    candidates: &[String],
) -> Result<Vec<(UserRecord, LocalSignInSettings)>, DomainError> {
    let owner = owner_id.trim().to_ascii_lowercase();
    let now_ms = state.now_ms();
    // Each project's answer, read once for every candidate.
    let mut counts: HashMap<String, bool> = HashMap::new();
    let mut clearable = Vec::new();
    for candidate in candidates {
        let candidate = candidate.trim().to_ascii_lowercase();
        if candidate == owner {
            continue;
        }
        let Some(user) = state.store.get_user(&candidate).await? else {
            continue;
        };
        let settings = saved_settings_of(&user, now_ms);
        if user.is_master_admin || !settings.has_any() {
            continue;
        }
        let projects: HashSet<String> = state
            .store
            .list_team_members_for_user(&candidate)
            .await?
            .into_iter()
            .map(|membership| membership.project_id.to_ascii_lowercase())
            .collect();
        if projects.is_empty() {
            continue;
        }
        let mut is_every_project_the_owners = true;
        for project_id in &projects {
            let counts_for_owner = match counts.get(project_id) {
                Some(counts) => *counts,
                None => {
                    let answer = manages_sign_in(state, project_id).await?
                        && is_owned_by(state, props, &owner, project_id).await?;
                    counts.insert(project_id.clone(), answer);
                    answer
                }
            };
            if !counts_for_owner {
                is_every_project_the_owners = false;
                break;
            }
        }
        if is_every_project_the_owners {
            clearable.push((user, settings));
        }
    }
    Ok(clearable)
}

/// Whether `project_id` is there, requires SSO, and manages its people's sign-in with it.
pub(crate) async fn manages_sign_in(
    state: &CoreDomainState,
    project_id: &str,
) -> Result<bool, DomainError> {
    Ok(state
        .store
        .get_project(project_id)
        .await?
        .is_some_and(|project| {
            !project.is_deleted && project.require_sso_for_login && project.manage_sign_in_with_sso
        }))
}

/// Whether `owner_id` holds Project Owner in `project_id` by their own permission rows, as
/// every permission check reads them (`readOwnedProjects`): the project asked about by the
/// request's own, any other by what their teams there grant them. Never by master-admin
/// standing; nobody's where the server keeps no database to read it from.
async fn is_owned_by(
    state: &CoreDomainState,
    props: &InteractionProps,
    owner_id: &str,
    project_id: &str,
) -> Result<bool, DomainError> {
    if props.normalized_tenant_id().as_deref() == Some(project_id) {
        return Ok(holds_any_of(props, project_id, &[PROJECT_OWNER]));
    }
    let Some(pool) = state.store.pg_pool() else {
        return Ok(false);
    };
    let owner = props_of_person_in_project(pool, owner_id, project_id).await?;
    Ok(holds_any_of(&owner, project_id, &[PROJECT_OWNER]))
}
