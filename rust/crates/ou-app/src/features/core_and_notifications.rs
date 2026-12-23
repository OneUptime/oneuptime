//! Core API, admin, identity, notifications, frontends, docs, workers, telemetry, and workflow feature-set mounts.

use std::collections::HashMap;
use std::sync::Arc;

use crate::docs_site_links::AppDocsSiteLinks;
use async_trait::async_trait;
use axum::Router;
use ou_admin::admin_configuration::AdminConfigSnapshot;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::health_findings::HealthThresholds;
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState, HealthSettings};
use ou_ai::auto_remediation::chat_actions::AiRemediationApprovalPresses;
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_auth::pg_store::PgIdentityStore;
use ou_base_api::{
    permission_snapshot_router, AuthResolver, BaseApiConfig, BaseApiRouter,
    NotificationMethodAddLimit,
};
use ou_cache::CacheBackend;
use ou_codegen::openapi::{OpenApiHttpState, OpenApiVersion};
use ou_config::{EnvSource, FeatureSet};
use ou_crypto::decrypt_with_rotation;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{PgService, SqlxPgExecutor};
use ou_domain_incidents::twilio::TwilioStatusCallbackSignatures;
use ou_domain_platform::security_playbook_decision::PlatformPlaybookApprovalPresses;
use ou_frontend_host::api_reference::ApiReferenceEngine;
use ou_frontend_host::docs::feedback_store::PgDocsFeedbackStore;
use ou_frontend_host::docs::{load_docs_locales, DocsContentStore, DocsEngine, DocsNavGroup};
use ou_frontend_host::pg_resolver::{PgFrontendResolver, PgFrontendSettings};
use ou_frontend_host::site_links::DocsSiteLinksReader;
use ou_frontend_host::spa::InstallScriptHost;
use ou_notifications::email_service::MailService;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::messaging_push::{
    ExpoPushClient, TelegramClient, WhatsAppClient, WhatsAppSendsOnTheirWay,
};
use ou_notifications::project_messaging::{MessagingCostConfig, ProjectSendChecks};
use ou_notifications::remediation_approval::{
    RemediationApprovalPresses, RemediationPress, RemediationPressOutcome,
};
use ou_notifications::router::admin_email::PgUserEmails;
use ou_notifications::router::alt_callbacks::{AltProviderCallbackSecrets, SinchVoiceAppSecret};
use ou_notifications::router::{
    notification_router, read_push_relay_server_enabled, EmailEventSecrets, NotificationRouterState,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::sms_or_call_auto_recharge::SmsOrCallAutoRecharge;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use ou_notifications::telegram_updates::DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES;
use ou_notifications::voice_sms::{CallAndSmsGatewayClient, TwilioClient};
use ou_notifications::whatsapp_store::PgWhatsAppStatusStore;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, OnCallCalendarFeedRateLimit,
    OnCallCalendarFeedRateLimitConfig, RateLimitStore, VerificationCodeRateLimit,
    VerificationCodeRateLimitConfig, WrongClusterKeyLimit,
};
use serde_json::Value;
use sqlx::PgPool;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::enterprise::{EnterpriseContext, EnterpriseModule};
use crate::frontend::admin::AdminPageAccess;
use crate::frontend::env::FrontendEnvironment;
use crate::frontend::{FirstAccount, FrontendHost, FrontendSettings, PublicPages};
use crate::licensing::{LicenseResponseSettings, LicenseRoute};
use crate::{identity, ingest, keys, probes};

use super::ai_and_analytics::{
    ai, analytics, build_ai_core, cloud_budgets, cloud_cost_groups, cloud_cost_reports, cloud_tags,
    code_fix_readiness, ExceptionAi,
};
use super::*;

/// The `/realtime` socket's name in the report.
pub(super) const REALTIME_ROUTER: &str = "ou_realtime::RealtimeServer (/realtime/socket: the dashboard's live updates and the postmortems' shared documents, over Valkey pub/sub or single-node Tokio broadcast)";

/// The routes `ou_admin` serves, in the report.
const ADMIN_ROUTER: &str = "ou_admin::build_admin_router (/api/ingress/certificates behind the cluster key, /api/status-page/custom-domain-allowed, /status/health on PgInstallationHealthFindings, /metrics/probe-scheduling, /api/admin/health, /api/admin/health/doctor, /api/admin/log-level, /api/admin/configuration, /api/admin/self-monitoring behind PgAuthResolver) on PostgreSQL, ClickHouse and AppCache";

/// What the Node app serves whatever its role for the ingress, fleet scrapers,
/// external health monitors, and the Admin Dashboard (`IngressCertificates`,
/// `CustomDomainAllowed`, `StatusHealth`, `ProbeScheduling`, `AdminHealth`,
/// `AdminLogLevel`, `AdminConfiguration`, `AdminSelfMonitoring`).
pub(super) fn admin(context: &Context<'_>, builder: &mut Builder) {
    let env = context.env;
    let client_ip = ClientIpResolver::from_env(env);
    let app_cache = context.datastores.app_cache();
    let cache: Arc<dyn CacheBackend> = context.datastores.cache_backend();
    let limits: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(app_cache));
    let cluster_key = ClusterKeyAuthorization::new(
        env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(Arc::clone(&limits))),
        client_ip,
    );
    let state = AdminState::new(
        context.datastores.postgres.clone(),
        AdminSettings {
            host: context.config.host.clone(),
            encryption: EncryptionSecrets::new(
                keys::encryption_secret(env),
                env.previous_encryption_secret(),
            ),
        },
        AdminServices {
            cluster_key: Arc::new(cluster_key),
            rate_limit_store: Some(limits),
            client_ip,
            installation_health: None,
        },
    )
    .with_auth_resolver(context.auth.clone())
    .with_app_version(app_version(env))
    .with_read_replica(context.datastores.read_replica.clone())
    .with_clickhouse(Arc::new(context.datastores.clickhouse.clone()))
    .with_cache(cache)
    .with_config_snapshot(AdminConfigSnapshot::from_env(env))
    .with_log_level_controller(Arc::clone(context.log_levels))
    .with_self_heartbeat_url(env.get_non_empty("SELF_HEARTBEAT_URL").as_deref())
    .with_monitored_queues(ou_admin::health_findings::MONITORED_QUEUES)
    // The role the server runs as, `--role` too: the one its process says
    // in Valkey that it runs as (`Composition::say_it_runs`).
    .with_health_settings(HealthSettings {
        app_role: context.config.role.as_str().to_string(),
        ..HealthSettings::from_env(env, context.edition.is_enterprise())
    })
    // OneUptime Health's fixes: run once the master admin's own session
    // confirmed it's theirs, the test email through the server's mail
    // settings, and the migrations as this server's start runs them.
    .with_session_confirmation(Arc::new(
        crate::health_actions::CoreSessionConfirmation::new(crate::core_domain::state(
            context.config,
            env,
            context.datastores,
            context.database,
            context.edition,
            context.auth.clone(),
            context.datastores.app_cache(),
        )),
    ))
    .with_test_email(Arc::new(crate::health_actions::MailServerTestEmail::new(
        Arc::new(crate::mail::mail_service(
            context.config,
            env,
            context.database,
            Some(context.datastores.cache_backend()),
        )),
    )));
    let state = match context.migrations {
        Some(runner) => state.with_migrations_runner(runner.clone()),
        None => state,
    };
    // The scheduled jobs, where this process runs the background jobs' code.
    let jobs = context
        .workers
        .and_then(|runtime| crate::workers::scheduled_job_records(runtime, context.datastores));
    let state = match jobs {
        Some(jobs) => state.with_scheduled_jobs(jobs),
        None => state,
    };
    // What the update check stored, for what lies between this release and a newer one.
    let state = state.with_update_source(Arc::new(ou_workers::update_check::HealthUpdates::new(
        context.datastores.postgres.clone(),
        context.env,
        crate::billing_enabled(context.env),
    )));
    // The Enterprise module's license, for when it expires (none on the Community Edition).
    let state = state.with_license_source(Arc::new(crate::licensing::health::HealthLicense::new(
        context.database.licensing(),
        crate::billing_enabled(context.env),
    )));
    // Which Enterprise features work now: the custom channels are spoken of only while active.
    let state = state.with_enterprise_features(crate::licensing::server_features(
        context.edition.is_enterprise(),
        crate::billing_enabled(context.env),
        context.database.licensing(),
    ));
    // Where the server's WhatsApp and Telegram stand, for when either fails.
    let state = state.with_extended_channel_source(Arc::new(
        ou_workers::executors::server_sending_states::HealthExtendedChannels::new(
            context.datastores.postgres.clone(),
        ),
    ));
    // The Network check: the hosts the server's settings use, reached as its
    // own requests reach them, through its outbound proxies (#14868).
    let state = state
        .with_network_check_options(ou_admin::network_check::NetworkCheckOptions::from_env(env))
        .with_network_settings(Arc::new(
            ou_workers::network_settings::HealthNetworkSettings::new(
                context.datastores.postgres.clone(),
                Arc::new(env.clone()),
                Some(Arc::new(crate::mail::mail_service(
                    context.config,
                    env,
                    context.database,
                    Some(context.datastores.cache_backend()),
                ))),
                context.edition.is_enterprise(),
            ),
        ));
    // What a global probe behind on its network devices needs to keep up, as its page reads it.
    let state = state.with_device_poll_capacity_source(Arc::new(
        ou_domain_core::probe_capacity_health::HealthDevicePollCapacity::new(
            context.datastores.postgres.clone(),
            Some(context.datastores.cache_backend()),
        ),
    ));
    // The address check: HTTP_PROTOCOL://HOST opened as a visitor opens it, through whatever
    // stands in front of OneUptime, with the readiness proof only this installation answers
    // (#15383).
    let proof_key = context.signing_key.active_key().to_string();
    let state =
        state.with_address_check_options(ou_admin::address_check::AddressCheckOptions::new(
            context
                .config
                .http_protocol
                .trim()
                .eq_ignore_ascii_case("https"),
            &context.config.host,
            Arc::new(move |at| {
                ou_domain_platform::custom_domain_readiness::create_proof(&proof_key, at)
            }),
        ));
    // Where the server's Slack and Microsoft Teams apps stand, for each problem of either.
    let state = state.with_workspace_app_source(Arc::new(
        ou_workers::executors::workspace_app_health::HealthWorkspaceApps::new(
            context.datastores.postgres.clone(),
            |name| context.env.get(name).map(str::to_string),
        ),
    ));
    // The server setup checklist, for each of its steps that is open.
    let state = state.with_server_setup_source(crate::core_domain::server_setup_source(
        context.config,
        context.env,
        context.datastores,
        context.database,
        context.edition,
        context.datastores.cache_backend(),
    ));
    // Snapshot `StatusHealthReader` (`GET /status/health`) ONLY after attaching every health
    // source above so external health probes match OneUptime Health (`GET /api/admin/health`).
    let state = state.with_pg_installation_health(HealthThresholds::default());
    builder.mount(None, ADMIN_ROUTER, build_admin_router(state));
    builder.wired(ADMIN_ROUTER, context.log_levels.wiring());
}

/// The identity router's name in the report.
const IDENTITY_ROUTER: &str = "ou_auth::router::build_identity_router on PgIdentityStore (/api/identity and /, /status-page, /api/identity/status-page, /api/dashboard/private-user, /api/form/private-user, /api/user-webauthn)";

pub(super) fn identity(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Identity);
    let app_cache = context.datastores.app_cache();
    let mailer = crate::mail::account_mailer(
        context.config,
        context.env,
        context.database,
        Some(context.datastores.cache_backend()),
    );
    let state = crate::identity::state(context, app_cache, mailer);
    if let Ok(state) = &state {
        builder.identity = Some(Arc::clone(state));
    }
    builder.mount_built(
        feature_set,
        IDENTITY_ROUTER,
        state.map(ou_auth::router::build_identity_router),
        "a HOST a passkey's relying party can be named for",
    );
}

/// The notification router's name in the report.
const NOTIFICATION_ROUTER: &str = "ou_notifications::router::notification_router (/api/notification, provider webhooks, workspace routes, push relay and master-admin broadcast email) on PgWhatsAppStatusStore, MailService, CacheRateLimitStore, AuthResolverSessions, TwilioStatusCallbackSignatures (Twilio's status callbacks checked against PgTwilioAccounts, refusals counted in the shared cache) and ProjectSendChecks (the internal send routes' messages held to their project's block, switches and balance, and paid for)";

/// Expo Push API endpoints used when `EXPO_ACCESS_TOKEN` is configured.
const EXPO_PUSH_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";
const EXPO_PUSH_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

/// What a message the server sends for a project outside `ChannelDispatcher` - one posted to an
/// internal send route, a workflow's text or call - is held to, and paid with (#15518): a
/// master admin's block, the project's switch for a paid channel, its balance where the server
/// bills, at the costs it is configured with; the owners told by `mail` once a channel off or a
/// balance used up holds a message back.
pub(crate) fn project_send_checks(
    datastores: &Datastores,
    database: &AppDatabase,
    env: &EnvSource,
    mail: Arc<MailService>,
    public_base_url: String,
) -> ProjectSendChecks {
    ProjectSendChecks::new(
        datastores.postgres.clone(),
        Arc::new(
            PgEmailStore::new(database.service())
                .with_enterprise_features(database.enterprise_features()),
        ),
        crate::billing_enabled(env),
        MessagingCostConfig::from_settings(|key| env.get_non_empty(key)),
    )
    .with_mail_service(mail, public_base_url)
}

/// Auto Recharge of a project's SMS and call balance, charged through `provider` (#15626): the
/// recharge lock and the memory of a failed charge in the shared cache, the owners told through
/// the server's mail when a charge fails, and the operator's Slack channel
/// (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`) of every refill.
pub(super) fn sms_or_call_auto_recharge(
    composition: &Composition,
    provider: Arc<dyn ou_billing::BillingProvider>,
) -> SmsOrCallAutoRecharge {
    let datastores = &composition.datastores;
    let mail = Arc::new(crate::mail::mail_service(
        &composition.config,
        &composition.env,
        &composition.database,
        Some(datastores.cache_backend()),
    ));
    SmsOrCallAutoRecharge::new(
        datastores.postgres.clone(),
        composition.database.service(),
        provider,
        datastores.cache_backend(),
        datastores.distributed_lock(),
        datastores.atomic_cache(),
    )
    .with_owner_mail(mail)
    .with_operator_slack(
        Arc::new(SlackClient::default()),
        composition
            .env
            .get_non_empty("NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE"),
    )
}

pub(super) fn notification(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Notification);
    let env = context.env;
    let app_cache = context.datastores.app_cache();
    let limits: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(app_cache));
    let mail = Arc::new(crate::mail::mail_service(
        context.config,
        env,
        context.database,
        Some(context.datastores.cache_backend()),
    ));
    let expo_client = env.get_non_empty("EXPO_ACCESS_TOKEN").map(|token| {
        Arc::new(ExpoPushClient::new(
            EXPO_PUSH_SEND_URL,
            EXPO_PUSH_RECEIPTS_URL,
            Some(token),
        ))
    });
    let twilio_sid = env
        .get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID")
        .or_else(|| env.get_non_empty("TWILIO_ACCOUNT_SID"));
    let twilio_token = env
        .get_non_empty("GLOBAL_TWILIO_AUTH_TOKEN")
        .or_else(|| env.get_non_empty("TWILIO_AUTH_TOKEN"));
    let twilio_from = env
        .get_non_empty("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER")
        .or_else(|| env.get_non_empty("TWILIO_PHONE_NUMBER"));
    let twilio_client = match (twilio_sid, twilio_token.clone(), twilio_from) {
        (Some(sid), Some(tok), Some(from)) => {
            Some(Arc::new(TwilioClient::new(sid, tok, from, None)))
        }
        _ => None,
    };

    let (gateway_client, gateway_callback_token, alt_callback_secrets) =
        parse_global_telephony_clients_and_secrets(env);

    let teams_cloud = MicrosoftTeamsCloud::parse(
        env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref(),
    )
    .unwrap_or_else(|err| {
        tracing::warn!(error = %err, "invalid MICROSOFT_TEAMS_CLOUD; falling back to Commercial");
        MicrosoftTeamsCloud::Commercial
    });
    let teams_client = Some(Arc::new(MicrosoftTeamsClient::new(teams_cloud, true)));
    let bot_verifier = env
        .get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_ID")
        .map(|app_id| Arc::new(BotFrameworkTokenVerifier::new(teams_cloud, app_id, None)));
    // What the bot signs in with to answer a press of a card's button where it was pressed.
    let teams_app = TeamsAppCredentials::from_settings(|setting| env.get_non_empty(setting));

    // Twilio's SMS status, call status and answering machine callbacks are checked against the
    // accounts their messages and calls went out on, as the on-call keypad is, and each refusal
    // and acceptance is counted where OneUptime Health reads them.
    let twilio_status_callback_checks = TwilioStatusCallbackSignatures::new(
        crate::incidents::twilio_accounts(context),
        Some(context.config.base_url()),
    )
    .with_cache(
        context.datastores.cache_backend(),
        context.datastores.atomic_cache(),
    );
    // Every internal send route holds a message to its project, and pays for one on the
    // server's account (#15518).
    let project_sends = project_send_checks(
        context.datastores,
        context.database,
        env,
        Arc::clone(&mail),
        context.config.base_url(),
    );
    // OneUptime AI in Slack (`/oneuptime ask`, `@mention`, DM) and Microsoft Teams (`#15091`):
    // read-only observability tools, project AI context, external read-only MCP servers, and
    // per-run limits capped at the chat app's 25-minute window.
    let chat_ai_core = build_ai_core(context);
    let chat_ai_ch = ai_clickhouse_query_client(env, &context.datastores.clickhouse);
    let chat_ai_telemetry_scopes = Arc::new(ReadScopes::new(Arc::new(PgResourceScopeStore::new(
        context.datastores.postgres.clone(),
    ))));
    let chat_ai_tools: Arc<dyn ou_ai::ObservabilityToolExecutor> = Arc::new(
        ou_ai::ProjectScopedToolExecutor::new(
            context.datastores.postgres.clone(),
            chat_ai_ch.clone(),
        )
        .with_telemetry_read_scopes(chat_ai_telemetry_scopes),
    );
    let chat_ai_run_limits: Arc<dyn ou_ai::run_limits::AiRunLimitsSource> = Arc::new(
        ou_ai::run_limits::PgAiRunLimitsReader::new(context.datastores.postgres.clone())
            .with_dashboard_url(Some(chat_ai_core.dashboard_url.clone())),
    );
    let chat_ai_mcp = external_mcp_access(env, context.datastores, context.database);
    let chat_ai_answerer = Arc::new(
        ou_ai::chat_ops::LiveChatAiAnswerer::new(
            Arc::clone(&chat_ai_core.ai_service) as Arc<dyn ou_ai::ProjectLlm>,
            chat_ai_tools,
            context.datastores.postgres.clone(),
            context.database.service(),
            chat_ai_ch.is_some(),
            chat_ai_run_limits,
        )
        .with_external_mcp(Some(chat_ai_mcp))
        .with_dashboard_url(Some(chat_ai_core.dashboard_url)),
    );
    let state = NotificationRouterState {
        mail_service: Some(mail),
        user_emails: Some(Arc::new(PgUserEmails::new(context.database.service()))),
        twilio_client,
        twilio_webhook_auth_token: twilio_token,
        twilio_public_base_url: context.config.base_url(),
        twilio_status_callback_checks: Some(Arc::new(twilio_status_callback_checks)),
        keypad_signing_secret: context.signing_key.active_key().to_string(),
        keypad_answers: context.database.keypad_answers(),
        run_feed: context.database.on_call_run_feed(),
        gateway_client,
        gateway_callback_token,
        telegram_client: Some(Arc::new(TelegramClient::default())),
        whatsapp_client: Some(Arc::new(WhatsAppClient::default())),
        whatsapp_app_secret: env.get_non_empty("WHATSAPP_META_APP_SECRET"),
        whatsapp_verify_token: env.get_non_empty("WHATSAPP_META_WEBHOOK_VERIFY_TOKEN"),
        whatsapp_sends: WhatsAppSendsOnTheirWay::new(
            context.datastores.cache_backend(),
            context.datastores.distributed_lock(),
            "",
        ),
        expo_client,
        push_relay_server_enabled: read_push_relay_server_enabled(
            env.get("PUSH_NOTIFICATION_RELAY_SERVER_ENABLED"),
            crate::billing_enabled(env),
        ),
        slack_client: Some(Arc::new(SlackClient::default())),
        slack_signing_secret: env.get_non_empty("SLACK_APP_SIGNING_SECRET"),
        notification_slack_webhook_on_ai_feedback: env
            .get_non_empty("NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK"),
        teams_client,
        teams_app,
        bot_verifier,
        token_signing_key: Some(context.signing_key.active_key().to_string()),
        // A press of a playbook step's approval buttons is decided by the run's own decision.
        playbook_approvals: Some(Arc::new(
            PlatformPlaybookApprovalPresses::new(
                context.datastores.postgres.clone(),
                context.database.service(),
            )
            .with_workspace_messaging(Arc::new(context.database.workspace_messaging())),
        )),
        // A press of an AI remediation fix's buttons in Slack or Microsoft Teams (#15545, #16634),
        // resolving live Enterprise product branding with config fallback.
        remediation_approvals: Some(Arc::new(BrandedRemediationApprovalPresses {
            pool: context.datastores.postgres.clone(),
            service: context.database.service(),
            messaging: Arc::new(context.database.workspace_messaging()),
            dashboard_url: Some(context.config.base_url().to_owned()),
            enterprise: context.edition.module().map(Arc::clone),
            fallback_product_name: context.config.product_name.clone(),
        })),
        chat_ai: Some(chat_ai_answerer),
        email_event_secrets: context.email_event_secrets.clone(),
        alt_callback_secrets,
        client_ip_resolver: ClientIpResolver::from_env(env),
        verification_code_expiry_minutes: env.parse_int(
            "NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES",
            DEFAULT_VERIFICATION_CODE_EXPIRY_MINUTES,
            Some(1),
            None,
            &mut Vec::new(),
        ),
        ..NotificationRouterState::with_whatsapp_statuses(Arc::new(PgWhatsAppStatusStore::new(
            context.datastores.postgres.clone(),
        )))
    }
    .with_pg_stores(
        context.datastores.postgres.clone(),
        context.database.service(),
        Some(context.datastores.cache_backend()),
    )
    .with_project_send_checks(project_sends)
    .with_shared_rate_limit_store(
        env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key().to_string(),
        limits,
    )
    .with_auth_resolver(context.auth.clone());
    builder.mount(
        feature_set,
        NOTIFICATION_ROUTER,
        notification_router(Arc::new(state)),
    );
}

/// The CRUD API's name in the report.
const BASE_API_ROUTER: &str = "ou_base_api::BaseApiRouter (every model's CRUD under /api) on PostgreSQL, telling callers apart with the shared PgAuthResolver";

/// The permission snapshot route's name in the report (#13705).
const PERMISSION_SNAPSHOT_ROUTER: &str = "ou_base_api::permission_snapshot_router (GET /api/permission-snapshot: signed-in user's global and project permission snapshots with hashes, #13705) on PgAuthResolver";

/// The license answer's name in the report.
const LICENSE_ROUTER: &str = "ou_app::licensing::router (GET /api/global-config/license: the license, whole to a master admin, as Node's GlobalConfigAPI answers it) on the Enterprise module's license, or the Community Edition's none, telling callers apart with the shared PgAuthResolver";

/// The core domain routes' name in the report.
const CORE_ROUTER: &str = "ou_domain_core::build_router (projects, monitors, teams, users, global config, files, domains, probes, network inventory and /ip-whitelist) on PgCoreStore and AppCache, telling callers apart with the shared PgAuthResolver";

/// The incidents, alerts and on-call routes' name in the report.
const INCIDENTS_ROUTER: &str = "ou_domain_incidents::build_router (incidents, alerts, on-call, who is told; under /api) on PgIncidentsStore, PgOnCallStore, PgTwilioAccounts, LiveNotificationDispatcher, LiveAiDraftProvider, PgTranscriptProvider and ServerProducts, telling callers apart with the shared PgAuthResolver";

/// The platform's routes' name in the report.
const PLATFORM_ROUTER: &str = "ou_domain_platform::build_api_router (status pages, dashboards, forms, workspaces, security and data; under /api, the feeds left to the frontends) on PgPlatformStore and CacheRateLimitStore, telling callers apart with the shared PgAuthResolver";

/// The analytics API's name in the report.
pub(super) const ANALYTICS_ROUTER: &str = "ou_analytics_api::analytics_router (the ClickHouse models' API, telemetry, PromQL and LogQL with each project's queries a minute counted in Valkey, and OneUptime AI's checks of an exception; under /api) on ClickHouse, SnappedWindowCache, the project's AiService and ServerProducts, telling callers apart with the shared PgAuthResolver";

pub(super) fn base_api(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::BaseApi);
    let openapi = OpenApiHttpState::new(
        app_version(context.env),
        format!("{}/api", context.config.base_url()),
        OpenApiVersion::V3_0,
    );
    builder.mount(
        feature_set,
        "ou_codegen::openapi::OpenApiHttpState (/api/openapi/spec)",
        Arc::new(openapi).into_router(),
    );
    let resolver: Arc<dyn AuthResolver> = context.auth.clone();
    let prefix = "/api";
    let crud = BaseApiConfig {
        // The API's counts, and the pages and records of the tables that only grow, from the
        // read replica where they may be (#14692).
        executor: Arc::new(SqlxPgExecutor::with_waiters(
            context.datastores.postgres.clone(),
            context.datastores.read_replica.clone(),
            context.datastores.postgres_waiters.clone(),
        )),
        auth_resolver: Arc::clone(&resolver),
        service_config: context.database.config(),
        hooks: HashMap::new(),
        markdown_files_resolver: Some(Arc::new(ou_base_api::PgMarkdownFilesResolver::new(
            context.datastores.postgres.clone(),
        ))),
        mount_prefix: prefix.to_string(),
    };
    // Each add of an email address or a number, which sends its first code at once, counted
    // in Valkey with the codes tried and asked for.
    let method_adds = NotificationMethodAddLimit::new(
        Arc::new(VerificationCodeRateLimit::new(
            Arc::new(CacheRateLimitStore::new(context.datastores.app_cache())),
            VerificationCodeRateLimitConfig::from_env(context.env),
        )),
        ClientIpResolver::from_env(context.env),
    );
    builder.mount(
        feature_set,
        BASE_API_ROUTER,
        BaseApiRouter::build_with_create_gate(crud, Arc::new(method_adds)),
    );
    builder.wired(
        BASE_API_ROUTER,
        vec![("limits_notification_method_adds", true)],
    );
    builder.mount(
        feature_set,
        PERMISSION_SNAPSHOT_ROUTER,
        Router::new().nest(prefix, permission_snapshot_router(Arc::clone(&resolver))),
    );
    builder.mount(
        feature_set,
        LICENSE_ROUTER,
        crate::licensing::router(LicenseRoute {
            resolver: Arc::clone(&resolver),
            service: context.database.service(),
            is_enterprise: context.edition.is_enterprise(),
            licensing: crate::enterprise::licensing(
                context.edition.module(),
                &EnterpriseContext::of(context),
            ),
            settings: LicenseResponseSettings::from_env(context.env),
        }),
    );
    let ai_core = build_ai_core(context);
    let ai_service_for_core = Arc::clone(&ai_core.ai_service);
    // What the AI buttons of an exception's page, and Code's, read (#14436).
    let code_fix_readiness = code_fix_readiness(context, &ai_core);
    let exception_ai = ExceptionAi {
        llm: Arc::clone(&ai_core.ai_service) as Arc<dyn ou_ai::ProjectLlm>,
        readiness: Arc::clone(&code_fix_readiness),
    };
    let billing_provider_for_core = context
        .edition
        .module()
        .and_then(|module| module.billing_provider(&EnterpriseContext::of(context)));
    match crate::incidents::router(
        context,
        Arc::clone(&resolver),
        Arc::clone(&ai_core.ai_service),
    ) {
        Ok((incidents, wiring, ai_outcomes)) => {
            builder.mount(feature_set, INCIDENTS_ROUTER, incidents);
            builder.wired(INCIDENTS_ROUTER, wiring);
            builder.ai_outcomes = Some(ai_outcomes);
        }
        Err(error) => builder.mount_built::<ou_domain_incidents::state::DomainError>(
            feature_set,
            INCIDENTS_ROUTER,
            Err(error),
            "its token signing key, set once as the server starts",
        ),
    }
    let project_llm_for_platform: Arc<dyn ou_ai::ProjectLlm> = ai_core.ai_service.clone();
    let code_tasks = ai(
        context,
        builder,
        Arc::clone(&resolver),
        ai_core,
        code_fix_readiness,
    );
    builder.code_tasks = Some(Arc::clone(&code_tasks));
    let app_cache = context.datastores.app_cache();
    let (platform, platform_wiring) = crate::platform::router(
        context,
        Arc::clone(&resolver),
        Arc::clone(&app_cache),
        Some(project_llm_for_platform),
        Some(Arc::clone(&code_tasks)),
    );
    builder.mount(feature_set, PLATFORM_ROUTER, platform);
    builder.wired(PLATFORM_ROUTER, platform_wiring);
    let (core, core_wiring) = crate::core_domain::router_with_providers(
        context,
        Arc::clone(&resolver),
        app_cache,
        billing_provider_for_core,
        Some(ai_service_for_core),
        Some(code_tasks),
    );
    builder.mount(feature_set, CORE_ROUTER, core);
    builder.wired(CORE_ROUTER, core_wiring);
    cloud_cost_reports(context, builder, Arc::clone(&resolver));
    cloud_budgets(context, builder, Arc::clone(&resolver));
    cloud_cost_groups(context, builder, Arc::clone(&resolver));
    cloud_tags(context, builder, Arc::clone(&resolver));
    analytics(context, builder, resolver, exception_ai);
}

type EmailEventSecretsRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Loads `GlobalConfig` email delivery webhook secrets (matching Node's
/// `Notification/Config.ts::getEmailEventSecrets`, `#13848`). Propagates
/// PostgreSQL errors so a boot-time DB outage retries instead of permanently
/// caching empty secrets (`#14407`).
pub(super) async fn load_email_event_secrets(
    pool: &sqlx::PgPool,
    env: &EnvSource,
) -> Result<EmailEventSecrets, String> {
    let secret = keys::encryption_secret(env);
    let previous = env.previous_encryption_secret();
    let row: Option<EmailEventSecretsRow> = sqlx::query_as(
        r#"SELECT "sendgridEventWebhookVerificationKey",
                  "mailgunWebhookSigningKey",
                  "postmarkWebhookUsername",
                  "postmarkWebhookPassword",
                  "resendWebhookSigningSecret",
                  "amazonSesEventTopicArns"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(uuid::Uuid::nil())
    .fetch_optional(pool)
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "failed to load email webhook secrets from GlobalConfig");
        format!("failed to load email webhook secrets from GlobalConfig: {err}")
    })?;

    let Some((sg, mg, pm_user, pm_pass, resend, sns_arns)) = row else {
        return Ok(EmailEventSecrets::default());
    };
    let decrypt_opt = |raw: Option<String>| -> Option<String> {
        raw.and_then(|v| {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
                decrypt_with_rotation(trimmed, &secret, previous.as_deref())
                    .ok()
                    .map(|d| d.trim().to_string())
                    .filter(|d| !d.is_empty())
            } else {
                Some(trimmed.to_string())
            }
        })
    };
    let sns_allowed_topic_arns = sns_arns
        .unwrap_or_default()
        .split([',', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    Ok(EmailEventSecrets {
        sendgrid_verification_key: decrypt_opt(sg),
        mailgun_signing_key: decrypt_opt(mg),
        postmark_basic_username: pm_user
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        postmark_basic_password: decrypt_opt(pm_pass),
        resend_webhook_secret: decrypt_opt(resend),
        sns_allowed_topic_arns,
        sns_cert_pem_by_url: HashMap::new(),
    })
}

/// Parses optional server-level `CallAndSmsGatewayClient`, gateway callback token,
/// and alternative telephony webhook verification secrets from the registered
/// `GLOBAL_SMS_PROVIDER_*` and `GLOBAL_CALL_PROVIDER_*` settings (`#13848`).
pub(super) fn parse_global_telephony_clients_and_secrets(
    env: &EnvSource,
) -> (
    Option<Arc<CallAndSmsGatewayClient>>,
    Option<String>,
    AltProviderCallbackSecrets,
) {
    let mut gateway_client: Option<Arc<CallAndSmsGatewayClient>> = None;
    let mut gateway_callback_token: Option<String> = None;
    let mut alt = AltProviderCallbackSecrets::default();

    for (provider_key, cfg_key, secrets_key) in [
        (
            "GLOBAL_SMS_PROVIDER",
            "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
            "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
        ),
        (
            "GLOBAL_CALL_PROVIDER",
            "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
            "GLOBAL_CALL_PROVIDER_SECRETS_JSON",
        ),
    ] {
        let provider_kind = env
            .get_non_empty(provider_key)
            .map(|s| s.trim().to_ascii_lowercase());
        let cfg_obj = env
            .get_non_empty(cfg_key)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        let sec_obj = env
            .get_non_empty(secrets_key)
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());

        let str_from = |obj: Option<&Value>, keys: &[&str]| -> Option<String> {
            let map = obj?.as_object()?;
            keys.iter()
                .find_map(|k| map.get(*k).and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };

        if provider_kind.as_deref() == Some("gateway") && gateway_client.is_none() {
            let url = str_from(cfg_obj.as_ref(), &["url", "gatewayUrl", "endpointUrl"]);
            let secret = str_from(
                sec_obj.as_ref(),
                &["secret", "gatewaySecret", "authSecret", "apiKey"],
            );
            if let (Some(url), Some(secret)) = (url, secret) {
                gateway_callback_token = Some(secret.clone());
                gateway_client = Some(Arc::new(CallAndSmsGatewayClient::new(url, secret)));
            }
        }

        if let Some(tok) = str_from(
            sec_obj.as_ref(),
            &["webhookVerifyToken", "awsWebhookVerifyToken"],
        ) {
            alt.aws_webhook_verify_tokens.push(tok);
        }
        if let Some(pk) = str_from(sec_obj.as_ref(), &["publicKey", "telnyxPublicKey"])
            .or_else(|| str_from(cfg_obj.as_ref(), &["publicKey", "telnyxPublicKey"]))
        {
            alt.telnyx_public_keys.push(pk);
        }
        if let Some(s) = str_from(
            sec_obj.as_ref(),
            &["signatureSecret", "vonageSignatureSecret"],
        ) {
            alt.vonage_signature_secrets.push(s);
        }
        if let Some(s) = str_from(sec_obj.as_ref(), &["authToken", "plivoAuthToken"]) {
            alt.plivo_auth_tokens.push(s);
        }
        if let Some(s) = str_from(sec_obj.as_ref(), &["webhookSecret", "azureWebhookSecret"]) {
            alt.azure_webhook_secrets.push(s);
        }
        if let (Some(key), Some(secret)) = (
            str_from(cfg_obj.as_ref(), &["applicationKey", "sinchApplicationKey"])
                .or_else(|| str_from(sec_obj.as_ref(), &["applicationKey", "sinchApplicationKey"])),
            str_from(
                sec_obj.as_ref(),
                &["applicationSecret", "sinchApplicationSecret"],
            ),
        ) {
            alt.sinch_voice_apps.push(SinchVoiceAppSecret {
                application_key: key,
                application_secret: secret,
                project_id: None,
            });
        }
        if let Some(s) = str_from(sec_obj.as_ref(), &["sipGatewaySecret", "gatewaySecret"]) {
            alt.sip_gateway_secrets.push(s);
        }
    }

    (gateway_client, gateway_callback_token, alt)
}

/// Whether the pages load Google Tag Manager (Node's `GoogleTagManagerEnabled`): only
/// where billing is on, and `GOOGLE_TAG_MANAGER_ENABLED` does not turn it off.
pub(super) fn google_tag_manager(env: &EnvSource) -> bool {
    crate::billing_enabled(env)
        && env.parse_switch("GOOGLE_TAG_MANAGER_ENABLED", true, false, &mut Vec::new())
}

/// What the log says of a frontend whose page the image lacks.
const PAGE_NOT_IN_IMAGE: &str =
    "the frontend's rendered page is not in the image: its addresses answer 404";

pub(super) fn frontend(context: &Context<'_>, builder: &mut Builder) {
    let env = context.env;
    let billing_enabled = crate::billing_enabled(env);
    let settings = FrontendSettings {
        app_root: context.files.app(),
        host: context.config.host.clone(),
        billing_enabled,
        tag_manager: google_tag_manager(env),
    };
    let postgres = context.datastores.postgres.clone();
    let auth = identity::auth_config(context.config, env, context.signing_key);
    let sessions = Arc::new(PgIdentityStore::new(postgres.clone(), &auth));
    let resolver = PgFrontendResolver::new(
        postgres.clone(),
        Arc::clone(context.auth),
        PgFrontendSettings {
            billing_enabled,
            host: context.config.host.clone(),
        },
    );
    let session_lengths = crate::enterprise::session_lengths(
        context.edition.module(),
        &EnterpriseContext::of(context),
    );
    let mut host = FrontendHost::new(
        settings,
        FrontendEnvironment::new(env, context.env_names, postgres.clone())
            .with_edition(env, context.edition)
            .with_enterprise_features(context.database.enterprise_features()),
        FirstAccount::new(postgres, billing_enabled),
        AdminPageAccess::new(sessions, context.signing_key.clone())
            .with_session_lengths(session_lengths),
        PublicPages {
            resolver: Arc::new(resolver),
            client_ip: ClientIpResolver::from_env(env),
        },
    )
    .with_http_protocol(context.config.http_protocol.clone())
    .with_calendar_limits(OnCallCalendarFeedRateLimit::new(
        Arc::new(CacheRateLimitStore::new(context.datastores.app_cache())),
        OnCallCalendarFeedRateLimitConfig::from_env(env),
    ));
    if let Some(module) = context.edition.module() {
        host = host.with_branding(Arc::new(crate::enterprise::EnterpriseBranding(Arc::clone(
            module,
        ))));
    }
    for frontend in host.missing_pages().iter().map(|missing| missing.folder()) {
        tracing::error!(frontend, "{}", PAGE_NOT_IN_IMAGE);
    }
    builder.frontend = Some(Arc::new(host));
    builder.report.mounted.push(Mounted {
        feature_set: Some(FeatureSet::Frontend),
        router: "ou_app::frontend::FrontendHost on PgFrontendResolver (/accounts, /dashboard, /admin, /status-page, /public-dashboard with RSS, maintenance.ics, llms.txt feeds, Tailwind runtime check, env.js, static files, root PWA files, Dashboard at the root, and custom-domain public dashboards, forms and status pages)",
    });
}

/// Where the image keeps the docs' sidebar, written from Node's `Nav.ts`
/// when the image is built.
pub const DOCS_NAV_FILE: &str = "FeatureSet/Docs/nav.json";

/// The docs' nav under `app` (`packages/App`), when the image has it ([`DOCS_NAV_FILE`]).
pub fn read_docs_nav(app: &std::path::Path) -> Option<Vec<DocsNavGroup>> {
    let raw = std::fs::read_to_string(app.join(DOCS_NAV_FILE)).ok()?;
    serde_json::from_str::<Vec<DocsNavGroup>>(&raw).ok()
}

pub(super) fn docs(context: &Context<'_>, builder: &mut Builder) {
    let docs = context.files.app().join("FeatureSet").join("Docs");
    let Some(nav) = read_docs_nav(&context.files.app()) else {
        builder.lacks(
            Some(FeatureSet::Docs),
            "ou_frontend_host::docs::DocsEngine (/docs)",
            "the docs' sidebar (FeatureSet/Docs/nav.json, written from Nav.ts when the image is built)",
        );
        return;
    };
    let mut engine = DocsEngine::new(
        context.config.base_url(),
        nav,
        DocsContentStore {
            content_root: Some(docs.join("Content")),
            static_root: Some(docs.join("Static")),
            memory_pages: Default::default(),
        },
        Default::default(),
        Default::default(),
        load_docs_locales(&docs.join("Locales")),
    )
    .with_tailwind_directory(&docs.join("build").join("tailwind"))
    // "Was this page helpful?" kept for this server's admins while a master admin keeps them
    // (`DocsFeedbackStore.useKeeper(ProductFeedbackService)`).
    .with_feedback_store(PgDocsFeedbackStore::new(
        context.datastores.postgres.clone(),
        app_version(context.env),
    ));
    engine.google_tag_manager = google_tag_manager(context.env);
    // Each page's links follow the server's Help and Support settings
    // (`DocsSiteLinksStore.useReader(DocsSiteLinks.getLinks)`).
    let engine = engine.with_site_links(docs_site_links(context));
    builder.mount(
        Some(FeatureSet::Docs),
        "ou_frontend_host::docs::DocsEngine (/docs)",
        Arc::new(engine).into_router(),
    );
}

pub(super) fn install(context: &Context<'_>, builder: &mut Builder) {
    let host = InstallScriptHost::load_from_root(&context.files.root, app_version(context.env));
    builder.mount(
        Some(FeatureSet::Install),
        "ou_frontend_host::spa::InstallScriptHost (/install)",
        host.into_router(),
    );
}

/// What the docs' and the API reference's pages link to, as the server's Help and Support
/// settings say, a reader's session read as every page reads it.
fn docs_site_links(context: &Context<'_>) -> Arc<dyn DocsSiteLinksReader> {
    let sessions = PgFrontendResolver::new(
        context.datastores.postgres.clone(),
        Arc::clone(context.auth),
        PgFrontendSettings {
            billing_enabled: crate::billing_enabled(context.env),
            host: context.config.host.clone(),
        },
    );
    Arc::new(
        AppDocsSiteLinks::new(context.edition.module().cloned(), Arc::new(sessions))
            .with_enterprise_features(context.database.enterprise_features()),
    )
}

pub(super) fn api_reference(context: &Context<'_>, builder: &mut Builder) {
    let engine = ApiReferenceEngine::new(
        context.config.base_url(),
        crate::billing_enabled(context.env),
        Some(
            context
                .files
                .app()
                .join("FeatureSet")
                .join("APIReference")
                .join("Static"),
        ),
    )
    .with_site_links(docs_site_links(context));
    builder.mount(
        Some(FeatureSet::ApiReference),
        "ou_frontend_host::api_reference::ApiReferenceEngine (/reference)",
        Arc::new(engine).into_router(),
    );
}

/// The background jobs' name in the report.
const WORKER_RUNTIME: &str = "ou_workers::WorkerRuntime (Node's queue workers and cron jobs, on Node's queues and schedules in PostgreSQL, #14114), with its queue size (/worker/metrics/queue-size)";

/// The background jobs, started as the routes are mounted, and their queue
/// size, which is the root's (Node's `WorkerQueueService` reads the App's
/// count).
pub(super) fn workers(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Workers);
    let mut router = queue_size_route("/worker/metrics/queue-size", queue_backlog(context));

    let mut queue_dashboard_warnings = Vec::new();
    let enable_queue_dashboard = context.env.parse_bool(
        "ENABLE_QUEUE_DASHBOARD",
        false,
        false,
        &mut queue_dashboard_warnings,
    );
    if enable_queue_dashboard {
        let secret = context
            .env
            .get_non_empty("QUEUE_DASHBOARD_SECRET")
            .unwrap_or_default();
        if secret.is_empty() {
            tracing::warn!(
                "ENABLE_QUEUE_DASHBOARD is true but QUEUE_DASHBOARD_SECRET is empty. Queue dashboard will not be mounted."
            );
        } else {
            router = router.merge(ou_workers::queue_inspector::build_queue_inspector_router(
                context.datastores.postgres.clone(),
                secret,
            ));
        }
    }

    let Some(runtime) = context.workers else {
        builder.mount(
            feature_set,
            "ou_workers::build_metrics_router (/worker/metrics/queue-size) on the PostgreSQL job queue",
            router,
        );
        builder.lacks(
            feature_set,
            WORKER_RUNTIME,
            "a started WorkerRuntime (started automatically by Composition::mount)",
        );
        return;
    };
    builder.runtime_info(runtime.runtime_info());
    builder.mount(feature_set, WORKER_RUNTIME, router);
}

pub(super) fn telemetry(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Telemetry);
    builder.mount(
        feature_set,
        "ou_ingest::probe_ingest::router (/probe-ingest, /ingestor and the root: probes register, stay alive and take their monitors from Node's tables)",
        probes::router(
            context.env,
            context.datastores,
            context.database,
            context.signing_key.active_key(),
            context.otlp,
        ),
    );
    builder.mount(
        feature_set,
        MONITOR_INGEST_ROUTER,
        ingest::monitor_ingest_router(context),
    );
    builder.mount(
        feature_set,
        COMPATIBLE_ROUTER,
        ingest::compatible_router(context),
    );
    builder.mount(
        feature_set,
        SESSION_REPLAY_ROUTER,
        ingest::session_replay_router(context),
    );
    match ingest::otlp_router(context) {
        Ok(router) => builder.mount(feature_set, OTLP_ROUTER, router),
        Err(lacks) => builder.lacks(feature_set, OTLP_ROUTER, lacks),
    }
    builder.mount(
        feature_set,
        SECONDARY_ROUTER,
        ingest::secondary_router(context),
    );
    builder.mount(
        feature_set,
        SOURCE_MAPS_ROUTER,
        ingest::source_maps_router(context),
    );
}

/// The compatible ingest routes' name in the report.
const COMPATIBLE_ROUTER: &str = "ou_ingest::compatible::router (/telemetry and the root: Prometheus remote write, Loki, Splunk HEC, Datadog and Sentry) on Node's ingestion keys, PgBillingProjectAdmission and ClickHouse";

/// The session replay ingest routes' name in the report.
const SESSION_REPLAY_ROUTER: &str = "ou_ingest::session_replay::router (/session-replay and /telemetry/session-replay) on PostgreSQL policies, PgBillingProjectAdmission, AppCache, ou-blob, ClickHouse and the image's BrowserRecorder bundle";

/// The server monitor and incoming request ingest routes' name in the report.
const MONITOR_INGEST_ROUTER: &str = "ou_ingest::monitor_ingest::router (/server-monitor-ingest, /incoming-request-ingest and the root) on PostgreSQL Monitor rows and PgJobEnqueuer";

/// The OTLP HTTP/gRPC ingest routes' name in the report.
const OTLP_ROUTER: &str = "ou_telemetry::build_production_otlp_router (/otlp/v1/* and /telemetry/otlp/v1/*) on PgIngestionKeys, PgBillingProjectAdmission, PgValkeyBudgetGate, RpmRateLimiter, ValkeyQueueShedder, PgScrubRuleStore, PgPipelineConfigProvider and LocalDiskWal with ClickHouse backpressure";

/// The secondary telemetry ingest routes' name in the report.
const SECONDARY_ROUTER: &str = "ou_ingest::secondary::router (Fluentd, syslog, Firehose, Pub/Sub, Vercel, Pyroscope, change and security events, OpenLineage, dbt, Kubernetes cost, Fivetran, Airbyte, OpAMP, dSYMs, Android log sessions, MQTT; /telemetry/metrics/queue-size) on PgDsymStore, dedup store and PgSecondaryFeedStore";

/// The source maps upload routes' name in the report.
const SOURCE_MAPS_ROUTER: &str = "ou_ingest::source_maps::router (/source-maps/v1/upload and /telemetry/source-maps/v1/upload) on PgSourceMapsStore and ou-blob";

/// The workflow router's name in the report.
const WORKFLOW_ROUTER: &str = "ou_workflow::api::build_router (/workflow and /api/huntress/webhook) on PgWorkflowStore, PgWorkflowQueue, PgBaseModelStore, ApprovalStorage, LiveIntegrationBackend, PgOAuth2TokenRefresher and PgAuthResolver";

pub(super) fn workflow(context: &Context<'_>, builder: &mut Builder) {
    let feature_set = Some(FeatureSet::Workflow);
    let (router, wiring) = crate::workflow::router(context);
    builder.mount(feature_set, WORKFLOW_ROUTER, router);
    builder.wired(WORKFLOW_ROUTER, wiring);
}

/// Wraps [`AiRemediationApprovalPresses`] so Slack and Microsoft Teams remediation approval
/// responses carry the installation's live Enterprise product name (falling back to
/// `AppConfig::product_name`, `#16634`).
struct BrandedRemediationApprovalPresses {
    pool: PgPool,
    service: Arc<PgService>,
    messaging: Arc<dyn WorkspaceMessaging>,
    dashboard_url: Option<String>,
    enterprise: Option<Arc<dyn EnterpriseModule>>,
    fallback_product_name: String,
}

#[async_trait]
impl RemediationApprovalPresses for BrandedRemediationApprovalPresses {
    async fn press(&self, press: RemediationPress<'_>) -> RemediationPressOutcome {
        let product_name = match &self.enterprise {
            Some(module) => module
                .product_branding()
                .await
                .and_then(|branding| branding.product_name)
                .filter(|name| !name.trim().is_empty()),
            None => None,
        }
        .or_else(|| {
            let trimmed = self.fallback_product_name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });

        AiRemediationApprovalPresses::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            Arc::clone(&self.messaging),
            self.dashboard_url.clone(),
            product_name,
        )
        .press(press)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_crypto::encrypt;
    use ou_db_pg::workspace_messaging::{NotPortedWorkspaceMessaging, WorkspaceType};
    use ou_db_pg::{InteractionProps, PgServiceConfig};
    use ou_frontend_host::spa::ProductBranding;
    use ou_notifications::chat_members::ChatMember;
    use ou_notifications::remediation_approval::VIEW_APPROVE_REMEDIATION;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;
    use std::time::Duration;
    use uuid::Uuid;

    #[derive(Debug)]
    struct MockBrandedEnterprise {
        product_name: Option<String>,
    }

    #[async_trait]
    impl EnterpriseModule for MockBrandedEnterprise {
        fn name(&self) -> &str {
            "mock-enterprise"
        }

        fn version(&self) -> &str {
            "1.0.0"
        }

        async fn product_branding(&self) -> Option<ProductBranding> {
            self.product_name.as_ref().map(|name| ProductBranding {
                product_name: Some(name.clone()),
                favicon_url: None,
                logo_url: None,
                dark_logo_url: None,
            })
        }
    }

    #[tokio::test]
    async fn branded_remediation_approval_presses_uses_enterprise_and_config_product_name(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lazy_pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(lazy_pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let member = ChatMember {
            project_id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
            props: InteractionProps::root(),
        };
        let press = RemediationPress {
            member: &member,
            action_id: VIEW_APPROVE_REMEDIATION,
            value: "invalid-action-value",
            workspace_type: WorkspaceType::Slack,
        };

        // 1. Live Enterprise white-label branding takes precedence over fallback config.
        let enterprise_presses = BrandedRemediationApprovalPresses {
            pool: lazy_pool.clone(),
            service: Arc::clone(&service),
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            dashboard_url: Some("https://acme.example.com".to_owned()),
            enterprise: Some(Arc::new(MockBrandedEnterprise {
                product_name: Some("Acme Ops".to_owned()),
            })),
            fallback_product_name: "Fallback Name".to_owned(),
        };
        let outcome = enterprise_presses.press(press).await;
        assert!(
            matches!(&outcome, RemediationPressOutcome::Answer { text, .. } if text.contains("Acme Ops") && !text.contains("OneUptime")),
            "expected Enterprise product name in reply, got: {outcome:?}"
        );

        // 2. Without Enterprise branding, falls back to AppConfig::product_name.
        let config_presses = BrandedRemediationApprovalPresses {
            pool: lazy_pool,
            service,
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            dashboard_url: None,
            enterprise: None,
            fallback_product_name: "Custom Monitor".to_owned(),
        };
        let fallback_outcome = config_presses.press(press).await;
        assert!(
            matches!(&fallback_outcome, RemediationPressOutcome::Answer { text, .. } if text.contains("Custom Monitor")),
            "expected configured fallback product name in reply, got: {fallback_outcome:?}"
        );
        Ok(())
    }

    #[test]
    fn parse_global_telephony_clients_and_secrets_extracts_gateway_and_all_alt_providers() {
        let env = EnvSource::from_pairs([
            ("GLOBAL_SMS_PROVIDER", "gateway"),
            (
                "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
                &json!({
                    "url": "https://gw.example.com/send",
                    "telnyxPublicKey": "telnyx-pk",
                    "sinchApplicationKey": "sinch-app-key"
                })
                .to_string(),
            ),
            (
                "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
                &json!({
                    "secret": "gw-secret",
                    "awsWebhookVerifyToken": "aws-tok",
                    "vonageSignatureSecret": "vonage-sec",
                    "plivoAuthToken": "plivo-tok",
                    "azureWebhookSecret": "azure-sec",
                    "sinchApplicationSecret": "sinch-sec",
                    "sipGatewaySecret": "sip-sec"
                })
                .to_string(),
            ),
            ("GLOBAL_CALL_PROVIDER", "other"),
            (
                "GLOBAL_CALL_PROVIDER_SECRETS_JSON",
                &json!({ "publicKey": "telnyx-call-pk" }).to_string(),
            ),
        ]);
        let (gw, token, alt) = parse_global_telephony_clients_and_secrets(&env);
        assert!(gw.is_some());
        assert_eq!(token.as_deref(), Some("gw-secret"));
        assert_eq!(alt.aws_webhook_verify_tokens, vec!["aws-tok"]);
        assert_eq!(alt.telnyx_public_keys, vec!["telnyx-pk", "telnyx-call-pk"]);
        assert_eq!(alt.vonage_signature_secrets, vec!["vonage-sec"]);
        assert_eq!(alt.plivo_auth_tokens, vec!["plivo-tok"]);
        assert_eq!(alt.azure_webhook_secrets, vec!["azure-sec"]);
        assert_eq!(alt.sinch_voice_apps.len(), 1);
        assert_eq!(alt.sip_gateway_secrets, vec!["sip-sec"]);

        // google_tag_manager honors billing_enabled & override switch
        assert!(!google_tag_manager(&EnvSource::default()));
        assert!(google_tag_manager(&EnvSource::from_pairs([(
            "BILLING_ENABLED",
            "true",
        )])));
        assert!(!google_tag_manager(&EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("GOOGLE_TAG_MANAGER_ENABLED", "false"),
        ])));
    }

    #[tokio::test]
    async fn load_email_event_secrets_reads_plaintext_encrypted_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dead_pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        assert!(load_email_event_secrets(&dead_pool, &EnvSource::default())
            .await
            .is_err());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let secret = "email-webhook-test-secret";
        let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", secret)]);
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "sendgridEventWebhookVerificationKey" = $1,
                   "mailgunWebhookSigningKey" = $2,
                   "postmarkWebhookUsername" = '  pm-user  ',
                   "postmarkWebhookPassword" = '   ',
                   "resendWebhookSigningSecret" = 'plain-resend',
                   "amazonSesEventTopicArns" = E'arn:aws:sns:us-east-1:1:a, \n arn:aws:sns:us-east-1:1:b'
               WHERE "_id" = $3"#,
        )
        .bind(encrypt("sg-key", secret))
        .bind(encrypt("mg-key", secret))
        .bind(uuid::Uuid::nil())
        .execute(&pool)
        .await?;

        let loaded = load_email_event_secrets(&pool, &env).await?;
        assert_eq!(loaded.sendgrid_verification_key.as_deref(), Some("sg-key"));
        assert_eq!(loaded.mailgun_signing_key.as_deref(), Some("mg-key"));
        assert_eq!(loaded.postmark_basic_username.as_deref(), Some("pm-user"));
        assert_eq!(loaded.postmark_basic_password, None);
        assert_eq!(
            loaded.resend_webhook_secret.as_deref(),
            Some("plain-resend")
        );
        assert_eq!(
            loaded.sns_allowed_topic_arns,
            vec!["arn:aws:sns:us-east-1:1:a", "arn:aws:sns:us-east-1:1:b"]
        );
        Ok(())
    }
}
