//! What a Runner tells OneUptime of its host, when it registers and with every heartbeat (Node's
//! `getHostInfo` in `Jobs/Heartbeat.ts` and `Utils/KubernetesPosture.ts`): the machine it runs on
//! and what that lets `kubectl` do, so that OneUptime refuses up front what the Runner would.

use super::step_executor::{run_command, CommandRun, Keep, RunnerStepExecutor};
use crate::kubectl_step::kubectl_environment;
use serde_json::{json, Map, Value};
use tokio::process::Command;

/// How long `kubectl version` may take (Node's `KUBECTL_VERSION_TIMEOUT_MS`).
const KUBECTL_VERSION_TIMEOUT_MS: u64 = 10_000;
/// The most of its answer that is read; it is a few hundred bytes long.
const KUBECTL_VERSION_MAX_BYTES: usize = 64 * 1024;

/// The machine as Node's `os` names it: its host name, system, processor and kernel release.
fn machine() -> Map<String, Value> {
    let kernel = |what: &str| {
        let said = std::fs::read_to_string(format!("/proc/sys/kernel/{what}"));
        json!(said.unwrap_or_default().trim_end())
    };
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    Map::from_iter([
        ("hostname".to_string(), kernel("hostname")),
        ("platform".to_string(), json!(platform)),
        ("arch".to_string(), json!(arch)),
        ("release".to_string(), kernel("osrelease")),
    ])
}

impl RunnerStepExecutor {
    /// Where this Runner runs, and under `kubernetes` what it may do with `kubectl`.
    pub(super) async fn host_info(&self) -> Map<String, Value> {
        let mut info = machine();
        let posture = self.kubernetes_posture().await;
        info.insert("kubernetes".to_string(), Value::Object(posture));
        info
    }

    /// What this Runner says of its reach into a cluster. Only the in-cluster Runner names a
    /// cluster (`KubernetesPosture.build`): that a pod runs in one does not say in which, so any
    /// other Runner tells its write limits and nothing else (`buildWriteLimits`).
    pub(super) async fn kubernetes_posture(&self) -> Map<String, Value> {
        let limits = &self.config.kubectl_posture;
        let is_agent = self.config.is_kubernetes_agent_mode;
        let api_server = self.own_api_server(&self.base_environment());
        let mut posture = Map::from_iter([
            ("inCluster".to_string(), json!(api_server.is_some())),
            ("allowWrites".to_string(), json!(limits.allow_writes)),
            // A node operation is a write: who refuses writes refuses those too.
            (
                "allowNodeOperations".to_string(),
                json!(limits.allow_writes && limits.allow_node_operations),
            ),
            // Said even when empty, which means every namespace; left out, it would mean that
            // this Runner did not say.
            (
                "writeNamespaces".to_string(),
                json!(limits.write_namespaces),
            ),
        ]);
        if is_agent {
            let chart_version = self.config.kubernetes_agent_chart_version.as_deref();
            for (field, value) in [
                (
                    "clusterIdentifier",
                    self.config.cluster_identifier.as_deref(),
                ),
                ("kubectlVersion", self.kubectl_version().await),
                ("agentChartVersion", chart_version),
                ("podNamespace", limits.runner_pod_namespace.as_deref()),
            ] {
                if let Some(value) = value {
                    posture.insert(field.to_string(), json!(value));
                }
            }
        }
        posture
    }

    /// The version of the `kubectl` on this host, asked once (`detectKubectlVersion`); none
    /// without one, which is what an operator needs to know when a command fails here.
    async fn kubectl_version(&self) -> Option<&str> {
        let version = self.kubectl_version.get_or_init(|| async {
            let mut command = Command::new(&self.kubectl_binary);
            command
                .args(["version", "--client", "-o", "json"])
                .env_clear()
                .envs(kubectl_environment(
                    &self.base_environment(),
                    &self.config.temp_dir,
                    false,
                ));
            let keep = Keep::Head(KUBECTL_VERSION_MAX_BYTES);
            let said = match run_command(command, KUBECTL_VERSION_TIMEOUT_MS, keep, keep).await {
                CommandRun::Ended {
                    stdout,
                    exit_code: Some(0),
                    ..
                } => serde_json::from_str::<Value>(&stdout.text).ok(),
                _ => None,
            };
            let version = said
                .as_ref()
                .and_then(|said| said.pointer("/clientVersion/gitVersion"))
                .and_then(Value::as_str)
                .filter(|version| !version.is_empty())
                .map(str::to_string);
            if version.is_none() {
                tracing::warn!("kubectl is not available on this Runner's PATH: kubectl jobs for OneUptime AI will fail here.");
            }
            version
        });
        version.await.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner_runtime::RunnerConfig;
    use ou_config::EnvSource;
    use std::collections::BTreeMap;
    use std::error::Error;
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command as BlockingCommand;
    use tempfile::TempDir;

    /// What Node's `getHostInfo` said in the same surroundings, at 18.8.0.
    const RECORDED: &str = include_str!("../../tests/fixtures/runner_host_info.json");

    #[tokio::test]
    async fn a_runner_says_what_its_host_allows_as_nodes_does() -> Result<(), Box<dyn Error>> {
        let cases: Vec<Value> = serde_json::from_str(RECORDED)?;
        assert_eq!(cases.len(), 9);
        for case in &cases {
            let dir = TempDir::new()?;
            let mut env = EnvSource::new();
            let mut environment = BTreeMap::new();
            for (name, value) in case["env"].as_object().ok_or("no settings")? {
                let value = value.as_str().ok_or("a setting is no text")?;
                env.set(name, value);
                environment.insert(name.clone(), value.to_string());
            }
            env.set("ONEUPTIME_URL", "https://oneuptime.example.com");
            env.set("TMPDIR", dir.path().display().to_string());
            if case["hasToken"] == true {
                fs::write(dir.path().join("token"), "token")?;
            }
            let kubectl = dir.path().join("kubectl");
            if let Some(answer) = case["kubectl"].as_object() {
                let says = answer["stdout"].as_str().unwrap_or_default();
                let script = format!("#!/bin/sh\ntest \"$*\" = 'version --client -o json' || exit 9\necho '{says}'\nexit {}\n", answer["exitCode"]);
                fs::write(&kubectl, script)?;
                fs::set_permissions(&kubectl, fs::Permissions::from_mode(0o755))?;
            }
            let mut executor = RunnerStepExecutor::new(RunnerConfig::from_env(&env)?, "key");
            executor.service_account_dir = dir.path().to_path_buf();
            executor.base_env_override = Some(environment);
            executor.kubectl_binary = kubectl.display().to_string();

            let said = executor.host_info().await;

            assert_eq!(said["kubernetes"], case["kubernetes"], "{}", case["name"]);
        }
        Ok(())
    }

    #[test]
    fn a_runner_names_its_machine_as_node_does() -> Result<(), Box<dyn Error>> {
        let uname = |flag: &str| -> Result<String, Box<dyn Error>> {
            let said = BlockingCommand::new("uname").arg(flag).output()?.stdout;
            Ok(String::from_utf8(said)?.trim().to_string())
        };
        let processor = match uname("-m")?.as_str() {
            "x86_64" => "x64".to_string(),
            "aarch64" => "arm64".to_string(),
            other => other.to_string(),
        };
        assert_eq!(
            Value::Object(machine()),
            json!({
                "hostname": uname("-n")?,
                "platform": uname("-s")?.to_lowercase(),
                "arch": processor,
                "release": uname("-r")?,
            })
        );
        Ok(())
    }
}
