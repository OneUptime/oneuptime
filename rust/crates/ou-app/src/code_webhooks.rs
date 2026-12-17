//! What Code does with a code host's webhook (`ou_ai::code_webhooks`), as the core domain's
//! webhook routes hand it one (`ou_domain_core::CodeWebhookHandler`): they verify it and read
//! it once, and this answers people in their threads as the OneUptime GitHub App, starts the
//! runs they ask for, and follows OneUptime AI's pull requests.

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_webhooks::code_host::{CodeHostDelivery, CodeHostProvider};
use ou_ai::code_webhooks::{CodeWebhooks, ProductNameSource, WebhookOutcome};
use ou_cache::CacheBackend;
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::server_products::ServerProducts;
use ou_domain_core::{
    CodeHostWebhookProvider, CodeWebhookHandler, DomainError, GitHubWebhookHandlingResult,
    VerifiedCodeHostDelivery,
};
use ou_frontend_host::spa::ProductBrandingProvider;
use serde_json::Value;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise::EnterpriseBranding;

/// Code's webhook handling, over the app's PostgreSQL and cache.
#[derive(Debug)]
pub struct LiveCodeWebhooks(CodeWebhooks);

/// The handler the webhook routes hand events to: as the GitHub App `GITHUB_APP_*` configures
/// (with none, GitHub's events do nothing), and on GitLab, Forgejo and Gitea through each
/// repository's connection, behind the egress guard; while the products `SERVER_PRODUCTS` and
/// an admin keep on include Code; and under the name the installation goes by.
pub fn live(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    cache: Arc<dyn CacheBackend>,
) -> Arc<dyn CodeWebhookHandler> {
    let mut warnings = Vec::new();
    let products = ServerProducts::from_env(database.service(), env, &mut warnings);
    let block_private = crate::features::code_hosts_block_private_addresses(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let mut webhooks = CodeWebhooks::new(
        datastores.postgres.clone(),
        database.service(),
        cache,
        format!("{}/dashboard", app.base_url()),
    )
    .with_server_products(products)
    .with_code_hosts(CodeHosts::guarded(database.service(), block_private));
    if let Some(github_app) = ou_ai::GitHubApp::from_settings(
        env.get_non_empty("GITHUB_APP_ID").as_deref(),
        env.get_non_empty("GITHUB_APP_PRIVATE_KEY").as_deref(),
    ) {
        webhooks =
            webhooks.with_github_app(Arc::new(github_app), env.get_non_empty("GITHUB_APP_NAME"));
    }
    if let Some(module) = edition.module() {
        webhooks = webhooks.with_product_name(Arc::new(EnterpriseBranding(Arc::clone(module))));
    }
    Arc::new(LiveCodeWebhooks(webhooks))
}

/// The answers carry the name the Enterprise module's branding gives the product.
#[async_trait]
impl ProductNameSource for EnterpriseBranding {
    async fn product_name(&self) -> Option<String> {
        self.current_branding().await?.product_name
    }
}

/// What the route answers for what Code made of a delivery.
fn answered(outcome: WebhookOutcome) -> GitHubWebhookHandlingResult {
    GitHubWebhookHandlingResult {
        handled: outcome.handled,
        outcome: outcome.outcome,
        ai_run_id: outcome.ai_run_id.map(|id| id.to_string()),
    }
}

#[async_trait]
impl CodeWebhookHandler for LiveCodeWebhooks {
    async fn github_app_slug(&self) -> Option<String> {
        self.0.app_slug().await
    }

    async fn handle_github_event(
        &self,
        event: &str,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<GitHubWebhookHandlingResult, DomainError> {
        self.0
            .handle_github_event(event, delivery_id, payload)
            .await
            .map(answered)
            .map_err(|error| DomainError::Internal(error.to_string()))
    }

    async fn handle_code_host_event(
        &self,
        delivery: VerifiedCodeHostDelivery<'_>,
    ) -> Result<GitHubWebhookHandlingResult, DomainError> {
        self.0
            .handle_code_host_event(CodeHostDelivery {
                provider: match delivery.provider {
                    CodeHostWebhookProvider::GitLab => CodeHostProvider::GitLab,
                    CodeHostWebhookProvider::Forgejo => CodeHostProvider::Forgejo,
                    CodeHostWebhookProvider::Gitea => CodeHostProvider::Gitea,
                },
                repository_id: delivery.code_repository_id,
                event: delivery.event,
                delivery_id: delivery.delivery_id,
                payload: delivery.payload,
            })
            .await
            .map(answered)
            .map_err(|error| DomainError::Internal(error.to_string()))
    }
}
