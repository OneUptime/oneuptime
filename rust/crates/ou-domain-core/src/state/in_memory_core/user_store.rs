use super::super::*;
use super::InMemoryCoreStore;

#[async_trait]
impl UserStore for InMemoryCoreStore {
    async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .users
            .get(&user_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError> {
        Ok(self.inner.read().users.values().cloned().collect())
    }

    async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .users
            .insert(user.id.to_ascii_lowercase(), user);
        Ok(())
    }

    /// Nothing waits here: an account's record has no place for another address.
    async fn end_waiting_email_change(&self, _user_id: &str) -> Result<(), DomainError> {
        Ok(())
    }

    async fn find_totp_authenticator(
        &self,
        authenticator_id: &str,
    ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError> {
        let inner = self.inner.read();
        let found = inner.users.values().find_map(|user| {
            let mut apps = user.totp_authenticators.iter();
            let app = apps.find(|app| app.id.eq_ignore_ascii_case(authenticator_id))?;
            Some((user.clone(), app.clone()))
        });
        Ok(found)
    }

    async fn consume_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<bool, DomainError> {
        let mut inner = self.inner.write();
        let Some(user) = inner.users.get_mut(&user_id.to_ascii_lowercase()) else {
            return Ok(false);
        };
        let before = user.backup_code_hashes.len();
        user.backup_code_hashes.retain(|hash| hash != code_hash);
        Ok(user.backup_code_hashes.len() < before)
    }

    async fn set_webauthn_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        let keys = inner
            .users
            .get_mut(&user_id.to_ascii_lowercase())
            .map(|user| user.webauthn_credentials.iter_mut());
        for key in keys.into_iter().flatten() {
            if key.id == credential_id {
                key.counter = counter;
            }
        }
        Ok(())
    }

    async fn revoke_live_session(
        &self,
        _user_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .revoked_sessions
            .insert(session_id.to_ascii_lowercase()))
    }

    async fn count_people_with_sessions_without_sso(&self) -> Result<usize, DomainError> {
        Ok(self
            .inner
            .read()
            .users
            .values()
            .filter(|u| !u.is_master_admin && u.sessions_without_sso > 0)
            .count())
    }

    async fn end_sessions_without_sso(&self) -> Result<u32, DomainError> {
        let mut inner = self.inner.write();
        let mut ended = 0u32;
        for user in inner.users.values_mut() {
            if !user.is_master_admin && user.sessions_without_sso > 0 {
                ended = ended.saturating_add(user.sessions_without_sso);
                user.sessions_without_sso = 0;
            }
        }
        Ok(ended)
    }

    async fn end_user_sessions_without_sso(&self, user_id: &str) -> Result<u32, DomainError> {
        let mut inner = self.inner.write();
        let Some(user) = inner.users.get_mut(&user_id.trim().to_ascii_lowercase()) else {
            return Ok(0);
        };
        let ended = user.sessions_without_sso;
        user.sessions_without_sso = 0;
        Ok(ended)
    }

    async fn count_people_with_saved_sign_in_settings(&self) -> Result<usize, DomainError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        Ok(self
            .inner
            .read()
            .users
            .values()
            .filter(|u| {
                !u.is_master_admin && crate::sign_in_clearing::has_anything_saved(u, now_ms)
            })
            .count())
    }

    async fn list_user_ids_with_saved_sign_in_settings(&self) -> Result<Vec<String>, DomainError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut ids: Vec<String> = self
            .inner
            .read()
            .users
            .values()
            .filter(|u| {
                !u.is_master_admin && crate::sign_in_clearing::has_anything_saved(u, now_ms)
            })
            .map(|u| u.id.clone())
            .collect();
        ids.sort();
        Ok(ids)
    }

    async fn rehash_password(
        &self,
        user_id: &str,
        rehash: PasswordRehash<'_>,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        let user = inner.users.get_mut(&user_id.to_ascii_lowercase());
        let as_read = user.filter(|user| {
            user.password_hash.as_deref() == Some(rehash.read_hash)
                && user.password_salt.as_deref() == rehash.read_salt
        });
        if let Some(user) = as_read {
            user.password_hash = Some(rehash.hash.to_string());
            user.password_salt = Some(rehash.salt.to_string());
            user.is_password_generated = false;
        }
        Ok(())
    }

    /// No rotation is kept here: there is no list to take a password off.
    async fn mark_password_presented(&self, _user_id: &str) {}

    async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .api_keys
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .api_keys
            .insert(key.id.to_ascii_lowercase(), key);
        Ok(())
    }

    async fn api_key_allow_rows(
        &self,
        api_key_id: &str,
        project_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>, DomainError> {
        let inner = self.inner.read();
        let of_project = inner
            .api_keys
            .get(&api_key_id.to_ascii_lowercase())
            .is_some_and(|key| key.project_id.eq_ignore_ascii_case(project_id));
        if !of_project {
            return Ok(Vec::new());
        }
        Ok(inner
            .api_key_allow_rows
            .get(&api_key_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DomainError> {
        let needle = email.trim().to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.email.trim().to_ascii_lowercase() == needle)
            .cloned())
    }

    async fn revoke_all_user_sessions(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<u32, DomainError> {
        let key = user_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        inner
            .revoked_all_sessions
            .entry(key.clone())
            .or_default()
            .push(reason.to_string());
        let ended = if let Some(user) = inner.users.get_mut(&key) {
            let prev = user.sessions_without_sso;
            user.sessions_without_sso = 0;
            prev
        } else {
            0
        };
        Ok(ended)
    }

    async fn save_registration_token(
        &self,
        user_id: &str,
        email: &str,
        token: &str,
        expires_at_ms: i64,
    ) -> Result<(), DomainError> {
        self.inner.write().registration_tokens.insert(
            token.to_string(),
            (
                user_id.to_ascii_lowercase(),
                email.trim().to_ascii_lowercase(),
                expires_at_ms,
            ),
        );
        Ok(())
    }

    async fn reduce_routine_emails_for_project(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, DomainError> {
        let mut inner = self.inner.write();
        inner.reduced_routine_emails.insert((
            project_id.to_ascii_lowercase(),
            user_id.to_ascii_lowercase(),
        ));
        if let Some(user) = inner.users.get_mut(&user_id.to_ascii_lowercase()) {
            user.reduce_routine_emails = true;
        }
        Ok(33)
    }
}
