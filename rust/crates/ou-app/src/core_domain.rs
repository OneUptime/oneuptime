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
use ou_ai::{AiLogRequest, AiService, LLMMessage, MessageRole, ProjectLlm};
use ou_auth::HttpProtocol;
use ou_base_api::AuthResolver;
use ou_billing::BillingProvider;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock};
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::DbError;
use ou_domain_core::state::{AiQueryConverter, CoreDomainConfig, CoreDomainState};
use ou_domain_core::{build_router_without_webauthn, DomainError, PgCoreStore};
use serde_json::{json, Value};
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
    let free_plan_active_monitor_limit = env
        .get_non_empty("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN")
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(10);
    CoreDomainConfig {
        encryption_secret: keys::encryption_secret(env),
        previous_encryption_secret: env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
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
    let previous = env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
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
    core.account_mailer = crate::mail::account_mailer(app, env, database, Some(cache_backend));
    core.billing_provider = billing_provider;
    if let Some(ai) = ai_service {
        core.ai_converter = Arc::new(LiveAiQueryConverter::new(ai));
    }
    Arc::new(core)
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
