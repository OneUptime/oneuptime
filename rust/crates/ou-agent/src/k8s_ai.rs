//! The AI agent of a Kubernetes cluster (Node's `agents/KubernetesAIAgent`): what it lets
//! OneUptime AI do, and how it runs a kubectl command.
//!
//! - It uses the ServiceAccount of its own pod and refuses a job that carries a credential.
//! - Each command gets a private directory with a kubeconfig that names the mounted token and
//!   CA, an environment of its own, and a bounded `[stdout]`/`[stderr]` output (1 MB, of which
//!   the last 8 kB are stderr's), sent with the credentials in it masked.
//!
//! What it does with OneUptime is in [`agent`].

mod agent;
mod settings;

use self::settings::{
    say_posture, switch_warnings, ChartSettings, ALLOW_NODE_OPERATIONS_ENV, ALLOW_WRITES_ENV,
    CHART_VERSION_ENV,
};
use crate::ai_agent::jobs::JobReport;
use crate::ai_agent::status::stay_misconfigured;
use crate::ai_agent::RegistrationPace;
use crate::config::{parse_csv_list, resolve_ingestion_key};
use crate::framework::{AgentResult, Collector, CollectorContext};
use crate::kubectl_guard::{
    reword_scope_refusal_for_agent, KubectlArgvGuard, KubectlCommandTier, KubectlPolicy,
    KubectlWriteScope, WriteScopeInput, WriteScopeRefusalCode,
};
use crate::resource_ai::{resolve_agent_ai_settings, AgentAiSettings};
use crate::spawn_sandbox::{
    capture_prepared_in, describe_kill, last_stderr_line, sweep_orphaned_job_dirs_in, JobPaths,
    SandboxCapture, SandboxRequest,
};
use async_trait::async_trait;
use ou_command_redaction::redact_kubectl_output;
use ou_config::EnvSource;
use serde::Serialize;
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(any(test, feature = "testkit"))]
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::watch;
use tracing::{info, warn};

/// Wire prefix for Kubernetes AI agent ingress routes.
pub const K8S_AI_INGEST_PATH: &str = "/kubernetes-ai-agent-ingest";

/// Maximum combined formatted output bytes returned for a kubectl job (1 MiB).
pub const MAX_OUTPUT_BYTES: usize = 1_000_000;

/// Reserved tail budget for stderr so kubectl's final error line is never truncated by stdout.
pub const STDERR_MAX_BYTES: usize = 8_000;

/// A claim's long-poll wait when `ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS` is unset or not a
/// whole number, and the most it may be: under the 60-second read timeout of OneUptime's
/// nginx and the usual load balancers, and the longest OneUptime holds a claim.
const DEFAULT_CLAIM_WAIT_SECONDS: u64 = 25;
const MAX_CLAIM_WAIT_SECONDS: u64 = 25;

/// Default job lease-renewal heartbeat interval while a command runs (10s for a 30s lease).
pub const DEFAULT_JOB_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// Parent directory name under temp dir for ephemeral kubeconfig sandboxes.
pub const JOB_DIR_PARENT_NAME: &str = "oneuptime-kubectl";

const CREDENTIAL_FIELDS: &[&str] = &[
    "credential",
    "credentialId",
    "kubernetesCredential",
    "kubernetesCredentialId",
];

const PAYLOAD_CREDENTIAL_FIELDS: &[&str] = &[
    "credential",
    "credentialId",
    "kubernetesCredential",
    "kubernetesCredentialId",
    "apiServerUrl",
    "token",
    "caCertificate",
    "kubeconfig",
];

const VALID_AI_ORIGINS: &[&str] = &["AiInvestigation", "AiAutoRemediation", "AiRemediation"];

const REFUSED_PREFIX: &str = "Refused by the Kubernetes AI agent";

/// Mounted ServiceAccount file paths.
#[derive(Debug, Clone)]
pub struct ServiceAccountPaths {
    /// Bearer token path (`/var/run/secrets/kubernetes.io/serviceaccount/token`).
    pub token: PathBuf,
    /// CA bundle path (`/var/run/secrets/kubernetes.io/serviceaccount/ca.crt`).
    pub ca: PathBuf,
    /// Namespace file path (`/var/run/secrets/kubernetes.io/serviceaccount/namespace`).
    pub namespace: PathBuf,
}

impl Default for ServiceAccountPaths {
    fn default() -> Self {
        let base = PathBuf::from("/var/run/secrets/kubernetes.io/serviceaccount");
        Self {
            token: base.join("token"),
            ca: base.join("ca.crt"),
            namespace: base.join("namespace"),
        }
    }
}

/// Kubernetes AI agent posture reported on `/register` and `/heartbeat`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct K8sAgentPosture {
    /// Cluster identifier.
    pub cluster_identifier: String,
    /// Whether API server host/port + mounted SA token are present.
    pub in_cluster: bool,
    /// Whether cluster writes are enabled.
    pub allow_writes: bool,
    /// Whether node operations are enabled (only true when `allow_writes` is also true).
    pub allow_node_operations: bool,
    /// Allowed write namespaces (empty = cluster-wide).
    pub write_namespaces: Vec<String>,
    /// Agent's own pod namespace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pod_namespace: Option<String>,
    /// Optional detected `kubectl` client version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubectl_version: Option<String>,
    /// Optional Helm chart version (`ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_chart_version: Option<String>,
    /// What the chart lets OneUptime AI do here, or the agent's defaults when it names neither
    /// setting.
    pub ai_settings: AgentAiSettings,
}

/// Claimed job parsed from `/claim-next-job`.
#[derive(Debug, Clone)]
pub struct ClaimedK8sJob {
    /// Job ID.
    pub job_id: String,
    /// Origin (`AiInvestigation` / `AiAutoRemediation`).
    pub origin: String,
    /// Step type (must be `"Kubectl"`).
    pub step_type: String,
    /// Clamped timeout in milliseconds.
    pub timeout_ms: u64,
    /// Inner payload JSON object.
    pub payload: Map<String, Value>,
    /// Full raw job object (checked for forbidden credential fields).
    pub raw: Map<String, Value>,
}

/// Parses a claimed job object from `/claim-next-job` response body.
pub fn parse_claimed_k8s_job(raw: &Value) -> Option<ClaimedK8sJob> {
    let obj = raw.as_object()?;
    let job_id = obj
        .get("jobId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let origin = obj
        .get("origin")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let step_type = obj
        .get("stepType")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let timeout_ms = obj
        .get("timeoutInMs")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .map_or(30_000, |v| v.min(120_000));
    let payload = obj
        .get("payload")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    Some(ClaimedK8sJob {
        job_id,
        origin,
        step_type,
        timeout_ms,
        payload,
        raw: obj.clone(),
    })
}

fn is_field_present(map: &Map<String, Value>, key: &str) -> bool {
    match map.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Validates step type, AI origin, and refuses any job carrying Kubernetes credentials.
pub fn get_k8s_job_refusal(job: &ClaimedK8sJob) -> Option<String> {
    if job.step_type != "Kubectl" {
        return Some(format!(
            "{REFUSED_PREFIX}: it only runs kubectl commands, and this job is a \"{}\" step.",
            if job.step_type.is_empty() {
                "(unknown)"
            } else {
                &job.step_type
            }
        ));
    }
    if !VALID_AI_ORIGINS.contains(&job.origin.as_str()) {
        return Some(format!(
            "{REFUSED_PREFIX}: it only runs commands for OneUptime AI investigations and fixes, and this job came from \"{}\".",
            if job.origin.is_empty() { "(unknown)" } else { &job.origin }
        ));
    }
    let carries_cred = CREDENTIAL_FIELDS
        .iter()
        .any(|k| is_field_present(&job.raw, k))
        || PAYLOAD_CREDENTIAL_FIELDS
            .iter()
            .any(|k| is_field_present(&job.payload, k));
    if carries_cred {
        return Some(format!(
            "{REFUSED_PREFIX}: the job carries a Kubernetes credential, but this agent only uses its own ServiceAccount."
        ));
    }
    None
}

/// Computes `--request-timeout` headroom strictly below `timeout_ms`.
pub fn compute_request_timeout_ms(timeout_ms: u64) -> u64 {
    let with_headroom = timeout_ms
        .saturating_sub(3_000)
        .min((timeout_ms.saturating_mul(80)) / 100);
    with_headroom.max(timeout_ms / 2).max(100)
}

/// Formats `--request-timeout` as a Go duration (`"24s"` or `"500ms"`).
pub fn format_request_timeout(ms: u64) -> String {
    if ms >= 2_000 {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

/// Replaces NUL bytes (`\0`) with `\u{FFFD}` and formats `[stdout]`/`[stderr]` within `max_output_bytes`.
pub fn format_kubectl_output(stdout: &str, stderr: &str, max_output_bytes: usize) -> String {
    format_streams(stdout, (stderr, false), max_output_bytes)
}

/// The same, for a stderr of which only the end is there when its flag says so.
fn format_streams(
    stdout: &str,
    (stderr, is_stderr_cut): (&str, bool),
    max_output_bytes: usize,
) -> String {
    let clean_stdout = ou_wire::storable_text(stdout);
    let clean_stderr = ou_wire::storable_text(stderr);

    let (stderr_trimmed, stderr_cut) = if clean_stderr.len() > STDERR_MAX_BYTES {
        let mut start = clean_stderr.len() - STDERR_MAX_BYTES;
        while start < clean_stderr.len() && !clean_stderr.is_char_boundary(start) {
            start += 1;
        }
        (&clean_stderr[start..], true)
    } else {
        (clean_stderr.as_ref(), is_stderr_cut)
    };

    let stderr_section = if stderr_trimmed.is_empty() {
        String::new()
    } else if stderr_cut {
        format!("[stderr]\n... [earlier stderr truncated]\n{stderr_trimmed}")
    } else {
        format!("[stderr]\n{stderr_trimmed}")
    };

    let stdout_section = if clean_stdout.is_empty() {
        String::new()
    } else {
        let overhead =
            stderr_section.len() + usize::from(!stderr_section.is_empty()) + "[stdout]\n".len();
        let budget = max_output_bytes.saturating_sub(overhead);
        if clean_stdout.len() > budget {
            let mut end = budget;
            while end > 0 && !clean_stdout.is_char_boundary(end) {
                end -= 1;
            }
            let head = &clean_stdout[..end];
            let suffix = if stderr_section.is_empty() {
                ""
            } else {
                "; stderr follows"
            };
            format!(
                "[stdout]\n{head}\n... [output truncated: stdout cut at {} bytes{suffix}]",
                head.len()
            )
        } else {
            format!("[stdout]\n{clean_stdout}")
        }
    };

    match (stdout_section.is_empty(), stderr_section.is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout_section,
        (true, false) => stderr_section,
        (false, false) => format!("{stdout_section}\n{stderr_section}"),
    }
}

/// Builds an explicit in-cluster kubeconfig YAML referencing the mounted ServiceAccount
/// token and CA by path (never copying bearer token bytes).
pub fn build_in_cluster_kubeconfig(
    api_host: &str,
    api_port: &str,
    namespace: Option<&str>,
    sa: &ServiceAccountPaths,
) -> String {
    let host = if api_host.contains(':') && !api_host.starts_with('[') {
        format!("[{api_host}]")
    } else {
        api_host.to_string()
    };
    let server = format!("https://{host}:{api_port}");
    let mut lines = vec![
        "apiVersion: v1".to_string(),
        "kind: Config".to_string(),
        "clusters:".to_string(),
        "- name: in-cluster".to_string(),
        "  cluster:".to_string(),
        format!(
            "    server: {}",
            serde_json::to_string(&server).unwrap_or_default()
        ),
        format!(
            "    certificate-authority: {}",
            serde_json::to_string(&sa.ca.to_string_lossy()).unwrap_or_default()
        ),
        "users:".to_string(),
        "- name: in-cluster".to_string(),
        "  user:".to_string(),
        format!(
            "    tokenFile: {}",
            serde_json::to_string(&sa.token.to_string_lossy()).unwrap_or_default()
        ),
        "contexts:".to_string(),
        "- name: in-cluster".to_string(),
        "  context:".to_string(),
        "    cluster: in-cluster".to_string(),
        "    user: in-cluster".to_string(),
    ];
    if let Some(ns) = namespace.filter(|s| !s.is_empty()) {
        lines.push(format!(
            "    namespace: {}",
            serde_json::to_string(ns).unwrap_or_default()
        ));
    }
    lines.push("current-context: in-cluster".to_string());
    format!("{}\n", lines.join("\n"))
}

/// Why an agent runs no command that changes the cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WritesOff {
    /// Its configuration turns AI fixes off.
    ByFixes,
    /// Its write switch is not on: what it says, if anything.
    BySwitch(Option<String>),
}

impl WritesOff {
    /// What `command` is answered (`describeWritesRefused`).
    fn refusal(&self, command: &str) -> String {
        let switch = match self {
            Self::ByFixes => return format!("{REFUSED_PREFIX}: \"{command}\" changes the cluster, and AI fixes are off in this agent's configuration (ONEUPTIME_AI_FIXES=off). To let OneUptime AI apply fixes, upgrade the Kubernetes agent chart with --set aiAgent.fixes=ask-for-approval (or automatic, or bypass-approval)."),
            Self::BySwitch(Some(setting)) => format!("{ALLOW_WRITES_ENV}=\"{setting}\""),
            Self::BySwitch(None) => format!("{ALLOW_WRITES_ENV} is not set"),
        };
        format!("{REFUSED_PREFIX}: \"{command}\" changes the cluster, and this agent was installed read-only ({switch}). To let OneUptime AI apply fixes, upgrade the Kubernetes agent chart with --set aiAgent.fixes=ask-for-approval.")
    }
}

/// Sandboxed `kubectl` executor enforcing guard + policy + write scope + ephemeral `0600` kubeconfig.
#[derive(Debug, Clone)]
pub struct KubectlExecutor {
    /// Cluster name this agent serves.
    pub cluster_name: String,
    /// Why it runs no command that changes the cluster; none when it does.
    pub writes_off: Option<WritesOff>,
    /// Whether node operations are allowed.
    pub allow_node_operations: bool,
    /// Lowercased write namespace allowlist.
    pub write_namespaces: Vec<String>,
    /// Agent's own pod namespace.
    pub pod_namespace: Option<String>,
    /// In-cluster API server `(host, port)`.
    pub api_server: Option<(String, String)>,
    /// ServiceAccount file paths.
    pub service_account: ServiceAccountPaths,
    /// Path/name of `kubectl` binary (defaults to `"kubectl"`).
    pub kubectl_binary: String,
    /// Base temp directory for ephemeral `0700` job sandboxes.
    pub tmp_dir: PathBuf,
    /// `PATH` handed to `kubectl`.
    pub spawn_path: String,
}

/// A job that every gate let through.
struct AllowedJob<'a> {
    args: Vec<String>,
    /// Whether it asks for a change of the cluster.
    is_change: bool,
    /// The in-cluster API server, which is set.
    api_server: &'a (String, String),
}

impl KubectlExecutor {
    /// Validates every gate (`KubectlArgvGuard`, `KubectlPolicy`, origin/writes,
    /// `KubectlWriteScope`, cluster identifier, and mounted ServiceAccount) before execution.
    pub fn validate_job(&self, job: &ClaimedK8sJob) -> Result<Vec<String>, String> {
        self.checked_job(job).map(|allowed| allowed.args)
    }

    /// [`Self::validate_job`], with what the gates found out about the job.
    fn checked_job(&self, job: &ClaimedK8sJob) -> Result<AllowedJob<'_>, String> {
        if let Some(refusal) = get_k8s_job_refusal(job) {
            return Err(refusal);
        }
        let raw_args = job
            .payload
            .get("args")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| {
                format!("{REFUSED_PREFIX}: the job arrived without a kubectl command to run.")
            })?;
        let mut args = Vec::with_capacity(raw_args.len());
        for item in raw_args {
            let s = item.as_str().ok_or_else(|| {
                format!("{REFUSED_PREFIX}: kubectl argv must contain strings only.")
            })?;
            args.push(s.to_string());
        }
        if let Some(guard_reason) = KubectlArgvGuard::get_refusal_reason(&args) {
            return Err(format!("{REFUSED_PREFIX}: {guard_reason}."));
        }
        let policy = KubectlPolicy::evaluate_args(&args);
        if policy.tier == KubectlCommandTier::Denied {
            return Err(format!("{REFUSED_PREFIX}: {}.", policy.reason));
        }
        if job.origin == "AiInvestigation" && policy.tier != KubectlCommandTier::Read {
            return Err(format!(
                "{REFUSED_PREFIX}: an investigation may only run read-only kubectl, and \"{}\" is {}.",
                policy.display_command,
                policy.tier.as_str()
            ));
        }
        if let Some(off) = &self.writes_off {
            if policy.tier != KubectlCommandTier::Read {
                return Err(off.refusal(&policy.display_command));
            }
        }
        if let Some(scope_err) = KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &policy,
            write_namespaces: &self.write_namespaces,
            pod_namespace: self.pod_namespace.as_deref(),
            allow_node_operations: self.allow_node_operations,
            uses_credential: false,
        }) {
            if scope_err.code == WriteScopeRefusalCode::NodeOperations {
                let what = match scope_err.uncertainty.as_deref() {
                    None => format!(
                        "\"{}\" is a node operation (cordon, uncordon, drain, taint, or a change to a Node object)",
                        policy.display_command
                    ),
                    Some(uncertainty) => format!(
                        "this agent cannot tell for certain whether \"{}\" changes a node ({uncertainty})",
                        policy.display_command
                    ),
                };
                return Err(format!(
                    "{REFUSED_PREFIX}: {what}, and node operations are off for this agent. To allow them, upgrade the Kubernetes agent chart with --set aiAgent.remediation.nodeOperations=true; other fixes are unaffected."
                ));
            }
            return Err(format!(
                "{REFUSED_PREFIX}: {}",
                reword_scope_refusal_for_agent(&scope_err.reason)
            ));
        }
        let job_cluster = [
            "clusterIdentifier",
            "kubernetesClusterIdentifier",
            "clusterName",
        ]
        .iter()
        .find_map(|k| job.payload.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("");
        if job_cluster.is_empty() || !job_cluster.eq_ignore_ascii_case(self.cluster_name.trim()) {
            return Err(format!(
                "{REFUSED_PREFIX}: this command is for cluster \"{}\", but this agent serves \"{}\".",
                if job_cluster.is_empty() { "(not specified)" } else { job_cluster },
                self.cluster_name
            ));
        }
        let Some(api_server) = self.api_server.as_ref() else {
            return Err(format!(
                "{REFUSED_PREFIX}: KUBERNETES_SERVICE_HOST / KUBERNETES_SERVICE_PORT are not set."
            ));
        };
        if !self.service_account.token.is_file() || !self.service_account.ca.is_file() {
            return Err(format!(
                "{REFUSED_PREFIX}: ServiceAccount token or CA is not mounted in this pod."
            ));
        }
        Ok(AllowedJob {
            args,
            is_change: policy.tier != KubectlCommandTier::Read,
            api_server,
        })
    }

    /// Probes `kubectl version --client -o json` to populate `posture.kubectl_version`.
    pub async fn probe_kubectl_version(&self) -> Option<String> {
        let out = tokio::time::timeout(
            Duration::from_secs(5),
            Command::new(&self.kubectl_binary)
                .args(["version", "--client", "-o", "json"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !out.status.success() {
            return None;
        }
        let val: Value = serde_json::from_slice(&out.stdout).ok()?;
        val.pointer("/clientVersion/gitVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    }

    /// Runs the kubectl command of `job` once every gate has let it through.
    pub(crate) async fn execute(&self, job: &ClaimedK8sJob) -> JobReport {
        match self.checked_job(job) {
            Ok(allowed) => {
                let timeout = Duration::from_millis(job.timeout_ms);
                self.run(&allowed, timeout).await
            }
            Err(refusal) => JobReport::never_started(refusal),
        }
    }

    /// Runs kubectl with these arguments in a private directory, which also holds the
    /// kubeconfig that names the cluster and the pod's own ServiceAccount.
    async fn run(&self, allowed: &AllowedJob<'_>, timeout: Duration) -> JobReport {
        let args = &allowed.args;
        let request = SandboxRequest {
            binary: self.kubectl_binary.clone(),
            args: Vec::new(),
            private_dirs: vec!["cache".to_string()],
            timeout,
            max_output_bytes: MAX_OUTPUT_BYTES,
        };
        let parent = self.tmp_dir.join(JOB_DIR_PARENT_NAME);
        let captured = capture_prepared_in(&parent, &request, |paths| {
            let kubeconfig = self.write_kubeconfig(paths, allowed.api_server)?;
            let mut all = vec!["--kubeconfig".to_string(), kubeconfig.clone()];
            if !names_a_request_timeout(args) {
                let bound = compute_request_timeout_ms(millis(timeout));
                all.push(format!(
                    "--request-timeout={}",
                    format_request_timeout(bound)
                ));
            }
            all.extend_from_slice(args);
            Ok((all, self.command_environment(paths, kubeconfig)))
        });
        report_of(captured.await, timeout, allowed.is_change)
    }

    /// The kubeconfig of one command, which only the agent's own user may read.
    fn write_kubeconfig(
        &self,
        paths: &JobPaths<'_>,
        (host, port): &(String, String),
    ) -> io::Result<String> {
        let path = paths.job.path().join("config");
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let namespace = self.pod_namespace.as_deref();
        let config = build_in_cluster_kubeconfig(host, port, namespace, &self.service_account);
        options.open(&path)?.write_all(config.as_bytes())?;
        Ok(path.to_string_lossy().into_owned())
    }

    /// All of the environment kubectl gets.
    fn command_environment(
        &self,
        paths: &JobPaths<'_>,
        kubeconfig: String,
    ) -> Vec<(String, String)> {
        let home = paths.job.home().to_string_lossy().into_owned();
        let cache = paths.private_dir("cache").unwrap_or(paths.job.home());
        let cache = cache.to_string_lossy().into_owned();
        [
            ("PATH", self.spawn_path.clone()),
            ("HOME", home),
            ("KUBECACHEDIR", cache),
            ("KUBERC", "off".to_string()),
            ("KUBECTL_KUBERC", "false".to_string()),
            ("KUBECONFIG", kubeconfig),
        ]
        .map(|(name, value)| (name.to_string(), value))
        .to_vec()
    }

    /// Removes the directories of commands a former life of the agent left behind.
    pub(crate) fn sweep_orphaned_job_dirs(&self) -> usize {
        sweep_orphaned_job_dirs_in(&self.tmp_dir.join(JOB_DIR_PARENT_NAME))
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// Whether the command sets a bound of its own to how long kubectl waits for an answer.
fn names_a_request_timeout(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let flag = arg.replace('_', "-");
        flag == "--request-timeout" || flag.starts_with("--request-timeout=")
    })
}

/// What kubectl did, as OneUptime stores it: what it printed with the credentials masked, which
/// OneUptime does once more. A command that was cut off begins with "Killed (", by which
/// OneUptime knows that it ran.
fn report_of(captured: SandboxCapture, timeout: Duration, is_change: bool) -> JobReport {
    if let Some(problem) = captured.setup_error {
        return JobReport::never_started(format!(
            "Could not prepare a private directory for kubectl: {problem}"
        ));
    }
    if let Some((is_missing, problem)) = captured.spawn_error {
        return JobReport::never_started(if is_missing {
            "kubectl is not installed in this container. Use the oneuptime/agent image, which includes it.".to_string()
        } else {
            format!("Could not start kubectl: {problem}")
        });
    }
    let (stdout, stderr) = (&captured.stdout, &captured.stderr);
    let output = format_streams(
        stdout,
        (stderr, captured.stderr_truncated),
        MAX_OUTPUT_BYTES,
    );
    let output = redact_kubectl_output(&output).text;
    let error_message = if captured.timed_out {
        let has_printed = !stdout.trim().is_empty() || !stderr.trim().is_empty();
        let killed = describe_kill(timeout);
        // Stopping kubectl takes nothing back of what it asked the cluster for.
        Some(if is_change {
            format!("{killed}. The change may already have reached the cluster, which goes on with it when kubectl is gone: read with kubectl get what the command changes before running it again.")
        } else if has_printed {
            killed
        } else {
            format!("{killed}: kubectl produced no output at all, so the in-cluster Kubernetes API server is probably unreachable from this agent. Check network policies that apply to the agent's pod.")
        })
    } else if captured.signaled {
        Some("Killed (by a signal): kubectl did not come to its end.".to_string())
    } else if captured.exit_code == Some(0) {
        None
    } else {
        let code = captured.exit_code;
        let code = code.map_or_else(|| "?".to_string(), |code| code.to_string());
        let reason = redact_kubectl_output(&last_stderr_line(stderr)).text;
        let reason = Some(reason).filter(|reason| !reason.is_empty());
        let reason = reason
            .map(|reason| format!(": {reason}"))
            .unwrap_or_default();
        Some(format!("Exit code {code}{reason}"))
    };
    JobReport {
        success: error_message.is_none(),
        output,
        exit_code: captured.exit_code,
        error_message,
    }
}

/// `ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS`, as the TypeScript agent reads it: whole seconds
/// written in digits, at most [`MAX_CLAIM_WAIT_SECONDS`]; `0` turns the wait off; anything
/// else (unset, blank, signed, fractional, words) is [`DEFAULT_CLAIM_WAIT_SECONDS`].
fn parse_claim_wait_seconds(raw: Option<&str>) -> u64 {
    let raw = raw.unwrap_or_default().trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return DEFAULT_CLAIM_WAIT_SECONDS;
    }
    // Digits too many for a u64 are still more than the ceiling.
    raw.parse::<u64>()
        .unwrap_or(u64::MAX)
        .min(MAX_CLAIM_WAIT_SECONDS)
}

/// Resolves the Kubernetes AI agent cluster name (`ONEUPTIME_KUBERNETES_CLUSTER_NAME`
/// first, then `CLUSTER_NAME`).
pub fn resolve_k8s_cluster_name(env: &EnvSource) -> Option<String> {
    env.get_non_empty("ONEUPTIME_KUBERNETES_CLUSTER_NAME")
        .or_else(|| env.get_non_empty("CLUSTER_NAME"))
}

/// Resolves the Kubernetes AI agent API key (`ONEUPTIME_AI_AGENT_KEY`, then telemetry
/// ingestion keys, then `ONEUPTIME_SERVICE_TOKEN`).
pub fn resolve_k8s_ai_agent_key(env: &EnvSource) -> Option<String> {
    env.get_non_empty("ONEUPTIME_AI_AGENT_KEY")
        .or_else(|| resolve_ingestion_key(env))
        .or_else(|| env.get_non_empty("ONEUPTIME_SERVICE_TOKEN"))
}

fn parse_interval_ms(env: &EnvSource, key: &str, default_ms: u64, min_ms: u64) -> Duration {
    let ms = env
        .get_non_empty(key)
        .and_then(|s| s.parse::<u64>().ok())
        .map_or(default_ms, |v| v.max(min_ms));
    Duration::from_millis(ms)
}

/// Native Kubernetes AI Agent collector (`--collector=k8s-ai`).
#[derive(Debug)]
pub struct K8sAiCollector {
    poll_interval_override: Option<Duration>,
    heartbeat_interval_override: Option<Duration>,
    renew_every: Duration,
    registration: RegistrationPace,
    service_account_override: Option<ServiceAccountPaths>,
    kubectl_binary_override: Option<String>,
    /// Where the commands' private job directories go, and are swept from (a test's own, so
    /// one test's start-up sweep never removes another's running job).
    job_dir_tmp_override: Option<PathBuf>,
}

impl Default for K8sAiCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl K8sAiCollector {
    /// Creates a `K8sAiCollector` using Node's env-driven intervals (3s poll min 1s, 30s heartbeat min 5s, 10s job lease renewal).
    pub fn new() -> Self {
        Self {
            poll_interval_override: None,
            heartbeat_interval_override: None,
            renew_every: DEFAULT_JOB_HEARTBEAT_INTERVAL,
            registration: RegistrationPace::default(),
            service_account_override: None,
            kubectl_binary_override: None,
            job_dir_tmp_override: None,
        }
    }

    /// Configures test seams (custom intervals, ServiceAccount paths, and kubectl binary).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_test_overrides(
        mut self,
        poll_interval: Duration,
        heartbeat_interval: Duration,
        sa: ServiceAccountPaths,
        kubectl_binary: impl Into<String>,
    ) -> Self {
        self.poll_interval_override = Some(poll_interval);
        self.heartbeat_interval_override = Some(heartbeat_interval);
        self.renew_every = poll_interval.max(Duration::from_millis(20));
        self.registration = RegistrationPace {
            first_retry: poll_interval,
            retry: poll_interval,
            waiting: poll_interval,
            refused: poll_interval,
            ..RegistrationPace::default()
        };
        // A test's own temporary directory holds its jobs: the collector sweeps the job
        // directories it finds at start-up and shutdown, and another test's would be among them.
        self.job_dir_tmp_override = sa.token.parent().map(Path::to_path_buf);
        self.service_account_override = Some(sa);
        self.kubectl_binary_override = Some(kubectl_binary.into());
        self
    }

    fn resolve_pod_namespace(env: &EnvSource, sa: &ServiceAccountPaths) -> Option<String> {
        env.get_non_empty("ONEUPTIME_AI_AGENT_POD_NAMESPACE")
            .or_else(|| env.get_non_empty("ONEUPTIME_RUNNER_POD_NAMESPACE"))
            .or_else(|| fs::read_to_string(&sa.namespace).ok())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
    }

    async fn build_executor_and_posture(
        &self,
        env: &EnvSource,
        cluster_name: &str,
    ) -> (KubectlExecutor, K8sAgentPosture) {
        let sa = self.service_account_override.clone().unwrap_or_default();
        let api_server = match (
            env.get_non_empty("KUBERNETES_SERVICE_HOST"),
            env.get_non_empty("KUBERNETES_SERVICE_PORT"),
        ) {
            (Some(h), Some(p)) => Some((h, p)),
            _ => None,
        };
        let switch = env.get(ALLOW_WRITES_ENV).filter(|v| !v.trim().is_empty());
        let is_switched_on = switch.is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        // With fixes off the agent refuses every write itself, whatever its switch says.
        let ai = resolve_agent_ai_settings(env, is_switched_on, ALLOW_WRITES_ENV);
        for warning in switch_warnings(env).chain(ai.warnings) {
            warn!("{warning}");
        }
        let writes_off = match (is_switched_on, ai.allow_writes) {
            (_, true) => None,
            (true, false) => Some(WritesOff::ByFixes),
            (false, false) => Some(WritesOff::BySwitch(switch.map(str::to_string))),
        };
        let allow_node_ops = ai.allow_writes
            && env
                .get_non_empty(ALLOW_NODE_OPERATIONS_ENV)
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let write_namespaces: Vec<String> = env
            .get_non_empty("ONEUPTIME_KUBECTL_WRITE_NAMESPACES")
            .map(|s| {
                parse_csv_list(&s)
                    .into_iter()
                    .map(|n| n.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let pod_namespace = Self::resolve_pod_namespace(env, &sa);

        let executor = KubectlExecutor {
            cluster_name: cluster_name.to_string(),
            writes_off,
            allow_node_operations: allow_node_ops,
            write_namespaces: write_namespaces.clone(),
            pod_namespace: pod_namespace.clone(),
            api_server: api_server.clone(),
            service_account: sa.clone(),
            kubectl_binary: self
                .kubectl_binary_override
                .as_deref()
                .unwrap_or("kubectl")
                .to_string(),
            tmp_dir: self
                .job_dir_tmp_override
                .clone()
                .unwrap_or_else(std::env::temp_dir),
            spawn_path: env
                .get_non_empty("PATH")
                .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".to_string()),
        };
        let swept = executor.sweep_orphaned_job_dirs();
        if swept > 0 {
            info!(swept, "removed job directories an earlier run left behind");
        }
        let kubectl_version = executor.probe_kubectl_version().await;
        let posture = K8sAgentPosture {
            cluster_identifier: cluster_name.to_string(),
            in_cluster: api_server.is_some() && sa.token.is_file(),
            allow_writes: ai.allow_writes,
            allow_node_operations: allow_node_ops,
            write_namespaces,
            pod_namespace,
            kubectl_version,
            agent_chart_version: env.get_non_empty(CHART_VERSION_ENV),
            ai_settings: ai.settings,
        };
        (executor, posture)
    }
}

#[async_trait]
impl Collector for K8sAiCollector {
    fn name(&self) -> &'static str {
        "k8s-ai"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let chart = ChartSettings::of(&ctx.env);
        chart.introduce(&ctx.env, &ctx.config.agent_version, &ctx.health);
        let problems = chart.problems();
        if !problems.is_empty() {
            let (agent, why) = (
                "Kubernetes AI agent",
                "so the chart's rollout does not fail",
            );
            stay_misconfigured(agent, why, problems, &ctx.health, &mut shutdown).await;
            return Ok(());
        }
        let poll_interval = self.poll_interval_override.unwrap_or_else(|| {
            parse_interval_ms(&ctx.env, "ONEUPTIME_AI_AGENT_POLL_INTERVAL_MS", 3000, 1000)
        });
        let heartbeat_interval = self.heartbeat_interval_override.unwrap_or_else(|| {
            parse_interval_ms(
                &ctx.env,
                "ONEUPTIME_AI_AGENT_HEARTBEAT_INTERVAL_MS",
                30_000,
                5000,
            )
        });
        let claim_wait_secs =
            parse_claim_wait_seconds(ctx.env.get("ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS"));
        let (executor, posture) = self
            .build_executor_and_posture(&ctx.env, &chart.cluster_name)
            .await;
        say_posture(&posture, &ctx.health);

        let settings = agent::AgentSettings {
            oneuptime_url: chart.oneuptime_url,
            api_key: chart.api_key,
            claim_every: poll_interval,
            claim_wait_seconds: claim_wait_secs,
            heartbeat_every: heartbeat_interval,
            renew_every: self.renew_every,
            registration: self.registration.clone(),
        };
        agent::run(&ctx, settings, executor, posture, shutdown).await
    }
}

#[cfg(test)]
mod tests {
    mod kubectl_runs;
    mod start_up;

    use super::*;
    use crate::ai_agent::ingest::{
        classify_ingest_response, refused_gzipped_body, Ingest, IngestCall, IngestOutcomeKind,
    };
    use crate::ai_agent::pacing::AdaptiveClaimWait;
    use crate::config::{AgentRuntimeConfig, CollectorKind};
    use crate::framework::build_http_client;
    use crate::health::HealthState;
    use crate::otlp::{OtlpExporter, OtlpExporterConfig};
    use crate::test_support::{joined, write_script, LogCapture};
    use axum::http::HeaderMap;
    use axum::routing::post;
    use axum::Router;
    use flate2::read::GzDecoder;
    use parking_lot::Mutex;
    use serde_json::json;
    use std::future::IntoFuture;
    use std::io::Read;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::net::TcpListener;
    use tokio::time::Instant;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Serves `app` on an ephemeral loopback port for the rest of the test.
    async fn serve(app: Router) -> Result<SocketAddr, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(addr)
    }

    /// A kubectl in `dir` that answers `kubectl version --client -o json` as kubectl
    /// v1.37.4 does. A collector probes its kubectl's version before it registers, so a
    /// test that ran the host's kubectl (or found none) would depend on the host.
    fn kubectl_of_version_1_37_4(dir: &Path) -> std::io::Result<String> {
        let kubectl = dir.join("kubectl");
        write_script(
            &kubectl,
            "#!/bin/sh\necho '{\"clientVersion\":{\"gitVersion\":\"v1.37.4\"}}'\n",
        )?;
        Ok(kubectl.to_string_lossy().into_owned())
    }

    /// An executor for cluster `prod-k8s` whose ServiceAccount token and CA exist in `dir`.
    fn executor_in(
        dir: &Path,
        kubectl: &Path,
    ) -> Result<KubectlExecutor, Box<dyn std::error::Error>> {
        let token = dir.join("token");
        let ca = dir.join("ca.crt");
        fs::write(&token, "t")?;
        fs::write(&ca, "c")?;
        Ok(KubectlExecutor {
            cluster_name: "prod-k8s".to_string(),
            writes_off: Some(WritesOff::BySwitch(None)),
            allow_node_operations: false,
            write_namespaces: Vec::new(),
            pod_namespace: None,
            api_server: Some(("10.96.0.1".to_string(), "443".to_string())),
            service_account: ServiceAccountPaths {
                token,
                ca,
                namespace: dir.join("namespace"),
            },
            kubectl_binary: kubectl.to_string_lossy().to_string(),
            tmp_dir: dir.to_path_buf(),
            spawn_path: "/usr/bin:/bin".to_string(),
        })
    }

    #[test]
    fn classify_falls_back_to_the_status_when_the_body_has_no_message() {
        let auth = classify_ingest_response(401, Some("application/json"), "{}", None, None);
        assert_eq!(auth.kind, IngestOutcomeKind::Auth);
        assert_eq!(auth.message, "HTTP 401");
        let other = classify_ingest_response(422, Some("application/json"), "{}", None, None);
        assert_eq!(other.kind, IngestOutcomeKind::Other);
        assert_eq!(other.message, "OneUptime answered HTTP 422");
    }

    #[test]
    fn claimed_jobs_need_a_non_blank_job_id() {
        assert!(
            parse_claimed_k8s_job(&json!({"jobId": "   ", "origin": "AiInvestigation"})).is_none()
        );
        assert!(parse_claimed_k8s_job(&json!({"origin": "AiInvestigation"})).is_none());
        assert!(parse_claimed_k8s_job(&json!(["not", "an", "object"])).is_none());
    }

    #[test]
    fn parse_interval_ms_applies_default_minimum_and_valid_overrides() {
        let env = EnvSource::from_pairs([
            ("TOO_SMALL", "250"),
            ("VALID", "4500"),
            ("BAD", "not-a-number"),
        ]);
        assert_eq!(
            parse_interval_ms(&env, "MISSING", 3000, 1000),
            Duration::from_millis(3000)
        );
        assert_eq!(
            parse_interval_ms(&env, "TOO_SMALL", 3000, 1000),
            Duration::from_millis(1000)
        );
        assert_eq!(
            parse_interval_ms(&env, "VALID", 3000, 1000),
            Duration::from_millis(4500)
        );
        assert_eq!(
            parse_interval_ms(&env, "BAD", 3000, 1000),
            Duration::from_millis(3000)
        );
    }

    #[test]
    fn output_truncation_never_splits_a_multibyte_character() {
        // stderr keeps its last STDERR_MAX_BYTES, nudged forward onto a char boundary.
        let stderr = format!("{}a", "\u{e9}".repeat(STDERR_MAX_BYTES / 2 + 50));
        let out = format_kubectl_output("", &stderr, 100_000);
        let kept = out.rsplit('\n').next().unwrap_or_default();
        assert_eq!(kept.len(), STDERR_MAX_BYTES - 1);
        assert!(kept.ends_with("\u{e9}a"));
        // A 51-byte stdout budget would end inside a two-byte char, so the cut backs off to 50.
        let out = format_kubectl_output(&"\u{e9}".repeat(100), "", "[stdout]\n".len() + 51);
        assert_eq!(
            out,
            format!(
                "[stdout]\n{}\n... [output truncated: stdout cut at 50 bytes]",
                "\u{e9}".repeat(25)
            )
        );
    }

    #[test]
    fn kubeconfig_omits_the_namespace_line_without_a_namespace() {
        let sa = ServiceAccountPaths::default();
        let kc = build_in_cluster_kubeconfig("10.0.0.1", "443", None, &sa);
        assert!(kc.contains("server: \"https://10.0.0.1:443\""));
        assert!(!kc.contains("namespace:"));
        assert!(
            !build_in_cluster_kubeconfig("10.0.0.1", "443", Some(""), &sa).contains("namespace:")
        );
    }

    #[test]
    fn adaptive_wait_ignores_failures_without_a_real_long_poll() {
        let mut w = AdaptiveClaimWait::new(20);
        let now = Instant::now();
        w.note_failed(0, Duration::from_secs(30), now);
        w.note_failed(20, Duration::from_secs(2), now);
        assert_eq!(w.next_wait_seconds(now), 20);
    }

    #[test]
    fn sweep_counts_only_the_job_directories_it_removed() -> TestResult {
        let dir = tempdir()?;
        let parent = dir.path().join(JOB_DIR_PARENT_NAME);
        fs::create_dir_all(parent.join("job-orphan").join("home"))?;
        fs::write(parent.join("stray-file"), "x")?;
        let exec = executor_in(dir.path(), Path::new("kubectl"))?;
        assert_eq!(exec.sweep_orphaned_job_dirs(), 1);
        assert!(!parent.join("job-orphan").exists());
        assert!(parent.join("stray-file").exists());
        Ok(())
    }

    #[tokio::test]
    async fn executor_keeps_an_explicit_request_timeout_and_reports_sandbox_setup_failures(
    ) -> TestResult {
        let dir = tempdir()?;
        let kubectl = dir.path().join("echo-kubectl.sh");
        write_script(&kubectl, "#!/bin/sh\necho \"ARGS=$*\"\n")?;
        let exec = executor_in(dir.path(), &kubectl)?;
        let job = parse_claimed_k8s_job(&json!({
            "jobId": "j-timeout",
            "origin": "AiInvestigation",
            "stepType": "Kubectl",
            "timeoutInMs": 10000,
            "payload": {
                "clusterIdentifier": "prod-k8s",
                "args": ["--request-timeout=5s", "get", "pods", "-n", "app"]
            }
        }))
        .ok_or("job")?;
        let res = exec.execute(&job).await;
        assert!(res.success, "{res:?}");
        assert_eq!(
            res.output.matches("--request-timeout").count(),
            1,
            "{}",
            res.output
        );
        assert!(
            res.output.contains("--request-timeout=5s get pods -n app"),
            "{}",
            res.output
        );

        // With tmp_dir pointing at a regular file the 0700 job directory cannot be created.
        let blocker = dir.path().join("not-a-dir");
        fs::write(&blocker, "x")?;
        let blocked = KubectlExecutor {
            tmp_dir: blocker,
            ..exec.clone()
        };
        let res = blocked.execute(&job).await;
        assert!(!res.success);
        let msg = res.error_message.ok_or("setup error")?;
        assert!(
            msg.starts_with("Could not prepare a private directory for kubectl:"),
            "{msg}"
        );
        Ok(())
    }

    /// The agent changes nothing in the namespace it runs in, and kubectl takes that one when a
    /// namespace is named but left blank. So however the blank is written, and wherever it
    /// stands, kubectl is not started for the change, also where no list says which namespaces
    /// the agent may change.
    #[tokio::test]
    async fn a_change_whose_namespace_is_left_blank_never_reaches_kubectl() -> TestResult {
        let dir = tempdir()?;
        let kubectl = dir.path().join("kubectl.sh");
        let ran = dir.path().join("ran");
        write_script(
            &kubectl,
            &format!("#!/bin/sh\necho \"$*\" >> {}\n", ran.display()),
        )?;
        let exec = KubectlExecutor {
            writes_off: None,
            pod_namespace: Some("oneuptime-agent".to_string()),
            ..executor_in(dir.path(), &kubectl)?
        };
        let run = async |args: &[&str]| -> Result<JobReport, Box<dyn std::error::Error>> {
            let job = json!({
                "jobId": "j-blank",
                "origin": "AiRemediation",
                "stepType": "Kubectl",
                "payload": { "clusterIdentifier": "prod-k8s", "args": args },
            });
            Ok(exec
                .execute(&parse_claimed_k8s_job(&job).ok_or("job")?)
                .await)
        };

        let changes: [&[&str]; 4] = [
            &["set", "image", "deployment/ai-agent", "agent=other/agent:1"],
            &["scale", "deployment/ai-agent", "--replicas=0"],
            &["rollout", "restart", "deployment/ai-agent"],
            &["delete", "pod", "ai-agent-0"],
        ];
        let blanks: [&[&str]; 9] = [
            &["--namespace="],
            &["--namespace", ""],
            &["--namespace", " "],
            &["--namespace=\t"],
            &["-n", ""],
            &["-n", "  "],
            &["-n="],
            // kubectl goes by the last of them.
            &["-n", "shop", "--namespace="],
            &["--namespace=shop", "-n", ""],
        ];
        for change in changes {
            for blank in blanks {
                for args in [[change, blank].concat(), [blank, change].concat()] {
                    let report = run(&args).await?;
                    let said = report.error_message.unwrap_or_default();
                    assert!(!report.success, "{args:?}: {}", report.output);
                    assert!(said.starts_with(REFUSED_PREFIX), "{args:?}: {said}");
                }
            }
            // Nor for one that names its own, or none.
            for own in [&["-n", "oneuptime-agent"][..], &[]] {
                let report = run(&[change, own].concat()).await?;
                assert!(!report.success, "{change:?} {own:?}: {}", report.output);
            }
        }
        assert!(!ran.exists(), "{}", fs::read_to_string(&ran)?);

        // It reads there, and changes what is elsewhere.
        for args in [
            &["get", "pods", "--namespace="][..],
            &["scale", "deployment/web", "--replicas=2", "-n", "shop"],
        ] {
            let report = run(args).await?;
            assert!(report.success, "{args:?}: {report:?}");
        }
        assert_eq!(fs::read_to_string(&ran)?.lines().count(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_and_names_the_setting_of_the_chart() -> TestResult {
        let app = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/claim-next-job",
                post(|| async {
                    (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "7")],
                        axum::Json(json!({})),
                    )
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/heartbeat",
                post(|| async {
                    (
                        axum::http::StatusCode::FOUND,
                        [("location", "https://elsewhere.test/login")],
                    )
                }),
            );
        let client = agent::ingest_client(
            &format!("http://{}", serve(app).await?),
            "k",
            "1.0",
            build_http_client(None, Duration::from_secs(5), false)?,
        );
        let throttled = IngestCall::new("/claim-next-job", json!({}));
        let throttled = client.post(throttled).await;
        assert_eq!(throttled.kind, IngestOutcomeKind::Transient);
        assert_eq!(throttled.retry_after, Some(Duration::from_secs(7)));

        let moved = client.post(IngestCall::new("/heartbeat", json!({}))).await;
        assert_eq!(moved.kind, IngestOutcomeKind::Other);
        assert_eq!(
            moved.message,
            "OneUptime answered with a redirect (HTTP 302 to https://elsewhere.test/login). Set ONEUPTIME_URL (oneuptime.url on the chart) to the address it redirects to."
        );
        Ok(())
    }

    #[tokio::test]
    async fn collector_reports_kubectl_write_posture_and_claim_wait_from_env() -> TestResult {
        let registered = Arc::new(Mutex::new(Vec::<Value>::new()));
        let claimed = Arc::new(Mutex::new(Vec::<Value>::new()));
        let (register_sink, claim_sink) = (registered.clone(), claimed.clone());
        let app = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/register",
                post(move |axum::Json(body): axum::Json<Value>| {
                    let sink = register_sink.clone();
                    async move {
                        sink.lock().push(body);
                        axum::Json(json!({"agentId": "a1", "agentKey": "k1"}))
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/claim-next-job",
                post(move |axum::Json(body): axum::Json<Value>| {
                    let sink = claim_sink.clone();
                    async move {
                        sink.lock().push(body);
                        axum::Json(json!({"job": null}))
                    }
                }),
            );
        let base_url = format!("http://{}", serve(app).await?);
        let env = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c1"),
            ("ONEUPTIME_KUBECTL_ALLOW_WRITES", "TRUE"),
            ("ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS", "true"),
            ("ONEUPTIME_KUBECTL_WRITE_NAMESPACES", "App, prod"),
            ("ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS", "7"),
            ("ONEUPTIME_AI_AGENT_POD_NAMESPACE", "OneUptime"),
        ]));
        let ctx = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sAi],
                &env,
            )?),
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(&base_url, "k"))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(2), true)?,
        };
        let sa_dir = tempdir()?;
        let col = K8sAiCollector::new().with_test_overrides(
            Duration::from_millis(20),
            Duration::from_secs(60),
            ServiceAccountPaths {
                token: sa_dir.path().join("token"),
                ca: sa_dir.path().join("ca.crt"),
                namespace: sa_dir.path().join("namespace"),
            },
            kubectl_of_version_1_37_4(sa_dir.path())?,
        );
        let (tx, rx) = watch::channel(false);
        let run = tokio::spawn(async move { col.run(ctx, rx).await });
        for _ in 0..500 {
            if !claimed.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.send(true)?;
        joined(run).await??;

        let register = registered.lock().first().cloned().ok_or("register body")?;
        assert_eq!(
            register["posture"],
            json!({
                "clusterIdentifier": "c1",
                "inCluster": false,
                "allowWrites": true,
                "allowNodeOperations": true,
                "writeNamespaces": ["app", "prod"],
                "aiSettings": {
                    "investigation": true,
                    "fixes": "RequireApproval",
                    "isConfigured": false
                },
                "podNamespace": "oneuptime",
                "kubectlVersion": "v1.37.4"
            })
        );
        let claim = claimed.lock().first().cloned().ok_or("claim body")?;
        assert_eq!(claim["waitSeconds"], 7);
        Ok(())
    }

    /// Runs the collector against a fake ingest API, with `ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS`
    /// set to `claim_wait` (unset for `None`), and returns the body of its first claim.
    async fn first_claim_body(
        claim_wait: Option<&str>,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let claimed = Arc::new(Mutex::new(Vec::<Value>::new()));
        let claim_sink = claimed.clone();
        let app = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/register",
                post(|| async { axum::Json(json!({"agentId": "a1", "agentKey": "k1"})) }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/claim-next-job",
                post(move |axum::Json(body): axum::Json<Value>| {
                    let sink = claim_sink.clone();
                    async move {
                        sink.lock().push(body);
                        axum::Json(json!({"job": null}))
                    }
                }),
            );
        let base_url = format!("http://{}", serve(app).await?);
        let mut pairs = vec![
            ("ONEUPTIME_URL", base_url.as_str()),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c1"),
        ];
        pairs.extend(claim_wait.map(|raw| ("ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS", raw)));
        let env = Arc::new(EnvSource::from_pairs(pairs));
        let ctx = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sAi],
                &env,
            )?),
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(&base_url, "k"))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(2), true)?,
        };
        let sa_dir = tempdir()?;
        let col = K8sAiCollector::new().with_test_overrides(
            Duration::from_millis(20),
            Duration::from_secs(60),
            ServiceAccountPaths {
                token: sa_dir.path().join("token"),
                ca: sa_dir.path().join("ca.crt"),
                namespace: sa_dir.path().join("namespace"),
            },
            kubectl_of_version_1_37_4(sa_dir.path())?,
        );
        let (tx, rx) = watch::channel(false);
        let run = tokio::spawn(async move { col.run(ctx, rx).await });
        for _ in 0..500 {
            if !claimed.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.send(true)?;
        joined(run).await??;
        let first = claimed.lock().first().cloned();
        Ok(first.ok_or("the collector never claimed a job")?)
    }

    #[tokio::test]
    async fn claims_wait_25_seconds_unless_configured_otherwise() -> TestResult {
        // Unset or unreadable: the TypeScript agent's default.
        assert_eq!(first_claim_body(None).await?["waitSeconds"], 25);
        assert_eq!(first_claim_body(Some("soon")).await?["waitSeconds"], 25);
        // More than OneUptime holds a claim: capped.
        assert_eq!(first_claim_body(Some("90")).await?["waitSeconds"], 25);
        // Zero turns the wait off, so the claim carries none.
        let no_wait = first_claim_body(Some("0")).await?;
        assert_eq!(no_wait.get("waitSeconds"), None, "{no_wait}");
        Ok(())
    }

    #[test]
    fn claim_wait_is_whole_seconds_up_to_25() {
        for (raw, secs) in [
            (None, 25),
            (Some(""), 25),
            (Some("   "), 25),
            (Some("0"), 0),
            (Some("7"), 7),
            (Some(" 7 "), 7),
            (Some("007"), 7),
            (Some("25"), 25),
            (Some("26"), 25),
            (Some("99999999999999999999999"), 25),
            (Some("-1"), 25),
            (Some("+5"), 25),
            (Some("1.5"), 25),
            (Some("5s"), 25),
            (Some("\u{0663}"), 25),
        ] {
            assert_eq!(parse_claim_wait_seconds(raw), secs, "{raw:?}");
        }
    }

    #[test]
    fn classify_response_timeouts_kubeconfig_output_and_adaptive_wait_work() {
        assert_eq!(
            classify_ingest_response(200, Some("application/json"), r#"{"ok":true}"#, None, None)
                .kind,
            IngestOutcomeKind::Ok
        );
        assert_eq!(
            classify_ingest_response(
                429,
                Some("application/json"),
                r#"{"retryAfterSeconds":12}"#,
                None,
                None
            )
            .retry_after,
            Some(Duration::from_secs(12))
        );
        assert_eq!(
            classify_ingest_response(
                404,
                Some("application/json"),
                r#"{"message":"nope"}"#,
                None,
                None
            )
            .kind,
            IngestOutcomeKind::ApiMissing
        );
        assert_eq!(
            classify_ingest_response(200, Some("text/html"), "<html>login</html>", None, None).kind,
            IngestOutcomeKind::ApiMissing
        );
        assert_eq!(
            classify_ingest_response(302, None, "", None, Some("https://ou.test")).kind,
            IngestOutcomeKind::Other
        );
        let auth = classify_ingest_response(
            401,
            Some("application/json"),
            r#"{"error":"bad"}"#,
            None,
            None,
        );
        assert_eq!(auth.kind, IngestOutcomeKind::Auth);
        assert!(refused_gzipped_body(&auth));

        assert_eq!(compute_request_timeout_ms(30_000), 24_000);
        assert_eq!(compute_request_timeout_ms(1_000), 500);
        assert_eq!(format_request_timeout(24_000), "24s");
        assert_eq!(format_request_timeout(500), "500ms");

        let out = format_kubectl_output("hello\0world", "err line", 1024);
        assert!(out.contains("hello\u{FFFD}world"));
        assert!(out.contains("[stderr]\nerr line"));

        let trunc =
            format_kubectl_output(&"a".repeat(500), &"b".repeat(STDERR_MAX_BYTES + 100), 9000);
        assert!(trunc.contains("earlier stderr truncated"));

        let mut w = AdaptiveClaimWait::new(20);
        let t0 = Instant::now();
        assert_eq!(w.next_wait_seconds(t0), 20);
        w.note_failed(20, Duration::from_secs(6), t0);
        assert_eq!(w.next_wait_seconds(t0), 10);
        w.note_failed(10, Duration::from_secs(6), t0);
        assert_eq!(w.next_wait_seconds(t0), 5);
        w.note_failed(5, Duration::from_secs(6), t0);
        assert_eq!(w.next_wait_seconds(t0), 0);
        assert_eq!(w.next_wait_seconds(t0 + Duration::from_secs(3601)), 20);
    }

    #[tokio::test]
    async fn k8s_ai_executor_refuses_credentials_and_executes_sandboxed_script(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let sa_dir = dir.path().join("sa");
        fs::create_dir_all(&sa_dir)?;
        let token_path = sa_dir.join("token");
        let ca_path = sa_dir.join("ca.crt");
        let ns_path = sa_dir.join("namespace");
        fs::write(&token_path, "sa-jwt-token")?;
        fs::write(
            &ca_path,
            "-----BEGIN CERTIFICATE-----\nFAKE\n-----END CERTIFICATE-----\n",
        )?;
        fs::write(&ns_path, "oneuptime\n")?;

        // Create a tiny fake kubectl script that prints kubeconfig mode + KUBERC + args
        let fake_kubectl = dir.path().join("fake-kubectl.sh");
        write_script(
            &fake_kubectl,
            "#!/bin/sh\necho \"KUBERC=$KUBERC ARGS=$*\"\n",
        )?;

        let sa = ServiceAccountPaths {
            token: token_path,
            ca: ca_path,
            namespace: ns_path,
        };
        let exec = KubectlExecutor {
            cluster_name: "prod-k8s".to_string(),
            writes_off: Some(WritesOff::BySwitch(None)),
            allow_node_operations: false,
            write_namespaces: vec!["app".to_string()],
            pod_namespace: Some("oneuptime".to_string()),
            api_server: Some(("10.96.0.1".to_string(), "443".to_string())),
            service_account: sa.clone(),
            kubectl_binary: fake_kubectl.to_string_lossy().to_string(),
            tmp_dir: dir.path().to_path_buf(),
            spawn_path: "/usr/bin:/bin".to_string(),
        };

        // 1. Job carrying credential key MUST be refused
        let cred_job = parse_claimed_k8s_job(&json!({
            "jobId": "j-cred",
            "origin": "AiInvestigation",
            "stepType": "Kubectl",
            "payload": {
                "clusterIdentifier": "prod-k8s",
                "args": ["get", "pods"],
                "kubeconfig": "secret-data"
            }
        }));
        let res = exec.execute(&cred_job.ok_or("credential job")?).await;
        assert!(!res.success);
        assert!(res
            .error_message
            .as_deref()
            .unwrap_or("")
            .contains("credential"));

        // 2. Valid Read job executes inside ephemeral 0600 kubeconfig sandbox
        let ok_job = parse_claimed_k8s_job(&json!({
            "jobId": "j-ok",
            "origin": "AiInvestigation",
            "stepType": "Kubectl",
            "timeoutInMs": 10000,
            "payload": {
                "clusterIdentifier": "prod-k8s",
                "args": ["get", "pods", "-n", "app"]
            }
        }));
        let res = exec.execute(&ok_job.ok_or("read job")?).await;
        assert!(res.success, "expected success, got: {res:?}");
        assert!(res.output.contains("KUBERC=off"));
        assert!(res.output.contains("--kubeconfig"));
        assert!(res.output.contains("--request-timeout="));
        assert!(res.output.contains("get pods -n app"));

        // 3. Full collector loop: register -> claim -> job heartbeat -> gzip result fallback -> disconnect
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let ev1 = events.clone();
        let ev2 = events.clone();
        let ev3 = events.clone();
        let ev4 = events.clone();
        let ev5 = events.clone();
        let claim_count = Arc::new(AtomicUsize::new(0));
        let result_calls = Arc::new(AtomicUsize::new(0));
        let cc = claim_count.clone();
        let rc = result_calls.clone();

        let app = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/register",
                post(move || {
                    let e = ev1.clone();
                    async move {
                        e.lock().push("register".to_string());
                        axum::Json(
                            json!({"agentId": "ag-1", "agentKey": "key-1", "clusterId": "c-1"}),
                        )
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/heartbeat",
                post(move || {
                    let e = ev5.clone();
                    async move {
                        e.lock().push("heartbeat".to_string());
                        axum::Json(json!({"status": "ok"}))
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/claim-next-job",
                post(move || {
                    let count = cc.clone();
                    let e = ev2.clone();
                    async move {
                        if count.fetch_add(1, Ordering::SeqCst) == 0 {
                            e.lock().push("claim-job".to_string());
                            axum::Json(json!({
                                "job": {
                                    "jobId": "job-42",
                                    "origin": "AiInvestigation",
                                    "stepType": "Kubectl",
                                    "payload": {
                                        "clusterIdentifier": "prod-k8s",
                                        "args": ["get", "pods", "-n", "app"]
                                    }
                                }
                            }))
                        } else {
                            axum::Json(json!({"job": null, "pollAfterSeconds": 0}))
                        }
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/heartbeat",
                post(|| async { axum::Json(json!({"status": "ok"})) }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/result",
                post(move |headers: HeaderMap, body: axum::body::Bytes| {
                    let e = ev3.clone();
                    let rcalls = rc.clone();
                    async move {
                        let attempt = rcalls.fetch_add(1, Ordering::SeqCst);
                        let is_gz = headers
                            .get("content-encoding")
                            .and_then(|v| v.to_str().ok())
                            == Some("gzip");
                        if is_gz && attempt == 0 {
                            // Verify gzip decodes cleanly, then simulate older server 415 fallback
                            let mut dec = GzDecoder::new(&body[..]);
                            let mut s = String::new();
                            let _ = dec.read_to_string(&mut s);
                            return (
                                axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
                                axum::Json(json!({"error": "no gzip"})),
                            );
                        }
                        e.lock().push("result".to_string());
                        (
                            axum::http::StatusCode::OK,
                            axum::Json(json!({"status": "ok"})),
                        )
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/disconnect",
                post(move || {
                    let e = ev4.clone();
                    async move {
                        e.lock().push("disconnect".to_string());
                        axum::Json(json!({"status": "ok"}))
                    }
                }),
            );

        let base_url = format!("http://{}", serve(app).await?);

        // Run collector loop end-to-end
        let mut env = EnvSource::new();
        env.set("ONEUPTIME_URL", &base_url);
        env.set("ONEUPTIME_INGESTION_KEY", "ing-key");
        env.set("CLUSTER_NAME", "prod-k8s");
        env.set("KUBERNETES_SERVICE_HOST", "10.96.0.1");
        env.set("KUBERNETES_SERVICE_PORT", "443");
        let env = Arc::new(env);
        let cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sAi],
            &env,
        )?);
        let ctx = CollectorContext {
            config: cfg,
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                &base_url, "ing-key",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };

        let col = K8sAiCollector::new().with_test_overrides(
            Duration::from_millis(20),
            Duration::from_millis(50),
            sa,
            fake_kubectl.to_string_lossy(),
        );
        let (tx, rx) = watch::channel(false);
        let h = tokio::spawn(async move { col.run(ctx, rx).await });
        // The 50ms heartbeat comes due while the 20ms claim loop keeps polling.
        for _ in 0..100 {
            let seen = events.lock().clone();
            if seen.iter().any(|e| e == "result") && seen.iter().any(|e| e == "heartbeat") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = tx.send(true);
        joined(h).await??;

        let ev = events.lock();
        assert!(ev.contains(&"register".to_string()));
        assert!(ev.contains(&"claim-job".to_string()));
        assert!(ev.contains(&"result".to_string()));
        assert!(ev.contains(&"heartbeat".to_string()));
        assert!(ev.contains(&"disconnect".to_string()));
        Ok(())
    }

    #[tokio::test]
    async fn k8s_ai_executor_validation_errors_output_formatting_timeout_and_gzip_fallback(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Output formatting all combinations
        assert_eq!(format_kubectl_output("", "", 1024), "");
        assert_eq!(format_kubectl_output("ok", "", 1024), "[stdout]\nok");
        assert_eq!(format_kubectl_output("", "warn", 1024), "[stderr]\nwarn");
        let big_stderr = "e".repeat(STDERR_MAX_BYTES + 100);
        let fmt_err = format_kubectl_output("hello", &big_stderr, STDERR_MAX_BYTES + 500);
        assert!(fmt_err.contains("earlier stderr truncated"));
        assert!(fmt_err.contains("[stdout]"));
        let fmt_out_cut = format_kubectl_output(&"a".repeat(200), "err", 60);
        assert!(fmt_out_cut.contains("stderr follows"));
        let fmt_out_only_cut = format_kubectl_output(&"a".repeat(200), "", 40);
        assert!(fmt_out_only_cut.contains("output truncated"));

        // IPv6 host bracketed in build_in_cluster_kubeconfig
        let sa_tmp = tempfile::tempdir()?;
        let sa_tok = sa_tmp.path().join("token");
        let sa_ca = sa_tmp.path().join("ca.crt");
        fs::write(&sa_tok, "t")?;
        fs::write(&sa_ca, "c")?;
        let sa = ServiceAccountPaths {
            token: sa_tok,
            ca: sa_ca,
            namespace: sa_tmp.path().join("namespace"),
        };
        let ipv6_kc = build_in_cluster_kubeconfig("fd00::1", "443", Some("prod"), &sa);
        assert!(ipv6_kc.contains("https://[fd00::1]:443"));
        assert!(ipv6_kc.contains("namespace: \"prod\""));

        // Executor validation gates
        let work_tmp = tempfile::tempdir()?;
        let mut exec = KubectlExecutor {
            cluster_name: "prod-k8s".to_string(),
            writes_off: Some(WritesOff::BySwitch(None)),
            allow_node_operations: false,
            write_namespaces: vec!["app".to_string()],
            pod_namespace: Some("oneuptime".to_string()),
            api_server: Some(("10.96.0.1".to_string(), "443".to_string())),
            service_account: sa.clone(),
            kubectl_binary: "/bin/sh".to_string(),
            tmp_dir: work_tmp.path().to_path_buf(),
            spawn_path: "/usr/bin:/bin".to_string(),
        };
        let make = |origin: &str, payload: Value| ClaimedK8sJob {
            job_id: "j-val".to_string(),
            step_type: "Kubectl".to_string(),
            origin: origin.to_string(),
            timeout_ms: 500,
            payload: payload.as_object().cloned().unwrap_or_default(),
            raw: json!({"jobId": "j-val", "origin": origin, "payload": payload})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        assert!(exec
            .validate_job(&make("AiInvestigation", json!({})))
            .is_err());
        assert!(exec
            .validate_job(&make("AiInvestigation", json!({"args": [123]})))
            .is_err());
        assert!(exec
            .validate_job(&make(
                "AiInvestigation",
                json!({"args": ["get", "pods", "--kubeconfig=/etc/shadow"], "clusterName": "prod-k8s"})
            ))
            .is_err());
        assert!(exec
            .validate_job(&make(
                "AiInvestigation",
                json!({"args": ["get", "secret", "s1"], "clusterName": "prod-k8s"})
            ))
            .is_err());
        assert!(exec
            .validate_job(&make(
                "AiInvestigation",
                json!({"args": ["delete", "pod", "p1", "-n", "app"], "clusterName": "prod-k8s"})
            ))
            .is_err());
        assert!(exec
            .validate_job(&make(
                "AiRemediation",
                json!({"args": ["delete", "pod", "p1", "-n", "app"], "clusterName": "prod-k8s"})
            ))
            .is_err());
        exec.writes_off = None;
        let staging_refusal = exec
            .validate_job(&make(
                "AiRemediation",
                json!({"args": ["delete", "pod", "p1", "-n", "staging"], "clusterName": "prod-k8s"}),
            ))
            .err()
            .unwrap_or_default();
        assert!(
            staging_refusal.contains("Refused by the Kubernetes AI agent:"),
            "unexpected refusal: {staging_refusal}"
        );
        assert!(
            !staging_refusal.contains("this Runner") && !staging_refusal.contains("This Runner"),
            "agent scope refusal should be reworded from Runner: {staging_refusal}"
        );
        // Probe SSRF via httpGet.host and wholesale --type=merge containers patch are refused by shared ou-kubectl-policy policy.
        let ssrf_refusal = exec
            .validate_job(&make(
                "AiRemediation",
                json!({
                    "args": [
                        "patch",
                        "deployment/api",
                        "-n",
                        "app",
                        "-p",
                        r#"{"spec":{"template":{"spec":{"containers":[{"name":"api","livenessProbe":{"httpGet":{"host":"169.254.169.254","port":80}}}]}}}}"#
                    ],
                    "clusterName": "prod-k8s"
                }),
            ))
            .err()
            .unwrap_or_default();
        assert!(
            ssrf_refusal.contains("Refused by the Kubernetes AI agent:"),
            "expected probe SSRF refusal: {ssrf_refusal}"
        );
        let merge_containers_refusal = exec
            .validate_job(&make(
                "AiRemediation",
                json!({
                    "args": [
                        "patch",
                        "deployment/api",
                        "-n",
                        "app",
                        "--type=merge",
                        "-p",
                        r#"{"spec":{"template":{"spec":{"containers":[{"name":"api","image":"nginx:1.25"}]}}}}"#
                    ],
                    "clusterName": "prod-k8s"
                }),
            ))
            .err()
            .unwrap_or_default();
        assert!(
            merge_containers_refusal.contains("Refused by the Kubernetes AI agent:"),
            "expected merge containers refusal: {merge_containers_refusal}"
        );
        // Node operation refusal uses agent wording and points at aiAgent.remediation.nodeOperations.
        let node_refusal = exec
            .validate_job(&make(
                "AiRemediation",
                json!({"args": ["cordon", "node-1"], "clusterName": "prod-k8s"}),
            ))
            .err()
            .unwrap_or_default();
        assert!(
            node_refusal.contains("aiAgent.remediation.nodeOperations=true"),
            "unexpected node refusal: {node_refusal}"
        );
        assert!(exec
            .validate_job(&make(
                "AiInvestigation",
                json!({"args": ["get", "pods"], "clusterName": "other"})
            ))
            .is_err());
        exec.api_server = None;
        assert!(exec
            .validate_job(&make(
                "AiInvestigation",
                json!({"args": ["get", "pods"], "clusterName": "prod-k8s"})
            ))
            .is_err());
        exec.api_server = Some(("10.96.0.1".to_string(), "443".to_string()));
        exec.service_account = ServiceAccountPaths {
            token: work_tmp.path().join("no-token"),
            ca: work_tmp.path().join("no-ca"),
            namespace: work_tmp.path().join("no-ns"),
        };
        assert!(exec
            .validate_job(&make(
                "AiInvestigation",
                json!({"args": ["get", "pods"], "clusterName": "prod-k8s"})
            ))
            .is_err());
        exec.service_account = sa;

        // Execute: refused job, non-zero script, spawn failure, timeout, and orphan sweep
        let refused_res = exec.execute(&make("AiInvestigation", json!({}))).await;
        assert!(!refused_res.success);

        let fail_script = work_tmp.path().join("fail_kubectl.sh");
        write_script(&fail_script, "#!/bin/sh\necho 'boom stderr' >&2\nexit 2\n")?;
        exec.kubectl_binary = fail_script.to_string_lossy().to_string();
        let valid_job = make(
            "AiInvestigation",
            json!({"args": ["get", "pods"], "clusterName": "prod-k8s"}),
        );
        let fail_out = exec.execute(&valid_job).await;
        assert!(!fail_out.success);
        assert_eq!(fail_out.exit_code, Some(2));
        assert!(fail_out
            .error_message
            .as_deref()
            .is_some_and(|m| m.contains("boom stderr")));

        // Timeout
        let slow_script = work_tmp.path().join("slow_kubectl.sh");
        write_script(&slow_script, "#!/bin/sh\nsleep 2\n")?;
        exec.kubectl_binary = slow_script.to_string_lossy().to_string();
        let mut timeout_job = valid_job.clone();
        timeout_job.timeout_ms = 50;
        let to_out = exec.execute(&timeout_job).await;
        assert!(!to_out.success);
        assert!(to_out.error_message.as_deref().is_some_and(
            |m| m.starts_with("Killed (timeout 50ms): kubectl produced no output at all")
        ));

        // Spawn error
        exec.kubectl_binary = "/nonexistent-kubectl-binary-xyz".to_string();
        let spawn_err = exec.execute(&valid_job).await;
        assert!(!spawn_err.success);

        // Orphan sweep
        let orphan = work_tmp.path().join(JOB_DIR_PARENT_NAME).join("job-orphan");
        fs::create_dir_all(&orphan)?;
        assert_eq!(exec.sweep_orphaned_job_dirs(), 1);
        assert_eq!(
            KubectlExecutor {
                tmp_dir: work_tmp.path().join("no-such-dir"),
                ..exec.clone()
            }
            .sweep_orphaned_job_dirs(),
            0
        );

        // Collector default & missing key / missing CLUSTER_NAME / write-flag env parsing
        let def_sa = ServiceAccountPaths::default();
        assert!(def_sa.token.ends_with("token"));
        assert!(get_k8s_job_refusal(&ClaimedK8sJob {
            job_id: "j".into(),
            step_type: "".into(),
            origin: "AiInvestigation".into(),
            timeout_ms: 100,
            payload: Map::new(),
            raw: Map::new(),
        })
        .is_some());
        assert!(get_k8s_job_refusal(&ClaimedK8sJob {
            job_id: "j".into(),
            step_type: "Shell".into(),
            origin: "AiInvestigation".into(),
            timeout_ms: 100,
            payload: Map::new(),
            raw: Map::new(),
        })
        .is_some());
        assert!(get_k8s_job_refusal(&ClaimedK8sJob {
            job_id: "j".into(),
            step_type: "Kubectl".into(),
            origin: "".into(),
            timeout_ms: 100,
            payload: Map::new(),
            raw: Map::new(),
        })
        .is_some());
        assert!(get_k8s_job_refusal(&ClaimedK8sJob {
            job_id: "j".into(),
            step_type: "Kubectl".into(),
            origin: "AiInvestigation".into(),
            timeout_ms: 100,
            payload: Map::new(),
            raw: json!({"credential": true})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        })
        .is_some());
        assert_eq!(
            classify_ingest_response(429, Some("application/json"), "{}", Some("12"), None)
                .retry_after,
            Some(Duration::from_secs(12))
        );
        assert!(classify_ingest_response(
            500,
            Some("application/json"),
            r#"{"message":"boom"}"#,
            None,
            None,
        )
        .message
        .contains("boom"));
        assert!(
            classify_ingest_response(502, Some("application/json"), "", None, None)
                .message
                .contains("502")
        );
        assert_eq!(K8sAiCollector::default().name(), "k8s-ai");
        Ok(())
    }

    #[test]
    fn the_api_key_never_shows_in_debug_output() -> TestResult {
        let http = build_http_client(None, Duration::from_secs(5), false)?;
        let url = "https://oneuptime.example.com";
        let client = agent::ingest_client(url, "k8s-ai-api-secret-888", "1.0.0", http);
        let shown = format!("{client:?}");
        assert!(shown.contains("[REDACTED]"));
        assert!(!shown.contains("k8s-ai-api-secret-888"));
        Ok(())
    }

    #[tokio::test]
    async fn issue_14471_k8s_ai_stop_signal_lease_renewal_result_retry_and_plaintext_gzip_fallback(
    ) -> TestResult {
        // 1. Plain-text 400 from server without gzip decompression triggers uncompressed fallback!
        let plain_resp = classify_ingest_response(
            400,
            Some("text/plain"),
            "Failed to parse the request body as JSON",
            None,
            None,
        );
        assert!(refused_gzipped_body(&plain_resp));

        // 2. Node env vars: ONEUPTIME_KUBERNETES_CLUSTER_NAME, chart version, AI settings.
        let env_vars = EnvSource::from_pairs([
            ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "preferred-cluster"),
            ("CLUSTER_NAME", "fallback-cluster"),
            ("ONEUPTIME_AI_AGENT_KEY", "ai-agent-key"),
            ("ONEUPTIME_AI_INVESTIGATION", "false"),
            ("ONEUPTIME_AI_FIXES", "off"),
        ]);
        assert_eq!(
            resolve_k8s_cluster_name(&env_vars).as_deref(),
            Some("preferred-cluster")
        );
        assert_eq!(
            resolve_k8s_ai_agent_key(&env_vars).as_deref(),
            Some("ai-agent-key")
        );
        let ai = resolve_agent_ai_settings(&env_vars, false, ALLOW_WRITES_ENV);
        assert_eq!(
            serde_json::to_value(ai.settings)?,
            json!({ "investigation": false, "fixes": "Disabled", "isConfigured": true })
        );

        // 3. Told to stop a command that already runs, the agent leaves it to finish and reports
        // it (#18255); the report of a second job is sent again after a transient 503.
        let dir = tempfile::tempdir()?;
        let sa = ServiceAccountPaths {
            token: dir.path().join("token"),
            ca: dir.path().join("ca.crt"),
            namespace: dir.path().join("namespace"),
        };
        fs::write(&sa.token, "tok")?;
        fs::write(&sa.ca, "ca")?;
        fs::write(&sa.namespace, "oneuptime")?;
        let fake_kubectl = dir.path().join("kubectl-slow-and-fast");
        write_script(
            &fake_kubectl,
            "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"slow-pod\" ]; then sleep 0.5; echo slow-done; exit 0; fi\n  if [ \"$a\" = \"--client\" ]; then echo '{\"clientVersion\":{\"gitVersion\":\"v1.31.2\"}}'; exit 0; fi\ndone\necho fast-ok\n",
        )?;

        let claim_n = Arc::new(AtomicUsize::new(0));
        let hb_slow_n = Arc::new(AtomicUsize::new(0));
        let result_fast_n = Arc::new(AtomicUsize::new(0));
        let result_slow_seen = Arc::new(AtomicUsize::new(0));
        let reg_posture = Arc::new(Mutex::new(Value::Null));
        let slow_result_body = Arc::new(Mutex::new(String::new()));
        let slow_result_seen_body = Arc::clone(&slow_result_body);

        let (cn, hsn, rfn, rss, rp) = (
            Arc::clone(&claim_n),
            Arc::clone(&hb_slow_n),
            Arc::clone(&result_fast_n),
            Arc::clone(&result_slow_seen),
            Arc::clone(&reg_posture),
        );
        let app = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/register",
                post(move |axum::Json(body): axum::Json<Value>| {
                    let rp = Arc::clone(&rp);
                    async move {
                        *rp.lock() = body;
                        axum::Json(json!({"agentId": "ag-stop", "agentKey": "key-stop", "clusterId": "c-1"}))
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/heartbeat",
                post(|| async { axum::Json(json!({"status": "ok"})) }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/claim-next-job",
                post(move || {
                    let cn = Arc::clone(&cn);
                    async move {
                        match cn.fetch_add(1, Ordering::SeqCst) {
                            0 => axum::Json(json!({
                                "job": {
                                    "jobId": "job-slow",
                                    "origin": "AiInvestigation",
                                    "stepType": "Kubectl",
                                    "timeoutInMs": 120000,
                                    "payload": {
                                        "clusterIdentifier": "prod-stop",
                                        "args": ["get", "pod", "slow-pod"]
                                    }
                                }
                            })),
                            1 => axum::Json(json!({
                                "job": {
                                    "jobId": "job-fast",
                                    "origin": "AiInvestigation",
                                    "stepType": "Kubectl",
                                    "payload": {
                                        "clusterIdentifier": "prod-stop",
                                        "args": ["get", "pods"]
                                    }
                                }
                            })),
                            _ => axum::Json(json!({"job": null, "pollAfterSeconds": 0})),
                        }
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/heartbeat",
                post(move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let hsn = Arc::clone(&hsn);
                    async move {
                        if id == "job-slow" {
                            let n = hsn.fetch_add(1, Ordering::SeqCst);
                            // OneUptime says to stop once the command runs.
                            if n >= 1 {
                                return axum::Json(json!({"stop": true}));
                            }
                        }
                        axum::Json(json!({"status": "ok"}))
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/result",
                post(move |axum::extract::Path(id): axum::extract::Path<String>, body: axum::body::Bytes| {
                    let rfn = Arc::clone(&rfn);
                    let rss = Arc::clone(&rss);
                    let slow_result = Arc::clone(&slow_result_seen_body);
                    async move {
                        if id == "job-slow" {
                            *slow_result.lock() = String::from_utf8_lossy(&body).chars().take(400).collect();
                            rss.fetch_add(1, Ordering::SeqCst);
                            return (axum::http::StatusCode::OK, axum::Json(json!({"ok": true})));
                        }
                        let attempt = rfn.fetch_add(1, Ordering::SeqCst);
                        if attempt == 0 {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                axum::Json(json!({"error": "try again"})),
                            )
                        } else {
                            (axum::http::StatusCode::OK, axum::Json(json!({"ok": true})))
                        }
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/disconnect",
                post(|| async { axum::Json(json!({"status": "ok"})) }),
            );

        let base_url = format!("http://{}", serve(app).await?);
        let env = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("ONEUPTIME_AI_AGENT_KEY", "ai-key"),
            ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-stop"),
            ("ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION", "2.4.1"),
            ("ONEUPTIME_AI_INVESTIGATION", "true"),
            ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
            ("KUBERNETES_SERVICE_PORT", "443"),
        ]));
        let ctx = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sAi],
                &env,
            )?),
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                &base_url, "ai-key",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };
        let col = K8sAiCollector::new().with_test_overrides(
            Duration::from_millis(20),
            Duration::from_secs(5),
            sa,
            fake_kubectl.to_string_lossy(),
        );
        let (tx, rx) = watch::channel(false);
        let h = tokio::spawn(async move { col.run(ctx, rx).await });
        // The event itself, however long a loaded machine takes to get there: the fast job's second
        // report. Jobs run one at a time, so by then the slow job has ended.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while result_fast_n.load(Ordering::SeqCst) < 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tx.send(true)?;
        joined(h).await??;

        let counts = format!(
            "claims {}, slow job heartbeats {}, slow job results {} ({}), fast job result attempts {}",
            claim_n.load(Ordering::SeqCst),
            hb_slow_n.load(Ordering::SeqCst),
            result_slow_seen.load(Ordering::SeqCst),
            slow_result_body.lock(),
            result_fast_n.load(Ordering::SeqCst)
        );
        assert!(hb_slow_n.load(Ordering::SeqCst) >= 2, "{counts}");
        assert_eq!(result_slow_seen.load(Ordering::SeqCst), 1, "{counts}");
        let slow = slow_result_body.lock().clone();
        assert!(
            slow.contains("slow-done") && slow.contains("\"exitCode\":0"),
            "{counts}"
        );
        // Fast job retried result submission after 503 and succeeded on attempt 2.
        assert_eq!(result_fast_n.load(Ordering::SeqCst), 2, "{counts}");
        // Posture included kubectlVersion, agentChartVersion, and aiSettings.
        let reg_body = reg_posture.lock().clone();
        assert_eq!(reg_body["posture"]["kubectlVersion"], "v1.31.2");
        assert_eq!(reg_body["posture"]["agentChartVersion"], "2.4.1");
        assert_eq!(
            reg_body["posture"]["aiSettings"],
            json!({ "investigation": true, "fixes": "Disabled", "isConfigured": true })
        );
        Ok(())
    }

    /// Held to what Node's agent made of the same environment
    /// (`tests/fixtures/kubernetes_ai_settings.json`, recorded from `Config.ts`, `Posture.ts`
    /// and `KubectlExecutor.ts` of `agents/KubernetesAIAgent` at 18.8.0).
    #[tokio::test]
    async fn what_ai_may_do_is_read_reported_and_kept_to_as_on_node() -> TestResult {
        let cases: Vec<Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/kubernetes_ai_settings.json"
        ))?;
        assert_eq!(cases.len(), 65);
        let dir = tempdir()?;
        let agent = K8sAiCollector::new().with_test_overrides(
            Duration::from_millis(20),
            Duration::from_secs(5),
            ServiceAccountPaths {
                token: dir.path().join("token"),
                ca: dir.path().join("ca.crt"),
                namespace: dir.path().join("namespace"),
            },
            kubectl_of_version_1_37_4(dir.path())?,
        );
        let restart = ClaimedK8sJob {
            job_id: "j1".to_string(),
            step_type: "Kubectl".to_string(),
            origin: "AiRemediation".to_string(),
            timeout_ms: 500,
            payload: Map::from_iter([
                (
                    "args".to_string(),
                    json!(["rollout", "restart", "deployment/api", "-n", "shop"]),
                ),
                ("clusterIdentifier".to_string(), json!("prod-eu")),
            ]),
            raw: Map::new(),
        };
        for case in &cases {
            let told = case["env"].as_object().ok_or("no environment")?;
            let told = told
                .iter()
                .filter_map(|(name, value)| Some((name.as_str(), value.as_str()?)));
            let node_operations = ("ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS", "true");
            let env = EnvSource::from_pairs(told.chain([node_operations]));
            let logs = LogCapture::start()?;

            let (executor, posture) = agent.build_executor_and_posture(&env, "prod-eu").await;

            let posture = serde_json::to_value(posture)?;
            for said in ["aiSettings", "allowWrites", "allowNodeOperations"] {
                assert_eq!(posture[said], case[said], "{said}: {}", case["env"]);
            }
            // A command it lets through ends at the ServiceAccount, which is not there.
            let refusal = executor.validate_job(&restart).err();
            let refusal = refusal.filter(|refusal| refusal.contains("changes the cluster"));
            assert_eq!(
                refusal.as_deref(),
                case["refusal"].as_str(),
                "{}",
                case["env"]
            );
            let logged = logs.text()?;
            let warnings: Vec<&str> = logged
                .lines()
                .filter_map(|line| Some(line.split_once(" WARN ")?.1.split_once(": ")?.1))
                .collect();
            // Node's agent said nothing of a switch that is neither "true" nor "false".
            let own: Vec<String> = switch_warnings(&env).collect();
            let (named, warnings): (Vec<&str>, Vec<&str>) = warnings
                .into_iter()
                .partition(|warning| own.iter().any(|own| own == warning));
            assert_eq!(named, own, "{}", case["env"]);
            assert_eq!(json!(warnings), case["warnings"], "{}", case["env"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn k8s_ai_logs_warnings_on_failed_heartbeats_and_disconnect_without_aborting_job(
    ) -> TestResult {
        let logs = LogCapture::start()?;
        let dir = tempdir()?;
        let token = dir.path().join("token");
        let ca = dir.path().join("ca.crt");
        let ns = dir.path().join("namespace");
        fs::write(&token, "tok-hb-fail")?;
        fs::write(&ca, "ca-hb-fail")?;
        fs::write(&ns, "default")?;
        let sa = ServiceAccountPaths {
            token,
            ca,
            namespace: ns,
        };
        let fake_kubectl = dir.path().join("kubectl");
        write_script(
            &fake_kubectl,
            "#!/bin/sh\n\
             if [ \"$1\" = \"version\" ]; then echo '{\"clientVersion\":{\"gitVersion\":\"v1.31.2\"}}'; exit 0; fi\n\
             sleep 0.25\n\
             echo 'pod/still-completed'\n",
        )?;

        let claim_n = Arc::new(AtomicUsize::new(0));
        let agent_hb_n = Arc::new(AtomicUsize::new(0));
        let job_hb_n = Arc::new(AtomicUsize::new(0));
        let result_n = Arc::new(AtomicUsize::new(0));
        let disconnect_n = Arc::new(AtomicUsize::new(0));

        let cn = Arc::clone(&claim_n);
        let ahn = Arc::clone(&agent_hb_n);
        let jhn = Arc::clone(&job_hb_n);
        let rn = Arc::clone(&result_n);
        let dn = Arc::clone(&disconnect_n);

        let app = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/register",
                post(|| async {
                    axum::Json(json!({
                        "agentId": "a-hb-fail",
                        "agentKey": "k-hb-fail",
                        "heartbeatIntervalSeconds": 1
                    }))
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/heartbeat",
                post(move || {
                    let ahn = Arc::clone(&ahn);
                    async move {
                        ahn.fetch_add(1, Ordering::SeqCst);
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({"error": "heartbeat unavailable"})),
                        )
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/claim-next-job",
                post(move || {
                    let cn = Arc::clone(&cn);
                    async move {
                        if cn.fetch_add(1, Ordering::SeqCst) == 0 {
                            axum::Json(json!({
                                "job": {
                                    "jobId": "job-hb-warn",
                                    "origin": "AiInvestigation",
                                    "stepType": "Kubectl",
                                    "timeoutInMs": 15000,
                                    "payload": {
                                        "clusterIdentifier": "prod-hb-warn",
                                        "args": ["get", "pods"]
                                    }
                                }
                            }))
                        } else {
                            axum::Json(json!({"job": null, "pollAfterSeconds": 1}))
                        }
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/heartbeat",
                post(move || {
                    let jhn = Arc::clone(&jhn);
                    async move {
                        jhn.fetch_add(1, Ordering::SeqCst);
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({"error": "job lease unavailable"})),
                        )
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/result",
                post(move || {
                    let rn = Arc::clone(&rn);
                    async move {
                        rn.fetch_add(1, Ordering::SeqCst);
                        (axum::http::StatusCode::OK, axum::Json(json!({"ok": true})))
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/disconnect",
                post(move || {
                    let dn = Arc::clone(&dn);
                    async move {
                        dn.fetch_add(1, Ordering::SeqCst);
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({"error": "disconnect unavailable"})),
                        )
                    }
                }),
            );

        let base_url = format!("http://{}", serve(app).await?);
        let env = Arc::new(EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("ONEUPTIME_AI_AGENT_KEY", "ai-key"),
            ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-hb-warn"),
            ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
            ("KUBERNETES_SERVICE_PORT", "443"),
        ]));
        let ctx = CollectorContext {
            config: Arc::new(AgentRuntimeConfig::from_env(
                vec![CollectorKind::K8sAi],
                &env,
            )?),
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                &base_url, "ai-key",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        };
        let col = K8sAiCollector::new().with_test_overrides(
            Duration::from_millis(20),
            Duration::from_millis(60),
            sa,
            fake_kubectl.to_string_lossy(),
        );
        let (tx, rx) = watch::channel(false);
        let h = tokio::spawn(async move { col.run(ctx, rx).await });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while result_n.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tx.send(true)?;
        joined(h).await??;

        assert_eq!(
            result_n.load(Ordering::SeqCst),
            1,
            "job must still complete and submit result when heartbeats fail"
        );
        assert!(job_hb_n.load(Ordering::SeqCst) >= 2);
        assert!(agent_hb_n.load(Ordering::SeqCst) >= 1);
        assert_eq!(disconnect_n.load(Ordering::SeqCst), 1);

        let captured = logs.text()?;
        for expected in [
            "Could not tell OneUptime the command is starting; running it anyway.",
            "Could not tell OneUptime that the command still runs",
            "Heartbeat failed: ",
            "Could not sign off from OneUptime",
        ] {
            assert!(
                captured.contains(expected),
                "expected warning {expected:?} in:\n{captured}"
            );
        }
        Ok(())
    }
}
