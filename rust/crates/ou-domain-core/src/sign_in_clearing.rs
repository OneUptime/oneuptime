//! CLEARING THE SIGN-IN SETTINGS PEOPLE SAVED IN ONEUPTIME (Node's `LocalSignInClearing`
//! and `ProjectSignInClearing`, issues #9762, #9820 and #9993).
//!
//! A person's password (with any reset or sign-in link sent), passkeys and security keys,
//! authenticator apps, backup codes and two-factor authentication go, and their sessions not
//! signed in with single sign-on end: for one person at a master admin's say-so, for
//! everyone the server's SSO requirement covers, or by an organization for its own people.
//! Each person something was removed from is recorded in the audit log of every project they
//! are a member of, as an Update of them by whoever cleared it, and is emailed what was
//! removed and how they sign in now (#9818), by a job that is queued in the write that clears
//! them and that a worker sends (#9991, `ou_workers::executors::sign_in_settings_cleared`): the
//! clear never waits for the mail service, nor fails with it.
//!
//! TWO CLEARS OF ONE PERSON AT THE SAME MOMENT (#10776). Every clear reads what a person has,
//! then clears it. Two at once - a master admin's and an owner's, or the same dialog sent
//! twice - could both read the settings before either cleared them, and both record the whole
//! removal: two audit entries in each of the person's projects, one of them untrue. So a clear
//! holds a lock on each person, by their id, from before it reads what they have until it has
//! cleared it ([`while_holding_people`]). The second waits, reads what the first left -
//! nothing - and records nothing, emails nothing and counts nobody.
//!
//! - A batch takes its people's locks one after another, in the order of their ids, and gives
//!   them all back before the next batch: two clears that meet never each wait for the other.
//! - A lock is kept while its clear runs and runs out [`CLEAR_LOCK_TIMEOUT`] after one that
//!   stopped half way.
//! - A clear waits for a person [`CLEAR_LOCK_WAIT`] at most, and is then refused: nothing more
//!   of it is cleared, and it can be sent again.
//! - When Valkey cannot be reached, a clear goes on unlocked: it is never refused for a lock it
//!   could not take.
//!
//! AN ORGANIZATION'S OWN CLEAR (#9820). An account can belong to several organizations, and
//! one organization never decides about a credential somebody uses for another's projects.
//! So an owner of a project that requires SSO and manages sign-in with it may clear exactly
//! the people ([`find_clearable`]) who joined it, are not master admins nor the owner, have
//! something saved, and whose every project - an invitation not accepted yet included -
//! requires SSO, manages sign-in with it, and is one the owner holds Project Owner in by
//! their own permission rows.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{InteractionProps, SignInSettingsClearedAudit};
use ou_workers::executors::sign_in_settings_cleared::{
    LocalSignInSettings, SignInSettingsClearedBy, SignInSettingsClearedEmail,
};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::state::{CoreDomainState, UserRecord};
use crate::users::{
    clear_two_factor_wrong_codes, CLEAR_MASTER_ADMIN_CONFIRMATION_REQUIRED_MESSAGE,
};
use crate::{holds_any_of, DomainError};

/// How many people one batch of a bulk clear clears (`CLEAR_BATCH_SIZE`).
const CLEAR_BATCH_SIZE: usize = 500;

/// Where the lock a clear holds on a person lives in Valkey (`CLEAR_LOCK_NAMESPACE`).
pub(crate) const CLEAR_LOCK_NAMESPACE: &str = "LocalSignInClearing.person";

/// How long a person's lock lasts, kept while its clear runs (`CLEAR_LOCK_TIMEOUT_IN_MS`).
const CLEAR_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a clear waits for a person another clear holds (`CLEAR_LOCK_WAIT_IN_MS`): longer
/// than a batch takes, and than a lock a stopped clear left lasts.
const CLEAR_LOCK_WAIT: Duration = Duration::from_secs(60);

/// How often a waiting clear asks for the lock again (`CLEAR_LOCK_RETRY_INTERVAL_IN_MS`).
const CLEAR_LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// Why a clear that waited too long for a person was refused
/// (`CLEAR_SIGN_IN_SETTINGS_BUSY_MESSAGE`).
pub(crate) const CLEAR_SIGN_IN_SETTINGS_BUSY_MESSAGE: &str =
    "These sign-in settings are already being cleared. Try again in a moment.";

/// What an audit entry holds in place of a secret that was there (`AUDIT_LOG_REDACTED_VALUE`).
const REDACTED: &str = "[REDACTED]";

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

/// Whether `user` has anything of their own to sign in with at `now_ms`: what the count
/// of people with settings saved counts them for (`COVERED_PEOPLE_WITH_SETTINGS_SQL`).
pub(crate) fn has_anything_saved(user: &UserRecord, now_ms: i64) -> bool {
    user.has_local_sign_in
        || user.password_hash.is_some()
        || (user.reset_password_token_hash.is_some()
            && user
                .reset_password_expires_at_ms
                .is_some_and(|expires| expires > now_ms))
        || user.enable_two_factor_auth
        || !user.totp_authenticators.is_empty()
        || !user.backup_code_hashes.is_empty()
        || !user.webauthn_credentials.is_empty()
}

/// Who is clearing: the person, and how the email names them.
#[derive(Debug, Clone)]
pub(crate) struct Clearer {
    /// The master admin, or the owner.
    pub(crate) user_id: String,
    /// By role, with the project of an owner's clear.
    pub(crate) by: SignInSettingsClearedBy,
}

/// One person a clear cleared, and what it removed, read under their lock (`ClearedPerson`).
#[derive(Debug, Clone)]
pub(crate) struct ClearedPerson {
    user_id: String,
    /// What they had, all of which is gone.
    pub(crate) cleared: LocalSignInSettings,
    /// Their sessions not signed in with single sign-on, which ended.
    pub(crate) sessions_ended: u32,
}

/// Clears one person's saved sign-in settings for a master admin (`clearForPerson`), another
/// master admin's only when `is_master_admin_confirmed` says they asked for exactly that. What
/// they have is read under their lock, so a clear of them that came first has cleared it by
/// now: this one then records and emails nothing, and still ends their sessions not signed in
/// with single sign-on.
pub(crate) async fn clear_person(
    state: &CoreDomainState,
    user_id: &str,
    is_master_admin_confirmed: bool,
    clearer: &Clearer,
) -> Result<ClearedPerson, DomainError> {
    let person = [user_id.trim().to_ascii_lowercase()];
    let cleared = while_holding_people(state, &person, async {
        let user = state
            .store
            .get_user(&person[0])
            .await?
            .ok_or_else(|| DomainError::NotFound("User not found.".to_string()))?;
        if user.is_master_admin && !is_master_admin_confirmed {
            return Err(DomainError::BadData(
                CLEAR_MASTER_ADMIN_CONFIRMATION_REQUIRED_MESSAGE.to_string(),
            ));
        }
        forget_saved_settings(state, &user, is_master_admin_confirmed, clearer)
            .await?
            .ok_or_else(|| {
                DomainError::BadData(
                    "This person's account changed while it was being cleared. Try again."
                        .to_string(),
                )
            })
    })
    .await?;
    record(state, clearer, std::slice::from_ref(&cleared)).await;
    Ok(cleared)
}

/// Clears these people's saved sign-in settings, a batch at a time (`readAndClear`): what each
/// has, read under their lock, and then cleared - only those who have anything left, and never
/// a master admin, so somebody made one since they were chosen keeps everything. Each is
/// recorded once their batch is done, also when a later person of it fails. How many it
/// cleared.
pub(crate) async fn clear_people(
    state: &CoreDomainState,
    user_ids: &[String],
    clearer: &Clearer,
) -> Result<usize, DomainError> {
    let mut people_cleared = 0;
    for batch in user_ids.chunks(CLEAR_BATCH_SIZE) {
        let mut cleared = Vec::new();
        let done = while_holding_people(state, batch, async {
            for user_id in batch {
                let Some(user) = state.store.get_user(user_id).await? else {
                    continue;
                };
                if !user.is_master_admin && has_anything_saved(&user, state.now_ms()) {
                    cleared.extend(forget_saved_settings(state, &user, false, clearer).await?);
                }
            }
            Ok(())
        })
        .await;
        people_cleared += cleared.len();
        record(state, clearer, &cleared).await;
        done?;
    }
    Ok(people_cleared)
}

/// Forgets everything `user` saved (`LocalSignInClearing.clearPeople`) and ends their sessions not
/// signed in with single sign-on, together with the email that tells them, and clears their wrong
/// second-step codes. `None`, with nothing cleared, when the account is gone, or a master admin's
/// by now and theirs are not included. On an error nothing of theirs is cleared either, so the
/// next clear finds them.
async fn forget_saved_settings(
    state: &CoreDomainState,
    user: &UserRecord,
    is_master_admin_included: bool,
    clearer: &Clearer,
) -> Result<Option<ClearedPerson>, DomainError> {
    let user_id = user.id.to_ascii_lowercase();
    let cleared = saved_settings_of(user, state.now_ms());
    let email = email_about(state, &user_id, cleared, clearer);
    let store = &state.store;
    let Some(sessions_ended) = store
        .clear_saved_settings_and_tell(&user_id, is_master_admin_included, email.as_ref())
        .await?
    else {
        return Ok(None);
    };
    clear_two_factor_wrong_codes(state, &user_id).await;
    Ok(Some(ClearedPerson {
        user_id,
        cleared,
        sessions_ended,
    }))
}

/// Runs `work` - a read of what these people have, and its clear - while this clear holds each
/// of their locks, and gives them back however it ends (`whileHoldingPeople`). Refused, with
/// nothing run, when another clear holds one of them for longer than [`CLEAR_LOCK_WAIT`].
async fn while_holding_people<T>(
    state: &CoreDomainState,
    user_ids: &[String],
    work: impl Future<Output = Result<T, DomainError>>,
) -> Result<T, DomainError> {
    let semaphore = Semaphore::from_backend(state.cache.as_deref().and_then(|c| c.as_valkey()));
    let mut locks: Vec<HeldLock> = Vec::new();
    // Each person once, in the order of their ids: every clear takes them in that order.
    let people: BTreeSet<String> = user_ids.iter().map(|id| id.to_ascii_lowercase()).collect();
    for person in &people {
        let taken = semaphore
            .lock(LockRequest {
                lock_timeout: Some(CLEAR_LOCK_TIMEOUT),
                acquire_timeout: Some(CLEAR_LOCK_WAIT),
                retry_interval: Some(CLEAR_LOCK_RETRY_INTERVAL),
                ..LockRequest::new(CLEAR_LOCK_NAMESPACE, person)
            })
            .await;
        match taken {
            Ok(lock) => locks.push(lock),
            Err(error) if error.is_timeout() => {
                release(&semaphore, &locks).await;
                return Err(DomainError::BadData(
                    CLEAR_SIGN_IN_SETTINGS_BUSY_MESSAGE.to_string(),
                ));
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Clearing sign-in settings: could not lock user {person}; clearing {} of {} people unlocked.",
                    people.len() - locks.len(),
                    people.len()
                );
                break;
            }
        }
    }
    let done = work.await;
    release(&semaphore, &locks).await;
    done
}

/// Gives these locks back. One not given back runs out.
async fn release(semaphore: &Semaphore, locks: &[HeldLock]) {
    for lock in locks {
        if let Err(error) = semaphore.release(lock).await {
            tracing::warn!(%error, "Clearing sign-in settings: could not give a lock back.");
        }
    }
}

/// The job that emails the person what was `cleared` and how they sign in now
/// (`SignInSettingsClearedEmail`): none when nothing was.
fn email_about(
    state: &CoreDomainState,
    user_id: &str,
    cleared: LocalSignInSettings,
    clearer: &Clearer,
) -> Option<JobWithRecord> {
    let email = SignInSettingsClearedEmail {
        user_id: Uuid::parse_str(user_id).ok()?,
        cleared_by: clearer.by,
        cleared_at: DateTime::<Utc>::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now),
        cleared,
    };
    email.job()
}

/// Records each person something was removed from in the audit log of their projects
/// (`recordSignInSettingsCleared`).
async fn record(state: &CoreDomainState, clearer: &Clearer, people: &[ClearedPerson]) {
    let Ok(cleared_by_user_id) = Uuid::parse_str(clearer.user_id.trim()) else {
        return;
    };
    let events: Vec<SignInSettingsClearedAudit> = people
        .iter()
        .filter(|person| person.cleared.has_any())
        .filter_map(|person| {
            Some(SignInSettingsClearedAudit {
                user_id: Uuid::parse_str(&person.user_id).ok()?,
                cleared_by_user_id: Some(cleared_by_user_id),
                changes: audit_changes_of(&person.cleared),
            })
        })
        .collect();
    if !events.is_empty() {
        state.store.record_sign_in_settings_cleared(&events).await;
    }
}

/// Records that `user`, a master admin, was let back in from the server itself
/// (`oneuptime recover-admin`), in the audit log of their projects: the second steps they had,
/// which are gone, and the password link made for them.
pub(crate) async fn record_let_back_in(state: &CoreDomainState, user: &UserRecord) {
    let Ok(user_id) = Uuid::parse_str(user.id.trim()) else {
        return;
    };
    let removed = LocalSignInSettings {
        has_password: false,
        has_password_reset_link: false,
        is_two_factor_auth_enabled: false,
        ..saved_settings_of(user, state.now_ms())
    };
    let mut changes = audit_changes_of(&removed);
    changes.push(json!({ "field": "passwordResetLink", "oldValue": null, "newValue": REDACTED }));
    let entry = SignInSettingsClearedAudit {
        user_id,
        cleared_by_user_id: None,
        changes,
    };
    state.store.record_sign_in_settings_cleared(&[entry]).await;
}

/// The fields of an audit entry about one clear, in the order they are listed
/// (`getSignInSettingsClearedChanges`): the password and a reset link that still worked as
/// removed, never their values; two-factor authentication from on to off; and how many
/// authenticator apps, passkeys and security keys, and backup codes there were, to none. A
/// field with nothing to remove is left out.
fn audit_changes_of(cleared: &LocalSignInSettings) -> Vec<Value> {
    let change = |field: &str, old: Value, new: Value| json!({ "field": field, "oldValue": old, "newValue": new });
    let mut changes = Vec::new();
    if cleared.has_password {
        changes.push(change("password", json!(REDACTED), Value::Null));
    }
    if cleared.has_password_reset_link {
        changes.push(change("passwordResetLink", json!(REDACTED), Value::Null));
    }
    if cleared.is_two_factor_auth_enabled {
        changes.push(change("enableTwoFactorAuth", json!(true), json!(false)));
    }
    for (field, count) in [
        ("authenticatorApps", cleared.authenticator_app_count),
        (
            "passkeysAndSecurityKeys",
            cleared.passkey_and_security_key_count,
        ),
        ("backupCodes", cleared.backup_code_count),
    ] {
        if count > 0 {
            changes.push(change(field, json!(count), json!(0)));
        }
    }
    changes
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
    if let Some(pool) = state.store.pg_pool() {
        return members_of_pg(pool, project_id, &owner, asked).await;
    }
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

async fn members_of_pg(
    pool: &PgPool,
    project_id: &str,
    owner: &str,
    asked: Option<&HashSet<String>>,
) -> Result<Vec<String>, DomainError> {
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return Ok(Vec::new());
    };
    let owner_uuid = Uuid::parse_str(owner).ok();
    let rows: Vec<Uuid> = if let Some(asked) = asked {
        let asked_uuids: Vec<Uuid> = asked
            .iter()
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .filter(|id| Some(*id) != owner_uuid)
            .collect();
        if asked_uuids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_scalar(
            r#"SELECT DISTINCT "userId"
               FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL
                 AND "userId" = ANY($2::uuid[])"#,
        )
        .bind(project_uuid)
        .bind(&asked_uuids)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading project members: {e}")))?
    } else {
        sqlx::query_scalar(
            r#"SELECT DISTINCT "userId"
               FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL
                 AND "userId" IS NOT NULL"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading project members: {e}")))?
    };
    Ok(rows
        .into_iter()
        .filter(|uid| Some(*uid) != owner_uuid)
        .map(|uid| uid.to_string())
        .collect())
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
) -> Result<Vec<(String, LocalSignInSettings)>, DomainError> {
    let owner = owner_id.trim().to_ascii_lowercase();
    let now_ms = state.now_ms();
    if let Some(pool) = state.store.pg_pool() {
        return find_clearable_pg(state, pool, props, &owner, candidates, now_ms).await;
    }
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
            clearable.push((user.id.to_ascii_lowercase(), settings));
        }
    }
    Ok(clearable)
}

/// Batched PostgreSQL path for [`find_clearable`]: reads saved sign-in settings in chunks of
/// [`CLEAR_BATCH_SIZE`], then fetches team memberships and project SSO flags only for people who
/// actually have settings saved, so query count scales with batch count rather than member count.
async fn find_clearable_pg(
    state: &CoreDomainState,
    pool: &PgPool,
    props: &InteractionProps,
    owner: &str,
    candidates: &[String],
    now_ms: i64,
) -> Result<Vec<(String, LocalSignInSettings)>, DomainError> {
    let owner_uuid = Uuid::parse_str(owner).ok();
    let mut seen = HashSet::new();
    let mut candidate_uuids = Vec::new();
    for candidate in candidates {
        let Ok(uid) = Uuid::parse_str(candidate.trim()) else {
            continue;
        };
        if Some(uid) == owner_uuid || !seen.insert(uid) {
            continue;
        }
        candidate_uuids.push(uid);
    }
    if candidate_uuids.is_empty() {
        return Ok(Vec::new());
    }

    let now_ts = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let mut settings_by_user: HashMap<Uuid, LocalSignInSettings> = HashMap::new();
    for chunk in candidate_uuids.chunks(CLEAR_BATCH_SIZE) {
        let rows = sqlx::query(
            r#"SELECT
                   u."_id" AS user_id,
                   (u."password" IS NOT NULL AND u."password" <> '') AS has_password,
                   (u."resetPasswordToken" IS NOT NULL
                       AND u."resetPasswordExpires" IS NOT NULL
                       AND u."resetPasswordExpires" > $2) AS has_reset_link,
                   COALESCE(u."enableTwoFactorAuth", false) AS is_2fa,
                   COALESCE(totp.cnt, 0)::bigint AS totp_count,
                   COALESCE(wa.cnt, 0)::bigint AS webauthn_count,
                   COALESCE(bc.cnt, 0)::bigint AS backup_code_count
               FROM "User" u
               LEFT JOIN (
                   SELECT "userId", COUNT(*)::bigint AS cnt
                   FROM "UserTotpAuth"
                   WHERE "userId" = ANY($1::uuid[]) AND "deletedAt" IS NULL
                   GROUP BY "userId"
               ) totp ON totp."userId" = u."_id"
               LEFT JOIN (
                   SELECT "userId", COUNT(*)::bigint AS cnt
                   FROM "UserWebAuthn"
                   WHERE "userId" = ANY($1::uuid[]) AND "deletedAt" IS NULL
                   GROUP BY "userId"
               ) wa ON wa."userId" = u."_id"
               LEFT JOIN (
                   SELECT "userId", COUNT(*)::bigint AS cnt
                   FROM "UserTwoFactorBackupCode"
                   WHERE "userId" = ANY($1::uuid[])
                     AND "usedAt" IS NULL
                     AND "deletedAt" IS NULL
                   GROUP BY "userId"
               ) bc ON bc."userId" = u."_id"
               WHERE u."_id" = ANY($1::uuid[])
                 AND u."deletedAt" IS NULL
                 AND COALESCE(u."isMasterAdmin", false) = false
                 AND (
                     (u."password" IS NOT NULL AND u."password" <> '')
                     OR (u."resetPasswordToken" IS NOT NULL
                         AND u."resetPasswordExpires" IS NOT NULL
                         AND u."resetPasswordExpires" > $2)
                     OR COALESCE(u."enableTwoFactorAuth", false) = true
                     OR COALESCE(totp.cnt, 0) > 0
                     OR COALESCE(wa.cnt, 0) > 0
                     OR COALESCE(bc.cnt, 0) > 0
                 )"#,
        )
        .bind(chunk)
        .bind(now_ts)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::Internal(format!("Failed reading saved sign-in settings batch: {e}"))
        })?;
        for row in rows {
            let uid: Uuid = row
                .try_get("user_id")
                .map_err(|e| DomainError::Internal(format!("Failed reading user_id: {e}")))?;
            let count = |col: &str| -> Result<u64, DomainError> {
                let n: i64 = row
                    .try_get(col)
                    .map_err(|e| DomainError::Internal(format!("Failed reading {col}: {e}")))?;
                Ok(u64::try_from(n).unwrap_or(0))
            };
            let settings = LocalSignInSettings {
                has_password: row.try_get("has_password").map_err(|e| {
                    DomainError::Internal(format!("Failed reading has_password: {e}"))
                })?,
                has_password_reset_link: row.try_get("has_reset_link").map_err(|e| {
                    DomainError::Internal(format!("Failed reading has_reset_link: {e}"))
                })?,
                is_two_factor_auth_enabled: row
                    .try_get("is_2fa")
                    .map_err(|e| DomainError::Internal(format!("Failed reading is_2fa: {e}")))?,
                authenticator_app_count: count("totp_count")?,
                passkey_and_security_key_count: count("webauthn_count")?,
                backup_code_count: count("backup_code_count")?,
            };
            if settings.has_any() {
                settings_by_user.insert(uid, settings);
            }
        }
    }

    if settings_by_user.is_empty() {
        return Ok(Vec::new());
    }

    let matched_ids: Vec<Uuid> = candidate_uuids
        .into_iter()
        .filter(|uid| settings_by_user.contains_key(uid))
        .collect();
    let mut projects_by_user: HashMap<Uuid, Vec<Option<Uuid>>> = HashMap::new();
    let mut distinct_projects: HashSet<Uuid> = HashSet::new();
    for chunk in matched_ids.chunks(CLEAR_BATCH_SIZE) {
        let rows = sqlx::query(
            r#"SELECT DISTINCT "userId", "projectId"
               FROM "TeamMember"
               WHERE "userId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(chunk)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::Internal(format!("Failed reading team memberships batch: {e}"))
        })?;
        for row in rows {
            let uid: Uuid = row
                .try_get("userId")
                .map_err(|e| DomainError::Internal(format!("Failed reading userId: {e}")))?;
            let pid: Option<Uuid> = row
                .try_get("projectId")
                .map_err(|e| DomainError::Internal(format!("Failed reading projectId: {e}")))?;
            if let Some(pid) = pid {
                distinct_projects.insert(pid);
            }
            projects_by_user.entry(uid).or_default().push(pid);
        }
    }

    let distinct_list: Vec<Uuid> = distinct_projects.into_iter().collect();
    let mut managed_projects: HashSet<Uuid> = HashSet::new();
    for chunk in distinct_list.chunks(CLEAR_BATCH_SIZE) {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "Project"
               WHERE "_id" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
                 AND COALESCE("requireSsoForLogin", false) = true
                 AND COALESCE("manageSignInWithSso", false) = true"#,
        )
        .bind(chunk)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::Internal(format!("Failed reading project SSO flags batch: {e}"))
        })?;
        managed_projects.extend(ids);
    }

    let mut allowed_projects: HashSet<Uuid> = HashSet::new();
    for pid in managed_projects {
        if is_owned_by(state, props, owner, &pid.to_string()).await? {
            allowed_projects.insert(pid);
        }
    }

    let mut clearable = Vec::new();
    for uid in matched_ids {
        let Some(projects) = projects_by_user.get(&uid) else {
            continue;
        };
        if projects.is_empty()
            || !projects
                .iter()
                .all(|pid| pid.is_some_and(|id| allowed_projects.contains(&id)))
        {
            continue;
        }
        if let Some(settings) = settings_by_user.remove(&uid) {
            clearable.push((uid.to_string(), settings));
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
