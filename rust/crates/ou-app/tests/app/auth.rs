//! The resolver every router that tells callers apart shares.

use std::sync::Arc;

use ou_app::auth::{auth_settings, resolver};
use ou_app::edition::{decide, EnterpriseModule};
use ou_base_api::AuthResolver;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;

use crate::support::{logged, signing_key, unreachable_pool, Deaf, TestResult};

#[derive(Debug)]
struct Module;

impl EnterpriseModule for Module {
    fn name(&self) -> &str {
        "test-enterprise"
    }

    fn version(&self) -> &str {
        "0.0.0"
    }
}

#[test]
fn the_checks_read_the_settings_node_reads() -> TestResult {
    logged();
    let plan = "SUBSCRIPTION_PLAN_GROWTH";
    let env = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", concat!(" an-operator-", "secret ")),
        ("ENCRYPTION_SECRET_PREVIOUS", concat!("an-older-", "secret")),
        ("BILLING_ENABLED", "true"),
        ("DISABLE_MCP_OAUTH", "maybe"),
        (plan, "Growth,price_monthly,price_yearly,10,100,2,14"),
    ]);
    let names = vec![plan.to_string(), "UNSET_NAME".to_string()];
    let community = decide(&EnvSource::new(), None)?;
    let settings = auth_settings(&env, &names, &community);
    assert_eq!(
        settings.encryption_secret.as_deref(),
        Some(concat!(" an-operator-", "secret "))
    );
    assert_eq!(
        settings.previous_encryption_secret.as_deref(),
        Some(concat!("an-older-", "secret"))
    );
    assert!(settings.billing_enabled);
    assert!(settings.mcp_oauth_enabled);
    assert!(!settings.enterprise_edition);
    assert_eq!(settings.subscription_plans.len(), 1);

    let enterprise = decide(&EnvSource::new(), Some(Arc::new(Module)))?;
    let settings = auth_settings(&EnvSource::new(), &[], &enterprise);
    assert!(settings.enterprise_edition);
    assert!(settings.encryption_secret.is_none());
    assert!(!settings.billing_enabled);
    Ok(())
}

#[tokio::test]
async fn the_resolver_listens_where_there_is_a_valkey() -> TestResult {
    logged();
    let enterprise = decide(&EnvSource::new(), Some(Arc::new(Module)))?;
    let settings = auth_settings(&EnvSource::new(), &[], &enterprise);

    // Without Valkey it answers alone.
    let alone = resolver(
        settings.clone(),
        unreachable_pool()?,
        None::<Arc<ValkeyCacheBackend>>,
        &signing_key(),
        None,
    )
    .await?;
    assert_eq!(alone.signing_key(), signing_key().active_key());
    assert!(alone.is_enterprise_edition().await);

    // A Valkey it cannot listen on stops it: it would miss what other
    // servers take away.
    let deaf = resolver(
        settings,
        unreachable_pool()?,
        Some(Arc::new(Deaf)),
        &signing_key(),
        None,
    )
    .await;
    let Err(refused) = deaf else {
        return Err("a resolver that cannot listen was built".into());
    };
    assert!(refused.starts_with("the access changes other servers announce cannot be heard"));
    Ok(())
}
