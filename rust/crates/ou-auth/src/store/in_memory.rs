//! In-memory `IdentityStore` state struct and test/seed helpers.

use super::*;

// ============================================================================
// In-Memory Test Store (for Unit & Integration Tests)
// ============================================================================

#[derive(Debug, Default, Clone)]
pub(super) struct InMemoryInvitationMeta {
    pub(super) inviter_user_id: Option<String>,
    pub(super) invitee_name: Option<String>,
    pub(super) seq: u64,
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
    pub(super) sso_consents: HashSet<(String, String)>,
    pub(super) project_teams: HashMap<String, HashSet<String>>,
    pub(super) project_members: HashMap<String, HashSet<String>>,
    pub(super) project_seat_limits: HashMap<String, usize>,
    pub(super) projects_managing_sign_in_with_sso: HashSet<String>,
    pub(super) resellers: HashMap<String, ResellerRecord>,
    pub(super) private_resources: HashMap<(PrivateResourceKind, String), PrivateResourceDetails>,
    pub(super) private_users: HashMap<String, PrivateUserRecord>,
    pub(super) private_sessions: HashMap<String, PrivateSessionRecord>,
    pub(super) private_session_end_reasons: HashMap<String, String>,
    pub(super) provider_sign_ins_ended_at: HashMap<String, DateTime<Utc>>,
    pub(super) user_attributions: HashMap<String, SignUpAttribution>,
    pub(super) user_signup_profiles: HashMap<String, SignUpProfile>,
    pub(super) pending_email_changes: HashMap<String, String>,
    pub(super) email_verified_events: Vec<String>,
    pub(super) server_email_config: Option<ServerEmailConfig>,
    pub(super) is_session_revocation_down: bool,
    pub(super) is_account_store_down: bool,
    pub(super) is_backup_code_store_down: bool,
}

/// Saves `user` as a new account, with the visitor attribution its sign-up
/// carried.
pub(super) fn insert_account(
    state: &mut MemState,
    mut user: UserRecord,
    attribution: Option<&SignUpAttribution>,
) -> Result<UserRecord, AuthError> {
    if state.is_account_store_down {
        let refusal = "The account could not be saved.".to_string();
        return Err(AuthError::ServiceUnavailable(refusal));
    }
    user.email = user.email.trim().to_ascii_lowercase();
    state.users.insert(user.id.clone(), user.clone());
    if let Some(attr) = attribution.filter(|a| a.has_stored_values()) {
        state
            .user_attributions
            .insert(user.id.clone(), attr.clone());
    }
    Ok(user)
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

    pub(super) fn is_private_session_sso_valid(
        inner: &MemState,
        session: &PrivateSessionRecord,
    ) -> bool {
        match session.sso_binding.as_ref() {
            Some(binding) => {
                let enabled = match binding.method {
                    PrivateSsoMethod::Saml => inner
                        .saml_providers
                        .get(&binding.provider_id)
                        .is_some_and(|p| {
                            p.is_enabled
                                && p.owner_id.as_deref() == Some(session.resource_id.as_str())
                        }),
                    PrivateSsoMethod::Oidc => inner
                        .oidc_providers
                        .get(&binding.provider_id)
                        .is_some_and(|p| {
                            p.is_enabled
                                && p.owner_id.as_deref() == Some(session.resource_id.as_str())
                        }),
                };
                if !enabled {
                    return false;
                }
                if let Some(&ended_at) = inner.provider_sign_ins_ended_at.get(&binding.provider_id)
                {
                    if ended_at > session.created_at {
                        return false;
                    }
                }
                true
            }
            None => {
                if let Some(details) = inner
                    .private_resources
                    .get(&(session.kind, session.resource_id.clone()))
                {
                    if !details.config.allow_password_sign_in {
                        return false;
                    }
                }
                true
            }
        }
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

    /// Returns user IDs for which `on_email_verified` was invoked, in call order.
    pub fn email_verified_events(&self) -> Vec<String> {
        self.inner.read().email_verified_events.clone()
    }
}
