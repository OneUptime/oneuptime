//! Runs the kubectl of a claimed job and says what came of it.
//!
//! OneUptime reads from the report whether kubectl ran: an exit code or any output means that it
//! did, and so does an error that begins with "Killed (". Without any of them it never started.

use super::{
    build_in_cluster_kubeconfig, compute_request_timeout_ms, format_kubectl_output,
    format_request_timeout, ClaimedK8sJob, KubectlExecResult, KubectlExecutor, JOB_DIR_PARENT_NAME,
    MAX_OUTPUT_BYTES, STDERR_MAX_BYTES,
};
use crate::spawn_sandbox::{capture_command, create_job_dir_in, JobDir, SandboxCapture};
use std::fs::OpenOptions;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::Command;

/// What a kubectl finds in the private directory it runs in, which goes when this is dropped.
struct JobFiles {
    dir: JobDir,
    cache: PathBuf,
    kubeconfig: PathBuf,
}

impl KubectlExecutor {
    /// Runs a claimed job's kubectl, if every gate lets it pass: in a private directory of its
    /// own, with a kubeconfig made for it and nothing of the agent's environment.
    pub async fn execute(&self, job: &ClaimedK8sJob) -> KubectlExecResult {
        let (args, (api_host, api_port)) = match self.checked_job(job) {
            Ok(checked) => checked,
            Err(refusal) => return KubectlExecResult::not_run(refusal),
        };
        let files = match self.job_files(api_host, api_port) {
            Ok(files) => files,
            Err(error) => {
                return KubectlExecResult::not_run(format!(
                    "could not prepare ephemeral kubeconfig: {error}"
                ))
            }
        };
        let mut command = Command::new(&self.kubectl_binary);
        command.arg("--kubeconfig").arg(&files.kubeconfig);
        let has_request_timeout = args.iter().any(|arg| {
            let name = arg.replace('_', "-");
            name == "--request-timeout" || name.starts_with("--request-timeout=")
        });
        if !has_request_timeout {
            let limit = format_request_timeout(compute_request_timeout_ms(job.timeout_ms));
            command.arg(format!("--request-timeout={limit}"));
        }
        command
            .args(&args)
            .current_dir(files.dir.home())
            .env_clear()
            .env("PATH", &self.spawn_path)
            .env("HOME", files.dir.home())
            .env("KUBECACHEDIR", &files.cache)
            .env("KUBERC", "off")
            .env("KUBECTL_KUBERC", "false")
            .env("KUBECONFIG", &files.kubeconfig);
        let limit = Duration::from_millis(job.timeout_ms);
        let captured = capture_command(command, limit, MAX_OUTPUT_BYTES).await;
        report_of(&captured, limit)
    }

    fn job_files(&self, api_host: &str, api_port: &str) -> io::Result<JobFiles> {
        let dir = create_job_dir_in(&self.tmp_dir.join(JOB_DIR_PARENT_NAME))?;
        let cache = dir.private_dir("cache")?;
        let kubeconfig = dir.path().join("config");
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        // Only the agent's own user may read it. The agent runs in a Linux pod; elsewhere the
        // directory's own access rules apply.
        #[cfg(unix)]
        options.mode(0o600);
        let text = build_in_cluster_kubeconfig(
            api_host,
            api_port,
            self.pod_namespace.as_deref(),
            &self.service_account,
        );
        options.open(&kubeconfig)?.write_all(text.as_bytes())?;
        Ok(JobFiles {
            dir,
            cache,
            kubeconfig,
        })
    }
}

/// What is reported of a kubectl that had `limit` to run.
fn report_of(captured: &SandboxCapture, limit: Duration) -> KubectlExecResult {
    if let Some((_, error)) = &captured.spawn_error {
        return KubectlExecResult::not_run(format!("failed to spawn kubectl: {error}"));
    }
    let has_printed = [&captured.stdout, &captured.stderr]
        .iter()
        .any(|text| !text.trim().is_empty());
    let error_message = match captured.exit_code {
        Some(0) => None,
        Some(_) => {
            let last = captured
                .stderr
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .unwrap_or("kubectl exited with non-zero status");
            Some(last.chars().take(500).collect())
        }
        None if captured.timed_out => Some(stopped_at_its_limit(limit, has_printed)),
        None => Some(ended_by_a_signal(captured.signal)),
    };
    // Where the errors are cut once more, the output says so by itself.
    let stderr = if captured.stderr_truncated && captured.stderr.len() <= STDERR_MAX_BYTES {
        format!("... [earlier stderr truncated]\n{}", captured.stderr)
    } else {
        captured.stderr.clone()
    };
    KubectlExecResult {
        success: error_message.is_none(),
        output: format_kubectl_output(&captured.stdout, &stderr, MAX_OUTPUT_BYTES),
        exit_code: captured.exit_code,
        error_message,
    }
}

/// With output, the output says what kubectl was doing. With none at all it never heard back from
/// the API server, although every request had less time than kubectl itself: in a pod that is
/// nearly always a network policy.
fn stopped_at_its_limit(limit: Duration, has_printed: bool) -> String {
    let killed = format!("Killed (timeout {}ms)", limit.as_millis());
    if has_printed {
        return killed;
    }
    format!("{killed}: kubectl produced no output at all, so the in-cluster Kubernetes API server is probably unreachable from this agent. Check network policies that apply to the agent's pod.")
}

fn ended_by_a_signal(signal: Option<i32>) -> String {
    let signal = signal.map_or_else(|| "unknown".to_string(), |number| number.to_string());
    let hint = if signal == "9" {
        " The agent's pod may have run out of memory."
    } else {
        ""
    };
    format!("Killed (signal {signal}): kubectl was ended before it had finished.{hint}")
}
