//! OneUptime AI's live reads of a cloud account (Node's `CloudLiveRead`), through the account's
//! read-only cloud connection: the reading is `ou-domain-core`'s, which `ou-ai` does not depend
//! on, so it is installed here, once, when the domain's state is built.

use async_trait::async_trait;
use ou_ai::cloud_live_read::{CloudLiveReadOutcome, CloudLiveReadRequest, CloudLiveReader};
use ou_config::EnvSource;
use ou_domain_core::cloud_live_reads::{
    run, LiveReadDeps, LiveReadRequest, CLOUD_LIVE_READ_MAX_DURATION, CLOUD_LIVE_READ_MAX_REQUESTS,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::CoreDomainState;
use sqlx::PgPool;
use std::sync::Arc;

use crate::datastores::Datastores;
use crate::keys;

/// The live reads, read through the domain's cloud clients.
#[derive(Debug)]
pub struct DomainCloudLiveReader {
    deps: LiveReadDeps,
}

impl DomainCloudLiveReader {
    /// The reader of `core`'s clouds, or `None` when the server has no cloud clients.
    pub fn of(core: &CoreDomainState, pool: PgPool) -> Option<Self> {
        let clouds = core.clouds.clone()?;
        Some(Self::from_parts(
            pool,
            clouds,
            core.atomic_cache.clone(),
            core.config.encryption_secret.clone(),
            core.config.previous_encryption_secret.clone(),
        ))
    }

    fn from_parts(
        pool: PgPool,
        clouds: Clouds,
        cache: Option<Arc<dyn ou_cache::AtomicCacheBackend>>,
        encryption_secret: String,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            deps: LiveReadDeps {
                pool,
                clouds,
                cache,
                encryption_secret,
                previous_encryption_secret,
                // What the model is shown goes through the rules every tool's text goes through.
                redact_generic: Arc::new(|text: &str| {
                    let redacted = ou_ai::ToolResultSerializer::redact(text);
                    (redacted.text, redacted.redaction_count as u64)
                }),
                max_requests: CLOUD_LIVE_READ_MAX_REQUESTS,
                max_duration: CLOUD_LIVE_READ_MAX_DURATION,
            },
        }
    }
}

#[async_trait]
impl CloudLiveReader for DomainCloudLiveReader {
    async fn read(&self, request: CloudLiveReadRequest) -> CloudLiveReadOutcome {
        let outcome = run(
            &self.deps,
            &LiveReadRequest {
                project_id: request.project_id,
                resource_type: request.resource_type,
                cloud_account_id: request.cloud_account_id,
                command: request.command,
            },
        )
        .await;
        CloudLiveReadOutcome {
            ok: outcome.ok,
            display_command: outcome.display_command,
            output: outcome.output,
            error_message: outcome.error_message,
            redaction_count: outcome.redaction_count,
            is_truncated: outcome.is_truncated,
        }
    }
}

/// Installs the live reads of `core`'s clouds for OneUptime AI: whether this did (the first
/// state built installs them; a server without cloud clients has none).
pub fn install(core: &CoreDomainState, pool: PgPool) -> bool {
    match DomainCloudLiveReader::of(core, pool) {
        Some(reader) => ou_ai::cloud_live_read::install_cloud_live_reader(Arc::new(reader)),
        None => false,
    }
}

/// Installs the live cloud reader directly from `env` and `datastores` for role-split worker
/// pods that do not mount `BaseApi`'s `CoreDomainState`.
pub(crate) fn install_from_env(env: &EnvSource, datastores: &Datastores) -> bool {
    let clouds = match Clouds::new(Arc::new(env.clone())) {
        Ok(clouds) => clouds,
        Err(error) => {
            tracing::warn!(%error, "AI cloud live reader unavailable");
            return false;
        }
    };
    let reader = DomainCloudLiveReader::from_parts(
        datastores.postgres.clone(),
        clouds,
        Some(datastores.atomic_cache()),
        keys::encryption_secret(env),
        env.previous_encryption_secret(),
    );
    ou_ai::cloud_live_read::install_cloud_live_reader(Arc::new(reader))
}
