//! OneUptime AI's live reads of a cloud account (Node's `CloudLiveRead`), through the account's
//! read-only cloud connection: the reading is `ou-domain-core`'s, which `ou-ai` does not depend
//! on, so the server installs it as it starts, in every role (`features::shared_wiring`).

use async_trait::async_trait;
use ou_ai::cloud_live_read::{CloudLiveReadOutcome, CloudLiveReadRequest, CloudLiveReader};
use ou_config::EnvSource;
use ou_domain_core::cloud_live_reads::{
    run, LiveReadDeps, LiveReadRequest, CLOUD_LIVE_READ_MAX_DURATION, CLOUD_LIVE_READ_MAX_REQUESTS,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use std::sync::Arc;

use crate::datastores::Datastores;
use crate::keys;

/// The live reads, read through the domain's cloud clients.
#[derive(Debug)]
pub struct DomainCloudLiveReader {
    deps: LiveReadDeps,
}

impl DomainCloudLiveReader {
    /// The reader of the projects' cloud accounts on `datastores`, set up from `env`, or why
    /// this server has no cloud clients.
    pub fn from_env(env: &EnvSource, datastores: &Datastores) -> Result<Self, String> {
        Ok(Self {
            deps: LiveReadDeps {
                pool: datastores.postgres.clone(),
                clouds: Clouds::new(Arc::new(env.clone())).map_err(|error| error.to_string())?,
                cache: Some(datastores.atomic_cache()),
                encryption_secret: keys::encryption_secret(env),
                previous_encryption_secret: env.previous_encryption_secret(),
                // What the model is shown goes through the rules every tool's text goes through.
                redact_generic: Arc::new(|text: &str| {
                    let redacted = ou_ai::ToolResultSerializer::redact(text);
                    (redacted.text, redacted.redaction_count as u64)
                }),
                max_requests: CLOUD_LIVE_READ_MAX_REQUESTS,
                max_duration: CLOUD_LIVE_READ_MAX_DURATION,
            },
        })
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

/// Installs the live reads for OneUptime AI's tools. The first ones installed stay; a server
/// without cloud clients has none, and says why in its log.
pub(crate) fn install_from_env(env: &EnvSource, datastores: &Datastores) {
    match DomainCloudLiveReader::from_env(env, datastores) {
        Ok(reader) => {
            ou_ai::cloud_live_read::install_cloud_live_reader(Arc::new(reader));
        }
        Err(error) => tracing::warn!(%error, "OneUptime AI cannot read cloud accounts live"),
    }
}
