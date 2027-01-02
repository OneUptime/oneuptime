//! `IdentityStore` trait implementation for [`InMemoryIdentityStore`].

use super::in_memory::{
    end_codes_before_first_step, insert_account, remove_other_ways_in, save_account, write_account,
    BackupCodeRecord, ConsentRow, InMemoryInvitationMeta,
};
use super::*;
use crate::account_links::EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE;
use crate::crypto_tokens::{
    generate_opaque_token, successor_of_refresh_token, REPLACED_REFRESH_TOKEN_HOURS,
};
use crate::pg_store::IDENTITY_STORE_UNAVAILABLE_MESSAGE;
use crate::pg_store::READER_PASSWORD_CHANGED;
use crate::request_origin::{
    build_session_additional_info, read_sign_in_again_reauthenticated_at, truncate_short_text,
    SignedInFrom, SHORT_TEXT_LIMIT,
};
use crate::server_sending::{
    can_send_email_publicly as eval_can_send_email_publicly,
    is_email_known_not_set_up as eval_is_email_known_not_set_up,
};
use crate::sso_consent::{asked_since, AskedConsent, ConsentProvider, ProjectSsoConsent};
use chrono::Duration as ChronoDuration;
use uuid::Uuid;

/// What this store works a token's successor out with.
const WORKED_OUT_WITH: &str = "in memory";

/// Whether `refresh_token` names a session whose own is `current`, live until `expires_at`: that
/// one, or the one that it replaced not long ago.
fn names_session(refresh_token: &str, current: &str, expires_at: DateTime<Utc>) -> bool {
    let kept = ChronoDuration::hours(i64::from(REPLACED_REFRESH_TOKEN_HOURS));
    let renewed_lately = || expires_at > Utc::now() + ChronoDuration::days(30) - kept;
    current == refresh_token
        || (current == successor_of_refresh_token(refresh_token, WORKED_OUT_WITH)
            && renewed_lately())
}

#[async_trait]
impl IdentityStore for InMemoryIdentityStore {
    async fn get_global_settings(&self) -> Result<GlobalAuthSettings, AuthError> {
        let cfg = self.inner.read().settings.clone();
        if cfg.simulate_config_outage {
            return Err(AuthError::ServiceUnavailable(
                "Global auth configuration is unavailable.".to_string(),
            ));
        }
        Ok(cfg)
    }

    async fn can_send_email_publicly(&self) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard.settings.simulate_config_outage || guard.is_server_email_config_down {
            return Err(AuthError::ServiceUnavailable(
                IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string(),
            ));
        }
        Ok(eval_can_send_email_publicly(
            guard.server_email_config.as_ref(),
            &guard.environment,
        ))
    }

    async fn is_email_known_not_set_up(&self) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard.settings.simulate_config_outage || guard.is_server_email_config_down {
            return Ok(false);
        }
        Ok(eval_is_email_known_not_set_up(
            guard.server_email_config.as_ref(),
            &guard.environment,
        ))
    }

    async fn is_awaiting_first_account(&self) -> Result<bool, AuthError> {
        let inner = self.inner.read();
        if inner.is_account_store_down {
            let refusal = "The accounts could not be counted.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        Ok(inner.users.is_empty() && inner.project_teams.is_empty())
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, AuthError> {
        let target = email.trim().to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.email == target)
            .cloned())
    }

    async fn find_user_by_id(&self, user_id: &str) -> Result<Option<UserRecord>, AuthError> {
        Ok(self.inner.read().users.get(user_id).cloned())
    }

    async fn find_user_by_reset_token(&self, token: &str) -> Result<Option<UserRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.reset_password_token.as_deref() == Some(token))
            .cloned())
    }

    async fn find_user_by_magic_link_token(
        &self,
        token: &str,
    ) -> Result<Option<UserRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.magic_link_token.as_deref() == Some(token))
            .cloned())
    }

    async fn consume_magic_link_token(
        &self,
        user_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        let Some(user) = inner.users.get_mut(user_id) else {
            return Ok(false);
        };
        let is_live = user.magic_link_token.as_deref() == Some(token_hash)
            && user.magic_link_expires_at.is_some_and(|at| at > now);
        if is_live {
            user.magic_link_token = None;
            user.magic_link_expires_at = None;
        }
        Ok(is_live)
    }

    async fn upsert_user(&self, user: UserRecord) -> Result<UserRecord, AuthError> {
        save_account(&mut self.inner.write(), user)
    }

    async fn update_user(&self, read: &UserRecord, changed: &UserRecord) -> Result<(), AuthError> {
        write_account(&mut self.inner.write(), read, changed)
    }

    async fn update_unproved_user(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        write_account(&mut inner, read, changed)?;
        inner.unproved_addresses.insert(read.id.clone());
        Ok(())
    }

    async fn set_password_and_end_sessions(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        spends: Option<&str>,
    ) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        if inner.is_session_revocation_down {
            return Err(AuthError::ServiceUnavailable(
                IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string(),
            ));
        }
        let token = spends.map(str::to_ascii_lowercase);
        if let Some(token) = &token {
            if !inner.email_verification_tokens.contains_key(token) {
                return Ok(false);
            }
        }
        if let (Some(reset_hash), None) = (
            read.reset_password_token.as_deref(),
            &changed.reset_password_token,
        ) {
            let still_live = inner.users.get(&read.id).is_some_and(|current| {
                current.reset_password_token.as_deref() == Some(reset_hash)
                    && current
                        .reset_password_expires_at
                        .is_some_and(|exp| exp > Utc::now())
            });
            if !still_live {
                return Ok(false);
            }
        }
        write_account(&mut inner, read, changed)?;
        if let Some(token) = &token {
            inner.email_verification_tokens.remove(token);
        }
        if !read.enable_two_factor_auth && inner.unproved_addresses.remove(&read.id) {
            remove_other_ways_in(&mut inner, &read.id, None);
        }
        for session in inner.sessions.values_mut() {
            session.is_revoked |= session.user_id == read.id;
        }
        inner.end_consents_of(&read.id);
        Ok(true)
    }

    async fn has_been_signed_in_to(&self, user_id: &str) -> Result<bool, AuthError> {
        let inner = self.inner.read();
        Ok(inner.sessions.values().any(|s| s.user_id == user_id))
    }

    async fn is_address_unproved(&self, user_id: &str) -> Result<bool, AuthError> {
        Ok(self.inner.read().unproved_addresses.contains(user_id))
    }

    async fn note_address_proved(&self, user_id: &str) -> Result<(), AuthError> {
        self.inner.write().unproved_addresses.remove(user_id);
        Ok(())
    }

    async fn give_to_owner_of_address(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        own_app: Option<&str>,
    ) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        if !inner.unproved_addresses.contains(&read.id) {
            return Ok(false);
        }
        write_account(&mut inner, read, changed)?;
        inner.unproved_addresses.remove(&read.id);
        remove_other_ways_in(&mut inner, &read.id, own_app);
        for session in inner.sessions.values_mut() {
            session.is_revoked |= session.user_id == read.id;
        }
        Ok(true)
    }

    async fn end_sign_ins_without_sso(&self, user_id: &str) -> Result<(), AuthError> {
        for session in self.inner.write().sessions.values_mut() {
            session.is_revoked |= session.user_id == user_id && session.is_global_login;
        }
        Ok(())
    }

    async fn signed_in_from(&self, user_id: &str) -> Result<Vec<SignedInFrom>, AuthError> {
        let inner = self.inner.read();
        let kept = inner.sessions.values().filter(|s| s.user_id == user_id);
        let from = kept.map(|session| {
            let info = session.additional_info.as_ref();
            let location = info.and_then(|info| info["signInLocation"].as_str());
            SignedInFrom {
                user_agent: session.user_agent.clone(),
                location: location.map(str::to_string),
            }
        });
        Ok(from.collect())
    }

    async fn create_first_user(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<Option<UserRecord>, AuthError> {
        let mut inner = self.inner.write();
        if !inner.users.is_empty() || !inner.project_teams.is_empty() {
            return Ok(None);
        }
        insert_account(&mut inner, user, attribution).map(Some)
    }

    async fn create_user_with_attribution(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<UserRecord, AuthError> {
        insert_account(&mut self.inner.write(), user, attribution)
    }

    async fn update_user_signup_profile(
        &self,
        user_id: &str,
        profile: &SignUpProfile,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if inner.is_signup_profile_store_down {
            return Err(AuthError::ServiceUnavailable(
                "The sign-up profile could not be saved.".to_string(),
            ));
        }
        if profile.has_values() {
            inner
                .user_signup_profiles
                .insert(user_id.to_string(), profile.clone());
        }
        Ok(())
    }

    async fn find_user_pending_email_change(
        &self,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .pending_email_changes
            .get(user_id)
            .cloned())
    }

    async fn set_user_pending_email_change(
        &self,
        user_id: &str,
        pending_email: Option<&str>,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        match pending_email.map(str::trim).filter(|s| !s.is_empty()) {
            Some(email) => {
                inner
                    .pending_email_changes
                    .insert(user_id.to_string(), email.to_ascii_lowercase());
            }
            None => {
                inner.pending_email_changes.remove(user_id);
            }
        }
        Ok(())
    }

    async fn confirm_user_email_change(
        &self,
        user_id: &str,
        new_email: &str,
    ) -> Result<Option<ConfirmedEmailChange>, AuthError> {
        let normalized = new_email.trim().to_ascii_lowercase();
        let mut inner = self.inner.write();
        let matches = inner
            .pending_email_changes
            .get(user_id)
            .is_some_and(|pending| pending.eq_ignore_ascii_case(&normalized));
        if !matches {
            return Ok(None);
        }
        let mut others = inner.users.values().filter(|other| other.id != user_id);
        if others.any(|other| other.email.eq_ignore_ascii_case(&normalized)) {
            return Err(AuthError::BadData(
                EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE.to_string(),
            ));
        }
        let Some(user) = inner.users.get_mut(user_id) else {
            return Ok(None);
        };
        let previous_email = std::mem::replace(&mut user.email, normalized);
        // A reset or sign-in link ends with the address it was sent to.
        if !previous_email.eq_ignore_ascii_case(&user.email) {
            user.reset_password_token = None;
            user.reset_password_expires_at = None;
            user.magic_link_token = None;
            user.magic_link_expires_at = None;
        }
        user.is_email_verified = true;
        let user = user.clone();
        inner.pending_email_changes.remove(user_id);
        inner.unproved_addresses.remove(user_id);
        inner.email_verified_events.push(user.id.clone());
        Ok(Some(ConfirmedEmailChange {
            previous_email,
            user,
        }))
    }

    async fn upgrade_password_hash(
        &self,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<Option<StoredPassword>, AuthError> {
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            let refusal = "The password could not be stored again.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let Some(user) = inner.users.get_mut(user_id) else {
            return Ok(None);
        };
        if user.password_hash == stored_hash && user.password_salt.as_deref() == stored_salt {
            user.password_hash = hash.to_string();
            user.password_salt = Some(salt.to_string());
            user.is_password_generated = false;
        }
        Ok(Some(user.stored_password()))
    }

    async fn create_session(
        &self,
        user_id: &str,
        is_global_login: bool,
        user_agent: Option<String>,
        ip_address: Option<String>,
    ) -> Result<UserSessionRecord, AuthError> {
        self.create_session_with_options(CreateSessionInput {
            user_id: user_id.to_string(),
            is_global_login,
            user_agent,
            ip_address,
            device: RequestDeviceInfo::default(),
            sign_in: None,
            origin: None,
            password_read: None,
        })
        .await
    }

    async fn create_session_with_options(
        &self,
        input: CreateSessionInput,
    ) -> Result<UserSessionRecord, AuthError> {
        let now = Utc::now();
        let additional_info = build_session_additional_info(
            input.is_global_login,
            input.sign_in.as_ref(),
            input.origin.as_ref(),
        );
        let reauthenticated_at = read_sign_in_again_reauthenticated_at(Some(&additional_info));
        let rec = UserSessionRecord {
            id: Uuid::new_v4().to_string(),
            user_id: input.user_id,
            refresh_token: generate_opaque_token(),
            refresh_token_expires_at: now + ChronoDuration::days(30),
            is_global_login: input.is_global_login,
            is_revoked: false,
            user_agent: input.user_agent,
            ip_address: truncate_short_text(input.ip_address.as_deref(), SHORT_TEXT_LIMIT),
            device_name: truncate_short_text(input.device.device_name.as_deref(), SHORT_TEXT_LIMIT),
            device_type: truncate_short_text(input.device.device_type.as_deref(), SHORT_TEXT_LIMIT),
            device_os: truncate_short_text(input.device.device_os.as_deref(), SHORT_TEXT_LIMIT),
            device_browser: truncate_short_text(
                input.device.device_browser.as_deref(),
                SHORT_TEXT_LIMIT,
            ),
            created_at: now,
            last_active_at: now,
            reauthenticated_at,
            additional_info: Some(additional_info),
            saml_sign_in: None,
            oidc_sign_in: None,
        };
        let mut inner = self.inner.write();
        let held = inner.users.get(&rec.user_id);
        let held = held.map(UserRecord::stored_password);
        if input.password_read.is_some() && held != input.password_read {
            return Err(password_changed_meanwhile());
        }
        inner.sessions.insert(rec.id.clone(), rec.clone());
        Ok(rec)
    }

    async fn record_session_saml_sign_in(
        &self,
        session_id: &str,
        sign_in: SamlSessionSignIn,
    ) -> Result<(), AuthError> {
        self.inner
            .write()
            .sessions
            .entry(session_id.to_string())
            .and_modify(|s| s.saml_sign_in = Some(sign_in));
        Ok(())
    }

    async fn record_session_oidc_sign_in(
        &self,
        session_id: &str,
        sign_in: OidcSessionSignIn,
    ) -> Result<(), AuthError> {
        self.inner
            .write()
            .sessions
            .entry(session_id.to_string())
            .and_modify(|s| s.oidc_sign_in = Some(sign_in));
        Ok(())
    }

    async fn forget_identity_provider_sign_out(&self, session_id: &str) -> Result<(), AuthError> {
        if let Some(session) = self.inner.write().sessions.get_mut(session_id) {
            session.saml_sign_in = None;
            session.oidc_sign_in = None;
        }
        Ok(())
    }

    async fn find_session_by_id(
        &self,
        session_id: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        Ok(self.inner.read().sessions.get(session_id).cloned())
    }

    async fn find_live_session_by_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let inner = self.inner.read();
        let live = inner.sessions.values().find(|s| {
            !s.is_revoked
                && names_session(refresh_token, &s.refresh_token, s.refresh_token_expires_at)
        });
        Ok(live.cloned())
    }

    async fn renew_session(
        &self,
        session_id: &str,
        refresh_token: &str,
        renewal: &SessionRenewal,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let renewed = successor_of_refresh_token(refresh_token, WORKED_OUT_WITH);
        let mut inner = self.inner.write();
        let live = inner.sessions.get_mut(session_id).filter(|s| {
            !s.is_revoked
                && names_session(refresh_token, &s.refresh_token, s.refresh_token_expires_at)
        });
        Ok(live.map(|session| {
            let is_rotation = session.refresh_token == refresh_token;
            session.refresh_token = renewed;
            if is_rotation {
                session.refresh_token_expires_at = Utc::now() + ChronoDuration::days(30);
                session.last_active_at = renewal.last_active_at;
                if let Some(user_agent) = &renewal.user_agent {
                    session.user_agent = Some(user_agent.clone());
                }
                if let Some(ip) =
                    truncate_short_text(renewal.ip_address.as_deref(), SHORT_TEXT_LIMIT)
                {
                    session.ip_address = Some(ip);
                }
                if let Some(name) =
                    truncate_short_text(renewal.device_name.as_deref(), SHORT_TEXT_LIMIT)
                {
                    session.device_name = Some(name);
                }
                if let Some(kind) =
                    truncate_short_text(renewal.device_type.as_deref(), SHORT_TEXT_LIMIT)
                {
                    session.device_type = Some(kind);
                }
                if let Some(os) =
                    truncate_short_text(renewal.device_os.as_deref(), SHORT_TEXT_LIMIT)
                {
                    session.device_os = Some(os);
                }
                if let Some(browser) =
                    truncate_short_text(renewal.device_browser.as_deref(), SHORT_TEXT_LIMIT)
                {
                    session.device_browser = Some(browser);
                }
            }
            session.clone()
        }))
    }

    async fn end_session(
        &self,
        session_id: &str,
        reason: &str,
        last_active_at: Option<DateTime<Utc>>,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.is_revoked = true;
            session.last_active_at = last_active_at.unwrap_or(session.last_active_at);
            let reasons = &mut inner.session_end_reasons;
            reasons.insert(session_id.to_string(), reason.to_string());
        }
        Ok(())
    }

    async fn session_end_reason(&self, refresh_token: &str) -> Result<Option<String>, AuthError> {
        let renewed = successor_of_refresh_token(refresh_token, WORKED_OUT_WITH);
        let inner = self.inner.read();
        let ended = inner.sessions.values().find(|s| {
            s.is_revoked && (s.refresh_token == refresh_token || s.refresh_token == renewed)
        });
        Ok(ended.and_then(|s| inner.session_end_reasons.get(&s.id).cloned()))
    }

    async fn list_user_sessions(&self, user_id: &str) -> Result<Vec<UserSessionRecord>, AuthError> {
        let now = Utc::now();
        Ok(self
            .inner
            .read()
            .sessions
            .values()
            .filter(|s| s.user_id == user_id && !s.is_revoked && s.refresh_token_expires_at > now)
            .cloned()
            .collect())
    }

    async fn revoke_session(
        &self,
        session_id: &str,
        user_id: Option<&str>,
        _signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError> {
        let mut guard = self.inner.write();
        if guard.is_session_revocation_down {
            return Err(AuthError::ServiceUnavailable(
                "The session could not be revoked.".to_string(),
            ));
        }
        if let Some(s) = guard.sessions.get_mut(session_id) {
            if !s.is_revoked && user_id.is_none_or(|uid| s.user_id == uid) {
                s.is_revoked = true;
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn revoke_other_sessions(
        &self,
        user_id: &str,
        except_session_id: &str,
        _signed_out_from: Option<&str>,
    ) -> Result<usize, AuthError> {
        let mut guard = self.inner.write();
        let mut count = 0;
        for s in guard.sessions.values_mut() {
            if s.user_id == user_id && s.id != except_session_id && !s.is_revoked {
                s.is_revoked = true;
                count += 1;
            }
        }
        Ok(count)
    }

    async fn list_webauthn_credentials(
        &self,
        user_id: &str,
    ) -> Result<Vec<StoredWebAuthnCredential>, AuthError> {
        Ok(self
            .inner
            .read()
            .webauthn
            .iter()
            .rev()
            .filter(|c| c.user_id == user_id)
            .cloned()
            .collect())
    }

    async fn find_webauthn_credential_by_cred_id(
        &self,
        credential_id: &str,
    ) -> Result<Option<StoredWebAuthnCredential>, AuthError> {
        Ok(self
            .inner
            .read()
            .webauthn
            .iter()
            .find(|c| c.credential_id == credential_id)
            .cloned())
    }

    async fn save_webauthn_credential(
        &self,
        cred: StoredWebAuthnCredential,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        end_codes_before_first_step(&mut inner, &cred.user_id);
        let credentials = &mut inner.webauthn;
        match credentials.iter_mut().find(|kept| kept.id == cred.id) {
            Some(kept) => *kept = cred,
            None => credentials.push(cred),
        }
        Ok(())
    }

    async fn set_webauthn_counter(&self, id: &str, counter: u32) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        if inner.is_webauthn_counter_miss {
            return Ok(false);
        }
        let Some(key) = inner.webauthn.iter_mut().find(|key| key.id == id) else {
            return Ok(false);
        };
        if (counter > 0 || key.counter > 0) && counter <= key.counter {
            return Ok(false);
        }
        key.counter = counter;
        Ok(true)
    }

    async fn list_totp_authenticators(
        &self,
        user_id: &str,
    ) -> Result<Vec<TotpAuthenticatorRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .totp_authenticators
            .iter()
            .rev()
            .filter(|a| a.user_id == user_id)
            .cloned()
            .collect())
    }

    async fn save_totp_authenticator(
        &self,
        mut authenticator: TotpAuthenticatorRecord,
    ) -> Result<(), AuthError> {
        if authenticator.is_verified {
            authenticator.otp_url.clear();
        }
        let mut inner = self.inner.write();
        let authenticators = &mut inner.totp_authenticators;
        match authenticators
            .iter_mut()
            .find(|kept| kept.id == authenticator.id)
        {
            Some(kept) => *kept = authenticator,
            None => authenticators.push(authenticator),
        }
        Ok(())
    }

    async fn confirm_totp_authenticator(&self, user_id: &str, id: &str) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        let mut apps = inner.totp_authenticators.iter();
        let Some(app) = apps.position(|app| app.id == id && app.user_id == user_id) else {
            return Ok(false);
        };
        end_codes_before_first_step(&mut inner, user_id);
        let app = &mut inner.totp_authenticators[app];
        app.is_verified = true;
        app.otp_url.clear();
        Ok(true)
    }

    async fn delete_unverified_totp_authenticators(
        &self,
        user_id: &str,
        kept: u32,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        let apps = &mut inner.totp_authenticators;
        let is_unverified =
            |app: &TotpAuthenticatorRecord| app.user_id == user_id && !app.is_verified;
        // The newest are last.
        let count = apps.iter().filter(|app| is_unverified(app)).count();
        let mut left_to_remove = count.saturating_sub(kept as usize);
        apps.retain(|app| {
            let goes = left_to_remove > 0 && is_unverified(app);
            left_to_remove -= usize::from(goes);
            !goes
        });
        Ok(())
    }

    async fn count_unused_backup_codes(&self, user_id: &str) -> Result<usize, AuthError> {
        let inner = self.inner.read();
        if inner.is_backup_code_store_down {
            return Err(AuthError::ServiceUnavailable(
                BACKUP_CODES_UNCOUNTED.to_string(),
            ));
        }
        Ok(inner
            .backup_codes
            .iter()
            .filter(|c| c.user_id == user_id && c.used_at.is_none())
            .count())
    }

    async fn add_backup_codes(
        &self,
        user_id: &str,
        code_hashes: &[String],
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        inner
            .backup_codes
            .extend(code_hashes.iter().map(|hash| BackupCodeRecord {
                user_id: user_id.to_string(),
                code_hash: hash.clone(),
                used_at: None,
            }));
        Ok(())
    }

    async fn consume_backup_code(&self, user_id: &str, code_hash: &str) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        let unspent = inner
            .backup_codes
            .iter_mut()
            .find(|c| c.user_id == user_id && c.code_hash == code_hash && c.used_at.is_none());
        Ok(unspent
            .map(|code| code.used_at = Some(Utc::now()))
            .is_some())
    }

    async fn find_invitation(&self, token: &str) -> Result<Option<InvitationRecord>, AuthError> {
        Ok(self.inner.read().invitations.get(token).cloned())
    }

    async fn accept_invitation(&self, token: &str, user_id: &str) -> Result<(), AuthError> {
        let mut guard = self.inner.write();
        let project_id = guard.invitations.get_mut(token).map(|inv| {
            inv.accepted = true;
            inv.project_id.clone()
        });
        if let Some(pid) = project_id {
            guard
                .project_members
                .entry(pid)
                .or_default()
                .insert(user_id.to_string());
        }
        Ok(())
    }

    async fn find_pending_invitations(
        &self,
        email: &str,
    ) -> Result<Vec<InvitationRecord>, AuthError> {
        let email = email.to_lowercase();
        Ok(self
            .inner
            .read()
            .invitations
            .values()
            .filter(|i| !i.accepted && i.email.to_lowercase() == email)
            .cloned()
            .collect())
    }

    async fn projects_manage_sign_in(&self, projects: &HashSet<String>) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        let managing = &guard.projects_managing_sign_in_with_sso;
        let is_managed = projects
            .iter()
            .all(|project| managing.contains(&project.to_ascii_lowercase()));
        Ok(is_managed && projects.iter().any(|project| !guard.is_blocked(project)))
    }

    async fn find_user_sso_projects(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<UserSsoProject>, AuthError> {
        let guard = self.inner.read();
        let mut joined: HashSet<String> = guard
            .project_members
            .iter()
            .filter(|(_, members)| members.contains(user_id))
            .map(|(pid, _)| pid.clone())
            .collect();
        if let Some(user) = guard.users.get(user_id) {
            let email = user.email.to_lowercase();
            for inv in guard.invitations.values() {
                if inv.accepted && inv.email.to_lowercase() == email {
                    joined.insert(inv.project_id.clone());
                }
            }
        }
        let mut projects: Vec<UserSsoProject> = joined
            .into_iter()
            .filter(|pid| !guard.is_blocked(pid))
            .filter(|pid| {
                let has_saml = guard
                    .saml_providers
                    .values()
                    .any(|p| p.is_enabled && p.owner_id.as_deref() == Some(pid.as_str()));
                let has_oidc = guard
                    .oidc_providers
                    .values()
                    .any(|p| p.is_enabled && p.owner_id.as_deref() == Some(pid.as_str()));
                has_saml || has_oidc
            })
            .map(|pid| {
                let name = guard
                    .project_names
                    .get(&pid.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| "Project".to_string());
                UserSsoProject {
                    project_id: pid,
                    project_name: name,
                }
            })
            .collect();
        projects.sort_by(|a, b| {
            a.project_name
                .cmp(&b.project_name)
                .then_with(|| a.project_id.cmp(&b.project_id))
        });
        projects.truncate(limit);
        Ok(projects)
    }

    async fn find_sign_up_invitation_details(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpInvitationDetails>, AuthError> {
        let guard = self.inner.read();
        let Some(user) = guard.users.get(user_id) else {
            return Ok(None);
        };
        let email = user.email.to_lowercase();
        let mut candidates: Vec<(
            &InvitationRecord,
            u64,
            String,
            Option<&InMemoryInvitationMeta>,
        )> = guard
            .invitations
            .values()
            .filter(|inv| inv.email.to_lowercase() == email)
            .filter_map(|inv| {
                let raw_name = guard
                    .project_names
                    .get(&inv.project_id.to_ascii_lowercase())
                    .map(String::as_str)
                    .unwrap_or("Project");
                let trimmed = raw_name.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let meta = guard.invitation_meta.get(&inv.token);
                let seq = meta.map_or(0, |m| m.seq);
                Some((inv, seq, trimmed.to_string(), meta))
            })
            .collect();
        // Prefer pending (`!accepted`) first, then newest (`seq` descending).
        candidates.sort_by(|a, b| a.0.accepted.cmp(&b.0.accepted).then_with(|| b.1.cmp(&a.1)));
        let Some((inv, _, project_name, meta)) = candidates.into_iter().next() else {
            return Ok(None);
        };
        let inviter_name = meta
            .and_then(|m| m.inviter_user_id.as_deref())
            .and_then(|id| guard.users.get(id))
            .and_then(|inviter| {
                let n = inviter.name.trim();
                if !n.is_empty() {
                    Some(n.to_string())
                } else {
                    let e = inviter.email.trim();
                    (!e.is_empty()).then(|| e.to_string())
                }
            });
        let invitee_name = meta
            .and_then(|m| m.invitee_name.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        Ok(Some(SignUpInvitationDetails {
            project_id: inv.project_id.clone(),
            project_name,
            inviter_name,
            invitee_name,
            is_accepted: inv.accepted,
        }))
    }

    async fn save_email_verification_token(
        &self,
        record: EmailVerificationTokenRecord,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            return Err(AuthError::ServiceUnavailable(
                "The link could not be saved.".to_string(),
            ));
        }
        inner
            .email_verification_tokens
            .insert(record.token.to_ascii_lowercase(), record);
        Ok(())
    }

    async fn email_verification_send_times(
        &self,
        user_id: &str,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<DateTime<Utc>>, AuthError> {
        let inner = self.inner.read();
        let mut sent: Vec<DateTime<Utc>> = inner
            .email_verification_tokens
            .values()
            .filter(|link| link.user_id == user_id && link.created_at >= since)
            .map(|link| link.created_at)
            .collect();
        sent.sort_unstable_by(|a, b| b.cmp(a));
        sent.truncate(limit);
        Ok(sent)
    }

    async fn find_email_verification_token(
        &self,
        token: &str,
    ) -> Result<Option<EmailVerificationTokenRecord>, AuthError> {
        let key = token.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .email_verification_tokens
            .get(&key)
            .cloned())
    }

    async fn delete_email_verification_token(&self, token: &str) -> Result<bool, AuthError> {
        let key = token.to_ascii_lowercase();
        Ok(self
            .inner
            .write()
            .email_verification_tokens
            .remove(&key)
            .is_some())
    }

    async fn discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError> {
        let guard = self.inner.read();
        // Each project once, where its oldest verified row of the domain is.
        let mut projects: Vec<(String, Vec<&String>)> = Vec::new();
        let verified = guard
            .sso_domains
            .iter()
            .filter(|row| row.is_verified && row.domain.to_lowercase() == domain);
        for row in verified {
            let project = row.project_id.to_ascii_lowercase();
            let named = match protocol {
                DiscoveredProtocol::Saml => &row.saml_provider_ids,
                DiscoveredProtocol::Oidc => &row.oidc_provider_ids,
            };
            match projects.iter_mut().find(|(seen, _)| *seen == project) {
                Some((_, ids)) => ids.extend(named),
                None => projects.push((project, named.iter().collect())),
            }
        }
        let mut found = Vec::new();
        for (project, ids) in projects {
            if guard.is_blocked(&project) {
                continue;
            }
            let mut listed = HashSet::new();
            for id in ids {
                let provider = match protocol {
                    DiscoveredProtocol::Saml => guard
                        .saml_providers
                        .get(id)
                        .map(|p| (&p.owner_id, &p.name, &p.description, p.is_enabled)),
                    DiscoveredProtocol::Oidc => guard
                        .oidc_providers
                        .get(id)
                        .map(|p| (&p.owner_id, &p.name, &p.description, p.is_enabled)),
                };
                let Some((Some(owner), name, description, true)) = provider else {
                    continue;
                };
                if owner.to_ascii_lowercase() == project && listed.insert(id) {
                    found.push(DiscoveredProvider {
                        id: id.clone(),
                        project_id: owner.clone(),
                        project_name: guard.project_names.get(&project).cloned(),
                        name: name.clone(),
                        description: description.clone(),
                    });
                }
            }
        }
        Ok(found)
    }

    async fn has_enabled_project_sso_providers(&self) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        // A provider whose owner is a status page, a dashboard or a form is
        // not a project's.
        let is_project = |owner: &Option<String>| {
            owner.as_ref().is_some_and(|owner| {
                !guard.is_blocked(owner)
                    && !guard
                        .private_resources
                        .keys()
                        .any(|(_, id)| id.eq_ignore_ascii_case(owner))
            })
        };
        let saml = guard
            .saml_providers
            .values()
            .any(|p| p.is_enabled && is_project(&p.owner_id));
        let oidc = guard
            .oidc_providers
            .values()
            .any(|p| p.is_enabled && is_project(&p.owner_id));
        Ok(saml || oidc)
    }

    async fn find_project_name(&self, project_id: &str) -> Result<Option<String>, AuthError> {
        let guard = self.inner.read();
        Ok(guard
            .project_names
            .get(&project_id.to_ascii_lowercase())
            .cloned())
    }

    async fn find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError> {
        let guard = self.inner.read();
        let project = project_id.to_ascii_lowercase();
        Ok(guard
            .project_teams
            .contains_key(&project)
            .then(|| ProjectSignInRule {
                required_provider_id: guard.required_providers.get(&project).cloned(),
            }))
    }

    async fn list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError> {
        Ok(self.inner.read().kept_to_attached_projects.clone())
    }

    async fn list_global_saml_providers(&self) -> Result<Vec<SamlProviderConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .saml_providers
            .values()
            .filter(|p| p.owner_id.is_none() && p.is_enabled)
            .cloned()
            .collect())
    }

    async fn list_global_oidc_providers(&self) -> Result<Vec<OidcProviderConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .oidc_providers
            .values()
            .filter(|p| p.owner_id.is_none() && p.is_enabled)
            .cloned()
            .collect())
    }

    async fn list_scoped_saml_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<ListedProvider>, AuthError> {
        let guard = self.inner.read();
        let is_listed = |p: &&SamlProviderConfig| {
            p.owner_id.as_deref() == Some(owner_id) && p.is_enabled && !guard.is_blocked(owner_id)
        };
        Ok(guard
            .saml_providers
            .values()
            .filter(is_listed)
            .map(|p| ListedProvider {
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
            })
            .collect())
    }

    async fn list_scoped_oidc_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<ListedProvider>, AuthError> {
        let guard = self.inner.read();
        let is_listed = |p: &&OidcProviderConfig| {
            p.owner_id.as_deref() == Some(owner_id) && p.is_enabled && !guard.is_blocked(owner_id)
        };
        Ok(guard
            .oidc_providers
            .values()
            .filter(is_listed)
            .map(|p| ListedProvider {
                id: p.id.clone(),
                name: p.name.clone(),
                description: p.description.clone(),
            })
            .collect())
    }

    async fn find_saml_provider(&self, id: &str) -> Result<Option<SamlProviderConfig>, AuthError> {
        let found = self.find_saml_provider_to_sign_out(id).await?;
        let guard = self.inner.read();
        Ok(found.filter(|p| {
            p.owner_id
                .as_ref()
                .is_none_or(|owner| !guard.is_blocked(owner))
        }))
    }

    async fn find_oidc_provider(&self, id: &str) -> Result<Option<OidcProviderConfig>, AuthError> {
        let found = self.find_oidc_provider_to_sign_out(id).await?;
        let guard = self.inner.read();
        Ok(found.filter(|p| {
            p.owner_id
                .as_ref()
                .is_none_or(|owner| !guard.is_blocked(owner))
        }))
    }

    async fn find_saml_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<SamlProviderConfig>, AuthError> {
        let guard = self.inner.read();
        Ok(guard.saml_providers.get(id).cloned().or_else(|| {
            let canonical = Uuid::parse_str(id.trim()).ok()?.to_string();
            guard.saml_providers.get(&canonical).cloned()
        }))
    }

    async fn find_oidc_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<OidcProviderConfig>, AuthError> {
        let guard = self.inner.read();
        Ok(guard.oidc_providers.get(id).cloned().or_else(|| {
            let canonical = Uuid::parse_str(id.trim()).ok()?.to_string();
            guard.oidc_providers.get(&canonical).cloned()
        }))
    }

    async fn find_oidc_name_claim(&self, id: &str) -> Result<Option<String>, AuthError> {
        Ok(self.inner.read().oidc_name_claims.get(id).cloned())
    }

    async fn get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .sso_bindings
            .get(&(provider_id.to_string(), user_id.to_string()))
            .cloned())
    }

    async fn bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError> {
        let mut guard = self.inner.write();
        let key = (provider_id.to_string(), user_id.to_string());
        match guard.sso_bindings.get(&key) {
            Some(existing) => Ok(existing == object_id),
            None => {
                guard.sso_bindings.insert(key, object_id.to_string());
                Ok(true)
            }
        }
    }

    async fn find_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
    ) -> Result<Option<ProjectSsoConsent>, AuthError> {
        let guard = self.inner.read();
        let members = guard.project_members.get(project_id);
        let is_member = members.is_some_and(|members| members.contains(user_id));
        let since = asked_since(Utc::now());
        let holds = |row: &&ConsentRow| {
            let of = &row.asked;
            of.project_id == project_id
                && of.user_id == user_id
                && of.provider == *provider
                && (is_member || of.asked_at > since)
        };
        let given = guard.sso_consents.iter().filter(holds);
        let past_second_step = given.filter_map(|row| row.given).max();
        Ok(
            past_second_step.map(|is_second_step_passed| ProjectSsoConsent {
                is_second_step_passed,
            }),
        )
    }

    async fn ask_project_sso_consent(&self, asked: &AskedConsent) -> Result<(), AuthError> {
        self.inner.write().sso_consents.push(ConsentRow {
            asked: asked.clone(),
            given: None,
        });
        Ok(())
    }

    async fn find_asked_project_sso_consent(
        &self,
        token: &str,
    ) -> Result<Option<AskedConsent>, AuthError> {
        let guard = self.inner.read();
        let mut asked = guard.sso_consents.iter().filter(|row| row.given.is_none());
        let found = asked.find(|row| row.asked.token.eq_ignore_ascii_case(token));
        Ok(found.map(|row| row.asked.clone()))
    }

    async fn give_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
        is_second_step_passed: bool,
        spends: Option<&str>,
    ) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        if !inner.users.contains_key(user_id) {
            return Ok(false);
        }
        let is_for_provider = |row: &ConsentRow| {
            let of = &row.asked;
            of.project_id == project_id
                && of.user_id == user_id
                && (of.provider.kind, &of.provider.id) == (provider.kind, &provider.id)
        };
        let now = Utc::now();
        if let Some(token) = spends {
            let is_live = |row: &ConsentRow| {
                row.given.is_none()
                    && row.asked.token.eq_ignore_ascii_case(token)
                    && row.asked.provider.fingerprint == provider.fingerprint
                    && row.asked.asked_at > asked_since(now)
            };
            let mut rows = inner.sso_consents.iter();
            if !rows.any(|row| is_for_provider(row) && is_live(row)) {
                return Ok(false);
            }
        }
        inner.sso_consents.retain(|row| !is_for_provider(row));
        inner.sso_consents.push(ConsentRow {
            asked: AskedConsent {
                token: Uuid::new_v4().to_string(),
                user_id: user_id.to_string(),
                project_id: project_id.to_string(),
                provider: provider.clone(),
                asked_at: now,
            },
            given: Some(is_second_step_passed),
        });
        Ok(true)
    }

    async fn valid_project_teams(&self, project_id: &str) -> Result<HashSet<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .project_teams
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError> {
        let mut guard = self.inner.write();
        let valid_teams = guard
            .project_teams
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        let filtered = crate::saml::filter_project_teams(team_ids, &valid_teams);
        if filtered.is_empty() {
            return Ok(SsoTeamMembershipOutcome::NoTeams);
        }
        let is_held = guard.is_billing_enabled;
        let limit = guard.project_seat_limits.get(project_id).copied();
        let members = guard
            .project_members
            .entry(project_id.to_string())
            .or_default();
        if !members.contains(user_id) {
            if let Some(max_seats) = limit.filter(|&l| is_held && l > 0) {
                if members.len() >= max_seats {
                    return Ok(SsoTeamMembershipOutcome::NoRoom);
                }
            }
            members.insert(user_id.to_string());
        }
        Ok(SsoTeamMembershipOutcome::Added)
    }

    async fn has_any_membership(&self, user_id: &str) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard.project_members.values().any(|m| m.contains(user_id)) {
            return Ok(true);
        }
        let user_email = guard
            .users
            .get(user_id)
            .map(|u| u.email.to_ascii_lowercase());
        Ok(guard.invitations.values().any(|inv| {
            user_email
                .as_deref()
                .is_some_and(|e| inv.email.eq_ignore_ascii_case(e))
        }))
    }

    async fn has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        let guard = self.inner.read();
        if guard
            .project_members
            .get(project_id)
            .is_some_and(|m| m.contains(user_id))
        {
            return Ok(true);
        }
        let user_email = guard
            .users
            .get(user_id)
            .map(|u| u.email.to_ascii_lowercase());
        let has_inv = guard.invitations.values().any(|inv| {
            inv.project_id == project_id
                && user_email
                    .as_deref()
                    .is_some_and(|e| inv.email.eq_ignore_ascii_case(e))
        });
        Ok(has_inv)
    }

    async fn accept_pending_project_invitations(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        let mut guard = self.inner.write();
        if guard.is_invitation_accept_down {
            return Err(AuthError::ServiceUnavailable(
                "Project invitations could not be accepted.".to_string(),
            ));
        }
        let user_email = guard
            .users
            .get(user_id)
            .map(|u| u.email.to_ascii_lowercase());
        let mut accepted = 0usize;
        for inv in guard.invitations.values_mut() {
            let matches_user = user_email
                .as_deref()
                .is_some_and(|e| inv.email.eq_ignore_ascii_case(e));
            if inv.project_id == project_id && !inv.accepted && matches_user {
                inv.accepted = true;
                accepted += 1;
            }
        }
        if accepted > 0 {
            guard
                .project_members
                .entry(project_id.to_string())
                .or_default()
                .insert(user_id.to_string());
        }
        Ok(accepted)
    }

    async fn user_projects(&self, user_id: &str) -> Result<HashSet<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .project_members
            .iter()
            .filter_map(|(pid, members)| {
                if members.contains(user_id) {
                    Some(pid.clone())
                } else {
                    None
                }
            })
            .collect())
    }

    async fn find_reseller(&self, reseller_id: &str) -> Result<Option<ResellerRecord>, AuthError> {
        Ok(self.inner.read().resellers.get(reseller_id).cloned())
    }

    async fn update_reseller_password(
        &self,
        reseller_id: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        if let Some(reseller) = self.inner.write().resellers.get_mut(reseller_id) {
            reseller.password = new_password.to_string();
        }
        Ok(())
    }

    async fn find_status_page_master_password_hash(
        &self,
        status_page_id: &str,
    ) -> Result<Option<String>, AuthError> {
        Ok(self
            .inner
            .read()
            .private_resources
            .get(&(PrivateResourceKind::StatusPage, status_page_id.to_string()))
            .filter(|d| !d.is_archived && d.has_master_password)
            .map(|_| "seeded-master-password".to_string()))
    }

    async fn find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError> {
        Ok(self
            .inner
            .read()
            .private_resources
            .get(&(kind, resource_id.to_string()))
            .filter(|d| !d.is_archived)
            .map(|d| d.config.clone()))
    }

    async fn find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError> {
        Ok(self
            .inner
            .read()
            .private_resources
            .get(&(kind, resource_id.to_string()))
            .cloned())
    }

    async fn find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let target = email.trim().to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .private_users
            .values()
            .find(|u| u.kind == kind && u.resource_id == resource_id && u.email == target)
            .cloned())
    }

    async fn find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let inner = self.inner.read();
        let user = inner.private_users.get(user_id).filter(|u| u.kind == kind);
        Ok(user.cloned())
    }

    async fn find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        Ok(self
            .inner
            .read()
            .private_users
            .values()
            .find(|u| {
                u.kind == kind
                    && u.resource_id.eq_ignore_ascii_case(resource_id)
                    && u.reset_password_token.as_deref() == Some(token_hash)
            })
            .cloned())
    }

    async fn consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let mut inner = self.inner.write();
        let user = inner.private_users.values_mut().find(|u| {
            u.kind == kind
                && u.resource_id.eq_ignore_ascii_case(resource_id)
                && u.magic_link_token.as_deref() == Some(token_hash)
                && u.magic_link_expires_at.is_some_and(|at| at > now)
        });
        Ok(user.map(|user| {
            user.magic_link_token = None;
            user.magic_link_expires_at = None;
            user.clone()
        }))
    }

    async fn upsert_private_user(
        &self,
        mut user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError> {
        user.email = user.email.trim().to_ascii_lowercase();
        self.inner
            .write()
            .private_users
            .insert(user.id.clone(), user.clone());
        Ok(user)
    }

    async fn private_user_of_provider(
        &self,
        resource: &PrivateResourceConfig,
        email: &str,
    ) -> Result<PrivateUserRecord, AuthError> {
        let email = email.trim().to_ascii_lowercase();
        let users = &mut self.inner.write().private_users;
        let theirs = |user: &&PrivateUserRecord| {
            user.kind == resource.kind
                && user.resource_id == resource.resource_id
                && user.email == email
        };
        if let Some(user) = users.values().find(theirs) {
            return Ok(user.clone());
        }
        let user = PrivateUserRecord {
            id: Uuid::new_v4().to_string(),
            kind: resource.kind,
            resource_id: resource.resource_id.clone(),
            project_id: resource.project_id.clone(),
            email,
            password_hash: String::new(),
            password_salt: None,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        };
        users.insert(user.id.clone(), user.clone());
        Ok(user)
    }

    async fn keep_private_user_link(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        link: PrivateUserLink,
        token_hash: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let mut inner = self.inner.write();
        let user = inner.private_users.get_mut(user_id);
        let Some(user) = user.filter(|user| user.kind == kind) else {
            return Ok(None);
        };
        let token = Some(token_hash.to_string());
        match link {
            PrivateUserLink::ResetPassword => {
                user.reset_password_token = token;
                user.reset_password_expires_at = Some(expires_at);
            }
            PrivateUserLink::SignIn if kind == PrivateResourceKind::StatusPage => {
                user.magic_link_token = token;
                user.magic_link_expires_at = Some(expires_at);
            }
            PrivateUserLink::SignIn => return Ok(None),
        }
        Ok(Some(user.clone()))
    }

    async fn reset_private_user_password(
        &self,
        read: &PrivateUserRecord,
        hash: &str,
        salt: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let mut guard = self.inner.write();
        let inner = &mut *guard;
        if inner.is_session_revocation_down {
            return Err(AuthError::ServiceUnavailable(
                IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string(),
            ));
        }
        let user = inner.private_users.get_mut(&read.id).filter(|user| {
            user.kind == read.kind
                && user.reset_password_token.is_some()
                && user.reset_password_token == read.reset_password_token
        });
        let Some(user) = user else {
            return Ok(None);
        };
        user.password_hash = hash.to_string();
        user.password_salt = Some(salt.to_string());
        user.reset_password_token = None;
        user.reset_password_expires_at = None;
        user.magic_link_token = None;
        user.magic_link_expires_at = None;
        let theirs = inner.private_sessions.values_mut().filter(|session| {
            session.kind == read.kind && session.user_id == read.id && !session.is_revoked
        });
        for session in theirs {
            session.is_revoked = true;
            let reason = READER_PASSWORD_CHANGED.to_string();
            inner
                .private_session_end_reasons
                .insert(session.id.clone(), reason);
        }
        Ok(Some(user.clone()))
    }

    async fn upgrade_private_user_password_hash(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<Option<StoredPassword>, AuthError> {
        let mut inner = self.inner.write();
        if inner.is_account_store_down {
            let refusal = "The password could not be stored again.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let user = inner.private_users.get_mut(user_id);
        let Some(user) = user.filter(|user| user.kind == kind) else {
            return Ok(None);
        };
        if user.password_hash == stored_hash && user.password_salt.as_deref() == stored_salt {
            user.password_hash = hash.to_string();
            user.password_salt = Some(salt.to_string());
        }
        Ok(Some(user.stored_password()))
    }

    async fn create_private_session(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
    ) -> Result<PrivateSessionRecord, AuthError> {
        self.create_private_session_with_sso(kind, resource_id, user_id, None)
            .await
    }

    async fn create_private_session_with_sso(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
        sso_binding: Option<PrivateSsoBinding>,
    ) -> Result<PrivateSessionRecord, AuthError> {
        let now = Utc::now();
        let rec = PrivateSessionRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            resource_id: resource_id.to_string(),
            user_id: user_id.to_string(),
            refresh_token: generate_opaque_token(),
            created_at: now,
            expires_at: now + ChronoDuration::days(30),
            is_revoked: false,
            sso_binding,
        };
        self.inner
            .write()
            .private_sessions
            .insert(rec.id.clone(), rec.clone());
        Ok(rec)
    }

    async fn create_private_session_with_options(
        &self,
        input: CreatePrivateSessionInput,
    ) -> Result<PrivateSessionRecord, AuthError> {
        let (kind, user_id) = (input.kind, &input.user_id);
        if let Some(read) = input.password_read {
            let found = self.find_private_user_by_id(kind, user_id).await?;
            if found.is_none_or(|user| user.stored_password() != read) {
                return Err(password_changed_meanwhile());
            }
        }
        let resource_id = &input.resource_id;
        self.create_private_session_with_sso(kind, resource_id, user_id, input.sso_binding)
            .await
    }

    async fn is_private_sign_in_sso_valid(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        sso_binding: Option<&PrivateSsoBinding>,
        issued_at: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        let inner = self.inner.read();
        Ok(Self::is_private_sign_in_sso_valid_inner(
            &inner,
            kind,
            resource_id,
            sso_binding,
            issued_at,
        ))
    }

    async fn find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let mut inner = self.inner.write();
        let found_id = inner
            .private_sessions
            .values()
            .find(|s| {
                s.kind == kind
                    && !s.is_revoked
                    && names_session(refresh_token, &s.refresh_token, s.expires_at)
            })
            .map(|s| s.id.clone());
        let Some(id) = found_id else {
            return Ok(None);
        };
        let valid = inner
            .private_sessions
            .get(&id)
            .is_some_and(|s| Self::is_private_session_sso_valid(&inner, s));
        if !valid {
            if let Some(session) = inner.private_sessions.get_mut(&id) {
                session.is_revoked = true;
            }
            inner.private_session_end_reasons.insert(
                id,
                "SSO provider disabled, ended, or SSO required".to_string(),
            );
            return Ok(None);
        }
        Ok(inner.private_sessions.get(&id).cloned())
    }

    async fn renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        refresh_token: &str,
        _client: &PrivateSessionClient,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let renewed = successor_of_refresh_token(refresh_token, WORKED_OUT_WITH);
        let mut inner = self.inner.write();
        let valid = inner
            .private_sessions
            .get(session_id)
            .filter(|s| s.kind == kind && !s.is_revoked)
            .is_some_and(|s| Self::is_private_session_sso_valid(&inner, s));
        if !valid {
            if let Some(session) = inner
                .private_sessions
                .get_mut(session_id)
                .filter(|s| s.kind == kind && !s.is_revoked)
            {
                session.is_revoked = true;
                inner.private_session_end_reasons.insert(
                    session_id.to_string(),
                    "SSO provider disabled, ended, or SSO required".to_string(),
                );
            }
            return Ok(None);
        }
        let live = inner.private_sessions.get_mut(session_id).filter(|s| {
            s.kind == kind
                && !s.is_revoked
                && names_session(refresh_token, &s.refresh_token, s.expires_at)
        });
        Ok(live.map(|session| {
            let is_rotation = session.refresh_token == refresh_token;
            session.refresh_token = renewed;
            if is_rotation {
                session.expires_at = Utc::now() + ChronoDuration::days(30);
            }
            session.clone()
        }))
    }

    async fn end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError> {
        let mut inner = self.inner.write();
        if inner
            .private_sessions
            .get_mut(session_id)
            .filter(|s| s.kind == kind)
            .map(|s| s.is_revoked = true)
            .is_some()
        {
            inner
                .private_session_end_reasons
                .insert(session_id.to_string(), reason.to_string());
        }
        Ok(())
    }

    async fn revoke_private_session(
        &self,
        session_id: &str,
        _signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError> {
        let mut inner = self.inner.write();
        if inner.is_session_revocation_down {
            return Err(AuthError::ServiceUnavailable(
                "The session could not be revoked.".to_string(),
            ));
        }
        let session = inner.private_sessions.get_mut(session_id);
        let Some(session) = session.filter(|session| !session.is_revoked) else {
            return Ok(false);
        };
        session.is_revoked = true;
        Ok(true)
    }
}
