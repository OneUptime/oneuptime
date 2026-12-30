//! A server's parts on a database of the test's own, for the tests of this crate: what the app
//! wires its features with, without the server itself.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ou_auth::crypto_tokens::TokenSigningKey;
use ou_base_api::PgAuthResolver;
use ou_config::{AppConfig, EnvSource};
use ou_runtime::StartupGate;
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::features::WiringParts;
use crate::AppFiles;

/// The parts, on PostgreSQL and ClickHouse and without a Valkey.
pub(crate) struct TestServer {
    config: AppConfig,
    pub(crate) env: EnvSource,
    env_names: Vec<String>,
    files: AppFiles,
    datastores: Datastores,
    pub(crate) database: AppDatabase,
    edition: Edition,
    signing_key: TokenSigningKey,
    auth: Arc<PgAuthResolver>,
    gate: StartupGate,
    pub(crate) pool: PgPool,
    _db: TestPgDatabase,
}

impl TestServer {
    /// The parts of a server with `settings` in its environment; none to skip, where there is no
    /// database to test on.
    pub(crate) async fn start(
        settings: &[(&str, &str)],
    ) -> Result<Option<Self>, Box<dyn std::error::Error + Send + Sync>> {
        crate::test_logged();
        let (Some((db, pool)), Some(clickhouse)) = (
            ou_db_pg::testing::fresh_pool().await?,
            ou_testkit::ClickHouseServer::from_env()?,
        ) else {
            return Ok(None);
        };
        let postgres = url::Url::parse(db.url())?;
        let clickhouse_url = url::Url::parse(&clickhouse.base_url)?;
        let host = |url: &url::Url| url.host_str().unwrap_or("127.0.0.1").to_string();
        let port = |url: &url::Url, default: u16| url.port().unwrap_or(default).to_string();
        let mut variables: BTreeMap<String, String> = [
            ("DATABASE_HOST", host(&postgres)),
            ("DATABASE_PORT", port(&postgres, 5432)),
            ("DATABASE_USERNAME", postgres.username().to_string()),
            (
                "DATABASE_PASSWORD",
                postgres.password().unwrap_or_default().to_string(),
            ),
            (
                "DATABASE_NAME",
                postgres.path().trim_start_matches('/').to_string(),
            ),
            ("CLICKHOUSE_HOST", host(&clickhouse_url)),
            ("CLICKHOUSE_PORT", port(&clickhouse_url, 8123)),
            ("CLICKHOUSE_USER", clickhouse.username),
            ("CLICKHOUSE_PASSWORD", clickhouse.password),
            ("BLOB_STORE_BACKEND", "memory".to_string()),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect();
        for (name, value) in settings {
            variables.insert((*name).to_string(), (*value).to_string());
        }
        let env_names: Vec<String> = variables.keys().cloned().collect();
        let env = EnvSource::from_pairs(variables);
        let config = AppConfig::from_env(&env, None, None)?;
        let edition = crate::edition::decide(&env, None)?;
        let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
        let database = AppDatabase::new(&env, &datastores)?;
        let signing_key =
            TokenSigningKey::from_encryption_secret(Some(concat!("an-app-", "test-key")));
        let auth = crate::auth::resolver(
            crate::auth::auth_settings(&env, &env_names, &edition),
            pool.clone(),
            datastores.cache.clone(),
            &signing_key,
            None,
        )
        .await?;
        Ok(Some(Self {
            files: AppFiles::from_env(&env),
            config,
            env,
            env_names,
            datastores,
            database,
            edition,
            signing_key,
            auth,
            gate: StartupGate::new("OneUptime", ""),
            pool,
            _db: db,
        }))
    }

    /// What the app wires its features with.
    pub(crate) fn parts(&self) -> WiringParts<'_> {
        WiringParts {
            config: &self.config,
            env: &self.env,
            env_names: &self.env_names,
            files: &self.files,
            datastores: &self.datastores,
            database: &self.database,
            edition: &self.edition,
            signing_key: &self.signing_key,
            auth: &self.auth,
            gate: &self.gate,
        }
    }
}
