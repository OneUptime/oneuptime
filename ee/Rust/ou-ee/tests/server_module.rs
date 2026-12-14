//! The module `oneuptime-ee` hands the server (`server::OneUptimeEnterprise`):
//! Node's `ee/Server/Index.ts` as the Rust server takes it.

use std::sync::Arc;
use std::time::Duration;

use ou_app::database::AppDatabase;
use ou_app::datastores::Datastores;
use ou_app::enterprise::{EnterpriseContext, EnterpriseError, EnterpriseModule, EnterpriseMount};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_ee::server::{
    init_outcome, is_billing_enabled, OneUptimeEnterprise, ENTERPRISE_ROUTERS,
    ENTERPRISE_SERVER_MODULE_NAME, SERVER_MODULE_SENTINEL,
};
use ou_ee::{FaultIsolatedReport, ENTERPRISE_AREAS};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a context is built from: nothing it names answers, and PostgreSQL
/// refuses every query at once.
struct Parts {
    config: AppConfig,
    env: EnvSource,
    datastores: Datastores,
    database: AppDatabase,
    key: TokenSigningKey,
}

impl Parts {
    async fn new(pairs: &[(&str, &str)]) -> Result<Self, Box<dyn std::error::Error>> {
        let mut all_pairs: Vec<(&str, &str)> = pairs.to_vec();
        if !all_pairs.iter().any(|(k, _)| *k == "BLOB_STORE_BACKEND") {
            all_pairs.push(("BLOB_STORE_BACKEND", "memory"));
        }
        let env = EnvSource::from_pairs(all_pairs);
        let config = AppConfig::from_env(&env, Some(AppRole::All), None)?;
        let mut datastores = Datastores::connect(&env, Duration::ZERO).await?;
        let closed = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
        closed.close().await;
        datastores.postgres = closed;
        let database = AppDatabase::new(&env, &datastores)?;
        let key = TokenSigningKey::from_encryption_secret(Some(concat!("ee-server-", "test-key")));
        Ok(Self {
            config,
            env,
            datastores,
            database,
            key,
        })
    }

    fn context(&self) -> EnterpriseContext<'_> {
        EnterpriseContext {
            config: &self.config,
            env: &self.env,
            datastores: &self.datastores,
            signing_key: &self.key,
            database: &self.database,
            auth: None,
        }
    }
}

#[tokio::test]
async fn it_is_nodes_enterprise_module_and_readies_every_area() -> TestResult {
    let module = OneUptimeEnterprise::default();
    assert_eq!(module.name(), ENTERPRISE_SERVER_MODULE_NAME);
    assert_eq!(module.name(), "oneuptime-enterprise");
    assert_eq!(module.version(), env!("CARGO_PKG_VERSION"));
    let parts = Parts::new(&[]).await?;
    assert_eq!(module.init(&parts.context()).await, Ok(()));
    // One source of session lengths, for the identity routes and the
    // session checks alike: the provider the SessionLength area read.
    let lengths = module
        .session_lengths(&parts.context())
        .ok_or("no session lengths")?;
    let again = module
        .session_lengths(&parts.context())
        .ok_or("no session lengths the second time")?;
    assert!(Arc::ptr_eq(&lengths, &again));
    // Nothing could be read: a session check that cannot know them refuses.
    assert!(lengths.user_session_lengths().await.is_err());
    // The marker the image checks find in a binary with the module in it.
    assert_eq!(SERVER_MODULE_SENTINEL, "ONEUPTIME_EE_SERVER_MODULE_v1");
    assert!(format!("{module:?}").contains(SERVER_MODULE_SENTINEL));
    Ok(())
}

#[test]
fn a_failing_area_is_reported_in_nodes_words_and_stops_no_other() {
    let report = FaultIsolatedReport {
        executed_areas: ENTERPRISE_AREAS.to_vec(),
        registered_jobs: Vec::new(),
        failures: vec![
            ("License", "the license could not be read".to_string()),
            ("Billing", "Stripe refused".to_string()),
        ],
    };
    assert_eq!(
        init_outcome("init", &report),
        Err(EnterpriseError(
            "Enterprise init failed in 2 area(s): License: the license could not be read; Billing: Stripe refused"
                .to_string()
        ))
    );
    assert_eq!(
        init_outcome("init", &FaultIsolatedReport::default()),
        Ok(())
    );
}

#[tokio::test]
async fn every_router_is_reported_with_what_it_lacks_and_billings_only_with_billing() -> TestResult
{
    let module = OneUptimeEnterprise::default();
    let community = Parts::new(&[]).await?;
    let routers = module.routers(&community.context());
    assert_eq!(routers.len(), 11);
    assert!(routers.iter().all(|router| router.router.is_err()));
    assert!(!routers
        .iter()
        .any(|router| router.name.contains("license server")
            || router.name.contains("marketplaces")
            || router.name.contains("Vercel")));

    let saas = Parts::new(&[("BILLING_ENABLED", "true")]).await?;
    let routers = module.routers(&saas.context());
    assert_eq!(routers.len(), ENTERPRISE_ROUTERS.len());
    assert_eq!(routers.len(), 14);
    for (router, spec) in routers.iter().zip(ENTERPRISE_ROUTERS) {
        assert_eq!((router.mount, router.name), (spec.mount, spec.name));
        assert_eq!(router.router.as_ref().err(), Some(&spec.lacks));
        assert!(ENTERPRISE_AREAS.contains(&spec.area), "{}", spec.area);
    }
    assert_eq!(
        routers
            .iter()
            .filter(|router| router.mount == EnterpriseMount::AdminHealth)
            .count(),
        1
    );

    // BILLING_ENABLED is exactly `true`, as Node reads it.
    let spelled = Parts::new(&[("BILLING_ENABLED", "True")]).await?;
    assert!(!is_billing_enabled(&spelled.env));
    assert_eq!(module.routers(&spelled.context()).len(), 11);
    Ok(())
}

#[tokio::test]
async fn billing_goes_to_one_stripe_provider_and_only_with_billing() -> TestResult {
    let community = Parts::new(&[]).await?;
    let module = OneUptimeEnterprise::default();
    assert!(module.billing_provider(&community.context()).is_none());

    let key = ["sk_test_", "ee", "_server_module"].concat();
    let saas = Parts::new(&[("BILLING_ENABLED", "true"), ("BILLING_PRIVATE_KEY", &key)]).await?;
    let provider = module
        .billing_provider(&saas.context())
        .ok_or("no billing provider with billing on")?;
    let again = module
        .billing_provider(&saas.context())
        .ok_or("no billing provider the second time")?;
    assert!(Arc::ptr_eq(&provider, &again));
    assert!(!format!("{provider:?}").contains(&key));
    assert!(!format!("{module:?}").contains(&key));

    // Without a key, Stripe's client is still built, as Node's is: Stripe
    // refuses its calls.
    let keyless = Parts::new(&[("BILLING_ENABLED", "true")]).await?;
    assert!(OneUptimeEnterprise::default()
        .billing_provider(&keyless.context())
        .is_some());
    Ok(())
}

/// The lengths a master admin sets, where Node keeps them: read at boot by
/// the SessionLength area, held until a change is told, then read again.
#[tokio::test]
async fn sessions_are_held_to_the_lengths_a_master_admin_sets() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut parts = Parts::new(&[]).await?;
    parts.datastores.postgres = pool.clone();
    let set = |minutes: i32| {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "sessionLengthInMinutes" = $1 WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .bind(minutes)
        .execute(&pool)
    };
    set(600).await?;
    let module = OneUptimeEnterprise::default();
    assert_eq!(module.init(&parts.context()).await, Ok(()));
    let lengths = module
        .session_lengths(&parts.context())
        .ok_or("no session lengths")?;
    // A change written elsewhere is not read until it is told (or the 30 s
    // Node keeps the lengths for run out): what was read at boot holds.
    set(120).await?;
    let held = lengths
        .user_session_lengths()
        .await?
        .ok_or("no lengths read at boot")?;
    assert_eq!(held.standard.length_in_minutes, Some(600));
    assert_eq!(held.sso.length_in_minutes, Some(600));
    // Told (Node's forgetUserSessionLengths), the next ask reads it.
    lengths.forget_user_session_lengths();
    let read = lengths
        .user_session_lengths()
        .await?
        .ok_or("no lengths after the change")?;
    assert_eq!(read.standard.length_in_minutes, Some(120));
    Ok(())
}
