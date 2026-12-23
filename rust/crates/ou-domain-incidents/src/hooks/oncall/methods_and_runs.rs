use super::*;
use ou_config::should_block_private_addresses;

// ============================================================================
// NotificationMethodHooks: cascade delete UserNotificationRule (#14414 F8),
// Webhook URL validation & Workspace method provisioning (#14416 F5)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VerifiableChannel {
    Email,
    Sms,
    Call,
    WhatsApp,
    Telegram,
}

pub(super) enum MethodHookKind {
    Standard,
    Verifiable(VerifiableChannel),
    Webhook,
    Workspace {
        workspace_type: &'static str,
        account_id_col: &'static str,
        account_name_col: &'static str,
    },
}

pub(super) struct NotificationMethodHooks {
    pub(super) rule_column: &'static str,
    pub(super) kind: MethodHookKind,
    pub(super) postgres: Option<PgPool>,
    pub(super) encryption_secret: String,
    pub(super) billing_enabled: bool,
}

#[derive(Debug, Clone)]
pub(super) struct PendingVerificationDispatch {
    pub(super) channel: VerifiableChannel,
    pub(super) code: String,
}

pub(super) const VERIFICATION_CODE_HASH_SCHEME: &str = "v1";
pub(super) const VERIFICATION_CODE_EXPIRY_MINUTES: i64 = 15;
pub(super) const TELEGRAM_TOKEN_TIME_LENGTH: usize = 8;

pub(super) fn generate_six_digit_verification_code() -> String {
    let n: u32 = rand::thread_rng().gen_range(0..1_000_000);
    format!("{n:06}")
}

/// Keyed HMAC-SHA256 digest matching Node's `VerificationCode.hashCode` and
/// `ou_domain_core::users::compute_verification_code_digest` (`#14451` Finding 1).
pub(super) fn compute_channel_verification_digest(
    encryption_secret: &str,
    item_id: &str,
    code: &str,
) -> String {
    let message: String = [
        VERIFICATION_CODE_HASH_SCHEME,
        &item_id.to_ascii_lowercase(),
        code.trim(),
    ]
    .iter()
    .map(|part| format!("{}:{part}", part.encode_utf16().count()))
    .collect();
    hex::encode(ou_crypto::derive_purpose_key(encryption_secret, &message))
}

pub(super) fn base36_u64(mut value: u64) -> String {
    let mut digits = Vec::new();
    loop {
        let digit = u32::try_from(value % 36).unwrap_or(0);
        digits.push(char::from_digit(digit, 36).unwrap_or('0'));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// Mints a Telegram linking token matching Node's `TelegramVerificationToken.mint`.
pub(super) fn mint_telegram_verification_token(now_ms: i64) -> String {
    let issued_at = u64::try_from(now_ms.div_euclid(1_000)).unwrap_or(0);
    let mut random = [0u8; 32];
    rand::thread_rng().fill(&mut random[..]);
    format!(
        "{:0>width$}_{}",
        base36_u64(issued_at),
        URL_SAFE_NO_PAD.encode(random),
        width = TELEGRAM_TOKEN_TIME_LENGTH
    )
}

impl NotificationMethodHooks {
    pub(super) fn effective_encryption_secret(&self) -> String {
        if !self.encryption_secret.is_empty() {
            return self.encryption_secret.clone();
        }
        EnvSource::from_process_env()
            .ok()
            .and_then(|e| e.encryption_secret())
            .unwrap_or_default()
    }

    fn build_verification_mail_service(
        &self,
        pool: &PgPool,
        env: &EnvSource,
    ) -> (Arc<MailService>, String) {
        let mut warnings = Vec::new();
        let block_private =
            should_block_private_addresses(env, self.billing_enabled, &mut warnings);
        let protocol = env
            .get_non_empty("HTTP_PROTOCOL")
            .unwrap_or_else(|| "http".to_string());
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let base_url = format!("{protocol}://{}", host.trim_end_matches('/'));
        let enc_secret = env.encryption_secret_or_default();
        let pg_cfg = PgServiceConfig {
            encryption_secret: enc_secret,
            previous_encryption_secret: env.previous_encryption_secret(),
            ..PgServiceConfig::default()
        };
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            pg_cfg,
        ));
        let store = Arc::new(PgEmailStore::new(pg_service));
        let transports = Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(block_private),
        ));
        let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
            .iter()
            .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
            .collect();
        let env_reading = read_server_email_environment(&values);
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled: self.billing_enabled,
            server_support_email: None,
            year: None,
        };
        let mail = Arc::new(MailService::new(
            store,
            transports,
            env_reading,
            render_settings,
            format!("{base_url}/admin"),
        ));
        (mail, base_url)
    }

    pub(super) async fn dispatch_verification_code(
        &self,
        pool: &PgPool,
        channel: VerifiableChannel,
        code: &str,
        created: &PgRow,
    ) {
        let destination = match channel {
            VerifiableChannel::Email => created.get("email").and_then(Value::as_str),
            VerifiableChannel::Sms | VerifiableChannel::Call | VerifiableChannel::WhatsApp => {
                created.get("phone").and_then(Value::as_str)
            }
            VerifiableChannel::Telegram => return,
        };
        let Some(destination) = destination.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        let project_id = created
            .get("projectId")
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok());
        let user_id = created
            .get("userId")
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok());

        let mut env = EnvSource::from_process_env().unwrap_or_default();
        let enc_secret = self.effective_encryption_secret();
        if !enc_secret.is_empty() && env.encryption_secret().is_none() {
            env.set("ENCRYPTION_SECRET", enc_secret);
        }
        let (mail_service, base_url) = self.build_verification_mail_service(pool, &env);

        let dispatcher = ChannelDispatcher::new(
            pool.clone(),
            Some(mail_service),
            &env,
            self.billing_enabled,
            base_url,
        );
        let about = NotificationAbout {
            project_id,
            user_id,
            ..NotificationAbout::default()
        };

        let outcome = match channel {
            VerifiableChannel::Email => {
                let envelope = build_channel_verification_email(code);
                dispatcher
                    .send_email(destination, envelope, &about, None)
                    .await
            }
            VerifiableChannel::Sms => {
                let text = build_channel_verification_sms(code);
                dispatcher.send_sms(destination, &text, &about).await
            }
            VerifiableChannel::Call => {
                let (plain, steps) = build_channel_verification_call(code);
                dispatcher
                    .make_call(destination, &plain, &steps, "en", None, &about)
                    .await
            }
            VerifiableChannel::WhatsApp => {
                let wa = build_whatsapp_verification_code(code);
                dispatcher
                    .send_whatsapp(
                        destination,
                        &wa.template_key,
                        &wa.language_code,
                        &wa.body_template,
                        &wa.ordered_param_names,
                        &wa.variables,
                        &wa.preview_text,
                        &about,
                    )
                    .await
            }
            VerifiableChannel::Telegram => return,
        };
        if !outcome.sent {
            warn!(
                channel = ?channel,
                status = %outcome.log_status,
                reason = %outcome.status_message,
                "Best-effort verification code dispatch did not deliver on channel create"
            );
        }
    }
}

pub(super) fn validate_user_webhook_url(raw: &str) -> Result<String, DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return refuse("Webhook URL is required.");
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        DbError::BadData("Webhook URL must be a valid http:// or https:// URL.".to_string())
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return refuse("Webhook URL must start with http:// or https://.");
    }
    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        return refuse("Webhook URL must include a host.");
    }
    Ok(parsed.to_string())
}

#[async_trait]
impl ModelHooks for NotificationMethodHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let mut pending_dispatch: Option<PendingVerificationDispatch> = None;
        match self.kind {
            MethodHookKind::Standard => {}
            MethodHookKind::Verifiable(channel) => {
                if !create_by.props.is_root {
                    create_by
                        .data
                        .insert("isVerified".to_string(), Value::Bool(false));
                }
                let is_verified = create_by
                    .data
                    .get("isVerified")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let item_id = create_by
                    .data
                    .get("_id")
                    .and_then(read_id)
                    .unwrap_or_else(|| {
                        let id = Uuid::new_v4().to_string();
                        create_by
                            .data
                            .insert("_id".to_string(), Value::String(id.clone()));
                        id
                    });

                match channel {
                    VerifiableChannel::Telegram => {
                        // Never accept a caller-selected bearer token (nor `ou-model-hooks`'s
                        // generic 6-digit verification code default): every `UserTelegram`
                        // create gets a fresh server-minted 256-bit linking capability,
                        // matching Node's `UserTelegramService.onBeforeCreate`.
                        let token = mint_telegram_verification_token(Utc::now().timestamp_millis());
                        create_by
                            .data
                            .insert("verificationCode".to_string(), Value::String(token));
                    }
                    VerifiableChannel::Email
                    | VerifiableChannel::Sms
                    | VerifiableChannel::Call
                    | VerifiableChannel::WhatsApp => {
                        let secret = self.effective_encryption_secret();
                        if is_verified {
                            if !is_set(&create_by.data, "verificationCode") {
                                let code = generate_six_digit_verification_code();
                                let digest =
                                    compute_channel_verification_digest(&secret, &item_id, &code);
                                create_by
                                    .data
                                    .insert("verificationCode".to_string(), Value::String(digest));
                            }
                        } else {
                            let code = generate_six_digit_verification_code();
                            let digest =
                                compute_channel_verification_digest(&secret, &item_id, &code);
                            let now = Utc::now();
                            let expires_at =
                                now + ChronoDuration::minutes(VERIFICATION_CODE_EXPIRY_MINUTES);
                            create_by
                                .data
                                .insert("verificationCode".to_string(), Value::String(digest));
                            create_by.data.insert(
                                "verificationCodeExpiresAt".to_string(),
                                Value::String(expires_at.to_rfc3339()),
                            );
                            create_by
                                .data
                                .insert("verificationFailedAttempts".to_string(), json!(0));
                            create_by.data.insert(
                                "verificationCodeSentAt".to_string(),
                                Value::String(now.to_rfc3339()),
                            );
                            pending_dispatch = Some(PendingVerificationDispatch { channel, code });
                        }
                    }
                }
            }
            MethodHookKind::Webhook => {
                let raw = create_by
                    .data
                    .get("webhookUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let validated = validate_user_webhook_url(raw)?;
                create_by
                    .data
                    .insert("webhookUrl".to_string(), json!(validated));
            }
            MethodHookKind::Workspace {
                workspace_type,
                account_id_col,
                account_name_col,
            } => {
                let Some(project_id) =
                    project_of(&create_by.data, create_by.props.tenant_id.as_deref())
                else {
                    return refuse("projectId is required");
                };
                let user_id = read_consistent(&create_by.data, &USER_KEYS, "User")?
                    .or(create_by.props.user_id.clone());
                if let Some(ref uid) = user_id {
                    stamp(&mut create_by.data, &USER_KEYS, Some(uid));
                    // Refuse duplicates for (projectId, userId).
                    let dup = ctx
                        .service
                        .count_by(
                            ctx.table,
                            object([("projectId", json!(project_id)), ("userId", json!(uid))]),
                            None,
                            &InteractionProps::root(),
                            false,
                        )
                        .await?;
                    if dup.count > 0 {
                        return refuse(format!(
                            "You already have a {workspace_type} notification method in this project."
                        ));
                    }
                    // Look up WorkspaceUserAuthToken to populate account ID/name if missing.
                    let has_account_id = create_by
                        .data
                        .get(account_id_col)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_account_id {
                        if let (Some(ref pool), Ok(proj_uuid), Ok(user_uuid)) = (
                            &self.postgres,
                            Uuid::parse_str(&project_id),
                            Uuid::parse_str(uid),
                        ) {
                            let token_row: Option<(String, Value)> = sqlx::query_as(
                                r#"SELECT "workspaceUserId", "miscData"
                                   FROM "WorkspaceUserAuthToken"
                                   WHERE "projectId" = $1
                                     AND "userId" = $2
                                     AND "workspaceType" = $3
                                     AND "deletedAt" IS NULL
                                   ORDER BY "updatedAt" DESC
                                   LIMIT 1"#,
                            )
                            .bind(proj_uuid)
                            .bind(user_uuid)
                            .bind(workspace_type)
                            .fetch_optional(pool)
                            .await
                            .ok()
                            .flatten();
                            if let Some((ws_uid, misc)) = token_row {
                                create_by
                                    .data
                                    .insert(account_id_col.to_string(), json!(ws_uid));
                                if !is_set(&create_by.data, account_name_col) {
                                    if let Some(name) = misc
                                        .get("userName")
                                        .or_else(|| misc.get("displayName"))
                                        .or_else(|| misc.get("name"))
                                        .and_then(Value::as_str)
                                    {
                                        create_by
                                            .data
                                            .insert(account_name_col.to_string(), json!(name));
                                    }
                                }
                                create_by
                                    .data
                                    .insert("isVerified".to_string(), Value::Bool(true));
                            } else if !create_by.props.is_root {
                                return refuse(format!(
                                    "Connect your {workspace_type} account in this project first before adding it as a notification method."
                                ));
                            }
                        }
                    } else {
                        create_by
                            .data
                            .insert("isVerified".to_string(), Value::Bool(true));
                    }
                }
            }
        }
        match pending_dispatch {
            Some(dispatch) => Ok(OnCreate::with_carry_forward(
                create_by,
                CarryForward::new(dispatch),
            )),
            None => Ok(OnCreate::new(create_by)),
        }
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(dispatch) = on_create
            .carry_forward
            .take::<PendingVerificationDispatch>()
        {
            if let Some(ref pool) = self.postgres {
                self.dispatch_verification_code(pool, dispatch.channel, &dispatch.code, &created)
                    .await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if matches!(self.kind, MethodHookKind::Webhook) {
            if let Some(raw) = update_by.data.get("webhookUrl").and_then(Value::as_str) {
                let validated = validate_user_webhook_url(raw)?;
                update_by
                    .data
                    .insert("webhookUrl".to_string(), json!(validated));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// Deletes referencing `UserNotificationRule` rows whenever a contact method is deleted
    /// so dangling rules never block zero-rule fallback (`#14414` Finding 8).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&object([("_id", json!(true))])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.get("_id").and_then(read_id))
            .filter_map(|s| Uuid::parse_str(&s).ok())
            .collect();
        if !ids.is_empty() {
            if let Some(ref pool) = self.postgres {
                if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "UserNotificationRule"
                       SET "deletedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "{col}" = ANY($1) AND "deletedAt" IS NULL"#,
                    col = self.rule_column
                )))
                .bind(&ids)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        rule_column = self.rule_column,
                        error = %err,
                        "Failed soft-deleting UserNotificationRule rows for deleted channel"
                    );
                }
            } else if let Ok(rule_table) = table("UserNotificationRule") {
                let id_strs: Vec<String> = ids.iter().map(Uuid::to_string).collect();
                let _ = ctx
                    .service
                    .delete_by(
                        rule_table,
                        DeleteBy::new(
                            object([(
                                self.rule_column,
                                json!({"_type": "Includes", "value": id_strs}),
                            )]),
                            InteractionProps::root(),
                        ),
                    )
                    .await;
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// What a create of a run that names no policy is told, unless it is OneUptime's own direct
/// page (`ON_CALL_POLICY_REQUIRED_MESSAGE`).
pub const ON_CALL_POLICY_REQUIRED_MESSAGE: &str = "On-Call Policy ID is required. To page people, a team or an on-call schedule without an on-call policy, use a workflow's Page Users, Page a Team or Page Whoever Is On Call step.";
/// What a create of a test page's run is told: tests are sent where who may send them and how
/// often are checked (`ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE`).
pub const ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE: &str = "A test page is sent with Send test page or Test this policy, which check who may send it and how often. It can't be created as an execution log.";
/// What a run of an archived policy says (`ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE`).
pub const ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE: &str =
    "Not executed: this on-call policy is archived, so it paged no one. Unarchive it to use it again.";
/// What a run scheduled to page says (`ON_CALL_RUN_SCHEDULED_MESSAGE`).
pub(super) const ON_CALL_RUN_SCHEDULED_MESSAGE: &str = "Scheduled.";
/// The two names of the person who started a run by hand, ID column first.
pub(super) const TRIGGERED_BY_KEYS: [&str; 2] = ["triggeredByUserId", "triggeredByUser"];

/// What a run's `onBeforeCreate` hands on to its `onCreateSuccess`: a run of an archived
/// policy is written, saying why it paged no one, and starts no escalation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallRunCreateCarryForward {
    /// The run's policy is archived.
    pub is_policy_archived: bool,
}

/// A run of an on-call policy (`OnCallDutyPolicyExecutionLogService`).
pub(super) struct RunHooks {
    pub(super) postgres: Option<PgPool>,
    /// Where the Dashboard is, for the policy's link in its record's feed.
    pub(super) dashboard_url: DashboardUrl,
    /// Refreshes any kept `OnCallPolicyRun:<id>` live workspace messages.
    pub(super) run_messages: Option<RunMessageRefresher>,
    /// Posts or refreshes the run's live workspace message (`WorkspaceUpdateKind::Paging`).
    pub(super) workspace_messaging: Arc<dyn WorkspaceMessaging>,
    /// Shared cache for remembering failed initial run feed entries (`OnCallRunStartedFeedPending`).
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
}

impl RunHooks {
    /// What a run written through the records' service tells its record's feed with
    /// ([`crate::paging_feed::runs`]).
    pub(super) fn feed<'a>(&'a self, ctx: HookContext<'a>) -> Option<PagingFeedDeps<'a>> {
        Some(PagingFeedDeps {
            pool: self.postgres.as_ref()?,
            service: ctx.service,
            dashboard_url: &self.dashboard_url,
            run_messages: self.run_messages.as_ref(),
            workspace_messaging: Some(self.workspace_messaging.as_ref()),
            cache: self.cache.as_deref(),
        })
    }
}

/// When paging starts, in Node's words for a run that waits for no hours of its own
/// (`getOnCallPolicyRunWaitingMessage` and `WorkingHours.describeMoment`, in UTC): the day
/// of the week within the week, else the date, with the year when it is another.
pub(super) fn waiting_message(paging_starts_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let days_ahead = (paging_starts_at.date_naive() - now.date_naive()).num_days();
    let day = if (0..7).contains(&days_ahead) {
        paging_starts_at.format("%a").to_string()
    } else if paging_starts_at.year() == now.year() {
        paging_starts_at.format("%a, %b %-d").to_string()
    } else {
        paging_starts_at.format("%a, %b %-d, %Y").to_string()
    };
    format!(
        "Waiting. Paging starts {day} {} (UTC).",
        paging_starts_at.format("%H:%M")
    )
}

/// Whether `value`, a status or a message, is one Node reads as left out.
pub(super) fn is_left_out(value: Option<&Value>) -> bool {
    js::is_falsy(value)
}

#[async_trait]
impl ModelHooks for RunHooks {
    /// A run of the policy it names: one that names none is a direct page and a test page is
    /// sent where it is checked, so neither is the caller's to write; a run paging later is
    /// written waiting, every other scheduled; the person who started it by hand is named; and
    /// a run of an archived policy is written as the error it is.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // base: ProjectReferencesService.onBeforeCreate, in PgService's shared layer.
        let is_root = create_by.props.is_root;
        let policy_id = read_consistent(&create_by.data, &POLICY_KEYS, "On-Call Policy")?;
        if !is_root && policy_id.is_none() {
            return refuse(ON_CALL_POLICY_REQUIRED_MESSAGE);
        }
        if !is_root && create_by.data.get("userNotificationEventType") == Some(&json!("Test Page"))
        {
            return refuse(ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE);
        }
        let now = Utc::now();
        let user_id = create_by.props.user_id.clone();
        let data = &mut create_by.data;
        let paging_starts_at = data
            .get("pagingStartsAt")
            .filter(|at| !js::is_falsy(Some(at)))
            .and_then(moment_of)
            .filter(|at| *at > now);
        let waiting = json!("Waiting");
        if let Some(paging_starts_at) = paging_starts_at {
            if data.get("status") != Some(&waiting) {
                data.insert("status".to_string(), waiting);
                data.insert("statusMessage".to_string(), json!(""));
            }
            if is_left_out(data.get("statusMessage")) {
                data.insert(
                    "statusMessage".to_string(),
                    json!(waiting_message(paging_starts_at, now)),
                );
            }
        } else {
            data.remove("pagingStartsAt");
            // Paging now: there is no hold for OneUptime AI to keep either.
            data.remove("aiHoldOutcome");
            if data.get("status") == Some(&waiting) {
                data.insert("status".to_string(), json!("Scheduled"));
                data.insert("statusMessage".to_string(), json!(""));
            }
        }
        if is_left_out(data.get("status")) {
            data.insert("status".to_string(), json!("Scheduled"));
        }
        if is_left_out(data.get("statusMessage")) {
            data.insert(
                "statusMessage".to_string(),
                json!(ON_CALL_RUN_SCHEDULED_MESSAGE),
            );
        }
        if let Some(user_id) = user_id.as_deref() {
            stamp(data, &TRIGGERED_BY_KEYS, Some(user_id));
        }
        data.insert("onCallPolicyExecutionRepeatCount".to_string(), json!(1));
        let is_policy_archived = match policy_id {
            Some(policy_id) => is_policy_archived(ctx, &policy_id).await?,
            None => false,
        };
        if is_policy_archived {
            data.insert("status".to_string(), json!("Error"));
            data.insert(
                "statusMessage".to_string(),
                json!(ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE),
            );
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(OnCallRunCreateCarryForward { is_policy_archived }),
        ))
    }

    /// A policy's run says in its record's feed that it started paging, or that it waits to
    /// (`onCreateSuccess`); an archived policy's run, a direct page and a test page say
    /// nothing as they are created.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let run_id = created
            .get("_id")
            .and_then(read_id)
            .and_then(|id| Uuid::parse_str(&id).ok());
        if let (Some(feed), Some(run_id)) = (self.feed(ctx), run_id) {
            tell_run(feed, run_id, RunFeedNews::Created).await;
        }
        Ok(created)
    }

    /// Each run an update modifies refreshes its live workspace message (`OnCallPolicyRunMessage.refresh`),
    /// and when its status is feed news, says in its record's feed how it ended
    /// (`onUpdateSuccess`, `addRunStatusToFeed`).
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(feed) = self.feed(ctx) else {
            return Ok(());
        };
        let status = on_update
            .update_by
            .data
            .get("status")
            .and_then(Value::as_str);
        if is_run_status_feed_news(status) {
            for run_id in updated_ids {
                tell_run(feed, *run_id, RunFeedNews::StatusWritten).await;
            }
        } else {
            // Node's `OnCallDutyPolicyExecutionLogService.onUpdateSuccess`: every run update
            // (status, escalation rule, repeat, acknowledgement) refreshes the live run message.
            for run_id in updated_ids {
                refresh_run_message(feed, Some(*run_id));
            }
        }
        Ok(())
    }
}

/// Whether the policy `policy_id` is archived, read as OneUptime (`isPolicyArchived`).
pub(super) async fn is_policy_archived(
    ctx: HookContext<'_>,
    policy_id: &str,
) -> Result<bool, DbError> {
    if !is_uuid(policy_id) {
        return Ok(false);
    }
    let select = object([("isArchived", json!(true))]);
    let found = ctx
        .service
        .find_by(
            table("OnCallDutyPolicy")?,
            object([("_id", json!(policy_id))]),
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .is_some_and(|policy| policy.get("isArchived") == Some(&json!(true))))
}

/// A page of a person by an on-call run (`UserOnCallLogService`).
pub(super) struct PageHooks {
    pub(super) undelivered_levels: UndeliveredLevelsRelay,
}

#[async_trait]
impl ModelHooks for PageHooks {
    /// Every page starts Scheduled, and its start runs its rules - except a page merged into
    /// the person's open page from another policy's run, which starts Already Paged and runs
    /// none (`OnCallPageMerge`).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_merged = create_by.data.get("status") == Some(&json!("Already Paged"))
            && is_set(&create_by.data, "mergedIntoUserOnCallLogId");
        if !is_merged {
            create_by
                .data
                .insert("status".to_string(), json!("Scheduled"));
        }
        Ok(OnCreate::new(create_by))
    }

    /// A page's status is its step's in the run's timeline: a page sent, failed, under way,
    /// scheduled, passed on or merged says so on the step that paged the person - but a step
    /// the person passed the page on from stays that way, one that already says what became
    /// of the page (skipped, failed, acknowledged, merged) is not told it was sent, and only a
    /// step that reached its person is passed on. A status no page has is refused.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let Some(status) = data
            .get("status")
            .filter(|status| !js::is_falsy(Some(status)))
        else {
            return Ok(());
        };
        let root = InteractionProps::root();
        let select = object([
            ("_id", json!(true)),
            ("onCallDutyPolicyExecutionLogTimelineId", json!(true)),
        ]);
        let pages = ctx
            .service
            .find_by(
                ctx.table,
                on_update.update_by.query.clone(),
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root,
                false,
            )
            .await?
            .rows;
        let step_status = match status.as_str() {
            Some("Completed") => "Notification Sent",
            Some("Error") => "Error",
            Some("Executing") => "Executing",
            Some("Scheduled" | "Started") => "Started",
            Some("Passed On") => "Passed On",
            Some("Already Paged") => "Already Paged",
            _ => return refuse("Invalid status"),
        };
        let steps = table("OnCallDutyPolicyExecutionLogTimeline")?;
        let step_ids = pages.iter().filter_map(|page| {
            page.get("onCallDutyPolicyExecutionLogTimelineId")
                .and_then(read_id)
                .and_then(|id| Uuid::parse_str(&id).ok())
        });
        for step_id in step_ids {
            let step = ctx
                .service
                .find_by(
                    steps,
                    object([("_id", json!(step_id.to_string()))]),
                    Some(&object([("status", json!(true))])),
                    None,
                    0,
                    1,
                    &root,
                    false,
                )
                .await?;
            let now = step
                .rows
                .first()
                .and_then(|step| step.get("status"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let keeps_its_status = now == "Passed On"
                || (step_status == "Notification Sent"
                    && [
                        "Skipped",
                        "Error",
                        "Successfully Acknowledged",
                        "Already Paged",
                    ]
                    .contains(&now))
                || (step_status == "Passed On"
                    && ["Skipped", "Error", "Successfully Acknowledged"].contains(&now));
            if keeps_its_status {
                continue;
            }
            let mut written = object([("status", json!(step_status))]);
            if let Some(message) = data.get("statusMessage") {
                written.insert("statusMessage".to_string(), message.clone());
            }
            ctx.service
                .update_one_by_id(steps, step_id, written, None, &root)
                .await?;
        }
        // A page that has sent all it was going to - a text reported undelivered while its
        // call was still to come, say, and then the call failed too - may leave its level with
        // no page that can reach anybody.
        if matches!(status.as_str(), Some("Completed" | "Error")) {
            self.undelivered_levels
                .check_in_background(updated_ids.to_vec());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
    use ou_notifications::email_settings::{EmailServer, MailTransportType};
    use ou_notifications::email_templates::EmailEnvelope;

    #[tokio::test]
    async fn verification_mail_service_blocks_private_smtp_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let cloud_hooks = NotificationMethodHooks {
            rule_column: "userEmailId",
            kind: MethodHookKind::Verifiable(VerifiableChannel::Email),
            postgres: Some(pool.clone()),
            encryption_secret: "secret".to_string(),
            billing_enabled: true,
        };
        let cloud_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let (cloud_mail, _) = cloud_hooks.build_verification_mail_service(&pool, &cloud_env);
        assert!(format!("{cloud_mail:?}").contains("block_private_addresses: true"));
        for host in ["10.0.0.1", "192.168.1.10"] {
            let email = OutgoingEmail {
                to_email: "user@acme.test".to_string(),
                envelope: EmailEnvelope {
                    subject: "Verify".to_string(),
                    is_subject_literal: true,
                    body: Some("<p>code</p>".to_string()),
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let opts = EmailSendOptions {
                email_server: Some(EmailServer {
                    id: Some("smtp-1".to_string()),
                    transport_type: MailTransportType::Smtp,
                    host: Some(host.to_string()),
                    port: Some(2525),
                    from_email: "noreply@acme.test".to_string(),
                    from_name: "Acme".to_string(),
                    ..EmailServer::default()
                }),
                ..EmailSendOptions::default()
            };
            let err = cloud_mail
                .send(&email, &opts)
                .await
                .err()
                .ok_or("expected private SMTP refusal")?;
            assert!(
                err.to_string().contains("private network address"),
                "expected private network refusal for {host}, got: {err}"
            );
        }

        let self_hosted_hooks = NotificationMethodHooks {
            rule_column: "userEmailId",
            kind: MethodHookKind::Verifiable(VerifiableChannel::Email),
            postgres: Some(pool.clone()),
            encryption_secret: "secret".to_string(),
            billing_enabled: false,
        };
        let self_hosted_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let (self_hosted_mail, _) =
            self_hosted_hooks.build_verification_mail_service(&pool, &self_hosted_env);
        assert!(format!("{self_hosted_mail:?}").contains("block_private_addresses: false"));
        Ok(())
    }
}
