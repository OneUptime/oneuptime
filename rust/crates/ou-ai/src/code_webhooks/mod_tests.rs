use std::sync::Arc;

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::{CodeWebhooks, ProductNameSource, WebhookOutcome};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct CustomBrand(Option<String>);

#[async_trait]
impl ProductNameSource for CustomBrand {
    async fn product_name(&self) -> Option<String> {
        self.0.clone()
    }
}

#[tokio::test]
async fn code_webhooks_builders_debug_product_name_and_urls_are_covered() -> TestResult {
    let ok = WebhookOutcome::handled("queued");
    assert!(ok.handled);
    let no = WebhookOutcome::not_handled("ignored");
    assert!(!no.handled);

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(16));

    let hooks = CodeWebhooks::new(
        pool.clone(),
        db.clone(),
        cache.clone(),
        "https://app.example/dashboard/",
    )
    .with_server_products(ServerProducts::new(db.clone(), "", false))
    .with_product_name(Arc::new(CustomBrand(Some("AcmeOps".to_string()))));
    let dbg = format!("{hooks:?}");
    assert!(dbg.contains("CodeWebhooks"));
    assert_eq!(hooks.product_name().await, "AcmeOps");

    let blank = CodeWebhooks::new(
        pool.clone(),
        db.clone(),
        cache.clone(),
        "https://app.example/dashboard",
    )
    .with_product_name(Arc::new(CustomBrand(Some("   ".to_string()))));
    assert_eq!(blank.product_name().await, "OneUptime");

    let plain = CodeWebhooks::new(pool, db, cache, "https://app.example/dashboard");
    assert_eq!(plain.product_name().await, "OneUptime");

    let pid = Uuid::new_v4();
    let rid = Uuid::new_v4();
    assert_eq!(
        plain.project_code_url(pid),
        format!("https://app.example/dashboard/{pid}/code")
    );
    assert_eq!(
        plain.github_commands_switch_url(pid, rid),
        format!(
            "https://app.example/dashboard/{pid}/code/repositories/{rid}/settings#github-commands"
        )
    );
    Ok(())
}
