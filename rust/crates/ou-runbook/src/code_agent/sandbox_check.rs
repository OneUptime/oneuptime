//! Whether the sandbox for the commands of code fixes is there: the container engine itself is
//! asked as the Runner starts, and a heartbeat says what it answered. Node: `verify` and
//! `getCapabilityReport` of `packages/Runner/Sandbox/RunnerSandboxDriver.ts`.

use super::sandbox::engine_command;
use super::{
    BoxedFuture, RunnerSandboxDriver, SandboxRuntimeMode, UNSANDBOXED_GLOBAL_RUNNER_REFUSAL,
};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Stdio;
use std::time::Duration;
use tokio::time::timeout;

/// How long the engine may take to answer (Node's `SANDBOX_VERIFY_TIMEOUT_MS`).
const ENGINE_ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// How much is kept of what an engine says when it fails.
const MAX_ENGINE_ERROR_CHARS: usize = 500;

/// What asking for the sandbox showed (Node's `SandboxVerificationResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxVerification {
    /// Whether the commands of code fixes can run where the settings say.
    pub verified: bool,
    pub mode: SandboxRuntimeMode,
    /// Whether they are kept apart from the host.
    pub is_isolated: bool,
    pub engine_binary: Option<String>,
    pub engine_version: Option<String>,
    pub oci_runtime: Option<String>,
    pub checked_at: String,
    /// Why they cannot run there, or that they run on the host.
    pub reason: Option<String>,
}

impl RunnerSandboxDriver {
    /// The driver with what [`Self::verify`] found.
    pub fn with_verification(mut self, verification: Option<SandboxVerification>) -> Self {
        self.verification = verification;
        self
    }

    /// Asks the container engine whether it is there with the runtime the settings need.
    pub fn verify(&self) -> BoxedFuture<'_, SandboxVerification> {
        Box::pin(self.ask_for_sandbox())
    }

    async fn ask_for_sandbox(&self) -> SandboxVerification {
        let runtime = self.config.runtime().map(str::to_string);
        let mut found = SandboxVerification {
            verified: false,
            mode: self.config.mode,
            is_isolated: false,
            engine_binary: self.engine(),
            engine_version: None,
            oci_runtime: runtime.clone(),
            checked_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            reason: None,
        };
        // Host mode has no engine to ask.
        let Some(engine) = self.engine() else {
            found.verified = !self.config.require_isolated_sandbox;
            found.reason = Some(if found.verified {
                "host (self-hosted project runner)".to_string()
            } else {
                UNSANDBOXED_GLOBAL_RUNNER_REFUSAL.to_string()
            });
            return found;
        };
        let problems = self.config.problems();
        if !problems.is_empty() {
            found.reason = Some(problems.join(" "));
            return found;
        }
        let info = match ask_engine(&engine).await {
            Ok(info) => info,
            Err(why) => {
                found.reason = Some(format!(
                    "The container engine {engine:?} is not available: {why}"
                ));
                return found;
            }
        };
        found.engine_version = info.version;
        if let Some(missing) = runtime.filter(|runtime| {
            !info
                .runtimes
                .iter()
                .any(|known| known.eq_ignore_ascii_case(runtime))
        }) {
            found.reason = Some(format!(
                "The container engine {engine:?} has no runtime {missing:?}. Install it and tell \
                 the engine of it, or name another in ONEUPTIME_RUNNER_SANDBOX_RUNTIME."
            ));
            return found;
        }
        found.verified = true;
        found.is_isolated = true;
        found
    }

    /// Whether the engine answered that the commands of code fixes can be kept apart here.
    fn is_verified_isolated(&self) -> bool {
        self.verification
            .as_ref()
            .is_some_and(|found| found.verified && found.is_isolated)
    }

    /// Whether the commands of code fixes run here: on a global Runner, where they must be
    /// kept apart, only once the engine answered that they can be.
    pub fn can_run_commands(&self) -> bool {
        !self.config.require_isolated_sandbox || self.is_verified_isolated()
    }

    /// Node's `RunnerSandboxCapabilityReport`, which a heartbeat carries under
    /// `hostInfo[RUNNER_SANDBOX_HOST_INFO_KEY]`.
    pub fn capability_report(&self) -> Value {
        let mode = self.config.mode;
        let is_usable = mode.is_isolated() && self.config.problems().is_empty();
        let verified = self.is_verified_isolated();
        json!({
            "mode": mode,
            "isIsolated": is_usable,
            "verified": verified,
            "canRunCodeFixCommandsOnGlobalRunner": is_usable && verified,
            "posture": {
                "mode": mode,
                "isIsolated": is_usable,
                "readOnlyRootfs": is_usable,
                "ephemeralWorkspaceOnly": is_usable,
                "nonRootUser": is_usable,
                "droppedCapabilities": is_usable,
                "noNewPrivileges": is_usable,
                "pidsLimited": is_usable,
                "cpuLimited": is_usable,
                "memoryLimited": is_usable,
                "tmpfsLimited": is_usable,
                "networkIsolatedByDefault": is_usable,
                "allowlistedEgressConfigured": is_usable && self.config.setup_network().is_some(),
                "ociRuntime": self.config.runtime(),
                "image": mode.is_isolated().then_some(&self.config.image),
                "user": mode.is_isolated().then_some(&self.config.user),
            },
            "verification": self.verification,
        })
    }
}

/// What a container engine says of itself.
#[derive(Debug, Default)]
struct EngineInfo {
    version: Option<String>,
    runtimes: Vec<String>,
    /// Whether only the engine's client answered, without the server that runs containers.
    is_client_alone: bool,
}

/// Asks the engine about itself, which it can answer only when it is ready to run containers.
async fn ask_engine(engine: &str) -> Result<EngineInfo, String> {
    let mut command = engine_command(engine);
    command
        .args(["info", "--format", "{{json .}}"])
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let answer = match timeout(ENGINE_ANSWER_TIMEOUT, command.output()).await {
        Err(_) => {
            return Err(format!(
                "it did not answer within {} seconds.",
                ENGINE_ANSWER_TIMEOUT.as_secs()
            ))
        }
        Ok(Err(err)) => return Err(format!("{err}.")),
        Ok(Ok(answer)) => answer,
    };
    let info = EngineInfo::read(&String::from_utf8_lossy(&answer.stdout));
    if answer.status.success() && !info.is_client_alone {
        return Ok(info);
    }
    let said: String = String::from_utf8_lossy(&answer.stderr)
        .trim()
        .chars()
        .take(MAX_ENGINE_ERROR_CHARS)
        .collect();
    Err(if !said.is_empty() {
        said
    } else if answer.status.success() {
        "its server did not answer.".to_string()
    } else {
        format!("asked about itself, it ended with {}.", answer.status)
    })
}

impl EngineInfo {
    /// Reads Docker's answer, Podman's, or the plain text of an engine that knows no format.
    fn read(answer: &str) -> Self {
        let Ok(info) = serde_json::from_str::<Value>(answer) else {
            let after = |label: &str| {
                answer
                    .lines()
                    .find_map(|line| line.trim().strip_prefix(label))
                    .map(str::trim)
            };
            return Self {
                version: after("Server Version:").map(str::to_string),
                runtimes: after("Runtimes:")
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_string)
                    .collect(),
                is_client_alone: false,
            };
        };
        let docker = info["ServerVersion"].as_str();
        let runtimes = info["Runtimes"].as_object();
        Self {
            version: docker
                .or(info["version"]["Version"].as_str())
                .filter(|version| !version.is_empty())
                .map(str::to_string),
            runtimes: runtimes
                .into_iter()
                .flat_map(|known| known.keys().cloned())
                .chain(
                    info["host"]["ociRuntime"]["name"]
                        .as_str()
                        .map(str::to_string),
                )
                .collect(),
            is_client_alone: docker == Some(""),
        }
    }
}
