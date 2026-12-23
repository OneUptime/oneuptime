//! The incidents, alerts and on-call routes Node adds to their models' CRUD
//! (`IncidentAPI`, `AlertAPI`, the on-call and who-is-told APIs and the
//! rest, `ou_domain_incidents`), on Node's tables, under `/api` as Node's
//! BaseAPI mounts them.
//!
//! Backed by live providers:
//! - [`PgIncidentsStore`] & [`PgOnCallStore`] on PostgreSQL,
//! - [`LiveNotificationDispatcher`] on `MailService`, `PgTwilioAccounts`,
//!   Expo Push, Slack, Microsoft Teams, Telegram, WhatsApp, webhooks and
//!   SSRF-guarded holiday calendar feeds,
//! - [`LiveAiDraftProvider`] on `ou_ai::AiService` + PostgreSQL (the "Generate with AI"
//!   postmortems and notes of incidents, episodes, alerts and scheduled maintenance),
//! - `CallTranscripts` on `"IncidentVideoCall"` + `"VideoCallConnection"`,
//! - [`ServerProducts`] enforcing Admin Dashboard > Settings > Products switches,
//! - the datastores' shared cache (Valkey in HA mode) for the calendar feeds'
//!   cached bodies, the setup reminders' claims and the Twilio callbacks'
//!   health, and the database layer's audit log (Enterprise Edition) for the
//!   schedule layers and notification rules these routes write;
//! - Setup Health reading whether the server is OneUptime Cloud, orders free
//!   certificates for custom domains, the release it runs, its email settings
//!   and the cache failed certificate orders are kept in.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use ou_ai::AiService;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::AuthResolver;
use ou_cache::redis_semaphore::Semaphore;
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::InteractionProps;
use ou_domain_core::saas_analytics::SaasAnalytics;
use ou_domain_incidents::call_keypad::DomainKeypadAnswers;
use ou_domain_incidents::incidents_api::{
    read_ai_outcome_records, read_ai_outcomes, AiOutcomeRecordsRequest,
};
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::{
    PgIncidentsStore, PgOnCallStore, PgTwilioAccounts, ServerTwilioEnvironment,
};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::schedule_roster::ScheduleChangeTeller;
use ou_domain_incidents::policy_runs::undelivered_level::UndeliveredLevels;
use ou_domain_incidents::setup_health::SetupHealthSettings;
use ou_domain_incidents::state::{
    DomainError, IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher, OnCallStore,
    OnCallTestPageEventsObserver, ReferenceTranscriptProvider, SystemClock,
};
use ou_domain_incidents::{LiveAiDraftProvider, LiveNotificationDispatcher};
use ou_frontend_host::spa::issues_free_custom_domain_certificates;
use ou_mcp::{AiOutcomeRecordsAsk, AiOutcomesReadError, McpAiOutcomes};
use ou_model_hooks::DashboardUrl;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::features::{Context, WiredParts};
use crate::keys;

/// The Twilio accounts a request to OneUptime's Twilio webhooks may be signed with, built from
/// explicit parts so both API routes and worker bootstrap share one construction path.
pub(crate) fn twilio_accounts_from_parts(
    datastores: &Datastores,
    env: &EnvSource,
    env_names: &[String],
) -> Arc<PgTwilioAccounts> {
    Arc::new(PgTwilioAccounts::new(
        datastores.postgres.clone(),
        keys::encryption_secret(env),
        env.previous_encryption_secret(),
        ServerTwilioEnvironment::from_vars(crate::env_vars(env, env_names)),
    ))
}

/// The Twilio accounts a request to OneUptime's Twilio webhooks may be signed with: the
/// projects' Twilio configs and the server's own (`GLOBAL_TWILIO_`, else the saved one), their
/// auth tokens read with the installation's encryption secret. The on-call keypad and the SMS
/// and call status callbacks are checked against them.
pub(crate) fn twilio_accounts(context: &Context<'_>) -> Arc<PgTwilioAccounts> {
    twilio_accounts_from_parts(context.datastores, context.env, context.env_names)
}

/// Expo Push API endpoints used when `EXPO_ACCESS_TOKEN` is configured.
const EXPO_PUSH_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";
const EXPO_PUSH_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

/// Inputs for building [`IncidentsDomainState`] and populating `AppDatabase`'s incident relays
/// (`schedule_change_teller`, `on_call_run_feed`, `undelivered_levels`, `keypad_answers`,
/// `call_transcripts`) and `ou_ai::incidents_tool_reads`.
pub(crate) struct IncidentsStateParts<'a> {
    pub(crate) config: &'a AppConfig,
    pub(crate) env: &'a EnvSource,
    pub(crate) env_names: &'a [String],
    pub(crate) datastores: &'a Datastores,
    pub(crate) database: &'a AppDatabase,
    pub(crate) edition: &'a Edition,
    pub(crate) signing_key: &'a TokenSigningKey,
    pub(crate) auth: Arc<dyn AuthResolver>,
    pub(crate) ai_service: Arc<AiService>,
}

/// Builds [`IncidentsDomainState`], fills `AppDatabase`'s incident relays, and installs
/// `ou_ai::incidents_tool_reads` (`get_setup_health`, `who_is_told`).
pub(crate) fn build_state_from_parts(
    parts: IncidentsStateParts<'_>,
) -> Result<Arc<IncidentsDomainState>, DomainError> {
    let IncidentsStateParts {
        config,
        env,
        env_names,
        datastores,
        database,
        edition,
        signing_key,
        auth,
        ai_service,
    } = parts;
    let pool = datastores.postgres.clone();
    let secret = keys::encryption_secret(env);
    let previous = env.previous_encryption_secret();
    let twilio_accounts = twilio_accounts_from_parts(datastores, env, env_names);
    let mail = Arc::new(crate::mail::mail_service(
        config,
        env,
        database,
        Some(datastores.cache_backend()),
    ));
    // Which Enterprise features work now: a page or a notification reaches a custom channel only
    // while custom channels are active.
    let enterprise_features = crate::licensing::server_features(
        edition.is_enterprise(),
        crate::billing_enabled(env),
        database.licensing(),
    );
    let setup_health_features = Arc::clone(&enterprise_features);
    // How a save of a schedule's layers and a write of a user override tell the people they
    // put on call at once, through their notification settings, as the workers' hand-off does,
    // and put them in the Slack user groups and Microsoft Teams tags that follow the schedule.
    let schedule_change_teller = Arc::new(
        ScheduleChangeTeller::new(
            pool.clone(),
            UserNotificationService::new(
                ChannelDispatcher::new(
                    pool.clone(),
                    Some(Arc::clone(&mail)),
                    env,
                    crate::billing_enabled(env),
                    config.base_url(),
                )
                .with_cache(datastores.cache_backend())
                .with_enterprise_features(Arc::clone(&enterprise_features))
                .with_milestones(database.milestones()),
            ),
            Semaphore::from_backend(datastores.cache.as_deref()),
            PolicyChannels {
                service: database.service(),
                workspaces: Arc::new(database.workspace_messaging()),
                dashboard_url: DashboardUrl::from_env(env),
            },
        )
        .with_user_groups(Arc::new(crate::platform::workspace_user_groups_from_parts(
            datastores, database, env, edition,
        ))),
    );
    database.set_schedule_change_teller(Arc::clone(&schedule_change_teller));
    let mut dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(mail),
        Arc::clone(&twilio_accounts) as Arc<dyn ou_domain_incidents::twilio::TwilioAccountSource>,
        secret.clone(),
        previous.clone(),
    )
    .with_billing_enabled(crate::billing_enabled(env))
    .with_public_base_url(config.base_url())
    .with_signing_key(signing_key.active_key())
    .with_env(env.clone())
    .with_enterprise_features(Arc::clone(&enterprise_features));
    if let Some(token) = env.get_non_empty("EXPO_ACCESS_TOKEN") {
        dispatcher = dispatcher.with_expo_push_client(ExpoPushClient::new(
            EXPO_PUSH_SEND_URL,
            EXPO_PUSH_RECEIPTS_URL,
            Some(token),
        ));
    }
    let transcripts_of_calls = crate::call_transcripts::call_transcripts(
        &pool,
        &database.service(),
        env,
        Arc::clone(&ai_service),
        Arc::new(database.workspace_messaging()),
    );
    // What the pages these routes send tell beyond their own rows: the record's feed, each
    // step's channel list, the run's chat message (`ou_domain_incidents::paging_feed`).
    let run_messages = RunMessageConfig {
        encryption_secret: secret.clone(),
        previous_encryption_secret: previous.clone(),
        ..RunMessageConfig::default()
    };
    let paging_feed = PagingFeed::new(
        pool.clone(),
        database.service(),
        DashboardUrl::from_env(env),
    )
    .with_run_messages(run_messages.clone())
    .with_workspace_messaging(Arc::new(database.workspace_messaging()))
    .with_cache(datastores.cache_backend());
    // Every writer outside `ou-domain-incidents` (phone keypad in `ou-notifications`, monitor
    // take-over in `ou-monitor`, AI toolbox / Page Now in `ou-ai`) reaches the same feed writer.
    database
        .on_call_run_feed()
        .fill(Arc::new(paging_feed.clone()));
    // The person a page reaches joins the channels of the record it pages for.
    let dispatcher = Arc::new(
        dispatcher
            .with_cache(datastores.cache_backend())
            .with_paging_feed(paging_feed.clone())
            .with_workspace_messaging(Arc::new(database.workspace_messaging()))
            .with_milestones(database.milestones()),
    );
    // Readiness counts a custom channel only while custom channels are active.
    let oncall_store = Arc::new(
        PgOnCallStore::new(pool.clone(), secret.clone(), previous.clone())
            .with_paging_feed(paging_feed)
            .with_enterprise_features(enterprise_features)
            .with_milestones(database.milestones()),
    );
    // A provider's report of a page it could not deliver may leave an on-call level nobody
    // can be reached at: its run moves on at once.
    database.set_undelivered_levels(Arc::new(UndeliveredLevels::new(
        pool.clone(),
        datastores.cache_backend(),
        Arc::clone(&oncall_store) as Arc<dyn OnCallStore>,
        Arc::clone(&dispatcher) as Arc<dyn NotificationDispatcher>,
        run_messages,
    )));
    let ai_drafts = Arc::new(
        LiveAiDraftProvider::from_ai_service(ai_service, pool.clone())
            .with_encryption_secret(secret.clone()),
    );
    // Superseded immediately below by `state.set_call_transcripts(transcripts_of_calls)`.
    let transcripts = Arc::new(ReferenceTranscriptProvider::default());
    let state = IncidentsDomainState::new(
        auth,
        Arc::new(PgIncidentsStore::new(pool)),
        oncall_store,
        ai_drafts,
        transcripts,
        dispatcher,
        secret,
        Arc::new(SystemClock),
        IncidentsSharedParts {
            cache: datastores.cache_backend(),
            atomic_cache: datastores.atomic_cache(),
            audit_log: database.emitters().audit,
        },
    );
    state.set_token_signing_key(signing_key.active_key())?;
    state.set_twilio_accounts(twilio_accounts);
    state.set_public_base_url(&config.base_url());
    state.set_schedule_change_teller(schedule_change_teller);
    state.set_test_page_events(Arc::new(SaasTestPageEventsObserver {
        pool: datastores.postgres.clone(),
        analytics: database.saas_analytics(),
    }));
    let mut warnings = Vec::new();
    let server_products = ServerProducts::from_env(database.service(), env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    state.set_server_products(server_products);
    // What a record's page offers is asked of the checks the app's own writes run.
    state.set_record_service(database.service());
    // A key pressed on another provider's call is answered as one pressed on Twilio's.
    database
        .keypad_answers()
        .fill(Arc::new(DomainKeypadAnswers::new(Arc::clone(&state))));
    // A deleted call takes back through it what was posted of its transcript.
    database.set_call_transcripts(transcripts_of_calls.clone());
    state.set_call_transcripts(transcripts_of_calls);
    state.setup_health.configure(SetupHealthSettings {
        is_billing_enabled: crate::billing_enabled(env),
        issues_free_custom_domain_certificates: issues_free_custom_domain_certificates(env),
        app_version: Some(env.app_version()),
        env: env.clone(),
        cache: Some(datastores.cache_backend()),
        // Who is told names a custom channel only while a page would reach it.
        enterprise_features: Some(setup_health_features),
    });
    // OneUptime AI's get_setup_health and who_is_told read Setup Health and a monitor's chain
    // as this domain answers them (the first state built installs them).
    ou_ai::incidents_tool_reads::install_incidents_tool_reader(Arc::new(
        ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader::new(Arc::clone(&state)),
    ));
    Ok(state)
}

/// The routes on `context`'s PostgreSQL, telling callers apart with `auth`
/// and signing their links with the installation's key: Twilio's requests
/// are checked against the projects' Twilio accounts and the server's own
/// (`GLOBAL_TWILIO_`), at the address the server is reached at. Says too what
/// the state was built with ([`IncidentsDomainState::wiring`]).
pub fn router(
    context: &Context<'_>,
    auth: Arc<dyn AuthResolver>,
    ai_service: Arc<AiService>,
) -> Result<(Router, WiredParts, Arc<dyn McpAiOutcomes>), DomainError> {
    let state = build_state_from_parts(IncidentsStateParts {
        config: context.config,
        env: context.env,
        env_names: context.env_names,
        datastores: context.datastores,
        database: context.database,
        edition: context.edition,
        signing_key: context.signing_key,
        auth,
        ai_service,
    })?;
    let wiring = state.wiring();
    // The MCP server's get_ai_outcomes reads AI Results through the readers of its routes.
    let ai_outcomes: Arc<dyn McpAiOutcomes> = Arc::new(DomainAiOutcomes(Arc::clone(&state)));
    Ok((
        Router::new().nest("/api", ou_domain_incidents::build_router(state)),
        wiring,
        ai_outcomes,
    ))
}

/// AI Results as the MCP server's `get_ai_outcomes` reads them: through the readers of the
/// incidents domain's own AI Results routes (`read_ai_outcomes`, `read_ai_outcome_records`), as
/// the tool's caller - an API key too, as Node's tool read them.
#[derive(Debug, Clone)]
pub struct DomainAiOutcomes(pub Arc<IncidentsDomainState>);

/// Forwards test-page send and acknowledgement events to [`SaasAnalytics`] (`#15568`).
struct SaasTestPageEventsObserver {
    pool: PgPool,
    analytics: Arc<SaasAnalytics>,
}

impl OnCallTestPageEventsObserver for SaasTestPageEventsObserver {
    fn on_test_page_sent(
        &self,
        project_id: &str,
        execution_log_id: &str,
        sent_by_user_id: &str,
        kind: &str,
        record_kind: &str,
    ) {
        let (Ok(pid), Ok(uid)) = (
            Uuid::parse_str(project_id),
            Uuid::parse_str(sent_by_user_id),
        ) else {
            return;
        };
        self.analytics.on_test_page_sent(
            self.pool.clone(),
            pid,
            execution_log_id.to_string(),
            uid,
            kind.to_string(),
            record_kind.to_string(),
        );
    }

    fn on_test_page_acknowledged(
        &self,
        project_id: &str,
        execution_log_id: &str,
        acknowledged_by_user_id: &str,
        channel: &str,
    ) {
        let (Ok(pid), Ok(uid)) = (
            Uuid::parse_str(project_id),
            Uuid::parse_str(acknowledged_by_user_id),
        ) else {
            return;
        };
        self.analytics.on_test_page_acknowledged(
            self.pool.clone(),
            pid,
            execution_log_id.to_string(),
            uid,
            channel.to_string(),
        );
    }
}

/// What a refused or failed read of AI Results tells the tool: the route's status and words.
fn ai_outcomes_read_error(error: DomainError) -> AiOutcomesReadError {
    AiOutcomesReadError {
        status: error.status_code().as_u16(),
        message: error.to_string(),
    }
}

#[async_trait]
impl McpAiOutcomes for DomainAiOutcomes {
    async fn outcomes(
        &self,
        props: &InteractionProps,
        project_id: &str,
    ) -> Result<Value, AiOutcomesReadError> {
        read_ai_outcomes(&self.0, props, project_id)
            .await
            .map_err(ai_outcomes_read_error)
    }

    async fn records(
        &self,
        props: &InteractionProps,
        project_id: &str,
        ask: &AiOutcomeRecordsAsk,
    ) -> Result<Value, AiOutcomesReadError> {
        let request = AiOutcomeRecordsRequest {
            part: ask.part.clone(),
            outcome: ask.outcome.clone(),
            window_end: None,
            skip: ask.skip,
            page_size: ask.page_size,
        };
        read_ai_outcome_records(&self.0, props, project_id, &request)
            .await
            .map_err(ai_outcomes_read_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EnvSource;
    use sqlx::postgres::PgPoolOptions;
    use std::time::Duration;

    #[tokio::test]
    async fn test_page_observer_and_ai_outcomes_error_cover_valid_and_invalid_inputs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let observer = SaasTestPageEventsObserver {
            pool,
            analytics: Arc::new(SaasAnalytics::from_env(&EnvSource::default(), false)),
        };
        // Invalid UUIDs return early without touching PG/analytics
        observer.on_test_page_sent("bad", "exec-1", "bad-u", "SMS", "Incident");
        observer.on_test_page_acknowledged("bad", "exec-1", "bad-u", "SMS");
        // Valid UUIDs forward to disabled SaasAnalytics
        let pid = Uuid::new_v4().to_string();
        let uid = Uuid::new_v4().to_string();
        observer.on_test_page_sent(&pid, "exec-1", &uid, "SMS", "Incident");
        observer.on_test_page_acknowledged(&pid, "exec-1", &uid, "SMS");

        let bad = ai_outcomes_read_error(DomainError::BadData("bad input".into()));
        assert_eq!(bad.status, 400);
        assert!(bad.message.contains("bad input"));
        let denied = ai_outcomes_read_error(DomainError::Forbidden("no".into()));
        assert_eq!(denied.status, 403);
        Ok(())
    }
}
