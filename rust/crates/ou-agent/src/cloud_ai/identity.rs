//! Which cloud account a Cloud AI agent serves (Node's `resolveCloudIdentity` and
//! `CloudExecutor.resolveResourceIdentifier`): the one its settings name, or else the one its
//! cloud says it is in, asked when it starts. The name of its host never stands in for that:
//! OneUptime connects an agent to the account it runs in, and only when its setup command was
//! written for that account.

use super::azure::only_subscription;
use super::gcp::project_id;
use super::http::cloud_transport;
use super::posture::{look, signed_in_account};
use super::run::CloudRuntime;
use super::runtime_of;
use crate::health::HealthState;
use crate::resource_ai::{await_identity, ResourceAiConfig};
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{is_cloud_account_id, CloudProvider};
use ou_resource_policy::core::utf16_prefix;
use ou_resource_policy::AiResourceType;
use tokio::sync::watch;
use uuid::Uuid;

/// The cloud account the agent's setup command was written for, by its id in OneUptime.
const RESOURCE_AI_CLOUD_ACCOUNT_ID_ENV: &str = "ONEUPTIME_AI_CLOUD_ACCOUNT_ID";

/// The account an agent of `kind` is set to serve, by the id its cloud gives it: empty when
/// nothing names one, and when what does is no such id, which the second answer says.
pub(crate) fn named_account(env: &EnvSource, kind: AiResourceType) -> (String, Option<String>) {
    let info = kind.info();
    let named = ["ONEUPTIME_AI_AGENT_RESOURCE_NAME", "RESOURCE_IDENTIFIER"]
        .iter()
        .chain(info.identity_env_vars)
        .find_map(|name| env.get_non_empty(name).map(|value| (name, value)));
    let (Some(provider), Some((source, value))) = (CloudProvider::of(kind), named) else {
        return (String::new(), None);
    };
    let account = value.to_lowercase();
    if is_cloud_account_id(provider, &account) {
        return (account, None);
    }
    let expected = match provider {
        CloudProvider::Aws => "an AWS account id (12 digits)",
        CloudProvider::Azure => "an Azure subscription id (a GUID)",
        CloudProvider::Gcp => "a Google Cloud project id",
    };
    let (value, noun) = (utf16_prefix(&value, 64), info.sentence_name);
    let problem = format!("{source}=\"{value}\" is not {expected}. Set it to the {noun} the agent serves, or leave it unset: the agent asks its cloud which one it is in.");
    (String::new(), Some(problem))
}

/// The account the agent's setup command was written for, which it names when it registers.
pub(crate) fn set_up_for(env: &EnvSource) -> Option<String> {
    let id = env.get_non_empty(RESOURCE_AI_CLOUD_ACCOUNT_ID_ENV)?;
    let known = Uuid::parse_str(&id).ok().map(|id| id.to_string());
    if known.is_none() {
        let id = utf16_prefix(&id, 64);
        tracing::warn!("{RESOURCE_AI_CLOUD_ACCOUNT_ID_ENV}=\"{id}\" is not a OneUptime cloud account id (a UUID), so the agent ignores it and registers by the account its cloud says it is in. Copy the setup command again from the cloud account's AI agent page.");
    }
    known
}

/// The account the agent runs in, asked of its cloud until it answers: `None` when the agent
/// shuts down first.
pub(crate) async fn await_account(
    config: &ResourceAiConfig,
    env: &EnvSource,
    health: &HealthState,
    shutdown: &mut watch::Receiver<bool>,
) -> Option<String> {
    let kind = config.resource_type?;
    let provider = CloudProvider::of(kind)?;
    let info = kind.info();
    let (variables, noun) = (info.identity_env_vars.join(" / "), info.sentence_name);
    let ask = || async {
        let runtime = runtime_of(config, cloud_transport(env)?);
        ask_account(provider, env, runtime).await
    };
    let unknown = format!("{variables} is not set, and the agent could not ask its cloud which {noun} it is in. Set it (or ONEUPTIME_AI_AGENT_RESOURCE_NAME) to the {noun} the agent serves.");
    let (account, _) = await_identity(&unknown, health, shutdown, ask).await?;
    tracing::info!("{variables} is not set; serving the {noun} \"{account}\", the one its cloud says it is in.");
    Some(account)
}

/// STS GetCallerIdentity's account, the one subscription the managed identity can read, or the
/// metadata server's project.
pub(super) async fn ask_account(
    provider: CloudProvider,
    env: &EnvSource,
    runtime: CloudRuntime,
) -> Result<String, String> {
    let run = look(provider, env, runtime)?;
    let account = match provider {
        CloudProvider::Aws => signed_in_account(&run, env).await,
        CloudProvider::Azure => only_subscription(&run, env).await,
        CloudProvider::Gcp => project_id(&run).await,
    };
    let account = account.map_err(|error| error.to_string())?;
    if is_cloud_account_id(provider, &account) {
        Ok(account)
    } else {
        Err("its cloud answered with no account id".to_string())
    }
}
