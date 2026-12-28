//! The Cloud AI agent's look at its cloud, for its posture (Node's `CloudExecutor.probePosture`
//! and each cloud's `probe`): the account it serves and what it may change there, who it signs
//! in as and whether its cloud answers, and what it found of where it runs - its own ECS service
//! or Cloud Run service, which it then never changes, and the ECS task's Region.
//!
//! What a look finds of where the agent runs is kept for the agent's life, as Node's executor
//! kept it: the change checks read it too.

use super::aws::{
    base_credentials, describe_credential_source, get_aws_caller_identity, read_aws_region,
    AwsCallerIdentity,
};
use super::azure::{describe_identity, read_subscription, write_principal_seen};
use super::gcp;
use super::http::{parse_json_object, read_string, CloudHttpMethod};
use super::run::{CloudCommandRun, CloudRuntime, CloudSend, CLOUD_RUN_HEADROOM_MS};
use super::settings::{
    describe_azure_write_identity_elsewhere, format_required_tag, parse_cloud_agent_settings,
    CloudAgentSettings, RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV,
};
use super::{account_id, protected_targets, runtime_of};
use crate::posture::{RawProbe, DEFAULT_PROBE_TIMEOUT};
use crate::resource_ai::{ResourceAiConfig, MAX_POSTURE_STRING_LENGTH};
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{parse_cloud_command, CloudProvider};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Each call of a look gives up after this long (`CLOUD_PROBE_CALL_TIMEOUT_MS`).
pub const CLOUD_PROBE_CALL_TIMEOUT_MS: u64 = 5_000;
/// The ECS task metadata endpoint: the agent's own service, and its Region.
pub const ECS_CONTAINER_METADATA_URI_V4_ENV: &str = "ECS_CONTAINER_METADATA_URI_V4";
/// Cloud Run names the service it runs.
pub const K_SERVICE_ENV: &str = "K_SERVICE";
/// Where an Azure agent's setup command started it, when not as a Container App.
pub const RESOURCE_AI_AZURE_HOST_ENV: &str = "ONEUPTIME_AI_AZURE_HOST";
/// Where a Google Cloud agent's setup command started it, when not on Cloud Run.
pub const RESOURCE_AI_GCP_HOST_ENV: &str = "ONEUPTIME_AI_GCP_HOST";

const AZURE_HOSTS: [&str; 2] = ["container-apps", "virtual-machine"];
const GCP_HOSTS: [&str; 2] = ["compute-engine", "cloud-run"];

/// The posture's tool version of each cloud (`CLOUD_TOOL_VERSIONS`).
pub fn tool_version(provider: CloudProvider) -> &'static str {
    match provider {
        CloudProvider::Aws => "AWS",
        CloudProvider::Azure => "Azure Resource Manager",
        CloudProvider::Gcp => "Google Cloud",
    }
}

// ---- What looks found, for the agent's life ---------------------------------------------------

/// What looks found of where the agent runs (Node's executor's fields).
#[derive(Debug, Clone, Default)]
struct Found {
    /// Its own ECS service or Cloud Run service; `None` until a look could tell.
    targets: Option<Vec<String>>,
    /// The ECS task's Region (`metadataRegion`).
    aws_region: Option<String>,
    /// Who the base credentials are, by their access key (`caller`): asked once per set.
    aws_caller: Option<(String, AwsCallerIdentity)>,
    /// The project it runs in, by id and number, as the metadata server said.
    gcp_project_id: Option<String>,
    gcp_project_number: Option<String>,
    /// The Cloud Run region, once asked (`None` inside: not on Cloud Run).
    gcp_region: Option<Option<String>>,
    /// The object id of the agent's own Azure identity, from its last token.
    azure_principal_id: Option<String>,
}

/// By where the agent looked, so two agents in one process (tests) never share what they found.
static FOUND: LazyLock<Mutex<HashMap<String, Found>>> = LazyLock::new(Default::default);

fn trimmed(env: &EnvSource, name: &str) -> String {
    env.get(name)
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

fn found_key(provider: CloudProvider, account: &str, env: &EnvSource) -> String {
    let place = match provider {
        CloudProvider::Aws => trimmed(env, ECS_CONTAINER_METADATA_URI_V4_ENV),
        CloudProvider::Azure => trimmed(env, super::azure::AZURE_CLIENT_ID_ENV),
        CloudProvider::Gcp => trimmed(env, K_SERVICE_ENV),
    };
    format!("{}|{account}|{place}", provider.key())
}

fn found(provider: CloudProvider, account: &str, env: &EnvSource) -> Found {
    FOUND
        .lock()
        .get(&found_key(provider, account, env))
        .cloned()
        .unwrap_or_default()
}

fn keep(provider: CloudProvider, account: &str, env: &EnvSource, update: impl FnOnce(&mut Found)) {
    update(
        FOUND
            .lock()
            .entry(found_key(provider, account, env))
            .or_default(),
    );
}

/// The targets a look found where the agent runs: its own ECS service, its own Cloud Run service
/// by every name its project goes by (`getDetectedTargets`).
pub fn detected_targets(provider: CloudProvider, account: &str, env: &EnvSource) -> Vec<String> {
    found(provider, account, env).targets.unwrap_or_default()
}

/// The names the project the agent runs in goes by, as the metadata server said
/// (`getKnownProjectId`, `getKnownProjectNumber`).
pub fn known_gcp_projects(account: &str, env: &EnvSource) -> Vec<String> {
    let found = found(CloudProvider::Gcp, account, env);
    [found.gcp_project_id, found.gcp_project_number]
        .into_iter()
        .flatten()
        .collect()
}

/// The agent's Region: `AWS_REGION`, else `AWS_DEFAULT_REGION`, else its ECS task's (`region`).
pub fn agent_aws_region(env: &EnvSource) -> Option<String> {
    read_aws_region(env).or_else(|| found(CloudProvider::Aws, "", env).aws_region)
}

// ---- The look -------------------------------------------------------------------------------

/// The Cloud AI agent's look at its cloud (`probePosture`).
pub async fn probe_posture(config: &ResourceAiConfig, env: &EnvSource) -> RawProbe {
    match super::http::cloud_transport(env) {
        Ok(transport) => probe_posture_with(config, env, runtime_of(config, transport)).await,
        Err(problem) => could_not_check(config, env, &problem),
    }
}

fn could_not_check(config: &ResourceAiConfig, env: &EnvSource, problem: &str) -> RawProbe {
    RawProbe {
        tool_version: config
            .resource_type
            .and_then(CloudProvider::of)
            .map(|provider| tool_version(provider).to_string()),
        reachable: false,
        reach_error: Some(format!(
            "The Cloud AI agent could not check its cloud: {problem}"
        )),
        details: Vec::new(),
        protected_targets: protected_targets(config, env),
    }
}

/// [`probe_posture`] with the given seams.
pub async fn probe_posture_with(
    config: &ResourceAiConfig,
    env: &EnvSource,
    runtime: CloudRuntime,
) -> RawProbe {
    let Some(provider) = config.resource_type.and_then(CloudProvider::of) else {
        return RawProbe {
            reach_error: Some("This agent does not serve a cloud account.".to_string()),
            ..RawProbe::default()
        };
    };
    let account = account_id(config, provider);
    let run = match look(provider, env, runtime) {
        Ok(run) => run,
        Err(problem) => return could_not_check(config, env, &problem),
    };
    let settings = run.settings.clone();
    let mut details: Vec<(String, Value)> = vec![
        detail("cloudProvider", provider.key()),
        detail("cloudAccountId", text_or_null(&account)),
        detail(
            "enabledOperations",
            join_within(&settings.enabled_operations),
        ),
        detail(
            "requiredTag",
            settings
                .required_tag
                .as_ref()
                .map_or(Value::Null, |tag| Value::String(format_required_tag(tag))),
        ),
    ];
    let (reachable, reach_error) = match provider {
        CloudProvider::Aws => probe_aws(&run, env, &account, &settings, &mut details).await,
        CloudProvider::Azure => probe_azure(&run, env, &account, &settings, &mut details).await,
        CloudProvider::Gcp => probe_gcp(&run, env, &account, &settings, &mut details).await,
    };
    let elsewhere = match (&settings.azure_write_identity, provider) {
        (Some(identity), CloudProvider::Azure) => {
            describe_azure_write_identity_elsewhere(identity, &account)
                .map(|elsewhere| format!("{elsewhere}."))
        }
        _ => None,
    };
    let problem = [
        &settings.required_tag_problem,
        &settings.aws_write_role_problem,
        &settings.gcp_write_service_account_problem,
        &settings.azure_write_identity_problem,
        &elsewhere,
    ]
    .into_iter()
    .flatten()
    .find(|problem| !problem.is_empty());
    if let (true, Some(problem)) = (reachable, problem) {
        details.push(detail(
            "settingsProblem",
            ou_resource_policy::core::utf16_prefix(problem, MAX_POSTURE_STRING_LENGTH),
        ));
    }
    RawProbe {
        tool_version: Some(tool_version(provider).to_string()),
        reachable,
        reach_error: if reachable { None } else { reach_error },
        details,
        protected_targets: protected_targets(config, env),
    }
}

/// The calls of one look: each within its own short budget, all within the posture's.
pub(super) fn look(
    provider: CloudProvider,
    env: &EnvSource,
    runtime: CloudRuntime,
) -> Result<CloudCommandRun, String> {
    let command = parse_cloud_command(provider, &["cloud".to_string(), "whoami".to_string()])?;
    let budget = u64::try_from(DEFAULT_PROBE_TIMEOUT.as_millis()).unwrap_or(u64::MAX);
    let mut run = CloudCommandRun::new(
        runtime,
        command,
        parse_cloud_agent_settings(env, provider),
        budget.saturating_add(CLOUD_RUN_HEADROOM_MS),
        false,
    );
    run.max_call_ms = CLOUD_PROBE_CALL_TIMEOUT_MS;
    Ok(run)
}

/// One of the posture's facts.
fn detail(key: &str, value: impl Into<Value>) -> (String, Value) {
    (key.to_string(), value.into())
}

fn text_or_null(text: &str) -> Value {
    if text.is_empty() {
        Value::Null
    } else {
        Value::String(text.to_string())
    }
}

fn option_or_null(text: Option<&str>) -> Value {
    text.map_or(Value::Null, text_or_null)
}

/// `a,b,c` within the posture's string limit, cut at a comma (`joinWithin`).
fn join_within(names: &[&str]) -> String {
    let mut joined = String::new();
    for name in names {
        let next = if joined.is_empty() {
            (*name).to_string()
        } else {
            format!("{joined},{name}")
        };
        if next.encode_utf16().count() > MAX_POSTURE_STRING_LENGTH {
            break;
        }
        joined = next;
    }
    joined
}

// ---- AWS ------------------------------------------------------------------------------------

/// STS GetCallerIdentity, and whether the credentials are of the account served (`AwsCloud.probe`).
async fn probe_aws(
    run: &CloudCommandRun,
    env: &EnvSource,
    account: &str,
    settings: &CloudAgentSettings,
    details: &mut Vec<(String, Value)>,
) -> (bool, Option<String>) {
    if let Some(role) = &settings.aws_write_role_arn {
        details.push(detail("awsWriteRoleArn", role.as_str()));
    }
    detect_ecs_task(run, env).await;
    let region = agent_aws_region(env);
    let identity = caller_identity(run, env, account, region.as_deref()).await;
    let (principal, outcome) = match identity {
        Err(error) => (
            None,
            (
                false,
                Some(format!(
                    "The AWS Cloud AI agent could not ask AWS who it is (STS GetCallerIdentity with {}): {error}",
                    describe_credential_source(env)
                )),
            ),
        ),
        Ok(identity) => {
            let outcome = if !account.is_empty()
                && identity.account != account
                && settings.aws_write_role_arn.is_none()
            {
                (
                    false,
                    Some(format!(
                        "The agent's AWS credentials are for account {}, but it serves account {account}: it can change nothing there. Run it in account {account}, or set {RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV} to a role of that account.",
                        identity.account
                    )),
                )
            } else {
                (true, None)
            };
            (Some(identity.arn), outcome)
        }
    };
    details.push(detail(
        "awsPrincipalArn",
        option_or_null(principal.as_deref()),
    ));
    details.push(detail("awsRegion", option_or_null(region.as_deref())));
    outcome
}

/// The account the agent's own credentials are of (`resolveAccount`).
pub(super) async fn signed_in_account(
    run: &CloudCommandRun,
    env: &EnvSource,
) -> Result<String, super::run::CloudError> {
    detect_ecs_task(run, env).await;
    let caller = caller_identity(run, env, "", agent_aws_region(env).as_deref()).await?;
    Ok(caller.account)
}

/// The base credentials' identity, asked once per set of credentials (`callerIdentity`).
async fn caller_identity(
    run: &CloudCommandRun,
    env: &EnvSource,
    account: &str,
    region: Option<&str>,
) -> Result<AwsCallerIdentity, super::run::CloudError> {
    let base = base_credentials(env, run).await?;
    if let Some((key, identity)) = found(CloudProvider::Aws, account, env).aws_caller {
        if key == base.access_key_id {
            return Ok(identity);
        }
    }
    let identity = get_aws_caller_identity(run, &base, region).await?;
    let kept = (base.access_key_id.clone(), identity.clone());
    keep(CloudProvider::Aws, account, env, |found| {
        found.aws_caller = Some(kept);
    });
    Ok(identity)
}

fn is_ecs_name(text: &str) -> bool {
    (1..=255).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Where the agent runs, from the ECS task metadata endpoint, until it answers once
/// (`detectEcsTask`): its own service (or, when the task does not say which, every service of
/// its cluster) is never changed, and its Region is the task's.
async fn detect_ecs_task(run: &CloudCommandRun, env: &EnvSource) {
    if found(CloudProvider::Aws, "", env).targets.is_some() {
        return;
    }
    let base = trimmed(env, ECS_CONTAINER_METADATA_URI_V4_ENV);
    if base.is_empty() || !(base.starts_with("http://") || base.starts_with("https://")) {
        keep(CloudProvider::Aws, "", env, |found| {
            found.targets = Some(Vec::new());
        });
        return;
    }
    let Ok(response) = run
        .send(CloudSend {
            method: CloudHttpMethod::Get,
            url: format!("{}/task", base.trim_end_matches('/')),
            headers: vec![("Accept".to_string(), "application/json".to_string())],
            body: None,
        })
        .await
    else {
        // Asked again at the next look.
        return;
    };
    let task = parse_json_object(&response);
    if response.status != 200 || task.is_none() {
        return;
    }
    let task_arn = read_string(task.as_ref(), "TaskARN").unwrap_or_default();
    let cluster = read_string(task.as_ref(), "Cluster").unwrap_or_default();
    let service = read_string(task.as_ref(), "ServiceName").unwrap_or_default();
    let fields: Vec<&str> = task_arn.split(':').collect();
    let field = |index: usize| fields.get(index).copied().unwrap_or_default();
    let (region, task_account) = (field(3), field(4));
    let partition = Some(field(1))
        .filter(|partition| !partition.is_empty())
        .unwrap_or("aws");
    let cluster_name = if cluster.starts_with("arn:") {
        cluster.rsplit('/').next().unwrap_or_default()
    } else {
        cluster
    };
    let mut targets = Vec::new();
    if !region.is_empty()
        && task_account.len() == 12
        && task_account.bytes().all(|byte| byte.is_ascii_digit())
        && !cluster_name.is_empty()
    {
        targets.push(format!(
            "arn:{partition}:ecs:{region}:{task_account}:service/{cluster_name}/{}",
            if is_ecs_name(service) { service } else { "*" }
        ));
    }
    let region = (!region.is_empty()).then(|| region.to_string());
    keep(CloudProvider::Aws, "", env, |found| {
        if found.aws_region.is_none() {
            found.aws_region = region;
        }
        found.targets = Some(targets);
    });
}

// ---- Azure ----------------------------------------------------------------------------------

/// Where an Azure agent runs, as its setup command started it: as a Container App (which says so
/// itself: `CONTAINER_APP_NAME`) or on its own VM (whose start script says so) (`azureHost`).
fn azure_host(env: &EnvSource) -> Option<&'static str> {
    let host = trimmed(env, RESOURCE_AI_AZURE_HOST_ENV).to_lowercase();
    if let Some(known) = AZURE_HOSTS.iter().find(|known| **known == host) {
        return Some(known);
    }
    (!trimmed(env, "CONTAINER_APP_NAME").is_empty()).then_some("container-apps")
}

/// The subscription, read with the agent's own identity (`AzureCloud.probe`).
async fn probe_azure(
    run: &CloudCommandRun,
    env: &EnvSource,
    subscription: &str,
    settings: &CloudAgentSettings,
    details: &mut Vec<(String, Value)>,
) -> (bool, Option<String>) {
    let (mut name, mut state) = (None, None);
    let outcome = if subscription.is_empty() {
        (
            false,
            Some("The Azure Cloud AI agent does not know which subscription it serves: set AZURE_SUBSCRIPTION_ID.".to_string()),
        )
    } else {
        match read_subscription(run, env, subscription).await {
            Ok(read) => {
                name = read.name;
                state = read.state;
                if let Some(principal) = read.own_principal_id {
                    keep(CloudProvider::Azure, subscription, env, |found| {
                        found.azure_principal_id = Some(principal);
                    });
                }
                (true, None)
            }
            Err(error) => (
                false,
                Some(format!(
                    "The Azure Cloud AI agent could not read its subscription {subscription} with {}: {error}",
                    describe_identity(env)
                )),
            ),
        }
    };
    details.push(detail(
        "azureSubscriptionName",
        option_or_null(name.as_deref()),
    ));
    details.push(detail(
        "azureSubscriptionState",
        option_or_null(state.as_deref()),
    ));
    details.push(detail("azureIdentity", describe_identity(env)));
    details.push(detail("azureHost", option_or_null(azure_host(env))));
    // The Activity Log's caller of the agent's changes.
    details.push(detail(
        "azurePrincipalId",
        option_or_null(
            found(CloudProvider::Azure, subscription, env)
                .azure_principal_id
                .as_deref(),
        ),
    ));
    // The identity its changes run as, and its object id once the agent was given a token of it
    // (a change, or Test connection), else as its setup command read it: the caller of those
    // changes. The look never asks for one itself.
    if let Some(identity) = &settings.azure_write_identity {
        details.push(detail("azureWriteIdentity", identity.resource_id.as_str()));
        let principal =
            write_principal_seen(identity).or_else(|| settings.azure_write_principal_id.clone());
        details.push(detail(
            "azureWritePrincipalId",
            option_or_null(principal.as_deref()),
        ));
    }
    outcome
}

// ---- Google Cloud ---------------------------------------------------------------------------

/// Where a Google Cloud agent runs, as its setup command started it: on Cloud Run (which says so
/// itself: `K_SERVICE`) or on its own VM (whose startup script says so) (`gcpHost`).
fn gcp_host(env: &EnvSource) -> Option<&'static str> {
    if !trimmed(env, K_SERVICE_ENV).is_empty() {
        return Some("cloud-run");
    }
    let host = trimmed(env, RESOURCE_AI_GCP_HOST_ENV).to_lowercase();
    GCP_HOSTS.iter().find(|known| **known == host).copied()
}

/// A Cloud Run service's name (`RUN_SERVICE_NAME_PATTERN`).
fn is_run_service_name(text: &str) -> bool {
    let bytes = text.as_bytes();
    (1..=49).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && (bytes.len() == 1
            || bytes
                .last()
                .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// Its identity from the metadata server, and its own Cloud Run service by every name its
/// project goes by (`GcpCloud.probe`).
async fn probe_gcp(
    run: &CloudCommandRun,
    env: &EnvSource,
    project: &str,
    settings: &CloudAgentSettings,
    details: &mut Vec<(String, Value)>,
) -> (bool, Option<String>) {
    // What this look read, in Node's order: what it read before a failure is still shown.
    let mut number: Option<String> = None;
    let mut email: Option<String> = None;
    let identity = async {
        gcp::own_token(run).await?;
        let id = gcp::project_id(run).await?;
        let kept = id.clone();
        keep(CloudProvider::Gcp, project, env, |found| {
            found.gcp_project_id = Some(kept);
        });
        let read_number = gcp::project_number(run).await?;
        number = Some(read_number.clone());
        keep(CloudProvider::Gcp, project, env, |found| {
            found.gcp_project_number = Some(read_number);
        });
        email = Some(gcp::service_account_email(run).await?);
        Ok::<_, super::run::CloudError>(id)
    }
    .await;
    let outcome = match identity {
        Err(error) => (
            false,
            Some(format!(
                "The Google Cloud AI agent could not read its identity from the metadata server: {error}"
            )),
        ),
        Ok(id) => {
            let number = number.clone().unwrap_or_default();
            // Its own Cloud Run service, by every name the project goes by.
            let service = trimmed(env, K_SERVICE_ENV);
            if is_run_service_name(&service) {
                let region = match found(CloudProvider::Gcp, project, env).gcp_region {
                    Some(region) => region,
                    None => {
                        let region = gcp::region(run).await;
                        let kept = region.clone();
                        keep(CloudProvider::Gcp, project, env, |found| {
                            found.gcp_region = Some(kept);
                        });
                        region
                    }
                };
                let mut projects: Vec<&str> = Vec::new();
                for name in [id.as_str(), number.as_str(), project] {
                    if !name.is_empty() && !projects.contains(&name) {
                        projects.push(name);
                    }
                }
                let targets: Vec<String> = projects
                    .iter()
                    .map(|name| {
                        format!(
                            "//run.googleapis.com/projects/{name}/locations/{}/services/{service}",
                            region.as_deref().unwrap_or("*")
                        )
                    })
                    .collect();
                keep(CloudProvider::Gcp, project, env, |found| {
                    found.targets = Some(targets);
                });
            }
            (true, None)
        }
    };
    details.push(detail(
        "gcpProjectNumber",
        option_or_null(number.as_deref()),
    ));
    details.push(detail(
        "gcpServiceAccount",
        option_or_null(email.as_deref()),
    ));
    // The account its changes run as (the change attribution marks them).
    if let Some(account) = &settings.gcp_write_service_account {
        details.push(detail("gcpWriteServiceAccount", account.as_str()));
    }
    details.push(detail("gcpHost", option_or_null(gcp_host(env))));
    outcome
}

#[cfg(test)]
mod tests;
