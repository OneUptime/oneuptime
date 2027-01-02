//! In-memory `IdentityStore` state struct and test/seed helpers.

use super::*;
use crate::server_sending::ServerEmailConfig;
use crate::sso_consent::AskedConsent;
use ou_config::EnvSource;
use parking_lot::RwLock;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

// ============================================================================
// In-Memory Test Store (for Unit & Integration Tests)
// ============================================================================

#[derive(Debug, Default, Clone)]
pub(super) struct InMemoryInvitationMeta {
    pub(super) inviter_user_id: Option<String>,
    pub(super) invitee_name: Option<String>,
    pub(super) seq: u64,
}

/// One of an account's backup codes (`UserTwoFactorBackupCode`), kept as its
/// digest ([`crate::crypto_tokens::hash_backup_code`]).
#[derive(Clone)]
pub(super) struct BackupCodeRecord {
    pub(super) user_id: String,
    pub(super) code_hash: String,
    pub(super) used_at: Option<DateTime<Utc>>,
}

/// A consent to sign in through a project's provider: one that was given, or the link that asks
/// for it.
#[derive(Clone)]
pub(super) struct ConsentRow {
    /// What it is about. Once it is given, `asked_at` is when.
    pub(super) asked: AskedConsent,
    /// Whether it was given past the second step, once it is given.
    pub(super) given: Option<bool>,
}

#[derive(Default)]
pub(super) struct MemState {
    pub(super) settings: GlobalAuthSettings,
    pub(super) users: HashMap<String, UserRecord>,
    pub(super) sessions: HashMap<String, UserSessionRecord>,
    /// Why each ended session was ended (`revokedReason`).
    pub(super) session_end_reasons: HashMap<String, String>,
    pub(super) webauthn: Vec<StoredWebAuthnCredential>,
    pub(super) totp_authenticators: Vec<TotpAuthenticatorRecord>,
    pub(super) backup_codes: Vec<BackupCodeRecord>,
    pub(super) invitations: HashMap<String, InvitationRecord>,
    pub(super) invitation_meta: HashMap<String, InMemoryInvitationMeta>,
    pub(super) invitation_seq: u64,
    pub(super) email_verification_tokens: HashMap<String, EmailVerificationTokenRecord>,
    pub(super) saml_providers: HashMap<String, SamlProviderConfig>,
    pub(super) oidc_providers: HashMap<String, OidcProviderConfig>,
    pub(super) oidc_name_claims: HashMap<String, String>,
    /// Global providers that reach only the projects they are attached to.
    pub(super) kept_to_attached_projects: HashSet<String>,
    /// The provider each project's people sign in through, by lowercase ID.
    pub(super) required_providers: HashMap<String, String>,
    /// Projects' domains, oldest first.
    pub(super) sso_domains: Vec<SsoDomainRecord>,
    /// Projects' names, by lowercase ID.
    pub(super) project_names: HashMap<String, String>,
    pub(super) sso_bindings: HashMap<(String, String), String>,
    pub(super) sso_consents: Vec<ConsentRow>,
    pub(super) project_teams: HashMap<String, HashSet<String>>,
    pub(super) project_members: HashMap<String, HashSet<String>>,
    pub(super) project_seat_limits: HashMap<String, usize>,
    pub(super) is_billing_enabled: bool,
    pub(super) projects_managing_sign_in_with_sso: HashSet<String>,
    /// Projects a master admin has blocked, by lowercase ID.
    pub(super) blocked_projects: HashSet<String>,
    pub(super) resellers: HashMap<String, ResellerRecord>,
    pub(super) private_resources: HashMap<(PrivateResourceKind, String), PrivateResourceDetails>,
    pub(super) private_users: HashMap<String, PrivateUserRecord>,
    pub(super) private_sessions: HashMap<String, PrivateSessionRecord>,
    pub(super) private_session_end_reasons: HashMap<String, String>,
    pub(super) provider_sign_ins_ended_at: HashMap<String, DateTime<Utc>>,
    pub(super) user_attributions: HashMap<String, SignUpAttribution>,
    pub(super) user_signup_profiles: HashMap<String, SignUpProfile>,
    pub(super) pending_email_changes: HashMap<String, String>,
    /// The accounts whose address nobody has proved (`isEmailUnproved`).
    pub(super) unproved_addresses: HashSet<String>,
    pub(super) email_verified_events: Vec<String>,
    pub(super) server_email_config: Option<ServerEmailConfig>,
    pub(super) environment: EnvSource,
    pub(super) is_session_revocation_down: bool,
    pub(super) is_account_store_down: bool,
    pub(super) is_backup_code_store_down: bool,
    pub(super) is_signup_profile_store_down: bool,
    pub(super) is_invitation_accept_down: bool,
    pub(super) is_server_email_config_down: bool,
    pub(super) is_webauthn_counter_miss: bool,
}

/// Saves `user` as it is: nothing where another account has the address, which is unique in
/// PostgreSQL.
pub(super) fn save_account(
    state: &mut MemState,
    mut user: UserRecord,
) -> Result<UserRecord, AuthError> {
    if state.is_account_store_down {
        let refusal = "The account could not be saved.".to_string();
        return Err(AuthError::ServiceUnavailable(refusal));
    }
    user.email = user.email.trim().to_ascii_lowercase();
    let mut others = state.users.values().filter(|kept| kept.id != user.id);
    if others.any(|kept| kept.email == user.email) {
        let refusal = "Another account has this address.".to_string();
        return Err(AuthError::BadData(refusal));
    }
    state.users.insert(user.id.clone(), user.clone());
    Ok(user)
}

/// Saves `user` as a new account, with the visitor attribution its sign-up
/// carried.
pub(super) fn insert_account(
    state: &mut MemState,
    user: UserRecord,
    attribution: Option<&SignUpAttribution>,
) -> Result<UserRecord, AuthError> {
    let user = save_account(state, user)?;
    if user.starts_with_unproved_address() {
        state.unproved_addresses.insert(user.id.clone());
    }
    if let Some(attr) = attribution.filter(|a| a.has_stored_values()) {
        state
            .user_attributions
            .insert(user.id.clone(), attr.clone());
    }
    Ok(user)
}

/// Writes what `changed` changes of the account `read`, and nothing else.
pub(super) fn write_account(
    state: &mut MemState,
    read: &UserRecord,
    changed: &UserRecord,
) -> Result<(), AuthError> {
    if state.is_account_store_down {
        let refusal = "The account could not be saved.".to_string();
        return Err(AuthError::ServiceUnavailable(refusal));
    }
    if let Some(kept) = state.users.get_mut(&read.id) {
        macro_rules! write_changed {
            ($($field:ident),+ $(,)?) => {$(
                if read.$field != changed.$field {
                    kept.$field = changed.$field.clone();
                }
            )+};
        }
        write_changed!(
            email,
            name,
            timezone,
            clock_format,
            language,
            profile_pic_id,
            password_hash,
            password_salt,
            is_password_generated,
            is_email_verified,
            is_blocked,
            is_master_admin,
            enable_two_factor_auth,
            reset_password_token,
            reset_password_expires_at,
            magic_link_token,
            magic_link_expires_at,
        );
    }
    if read.password_hash != changed.password_hash {
        state.pending_email_changes.remove(&read.id);
    }
    if changed.is_email_verified && !read.is_email_verified {
        state.unproved_addresses.remove(&read.id);
    }
    if changed.enable_two_factor_auth && !read.enable_two_factor_auth {
        state.end_consents_of(&read.id);
    }
    if changed.is_email_verified && !(read.is_email_verified && read.email == changed.email) {
        state.email_verified_events.push(read.id.clone());
    }
    Ok(())
}

/// Removes what else than its password and its sessions opens the account `user_id`, but for the
/// authenticator app `own_app`.
pub(super) fn remove_other_ways_in(state: &mut MemState, user_id: &str, own_app: Option<&str>) {
    state.webauthn.retain(|key| key.user_id != user_id);
    state
        .totp_authenticators
        .retain(|app| app.user_id != user_id || Some(app.id.as_str()) == own_app);
    state.backup_codes.retain(|code| code.user_id != user_id);
}

/// Removes the backup codes of the account `user_id` while it has no second step, for the caller to
/// give it one.
pub(super) fn end_codes_before_first_step(state: &mut MemState, user_id: &str) {
    let mut apps = state.totp_authenticators.iter();
    let has_app = apps.any(|app| app.user_id == user_id && app.is_verified);
    if !has_app && state.webauthn.iter().all(|key| key.user_id != user_id) {
        state.backup_codes.retain(|code| code.user_id != user_id);
    }
}

/// Thread-safe in-memory `IdentityStore` test implementation (production servers use
/// `PgIdentityStore`).
#[derive(Default, Clone)]
pub struct InMemoryIdentityStore {
    pub(super) inner: Arc<RwLock<MemState>>,
}

/// The store holds every account's secrets, and keys some records by their
/// tokens: printing it shows only how much it holds.
impl std::fmt::Debug for InMemoryIdentityStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.inner.read();
        f.debug_struct("InMemoryIdentityStore")
            .field("users", &state.users.len())
            .field("sessions", &state.sessions.len())
            .field("invitations", &state.invitations.len())
            .finish_non_exhaustive()
    }
}

impl MemState {
    pub(super) fn is_blocked(&self, project_id: &str) -> bool {
        let project = project_id.to_ascii_lowercase();
        self.blocked_projects.contains(&project)
    }

    pub(super) fn end_consents_of(&mut self, user_id: &str) {
        self.sso_consents.retain(|row| row.asked.user_id != user_id);
    }
}

impl InMemoryIdentityStore {
    /// Creates an empty in-memory identity store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `signInsEndedAt` on an in-memory SAML or OIDC provider for private SSO tests.
    pub fn set_provider_sign_ins_ended_at(&self, provider_id: &str, ended_at: DateTime<Utc>) {
        self.inner
            .write()
            .provider_sign_ins_ended_at
            .insert(provider_id.to_string(), ended_at);
    }

    pub(super) fn is_private_sign_in_sso_valid_inner(
        inner: &MemState,
        kind: PrivateResourceKind,
        resource_id: &str,
        sso_binding: Option<&PrivateSsoBinding>,
        issued_at: DateTime<Utc>,
    ) -> bool {
        match sso_binding {
            Some(binding) => {
                let enabled = match binding.method {
                    PrivateSsoMethod::Saml => inner
                        .saml_providers
                        .get(&binding.provider_id)
                        .is_some_and(|p| {
                            p.is_enabled && p.owner_id.as_deref() == Some(resource_id)
                        }),
                    PrivateSsoMethod::Oidc => inner
                        .oidc_providers
                        .get(&binding.provider_id)
                        .is_some_and(|p| {
                            p.is_enabled && p.owner_id.as_deref() == Some(resource_id)
                        }),
                };
                if !enabled {
                    return false;
                }
                if let Some(&ended_at) = inner.provider_sign_ins_ended_at.get(&binding.provider_id)
                {
                    if ended_at > issued_at {
                        return false;
                    }
                }
                true
            }
            None => {
                if let Some(details) = inner
                    .private_resources
                    .get(&(kind, resource_id.to_string()))
                {
                    if !details.config.allow_password_sign_in {
                        return false;
                    }
                }
                true
            }
        }
    }

    pub(super) fn is_private_session_sso_valid(
        inner: &MemState,
        session: &PrivateSessionRecord,
    ) -> bool {
        Self::is_private_sign_in_sso_valid_inner(
            inner,
            session.kind,
            &session.resource_id,
            session.sso_binding.as_ref(),
            session.created_at,
        )
    }

    /// Updates global auth settings.
    pub fn set_global_settings(&self, settings: GlobalAuthSettings) {
        self.inner.write().settings = settings;
    }

    /// Configures server email settings (`GlobalConfig` email columns) for
    /// `ServerSendingStatus` checks (`#13938`, `#13904`).
    pub fn set_server_email_config(&self, config: Option<ServerEmailConfig>) {
        self.inner.write().server_email_config = config;
    }

    /// Reads how the server sends email from `environment` first, as `PgIdentityStore` does.
    pub fn set_environment(&self, environment: EnvSource) {
        self.inner.write().environment = environment;
    }

    /// Whether the server bills its projects, and so holds them to their seat limits.
    pub fn set_billing_enabled(&self, is_billing_enabled: bool) {
        self.inner.write().is_billing_enabled = is_billing_enabled;
    }

    /// Registers a project's valid team IDs and optional seat limit.
    pub fn seed_project(&self, project_id: &str, team_ids: Vec<String>, seat_limit: Option<usize>) {
        let mut guard = self.inner.write();
        guard.project_teams.insert(
            project_id.to_string(),
            team_ids
                .into_iter()
                .map(|t| t.to_ascii_lowercase())
                .collect(),
        );
        if let Some(lim) = seat_limit {
            guard
                .project_seat_limits
                .insert(project_id.to_string(), lim);
        }
    }

    /// Seeds a SAML provider.
    pub fn seed_saml_provider(&self, provider: SamlProviderConfig) {
        self.inner
            .write()
            .saml_providers
            .insert(provider.id.clone(), provider);
    }

    /// Keeps a project's domain, after the ones kept before it.
    pub fn seed_sso_domain(&self, record: SsoDomainRecord) {
        self.inner.write().sso_domains.push(record);
    }

    /// Names a project.
    pub fn name_project(&self, project_id: &str, name: &str) {
        self.inner
            .write()
            .project_names
            .insert(project_id.to_ascii_lowercase(), name.to_string());
    }

    /// Keeps a global provider to the projects it is attached to.
    pub fn keep_to_attached_projects(&self, provider_id: &str) {
        self.inner
            .write()
            .kept_to_attached_projects
            .insert(provider_id.to_string());
    }

    /// Has `project_id`'s people sign in through `provider_id`.
    pub fn require_provider(&self, project_id: &str, provider_id: &str) {
        self.inner
            .write()
            .required_providers
            .insert(project_id.to_ascii_lowercase(), provider_id.to_string());
    }

    /// Sets the configured `nameClaimName` for an OIDC provider in tests (`#14488` Finding 16).
    pub fn set_oidc_name_claim(&self, provider_id: impl Into<String>, claim: impl Into<String>) {
        self.inner
            .write()
            .oidc_name_claims
            .insert(provider_id.into(), claim.into());
    }

    /// Seeds an OIDC provider.
    pub fn seed_oidc_provider(&self, provider: OidcProviderConfig) {
        self.inner
            .write()
            .oidc_providers
            .insert(provider.id.clone(), provider);
    }

    /// Makes `project_id` require single sign-on and manage its people's
    /// sign-in with it.
    pub fn seed_project_managing_sign_in_with_sso(&self, project_id: &str) {
        self.inner
            .write()
            .projects_managing_sign_in_with_sso
            .insert(project_id.to_ascii_lowercase());
    }

    /// Blocks `project_id` as a master admin does, or unblocks it.
    pub fn set_project_blocked(&self, project_id: &str, is_blocked: bool) {
        let project = project_id.to_ascii_lowercase();
        let blocked = &mut self.inner.write().blocked_projects;
        if is_blocked {
            blocked.insert(project);
        } else {
            blocked.remove(&project);
        }
    }

    /// Seeds a team invitation.
    pub fn seed_invitation(&self, invitation: InvitationRecord) {
        self.seed_invitation_with_details(invitation, None, None);
    }

    /// Seeds a team invitation with optional inviter user ID and invitee name
    /// (`TeamMember.createdByUserId`, `TeamMember.inviteeName`, #13904).
    pub fn seed_invitation_with_details(
        &self,
        invitation: InvitationRecord,
        inviter_user_id: Option<String>,
        invitee_name: Option<String>,
    ) {
        let mut guard = self.inner.write();
        guard.invitation_seq = guard.invitation_seq.saturating_add(1);
        let seq = guard.invitation_seq;
        let token = invitation.token.clone();
        guard.invitations.insert(token.clone(), invitation);
        guard.invitation_meta.insert(
            token,
            InMemoryInvitationMeta {
                inviter_user_id,
                invitee_name,
                seq,
            },
        );
    }

    /// Seeds a reseller account.
    pub fn seed_reseller(&self, id: &str, username: &str, password: &str) {
        self.inner.write().resellers.insert(
            id.to_string(),
            ResellerRecord {
                id: id.to_string(),
                username: username.to_string(),
                password: password.to_string(),
            },
        );
    }

    /// Seeds a StatusPage, Dashboard, or Form private-access resource.
    pub fn seed_private_resource(&self, cfg: PrivateResourceConfig) {
        self.seed_private_resource_details(PrivateResourceDetails {
            config: cfg,
            is_archived: false,
            has_master_password: false,
            ip_allowlist: Vec::new(),
            logo_url: None,
            smtp_config_id: None,
        });
    }

    /// Seeds a StatusPage, Dashboard, or Form private-access resource with
    /// full archived, master-password, logo, and custom SMTP metadata (#13939).
    pub fn seed_private_resource_details(&self, details: PrivateResourceDetails) {
        let mut inner = self.inner.write();
        // Its project is one of the server's.
        inner
            .project_teams
            .entry(details.config.project_id.clone())
            .or_default();
        inner.private_resources.insert(
            (details.config.kind, details.config.resource_id.clone()),
            details,
        );
    }

    /// Makes revoking a session fail until turned off again, as a database
    /// that is down would (for tests of what a failed sign-out answers).
    pub fn simulate_session_revocation_outage(&self, is_down: bool) {
        self.inner.write().is_session_revocation_down = is_down;
    }

    /// Makes saving an account, or a link mailed to it, fail until turned off
    /// again, as a database that is down would (for tests of work that
    /// cannot save one).
    pub fn simulate_account_store_outage(&self, is_down: bool) {
        self.inner.write().is_account_store_down = is_down;
    }

    /// Makes counting an account's backup codes fail until turned off again
    /// (for tests of what is answered without the count).
    pub fn simulate_backup_code_outage(&self, is_down: bool) {
        self.inner.write().is_backup_code_store_down = is_down;
    }

    /// Makes saving an account's sign-up profile fail until turned off again.
    pub fn simulate_signup_profile_outage(&self, is_down: bool) {
        self.inner.write().is_signup_profile_store_down = is_down;
    }

    /// Makes accepting pending project invitations fail until turned off again.
    pub fn simulate_invitation_accept_outage(&self, is_down: bool) {
        self.inner.write().is_invitation_accept_down = is_down;
    }

    /// Makes reading the server's email settings fail until turned off again.
    pub fn simulate_server_email_config_outage(&self, is_down: bool) {
        self.inner.write().is_server_email_config_down = is_down;
    }

    /// Makes `set_webauthn_counter` return `Ok(false)` until turned off again
    /// (simulating concurrent key deletion or a counter race).
    pub fn simulate_webauthn_counter_miss(&self, is_missing: bool) {
        self.inner.write().is_webauthn_counter_miss = is_missing;
    }

    /// Removes an account and nothing else that names it (for tests of
    /// what is left behind by an account that is gone).
    pub fn remove_user(&self, user_id: &str) {
        self.inner.write().users.remove(user_id);
    }

    /// Removes a private user and nothing else that names them (for tests
    /// of what is left behind by a person who is gone).
    pub fn remove_private_user(&self, user_id: &str) {
        self.inner.write().private_users.remove(user_id);
    }

    /// Marks an existing session as recently re-authenticated (for WebAuthn registration tests).
    pub fn mark_session_reauthenticated(&self, session_id: &str) {
        if let Some(s) = self.inner.write().sessions.get_mut(session_id) {
            s.reauthenticated_at = Some(Utc::now());
        }
    }

    /// Moves session `session_id`'s times to `times` (for tests of
    /// sessions that have lasted).
    pub fn set_session_times(&self, session_id: &str, times: &SessionTimes) {
        let mut inner = self.inner.write();
        inner
            .sessions
            .entry(session_id.to_string())
            .and_modify(|s| {
                s.created_at = times.signed_in_at;
                s.last_active_at = times.last_active_at;
                s.refresh_token_expires_at = times.refresh_token_expires_at;
            });
    }

    /// Moves private session `session_id`'s expiry to `expires_at`.
    pub fn set_private_session_expiry(&self, session_id: &str, expires_at: DateTime<Utc>) {
        let mut inner = self.inner.write();
        inner
            .private_sessions
            .entry(session_id.to_string())
            .and_modify(|s| s.expires_at = expires_at);
    }

    /// The columns of `User` that hold something of `user_id`'s sign-up: where they came from, and
    /// what they said of their company.
    pub fn kept_of_sign_up(&self, user_id: &str) -> Value {
        let inner = self.inner.read();
        let attribution = inner.user_attributions.get(user_id);
        let parts = [
            json!(attribution.map(|kept| &kept.utm)),
            json!({
                "clickIds": attribution.map(|kept| &kept.click_ids),
                "firstTouchAttribution": attribution.map(|kept| &kept.first_touch),
            }),
            json!(inner.user_signup_profiles.get(user_id)),
        ];
        let columns = parts.iter().filter_map(Value::as_object).flatten();
        let kept = columns.filter(|(_, value)| !value.is_null());
        kept.map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    /// The accounts whose address became verified, in that order.
    pub fn email_verified_events(&self) -> Vec<String> {
        self.inner.read().email_verified_events.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[tokio::test]
    async fn private_session_sso_validity_and_oidc_name_claim_in_memory(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryIdentityStore::new();
        store.set_oidc_name_claim("oidc-1", "preferred_username");
        assert_eq!(
            store.find_oidc_name_claim("oidc-1").await?.as_deref(),
            Some("preferred_username")
        );

        let sp_id = "sp-1";
        store.seed_private_resource(PrivateResourceConfig {
            kind: PrivateResourceKind::StatusPage,
            resource_id: sp_id.into(),
            project_id: "proj-1".into(),
            require_sign_in: true,
            allow_password_sign_in: false,
            allow_magic_link_sign_in: false,
            public_url: "https://status.example.com".into(),
            name: "Status".into(),
        });
        let pwd_sess = store
            .create_private_session(PrivateResourceKind::StatusPage, sp_id, "pu-1")
            .await?;
        assert!(store
            .find_live_private_session(PrivateResourceKind::StatusPage, &pwd_sess.refresh_token)
            .await?
            .is_none());

        let mut saml = SamlProviderConfig {
            id: "saml-1".into(),
            owner_id: Some(sp_id.into()),
            name: "Okta".into(),
            description: "Sign in with Okta".into(),
            is_enabled: true,
            sign_on_url: "https://idp.example/sso".into(),
            sign_out_url: None,
            sign_out_of_identity_provider: false,
            issuer_url: "https://idp.example".into(),
            public_certificate_pem: String::new(),
            signature_method: None,
            digest_method: None,
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            global_attachments: Vec::new(),
        };
        store.seed_saml_provider(saml.clone());
        let saml_sess = store
            .create_private_session_with_sso(
                PrivateResourceKind::StatusPage,
                sp_id,
                "pu-1",
                Some(PrivateSsoBinding {
                    method: PrivateSsoMethod::Saml,
                    provider_id: "saml-1".into(),
                }),
            )
            .await?;
        assert!(store
            .find_live_private_session(PrivateResourceKind::StatusPage, &saml_sess.refresh_token)
            .await?
            .is_some());
        store.set_provider_sign_ins_ended_at("saml-1", Utc::now() + Duration::seconds(60));
        assert!(store
            .find_live_private_session(PrivateResourceKind::StatusPage, &saml_sess.refresh_token)
            .await?
            .is_none());
        saml.is_enabled = false;
        store.seed_saml_provider(saml);
        assert!(store
            .find_live_private_session(PrivateResourceKind::StatusPage, &saml_sess.refresh_token)
            .await?
            .is_none());

        store.seed_oidc_provider(OidcProviderConfig {
            id: "oidc-1".into(),
            owner_id: Some(sp_id.into()),
            name: "Auth0".into(),
            description: "Sign in with Auth0".into(),
            is_enabled: true,
            discovery_url: "https://idp.example/.well-known/openid-configuration".into(),
            issuer_url: "https://idp.example".into(),
            authorization_endpoint: "https://idp.example/authorize".into(),
            client_id: "cid".into(),
            client_secret: "csec".into(),
            scopes: "openid email".into(),
            email_claim: "email".into(),
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            sign_out_of_identity_provider: false,
            global_attachments: Vec::new(),
        });
        let oidc_sess = store
            .create_private_session_with_sso(
                PrivateResourceKind::StatusPage,
                sp_id,
                "pu-1",
                Some(PrivateSsoBinding {
                    method: PrivateSsoMethod::Oidc,
                    provider_id: "oidc-1".into(),
                }),
            )
            .await?;
        assert!(store
            .find_live_private_session(PrivateResourceKind::StatusPage, &oidc_sess.refresh_token)
            .await?
            .is_some());
        Ok(())
    }
}
