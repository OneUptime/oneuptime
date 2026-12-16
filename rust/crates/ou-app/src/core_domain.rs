//! The core domain routes (`ou_domain_core`): projects, teams, users, global
//! configuration, files, custom domains, monitors, probes, network inventory,
//! and `/ip-whitelist`, backed by `PgCoreStore` on PostgreSQL, `AppCache`
//! (Valkey in HA mode, [`ou_cache::LocalCacheBackend`] in single-node mode) for
//! `CacheReauthenticationStore`, `CacheChallengeStore`, `CacheRateLimitStore`,
//! `DistributedLock`, and atomic GitHub connect states, and the real
//! `NotificationAccountMailer`.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::{AiLogRequest, AiService, LLMMessage, MessageRole, ProjectLlm};
use ou_auth::HttpProtocol;
use ou_base_api::AuthResolver;
use ou_billing::BillingProvider;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock};
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::DbError;
use ou_domain_core::state::{AiQueryConverter, CoreDomainConfig, CoreDomainState, SslOrderer};
use ou_domain_core::{build_router_without_webauthn, DomainError, PgCoreStore};
use ou_frontend_host::acme::{
    AcmeOrderError, AcmeOrderExecutor, AcmeOrderOptions, EnsureCertificateOutcome, PgAcmeStorage,
    DEFAULT_RENEWAL_LEAD_DAYS,
};
use ou_frontend_host::tls::{
    AcmeChallengeStore, AcmeConfig, Dns01Provider, Route53Dns01Provider, DEFAULT_ACME_DIRECTORY_URL,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise;
use crate::features::Context;
use crate::keys;

/// Builds [`CoreDomainConfig`] from `config` and `env` as Node's core APIs
/// read their environment.
pub fn config(app: &AppConfig, env: &EnvSource) -> CoreDomainConfig {
    let http_protocol = if app.http_protocol == "https" {
        HttpProtocol::Https
    } else {
        HttpProtocol::Http
    };
    let server_version = env
        .get_non_empty("APP_VERSION")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let update_check = ou_workers::update_check::UpdateCheckSettings::from_env(env);
    let free_plan_active_monitor_limit = env
        .get_non_empty("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN")
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(10);
    CoreDomainConfig {
        encryption_secret: keys::encryption_secret(env),
        previous_encryption_secret: env.previous_encryption_secret(),
        github_webhook_secret: env.get_non_empty("GITHUB_APP_WEBHOOK_SECRET"),
        ip_whitelist_csv: env.get_non_empty("IP_WHITELIST").unwrap_or_default(),
        status_page_cname_record: env
            .get_non_empty("STATUS_PAGE_CNAME_RECORD")
            .unwrap_or_default(),
        dashboard_cname_record: env
            .get_non_empty("DASHBOARD_CNAME_RECORD")
            .unwrap_or_default(),
        form_cname_record: env.get_non_empty("FORM_CNAME_RECORD").unwrap_or_default(),
        verification_code_expiry_minutes: 15,
        verification_max_attempts: 5,
        verification_resend_cooldown_seconds: 60,
        free_plan_active_monitor_limit,
        billing_enabled: crate::billing_enabled(env),
        server_version,
        host: app.host.clone(),
        http_protocol,
        update_check_disabled: update_check.is_disabled,
        update_channel: update_check.channel,
    }
}

/// Builds the shared [`CoreDomainState`] on PostgreSQL (`PgCoreStore`) and
/// `cache` (`CacheReauthenticationStore`, `CacheChallengeStore`,
/// `CacheRateLimitStore`, `DistributedLock`, and atomic GitHub connect states),
/// wired with the real `NotificationAccountMailer`.
pub fn state<C>(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
) -> Arc<CoreDomainState>
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    state_with_providers(
        app, env, datastores, database, edition, auth, cache, None, None,
    )
}

/// Builds [`CoreDomainState`] wired with optional live Enterprise [`BillingProvider`]
/// (`#13892`) and [`AiService`]-backed [`LiveAiQueryConverter`] (`#14036`).
#[allow(clippy::too_many_arguments)]
pub fn state_with_providers<C>(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    ai_service: Option<Arc<AiService>>,
) -> Arc<CoreDomainState>
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    let encryption_secret = keys::encryption_secret(env);
    let previous = env.previous_encryption_secret();
    let mut store = PgCoreStore::new(datastores.postgres.clone())
        .with_encryption_secret(&encryption_secret)
        .with_previous_encryption_secret(previous.as_deref())
        .with_access_changes(Arc::new(database.access_changes()))
        .with_atomic_cache(Arc::clone(&cache));
    if let Some(audit) = enterprise::audit_log_recorder(edition.module(), datastores) {
        store = store.with_audit_emitter(audit);
    }
    let mut core = CoreDomainState::with_refusing_providers(
        config(app, env),
        auth,
        Arc::new(store),
        Arc::clone(&cache),
        env,
    );
    let cache_backend: Arc<dyn CacheBackend> = cache;
    core.account_mailer =
        crate::mail::account_mailer(app, env, database, Some(Arc::clone(&cache_backend)));
    core.server_alert_tests =
        server_alert_tests(app, env, datastores, database, edition, cache_backend);
    core.ssl_orderer = Arc::new(PgAcmeSslOrderer::new(
        datastores.postgres.clone(),
        env.clone(),
    ));
    core.billing_provider = billing_provider;
    if let Some(ai) = ai_service {
        core.ai_converter = Arc::new(LiveAiQueryConverter::new(ai));
    }
    Arc::new(core)
}

/// The Outage Notifications card's tests, sent as the Workers' outage
/// notifications are: through the server's own push, SMS and email, and to
/// the alert destinations.
fn server_alert_tests(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    cache: Arc<dyn CacheBackend>,
) -> Arc<dyn ou_workers::executors::server_alert_test::ServerAlertTests> {
    let mail_service = Arc::new(crate::mail::mail_service(
        app,
        env,
        database,
        Some(Arc::clone(&cache)),
    ));
    let deps =
        ou_workers::ExecutorDeps::new(datastores.postgres.clone(), database.service(), cache)
            .with_env(env.clone())
            .with_billing_enabled(crate::billing_enabled(env))
            .with_enterprise_edition(edition.is_enterprise())
            .with_mail_service(mail_service);
    Arc::new(ou_workers::executors::server_alert_test::LiveServerAlertTests::new(deps))
}

/// Builds `ou-domain-core`'s Axum router for the composed app, leaving
/// `/api/user-webauthn/*` to `ou-auth`'s real passkey registration routes.
pub fn router<C>(context: &Context<'_>, auth: Arc<dyn AuthResolver>, cache: Arc<C>) -> Router
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    router_with_providers(context, auth, cache, None, None)
}

/// Builds `ou-domain-core`'s Axum router wired with optional live
/// [`BillingProvider`] (`#13892`) and [`AiService`] (`#14036`).
pub fn router_with_providers<C>(
    context: &Context<'_>,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
    billing_provider: Option<Arc<dyn BillingProvider>>,
    ai_service: Option<Arc<AiService>>,
) -> Router
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    build_router_without_webauthn(state_with_providers(
        context.config,
        context.env,
        context.datastores,
        context.database,
        context.edition,
        auth,
        cache,
        billing_provider,
        ai_service,
    ))
}

/// Live [`AiQueryConverter`] backed by [`ProjectLlm`] / [`AiService`] so
/// `POST /api/monitor/import/convert-query-with-ai` translates third-party
/// observability queries into PromQL through metered AI (`#14036`).
#[derive(Debug, Clone)]
pub struct LiveAiQueryConverter {
    llm: Arc<dyn ProjectLlm>,
}

impl LiveAiQueryConverter {
    /// Wraps an [`AiService`] (or any [`ProjectLlm`]) as a live query converter.
    pub fn new(llm: Arc<dyn ProjectLlm>) -> Self {
        Self { llm }
    }
}

#[async_trait]
impl AiQueryConverter for LiveAiQueryConverter {
    async fn convert_query(
        &self,
        project_id: &str,
        source_query: &str,
        source_format: &str,
    ) -> Result<Value, DomainError> {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let system = LLMMessage {
            role: MessageRole::System,
            content: "You convert monitoring and observability queries into PromQL for OneUptime. Respond with a strict JSON object containing keys \"promQL\" (string) and \"explanation\" (short string).".to_string(),
            tool_calls: None,
            tool_call_id: None,
        };
        let user = LLMMessage {
            role: MessageRole::User,
            content: format!(
                "Convert the following {source_format} query into PromQL:\n\n{source_query}"
            ),
            tool_calls: None,
            tool_call_id: None,
        };
        let mut req =
            AiLogRequest::new(project_uuid, "Monitor Query Conversion", vec![system, user]);
        req.max_tokens = Some(1024);
        req.temperature = Some(0.1);
        req.use_fast_model = true;

        let reply = self
            .llm
            .execute_with_logging(req)
            .await
            .map_err(|err| match err {
                DbError::BadData(msg) => DomainError::BadData(msg),
                DbError::NotAuthorized(msg) => DomainError::NotAuthorized(msg),
                DbError::PaymentRequired(msg) => DomainError::BadData(msg),
                other => DomainError::Internal(other.to_string()),
            })?;

        let trimmed = reply.content.trim();
        let stripped = trimmed
            .strip_prefix("```json")
            .or_else(|| trimmed.strip_prefix("```"))
            .map(str::trim)
            .and_then(|s| s.strip_suffix("```"))
            .map(str::trim)
            .unwrap_or(trimmed);

        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(stripped) {
            let promql = obj
                .get("promQL")
                .or_else(|| obj.get("promql"))
                .or_else(|| obj.get("query"))
                .and_then(Value::as_str)
                .unwrap_or(stripped);
            let explanation = obj.get("explanation").and_then(Value::as_str).unwrap_or("");
            return Ok(json!({
                "promQL": promql,
                "convertedQuery": promql,
                "explanation": explanation,
                "sourceFormat": source_format,
            }));
        }

        Ok(json!({
            "promQL": stripped,
            "convertedQuery": stripped,
            "explanation": "",
            "sourceFormat": source_format,
        }))
    }
}

/// Builds [`AcmeConfig`] from the installation's environment (`ACME_DIRECTORY_URL`,
/// `LETS_ENCRYPT_NOTIFICATION_EMAIL` / `ACME_EMAIL`, `ACME_EAB_KID`, `ACME_EAB_HMAC_KEY`).
pub(crate) fn acme_config_from_env(env: &EnvSource) -> AcmeConfig {
    AcmeConfig {
        directory_url: env
            .get_non_empty("ACME_DIRECTORY_URL")
            .unwrap_or_else(|| DEFAULT_ACME_DIRECTORY_URL.to_string()),
        contact_email: env
            .get_non_empty("LETS_ENCRYPT_NOTIFICATION_EMAIL")
            .or_else(|| env.get_non_empty("ACME_EMAIL")),
        eab_kid: env.get_non_empty("ACME_EAB_KID"),
        eab_hmac_key: env.get_non_empty("ACME_EAB_HMAC_KEY"),
    }
}

/// Builds an [`AcmeOrderExecutor`] configured from `env`.
///
/// When `allow_dns01` is `true` (used only for the primary `HOST` certificate),
/// honors `ACME_DNS_PROVIDER`; custom-domain orders always pass `false` and
/// verify via HTTP-01 stored in PostgreSQL `"AcmeChallenge"`.
pub(crate) fn build_acme_executor(
    env: &EnvSource,
    allow_dns01: bool,
) -> Result<AcmeOrderExecutor, String> {
    let config = acme_config_from_env(env);
    let dns_provider: Option<Arc<dyn Dns01Provider>> = if allow_dns01 {
        match env
            .get_non_empty("ACME_DNS_PROVIDER")
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("route53") => {
                let zone_id = env
                    .get_non_empty("ACME_DNS_ROUTE53_HOSTED_ZONE_ID")
                    .ok_or_else(|| {
                        "ACME_DNS_PROVIDER=route53 requires ACME_DNS_ROUTE53_HOSTED_ZONE_ID"
                            .to_string()
                    })?;
                let access_key_id = env
                    .get_non_empty("ACME_DNS_ROUTE53_ACCESS_KEY_ID")
                    .ok_or_else(|| {
                        "ACME_DNS_PROVIDER=route53 requires ACME_DNS_ROUTE53_ACCESS_KEY_ID"
                            .to_string()
                    })?;
                let secret_access_key = env
                    .get_non_empty("ACME_DNS_ROUTE53_SECRET_ACCESS_KEY")
                    .ok_or_else(|| {
                        "ACME_DNS_PROVIDER=route53 requires ACME_DNS_ROUTE53_SECRET_ACCESS_KEY"
                            .to_string()
                    })?;
                let provider =
                    Route53Dns01Provider::new(zone_id, access_key_id, secret_access_key, None)
                        .map_err(|err| err.to_string())?;
                Some(Arc::new(provider))
            }
            Some("cloudflare") => {
                let _token = env
                    .get_non_empty("ACME_DNS_CLOUDFLARE_API_TOKEN")
                    .ok_or_else(|| {
                        "ACME_DNS_PROVIDER=cloudflare requires ACME_DNS_CLOUDFLARE_API_TOKEN"
                            .to_string()
                    })?;
                return Err(
                    "ACME_DNS_PROVIDER=cloudflare requires automatic zone lookup before TXT creation"
                        .to_string(),
                );
            }
            Some(other) => {
                return Err(format!("Unsupported ACME_DNS_PROVIDER '{other}'"));
            }
            None => None,
        }
    } else {
        None
    };

    let executor = AcmeOrderExecutor::new(config, AcmeChallengeStore::new(), dns_provider)
        .map_err(|err| err.to_string())?
        .with_account_key_pem(env.get_non_empty("LETS_ENCRYPT_ACCOUNT_KEY"));
    Ok(executor)
}

/// Live [`SslOrderer`] backed by [`AcmeOrderExecutor`] and [`PgAcmeStorage`]
/// so custom-domain `check-dns` / `order-ssl` / `reissue` routes perform real
/// RFC 8555 HTTP-01 issuance and persist certificates to PostgreSQL (`#14444`).
#[derive(Debug, Clone)]
pub struct PgAcmeSslOrderer {
    pool: PgPool,
    env: EnvSource,
}

impl PgAcmeSslOrderer {
    /// Creates a PostgreSQL-backed ACME orderer reading ACME settings from `env`.
    pub fn new(pool: PgPool, env: EnvSource) -> Self {
        Self { pool, env }
    }

    async fn run_order(
        &self,
        domain_id: &str,
        full_domain: &str,
        on_demand: bool,
        force_reissue: bool,
    ) -> Result<Value, DomainError> {
        let executor = build_acme_executor(&self.env, false).map_err(DomainError::BadData)?;
        let storage = PgAcmeStorage::new(self.pool.clone());
        let outcome = executor
            .ensure_certificate_for_domain(
                full_domain,
                &storage,
                ChronoDuration::days(DEFAULT_RENEWAL_LEAD_DAYS),
                force_reissue,
                Utc::now(),
                &AcmeOrderOptions::default(),
            )
            .await
            .map_err(|err| match err {
                AcmeOrderError::CaProblem { .. } => DomainError::BadData(err.real_reason()),
                AcmeOrderError::Tls(_) => DomainError::Internal(err.real_reason()),
            })?;
        let cert = outcome.certificate();
        let status = match outcome {
            EnsureCertificateOutcome::StillValid(_) => "valid",
            EnsureCertificateOutcome::Issued(_) => "ordered",
            EnsureCertificateOutcome::Renewed(_) => "reissued",
        };
        Ok(json!({
            "domainId": domain_id,
            "domain": cert.domain,
            "status": status,
            "onDemand": on_demand,
            "issuedAt": cert.issued_at.to_rfc3339(),
            "expiresAt": cert.expires_at.to_rfc3339(),
        }))
    }
}

#[async_trait]
impl SslOrderer for PgAcmeSslOrderer {
    async fn order_certificate(
        &self,
        domain_id: &str,
        full_domain: &str,
        on_demand: bool,
    ) -> Result<Value, DomainError> {
        self.run_order(domain_id, full_domain, on_demand, false)
            .await
    }

    async fn reissue_certificate(
        &self,
        domain_id: &str,
        full_domain: &str,
    ) -> Result<Value, DomainError> {
        self.run_order(domain_id, full_domain, true, true).await
    }
}
