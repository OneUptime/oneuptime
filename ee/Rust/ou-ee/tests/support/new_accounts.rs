//! Who hears of a new account: the people who run the server, in their Slack channel for new
//! users, and the product's analytics, which count it as a sign-up.

use crate::fake_marketplace::FakeMarketplace;
use ou_db_pg::{
    AccessChangeRelay, PermissionRefreshRelay, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_core::hooks::{register_model_hooks_with_billing, ProjectBillingConfig};
use ou_domain_core::saas_analytics::{
    ProductAnalyticsClient, ProductAnalyticsConfig, SaasAnalytics,
};
use ou_notifications::operator_slack::OperatorSlackWebhooks;
use ou_notifications::slack::SlackClient;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// Who hears of a new account.
#[derive(Default)]
pub struct AccountHearers {
    slack: FakeMarketplace,
    analytics: FakeMarketplace,
}

impl AccountHearers {
    /// A server's records on `pool`, kept with `encryption_secret`, whose hooks tell these of
    /// each new account.
    pub async fn records(
        &self,
        pool: &PgPool,
        encryption_secret: &str,
    ) -> Result<Arc<PgService>, Box<dyn std::error::Error>> {
        let product_analytics = ProductAnalyticsClient::new(ProductAnalyticsConfig {
            api_key: Some("phc_key".to_string()),
            host: Some(self.analytics.serve().await?),
        });
        let told = ProjectBillingConfig {
            pool: Some(pool.clone()),
            saas_analytics: Arc::new(SaasAnalytics {
                product_analytics,
                ..SaasAnalytics::default()
            }),
            operator_slack: OperatorSlackWebhooks {
                on_created_user: Some(self.slack.serve().await?),
                slack_client: Some(SlackClient::new("https://slack.test/api", false)),
                ..OperatorSlackWebhooks::default()
            },
            ..ProjectBillingConfig::default()
        };
        let mut hooks = PgHookRegistry::new();
        register_model_hooks_with_billing(
            &mut hooks,
            PermissionRefreshRelay::new(),
            AccessChangeRelay::new(),
            told,
        )?;
        let config = PgServiceConfig {
            hooks,
            encryption_secret: encryption_secret.to_string(),
            ..PgServiceConfig::default()
        };
        let executor = SqlxPgExecutor::new(pool.clone(), None);
        Ok(Arc::new(PgService::new(Arc::new(executor), config)))
    }

    /// What the channel read, once it read of `count` accounts, in order.
    pub async fn read(&self, count: usize) -> Vec<String> {
        self.slack.slack_texts(count).await
    }

    /// The addresses of who signed up, once `count` people did, in order.
    pub async fn signed_up(&self, count: usize) -> Vec<String> {
        let mut signed_up = Vec::new();
        for _ in 0..600 {
            let events = self.analytics.seen().into_iter().map(|seen| seen.json());
            signed_up = events
                .filter(|event| event["event"] == json!("server/user_created"))
                .map(|event| {
                    event["distinct_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string()
                })
                .collect();
            if signed_up.len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        signed_up.sort();
        signed_up
    }
}
