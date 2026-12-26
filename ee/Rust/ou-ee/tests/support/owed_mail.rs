//! The jobs that tell people what the Enterprise Edition owes them, and the mail server their
//! emails go to.

use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ee::workers::register_owed_notices;
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;

pub struct OwedMail {
    pub server: TestMail,
    pool: PgPool,
    jobs: DomainExecutorRegistry,
}

impl OwedMail {
    /// The jobs of a server with the settings `env`.
    pub fn new(pool: &PgPool, env: &EnvSource) -> Self {
        let server = TestMail::default();
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = Arc::new(PgService::new(executor, PgServiceConfig::without_key()));
        let cache = Arc::new(LocalCacheBackend::new(64));
        let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache)
            .with_env(env.clone())
            .with_mail_service(server.service(service));
        let mut jobs = DomainExecutorRegistry::ported_only();
        register_owed_notices(&mut jobs, &deps);
        Self {
            server,
            pool: pool.clone(),
            jobs,
        }
    }

    /// Runs the job of everything that is owed now, once: what each failed with that did.
    pub async fn run(&self) -> Result<Vec<String>, String> {
        run_owed_notices(&self.jobs, &self.pool).await
    }

    /// The emails that people have, once everything that is owed now was told: to whom each is,
    /// and its subject.
    pub async fn emails(&self) -> Result<Vec<(String, String)>, String> {
        let failures = self.run().await?;
        if failures.is_empty() {
            Ok(self.server.taken())
        } else {
            Err(failures.join("; "))
        }
    }
}
