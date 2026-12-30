//! The jobs that ask the providers this server sends with: whether they still take its
//! credentials (`ServerSending:CheckServerCredentials`, `MicrosoftTeams:CheckApp`), what became
//! of push notifications (`PushNotification:CheckExpoPushReceipts`), and what people wrote to
//! its Telegram bot (`Telegram:PollUpdates`).

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::server_sending_states::read_server_sending_states;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_config::EnvSource;
use ou_notifications::credentials_checks::{
    check_telegram, check_twilio, check_whatsapp, is_due, record_credentials_check,
    CredentialsCheckOutcome, CredentialsCheckResult, CredentialsCheckTargets,
};
use ou_notifications::email_service::MailService;
use ou_notifications::email_settings::ServerEmailSettingsRead;
use ou_notifications::push_receipts::{read_due_expo_push_receipts, ExpoPushReceiptQueue};
use ou_notifications::router::stores::PgNotificationDataStore;
use ou_notifications::sending_health::{
    forget_what_other_settings_showed, ServerSendingChannel as HealthChannel,
};
use ou_notifications::telegram_polling::run_telegram_polling;
use ou_notifications::telegram_updates::{
    CacheRateLimitStore, VerificationCodeRateLimit, VerificationCodeRateLimitConfig,
    DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES,
};
use ou_notifications::telephony_config::ServerTelephonyConfig;
use ou_notifications::workspace_app_health::{
    check_microsoft_teams_app as check_teams_app, MicrosoftTeamsAppCheckRun,
    MicrosoftTeamsAppSettings,
};
use ou_notifications::TelegramClient;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// `ServerSending:CheckServerCredentials`: asks each of the server's own sending accounts'
/// providers whether they still take its credentials, without sending anything, when a check of
/// them is due (#12949; Node's `Workers/Jobs/ServerSending/CheckServerCredentials`).
pub async fn check_server_sending_credentials(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let targets = CredentialsCheckTargets::default();
    let mail = deps.effective_mail_service();
    let checked =
        check_due_server_credentials(&deps.pool, &deps.env, &targets, Some(&*mail), Utc::now())
            .await
            .map_err(failed)?;
    Ok(checked.len() as u64)
}

/// What one check asks with: the credentials, read as a send reads them, and kept in this
/// process only.
#[derive(Clone, PartialEq, Eq)]
enum CredentialsAsk {
    Twilio {
        account_sid: String,
        auth_token: String,
    },
    WhatsApp {
        access_token: String,
        phone_number_id: String,
    },
    Telegram {
        bot_token: String,
    },
    /// The server's email settings, as a send reads them.
    Email(Box<ServerEmailSettingsRead>),
}

impl CredentialsAsk {
    /// What the provider said; `None` when there turned out to be nothing to ask.
    async fn check(
        &self,
        targets: &CredentialsCheckTargets,
        mail: Option<&MailService>,
    ) -> Option<CredentialsCheckOutcome> {
        Some(match self {
            Self::Twilio {
                account_sid,
                auth_token,
            } => check_twilio(targets, account_sid, auth_token).await,
            Self::WhatsApp {
                access_token,
                phone_number_id,
            } => check_whatsapp(targets, access_token, phone_number_id).await,
            Self::Telegram { bot_token } => check_telegram(targets, bot_token).await,
            Self::Email(read) => return mail?.check_server_credentials(read).await,
        })
    }
}

/// One check the server's settings call for (`ServerCredentialsCheckPlan`): whom it asks, the
/// channels whose entries its answer speaks for, and what it asks with.
#[derive(Clone, PartialEq, Eq)]
struct CredentialsCheckPlan {
    provider: &'static str,
    channels: Vec<HealthChannel>,
    ask: CredentialsAsk,
}

fn non_empty_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The checks the server's settings call for (`ServerCredentialsCheckService.getPlans`): one per
/// account the server sends through - Twilio's for SMS and calls, the email provider's,
/// WhatsApp's and Telegram's - on the channels set up to use it. SMS or calls that go out through
/// another provider, or the server's own gateway, have no Twilio account to ask about, and push
/// has no credentials of the server's: neither is checked. Projects' own accounts are not the
/// server's, and are not checked here.
async fn server_credentials_plans(
    pool: &PgPool,
    env: &EnvSource,
    mail: Option<&MailService>,
) -> Result<Vec<CredentialsCheckPlan>, sqlx::Error> {
    let states = read_server_sending_states(pool, env).await?;
    let cfg = ServerTelephonyConfig::read(pool, env).await?;

    let mut plans = Vec::new();
    let channels: Vec<HealthChannel> = [(HealthChannel::Sms, false), (HealthChannel::Call, true)]
        .into_iter()
        .filter(|(_, is_call)| cfg.twilio_sends(*is_call))
        .map(|(channel, _)| channel)
        .collect();
    if let (false, Some(account)) = (channels.is_empty(), &cfg.twilio) {
        plans.push(CredentialsCheckPlan {
            provider: "Twilio",
            channels,
            ask: CredentialsAsk::Twilio {
                account_sid: account.account_sid.clone(),
                auth_token: account.auth_token.clone(),
            },
        });
    }
    // The server's email, through what it is sent with.
    if let (None, Some(mail)) = (states.email.set_up_problem.as_ref(), mail) {
        match mail.read_server_email_settings().await {
            Ok(read) => plans.push(CredentialsCheckPlan {
                provider: "Email",
                channels: vec![HealthChannel::Email],
                ask: CredentialsAsk::Email(Box::new(read)),
            }),
            Err(err) => tracing::warn!("Could not read this server's email settings: {err}"),
        }
    }
    // `ServerChannelSetup.getExtendedSetUpProblem`: WhatsApp needs its access token and phone
    // number ID, Telegram its bot token.
    if let (Some(access_token), Some(phone_number_id)) = (
        non_empty_text(cfg.whatsapp.access_token.as_deref()),
        non_empty_text(cfg.whatsapp.phone_number_id.as_deref()),
    ) {
        plans.push(CredentialsCheckPlan {
            provider: "WhatsApp",
            channels: vec![HealthChannel::WhatsApp],
            ask: CredentialsAsk::WhatsApp {
                access_token,
                phone_number_id,
            },
        });
    }
    if let Some(bot_token) = non_empty_text(cfg.telegram.bot_token.as_deref()) {
        plans.push(CredentialsCheckPlan {
            provider: "Telegram",
            channels: vec![HealthChannel::Telegram],
            ask: CredentialsAsk::Telegram { bot_token },
        });
    }
    Ok(plans)
}

/// Checks each of the server's own accounts whose last check is due
/// (`ServerCredentialsCheckService.checkDue`), one after another, and writes down what each
/// found on the channels it speaks for. Every five minutes: a run with nothing due asks no
/// provider. The providers whose answer was written down.
pub async fn check_due_server_credentials(
    pool: &PgPool,
    env: &EnvSource,
    targets: &CredentialsCheckTargets,
    mail: Option<&MailService>,
    now: DateTime<Utc>,
) -> Result<Vec<&'static str>, sqlx::Error> {
    forget_what_other_settings_showed(pool, env).await?;
    let stored: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "serverSendingHealth" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await?;
    let Some(stored) = stored else {
        return Ok(Vec::new());
    };
    let health = match stored {
        Some(Value::Object(health)) => health,
        _ => serde_json::Map::new(),
    };
    let mut checked = Vec::new();
    for plan in server_credentials_plans(pool, env, mail).await? {
        let due = plan
            .channels
            .iter()
            .any(|channel| is_due(health.get(channel.key()).and_then(Value::as_object), now));
        if !due {
            continue;
        }
        let Some(outcome) = plan.ask.check(targets, mail).await else {
            continue;
        };
        let reason = outcome.reason.as_deref().unwrap_or_default();
        if outcome.result == CredentialsCheckResult::Refused {
            tracing::warn!(
                "{} refused this server's credentials when they were checked: {reason}",
                plan.provider
            );
        } else {
            tracing::debug!(
                "Checked the credentials of {}: {} {reason}",
                plan.provider,
                outcome.result.as_str()
            );
        }
        // Written only while the settings checked are the ones the channels send with.
        let settings_unchanged = async {
            server_credentials_plans(pool, env, mail)
                .await
                .is_ok_and(|plans| {
                    plans
                        .iter()
                        .any(|now| now.provider == plan.provider && now.ask == plan.ask)
                })
        };
        let channels = &plan.channels;
        if record_credentials_check(pool, env, channels, &outcome, now, settings_unchanged).await? {
            checked.push(plan.provider);
        }
    }
    Ok(checked)
}

/// `MicrosoftTeams:CheckApp` (#12944): the server's own check of the
/// Microsoft Teams app it runs with, so an expired client secret shows in
/// OneUptime Health within a day even when no project posts to Teams. Runs
/// every hour; a check is made once a day, and once an hour while Microsoft
/// Entra ID refuses the app or the check could not ask
/// ([`ou_notifications::workspace_app_health::check_microsoft_teams_app`]).
/// Counts one for a check made.
pub async fn check_microsoft_teams_app(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let settings =
        MicrosoftTeamsAppSettings::from_lookup(|name| deps.env.get(name).map(str::to_string));
    let run = check_teams_app(&deps.pool, &settings, None, Utc::now)
        .await
        .map_err(failed)?;
    Ok(u64::from(matches!(
        run,
        MicrosoftTeamsAppCheckRun::Checked(_)
    )))
}

/// `PushNotification:CheckExpoPushReceipts`: polls Expo or OneUptime's Push
/// Relay `/receipts` for due pending push tickets, updates `PushNotificationLog`
/// and `UserOnCallLogTimeline`, deactivates `DeviceNotRegistered` devices by
/// exact `deviceToken`, and records server push health (`#14453` Findings 3 & 5).
pub async fn check_expo_push_receipts(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let expo_access_token = deps.env.get_non_empty("EXPO_ACCESS_TOKEN");
    let default_relay_url = deps.env.get_non_empty("PUSH_NOTIFICATION_RELAY_URL");
    let summary = read_due_expo_push_receipts(
        &deps.pool,
        &deps.service,
        &ExpoPushReceiptQueue::new(Arc::clone(&deps.cache)),
        expo_access_token.as_deref(),
        default_relay_url.as_deref(),
        Utc::now(),
    )
    .await
    .map_err(HandlerError::Failed)?;
    Ok(summary.checked as u64)
}

/// `Telegram:PollUpdates`: while "Poll Telegram for Messages" is on
/// (`GlobalConfig.telegramPollForUpdates`) and a bot is configured, fetches
/// the messages people send the bot with one long-poll `getUpdates`, under
/// the polling lock, and handles each as the webhook does - a `/start <code>`
/// links the chat to its notification method, for a member of the project,
/// once, with the method's default rules and a reply - then confirms them
/// ([`ou_notifications::telegram_polling::run_telegram_polling`]). Counts the
/// messages handled.
pub async fn poll_telegram_updates(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let store = PgNotificationDataStore::new(deps.pool.clone(), Arc::clone(&deps.service));
    let rate_limit = VerificationCodeRateLimit::new(
        Arc::new(CacheRateLimitStore::from_cache(Arc::clone(&deps.cache))),
        VerificationCodeRateLimitConfig::from_env(&deps.env),
    );
    let expiry_minutes = deps.env.parse_int(
        "NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES",
        DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES,
        Some(1),
        None,
        &mut Vec::new(),
    );
    let result = run_telegram_polling(
        &Semaphore::from_backend(deps.valkey.as_deref()),
        &TelegramClient::default(),
        &store,
        Some(&rate_limit),
        expiry_minutes,
        Some(deps.telegram_polling_settings.as_ref()),
        Some(deps.cache.as_ref()),
    )
    .await
    .map_err(failed)?;
    Ok(result.handled_updates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::DeadlineReason;
    use crate::test_helpers::{capture_mail_service, test_deps};
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::{Json, Router};
    use ou_config::EnvSource;
    use ou_crypto::encrypt;
    use serde_json::json;
    use std::time::Duration;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn a_passed_deadline_stops_each_job_and_nothing_set_up_is_nothing_to_do(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));
        let expired = JobDeadline::none();
        expired.end(DeadlineReason::Timeout("expired".to_string()));
        let deps = test_deps(pool);
        assert_eq!(check_server_sending_credentials(&deps, &expired).await?, 0);
        for deadline in [&expired, &deadline] {
            assert_eq!(check_microsoft_teams_app(&deps, deadline).await?, 0);
            assert_eq!(check_expo_push_receipts(&deps, deadline).await?, 0);
            assert_eq!(poll_telegram_updates(&deps, deadline).await?, 0);
        }
        Ok(())
    }

    #[tokio::test]
    async fn each_provider_s_credentials_are_checked_once_when_they_are_due(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let cred_app = Router::new()
            .route(
                "/2010-04-01/Accounts/{sid}",
                get(|| async { (StatusCode::OK, Json(json!({"status": "active"}))) }),
            )
            .route(
                "/v23.0/{phone_id}",
                get(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"error": {"message": "bad token"}})),
                    )
                }),
            )
            .route(
                "/{bot_seg}/getMe",
                get(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"ok": true, "result": {"id": 1}})),
                    )
                }),
            );
        let cred_listener = TcpListener::bind("127.0.0.1:0").await?;
        let cred_addr = cred_listener.local_addr()?;
        let cred_handle = tokio::spawn(async move {
            let _ = axum::serve(cred_listener, cred_app).await;
        });

        let env_cred = EnvSource::new();
        let enc_tok = encrypt("tw-tok-secret", &env_cred.encryption_secret_or_default());
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "callAndSmsProvider" = 'Twilio',
                   "twilioAccountSID" = 'AC_CHECK',
                   "twilioAuthToken" = $2,
                   "twilioPrimaryPhoneNumber" = '+15551112222',
                   "metaWhatsAppAccessToken" = 'wa-check-tok',
                   "metaWhatsAppPhoneNumberId" = '123456',
                   "telegramBotToken" = 'tg-check-tok',
                   "serverSendingHealth" = NULL
               WHERE "_id" = $1"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .bind(&enc_tok)
        .execute(&pool)
        .await?;

        let (mail_svc, _) = capture_mail_service(&pool, false);
        let targets = CredentialsCheckTargets {
            twilio: format!("http://{cred_addr}"),
            whatsapp: format!("http://{cred_addr}"),
            telegram: format!("http://{cred_addr}"),
        };
        let checked =
            check_due_server_credentials(&pool, &env_cred, &targets, Some(mail_svc.as_ref()), now)
                .await?;
        assert!(checked.contains(&"Twilio"));
        assert!(checked.contains(&"WhatsApp"));
        assert!(checked.contains(&"Telegram"));

        // Second immediate call -> nothing due
        let checked_again =
            check_due_server_credentials(&pool, &env_cred, &targets, Some(mail_svc.as_ref()), now)
                .await?;
        assert!(checked_again.is_empty());

        cred_handle.abort();
        Ok(())
    }

    struct CountingGlobalConfigExecutor {
        inner: ou_db_pg::InMemoryPgExecutor,
        global_config_finds: std::sync::atomic::AtomicUsize,
    }

    impl CountingGlobalConfigExecutor {
        fn new(inner: ou_db_pg::InMemoryPgExecutor) -> Self {
            Self {
                inner,
                global_config_finds: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn global_config_find_count(&self) -> usize {
            self.global_config_finds
                .load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl ou_db_pg::PgExecutor for CountingGlobalConfigExecutor {
        async fn find(
            &self,
            req: &ou_db_pg::FindExecRequest,
        ) -> Result<Vec<ou_db_pg::PgRow>, ou_db_pg::DbError> {
            if req.table.table_name == "GlobalConfig" {
                self.global_config_finds
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            self.inner.find(req).await
        }

        async fn count(&self, req: &ou_db_pg::CountExecRequest) -> Result<u64, ou_db_pg::DbError> {
            self.inner.count(req).await
        }

        async fn count_by_group(
            &self,
            req: &ou_db_pg::CountByGroupExecRequest,
        ) -> Result<ou_db_pg::CountByGroupResult, ou_db_pg::DbError> {
            self.inner.count_by_group(req).await
        }

        async fn insert(
            &self,
            req: &ou_db_pg::InsertExecRequest,
        ) -> Result<ou_db_pg::InsertExecResult, ou_db_pg::DbError> {
            self.inner.insert(req).await
        }

        async fn update(
            &self,
            req: &ou_db_pg::UpdateExecRequest,
        ) -> Result<u64, ou_db_pg::DbError> {
            self.inner.update(req).await
        }

        async fn delete(
            &self,
            req: &ou_db_pg::DeleteExecRequest,
        ) -> Result<ou_db_pg::DeleteExecResult, ou_db_pg::DbError> {
            self.inner.delete(req).await
        }

        async fn lock_list<'a>(
            &'a self,
            req: &ou_db_pg::LockListExecRequest,
        ) -> Result<Box<dyn ou_db_pg::LockedList + 'a>, ou_db_pg::DbError> {
            self.inner.lock_list(req).await
        }

        async fn read_m2m_pairs(
            &self,
            join_table: &str,
            src_col: &str,
            dst_col: &str,
            src_ids: &[Uuid],
        ) -> Result<Vec<(Uuid, Uuid)>, ou_db_pg::DbError> {
            self.inner
                .read_m2m_pairs(join_table, src_col, dst_col, src_ids)
                .await
        }

        async fn read_owners(
            &self,
            owner_user_table: &str,
            owner_team_table: &str,
            fk_col: &str,
            record_ids: &[Uuid],
        ) -> Result<std::collections::HashMap<Uuid, (Vec<Uuid>, Vec<Uuid>)>, ou_db_pg::DbError>
        {
            self.inner
                .read_owners(owner_user_table, owner_team_table, fk_col, record_ids)
                .await
        }
    }

    #[tokio::test]
    async fn poll_telegram_updates_caches_global_config_between_runs_and_invalidates_on_generation_bump(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let inner = ou_db_pg::InMemoryPgExecutor::new();
        let mut row = ou_db_pg::PgRow::new();
        row.insert(
            "_id".to_owned(),
            serde_json::Value::String(Uuid::nil().to_string()),
        );
        row.insert(
            "telegramPollForUpdates".to_owned(),
            serde_json::Value::Bool(false),
        );
        row.insert(
            "telegramBotToken".to_owned(),
            serde_json::Value::String("123:abc".to_owned()),
        );
        inner.seed_row("GlobalConfig", row);

        let executor = Arc::new(CountingGlobalConfigExecutor::new(inner));
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::clone(&executor) as Arc<dyn ou_db_pg::PgExecutor>,
            ou_db_pg::PgServiceConfig::default(),
        ));
        let pool = sqlx::PgPool::connect_lazy("postgres://127.0.0.1:1/unused")?;
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(256));
        let deps = ExecutorDeps::new(pool, service, cache);
        let deadline = JobDeadline::none();

        for _ in 0..6 {
            assert_eq!(poll_telegram_updates(&deps, &deadline).await?, 0);
        }
        assert_eq!(
            executor.global_config_find_count(),
            1,
            "polling off should reuse cached GlobalConfig settings for 60s instead of querying every 10s"
        );

        ou_cache::generations::note_change_here(
            ou_model_hooks::global_config::NOTIFICATION_GLOBAL_CONFIG_GENERATION_NAMESPACE,
        );
        assert_eq!(poll_telegram_updates(&deps, &deadline).await?, 0);
        assert_eq!(
            executor.global_config_find_count(),
            2,
            "a notification global config generation bump must immediately invalidate cached Telegram polling settings"
        );

        Ok(())
    }
}
