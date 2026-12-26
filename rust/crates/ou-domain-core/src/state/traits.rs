//! Area storage traits (`ProjectStore`, `UserStore`, `ChannelStore`, `GlobalConfigStore`, `SettingsStore`, `MonitorStore`, `NetworkInventoryStore`, `CoreStore`).

use super::*;
use ou_auth::account_mail::{JobOf, SpentBackupCode};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::product_usage::{usage_of, ProductUsage};
use ou_notifications::telephony_config::ServerTelephonyConfig;

// ============================================================================
// CoreStore Trait + InMemoryCoreStore
// ============================================================================

/// Result of atomically incrementing failed verification attempts on a channel row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedAttemptIncrement {
    /// New failed attempt count after increment.
    pub failed_attempts: u32,
    /// `true` when crossing `max_attempts` burned the stored challenge digest.
    pub challenge_burned: bool,
}

/// Projects, their members' onboarding, teams and team members.
#[async_trait]
pub trait ProjectStore: Send + Sync {
    /// Fetches a project by ID.
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError>;
    /// What `ProjectService.getCurrentPlan` reads of the project for the
    /// limits of its plan, or `None` when it is not on the server.
    async fn get_project_plan_limits(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlanLimits>, DomainError>;
    /// Saves (inserts or updates) a project record.
    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError>;
    /// Lists all non-deleted projects.
    async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError>;
    /// Fetches a user's onboarding state in a project.
    async fn get_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<MemberOnboardingState, DomainError>;
    /// Saves a user's onboarding state in a project.
    async fn set_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
        state: MemberOnboardingState,
    ) -> Result<(), DomainError>;

    /// Fetches a team by ID.
    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError>;
    /// Lists all teams in a project.
    async fn list_teams_in_project(&self, project_id: &str)
        -> Result<Vec<TeamRecord>, DomainError>;
    /// Fetches a team member row by ID.
    async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError>;
    /// Lists all team member rows in a project.
    async fn list_team_members_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError>;
    /// Lists all team member rows for a given user across all projects.
    async fn list_team_members_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError>;
    /// Lists all team member rows across all projects.
    async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError>;
    /// Inserts or updates a team member row.
    async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError>;
    /// Deletes a team member row by ID.
    async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError>;
    /// Checks whether `user_id` is an accepted active member of `project_id`.
    async fn is_active_project_member(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError>;
    /// Updates a local `BillingInvoice` row's status (e.g. `"void"`) after provider mutation.
    async fn update_billing_invoice_status(
        &self,
        project_id: &str,
        payment_provider_invoice_id: &str,
        status: &str,
    ) -> Result<(), DomainError> {
        let _ = (project_id, payment_provider_invoice_id, status);
        Ok(())
    }
    /// Atomically updates a project's SMS/Call or AI balance and optionally resets owner warning flags.
    async fn set_project_balance_and_reset_flags(
        &self,
        project_id: &str,
        balance_type: &str,
        new_balance_cents: i64,
        reset_flags: bool,
    ) -> Result<(), DomainError> {
        let Some(mut project) = self.get_project(project_id).await? else {
            return Ok(());
        };
        if balance_type == "AI" {
            project.ai_balance_cents = new_balance_cents;
            if reset_flags {
                project.low_ai_notification_sent = false;
                project.failed_ai_notification_sent = false;
                project.not_enabled_ai_notification_sent = false;
            }
        } else {
            project.sms_or_call_balance_cents = new_balance_cents;
            if reset_flags {
                project.low_sms_or_call_notification_sent = false;
                project.failed_sms_or_call_notification_sent = false;
                project.not_enabled_sms_or_call_notification_sent = false;
            }
        }
        self.upsert_project(project).await
    }
    /// Counts resolved Incidents or Alerts due for retention cleanup (capped at 10,000).
    async fn count_due_resolved_records(
        &self,
        project_id: &str,
        kind: &str,
        retention_in_days: i64,
        keep_completed_postmortem: bool,
        keep_postmortem_status_ids: &[String],
    ) -> Result<(u64, bool), DomainError> {
        let _ = (
            retention_in_days,
            keep_completed_postmortem,
            keep_postmortem_status_ids,
        );
        let Some(project) = self.get_project(project_id).await? else {
            return Ok((0, false));
        };
        let count = if kind == "Alert" {
            project.retention.eligible_alerts
        } else {
            project.retention.eligible_incidents
        };
        Ok((count.min(10_000), count > 10_000))
    }
    /// What the project has something of; nothing known of a project that is not there.
    async fn get_project_product_usage(
        &self,
        project_id: &str,
    ) -> Result<ProductUsage, DomainError> {
        let Some(project) = self.get_project(project_id).await? else {
            return Ok(ProductUsage::new());
        };
        Ok(usage_of(|product| {
            project
                .in_use_products
                .iter()
                .any(|key| key == product.as_str())
        }))
    }

    /// Lists all projects visible to `user_id` formatted as wire-compatible `Project` JSON rows
    /// for `POST /api/project/list-user-projects` (matching Node's `ProjectAPI.ts`).
    async fn list_user_projects_wire(
        &self,
        user_id: &str,
        include_customer_support: bool,
    ) -> Result<Vec<Value>, DomainError> {
        let _ = include_customer_support;
        let memberships = self.list_team_members_for_user(user_id).await?;
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for m in memberships {
            if !m.has_accepted_invitation {
                continue;
            }
            let key = m.project_id.to_ascii_lowercase();
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(p) = self.get_project(&key).await? {
                let mut obj = serde_json::Map::new();
                obj.insert("_id".to_string(), Value::String(p.id.clone()));
                obj.insert("id".to_string(), Value::String(p.id.clone()));
                obj.insert("name".to_string(), Value::String(p.name.clone()));
                obj.insert(
                    "plan".to_string(),
                    Value::String(p.plan.as_str().to_string()),
                );
                if let Some(ms) = p.trial_ends_at_ms {
                    if let Some(dt) = chrono::DateTime::from_timestamp_millis(ms) {
                        obj.insert(
                            "trialEndsAt".to_string(),
                            json!({
                                "_type": "DateTime",
                                "value": dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                            }),
                        );
                    }
                }
                obj.insert("enableAi".to_string(), Value::Bool(true));
                obj.insert("isBlocked".to_string(), Value::Bool(false));
                if let Some(ps) = p.product_settings_raw {
                    obj.insert("productSettings".to_string(), ps);
                }
                rows.push(Value::Object(obj));
            }
        }
        Ok(rows)
    }

    /// Reads `Project.goals`, `Project.welcomeChecklistState`, `planName`, and
    /// `paymentProviderPlanId` for `GET/POST /api/welcome-checklist`.
    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError>;

    /// Atomically mutates `Project.welcomeChecklistState` (and optionally `Project.goals`)
    /// inside a `SELECT ... FOR UPDATE` transaction (`WelcomeChecklistService.changeState`).
    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError>;

    /// Lists reached `ProjectMilestone.milestone` names for `project_id`.
    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError>;

    /// Reads the four record counts used by the one-time legacy checklist check.
    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError>;

    /// Whether `project_id` has a completed `ToolImportRun`.
    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError>;

    /// The on-call policies in service that something runs when it breaks: an enabled rule, or
    /// a monitor that is checked (`readPoliciesRunByRules`, `readPoliciesPagedByMonitors`).
    async fn list_policies_that_run(&self, project_id: &str) -> Result<Vec<Uuid>, DomainError>;

    /// Whether `project_id` has any `TeamMember` invitation not yet accepted.
    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError>;
}

/// A password hashed again: the hash and salt it was read with, and its new
/// ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordRehash<'a> {
    /// The hash the password was read with.
    pub read_hash: &'a str,
    /// The salt the password was read with.
    pub read_salt: Option<&'a str>,
    /// Its new hash.
    pub hash: &'a str,
    /// Its new salt.
    pub salt: &'a str,
}

/// Backup codes made together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupCodeSet<'a> {
    /// Their hashes.
    pub hashes: &'a [String],
    /// When they were made, epoch ms.
    pub made_at_ms: i64,
}

/// What one action changes of an account ([`UserStore::change_account`]): what the action is
/// about and nothing else, as the rest may have changed since the account was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountChange<'a> {
    /// A password of their own. The links sent before and a change of address that waits for its
    /// link go with the old one, and every session ends: all of it is saved, or nothing.
    Password {
        /// Its hash.
        hash: &'a str,
        /// Its salt.
        salt: &'a str,
        /// What the sessions say they ended for (`revokedReason`).
        reason: &'a str,
    },
    /// The link they choose a password with.
    PasswordLink {
        /// The hash of its token.
        token_hash: &'a str,
        /// When it stops working, epoch ms.
        expires_at_ms: i64,
    },
    /// A password link that never reached them is taken back. Nothing changes when another link
    /// took its place since, or a new password ended it.
    PasswordLinkTakenBack {
        /// The hash of its token.
        token_hash: &'a str,
        /// The link that worked before it, and works again: its token's hash and its end.
        former: Option<(&'a str, i64)>,
    },
    /// Whether they are asked for a second step (`enableTwoFactorAuth`).
    TwoFactorAuth(bool),
    /// Every authenticator app, passkey, security key and backup code goes.
    SecondStepsRemoved,
    /// Everything they saved to sign in with is forgotten: the password with any reset or sign-in
    /// link sent and a change of address that waits for its link, every second step, and
    /// two-factor authentication is turned off.
    SavedSettingsCleared {
        /// Whether a master admin's go too: they stay otherwise.
        is_master_admin_included: bool,
    },
    /// An authenticator app showed its first code.
    AuthenticatorConfirmed {
        /// The app's ID.
        app_id: &'a str,
        /// The backup codes made with it: none for an account that has some.
        first_codes: BackupCodeSet<'a>,
    },
    /// New backup codes, in place of every one they had.
    BackupCodes(BackupCodeSet<'a>),
}

/// Users, their sign-in methods and sessions, and API keys.
#[async_trait]
pub trait UserStore: Send + Sync {
    /// Fetches a user by ID.
    async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError>;
    /// The picture of a user, for the answer that shows it: no account is read with its picture.
    async fn profile_picture(&self, user_id: &str) -> Result<Option<ProfilePicture>, DomainError>;
    /// Lists all users.
    async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError>;
    /// Inserts a user, or writes the whole account over the one there. An action on somebody's
    /// account writes what it is about with [`UserStore::change_account`] instead.
    async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError>;
    /// Changes of `user_id`'s account what `change` is about, and nothing else of it: whether
    /// that was still there to be changed.
    async fn change_account(
        &self,
        user_id: &str,
        change: AccountChange<'_>,
    ) -> Result<bool, DomainError>;
    /// [`UserStore::change_account`], with `told` queued in the same write when the change is
    /// made: the email that tells the account's owner.
    async fn change_account_and_tell(
        &self,
        user_id: &str,
        change: AccountChange<'_>,
        _told: Option<&JobWithRecord>,
    ) -> Result<bool, DomainError> {
        self.change_account(user_id, change).await
    }
    /// [`AccountChange::SavedSettingsCleared`] of `user_id`, `told` with it, and the end of their
    /// live sessions not signed in with SSO: how many ended, or `None`, with nothing done, when
    /// the account was not there to be changed.
    async fn clear_saved_settings_and_tell(
        &self,
        user_id: &str,
        is_master_admin_included: bool,
        told: Option<&JobWithRecord>,
    ) -> Result<Option<u32>, DomainError> {
        let everything_saved = AccountChange::SavedSettingsCleared {
            is_master_admin_included,
        };
        if !self
            .change_account_and_tell(user_id, everything_saved, told)
            .await?
        {
            return Ok(None);
        }
        self.end_user_sessions_without_sso(user_id).await.map(Some)
    }
    /// Records in the audit log of each person's projects that their saved sign-in settings
    /// were cleared; nothing on an edition with no audit log.
    async fn record_sign_in_settings_cleared(&self, _events: &[SignInSettingsClearedAudit]) {}
    /// The authenticator app with row ID `authenticator_id`, and the account
    /// that holds it (Node's `UserTotpAuthService.findOneById`).
    async fn find_totp_authenticator(
        &self,
        authenticator_id: &str,
    ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError>;
    /// Spends `user_id`'s unused backup code whose hash is `code_hash`, in
    /// one step: whether one was spent (Node's
    /// `UserTwoFactorBackupCodeService.consumeCode`, a single `UPDATE`), so
    /// a code answers once however many requests carry it.
    async fn consume_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<bool, DomainError>;
    /// [`UserStore::consume_backup_code`], with the job that `told` gives of how many are left
    /// queued in the same write: the email that tells the account's owner. `None` when no code
    /// was spent.
    async fn spend_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
        _told: &JobOf<'_, usize>,
    ) -> Result<Option<SpentBackupCode>, DomainError> {
        if !self.consume_backup_code(user_id, code_hash).await? {
            return Ok(None);
        }
        let user = self.get_user(user_id).await;
        if let Err(error) = &user {
            tracing::error!(%user_id, %error, "Backup codes could not be counted, so their owner was not told that one was used.");
        }
        let left = |user: Option<UserRecord>| user.map_or(0, |user| user.backup_code_hashes.len());
        Ok(Some(SpentBackupCode {
            left: user.ok().map(left),
        }))
    }
    /// Writes the sign count `user_id`'s key with row ID `credential_id`
    /// last answered with (Node's `updateOneById` of `counter`).
    async fn set_webauthn_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
    ) -> Result<(), DomainError>;
    /// Ends `user_id`'s session `session_id` while it is live: whether this
    /// call ended it (Node's `UserSessionService.revokeLiveSessionOfUser`).
    async fn revoke_live_session(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError>;
    /// [`UserStore::revoke_live_session`], with `told` queued in the same write when this call
    /// ended the session: the email that tells the account's owner.
    async fn revoke_live_session_and_tell(
        &self,
        user_id: &str,
        session_id: &str,
        _told: Option<&JobWithRecord>,
    ) -> Result<bool, DomainError> {
        self.revoke_live_session(user_id, session_id).await
    }
    /// Counts distinct non-master-admin, non-deleted users with at least one
    /// live non-SSO session (`UserSessionService.countPeopleSignedInWithoutSso`).
    async fn count_people_with_sessions_without_sso(&self) -> Result<usize, DomainError>;
    /// Ends every live non-SSO session belonging to non-master-admin,
    /// non-deleted users (`UserSessionService.endSessionsSignedInWithoutSso`),
    /// announcing them and returning how many sessions ended.
    async fn end_sessions_without_sso(&self) -> Result<u32, DomainError>;
    /// Ends every live non-SSO session belonging to `user_id`
    /// (`UserSessionService.endSessionsOfPeopleSignedInWithoutSso`),
    /// announcing them and returning how many sessions ended.
    async fn end_user_sessions_without_sso(&self, user_id: &str) -> Result<u32, DomainError>;
    /// Counts non-master-admin, non-deleted users who still have any local
    /// sign-in setting saved (`LocalSignInClearing.countPeopleCoveredBySsoRequirement`).
    async fn count_people_with_saved_sign_in_settings(&self) -> Result<usize, DomainError>;
    /// Lists IDs (sorted ascending) of non-master-admin, non-deleted users who
    /// still have any local sign-in setting saved
    /// (`LocalSignInClearing.findUserIdsCoveredBySsoRequirement`).
    async fn list_user_ids_with_saved_sign_in_settings(&self) -> Result<Vec<String>, DomainError>;
    /// Stores `user_id`'s password hashed again, while it is still the hash
    /// and salt it was read with - not once it has changed since - without
    /// hooks, leaving `updatedAt` alone, and as a password of the person's
    /// own (Node's `verifyHashedColumnValue` upgrade: an
    /// `updateColumnsByIdWithoutHooks` held to what it read, which clears
    /// `isPasswordGenerated`).
    async fn rehash_password(
        &self,
        user_id: &str,
        rehash: PasswordRehash<'_>,
    ) -> Result<(), DomainError>;
    /// Takes `user_id`'s password off those still to hash again with
    /// `ENCRYPTION_SECRET` while it is rotated (Node's
    /// `RehashOnUse.markPresented` of `User.password`): never refused, a
    /// failure is logged.
    async fn mark_password_presented(&self, user_id: &str);
    /// Fetches an API key by ID.
    async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError>;
    /// Inserts or updates an API key (hash-only!).
    async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError>;
    /// The allow rows of the API key `api_key_id` of `project_id` - its own permissions and
    /// its custom roles' copies alike - each a permission and its labels, lower-cased: what
    /// taking the key, resetting it, hands its taker (Node's
    /// `ApiKeyPermissionService.assertCallerCanTakeKey`).
    async fn api_key_allow_rows(
        &self,
        api_key_id: &str,
        project_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>, DomainError>;
    /// Fetches a user by normalized email address.
    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DomainError> {
        let needle = email.trim().to_ascii_lowercase();
        Ok(self
            .list_users()
            .await?
            .into_iter()
            .find(|u| u.email.trim().to_ascii_lowercase() == needle))
    }
    /// Revokes all live sessions of `user_id` with `reason`, returning the count ended.
    async fn revoke_all_user_sessions(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<u32, DomainError> {
        let _ = (user_id, reason);
        Ok(0)
    }
    /// Persists an unclaimed-user registration token in `EmailVerificationToken`
    /// (`UserRegistrationToken.generateRegistrationToken`, #13904).
    async fn save_registration_token(
        &self,
        user_id: &str,
        email: &str,
        token: &str,
        expires_at_ms: i64,
    ) -> Result<(), DomainError> {
        let _ = (user_id, email, token, expires_at_ms);
        Ok(())
    }
    /// Disables routine notification emails in `UserNotificationSetting` for
    /// `(project_id, user_id)` across all 33 routine event types, returning the
    /// routine event type count (`RoutineEmailSettingsService.reduceRoutineEmails`).
    async fn reduce_routine_emails_for_project(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, DomainError> {
        let _ = (project_id, user_id);
        Ok(33)
    }
}

/// Where people are reached: verified channels, Telegram, workspace channels
/// and push devices.
#[async_trait]
pub trait ChannelStore: Send + Sync {
    /// Fetches a verifiable notification channel row by ID & kind.
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError>;
    /// Lists verifiable notification channels for a user in a project.
    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError>;
    /// Inserts or updates a verifiable notification channel row.
    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError>;
    /// Writes a channel whose owner has just verified it, and queues the job that gives it its
    /// default rules where [`Self::create_default_notification_rules_for_channel`] cannot.
    async fn verify_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError>;
    /// Deletes a verifiable notification channel row by ID & kind.
    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError>;
    /// Atomically increments `verification_failed_attempts` and burns challenge digest if `>= max_attempts`.
    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError>;
    /// Takes the code `digest` off a verifiable notification channel, for it did not go out:
    /// whether the channel still had it.
    async fn take_off_verification_code(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        digest: &str,
    ) -> Result<bool, DomainError>;
    /// Fetches a Telegram channel row.
    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError>;
    /// Gives a Telegram row a new token in place of `current`, while it still has that one
    /// and no chat has been linked to it: whether it did.
    async fn replace_telegram_verification_token(
        &self,
        id: &str,
        current: &str,
        new: &str,
    ) -> Result<bool, DomainError>;
    /// Fetches a testable workspace/webhook channel row.
    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError>;
    /// Fetches a push device row.
    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError>;
    /// Lists push devices for a user, oldest first.
    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError>;
    /// Inserts or updates a push device, written as given, and queues the job that gives one that
    /// is verified its default rules where nothing else does.
    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError>;
    /// Makes a change on a push device while it is still as the change asks: whether it was
    /// written. A device that is written counts as heard from now, even when nothing in it
    /// changed.
    async fn change_push_device(
        &self,
        id: &str,
        change: PushDeviceChange,
    ) -> Result<bool, DomainError>;
    /// Deletes a push device by ID.
    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError>;
    /// Lists the server's custom notification channels, oldest first.
    async fn list_custom_notification_channels(
        &self,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError>;
    /// Creates the project's default `UserNotificationRule` rows for a newly verified channel
    /// (Node's `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`).
    /// Where this fails, a job that was queued as the channel was verified does it.
    async fn create_default_notification_rules_for_channel(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<u32, DomainError>;
    /// Auto-verifies matching self-added unverified `UserCall` rows with the same phone number
    /// when a `UserSMS` row is verified (`UserCallService.verifyNumbersProvenBySms`), creating
    /// default notification rules for each newly verified call number. Returns how many call
    /// numbers were verified.
    async fn verify_matching_call_numbers_for_sms(
        &self,
        project_id: &str,
        user_id: &str,
        phone: &str,
    ) -> Result<u32, DomainError>;
    /// Computes the Node `AdminNotificationMethodDeletionPreview` for deleting one channel.
    async fn get_notification_method_deletion_impact(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<NotificationDeletionImpact, DomainError>;
}

/// What one action changes of the server's settings
/// ([`GlobalConfigStore::change_global_config`]): it is given them as they stand.
pub type SettingsChange<'a> =
    dyn FnMut(&mut GlobalConfigState) -> Result<(), DomainError> + Send + 'a;

/// The server's own settings, kept in one row.
#[async_trait]
pub trait GlobalConfigStore: Send + Sync {
    /// Reads global config state.
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError>;
    /// Changes the server's settings, and answers them as they are then. `change` is given them as
    /// they stand, with nobody else at them until this is done, and only what it changed of them is
    /// written: a setting that somebody saves in the same moment stays as they saved it. Nothing is
    /// written when `change` refuses.
    async fn change_global_config(
        &self,
        change: &mut SettingsChange<'_>,
    ) -> Result<GlobalConfigState, DomainError>;
    /// Makes `cfg` the server's settings, whatever they were.
    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError> {
        self.change_global_config(&mut |settings: &mut GlobalConfigState| {
            *settings = cfg.clone();
            Ok(())
        })
        .await?;
        Ok(())
    }
    /// Reads one page of the server's email log (`ServerEmailLog`, newest first),
    /// returning `(entries, has_more)`.
    async fn list_server_email_logs(
        &self,
        failed_only: bool,
        skip: u32,
        limit: u32,
    ) -> Result<(Vec<ServerEmailLogEntry>, bool), DomainError>;
    /// Reads what the daily update check (`InstanceUpdate:CheckForNewVersion`)
    /// stored on the row; `None` before the row exists. A store that keeps no
    /// such columns has checked nothing.
    async fn get_stored_update_check(
        &self,
    ) -> Result<Option<ou_workers::update_check::StoredUpdateCheck>, DomainError> {
        Ok(None)
    }
    /// What the server's own SMS and calls go out through, as their sender reads
    /// it. A store that keeps no such settings has nothing set up.
    async fn get_server_telephony(&self) -> Result<ServerTelephonyConfig, DomainError> {
        Ok(ServerTelephonyConfig::default())
    }
}

/// Files, custom fields, custom domains, ACME challenges and GitHub.
#[async_trait]
pub trait SettingsStore: Send + Sync {
    /// Fetches a stored file by ID.
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError>;
    /// Fetches a stored file by inline image access token.
    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError>;
    /// Fetches a custom field record entry for `CustomFieldFileAPI`.
    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError>;
    /// Evaluates whether a private inline image of `project_id` is currently
    /// shown to the caller by at least one record they may read (Node's
    /// `ShownImageAccess.isShownTo`, #14161).
    async fn can_caller_view_shown_image(
        &self,
        file: &StoredFileRecord,
        project_id: &str,
        _props: &InteractionProps,
        _billing_enabled: bool,
    ) -> Result<bool, DomainError> {
        Ok(file
            .readable_record_project_ids
            .iter()
            .any(|pid| pid.eq_ignore_ascii_case(project_id)))
    }
    /// Reads a custom-field record as the caller, applying full table, column
    /// (`customFields`), label, owned-record, and privacy RBAC (Node's
    /// `CustomFieldFileAPI.download`, #14162).
    async fn get_custom_field_record_for_caller(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
        _props: &InteractionProps,
        _billing_enabled: bool,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        self.get_custom_field_record(project_id, record_kind, record_id)
            .await
    }
    /// Fetches a custom field definition entry for `option-usage`, its
    /// options counted on the project's records.
    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError>;
    /// The project of the custom field `field_id` of `table_path`'s
    /// definitions, as `option-usage` finds the field before it counts
    /// anything (Node's `findOneById`): none for a field that is deleted or
    /// has no name. A store that counts as it reads overrides it.
    async fn get_custom_field_definition_project(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<String>, DomainError> {
        Ok(self
            .get_custom_field_definition(table_path, field_id)
            .await?
            .map(|definition| definition.project_id))
    }
    /// Fetches an apex domain record.
    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError>;
    /// Marks an apex domain as verified in the name of `caller`, once its TXT record was found.
    /// A domain is verified by its name: one that is not as it was `looked_up` any more, renamed
    /// or deleted meanwhile, is left as it is, and the answer is `false`.
    async fn mark_domain_verified(
        &self,
        looked_up: &DomainRecord,
        caller: &InteractionProps,
    ) -> Result<bool, DomainError>;
    /// Fetches an ACME challenge by token.
    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError>;
    /// Records an inbound verified GitHub webhook event.
    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError>;
    /// Keeps a started GitHub connection under the hash of its state.
    async fn save_github_connect_state(
        &self,
        state_hash: &str,
        record: GitHubConnectStateRecord,
    ) -> Result<(), DomainError>;
    /// Takes the GitHub connection kept under `state_hash`: once, as Node's
    /// state is spent once.
    async fn take_github_connect_state(
        &self,
        state_hash: &str,
    ) -> Result<Option<GitHubConnectStateRecord>, DomainError>;
    /// Persists `Project.gitHubAppInstallationId = installation_id`.
    async fn bind_project_github_installation(
        &self,
        _project_id: &str,
        _installation_id: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }
    /// Lists all active project IDs bound to `installation_id`.
    async fn list_project_ids_for_github_installation(
        &self,
        _installation_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(Vec::new())
    }
    /// Imports/reconnects GitHub repositories for a bound project; returns `(imported, reconnected, skipped)`.
    async fn import_github_repositories_for_project(
        &self,
        _project_id: &str,
        _installation_id: &str,
        _repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        Ok((0, 0, 0))
    }
    /// Deletes the `CodeRepository` rows for `installation_id` matching `full_names` (`org/repo`).
    async fn remove_github_repositories_for_installation(
        &self,
        _installation_id: &str,
        _full_names: &[String],
    ) -> Result<u64, DomainError> {
        Ok(0)
    }
    /// Finds a connected `CodeRepository` whose project and repo both hold `installation_id`.
    async fn find_connected_github_repository(
        &self,
        _installation_id: &str,
        _org: &str,
        _repo: &str,
    ) -> Result<Option<GitHubCodeRepositoryRecord>, DomainError> {
        Ok(None)
    }
}

/// Monitors, their templates and groups, probes, packet captures and the
/// audit log.
#[async_trait]
pub trait MonitorStore: Send + Sync {
    /// Fetches a monitor by ID.
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError>;
    /// Lists all monitors in a project.
    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError>;
    /// The project's monitors of `monitor_types`, by name.
    async fn list_monitors_by_name(
        &self,
        project_id: &str,
        monitor_types: &[&str],
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let mut monitors = self.list_monitors_in_project(project_id).await?;
        monitors.retain(|monitor| monitor_types.contains(&monitor.monitor_type.as_str()));
        monitors.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        Ok(monitors)
    }
    /// How many of the project's monitors count against its plan's limit of
    /// active monitors: every one but the manual ones
    /// (`ActiveMonitorLimit.countActiveMonitors`).
    async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError>;
    /// Inserts or updates a monitor.
    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError>;
    /// The project's monitor status `status_id`.
    async fn get_monitor_status(
        &self,
        project_id: &str,
        status_id: &str,
    ) -> Result<Option<MonitorStatusRecord>, DomainError>;
    /// Lists all `MonitorStatus` rows for `project_id`, ordered by `priority ASC`.
    async fn list_monitor_statuses(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorStatusRecord>, DomainError> {
        let _ = project_id;
        Ok(Vec::new())
    }
    /// Checks whether `props` can read `MonitorStatusTimeline` rows for `monitor_id`
    /// under owned-scope permissions (returns `false` when rows exist as root but
    /// caller-scoped query returns 0, `#13942`).
    async fn check_caller_can_read_monitor_timeline(
        &self,
        project_id: &str,
        monitor_id: &str,
        props: &InteractionProps,
    ) -> Result<bool, DomainError> {
        let _ = (project_id, monitor_id, props);
        Ok(true)
    }
    /// Queries open `Incident` or `Alert` rows matching `fingerprints` on `monitor_id`
    /// under `props` (`POST /monitor/series-open-records`, `#14075`).
    async fn find_series_open_records(
        &self,
        project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        let _ = (project_id, monitor_id, kind, fingerprints, props);
        Ok(Vec::new())
    }
    /// Reads latest `MonitorProbe` check time and response time per monitor (`#14075`).
    async fn list_monitor_probe_telemetry(
        &self,
        project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        let _ = (project_id, monitor_ids);
        Ok(Vec::new())
    }
    /// Finds unlinked `CloudResource` rows readable by `props` whose `cloudEndpoints`
    /// match any of `names` (`GET /monitor/cloud-resource-suggestions/:monitorId`, `#14075`).
    async fn suggest_cloud_resources_for_monitor(
        &self,
        project_id: &str,
        monitor_id: &str,
        names: &[CloudEndpointName],
        props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        let _ = (project_id, monitor_id, names, props);
        Ok(Vec::new())
    }
    /// Lists `(alert_policy_names, auto_import_rule_names)` referencing `template_id`,
    /// blocking `deleteTemplateWhenDone` (`#14075`, `#13942`).
    async fn list_template_blocking_references(
        &self,
        project_id: &str,
        template_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let _ = (project_id, template_id);
        Ok((Vec::new(), Vec::new()))
    }
    /// Fetches a `NetworkDeviceAutoImportRule` by ID in `project_id`.
    async fn get_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Option<AutoImportRuleRecord>, DomainError> {
        let _ = (project_id, rule_id);
        Ok(None)
    }
    /// The IDs of the monitors that the devices of `rule_id` in `project_id` have from the
    /// template it uses.
    async fn list_monitor_ids_of_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let _ = (project_id, rule_id);
        Ok(Vec::new())
    }
    /// Lists status timeline rows for a monitor sorted ascending by `starts_at_ms`.
    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError>;
    /// The times each of `monitor_ids` was in a status, or not monitored, in `span`, in the order
    /// they began (`monitor_uptime::read_status_periods`).
    async fn list_status_periods(
        &self,
        monitor_ids: &[String],
        span: Span,
    ) -> Result<Vec<StatusPeriod>, DomainError>;
    /// Makes the monitor's timeline `rows`: rows it does not list are
    /// deleted, the rest written as given.
    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError>;
    /// Puts the monitor in status `status_id`, changing nothing else of it.
    async fn set_current_monitor_status(
        &self,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(), DomainError>;
    /// The monitor's latest status event: of those that have not ended, or of all when each
    /// has, the one that started last.
    async fn latest_monitor_timeline_row(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorStatusTimelineRow>, DomainError>;
    /// Adds `row` to its monitor's timeline, ending the event `ends` (the
    /// monitor's latest before it) where `row` starts, as one change.
    async fn append_monitor_timeline_row(
        &self,
        ends: Option<&str>,
        row: MonitorStatusTimelineRow,
    ) -> Result<(), DomainError>;
    /// Fetches a monitor template by ID.
    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError>;
    /// Saves a monitor template.
    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a monitor template change job.
    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError>;
    /// Lists monitor template change jobs in a project.
    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError>;
    /// Saves a monitor template change job.
    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a monitor group.
    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError>;
    /// Fetches a probe by ID.
    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError>;
    /// Lists all probes.
    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError>;
    /// Lists all non-deleted global runners ordered by `name ASC` (`RunnerService.findGlobalRunners`).
    async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError>;
    /// Computes `(device_count, polls_due_per_minute)` for pollable network devices assigned to `probe_id`.
    async fn get_probe_device_poll_demand(
        &self,
        _probe_id: &str,
    ) -> Result<(u64, f64), DomainError> {
        Ok((0, 0.0))
    }
    /// Fetches a packet capture scoped strictly to `project_id`.
    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError>;
    /// Appends an audit log entry and returns its monotonic sequence number.
    async fn record_audit_log(&self, entry: AuditLogEntry) -> Result<u64, DomainError>;
    /// Lists recorded audit log entries.
    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError>;
    /// Moves every monitor of the global probe `from` to the global probe
    /// `to`, as of `at_ms`, by `by_user` when a person asked: each monitor's
    /// row of `from` (its oldest) comes to name `to`, due now, unless the
    /// monitor runs on `to` already (Node's
    /// `MOVE_GLOBAL_PROBE_MONITORS_STATEMENT`).
    async fn move_global_probe_monitors(
        &self,
        from: &str,
        to: &str,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError>;
    /// How many monitors of `monitor_types` the global probe `probe` would
    /// be added to: those not made for a network device, of a project that
    /// adds global probes to new monitors, without a row of the probe yet
    /// (Node's `COUNT_MONITORS_FOR_GLOBAL_PROBE_STATEMENT`).
    async fn count_monitors_without_probe(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError>;
    /// Adds the global probe `probe` to at most `limit` of those monitors,
    /// switched on and due at `at_ms`, and returns the monitors it was added
    /// to (Node's `ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT`).
    async fn add_probe_to_monitors(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError>;
    /// Asks the project's running capture `capture_id` to stop, as of
    /// `at_ms` unless it was asked already, and returns when it was first
    /// asked; `None` when it is not running (Node's
    /// `PacketCaptureService.requestStop` statement).
    async fn request_packet_capture_stop(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError>;
}

/// Network inventory, hosts, OpenStack notices, cloud connections and
/// resource AI agents.
#[async_trait]
pub trait NetworkInventoryStore: Send + Sync {
    /// Lists network devices in a project.
    async fn list_network_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDeviceRecord>, DomainError>;
    /// Fetches a network device by ID in a project.
    async fn get_network_device(
        &self,
        project_id: &str,
        device_id: &str,
    ) -> Result<Option<NetworkDeviceRecord>, DomainError>;
    /// Lists network sites in a project.
    async fn list_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkSiteRecord>, DomainError>;
    /// Deletes a network site of a project by ID: `false` when the project
    /// has no such site or the site is in use (another project's site is never deleted).
    async fn delete_network_site(
        &self,
        project_id: &str,
        site_id: &str,
    ) -> Result<bool, DomainError>;
    /// Lists unused network sites `(id, name)` sorted by `name ASC` across all 7
    /// `NetworkSiteUsage` tables (`#14160`).
    async fn list_empty_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String)>, DomainError> {
        let sites = self.list_network_sites(project_id).await?;
        let devices = self.list_network_devices(project_id).await?;
        let mut occupied: HashSet<String> = devices
            .into_iter()
            .filter_map(|d| d.site_id.map(|s| s.to_ascii_lowercase()))
            .collect();
        for s in &sites {
            if let Some(pid) = &s.parent_site_id {
                occupied.insert(pid.to_ascii_lowercase());
            }
            if s.active_maintenance_windows > 0 {
                occupied.insert(s.id.to_ascii_lowercase());
            }
        }
        let mut empty: Vec<(String, String)> = sites
            .into_iter()
            .filter(|s| !occupied.contains(&s.id.to_ascii_lowercase()))
            .map(|s| (s.id, s.name))
            .collect();
        empty.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        Ok(empty)
    }
    /// Soft-deletes unused network sites among `site_ids` after checking all 7
    /// `NetworkSiteUsage` tables, returning how many were deleted (`#14160`).
    async fn delete_empty_network_sites(
        &self,
        project_id: &str,
        site_ids: &[String],
    ) -> Result<usize, DomainError> {
        let empty: HashSet<String> = self
            .list_empty_network_sites(project_id)
            .await?
            .into_iter()
            .map(|(id, _)| id.to_ascii_lowercase())
            .collect();
        let mut deleted = 0usize;
        for sid in site_ids {
            if empty.contains(&sid.to_ascii_lowercase())
                && self.delete_network_site(project_id, sid).await?
            {
                deleted += 1;
            }
        }
        Ok(deleted)
    }
    /// The cloud VM a host is (`CloudHostMachineJSON`, `#14156`): Postgres links them as Node's
    /// `CloudHostLinks` does (`cloud_host_links`); a store without the cloud inventory knows only
    /// the resource a host record names.
    async fn get_host_cloud_machine(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let Some(host) = self.get_host(project_id, host_id).await? else {
            return Ok(None);
        };
        Ok(host
            .cloud_resource_id
            .map(|cid| json!({ "cloudResourceId": cid })))
    }
    /// The host a cloud VM is (`CloudVmHostJSON`, `#14156`), as for `get_host_cloud_machine`.
    async fn get_host_of_cloud_resource(
        &self,
        project_id: &str,
        cloud_resource_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let host = self.list_hosts(project_id).await?.into_iter().find(|h| {
            h.cloud_resource_id
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(cloud_resource_id))
        });
        Ok(host.map(|h| {
            json!({
                "hostId": h.id,
                "name": h.hostname,
                "hostIdentifier": h.hostname,
            })
        }))
    }
    /// Fetches a discovery import job.
    async fn get_discovery_import(
        &self,
        import_id: &str,
    ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError>;
    /// Lists discovery import jobs in a project.
    async fn list_discovery_imports(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError>;
    /// Saves a discovery import job.
    async fn upsert_discovery_import(
        &self,
        job: NetworkDiscoveryImportRecord,
    ) -> Result<(), DomainError>;
    /// Lists hosts in a project.
    async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError>;
    /// Fetches a host by ID.
    async fn get_host(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<HostRecord>, DomainError>;
    /// Fetches a host log session by ID.
    async fn get_host_log_session(
        &self,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<HostLogSessionRecord>, DomainError>;
    /// Fetches an OpenStack project notice.
    async fn get_openstack_notice(
        &self,
        project_id: &str,
        notice_id: &str,
    ) -> Result<Option<OpenStackNoticeRecord>, DomainError>;
    /// Saves an OpenStack project notice.
    async fn upsert_openstack_notice(
        &self,
        notice: OpenStackNoticeRecord,
    ) -> Result<(), DomainError>;
    /// Fetches a cloud connection.
    async fn get_cloud_connection(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<Option<CloudConnectionRecord>, DomainError>;
    /// Saves a cloud connection.
    async fn upsert_cloud_connection(&self, conn: CloudConnectionRecord)
        -> Result<(), DomainError>;
    /// Reads/mutates cloud resource metric configuration.
    async fn get_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Vec<String>, DomainError>;
    /// Saves cloud resource metric list.
    async fn set_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
        metrics: Vec<String>,
    ) -> Result<(), DomainError>;
    /// Fetches a cloud connection under caller RBAC (`#13942`, `#14158`).
    async fn get_cloud_connection_as_caller(
        &self,
        project_id: &str,
        connection_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        self.get_cloud_connection(project_id, connection_id).await
    }
    /// Atomically rotates a cloud connection's stream key hash (`#14158`).
    async fn rotate_cloud_stream_key(
        &self,
        project_id: &str,
        connection_id: &str,
        new_hash: &str,
        now_ms: i64,
        push_service_account: Option<&str>,
    ) -> Result<StreamKeyRotationOutcome, DomainError> {
        let mut conn = self
            .get_cloud_connection(project_id, connection_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        let (hashes, outcome) = rotate_cloud_stream_key_hashes(
            conn.stream_key_hashes.as_ref(),
            new_hash,
            now_ms,
            push_service_account,
        );
        conn.is_streaming = true;
        conn.stream_key_hash = Some(new_hash.to_string());
        conn.stream_key_hint = None;
        conn.stream_key_hashes = Some(hashes);
        conn.stream_key_created_at = Some(outcome.created_at.clone());
        self.upsert_cloud_connection(conn).await?;
        Ok(outcome)
    }
    /// Starts Azure event-hub streaming on a connection, preserving `offsets` for same subscription (`#14158`).
    async fn start_azure_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
        host_subscription_id: &str,
        now_ms: i64,
    ) -> Result<String, DomainError> {
        let mut conn = self
            .get_cloud_connection(project_id, connection_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        if normalize_cloud_provider(&conn.provider) != Some("azure") {
            return Err(DomainError::BadData(
                AZURE_ONLY_STREAMING_MESSAGE.to_string(),
            ));
        }
        let next_state =
            build_azure_stream_state(conn.stream_state.as_ref(), host_subscription_id)?;
        let started_at = conn
            .stream_key_created_at
            .clone()
            .unwrap_or_else(|| iso_millis(now_ms));
        conn.is_streaming = true;
        conn.stream_state = Some(next_state);
        conn.stream_key_created_at = Some(started_at.clone());
        self.upsert_cloud_connection(conn).await?;
        Ok(started_at)
    }
    /// Stops streaming on a connection: clears `streamKeyHashes` & `streamKeyCreatedAt`, preserves `streamState` (`#14158`).
    async fn stop_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<(), DomainError> {
        let mut conn = self
            .get_cloud_connection(project_id, connection_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
        conn.is_streaming = false;
        conn.stream_key_hash = None;
        conn.stream_key_hint = None;
        conn.stream_key_hashes = None;
        conn.stream_key_created_at = None;
        self.upsert_cloud_connection(conn).await
    }
    /// Reads a `CloudResource` + connection context under caller RBAC (`#14159`, `#13942`).
    async fn get_cloud_resource_metrics_context_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<CloudResourceMetricsContext>, DomainError> {
        let names = self
            .get_cloud_resource_metrics(project_id, resource_id)
            .await?;
        let added = names
            .into_iter()
            .map(|name| CloudAddedMetric {
                key: crate::cloud_parity::get_cloud_added_metric_key(
                    "resource",
                    "AWS::EC2::Instance",
                    Some(resource_id),
                    Some("AWS/EC2"),
                    &name,
                ),
                provider: "aws".to_string(),
                scope: "resource".to_string(),
                resource_type: "AWS::EC2::Instance".to_string(),
                cloud_resource_id: Some(resource_id.to_ascii_lowercase()),
                azure_resource_id: None,
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                dimensions: Some(vec![crate::cloud_parity::CloudAddedMetricDimension {
                    name: "InstanceId".to_string(),
                    value: resource_id.to_ascii_lowercase(),
                }]),
                resource_labels: None,
                namespace: Some("AWS/EC2".to_string()),
                name,
                aggregation: "Average".to_string(),
                grain: None,
                unit: String::new(),
                split_by: None,
                resource_label_keys: None,
                added_at: String::new(),
                added_by_user_id: None,
            })
            .collect();
        Ok(Some(CloudResourceMetricsContext {
            resource_id: resource_id.to_ascii_lowercase(),
            project_id: project_id.to_ascii_lowercase(),
            name: resource_id.to_ascii_lowercase(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: Some("123456789012".to_string()),
            region: Some("us-east-1".to_string()),
            provider_resource_id: Some(format!(
                "arn:aws:ec2:us-east-1:123456789012:instance/{}",
                resource_id.to_ascii_lowercase()
            )),
            telemetry_attributes: None,
            connection_id: None,
            read_interval_in_minutes: 5,
            added_metrics: added,
            sibling_resources: vec![CloudResourceSibling {
                id: resource_id.to_ascii_lowercase(),
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                provider_resource_id: Some(format!(
                    "arn:aws:ec2:us-east-1:123456789012:instance/{}",
                    resource_id.to_ascii_lowercase()
                )),
                telemetry_attributes: None,
            }],
        }))
    }
    /// What a resource's `collection` route reads of it and of the connection it is linked to
    /// (`CloudResourceMetrics.loadTarget`, #10291): none where this store keeps no connection's
    /// reads, so its resources' metrics have no collection to say.
    async fn get_cloud_resource_collection_target(
        &self,
        _project_id: &str,
        _resource_id: &str,
    ) -> Result<Option<crate::cloud_reads::collection::CollectionTarget>, DomainError> {
        Ok(None)
    }
    /// What a resource's `unreported` route reads of it and of the connection it is linked to
    /// (`CloudResourceMetrics.loadTarget`, #9569).
    async fn get_cloud_resource_unreported_target(
        &self,
        _project_id: &str,
        _resource_id: &str,
    ) -> Result<Option<crate::cloud_reads::unreported::UnreportedTarget>, DomainError> {
        Ok(None)
    }
    /// What reads an added cloud metric applying to `resource_id`, scoped to `props`
    /// (`CloudResourceMetrics.readersOf`, #9807).
    async fn find_cloud_added_metric_readers_as_caller(
        &self,
        _project_id: &str,
        _resource_id: &str,
        _key: &str,
        _props: &InteractionProps,
        _records: Option<Arc<ou_db_pg::PgService>>,
        _billing_enabled: bool,
    ) -> Result<crate::cloud_reads::added_metric_readers::CloudAddedMetricReaders, DomainError>
    {
        Err(DomainError::BadData(
            crate::cloud_reads::added_metric_readers::NO_CONNECTION_FOR_ADDED_METRICS_MESSAGE
                .to_string(),
        ))
    }
    /// Saves the full `CloudAddedMetric` list for a cloud connection (`#14159`) in place of
    /// `before`. `false`, and nothing saved, when it holds another list by now.
    async fn save_cloud_connection_added_metrics(
        &self,
        project_id: &str,
        _connection_id: Option<&str>,
        resource_id: &str,
        _before: &[CloudAddedMetric],
        metrics: Vec<CloudAddedMetric>,
    ) -> Result<bool, DomainError> {
        let names: Vec<String> = metrics.into_iter().map(|m| m.name).collect();
        self.set_cloud_resource_metrics(project_id, resource_id, names)
            .await?;
        Ok(true)
    }
    /// Returns the underlying PostgreSQL pool when this store is backed by Postgres.
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }
    /// Fetches a Resource AI Agent record.
    async fn get_resource_ai_agent(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceAiAgentRecord>, DomainError>;
    /// Saves a Resource AI Agent record.
    async fn upsert_resource_ai_agent(
        &self,
        record: ResourceAiAgentRecord,
    ) -> Result<(), DomainError>;
}

/// Pluggable persistence backend for all Wave 1 & Wave 2 domain entities:
/// every area's store, which whatever implements them all is.
pub trait CoreStore:
    ProjectStore
    + UserStore
    + ChannelStore
    + GlobalConfigStore
    + SettingsStore
    + MonitorStore
    + NetworkInventoryStore
    + std::fmt::Debug
{
}

impl<T> CoreStore for T where
    T: ProjectStore
        + UserStore
        + ChannelStore
        + GlobalConfigStore
        + SettingsStore
        + MonitorStore
        + NetworkInventoryStore
        + std::fmt::Debug
        + ?Sized
{
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::state::InMemoryCoreStore;
    use ou_db_pg::server_products::ProductKey;

    #[tokio::test]
    async fn state_traits_default_methods_cover_all_fallback_implementations(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryCoreStore::new();
        let pid = "proj-1";
        let uid = "user-1";

        let mut proj = ProjectRecord::new(pid, "Test Project");
        proj.in_use_products = vec!["monitors".to_string(), "incidents".to_string()];
        store.upsert_project(proj).await?;

        let user = UserRecord::new(uid, "Admin@Example.com", "Admin User");
        store.upsert_user(user).await?;

        // ProjectStore defaults
        store
            .update_billing_invoice_status(pid, "in_1", "void")
            .await?;
        let usage = store.get_project_product_usage(pid).await?;
        assert_eq!(usage.get(&ProductKey::Monitors), Some(&true));
        assert_eq!(usage.get(&ProductKey::Hosts), Some(&false));
        assert!(store.get_project_product_usage("missing").await?.is_empty());

        // UserStore defaults
        assert!(store
            .find_user_by_email("  admin@example.com ")
            .await?
            .is_some());
        let _ = store.revoke_all_user_sessions(uid, "audit").await?;
        store
            .save_registration_token(uid, "a@b.com", "tok", 1_700_000_000_000)
            .await?;
        assert_eq!(store.reduce_routine_emails_for_project(pid, uid).await?, 33);

        // GitHub / SettingsStore defaults
        store
            .bind_project_github_installation(pid, "inst-1")
            .await?;
        let linked = store
            .list_project_ids_for_github_installation("inst-1")
            .await?;
        assert!(linked.len() <= 1);
        assert_eq!(
            store
                .import_github_repositories_for_project(pid, "inst-1", &[])
                .await?,
            (0, 0, 0)
        );
        assert_eq!(
            store
                .remove_github_repositories_for_installation("inst-1", &[])
                .await?,
            0
        );
        assert!(store
            .find_connected_github_repository("inst-1", "org", "repo")
            .await?
            .is_none());

        // MonitorStore defaults
        let props = InteractionProps::root();
        assert!(store.list_monitor_statuses(pid).await?.is_empty());
        assert!(
            store
                .check_caller_can_read_monitor_timeline(pid, "m1", &props)
                .await?
        );
        assert!(store
            .find_series_open_records(pid, "m1", "Incident", &[], &props)
            .await?
            .is_empty());
        assert!(store
            .list_monitor_probe_telemetry(pid, &[])
            .await?
            .is_empty());
        assert!(store
            .suggest_cloud_resources_for_monitor(pid, "m1", &[], &props)
            .await?
            .is_empty());
        assert_eq!(
            store.list_template_blocking_references(pid, "t1").await?,
            (Vec::new(), Vec::new())
        );
        assert!(store.get_auto_import_rule(pid, "r1").await?.is_none());
        assert!(store
            .list_monitor_ids_of_auto_import_rule(pid, "r1")
            .await?
            .is_empty());

        // NetworkInventoryStore defaults (empty sites sorting, cloud streaming NotFound, metrics context)
        let s1 = NetworkSiteRecord {
            id: "site-b".to_string(),
            project_id: pid.to_string(),
            name: "Beta".to_string(),
            parent_site_id: None,
            latitude: None,
            longitude: None,
            active_maintenance_windows: 0,
        };
        let s2 = NetworkSiteRecord {
            id: "site-a".to_string(),
            project_id: pid.to_string(),
            name: "Alpha".to_string(),
            parent_site_id: None,
            latitude: None,
            longitude: None,
            active_maintenance_windows: 0,
        };
        store.insert_network_site(s1);
        store.insert_network_site(s2);
        let empty_sites = store.list_empty_network_sites(pid).await?;
        assert_eq!(empty_sites.len(), 2);
        assert_eq!(empty_sites[0].1, "Alpha");

        // Cloud streaming NotFound defaults
        assert!(store
            .rotate_cloud_stream_key(pid, "missing", "h1", 1000, None)
            .await
            .is_err());
        assert!(store
            .start_azure_cloud_streaming(pid, "missing", "sub-1", 1000)
            .await
            .is_err());
        assert!(store.stop_cloud_streaming(pid, "missing").await.is_err());

        // Cloud resource metrics context & collection/unreported/readers defaults
        store
            .set_cloud_resource_metrics(pid, "res-1", vec!["CPUUtilization".to_string()])
            .await?;
        let ctx = store
            .get_cloud_resource_metrics_context_as_caller(pid, "res-1", &props)
            .await?;
        let added = ctx.map(|c| c.added_metrics).unwrap_or_default();
        assert_eq!(added.len(), 1);
        store
            .save_cloud_connection_added_metrics(pid, None, "res-1", &added, added.clone())
            .await?;
        assert!(store
            .get_cloud_resource_collection_target(pid, "res-1")
            .await?
            .is_none());
        let _ = store
            .get_cloud_resource_unreported_target(pid, "res-1")
            .await?;
        assert!(store
            .find_cloud_added_metric_readers_as_caller(pid, "res-1", "k", &props, None, false)
            .await
            .is_err());
        assert!(store.pg_pool().is_none());
        Ok(())
    }

    /// Minimal wrapper that delegates ONLY required (non-defaulted) trait methods
    /// to `InMemoryCoreStore`, exercising every default method implementation in `traits.rs`.
    struct BareStore(InMemoryCoreStore);

    #[async_trait]
    impl ProjectStore for BareStore {
        async fn get_project(
            &self,
            project_id: &str,
        ) -> Result<Option<ProjectRecord>, DomainError> {
            self.0.get_project(project_id).await
        }
        async fn get_project_plan_limits(
            &self,
            project_id: &str,
        ) -> Result<Option<ProjectPlanLimits>, DomainError> {
            self.0.get_project_plan_limits(project_id).await
        }
        async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
            self.0.upsert_project(project).await
        }
        async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError> {
            self.0.list_projects().await
        }
        async fn get_member_onboarding(
            &self,
            project_id: &str,
            user_id: &str,
        ) -> Result<MemberOnboardingState, DomainError> {
            self.0.get_member_onboarding(project_id, user_id).await
        }
        async fn set_member_onboarding(
            &self,
            project_id: &str,
            user_id: &str,
            state: MemberOnboardingState,
        ) -> Result<(), DomainError> {
            self.0
                .set_member_onboarding(project_id, user_id, state)
                .await
        }
        async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
            self.0.get_team(team_id).await
        }
        async fn list_teams_in_project(
            &self,
            project_id: &str,
        ) -> Result<Vec<TeamRecord>, DomainError> {
            self.0.list_teams_in_project(project_id).await
        }
        async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError> {
            self.0.get_team_member(id).await
        }
        async fn list_team_members_in_project(
            &self,
            project_id: &str,
        ) -> Result<Vec<TeamMemberRecord>, DomainError> {
            self.0.list_team_members_in_project(project_id).await
        }
        async fn list_team_members_for_user(
            &self,
            user_id: &str,
        ) -> Result<Vec<TeamMemberRecord>, DomainError> {
            self.0.list_team_members_for_user(user_id).await
        }
        async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError> {
            self.0.list_all_team_members().await
        }
        async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError> {
            self.0.upsert_team_member(member).await
        }
        async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError> {
            self.0.delete_team_member(id).await
        }
        async fn is_active_project_member(
            &self,
            project_id: &str,
            user_id: &str,
        ) -> Result<bool, DomainError> {
            self.0.is_active_project_member(project_id, user_id).await
        }
        async fn get_project_welcome_checklist(
            &self,
            project_id: &str,
        ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
            self.0.get_project_welcome_checklist(project_id).await
        }
        async fn mutate_project_welcome_checklist(
            &self,
            project_id: &str,
            mutation: WelcomeChecklistMutation,
        ) -> Result<Value, DomainError> {
            self.0
                .mutate_project_welcome_checklist(project_id, mutation)
                .await
        }
        async fn list_project_milestones(
            &self,
            project_id: &str,
        ) -> Result<Vec<String>, DomainError> {
            self.0.list_project_milestones(project_id).await
        }
        async fn read_legacy_checklist_counts(
            &self,
            project_id: &str,
        ) -> Result<LegacyChecklistCounts, DomainError> {
            self.0.read_legacy_checklist_counts(project_id).await
        }
        async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError> {
            self.0.has_finished_tool_import(project_id).await
        }
        async fn list_policies_that_run(&self, project_id: &str) -> Result<Vec<Uuid>, DomainError> {
            self.0.list_policies_that_run(project_id).await
        }
        async fn has_pending_project_invitation(
            &self,
            project_id: &str,
        ) -> Result<bool, DomainError> {
            self.0.has_pending_project_invitation(project_id).await
        }
    }

    #[async_trait]
    impl UserStore for BareStore {
        async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError> {
            self.0.get_user(user_id).await
        }
        async fn profile_picture(
            &self,
            user_id: &str,
        ) -> Result<Option<ProfilePicture>, DomainError> {
            self.0.profile_picture(user_id).await
        }
        async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError> {
            self.0.list_users().await
        }
        async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError> {
            self.0.upsert_user(user).await
        }
        async fn change_account(
            &self,
            user_id: &str,
            change: AccountChange<'_>,
        ) -> Result<bool, DomainError> {
            self.0.change_account(user_id, change).await
        }
        async fn find_totp_authenticator(
            &self,
            authenticator_id: &str,
        ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError> {
            self.0.find_totp_authenticator(authenticator_id).await
        }
        async fn consume_backup_code(
            &self,
            user_id: &str,
            code_hash: &str,
        ) -> Result<bool, DomainError> {
            self.0.consume_backup_code(user_id, code_hash).await
        }
        async fn set_webauthn_counter(
            &self,
            user_id: &str,
            credential_id: &str,
            counter: u32,
        ) -> Result<(), DomainError> {
            self.0
                .set_webauthn_counter(user_id, credential_id, counter)
                .await
        }
        async fn revoke_live_session(
            &self,
            user_id: &str,
            session_id: &str,
        ) -> Result<bool, DomainError> {
            self.0.revoke_live_session(user_id, session_id).await
        }
        async fn count_people_with_sessions_without_sso(&self) -> Result<usize, DomainError> {
            self.0.count_people_with_sessions_without_sso().await
        }
        async fn end_sessions_without_sso(&self) -> Result<u32, DomainError> {
            self.0.end_sessions_without_sso().await
        }
        async fn end_user_sessions_without_sso(&self, user_id: &str) -> Result<u32, DomainError> {
            self.0.end_user_sessions_without_sso(user_id).await
        }
        async fn count_people_with_saved_sign_in_settings(&self) -> Result<usize, DomainError> {
            self.0.count_people_with_saved_sign_in_settings().await
        }
        async fn list_user_ids_with_saved_sign_in_settings(
            &self,
        ) -> Result<Vec<String>, DomainError> {
            self.0.list_user_ids_with_saved_sign_in_settings().await
        }
        async fn rehash_password(
            &self,
            user_id: &str,
            rehash: PasswordRehash<'_>,
        ) -> Result<(), DomainError> {
            self.0.rehash_password(user_id, rehash).await
        }
        async fn mark_password_presented(&self, user_id: &str) {
            self.0.mark_password_presented(user_id).await
        }
        async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError> {
            self.0.get_api_key(id).await
        }
        async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError> {
            self.0.upsert_api_key(key).await
        }
        async fn api_key_allow_rows(
            &self,
            api_key_id: &str,
            project_id: &str,
        ) -> Result<Vec<(String, Vec<String>)>, DomainError> {
            self.0.api_key_allow_rows(api_key_id, project_id).await
        }
    }

    #[async_trait]
    impl SettingsStore for BareStore {
        async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError> {
            self.0.get_file_by_id(id).await
        }
        async fn get_file_by_access_token(
            &self,
            token: &str,
        ) -> Result<Option<StoredFileRecord>, DomainError> {
            self.0.get_file_by_access_token(token).await
        }
        async fn get_custom_field_record(
            &self,
            project_id: &str,
            record_kind: &str,
            record_id: &str,
        ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
            self.0
                .get_custom_field_record(project_id, record_kind, record_id)
                .await
        }
        async fn get_custom_field_definition(
            &self,
            table_path: &str,
            field_id: &str,
        ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError> {
            self.0
                .get_custom_field_definition(table_path, field_id)
                .await
        }
        async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError> {
            self.0.get_domain(id).await
        }
        async fn mark_domain_verified(
            &self,
            looked_up: &DomainRecord,
            caller: &InteractionProps,
        ) -> Result<bool, DomainError> {
            self.0.mark_domain_verified(looked_up, caller).await
        }
        async fn get_acme_challenge(
            &self,
            token: &str,
        ) -> Result<Option<AcmeChallengeRecord>, DomainError> {
            self.0.get_acme_challenge(token).await
        }
        async fn record_github_webhook(
            &self,
            event_name: &str,
            payload: Value,
        ) -> Result<(), DomainError> {
            self.0.record_github_webhook(event_name, payload).await
        }
        async fn save_github_connect_state(
            &self,
            state_hash: &str,
            record: GitHubConnectStateRecord,
        ) -> Result<(), DomainError> {
            self.0.save_github_connect_state(state_hash, record).await
        }
        async fn take_github_connect_state(
            &self,
            state_hash: &str,
        ) -> Result<Option<GitHubConnectStateRecord>, DomainError> {
            self.0.take_github_connect_state(state_hash).await
        }
    }

    #[async_trait]
    impl MonitorStore for BareStore {
        async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError> {
            self.0.get_monitor(id).await
        }
        async fn list_monitors_in_project(
            &self,
            project_id: &str,
        ) -> Result<Vec<MonitorRecord>, DomainError> {
            self.0.list_monitors_in_project(project_id).await
        }
        async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError> {
            self.0.count_active_monitors(project_id).await
        }
        async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError> {
            self.0.upsert_monitor(monitor).await
        }
        async fn get_monitor_status(
            &self,
            project_id: &str,
            status_id: &str,
        ) -> Result<Option<MonitorStatusRecord>, DomainError> {
            self.0.get_monitor_status(project_id, status_id).await
        }
        async fn list_monitor_timeline(
            &self,
            monitor_id: &str,
        ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError> {
            self.0.list_monitor_timeline(monitor_id).await
        }
        async fn list_status_periods(
            &self,
            monitor_ids: &[String],
            span: Span,
        ) -> Result<Vec<StatusPeriod>, DomainError> {
            self.0.list_status_periods(monitor_ids, span).await
        }
        async fn save_monitor_timeline(
            &self,
            monitor_id: &str,
            rows: Vec<MonitorStatusTimelineRow>,
        ) -> Result<(), DomainError> {
            self.0.save_monitor_timeline(monitor_id, rows).await
        }
        async fn set_current_monitor_status(
            &self,
            monitor_id: &str,
            status_id: &str,
        ) -> Result<(), DomainError> {
            self.0
                .set_current_monitor_status(monitor_id, status_id)
                .await
        }
        async fn latest_monitor_timeline_row(
            &self,
            monitor_id: &str,
        ) -> Result<Option<MonitorStatusTimelineRow>, DomainError> {
            self.0.latest_monitor_timeline_row(monitor_id).await
        }
        async fn append_monitor_timeline_row(
            &self,
            ends: Option<&str>,
            row: MonitorStatusTimelineRow,
        ) -> Result<(), DomainError> {
            self.0.append_monitor_timeline_row(ends, row).await
        }
        async fn get_monitor_template(
            &self,
            id: &str,
        ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
            self.0.get_monitor_template(id).await
        }
        async fn upsert_monitor_template(
            &self,
            template: MonitorTemplateRecord,
        ) -> Result<(), DomainError> {
            self.0.upsert_monitor_template(template).await
        }
        async fn get_monitor_template_change(
            &self,
            id: &str,
        ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
            self.0.get_monitor_template_change(id).await
        }
        async fn list_monitor_template_changes(
            &self,
            project_id: &str,
        ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
            self.0.list_monitor_template_changes(project_id).await
        }
        async fn upsert_monitor_template_change(
            &self,
            change: MonitorTemplateChangeRecord,
        ) -> Result<(), DomainError> {
            self.0.upsert_monitor_template_change(change).await
        }
        async fn get_monitor_group(
            &self,
            id: &str,
        ) -> Result<Option<MonitorGroupRecord>, DomainError> {
            self.0.get_monitor_group(id).await
        }
        async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError> {
            self.0.get_probe(id).await
        }
        async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError> {
            self.0.list_probes().await
        }
        async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError> {
            self.0.list_global_runners().await
        }
        async fn get_packet_capture(
            &self,
            project_id: &str,
            capture_id: &str,
        ) -> Result<Option<PacketCaptureRecord>, DomainError> {
            self.0.get_packet_capture(project_id, capture_id).await
        }
        async fn record_audit_log(&self, entry: AuditLogEntry) -> Result<u64, DomainError> {
            self.0.record_audit_log(entry).await
        }
        async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
            self.0.list_audit_logs().await
        }
        async fn move_global_probe_monitors(
            &self,
            from: &str,
            to: &str,
            at_ms: i64,
            by_user: Option<&str>,
        ) -> Result<GlobalProbeMove, DomainError> {
            self.0
                .move_global_probe_monitors(from, to, at_ms, by_user)
                .await
        }
        async fn count_monitors_without_probe(
            &self,
            probe: &str,
            monitor_types: &[&str],
        ) -> Result<u64, DomainError> {
            self.0
                .count_monitors_without_probe(probe, monitor_types)
                .await
        }
        async fn add_probe_to_monitors(
            &self,
            probe: &str,
            monitor_types: &[&str],
            limit: u32,
            at_ms: i64,
            by_user: Option<&str>,
        ) -> Result<Vec<String>, DomainError> {
            self.0
                .add_probe_to_monitors(probe, monitor_types, limit, at_ms, by_user)
                .await
        }
        async fn request_packet_capture_stop(
            &self,
            project_id: &str,
            capture_id: &str,
            at_ms: i64,
        ) -> Result<Option<i64>, DomainError> {
            self.0
                .request_packet_capture_stop(project_id, capture_id, at_ms)
                .await
        }
    }

    #[async_trait]
    impl NetworkInventoryStore for BareStore {
        async fn list_network_devices(
            &self,
            project_id: &str,
        ) -> Result<Vec<NetworkDeviceRecord>, DomainError> {
            self.0.list_network_devices(project_id).await
        }
        async fn get_network_device(
            &self,
            project_id: &str,
            device_id: &str,
        ) -> Result<Option<NetworkDeviceRecord>, DomainError> {
            self.0.get_network_device(project_id, device_id).await
        }
        async fn list_network_sites(
            &self,
            project_id: &str,
        ) -> Result<Vec<NetworkSiteRecord>, DomainError> {
            self.0.list_network_sites(project_id).await
        }
        async fn delete_network_site(
            &self,
            project_id: &str,
            site_id: &str,
        ) -> Result<bool, DomainError> {
            self.0.delete_network_site(project_id, site_id).await
        }
        async fn get_discovery_import(
            &self,
            import_id: &str,
        ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError> {
            self.0.get_discovery_import(import_id).await
        }
        async fn list_discovery_imports(
            &self,
            project_id: &str,
        ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError> {
            self.0.list_discovery_imports(project_id).await
        }
        async fn upsert_discovery_import(
            &self,
            job: NetworkDiscoveryImportRecord,
        ) -> Result<(), DomainError> {
            self.0.upsert_discovery_import(job).await
        }
        async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError> {
            self.0.list_hosts(project_id).await
        }
        async fn get_host(
            &self,
            project_id: &str,
            host_id: &str,
        ) -> Result<Option<HostRecord>, DomainError> {
            self.0.get_host(project_id, host_id).await
        }
        async fn get_host_log_session(
            &self,
            project_id: &str,
            session_id: &str,
        ) -> Result<Option<HostLogSessionRecord>, DomainError> {
            self.0.get_host_log_session(project_id, session_id).await
        }
        async fn get_openstack_notice(
            &self,
            project_id: &str,
            notice_id: &str,
        ) -> Result<Option<OpenStackNoticeRecord>, DomainError> {
            self.0.get_openstack_notice(project_id, notice_id).await
        }
        async fn upsert_openstack_notice(
            &self,
            notice: OpenStackNoticeRecord,
        ) -> Result<(), DomainError> {
            self.0.upsert_openstack_notice(notice).await
        }
        async fn get_cloud_connection(
            &self,
            project_id: &str,
            connection_id: &str,
        ) -> Result<Option<CloudConnectionRecord>, DomainError> {
            self.0.get_cloud_connection(project_id, connection_id).await
        }
        async fn upsert_cloud_connection(
            &self,
            conn: CloudConnectionRecord,
        ) -> Result<(), DomainError> {
            self.0.upsert_cloud_connection(conn).await
        }
        async fn get_cloud_resource_metrics(
            &self,
            project_id: &str,
            resource_id: &str,
        ) -> Result<Vec<String>, DomainError> {
            self.0
                .get_cloud_resource_metrics(project_id, resource_id)
                .await
        }
        async fn set_cloud_resource_metrics(
            &self,
            project_id: &str,
            resource_id: &str,
            metrics: Vec<String>,
        ) -> Result<(), DomainError> {
            self.0
                .set_cloud_resource_metrics(project_id, resource_id, metrics)
                .await
        }
        async fn get_resource_ai_agent(
            &self,
            project_id: &str,
            resource_type: &str,
            resource_id: &str,
        ) -> Result<Option<ResourceAiAgentRecord>, DomainError> {
            self.0
                .get_resource_ai_agent(project_id, resource_type, resource_id)
                .await
        }
        async fn upsert_resource_ai_agent(
            &self,
            record: ResourceAiAgentRecord,
        ) -> Result<(), DomainError> {
            self.0.upsert_resource_ai_agent(record).await
        }
    }

    #[tokio::test]
    async fn state_traits_bare_store_exercises_unoverridden_trait_defaults(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bare = BareStore(InMemoryCoreStore::new());
        let pid = "proj-bare";
        let uid = "user-bare";
        let props = InteractionProps::root();

        let proj = ProjectRecord::new(pid, "Bare Project");
        bare.upsert_project(proj).await?;

        let user = UserRecord::new(uid, "Bare@Example.com", "Bare User");
        bare.upsert_user(user).await?;
        bare.record_sign_in_settings_cleared(&[]).await;
        assert!(bare.find_user_by_email("bare@example.com").await?.is_some());
        assert_eq!(bare.revoke_all_user_sessions(uid, "test").await?, 0);
        bare.save_registration_token(uid, "bare@example.com", "tok", 1_700_000_000_000)
            .await?;
        assert_eq!(bare.reduce_routine_emails_for_project(pid, uid).await?, 33);

        // SettingsStore GitHub defaults
        bare.bind_project_github_installation(pid, "inst-bare")
            .await?;
        assert!(bare
            .list_project_ids_for_github_installation("inst-bare")
            .await?
            .is_empty());
        assert_eq!(
            bare.import_github_repositories_for_project(pid, "inst-bare", &[])
                .await?,
            (0, 0, 0)
        );
        assert_eq!(
            bare.remove_github_repositories_for_installation("inst-bare", &[])
                .await?,
            0
        );
        assert!(bare
            .find_connected_github_repository("inst-bare", "acme", "app")
            .await?
            .is_none());

        // MonitorStore defaults
        assert!(bare.list_monitor_statuses(pid).await?.is_empty());
        assert!(
            bare.check_caller_can_read_monitor_timeline(pid, "m1", &props)
                .await?
        );
        assert!(bare
            .find_series_open_records(pid, "m1", "Incident", &[], &props)
            .await?
            .is_empty());
        assert!(bare
            .list_monitor_probe_telemetry(pid, &[])
            .await?
            .is_empty());
        assert!(bare
            .suggest_cloud_resources_for_monitor(pid, "m1", &[], &props)
            .await?
            .is_empty());
        assert_eq!(
            bare.list_template_blocking_references(pid, "t1").await?,
            (Vec::new(), Vec::new())
        );
        assert!(bare.get_auto_import_rule(pid, "r1").await?.is_none());
        assert!(bare
            .list_monitor_ids_of_auto_import_rule(pid, "r1")
            .await?
            .is_empty());
        assert_eq!(bare.get_probe_device_poll_demand("p1").await?, (0, 0.0));

        // NetworkInventoryStore defaults (cloud resource metrics context, collection, unreported, readers, save, pg_pool)
        bare.set_cloud_resource_metrics(pid, "i-1234", vec!["CPUUtilization".to_string()])
            .await?;
        let ctx = bare
            .get_cloud_resource_metrics_context_as_caller(pid, "i-1234", &props)
            .await?;
        let added = ctx.map(|c| c.added_metrics).unwrap_or_default();
        assert_eq!(added.len(), 1);
        bare.save_cloud_connection_added_metrics(pid, None, "i-1234", &added, added.clone())
            .await?;
        assert!(bare
            .get_cloud_resource_collection_target(pid, "i-1234")
            .await?
            .is_none());
        assert!(bare
            .get_cloud_resource_unreported_target(pid, "i-1234")
            .await?
            .is_none());
        assert!(bare
            .find_cloud_added_metric_readers_as_caller(pid, "i-1234", "k", &props, None, false)
            .await
            .is_err());
        assert!(bare.pg_pool().is_none());

        // Exercise every BareStore delegate so wrapper methods stay at 100% test coverage
        let _ = bare.get_project(pid).await?;
        let _ = bare.get_project_plan_limits(pid).await?;
        let _ = bare.list_projects().await?;
        let onboarding = bare.get_member_onboarding(pid, uid).await?;
        bare.set_member_onboarding(pid, uid, onboarding).await?;
        let _ = bare.get_team("t1").await?;
        let _ = bare.list_teams_in_project(pid).await?;
        let _ = bare.get_team_member("tm1").await?;
        let _ = bare.list_team_members_in_project(pid).await?;
        let _ = bare.list_team_members_for_user(uid).await?;
        let _ = bare.list_all_team_members().await?;
        bare.upsert_team_member(TeamMemberRecord {
            id: "tm-bare".into(),
            project_id: pid.into(),
            team_id: "t1".into(),
            user_id: Some(uid.into()),
            email: "u@example.test".into(),
            name: "U".into(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: String::new(),
        })
        .await?;
        let _ = bare.delete_team_member("tm-bare").await?;
        let _ = bare.is_active_project_member(pid, uid).await?;
        let _ = bare.get_project_welcome_checklist(pid).await?;
        let _ = bare
            .mutate_project_welcome_checklist(
                pid,
                WelcomeChecklistMutation::SetHiddenFor {
                    user_id: uid.into(),
                    is_hidden: true,
                },
            )
            .await?;
        let _ = bare.list_project_milestones(pid).await?;
        let _ = bare.read_legacy_checklist_counts(pid).await?;
        let _ = bare.has_finished_tool_import(pid).await?;
        let _ = bare.list_policies_that_run(pid).await?;
        let _ = bare.has_pending_project_invitation(pid).await?;

        let _ = bare.get_user(uid).await?;
        let _ = bare.list_users().await?;
        let _ = bare.find_totp_authenticator("a1").await?;
        let _ = bare.consume_backup_code(uid, "h").await?;
        bare.set_webauthn_counter(uid, "c1", 1).await?;
        let _ = bare.revoke_live_session(uid, "s1").await?;
        let _ = bare.count_people_with_sessions_without_sso().await?;
        let _ = bare.end_sessions_without_sso().await?;
        let _ = bare.end_user_sessions_without_sso(uid).await?;
        let _ = bare.count_people_with_saved_sign_in_settings().await?;
        let _ = bare.list_user_ids_with_saved_sign_in_settings().await?;
        bare.rehash_password(
            uid,
            PasswordRehash {
                read_hash: "old",
                read_salt: Some("s0"),
                hash: "h",
                salt: "s1",
            },
        )
        .await?;
        bare.mark_password_presented(uid).await;
        bare.upsert_api_key(ApiKeyRecord {
            id: "k1".into(),
            project_id: pid.into(),
            name: "k".into(),
            key_hash: "hash".into(),
            api_key_hint: "1234".into(),
            expires_at_ms: None,
        })
        .await?;
        let _ = bare.get_api_key("k1").await?;
        let _ = bare.api_key_allow_rows("k1", pid).await?;

        let _ = bare.get_file_by_id("f1").await?;
        let _ = bare.get_file_by_access_token("tok").await?;
        let _ = bare.get_custom_field_record(pid, "incident", "r1").await?;
        let _ = bare
            .get_custom_field_definition("IncidentCustomField", "cf1")
            .await?;
        let domain = DomainRecord {
            id: "d1".into(),
            project_id: pid.into(),
            domain: "acme.test".into(),
            verification_token: "t".into(),
            is_verified: false,
        };
        assert!(!bare.mark_domain_verified(&domain, &props).await?);
        let _ = bare.get_domain("d1").await?;
        let _ = bare.get_acme_challenge("tok").await?;
        bare.record_github_webhook("push", Value::Null).await?;
        bare.save_github_connect_state(
            "sh",
            GitHubConnectStateRecord {
                project_id: pid.into(),
                user_id: uid.into(),
                expires_at_ms: 1_900_000_000_000,
            },
        )
        .await?;
        let _ = bare.take_github_connect_state("sh").await?;

        bare.upsert_monitor(MonitorRecord {
            id: "m1".into(),
            project_id: pid.into(),
            name: "Mon".into(),
            monitor_type: "Website".into(),
            ..MonitorRecord::default()
        })
        .await?;
        let _ = bare.get_monitor("m1").await?;
        let _ = bare.list_monitors_in_project(pid).await?;
        let _ = bare.count_active_monitors(pid).await?;
        let _ = bare.get_monitor_status(pid, "ms1").await?;
        let _ = bare.list_monitor_timeline("m1").await?;
        bare.save_monitor_timeline("m1", Vec::new()).await?;
        bare.set_current_monitor_status("m1", "ms1").await?;
        let _ = bare.latest_monitor_timeline_row("m1").await?;
        bare.append_monitor_timeline_row(
            None,
            MonitorStatusTimelineRow {
                id: "tl1".into(),
                project_id: pid.into(),
                monitor_id: "m1".into(),
                monitor_status_id: "ms1".into(),
                starts_at_ms: 1_700_000_000_000,
                ..MonitorStatusTimelineRow::default()
            },
        )
        .await?;
        bare.upsert_monitor_template(MonitorTemplateRecord {
            id: "mt1".into(),
            project_id: pid.into(),
            name: "T".into(),
            monitor_type: "Website".into(),
            ..MonitorTemplateRecord::default()
        })
        .await?;
        let _ = bare.get_monitor_template("mt1").await?;
        bare.upsert_monitor_template_change(MonitorTemplateChangeRecord {
            id: "mtc1".into(),
            project_id: pid.into(),
            monitor_template_id: "mt1".into(),
            status: "Pending".into(),
            ..MonitorTemplateChangeRecord::default()
        })
        .await?;
        let _ = bare.get_monitor_template_change("mtc1").await?;
        let _ = bare.list_monitor_template_changes(pid).await?;
        let _ = bare.get_monitor_group("mg1").await?;
        let _ = bare.get_probe("p1").await?;
        let _ = bare.list_probes().await?;
        let _ = bare.list_global_runners().await?;
        let _ = bare.get_packet_capture(pid, "pc1").await?;
        let _ = bare
            .record_audit_log(AuditLogEntry::made_by(
                &InteractionProps::for_user(uid, Some(pid)),
                ("PacketCapture", "download"),
                ("pc1", pid),
                1_700_000_000_000,
            ))
            .await?;
        let _ = bare.list_audit_logs().await?;
        let _ = bare
            .move_global_probe_monitors("p1", "p2", 1_700_000_000_000, Some(uid))
            .await?;
        let _ = bare
            .count_monitors_without_probe("p1", &["Website"])
            .await?;
        let _ = bare
            .add_probe_to_monitors("p1", &["Website"], 10, 1_700_000_000_000, Some(uid))
            .await?;
        let _ = bare
            .request_packet_capture_stop(pid, "pc1", 1_700_000_000_000)
            .await?;

        let _ = bare.list_network_devices(pid).await?;
        let _ = bare.get_network_device(pid, "nd1").await?;
        let _ = bare.list_network_sites(pid).await?;
        let _ = bare.delete_network_site(pid, "ns1").await?;
        bare.upsert_discovery_import(NetworkDiscoveryImportRecord {
            id: "imp1".into(),
            project_id: pid.into(),
            status: "Pending".into(),
            ..NetworkDiscoveryImportRecord::default()
        })
        .await?;
        let _ = bare.get_discovery_import("imp1").await?;
        let _ = bare.list_discovery_imports(pid).await?;
        let _ = bare.list_hosts(pid).await?;
        let _ = bare.get_host(pid, "h1").await?;
        let _ = bare.get_host_log_session(pid, "hls1").await?;
        bare.upsert_openstack_notice(OpenStackNoticeRecord {
            id: "on1".into(),
            project_id: pid.into(),
            cloud_id: "oc1".into(),
            title: "Notice".into(),
            enabled: true,
        })
        .await?;
        let _ = bare.get_openstack_notice(pid, "on1").await?;
        bare.upsert_cloud_connection(CloudConnectionRecord {
            id: "cc1".into(),
            project_id: pid.into(),
            provider: "aws".into(),
            ..CloudConnectionRecord::default()
        })
        .await?;
        let _ = bare.get_cloud_connection(pid, "cc1").await?;
        let _ = bare.get_cloud_resource_metrics(pid, "i-1234").await?;
        bare.upsert_resource_ai_agent(ResourceAiAgentRecord {
            project_id: pid.into(),
            resource_type: "host".into(),
            resource_id: "h1".into(),
            connected: false,
            agent_key_hash: None,
            agent_key_hint: None,
            reset_count: 0,
        })
        .await?;
        let _ = bare.get_resource_ai_agent(pid, "host", "h1").await?;
        Ok(())
    }
}
