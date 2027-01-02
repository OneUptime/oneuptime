//! `IdentityStore` persistence trait and `SessionRenewal`.

use super::*;
use crate::account_mail::{JobOf, SpentBackupCode};
use crate::request_origin::SignedInFrom;
use crate::sso_consent::{AskedConsent, ConsentProvider, ProjectSsoConsent};
use ou_db_pg::job_with_record::JobWithRecord;

/// Pluggable persistence backend for all OneUptime Identity HTTP routers.
#[async_trait]
pub trait IdentityStore: Send + Sync + std::fmt::Debug {
    /// Reads global authentication settings (returns `Err` on simulated/real outage -> fail-closed!).
    async fn get_global_settings(&self) -> Result<GlobalAuthSettings, AuthError>;
    /// Whether this server's email channel is set up and able to send publicly
    /// (`ServerSendingStatus.canSendEmailPublicly`, #13938). An error when that cannot be
    /// read: a sign-up is not taken as proved because nothing could be asked.
    async fn can_send_email_publicly(&self) -> Result<bool, AuthError>;
    /// This installation's SAML signing key and its certificate (Node's
    /// `InstanceSamlSigningKeyService.getKeyPair`): the one stored, or one made and stored by
    /// whichever server asks first, so every server signs with the same key. `None` where no
    /// key can be kept.
    async fn instance_saml_signing_key(&self) -> Result<Option<SamlSigningKey>, AuthError> {
        Ok(None)
    }
    /// Whether this server's email channel is positively known to be not set up
    /// (`ServerSendingStatus.isEmailKnownNotSetUp`, #13938, #13904).
    async fn is_email_known_not_set_up(&self) -> Result<bool, AuthError>;
    /// Whether the server awaits its first account: it has neither an
    /// account nor a project (`UserService.isAwaitingFirstAccount`), so the
    /// next account to sign up becomes its admin.
    async fn is_awaiting_first_account(&self) -> Result<bool, AuthError>;
    /// Finds a user by case-insensitive email.
    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, AuthError>;
    /// Finds a user by UUID.
    async fn find_user_by_id(&self, user_id: &str) -> Result<Option<UserRecord>, AuthError>;
    /// Finds a user by reset-password token.
    async fn find_user_by_reset_token(&self, token: &str) -> Result<Option<UserRecord>, AuthError>;
    /// Finds a user by magic-link token.
    async fn find_user_by_magic_link_token(
        &self,
        token: &str,
    ) -> Result<Option<UserRecord>, AuthError>;
    /// Spends `user_id`'s sign-in link if it is still `token_hash` and works
    /// past `now`, and says whether it did: one conditional update, so two
    /// sign-ins racing with one link cannot both spend it (Node's
    /// `UserService.consumeMagicLinkToken`).
    async fn consume_magic_link_token(
        &self,
        user_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AuthError>;
    /// Saves a whole account: a new one. A route that changes one it read
    /// changes what it means to with [`IdentityStore::update_user`].
    async fn upsert_user(&self, user: UserRecord) -> Result<UserRecord, AuthError>;
    /// Writes what `changed` changes of the account `read`, and nothing else:
    /// whatever somebody changed since it was read - a block, an admin's
    /// right taken away, a new password - stays as they left it. Nothing is
    /// written for an account deleted since. When `changed` has a verified
    /// address that `read` had not, its owner gets with it, in every project they
    /// are in, what a member starts with ([`crate::member_set_up`]).
    async fn update_user(&self, read: &UserRecord, changed: &UserRecord) -> Result<(), AuthError>;
    /// [`IdentityStore::update_user`] of an account whose address nobody has proved
    /// ([`IdentityStore::is_address_unproved`]), also where it counts as verified from now on: the
    /// own provider of a project vouches for it.
    async fn update_unproved_user(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
    ) -> Result<(), AuthError>;
    /// Gives the account `read` its new password, written as [`IdentityStore::update_user`]
    /// writes it, and ends all its live sessions as a reset password ends them: both, or after
    /// an error neither. `spends` is the registration token that is spent with it; when that
    /// is spent already nothing is written, and the answer is `false`.
    async fn set_password_and_end_sessions(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        spends: Option<&str>,
    ) -> Result<bool, AuthError>;
    /// [`IdentityStore::set_password_and_end_sessions`] of a password no registration token is
    /// spent for, with `told` queued in the same write: the email that tells the account's owner.
    /// Returns `false` if a reset-password token was being consumed and had already been used or
    /// expired concurrently.
    async fn set_password_and_tell(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        _told: Option<&JobWithRecord>,
    ) -> Result<bool, AuthError> {
        self.set_password_and_end_sessions(read, changed, None)
            .await
    }
    /// Whether anybody has ever signed in to `user_id`'s account, a session that has ended
    /// since included.
    async fn has_been_signed_in_to(&self, user_id: &str) -> Result<bool, AuthError>;
    /// Whether the address of `user_id`'s account counts as verified although nobody has proved
    /// it: a server that could not email it a link signed it up, or only the own provider of a
    /// project vouched for it, which whoever signs up may have. Whoever has used the account since
    /// need not be who reads the mailbox. It ends with the first proof: a new password by an
    /// emailed link, a link that verifies the address or changes it, or one of the two below.
    async fn is_address_unproved(&self, user_id: &str) -> Result<bool, AuthError>;
    /// Notes that who uses `user_id`'s account reads the mailbox of its address.
    async fn note_address_proved(&self, user_id: &str) -> Result<(), AuthError>;
    /// Gives the account `read`, whose address nobody had proved, to who proves it now: writes
    /// what `changed` changes of it, as [`IdentityStore::update_user`] does, ends its sessions,
    /// and removes what else whoever used it may have added to sign in with: its passkeys,
    /// authenticator apps, backup codes and connected MCP clients. The app `own_app` stays, as who
    /// proves the address has just set it up. All of it, or nothing and `false` where somebody
    /// proved the address first.
    async fn give_to_owner_of_address(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        own_app: Option<&str>,
    ) -> Result<bool, AuthError>;
    /// Ends the live sessions of `user_id`'s account that were signed in to without single
    /// sign-on, and removes the MCP clients that were connected to it without.
    async fn end_sign_ins_without_sso(&self, user_id: &str) -> Result<(), AuthError>;
    /// Where the sessions kept of `user_id`'s account were signed in to from, those that have
    /// ended included: each device and place once.
    async fn signed_in_from(&self, user_id: &str) -> Result<Vec<SignedInFrom>, AuthError>;
    /// Saves the account a first sign-up makes while the server still has
    /// none (`runFirstMasterAdminElection`): asked again in the step that
    /// saves it, so of two first sign-ups at the same moment one makes the
    /// server's admin. `None`, with nothing saved, once there is one.
    async fn create_first_user(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<Option<UserRecord>, AuthError>;
    /// Creates a new user record and persists any sanitized visitor attribution
    /// columns (`utm*`, `gad*`, `clickIds`, `firstTouchAttribution`) (#14045). A verified address
    /// with a password that somebody chose is one that nobody proved
    /// ([`IdentityStore::is_address_unproved`]).
    async fn create_user_with_attribution(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<UserRecord, AuthError>;
    /// Persists the optional company/profile signup columns (`companyName`,
    /// `companyPhoneNumber`, `jobRole`, `companySize`, `referral`) on `User` (`#14490`).
    async fn update_user_signup_profile(
        &self,
        user_id: &str,
        profile: &SignUpProfile,
    ) -> Result<(), AuthError>;
    /// Reads `User.newUnverifiedTemporaryEmail` for `user_id`, if a pending email change exists.
    async fn find_user_pending_email_change(
        &self,
        user_id: &str,
    ) -> Result<Option<String>, AuthError>;
    /// Sets or clears `User.newUnverifiedTemporaryEmail` for `user_id`.
    async fn set_user_pending_email_change(
        &self,
        user_id: &str,
        pending_email: Option<&str>,
    ) -> Result<(), AuthError>;
    /// Completes a pending email change when `User.newUnverifiedTemporaryEmail` matches
    /// `new_email` (case-insensitive): moves `email` to `new_email`, clears
    /// `newUnverifiedTemporaryEmail`, sets `isEmailVerified = true`, and returns the account with
    /// what the address it left is told of it (`#14490` Finding 3). The reset and sign-in links
    /// sent to that address end with it. An address another account has is refused.
    async fn confirm_user_email_change(
        &self,
        user_id: &str,
        new_email: &str,
    ) -> Result<Option<ConfirmedEmailChange>, AuthError>;
    /// [`IdentityStore::confirm_user_email_change`], with the job that `told` gives of the change
    /// queued in the same write: the email that tells the address the account left.
    async fn confirm_user_email_change_and_tell(
        &self,
        user_id: &str,
        new_email: &str,
        _told: &JobOf<'_, ConfirmedEmailChange>,
    ) -> Result<Option<ConfirmedEmailChange>, AuthError> {
        self.confirm_user_email_change(user_id, new_email).await
    }
    /// Stores `user_id`'s password again as `hash` with `salt`, if it is still
    /// `stored_hash` with `stored_salt`, as Node's `verifyHashedColumnValue`
    /// stores a password proved under an old hash: one UPDATE that runs no
    /// hooks (`updateColumnsByIdWithoutHooks`), over only the hash and salt
    /// that were proved, null-safe (`expectedData`), leaving `updatedAt`
    /// (`skipUpdateDateColumn`) and `version` alone, and clearing
    /// `isPasswordGenerated` as every write of a password does. Answers the
    /// password the account has then: this one, or what somebody else stored
    /// meanwhile.
    async fn upgrade_password_hash(
        &self,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<Option<StoredPassword>, AuthError>;

    /// Creates a new active `UserSession`.
    async fn create_session(
        &self,
        user_id: &str,
        is_global_login: bool,
        user_agent: Option<String>,
        ip_address: Option<String>,
    ) -> Result<UserSessionRecord, AuthError>;
    /// Creates a new active `UserSession` with full device, IP, and sign-in metadata. Refused
    /// once the account has another password than the sign-in read, if `input` says which: whoever
    /// sets one ends the sessions there are, and either finds this one among them or comes first.
    async fn create_session_with_options(
        &self,
        input: CreateSessionInput,
    ) -> Result<UserSessionRecord, AuthError>;
    /// Finds a session by ID.
    async fn find_session_by_id(
        &self,
        session_id: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError>;
    /// The live session `refresh_token` names, expired or not
    /// (`UserSessionService.findActiveSessionByRefreshToken`). A token that a renewal replaced
    /// names it too until the one that replaced it has been renewed itself, for
    /// [`crate::crypto_tokens::REPLACED_REFRESH_TOKEN_HOURS`] at most.
    async fn find_live_session_by_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError>;
    /// Renews live session `session_id`, which `refresh_token` named, as `renewal` says
    /// (`renewSessionWithNewRefreshToken`): the refresh token that follows it
    /// ([`crate::crypto_tokens::successor_of_refresh_token`]), live for 30 days from now. `None`
    /// when the session is no longer live, or has another token since.
    async fn renew_session(
        &self,
        session_id: &str,
        refresh_token: &str,
        renewal: &SessionRenewal,
    ) -> Result<Option<UserSessionRecord>, AuthError>;
    /// Ends session `session_id` for `reason`, its person last active at
    /// `last_active_at` when that is known (`revokeSessionById`).
    async fn end_session(
        &self,
        session_id: &str,
        reason: &str,
        last_active_at: Option<DateTime<Utc>>,
    ) -> Result<(), AuthError>;
    /// Why the ended session `refresh_token` named was ended: its
    /// `revokedReason` (`getSessionLengthEndReason`).
    async fn session_end_reason(&self, refresh_token: &str) -> Result<Option<String>, AuthError>;
    /// Lists non-revoked sessions for `user_id`.
    async fn list_user_sessions(&self, user_id: &str) -> Result<Vec<UserSessionRecord>, AuthError>;
    /// Ends a live session (if owned by `user_id`, or whoever's it is when
    /// `user_id` is `None`), as a sign-out ends it; `false` when there was
    /// no such live session. `signed_out_from` is the address of the request
    /// that asked for it.
    async fn revoke_session(
        &self,
        session_id: &str,
        user_id: Option<&str>,
        signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError>;
    /// Ends all live sessions of `user_id` but `except_session_id`, as a
    /// sign-out from `signed_out_from` ends them.
    async fn revoke_other_sessions(
        &self,
        user_id: &str,
        except_session_id: &str,
        signed_out_from: Option<&str>,
    ) -> Result<usize, AuthError>;
    /// Keeps on session `session_id` the SAML sign-in that gave it.
    async fn record_session_saml_sign_in(
        &self,
        session_id: &str,
        sign_in: SamlSessionSignIn,
    ) -> Result<(), AuthError>;
    /// Keeps on session `session_id` what its OpenID Connect sign-in gave for the sign-out at
    /// the provider, its ID token encrypted where it is stored.
    async fn record_session_oidc_sign_in(
        &self,
        session_id: &str,
        sign_in: OidcSessionSignIn,
    ) -> Result<(), AuthError>;
    /// Forgets what session `session_id` kept for the sign-out at its identity provider, once
    /// the session has ended (`UserSessionService.forgetIdentityProviderSignOut`).
    async fn forget_identity_provider_sign_out(&self, session_id: &str) -> Result<(), AuthError>;

    /// The account's security keys and passkeys, newest first, as Node's
    /// `findBy` sorts them (`UserWebAuthn` where `userId` and `isVerified`).
    async fn list_webauthn_credentials(
        &self,
        user_id: &str,
    ) -> Result<Vec<StoredWebAuthnCredential>, AuthError>;
    /// Finds a WebAuthn credential by `credential_id`.
    async fn find_webauthn_credential_by_cred_id(
        &self,
        credential_id: &str,
    ) -> Result<Option<StoredWebAuthnCredential>, AuthError>;
    /// The account's authenticator apps, verified or not, newest first, as
    /// Node's `findBy` sorts them (`UserTotpAuth` where `userId`).
    async fn list_totp_authenticators(
        &self,
        user_id: &str,
    ) -> Result<Vec<TotpAuthenticatorRecord>, AuthError>;
    /// Saves an authenticator app: a new one, or one whose `is_verified` changed.
    async fn save_totp_authenticator(
        &self,
        authenticator: TotpAuthenticatorRecord,
    ) -> Result<(), AuthError>;
    /// Marks the authenticator app `id` of the account as verified, when it is still there: one
    /// that was removed since it was read stays removed. Says whether it was there.
    ///
    /// With the first app or key of an account, the backup codes from before it end: whoever made
    /// them knew the password alone, and they would sign in past the new second step.
    async fn confirm_totp_authenticator(&self, user_id: &str, id: &str) -> Result<bool, AuthError>;
    /// Removes the account's unverified authenticator apps but for the `kept` newest: all of them,
    /// with none kept, as a finished enrolment does (`UserTotpAuthService.deleteBy` where
    /// `isVerified: false`).
    async fn delete_unverified_totp_authenticators(
        &self,
        user_id: &str,
        kept: u32,
    ) -> Result<(), AuthError>;
    /// How many of the account's backup codes are unspent
    /// (`UserTwoFactorBackupCodeService.countUnusedForUser`).
    async fn count_unused_backup_codes(&self, user_id: &str) -> Result<usize, AuthError>;
    /// Keeps new backup codes, by their digests, for the account
    /// (`generateForUserIfNone`'s rows).
    async fn add_backup_codes(
        &self,
        user_id: &str,
        code_hashes: &[String],
    ) -> Result<(), AuthError>;
    /// Spends the unspent code whose digest is `code_hash`, once: `true` when
    /// this call spent it (`UserTwoFactorBackupCodeService.consumeCode`).
    async fn consume_backup_code(&self, user_id: &str, code_hash: &str) -> Result<bool, AuthError>;
    /// [`IdentityStore::consume_backup_code`], with the job that `told` gives of how many are left
    /// queued in the same write: the email that tells the account's owner. `None` when no code
    /// was spent.
    async fn spend_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
        _told: &JobOf<'_, usize>,
    ) -> Result<Option<SpentBackupCode>, AuthError> {
        if !self.consume_backup_code(user_id, code_hash).await? {
            return Ok(None);
        }
        let left = self.count_unused_backup_codes(user_id).await;
        if let Err(error) = &left {
            tracing::error!(%error, "Backup codes could not be counted, so their owner was not told that one was used.");
        }
        Ok(Some(SpentBackupCode { left: left.ok() }))
    }
    /// Keeps a key that was just registered. The account's first one ends the backup codes from
    /// before it, as [`Self::confirm_totp_authenticator`] says.
    async fn save_webauthn_credential(
        &self,
        cred: StoredWebAuthnCredential,
    ) -> Result<(), AuthError>;
    /// Keeps the sign count the key with this row id answered with, and changes nothing else of
    /// it. Whether the account still has the key.
    async fn set_webauthn_counter(&self, id: &str, counter: u32) -> Result<bool, AuthError>;

    /// Looks up a pending invitation by token.
    async fn find_invitation(&self, token: &str) -> Result<Option<InvitationRecord>, AuthError>;
    /// Marks an invitation accepted and adds `user_id` to its project/team.
    async fn accept_invitation(&self, token: &str, user_id: &str) -> Result<(), AuthError>;
    /// The invitations to `email`, in any case, not accepted yet: an
    /// account's `TeamMember` rows waiting for it, as this store keeps an
    /// invitation by the address it went to.
    async fn find_pending_invitations(
        &self,
        email: &str,
    ) -> Result<Vec<InvitationRecord>, AuthError>;
    /// Whether the single sign-on of `projects` manages the sign-in of somebody who is in them
    /// and in no other: each requires it and manages its people's sign-in with it
    /// (`Project.requireSsoForLogin` and `manageSignInWithSso`), and at least one is not
    /// blocked. A blocked project's providers sign nobody in, so it manages nobody's sign-in.
    async fn projects_manage_sign_in(&self, projects: &HashSet<String>) -> Result<bool, AuthError>;
    /// Projects `user_id` has joined (accepted invitations only) that have an
    /// enabled project SAML or OIDC provider, ordered by project name ascending,
    /// up to `limit` rows (`SsoSignInLinksEmail.findProjects`, #13904).
    async fn find_user_sso_projects(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<UserSsoProject>, AuthError>;
    /// Newest pending (else newest accepted) membership with a non-empty project
    /// name for an unclaimed account (`SignUpInvitationUtil.read`, #13904).
    async fn find_sign_up_invitation_details(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpInvitationDetails>, AuthError>;

    /// Stores a link emailed to an account (`EmailVerificationTokenService.create`).
    async fn save_email_verification_token(
        &self,
        record: EmailVerificationTokenRecord,
    ) -> Result<(), AuthError>;
    /// The emailed link carrying `token`, if one is stored.
    async fn find_email_verification_token(
        &self,
        token: &str,
    ) -> Result<Option<EmailVerificationTokenRecord>, AuthError>;
    /// When the account's links made at or after `since` were made, newest
    /// first, at most `limit`: the verification emails it was sent.
    async fn email_verification_send_times(
        &self,
        user_id: &str,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<DateTime<Utc>>, AuthError>;
    /// Deletes the emailed link carrying `token`: `true` only for the one call
    /// that deleted it (`deleteOneBy` answering 1).
    async fn delete_email_verification_token(&self, token: &str) -> Result<bool, AuthError>;

    /// The enabled providers of `protocol` that the projects which proved
    /// they own `domain` (in lowercase) named it for
    /// (`ProjectSsoDiscovery.findProviders`): each project once, where its
    /// oldest such domain row is, and each project's providers oldest first.
    async fn discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError>;

    /// Whether any project that is not blocked has an enabled SAML or OIDC provider
    /// (`SsoSignInMethods.hasProjectSsoProviders`).
    async fn has_enabled_project_sso_providers(&self) -> Result<bool, AuthError>;

    /// `project_id`'s name, while the project is there.
    async fn find_project_name(&self, project_id: &str) -> Result<Option<String>, AuthError>;

    /// How `project_id`'s people sign in, while the project is there
    /// (`ProjectService.getSignInRule`).
    async fn find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError>;

    /// The IDs of the enabled global providers that reach only the projects
    /// they are attached to (`restrictToAttachedProjects`).
    async fn list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError>;

    /// The projects a global provider (`"GlobalSSO"` or `"GlobalOIDC"`) is attached to with teams
    /// of another project, and how many of those each has.
    async fn teams_of_other_projects(
        &self,
        _provider_type: &str,
        _provider_id: &str,
    ) -> Result<Vec<(String, i64)>, AuthError> {
        Ok(Vec::new())
    }

    /// Lists enabled Global SAML & OIDC providers.
    async fn list_global_saml_providers(&self) -> Result<Vec<SamlProviderConfig>, AuthError>;
    async fn list_global_oidc_providers(&self) -> Result<Vec<OidcProviderConfig>, AuthError>;
    /// Lists enabled SAML & OIDC providers owned by `owner_id` (project, status page, dashboard, form),
    /// as anybody may see them, the first [`LIMIT_PER_PROJECT`](ou_wire::pagination::LIMIT_PER_PROJECT)
    /// by ID of each: none of a blocked project's.
    async fn list_scoped_saml_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<ListedProvider>, AuthError>;
    async fn list_scoped_oidc_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<ListedProvider>, AuthError>;
    /// Finds a single SAML provider by ID, to sign somebody in with: a blocked project's own sign
    /// nobody in, and is not found.
    async fn find_saml_provider(&self, id: &str) -> Result<Option<SamlProviderConfig>, AuthError>;
    /// Finds a single OIDC provider by ID, as [`Self::find_saml_provider`] does.
    async fn find_oidc_provider(&self, id: &str) -> Result<Option<OidcProviderConfig>, AuthError>;
    /// Finds a single SAML provider by ID, to sign somebody out of: a blocked project's too.
    async fn find_saml_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<SamlProviderConfig>, AuthError>;
    /// Finds a single OIDC provider by ID, to sign somebody out of: a blocked project's too.
    async fn find_oidc_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<OidcProviderConfig>, AuthError>;
    /// Optional configured `nameClaimName` on an OIDC provider (`#14488` Finding 16).
    async fn find_oidc_name_claim(&self, id: &str) -> Result<Option<String>, AuthError>;

    /// Project SSO Entra objectId binding lookup & atomic bind.
    async fn get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError>;
    async fn bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError>;
    /// The consent the account `user_id` gave to `provider` of `project_id`, as it is set up
    /// now, if one holds: the one given past a second step first.
    ///
    /// It holds while its person is in the project, and for as long as an emailed link works
    /// after it was given: somebody new to the project joins it by signing in with it.
    async fn find_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
    ) -> Result<Option<ProjectSsoConsent>, AuthError>;
    /// Keeps the link that asks for a consent, before its person is handed it.
    async fn ask_project_sso_consent(&self, asked: &AskedConsent) -> Result<(), AuthError>;
    /// The link that carries `token`, until it is spent or ended. It may have expired.
    async fn find_asked_project_sso_consent(
        &self,
        token: &str,
    ) -> Result<Option<AskedConsent>, AuthError>;
    /// Records that the account `user_id` lets `provider` of `project_id` sign it in, in place
    /// of every link and consent of theirs for that provider. Spends the link `spends`, if one is
    /// named: `false`, with nothing recorded, when it was spent or ended before, or expired.
    async fn give_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
        is_second_step_passed: bool,
        spends: Option<&str>,
    ) -> Result<bool, AuthError>;
    /// Valid teams of `project_id`, and adding `user_id` to `team_ids` respecting seat limits.
    async fn valid_project_teams(&self, project_id: &str) -> Result<HashSet<String>, AuthError>;
    async fn add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError>;

    /// Projects `user_id` currently belongs to (accepted invitations).
    async fn user_projects(&self, user_id: &str) -> Result<HashSet<String>, AuthError>;

    /// Whether `user_id` has any non-deleted `TeamMember` row in any project, an invitation not
    /// accepted yet included (`TeamMemberService.countBy({ userId })`): a session of the server's
    /// own provider is of use to somebody invited, who accepts in the Dashboard.
    async fn has_any_membership(&self, user_id: &str) -> Result<bool, AuthError>;

    /// Whether `user_id` has ANY non-deleted `TeamMember` row (accepted or pending invitation)
    /// in `project_id` (`#14488` Finding 3).
    async fn has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError>;

    /// Accepts all pending `TeamMember` invitations for `user_id` in `project_id` and seeds
    /// default notification settings if any were accepted (`#14488` Finding 3). Returns the
    /// number of accepted rows.
    async fn accept_pending_project_invitations(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError>;

    /// Whether single sign-on manages `user`'s sign-in, so their password,
    /// passkeys and two-factor authentication are their identity provider's
    /// (`SsoManagedSignIn.isManagedBySsoFor`, `#14488` Finding 5): never a
    /// master admin's; everybody else's while the server requires single
    /// sign-on; otherwise while they have a project and every one they are in
    /// or invited to requires it and manages sign-in with it, as
    /// [`Self::projects_manage_sign_in`] says.
    async fn is_user_managed_by_sso(&self, user: &UserRecord) -> Result<bool, AuthError> {
        if user.is_master_admin {
            return Ok(false);
        }
        if self.get_global_settings().await?.is_sso_required {
            return Ok(true);
        }
        let mut projects = self.user_projects(&user.id).await?;
        let invitations = self.find_pending_invitations(&user.email).await?;
        projects.extend(invitations.into_iter().map(|i| i.project_id));
        self.projects_manage_sign_in(&projects).await
    }

    /// Reseller lookup.
    async fn find_reseller(&self, reseller_id: &str) -> Result<Option<ResellerRecord>, AuthError>;

    /// Upgrades a reseller's stored password hash in-place when a legacy plaintext row
    /// authenticates successfully.
    async fn update_reseller_password(
        &self,
        _reseller_id: &str,
        _new_password: &str,
    ) -> Result<(), AuthError> {
        Ok(())
    }

    /// Reads the stored `StatusPage.masterPassword` hash when master-password protection is
    /// enabled, used exclusively to validate the `pwv` version tag on master-password cookies.
    async fn find_status_page_master_password_hash(
        &self,
        _status_page_id: &str,
    ) -> Result<Option<String>, AuthError> {
        Ok(None)
    }

    /// Private resource (StatusPage / Dashboard / Form) lookups & session management.
    async fn find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError>;
    /// Extended private resource metadata including archived/enabled state,
    /// master-password mode, status-page email logo URL, and custom SMTP ID (#13939).
    async fn find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError>;
    async fn find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    async fn find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    /// The private user of `kind`'s `resource_id` whose reset link's token
    /// hashes to `token_hash`, live or not (`findByResetPasswordToken`).
    async fn find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    /// Spends the sign-in link of `kind`'s `resource_id` whose token hashes
    /// to `token_hash` if it works past `now`, and answers its private user:
    /// one conditional update, so two requests racing on one link sign in
    /// once (`consumeMagicLinkToken`).
    async fn consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    /// Saves a whole private user: a new one. A route that changes one says what it changes,
    /// with [`IdentityStore::keep_private_user_link`] or
    /// [`IdentityStore::reset_private_user_password`].
    async fn upsert_private_user(
        &self,
        user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError>;
    /// Whom an identity provider of `resource` signs in there as `email`: the private user of
    /// that address or, for somebody new, one added as single sign-on's (`isSsoUser`), who has
    /// no password and is sent no invitation. Added once, however many of their sign-ins come at
    /// the same moment.
    async fn private_user_of_provider(
        &self,
        resource: &PrivateResourceConfig,
        email: &str,
    ) -> Result<PrivateUserRecord, AuthError>;
    /// Keeps the hash of the token of a `link` made for the private user `user_id` of `kind`,
    /// in place of the last such link, and answers them as they are now. Nothing else is
    /// written: a password they set meanwhile stays. `None` when they were deleted meanwhile.
    async fn keep_private_user_link(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        link: PrivateUserLink,
        token_hash: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    /// Gives the private user `read` the password their reset link sets, stored as `hash` with
    /// `salt`. The link they were found by (`reset_password_token`) is spent with it, a sign-in
    /// link sent before it no longer works, and all their sessions end: all of it is written,
    /// or after an error nothing. Answers them as they are now; `None`, with nothing written,
    /// when the link was used or replaced meanwhile.
    async fn reset_private_user_password(
        &self,
        read: &PrivateUserRecord,
        hash: &str,
        salt: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError>;
    /// [`IdentityStore::upgrade_password_hash`] for the private user
    /// `user_id` of `kind`, whose table keeps no `isPasswordGenerated`.
    async fn upgrade_private_user_password_hash(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<Option<StoredPassword>, AuthError>;
    async fn create_private_session(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
    ) -> Result<PrivateSessionRecord, AuthError>;
    /// Creates a private session optionally bound to the SAML/OIDC provider that authenticated it.
    async fn create_private_session_with_sso(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
        sso_binding: Option<PrivateSsoBinding>,
    ) -> Result<PrivateSessionRecord, AuthError>;
    /// Creates a private session that keeps how and from where its person signed in, as the
    /// audit log says it. A new password refuses it as it does an account's
    /// ([`Self::create_session_with_options`]).
    async fn create_private_session_with_options(
        &self,
        input: CreatePrivateSessionInput,
    ) -> Result<PrivateSessionRecord, AuthError>;
    /// Whether a private-resource sign-in or login code issued at `issued_at`
    /// with `sso_binding` is still accepted by its resource and SSO provider
    /// (`StatusPagePrivateUserSessionService.doesSignInStillCount`).
    async fn is_private_sign_in_sso_valid(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        sso_binding: Option<&PrivateSsoBinding>,
        issued_at: DateTime<Utc>,
    ) -> Result<bool, AuthError>;
    /// The live private session of `kind` that `refresh_token` names,
    /// expired or not (`findActiveSessionByRefreshToken`), also when a renewal has replaced it as
    /// [`Self::find_live_session_by_refresh_token`] says.
    async fn find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError>;
    /// Renews live private session `session_id` of `kind`, which `refresh_token` named: the
    /// refresh token that follows it, live for 30 days from now, used from `client` last. `None`
    /// when it is no longer live, or has another token since.
    async fn renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        refresh_token: &str,
        client: &PrivateSessionClient,
    ) -> Result<Option<PrivateSessionRecord>, AuthError>;
    /// Ends private session `session_id` of `kind` for `reason`
    /// (`revokeSessionById`).
    async fn end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError>;
    /// Ends live private session `session_id`, as a sign-out asked for from the address
    /// `signed_out_from` ends it; `false` when there was no such live session.
    async fn revoke_private_session(
        &self,
        session_id: &str,
        signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError>;
}

/// What renewing a session writes with its new refresh token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRenewal {
    /// When its person was last active, as the renewal decided.
    pub last_active_at: DateTime<Utc>,
    /// Whether its page reports activity while it is in use
    /// (`reportsActivityWhileInUse`, kept in its `additionalInfo`).
    pub reports_activity_while_in_use: bool,
    /// The user agent that renewed it, when it named one.
    pub user_agent: Option<String>,
    /// The client IP that renewed it, when resolved (`ipAddress`, max 100 chars).
    pub ip_address: Option<String>,
    /// Explicit device name sent at renewal (`deviceName`, max 100 chars).
    pub device_name: Option<String>,
    /// Explicit device type sent at renewal (`deviceType`, max 100 chars).
    pub device_type: Option<String>,
    /// Explicit device OS sent at renewal (`deviceOS`, max 100 chars).
    pub device_os: Option<String>,
    /// Explicit device browser sent at renewal (`deviceBrowser`, max 100 chars).
    pub device_browser: Option<String>,
}
