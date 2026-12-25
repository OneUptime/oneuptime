//! What stands against a change right before it runs: the one place where an executor looks at
//! what the change really touches.
//!
//! The guard judges the words of a command. Which object a word stands for, what that object
//! belongs to and what its state makes of the change, only the resource itself can say. An
//! executor that has to ask does so here, once, right before the change, and what it is not
//! told is a reason not to run it: the agent changes nothing it cannot identify.

use super::{GuardedCommand, ResourceAiConfig};
use crate::docker_ai::DockerExecutor;
use crate::host_ai::{executor_protected_targets, HostProcess};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;

/// Why a change that the guard allowed does not run after all, or `None`; the caller names the
/// agent before it. Never asked for a read. `binary` stands in for the executor's program in
/// tests.
pub(super) async fn refusal_before_change(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
    binary: Option<&str>,
) -> Option<String> {
    let resource_type = guarded.resource_type;
    match resource_type {
        // Which container, service or node docker resolves each word to, and its state.
        AiResourceType::DockerHost
        | AiResourceType::PodmanHost
        | AiResourceType::DockerSwarmCluster => {
            DockerExecutor::new(resource_type, env, binary)
                .refusal_before_change(config, guarded)
                .await
        }
        // Which unit each process lives in.
        AiResourceType::Host => HostProcess::system().protected_process_refusal(
            guarded,
            &executor_protected_targets(Some(resource_type), &config.protected_targets, env),
        ),
        // Their executors read the object as the first step of the change itself.
        AiResourceType::OpenStackCloud
        | AiResourceType::XcpNgPool
        | AiResourceType::DatabaseServer
        | AiResourceType::AwsAccount
        | AiResourceType::AzureSubscription
        | AiResourceType::GoogleCloudProject => None,
        // A change names the object by the name or number the guard compares.
        AiResourceType::ProxmoxCluster
        | AiResourceType::VMwareVCenter
        | AiResourceType::CephCluster => None,
    }
}
