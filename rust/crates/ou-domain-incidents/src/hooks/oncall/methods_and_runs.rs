use super::*;
use ou_auth::exposes_verification_code_for_e2e;
use ou_auth::way_to_be_paged::WayToBePaged;
use ou_config::should_block_private_addresses;
use ou_db_pg::on_call_run_feed::ON_CALL_RUN_SCHEDULED_MESSAGE;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier, SsrfPolicy,
    WEBHOOK_PRIVATE_NETWORK_HINT,
};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::model_hooks::only_links_made_by_sign_in;
use ou_notifications::project_messaging::{CannotSend, PaidMessagingChannel};
use ou_notifications::user_notification_rule_defaults::VerifiedNotificationMethod;
use ou_notifications::workspace_bot_posts::cannot_post_as_bot_reason;
use ou_notifications::workspace_connection::read_project_auth;
use ou_notifications::workspace_refusal::workspace_display_name;
use sqlx::PgConnection;
use std::future::Future;
use std::net::IpAddr;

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
    /// A number whose calls are routed as its person's own. No rule pages by it.
    IncomingCallNumber,
}

impl VerifiableChannel {
    /// What its code goes out on, and the project pays for; `None` for email.
    fn paid_channel(self) -> Option<PaidMessagingChannel> {
        match self {
            Self::Email => None,
            Self::Sms | Self::IncomingCallNumber => Some(PaidMessagingChannel::Sms),
            Self::Call => Some(PaidMessagingChannel::Call),
            Self::WhatsApp => Some(PaidMessagingChannel::WhatsApp),
            Self::Telegram => Some(PaidMessagingChannel::Telegram),
        }
    }

    /// What its code verifies. `None` for Telegram: whoever adds it sends the code to the bot.
    fn verified_method(self) -> Option<VerifiedMethod> {
        match self {
            Self::Email => Some(VerifiedMethod::Email),
            Self::Sms => Some(VerifiedMethod::Sms),
            Self::Call => Some(VerifiedMethod::Call),
            Self::WhatsApp => Some(VerifiedMethod::WhatsApp),
            Self::IncomingCallNumber => Some(VerifiedMethod::IncomingCallNumber),
            Self::Telegram => None,
        }
    }
}

pub(super) enum MethodHookKind {
    Standard,
    Verifiable(VerifiableChannel),
    Webhook,
    Workspace {
        workspace_type: WorkspaceType,
        account_id_col: &'static str,
        account_name_col: &'static str,
    },
}

pub(super) struct NotificationMethodHooks {
    /// The column a notification rule names such a method in, where one can.
    pub(super) rule_column: Option<&'static str>,
    pub(super) kind: MethodHookKind,
    pub(super) postgres: Option<PgPool>,
    /// What says how Slack calls the account a person connected.
    pub(super) workspace_messaging: Arc<dyn WorkspaceMessaging>,
    pub(super) encryption_secret: String,
    pub(super) billing_enabled: bool,
    /// Holds the server's own channels, which send the codes.
    pub(super) teller: ScheduleChangeTellerRelay,
    /// What the servers of the installation share, where another of them finds what a call that
    /// rings is to say.
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
}

/// What a new method that a code verifies still needs once it is written.
#[derive(Debug, Clone)]
enum NewMethodNeeds {
    /// Its first code.
    Code {
        channel: VerifiableChannel,
        code: String,
    },
    /// Its rules, as its person proved its number before: they page by it from now on.
    Rules,
}

/// The default rules of a new method that pages from the start, by what makes one of its id. The
/// job that writes them where nothing else does is queued with the method.
#[derive(Debug, Clone, Copy)]
struct RulesWithMethod(fn(Uuid) -> VerifiedNotificationMethod);

impl RulesWithMethod {
    /// The method `row` is, once it is stored.
    fn of(self, row: &PgRow) -> Option<WayToBePaged> {
        let id = |column: &str| {
            let id = row.get(column).and_then(read_id)?;
            Uuid::parse_str(&id).ok()
        };
        Some(WayToBePaged {
            project_id: id("projectId")?,
            user_id: id("userId")?,
            method: (self.0)(id("_id")?),
        })
    }
}

#[async_trait]
impl WritesWithRecord for RulesWithMethod {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "projectId", "userId"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let Some(way) = self.of(after) else {
            return Ok(());
        };
        let queued = way.queue_on(connection).await;
        queued.map_err(|error| DbError::Database(error.to_string()))
    }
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
        let protocol = env.http_protocol();
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let base_url = format!("{protocol}://{}", host.trim_end_matches('/'));
        let enc_secret = env.encryption_secret_or_default();
        let pg_cfg = PgServiceConfig {
            encryption_secret: enc_secret,
            previous_encryption_secret: env.previous_encryption_secret(),
            ..PgServiceConfig::without_key()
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
        let env_reading = server_email_environment(env);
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

    /// The channels codes go out through: the server's own, or, where it has not set those up,
    /// channels made as its environment says.
    fn channels(&self, ctx: HookContext<'_>) -> Option<ChannelDispatcher> {
        if let Some(teller) = self.teller.get() {
            return Some(teller.dispatcher().clone());
        }
        let pool = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())?;
        let mut env = EnvSource::from_process_env().unwrap_or_default();
        let enc_secret = self.effective_encryption_secret();
        if !enc_secret.is_empty() && env.encryption_secret().is_none() {
            env.set("ENCRYPTION_SECRET", enc_secret);
        }
        let (mail_service, base_url) = self.build_verification_mail_service(pool, &env);
        let milestones = ctx
            .service
            .milestones()
            .or_else(|| ou_db_pg::server_service().and_then(|service| service.milestones()))
            .unwrap_or_else(|| {
                Arc::new(ou_db_pg::milestones::ProjectMilestones::new(
                    pool.clone(),
                    ou_db_pg::AccessChangeRelay::new(),
                    None,
                ))
            });
        let dispatcher = ChannelDispatcher::for_server(
            pool.clone(),
            Some(mail_service),
            &env,
            self.billing_enabled,
            base_url,
            milestones,
        );
        Some(match &self.cache {
            Some(cache) => dispatcher.with_cache(Arc::clone(cache)),
            None => dispatcher,
        })
    }

    /// Sends a new method its first code. One whose code did not go out could never be verified:
    /// it is taken out again, and its person told why (`sendFirstCodeOrRemoveItem`). An email is
    /// not waited for.
    async fn send_first_code(
        &self,
        ctx: HookContext<'_>,
        channel: VerifiableChannel,
        code: &str,
        created: &PgRow,
    ) -> Result<(), DbError> {
        let Some(method) = channel.verified_method() else {
            return Ok(());
        };
        let address = match channel {
            VerifiableChannel::Email => created.get("email"),
            _ => created.get("phone"),
        };
        let destination = read_typed_text(address).unwrap_or_default().trim();
        let id_under = |column: &str| Uuid::parse_str(&id_of(created, column)).ok();
        let (project_id, user_id) = (id_under("projectId"), id_under("userId"));
        let channels = self.channels(ctx);
        let (to, code) = (destination.to_string(), code.to_string());
        let sent = async move {
            match channels {
                Some(channels) => {
                    channels
                        .send_verification_code(method, &to, &code, project_id, user_id)
                        .await
                }
                None => Err(String::new()),
            }
        };
        if channel == VerifiableChannel::Email {
            in_the_background(async move {
                if let Err(reason) = sent.await {
                    warn!(%reason, "The code for a new email address was not sent");
                }
            })
            .await;
            return Ok(());
        }
        let Err(reason) = sent.await else {
            return Ok(());
        };
        let this_method = object([("_id", json!(id_of(created, "_id")))]);
        let removal = DeleteBy::new(this_method, InteractionProps::root());
        if let Err(error) = ctx.service.delete_by(ctx.table, removal).await {
            error!(
                table = ctx.table.table_name,
                %error,
                "Could not take out a notification method whose first code was not sent"
            );
        }
        refuse(code_not_sent_message(destination, &reason))
    }

    fn webhook_ssrf_policy(&self) -> SsrfPolicy {
        let mut policy = webhook_ssrf_policy_from_process_env();
        let env = EnvSource::from_process_env().unwrap_or_default();
        let mut warnings = Vec::new();
        policy.opaque_errors =
            should_block_private_addresses(&env, self.billing_enabled, &mut warnings);
        policy
    }

    fn default_rules_for_create(&self, needs_rules: bool) -> Option<RulesWithMethod> {
        match self.kind {
            MethodHookKind::Webhook => Some(RulesWithMethod(VerifiedNotificationMethod::Webhook)),
            MethodHookKind::Workspace {
                workspace_type: WorkspaceType::Slack,
                ..
            } => Some(RulesWithMethod(VerifiedNotificationMethod::Slack)),
            MethodHookKind::Workspace {
                workspace_type: WorkspaceType::MicrosoftTeams,
                ..
            } => Some(RulesWithMethod(VerifiedNotificationMethod::MicrosoftTeams)),
            MethodHookKind::Workspace {
                workspace_type: WorkspaceType::Mattermost,
                ..
            } => Some(RulesWithMethod(VerifiedNotificationMethod::Mattermost)),
            MethodHookKind::Verifiable(VerifiableChannel::Call) if needs_rules => {
                Some(RulesWithMethod(VerifiedNotificationMethod::Call))
            }
            MethodHookKind::Standard
            | MethodHookKind::Verifiable(_)
            | MethodHookKind::Workspace { .. } => None,
        }
    }

    /// Readies a new method that a code sent to it verifies: gives it its first code, unless its
    /// person proved the number before, and refuses one that no code can be sent to.
    async fn prepare_verification(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
        channel: VerifiableChannel,
    ) -> Result<Option<NewMethodNeeds>, DbError> {
        let is_root = create_by.props.is_root;
        let caller = create_by.props.user_id.clone();
        let project_id = project_of(&create_by.data, create_by.props.tenant_id.as_deref());
        let data = &mut create_by.data;
        let user_id = read_consistent(data, &USER_KEYS, "User")?.or_else(|| caller.clone());
        let (Some(project_id), Some(user_id)) = (project_id, user_id) else {
            return refuse("projectId and userId are required");
        };
        let of_the_person = object([("projectId", json!(project_id)), ("userId", json!(user_id))]);

        // A phone that receives texts takes calls, so a number verified for one is not asked for
        // a code for the other. Not the other way round: a landline takes calls and no texts.
        let is_proven = match channel {
            VerifiableChannel::Call
                if caller.is_some_and(|caller| caller.eq_ignore_ascii_case(&user_id)) =>
            {
                has_verified_number(ctx, "UserSMS", &of_the_person, data).await?
            }
            VerifiableChannel::IncomingCallNumber => {
                has_verified_number(ctx, "UserCall", &of_the_person, data).await?
            }
            _ => false,
        };
        let is_incoming = channel == VerifiableChannel::IncomingCallNumber;
        if !(is_incoming && is_proven) {
            self.check_code_can_be_sent(ctx, channel, &project_id)
                .await?;
        }
        if is_incoming {
            let mut verified = of_the_person;
            verified.insert("isVerified".to_string(), json!(true));
            let props = InteractionProps::root();
            let standing = ctx
                .service
                .count_by(ctx.table, verified, None, &props, false)
                .await?;
            if standing.count > 0 {
                return refuse(SECOND_INCOMING_CALL_NUMBER);
            }
        }
        if channel == VerifiableChannel::Telegram {
            // Never accept a caller-selected bearer token: every `UserTelegram` create gets a
            // fresh server-minted 256-bit linking capability, matching Node's
            // `UserTelegramService.onBeforeCreate`.
            let token = mint_telegram_verification_token(Utc::now().timestamp_millis());
            data.insert("verificationCode".to_string(), Value::String(token));
            if !is_root {
                data.insert("isVerified".to_string(), Value::Bool(false));
            }
            return Ok(None);
        }

        let is_verified = is_proven || (is_root && is_set(data, "isVerified"));
        data.insert("isVerified".to_string(), Value::Bool(is_verified));
        let item_id = data.get("_id").and_then(read_id).unwrap_or_else(|| {
            let id = Uuid::new_v4().to_string();
            data.insert("_id".to_string(), Value::String(id.clone()));
            id
        });
        let code = generate_six_digit_verification_code();
        let digest = compute_channel_verification_digest(
            &self.effective_encryption_secret(),
            &item_id,
            &code,
        );
        if is_verified || self.is_usable_unverified(ctx, data, channel).await? {
            // It is sent no code: what it holds is the digest of one that nobody is told.
            if !is_set(data, "verificationCode") {
                data.insert("verificationCode".to_string(), Value::String(digest));
            }
            let needs_rules = is_proven && !is_incoming;
            return Ok(needs_rules.then_some(NewMethodNeeds::Rules));
        }
        let now = Utc::now();
        let expires_at = now + ChronoDuration::minutes(VERIFICATION_CODE_EXPIRY_MINUTES);
        for (column, value) in [
            ("verificationCode", json!(digest)),
            ("verificationCodeExpiresAt", json!(expires_at.to_rfc3339())),
            ("verificationFailedAttempts", json!(0)),
            ("verificationCodeSentAt", json!(now.to_rfc3339())),
        ] {
            data.insert(column.to_string(), value);
        }
        Ok(Some(NewMethodNeeds::Code { channel, code }))
    }

    /// Refuses a method no code can be sent to in its project as things are: the channel is off
    /// there, or the balance that pays for it too low (`onBeforeCreate` of Node's
    /// `UserSmsService` and the services like it).
    async fn check_code_can_be_sent(
        &self,
        ctx: HookContext<'_>,
        channel: VerifiableChannel,
        project_id: &str,
    ) -> Result<(), DbError> {
        const BALANCE: &str = "smsOrCallCurrentBalanceInUSDCents";
        let Some(paid) = channel.paid_channel() else {
            return Ok(());
        };
        let switch = paid.project_flag_column();
        let project = find_rows(
            ctx,
            "Project",
            object([("_id", json!(project_id))]),
            columns(&[switch, BALANCE]),
            None,
            1,
        )
        .await?;
        let Some(project) = project.first() else {
            return refuse("Project not found");
        };
        let reason = if !is_set(project, switch) {
            CannotSend::ChannelOff
        } else if self.billing_enabled
            && project.get(BALANCE).and_then(Value::as_i64).unwrap_or(0) <= 100
            && !self.project_pays_itself(ctx, paid, project_id).await?
        {
            CannotSend::BalanceTooLow
        } else {
            return Ok(());
        };
        refuse(if channel == VerifiableChannel::IncomingCallNumber {
            reason.message_for_incoming_call_number()
        } else {
            reason.message(paid)
        })
    }

    /// Whether the project's texts, or its calls, go out through an account of its own.
    async fn project_pays_itself(
        &self,
        ctx: HookContext<'_>,
        paid: PaidMessagingChannel,
        project_id: &str,
    ) -> Result<bool, DbError> {
        let is_call = match paid {
            PaidMessagingChannel::Sms => false,
            PaidMessagingChannel::Call => true,
            PaidMessagingChannel::WhatsApp | PaidMessagingChannel::Telegram => return Ok(false),
        };
        let (Some(channels), Ok(project_id)) = (self.channels(ctx), Uuid::parse_str(project_id))
        else {
            return Ok(false);
        };
        channels
            .project_has_own_account(project_id, is_call)
            .await
            .map_err(|error| DbError::Database(error.to_string()))
    }

    /// Whether a number an administrator adds for somebody pages them before they verified it:
    /// it is sent no code until they ask for one. Only the administrator of a server that does
    /// not bill its projects can allow that (`getAllowUnverifiedAdminPhoneNotifications`).
    async fn is_usable_unverified(
        &self,
        ctx: HookContext<'_>,
        data: &PgRow,
        channel: VerifiableChannel,
    ) -> Result<bool, DbError> {
        const ALLOWED: &str = "allowUnverifiedAdminPhoneNotifications";
        let is_phone = matches!(channel, VerifiableChannel::Sms | VerifiableChannel::Call);
        if self.billing_enabled || !is_phone || !is_set(data, "isAddedByAdmin") {
            return Ok(false);
        }
        let settings = find_rows(
            ctx,
            "GlobalConfig",
            Map::new(),
            columns(&[ALLOWED]),
            None,
            1,
        )
        .await?;
        Ok(settings.first().is_some_and(|row| is_set(row, ALLOWED)))
    }

    /// Gives a new Slack, Microsoft Teams or Mattermost method the account its person connected
    /// in the project themselves (`onBeforeCreate` of Node's `UserSlackService` and the two like
    /// it), which is also what verifies it. A request that names an account is refused: anybody
    /// could have their pages sent to somebody else.
    async fn take_connected_account(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
        workspace_type: WorkspaceType,
        account_id_col: &str,
        account_name_col: &str,
    ) -> Result<(), DbError> {
        let data = &mut create_by.data;
        if !create_by.props.is_root {
            if is_set(data, "isVerified") {
                return refuse("isVerified cannot be set to true");
            }
            let is_name_refused = workspace_type == WorkspaceType::Mattermost;
            let refused = [
                Some(account_id_col),
                is_name_refused.then_some(account_name_col),
            ];
            if let Some(column) = refused.into_iter().flatten().find(|col| is_set(data, col)) {
                return refuse(format!("{column} cannot be set directly"));
            }
        }
        let project_id = project_of(data, create_by.props.tenant_id.as_deref());
        let user_id =
            read_consistent(data, &USER_KEYS, "User")?.or_else(|| create_by.props.user_id.clone());
        let (Some(project_id), Some(user_id)) = (project_id, user_id) else {
            return refuse("projectId and userId are required");
        };
        stamp(data, &USER_KEYS, Some(&user_id));

        let workspace = workspace_display_name(workspace_type);
        let of_the_person = object([("projectId", json!(project_id)), ("userId", json!(user_id))]);
        let added = ctx
            .service
            .count_by(
                ctx.table,
                of_the_person.clone(),
                None,
                &InteractionProps::root(),
                false,
            )
            .await?;
        if added.count > 0 {
            return refuse(format!(
                "{workspace} is already added as a notification method for this project."
            ));
        }

        let connection =
            read_project_auth(ctx.service, &project_id, workspace_type.as_str()).await?;
        if !connection.is_some_and(|connection| !connection.auth_token.is_empty()) {
            return refuse(cannot_post_as_bot_reason(workspace_type, false));
        }

        let mut link_query = of_the_person;
        link_query.insert("workspaceType".to_string(), json!(workspace_type.as_str()));
        let link = find_rows(
            ctx,
            "WorkspaceUserAuthToken",
            only_links_made_by_sign_in(link_query),
            columns(&["workspaceUserId", "miscData"]),
            Some(("createdAt", "DESC")),
            1,
        )
        .await?
        .into_iter()
        .next()
        .unwrap_or_default();
        let Some(account_id) = link
            .get("workspaceUserId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
        else {
            return refuse(format!(
                "Your {workspace} account is not connected to OneUptime in this project yet. Connect it under User Settings > Workspace > {workspace}, then add it here."
            ));
        };
        data.insert(account_id_col.to_string(), json!(account_id));
        data.insert("isVerified".to_string(), Value::Bool(true));

        // Only a label: without one the method is added all the same.
        let named_when_connected = |key: &str| {
            link.get("miscData")
                .and_then(|misc| misc.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let name = match workspace_type {
            WorkspaceType::Slack => self
                .workspace_messaging
                .account_in_workspace(&project_id, &user_id, workspace_type)
                .await
                .filter(|account| account.id == account_id.trim())
                .and_then(|account| account.name),
            WorkspaceType::Mattermost => named_when_connected("username"),
            WorkspaceType::MicrosoftTeams | WorkspaceType::Matrix => {
                named_when_connected("displayName")
            }
        };
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            data.insert(account_name_col.to_string(), json!(name));
        }
        Ok(())
    }
}

/// What is told of a webhook URL that is no address of a web server.
const WEBHOOK_URL_NOT_VALID: &str =
    "Webhook URL is not a valid URL. Use the full address, such as https://example.com.";
/// What is told of a webhook URL of another protocol.
const WEBHOOK_URL_NOT_HTTP: &str = "Webhook URL must use http or https protocol.";
/// What is told of a webhook URL whose host name's DNS answer refused it, on a server that hides
/// its network: the same words for a name nobody has and one that names a private address.
const WEBHOOK_URL_NOT_REACHED: &str = "Webhook URL could not be reached.";

/// What a person who adds a second number for incoming calls is told.
const SECOND_INCOMING_CALL_NUMBER: &str = "You already have a verified phone number for this project. Please delete the existing one before adding a new one.";

/// Whether the person has a verified number in `table_name` that is the one `data` adds, however
/// the two are written (`Phone.isSameNumber`).
async fn has_verified_number(
    ctx: HookContext<'_>,
    table_name: &str,
    of_the_person: &Map<String, Value>,
    data: &PgRow,
) -> Result<bool, DbError> {
    let digits = |phone: Option<&Value>| -> String {
        let phone = read_typed_text(phone).unwrap_or_default();
        phone.chars().filter(char::is_ascii_digit).collect()
    };
    let added = digits(data.get("phone"));
    let mut verified = of_the_person.clone();
    verified.insert("isVerified".to_string(), json!(true));
    let numbers = read(ctx, table_name, verified, &["phone"], None).await?;
    Ok(!added.is_empty() && numbers.iter().any(|row| digits(row.get("phone")) == added))
}

/// The text of an address or a URL a write names: text, or the typed value a client sends one
/// as (`{"_type":"URL","value":...}`), which the write stores as its text.
fn read_typed_text(value: Option<&Value>) -> Option<&str> {
    match value? {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) => map.get("value").and_then(Value::as_str),
        _ => None,
    }
}

/// A webhook URL with the scheme it is read with: one written without a scheme
/// (`hooks.example.com/page`, `hooks.example.com:8443/page`) is an https one, as Node's
/// `URL.fromString` reads it.
fn webhook_url_with_scheme(raw: &str) -> Result<String, DbError> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let names_a_scheme = lower.split_once(":/").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_lowercase())
            && scheme
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c))
    });
    if names_a_scheme {
        return Ok(trimmed.to_string());
    }
    // These have no host after them: never read as a host and its port.
    if ["mailto:", "tel:", "sms:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return refuse(WEBHOOK_URL_NOT_HTTP);
    }
    if ["javascript:", "data:", "vbscript:", "file:", "blob:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return refuse(WEBHOOK_URL_NOT_VALID);
    }
    Ok(format!("https://{trimmed}"))
}

/// The refusal of a webhook URL that `verb`s ("points to", "resolves to") an address of `tier`.
fn webhook_address_refusal(verb: &str, tier: AddressTier) -> DbError {
    DbError::BadData(match tier {
        AddressTier::Private => format!(
            "Webhook URL {verb} a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
        ),
        AddressTier::Public | AddressTier::Forbidden => format!(
            "Webhook URL {verb} a private, loopback, or link-local address and is not allowed."
        ),
    })
}

/// How far from the internet a host is by its name alone.
fn webhook_host_tier(bare_host: &str) -> AddressTier {
    match bare_host.parse::<IpAddr>() {
        Ok(ip) => classify_ip(ip),
        Err(_) if is_forbidden_hostname(bare_host) => AddressTier::Forbidden,
        Err(_) if is_private_hostname(bare_host) => AddressTier::Private,
        Err(_) => AddressTier::Public,
    }
}

/// Checks a person's webhook URL as Node's `SSRFProtection.validateWebhookTargetIsSafe` does, and
/// answers it as it is stored: http or https, and no private, loopback, link-local or cloud
/// metadata address, neither as written nor by what its host name resolves to now. Each page
/// checks it again when it is sent (`send_signed_webhook`), as a DNS answer can change.
pub(super) async fn validate_user_webhook_url_with_policy_and_lookup<F, Fut>(
    raw: &str,
    policy: &SsrfPolicy,
    lookup: F,
) -> Result<String, DbError>
where
    F: FnOnce(String, u16) -> Fut,
    Fut: Future<Output = Result<Vec<IpAddr>, std::io::Error>>,
{
    let address = webhook_url_with_scheme(raw)?;
    let Ok(parsed) = Url::parse(&address) else {
        return refuse(WEBHOOK_URL_NOT_VALID);
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return refuse(WEBHOOK_URL_NOT_HTTP);
    }
    let Some(host) = parsed.host_str() else {
        return refuse(WEBHOOK_URL_NOT_VALID);
    };
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);

    if policy.validate_url(parsed.as_str()).is_err() {
        return Err(webhook_address_refusal(
            "points to",
            webhook_host_tier(bare_host),
        ));
    }

    let is_named_by_operator = policy.allowlist.iter().any(|e| e.matches_host(bare_host));
    if bare_host.parse::<IpAddr>().is_err() && !is_named_by_operator {
        let port = parsed.port_or_known_default().unwrap_or(443);
        let addresses = lookup(bare_host.to_string(), port)
            .await
            .unwrap_or_default();
        if addresses.is_empty() {
            return refuse(if policy.opaque_errors {
                WEBHOOK_URL_NOT_REACHED
            } else {
                "Webhook URL hostname could not be resolved via DNS."
            });
        }
        let refused = addresses.iter().find(|ip| {
            policy
                .validate_host_and_ips(bare_host, std::slice::from_ref(ip))
                .is_err()
        });
        if let Some(ip) = refused {
            return if policy.opaque_errors {
                refuse(WEBHOOK_URL_NOT_REACHED)
            } else {
                Err(webhook_address_refusal("resolves to", classify_ip(*ip)))
            };
        }
    }

    Ok(parsed.to_string())
}

pub(super) async fn validate_user_webhook_url_with_policy(
    raw: &str,
    policy: &SsrfPolicy,
) -> Result<String, DbError> {
    validate_user_webhook_url_with_policy_and_lookup(raw, policy, |host, port| async move {
        let resolved = tokio::net::lookup_host((host.as_str(), port)).await?;
        Ok(resolved.map(|sa| sa.ip()).collect())
    })
    .await
}

#[async_trait]
impl ModelHooks for NotificationMethodHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let mut needs = None;
        match self.kind {
            MethodHookKind::Standard => {}
            MethodHookKind::Verifiable(channel) => {
                needs = self
                    .prepare_verification(ctx, &mut create_by, channel)
                    .await?;
            }
            MethodHookKind::Webhook => {
                let raw = read_typed_text(create_by.data.get("webhookUrl")).unwrap_or("");
                if raw.trim().is_empty() {
                    return refuse("Webhook URL is required");
                }
                let policy = self.webhook_ssrf_policy();
                let validated = validate_user_webhook_url_with_policy(raw, &policy).await?;
                create_by
                    .data
                    .insert("webhookUrl".to_string(), json!(validated));
            }
            MethodHookKind::Workspace {
                workspace_type,
                account_id_col,
                account_name_col,
            } => {
                self.take_connected_account(
                    ctx,
                    &mut create_by,
                    workspace_type,
                    account_id_col,
                    account_name_col,
                )
                .await?;
            }
        }
        let needs_rules = matches!(needs, Some(NewMethodNeeds::Rules));
        if let Some(rules) = self.default_rules_for_create(needs_rules) {
            create_by.writes.push(Arc::new(rules));
        }
        Ok(match needs {
            Some(needs) => OnCreate::with_carry_forward(create_by, CarryForward::new(needs)),
            None => OnCreate::new(create_by),
        })
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let needs = on_create.carry_forward.take::<NewMethodNeeds>();
        if matches!(self.kind, MethodHookKind::Verifiable(channel) if channel != VerifiableChannel::Telegram)
        {
            created.remove("verificationCode");
        }
        if let Some(NewMethodNeeds::Code { channel, code }) = &needs {
            self.send_first_code(ctx, *channel, code, &created).await?;
            // The end-to-end tests have no mailbox to read the code from: a switch that no
            // shipped configuration sets hands it to them.
            let env = EnvSource::from_process_env().unwrap_or_default();
            if *channel == VerifiableChannel::Email
                && exposes_verification_code_for_e2e(&env, &mut Vec::new())
            {
                created.insert("verificationCode".to_string(), json!(code));
            }
        }
        // Webhooks and connected workspace channels (Slack, Microsoft Teams, Mattermost) skip
        // verification, so seed default UserNotificationRule rows on create (`A5-T2-08`).
        let needs_rules = matches!(needs, Some(NewMethodNeeds::Rules));
        let way = self
            .default_rules_for_create(needs_rules)
            .and_then(|rules| rules.of(&created));
        let pool = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool());
        if let (Some(way), Some(pool)) = (way, pool) {
            if let Err(err) = way.give_rules(pool, Some(ctx.service)).await {
                error!(
                    table = ctx.table.table_name,
                    project_id = %way.project_id,
                    user_id = %way.user_id,
                    error = %err,
                    "The default rules of a new notification method could not be written; a job does it"
                );
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // The URL can be edited after the create, so a check there alone would stop nothing.
        let named = update_by.data.get("webhookUrl").filter(|v| !v.is_null());
        if matches!(self.kind, MethodHookKind::Webhook) && named.is_some() {
            let raw = read_typed_text(named).unwrap_or_default();
            let policy = self.webhook_ssrf_policy();
            let validated = validate_user_webhook_url_with_policy(raw, &policy).await?;
            update_by
                .data
                .insert("webhookUrl".to_string(), json!(validated));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// Removes the rules that page by each method the delete removes (Node's `onBeforeDelete` of
    /// `UserEmailService` and the services of the other methods): the methods of this caller's
    /// delete, by its own permissions, `skip` and `limit`, which the delete is then held to. Rules
    /// that cannot be removed refuse the delete, so a rule is never left naming a method that is
    /// gone.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(rule_column) = self.rule_column else {
            return Ok(OnDelete::new(delete_by));
        };
        let methods = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &object([("_id", json!(true)), ("projectId", json!(true))]),
            )
            .await?;
        let rules = table("UserNotificationRule")?;
        for method in &methods {
            let method_id = id_of(method, "_id");
            let project_id = id_of(method, "projectId");
            if method_id.is_empty() || project_id.is_empty() {
                continue;
            }
            let of_the_method = object([
                (rule_column, json!(method_id)),
                ("projectId", json!(project_id)),
            ]);
            ctx.service
                .delete_by(
                    rules,
                    DeleteBy::new(of_the_method, InteractionProps::root()),
                )
                .await?;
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
    /// The chats the run's message is posted and edited in.
    pub(super) workspace_messaging: Arc<dyn WorkspaceMessaging>,
    /// Shared cache for remembering failed initial run feed entries (`OnCallRunStartedFeedPending`).
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    /// What pages the run's first level.
    pub(super) run_starter: RunStarterRelay,
}

impl RunHooks {
    /// What a run written through the records' service tells its record's feed with
    /// ([`crate::paging_feed::runs`]).
    pub(super) fn feed<'a>(&'a self, ctx: HookContext<'a>) -> Option<PagingFeedDeps<'a>> {
        Some(PagingFeedDeps {
            pool: self.postgres.as_ref()?,
            service: ctx.service,
            dashboard_url: &self.dashboard_url,
            workspace_messaging: Some(&self.workspace_messaging),
            cache: self.cache.as_deref(),
        })
    }

    /// The kind of the record the run `data` is about, when that is resolved. None when it is
    /// not, or when that cannot be read: a policy that could not be checked starts, rather than
    /// being lost (`readResolvedRecordKind`).
    async fn resolved_record_kind(&self, data: &PgRow) -> Option<PendingRecordKind> {
        let id = |column: &str| {
            let id = data.get(column).and_then(read_id)?;
            Uuid::parse_str(id.trim()).ok()
        };
        let (pool, project_id) = (self.postgres.as_ref()?, id("projectId")?);
        let (kind, record_id) = PendingRecordKind::ALL
            .into_iter()
            .find_map(|kind| Some((kind, id(kind.run_column())?)))?;
        match read_record_lifecycle_state(pool, project_id, kind, record_id).await {
            Ok(RecordLifecycleState::Resolved) => Some(kind),
            Ok(_) => None,
            Err(error) => {
                error!(%project_id, %record_id, %error, "Could not read whether the record of a policy started by hand is resolved; starting it.");
                None
            }
        }
    }
}

/// When paging starts, in the words of a run that waits for a moment somebody named.
pub(crate) fn waiting_message(paging_starts_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let hold = PagingHold {
        until: paging_starts_at,
        waits_for: WaitsFor::NamedMoment,
        timezone: None,
    };
    hold.message(now)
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

    /// Somebody who starts a policy for a resolved record is told so, and nothing starts: nobody
    /// is needed any more. By now every check on them has passed, so nobody who may not start a
    /// run learns where the record stands. The runs of OneUptime itself, of a workflow and of an
    /// API key are left alone (`onCreatePermitted`).
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let CreateBy { data, props, .. } = &on_create.create_by;
        if props.is_root || props.user_id.is_none() || props.workflow_id.is_some() {
            return Ok(());
        }
        match self.resolved_record_kind(data).await {
            Some(kind) => refuse(format!(
                "This {} is resolved, so no on-call policy was started.",
                kind.noun()
            )),
            None => Ok(()),
        }
    }

    /// A policy's run says in its record's feed that it started paging, or that it waits to
    /// (`onCreateSuccess`); an archived policy's run, a direct page and a test page say
    /// nothing as they are created. One that does not wait pages its first level at once.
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
            self.run_starter.start_in_background(vec![run_id]);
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

/// Timeline step IDs whose page's `status` actually changed on a `UserOnCallLog` update.
struct PageStatusChanges {
    step_ids: Vec<Uuid>,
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

    /// Records which pages are actually changing `status`, so an update that writes the same
    /// `status` again (for instance to update `statusMessage`) leaves the run's timeline step
    /// alone (#21651).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let Some(new_status) = update_by
            .data
            .get("status")
            .filter(|status| !js::is_falsy(Some(status)))
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = columns(&["_id", "status", "onCallDutyPolicyExecutionLogTimelineId"]);
        let pages = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let step_ids = pages
            .iter()
            .filter(|page| page.get("status").and_then(Value::as_str) != Some(new_status.as_str()))
            .filter_map(|page| {
                page.get("onCallDutyPolicyExecutionLogTimelineId")
                    .and_then(read_id)
                    .and_then(|id| Uuid::parse_str(&id).ok())
            })
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PageStatusChanges { step_ids }),
        ))
    }

    /// A page's status is its step's in the run's timeline: a page sent, failed, under way,
    /// scheduled, passed on or merged says so on the step that paged the person - but a step
    /// the person passed the page on from stays that way, one that already says what became
    /// of the page (skipped, failed, acknowledged, merged) is not told it was sent, one that
    /// already sent notifications never falls back to Executing (#21651), and only a step that
    /// reached its person is passed on. A status no page has is refused.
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
        let step_ids: Vec<Uuid> = match on_update.carry_forward.take::<PageStatusChanges>() {
            Some(changes) => changes.step_ids,
            None => {
                let select = object([
                    ("_id", json!(true)),
                    ("onCallDutyPolicyExecutionLogTimelineId", json!(true)),
                ]);
                ctx.service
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
                    .rows
                    .iter()
                    .filter_map(|page| {
                        page.get("onCallDutyPolicyExecutionLogTimelineId")
                            .and_then(read_id)
                            .and_then(|id| Uuid::parse_str(&id).ok())
                    })
                    .collect()
            }
        };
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
                || (step_status == "Executing" && now == "Notification Sent")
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
    use ou_db_pg::workspace_messaging::NoopWorkspaceMessaging;
    use ou_http_kit::AllowlistEntry;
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
            rule_column: Some("userEmailId"),
            kind: MethodHookKind::Verifiable(VerifiableChannel::Email),
            postgres: Some(pool.clone()),
            workspace_messaging: Arc::new(NoopWorkspaceMessaging),
            encryption_secret: "secret".to_string(),
            billing_enabled: true,
            teller: ScheduleChangeTellerRelay::default(),
            cache: None,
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
            rule_column: Some("userEmailId"),
            kind: MethodHookKind::Verifiable(VerifiableChannel::Email),
            postgres: Some(pool.clone()),
            workspace_messaging: Arc::new(NoopWorkspaceMessaging),
            encryption_secret: "secret".to_string(),
            billing_enabled: false,
            teller: ScheduleChangeTellerRelay::default(),
            cache: None,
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

    /// What a webhook URL is told, its host name resolving to `addresses` (or to nothing).
    async fn webhook_check(
        raw: &str,
        policy: &SsrfPolicy,
        addresses: Option<&[&str]>,
    ) -> Result<String, String> {
        let found: Option<Vec<IpAddr>> = addresses.map(|addresses| {
            addresses
                .iter()
                .filter_map(|address| address.parse().ok())
                .collect()
        });
        validate_user_webhook_url_with_policy_and_lookup(raw, policy, |_host, _port| async move {
            found.ok_or_else(|| std::io::Error::other("NXDOMAIN"))
        })
        .await
        .map_err(|refusal| refusal.to_string())
    }

    const INTERNAL: &str =
        "Webhook URL points to a private, loopback, or link-local address and is not allowed.";
    const RESOLVES_INTERNAL: &str =
        "Webhook URL resolves to a private, loopback, or link-local address and is not allowed.";
    const PRIVATE: &str = "Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    const RESOLVES_PRIVATE: &str = "Webhook URL resolves to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";
    const PUBLIC_ADDRESS: Option<&[&str]> = Some(&["93.184.216.34"]);

    fn allowing_private_networks() -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        }
    }

    #[tokio::test]
    async fn a_webhook_url_never_names_this_servers_own_network() {
        let strict = SsrfPolicy::default();
        let private_allowed = allowing_private_networks();
        // Never, whatever the operator allows.
        for forbidden in [
            "http://169.254.169.254/latest/meta-data/",
            "http://169.254.169.254:80/latest/meta-data/",
            "http://user:pass@169.254.169.254/",
            "http://example.com:pass@169.254.169.254/",
            "http://127.0.0.1/hook",
            "http://2130706433/hook",
            "http://[::1]/hook",
            "http://[::ffff:169.254.169.254]/",
            "http://localhost:3000/hook",
            "localhost:3000/hook",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://host.docker.internal/hook",
        ] {
            for policy in [&strict, &private_allowed] {
                assert_eq!(
                    webhook_check(forbidden, policy, PUBLIC_ADDRESS).await,
                    Err(INTERNAL.to_string()),
                    "{forbidden}"
                );
            }
        }
        // Only where the operator allows a private network.
        for private in [
            "http://10.0.0.5/hook",
            "http://192.168.1.10/hook",
            "http://[fd00::5]/hook",
            "http://webhook.default.svc.cluster.local/hook",
            "http://oneuptime-postgresql:5432/",
        ] {
            assert_eq!(
                webhook_check(private, &strict, PUBLIC_ADDRESS).await,
                Err(PRIVATE.to_string()),
                "{private}"
            );
            assert_eq!(
                webhook_check(private, &private_allowed, Some(&["10.0.0.5"])).await,
                Ok(private.to_string()),
            );
        }
    }

    #[tokio::test]
    async fn a_webhook_url_is_refused_by_what_its_host_name_resolves_to() {
        let address = "https://hooks.example.com/x";
        let strict = SsrfPolicy::default();
        assert_eq!(
            webhook_check(address, &strict, PUBLIC_ADDRESS).await,
            Ok(address.to_string())
        );
        for (resolved, told) in [
            (Some(&["169.254.169.254"][..]), RESOLVES_INTERNAL),
            // One address of several is enough: any of them may be the one that is dialed.
            (Some(&["93.184.216.34", "::1"][..]), RESOLVES_INTERNAL),
            (Some(&["10.20.30.40"][..]), RESOLVES_PRIVATE),
            (
                Some(&[][..]),
                "Webhook URL hostname could not be resolved via DNS.",
            ),
            (None, "Webhook URL hostname could not be resolved via DNS."),
        ] {
            assert_eq!(
                webhook_check(address, &strict, resolved).await,
                Err(told.to_string()),
                "{resolved:?}"
            );
            // Where the network is hidden, a name nobody has and a private one read alike.
            let hiding = SsrfPolicy {
                opaque_errors: true,
                ..SsrfPolicy::default()
            };
            assert_eq!(
                webhook_check(address, &hiding, resolved).await,
                Err("Webhook URL could not be reached.".to_string()),
                "{resolved:?}"
            );
        }
        let private_allowed = allowing_private_networks();
        assert_eq!(
            webhook_check(address, &private_allowed, Some(&["10.20.30.40"])).await,
            Ok(address.to_string())
        );
        assert_eq!(
            webhook_check(address, &private_allowed, Some(&["127.0.0.1"])).await,
            Err(RESOLVES_INTERNAL.to_string())
        );
        // A host the operator names is not looked up at all.
        let named = SsrfPolicy {
            allowlist: AllowlistEntry::parse("mattermost.internal")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        };
        assert_eq!(
            webhook_check("https://mattermost.internal/hooks/abc", &named, None).await,
            Ok("https://mattermost.internal/hooks/abc".to_string())
        );
        // A range they name holds for an address in it and for a host that resolves into it.
        let range = SsrfPolicy {
            allowlist: AllowlistEntry::parse("10.20.0.0/16").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let in_range = "http://10.20.30.40/hook";
        for (address, resolved, answer) in [
            (in_range, None, Ok(in_range)),
            (address, Some(&["10.20.30.40"][..]), Ok(address)),
            ("http://10.21.0.1/hook", None, Err(PRIVATE)),
            (address, Some(&["10.21.0.1"][..]), Err(RESOLVES_PRIVATE)),
        ] {
            let answer = answer.map(str::to_string).map_err(str::to_string);
            assert_eq!(
                webhook_check(address, &range, resolved).await,
                answer,
                "{address}"
            );
        }
    }

    #[tokio::test]
    async fn a_webhook_url_is_read_as_node_reads_it() {
        let strict = SsrfPolicy::default();
        for (written, read) in [
            (
                " https://hooks.example.com/x ",
                Ok("https://hooks.example.com/x"),
            ),
            (
                "HTTP://Hooks.Example.com/x",
                Ok("http://hooks.example.com/x"),
            ),
            // Without a scheme, https.
            ("hooks.example.com/x", Ok("https://hooks.example.com/x")),
            (
                "hooks.example.com:8443/x?to=http://a/b",
                Ok("https://hooks.example.com:8443/x?to=http://a/b"),
            ),
            ("ftp://hooks.example.com/x", Err(WEBHOOK_URL_NOT_HTTP)),
            ("file:///etc/passwd", Err(WEBHOOK_URL_NOT_HTTP)),
            ("mailto:someone@example.com", Err(WEBHOOK_URL_NOT_HTTP)),
            ("javascript:alert(1)", Err(WEBHOOK_URL_NOT_VALID)),
            ("https://", Err(WEBHOOK_URL_NOT_VALID)),
            ("not a url", Err(WEBHOOK_URL_NOT_VALID)),
            ("", Err(WEBHOOK_URL_NOT_VALID)),
        ] {
            assert_eq!(
                webhook_check(written, &strict, PUBLIC_ADDRESS).await,
                read.map(str::to_string).map_err(str::to_string),
                "{written}"
            );
        }
    }
}
