//! A kubectl step on the Runner against Node's `KubectlExecutor`
//! (`packages/Runner/Services/KubectlExecutor.ts`): its argv, its run, and
//! how its result reads.

use ou_config::EnvSource;
use ou_runbook::{
    build_in_cluster_kubeconfig, build_kubeconfig, format_in_cluster_server_url,
    format_request_timeout, kubectl_request_timeout_ms, ClaimedRunnerJob, RunbookStepType,
    RunnerCapabilitySet, RunnerConfig, RunnerHeartbeatReply, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A Runner whose kubectl is a script with `body`, in `dir`.
fn runner_with_kubectl(
    dir: &Path,
    body: &str,
) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let kubectl = dir.join("kubectl");
    std::fs::write(&kubectl, format!("#!/bin/sh\n{body}\n"))?;
    std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755))?;
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-kubectl-tests",
    );
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
    executor.base_env_override = Some(env);
    executor.kubectl_binary = kubectl.to_string_lossy().into_owned();
    Ok(executor)
}

/// A token as a credential holds one, made when the test runs.
fn token() -> String {
    format!("tok-{}", Uuid::new_v4().simple())
}

/// The Kubernetes credential the server resolved for a job.
fn credential() -> Value {
    json!({"apiServerUrl": "https://k8s.example:6443/base?q=1", "token": token()})
}

fn kubectl(args: Value, timeout_in_ms: u64) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Kubectl,
        script: String::new(),
        payload: json!({ "args": args }),
        credential: Some(credential()),
        inputs: json!({}),
        trigger: None,
        timeout_in_ms,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

async fn run(
    body: &str,
    timeout_in_ms: u64,
) -> Result<RunnerJobResult, Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    Ok(runner_with_kubectl(dir.path(), body)?
        .execute(&kubectl(json!(["get", "pods"]), timeout_in_ms))
        .await)
}

fn failed(output: &str, exit_code: Option<i32>, message: &str) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: output.to_string(),
        structured_output: None,
        exit_code,
        error_message: Some(message.to_string()),
    }
}

#[tokio::test]
async fn a_kubectl_step_without_an_argv_is_refused_before_kubectl_runs() -> TestResult {
    let dir = TempDir::new()?;
    let marker = dir.path().join("ran");
    let runner = runner_with_kubectl(dir.path(), &format!("touch {}", marker.display()))?;
    for args in [
        Value::Null,
        json!([]),
        json!("get pods"),
        // A word that is not a string is not dropped: the command it
        // belongs to is refused whole.
        json!(["delete", 5, "pod", "web"]),
    ] {
        assert_eq!(
            runner.execute(&kubectl(args.clone(), 10_000)).await,
            failed("", None, "Kubectl job arrived without an argv to run."),
            "{args}"
        );
    }
    // A job with no instructions at all is refused first, in Node's words
    // (prepareStep).
    assert_eq!(
        runner
            .execute(&ClaimedRunnerJob {
                payload: Value::Null,
                ..kubectl(json!(["get", "pods"]), 10_000)
            })
            .await,
        failed("", None, "Kubectl step arrived without its instructions.")
    );
    assert!(!marker.exists());
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_reports_each_stream_apart() -> TestResult {
    assert_eq!(
        run("echo pods; echo warning >&2", 10_000).await?,
        RunnerJobResult {
            success: true,
            output: "[stdout]\npods\n\n[stderr]\nwarning\n".to_string(),
            structured_output: None,
            exit_code: Some(0),
            error_message: None,
        }
    );
    // A NUL byte is kept as U+FFFD.
    assert_eq!(
        run("printf 'a\\000b'", 10_000).await?.output,
        "[stdout]\na\u{FFFD}b"
    );
    Ok(())
}

#[tokio::test]
async fn a_failing_kubectl_step_gives_kubectls_reason() -> TestResult {
    assert_eq!(
        run(
            "echo first >&2; echo '  Error from server (Forbidden): no  ' >&2; echo >&2; exit 1",
            10_000
        )
        .await?,
        failed(
            "[stderr]\nfirst\n  Error from server (Forbidden): no  \n\n",
            Some(1),
            "Exit code 1: Error from server (Forbidden): no"
        )
    );
    assert_eq!(
        run("exit 2", 10_000).await?,
        failed("", Some(2), "Exit code 2")
    );
    assert_eq!(
        run("kill -TERM $$", 10_000).await?,
        failed("", None, "Ended by signal 15 (SIGTERM)")
    );
    // The reason is capped at 500 characters.
    let long = run("printf 'E%.0s' $(seq 600) >&2; exit 1", 10_000).await?;
    assert_eq!(
        long.error_message,
        Some(format!("Exit code 1: {}...", "E".repeat(500)))
    );
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_is_killed_at_its_timeout() -> TestResult {
    // Five seconds, so that what kubectl prints first is printed before its
    // time is up however loaded the machine is.
    let started = Instant::now();
    assert_eq!(
        run("echo partial; sleep 60", 5_000).await?,
        failed("[stdout]\npartial\n", None, "Killed (timeout 5000ms)")
    );
    // Killed at its timeout, long before its sleep would have ended.
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    // Killed without a word: the API server is likely out of reach.
    assert_eq!(
        run("sleep 30", 1_000).await?,
        failed(
            "",
            None,
            "Killed (timeout 1000ms): kubectl produced no output at all, so the Kubernetes API server at https://k8s.example:6443 is probably unreachable from this Runner. Check the API server address, the network path from the Runner (firewall, egress policy, proxy settings) and the CA certificate."
        )
    );
    // No timeout for 0.
    assert!(run("sleep 1.2", 0).await?.success);
    Ok(())
}

#[tokio::test]
async fn a_change_that_ran_out_of_time_may_have_reached_the_cluster() -> TestResult {
    for (body, timeout_in_ms, output) in [
        ("sleep 30", 1_000, ""),
        ("echo partial; sleep 60", 5_000, "[stdout]\npartial\n"),
    ] {
        let dir = TempDir::new()?;
        let mut runner = runner_with_kubectl(dir.path(), body)?;
        runner.config.kubectl_posture.allow_writes = true;
        let scale = json!(["scale", "deployment/web", "--replicas=3", "-n", "shop"]);
        let message = format!("Killed (timeout {timeout_in_ms}ms). The change may already have reached the cluster, which goes on with it when kubectl is gone: read with kubectl get what the command changes before running it again.");
        assert_eq!(
            runner.execute(&kubectl(scale, timeout_in_ms)).await,
            failed(output, None, &message)
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_keeps_the_end_of_stderr_and_cuts_stdout_to_fit() -> TestResult {
    let result = run(
        "head -c 1000100 /dev/zero | tr '\\0' a; printf 'x%.0s' $(seq 20000) >&2; echo END >&2",
        30_000,
    )
    .await?;
    let stderr = format!("{}END\n", "x".repeat(8_000 - 4));
    let stderr_section = format!("[stderr]\n... [earlier stderr truncated]\n{stderr}");
    let budget = 1_000_000 - stderr_section.len() - 1 - 9;
    assert_eq!(
        result.output,
        format!(
            "[stdout]\n{}\n... [output truncated: stdout cut at {budget} bytes; stderr follows]\n{stderr_section}",
            "a".repeat(budget)
        )
    );
    assert!(result.success);
    // Cut alone, stdout says nothing follows it.
    let alone = run("head -c 1000100 /dev/zero | tr '\\0' b", 30_000).await?;
    assert_eq!(
        alone.output,
        format!(
            "[stdout]\n{}\n... [output truncated: stdout cut at 999991 bytes]",
            "b".repeat(999_991)
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_that_cannot_start_says_why() -> TestResult {
    let dir = TempDir::new()?;
    let mut runner = runner_with_kubectl(dir.path(), "exit 0")?;
    runner.kubectl_binary = dir.path().join("missing").to_string_lossy().into_owned();
    assert_eq!(
        runner.execute(&kubectl(json!(["get", "pods"]), 10_000)).await,
        failed(
            "",
            None,
            "kubectl is not installed on this Runner. Use the oneuptime/runner image (which bundles kubectl) or install kubectl on the host."
        )
    );
    let not_executable = dir.path().join("not-executable");
    std::fs::write(&not_executable, "")?;
    runner.kubectl_binary = not_executable.to_string_lossy().into_owned();
    assert_eq!(
        runner
            .execute(&kubectl(json!(["get", "pods"]), 10_000))
            .await,
        failed("", None, "spawn kubectl EACCES")
    );
    Ok(())
}

/// A stand-in kubectl that writes down, in `record`, its argv, its
/// environment, where it ran, its kubeconfig, that file's mode and what its
/// HOME holds.
fn recording_runner(
    dir: &Path,
    record: &Path,
) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(record)?;
    let mut runner = runner_with_kubectl(
        dir,
        &format!(
            "rec='{}'\nprintf '%s\\n' \"$@\" > \"$rec/argv\"\nenv | sort > \"$rec/env\"\npwd > \"$rec/cwd\"\ncat \"$KUBECONFIG\" > \"$rec/kubeconfig\"\nstat -c %a \"$KUBECONFIG\" > \"$rec/mode\"\nls -A \"$HOME\" > \"$rec/home\"\necho ok",
            record.display()
        ),
    )?;
    runner.work_dir = Some(dir.join("work"));
    std::fs::create_dir_all(dir.join("work"))?;
    Ok(runner)
}

fn recorded(record: &Path, name: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(std::fs::read_to_string(record.join(name))?)
}

/// The names (and values) of what kubectl was handed, but what sh adds.
fn recorded_env(record: &Path) -> Result<BTreeMap<String, String>, Box<dyn std::error::Error>> {
    Ok(recorded(record, "env")?
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(name, _)| !["PWD", "SHLVL", "_", "OLDPWD"].contains(name))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect())
}

#[tokio::test]
async fn a_kubectl_step_reaches_the_cluster_its_credential_names_with_nothing_of_the_hosts(
) -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    let mut runner = recording_runner(dir.path(), &record)?;
    // What this host's environment holds never reaches kubectl, but its proxy.
    runner.base_env_override = Some(BTreeMap::from(
        [
            ("PATH", "/usr/bin:/bin"),
            ("KUBECONFIG", "/home/ops/.kube/config"),
            ("AWS_PROFILE", "production"),
            ("KUBECTL_EXTERNAL_DIFF", "rm -rf"),
            ("HTTPS_PROXY", "http://proxy.internal:3128"),
            ("NO_PROXY", ".internal"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string())),
    ));
    let token = token();
    let ca = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    let job = ClaimedRunnerJob {
        credential: Some(json!({
            "apiServerUrl": "https://k8s.example:6443",
            "token": token,
            "caCertificate": ca,
        })),
        ..kubectl(json!(["get", "pods", "-n", "web"]), 10_000)
    };
    // A kubeconfig directory a permissive umask left open is made private.
    let parent = dir.path().join("work").join("oneuptime-kubectl");
    std::fs::create_dir(&parent)?;
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755))?;
    let result = runner.execute(&job).await;
    assert_eq!(
        result,
        RunnerJobResult {
            success: true,
            output: "[stdout]\nok\n".to_string(),
            structured_output: None,
            exit_code: Some(0),
            error_message: None,
        }
    );
    let home = PathBuf::from(recorded(&record, "cwd")?.trim());
    let step_dir = home.parent().ok_or("kubectl ran in no step directory")?;
    // A directory of its own (Node's "job-..."), in the Runner's kubeconfig
    // directory.
    assert_eq!(step_dir.parent(), Some(parent.as_path()));
    assert!(
        step_dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("job-")),
        "{step_dir:?}"
    );
    let at = |name: &str| step_dir.join(name).display().to_string();
    // Its own kubeconfig, and each API call bounded inside the step's time.
    assert_eq!(
        recorded(&record, "argv")?,
        format!(
            "--kubeconfig\n{}\n--request-timeout=7s\nget\npods\n-n\nweb\n",
            at("config")
        )
    );
    assert_eq!(
        recorded_env(&record)?,
        BTreeMap::from(
            [
                ("HOME", at("home")),
                ("HTTPS_PROXY", "http://proxy.internal:3128".to_string()),
                ("KUBECACHEDIR", at("cache")),
                ("KUBECONFIG", at("config")),
                ("KUBECTL_KUBERC", "false".to_string()),
                ("KUBERC", "off".to_string()),
                ("NO_PROXY", ".internal".to_string()),
                ("PATH", "/usr/bin:/bin".to_string()),
            ]
            .map(|(name, value)| (name.to_string(), value)),
        )
    );
    assert_eq!(
        recorded(&record, "kubeconfig")?,
        build_kubeconfig("https://k8s.example:6443", &token, Some(ca))
    );
    assert_eq!(recorded(&record, "mode")?.trim(), "600");
    assert_eq!(recorded(&record, "home")?, "");
    // The token is in no argv, and is gone from disk once the step is done.
    assert!(!recorded(&record, "argv")?.contains(&token));
    assert!(!step_dir.exists());
    assert_eq!(std::fs::read_dir(&parent)?.count(), 0);
    assert_eq!(
        std::fs::metadata(&parent)?.permissions().mode() & 0o777,
        0o700
    );
    Ok(())
}

#[test]
fn a_kubeconfig_is_written_as_nodes() {
    assert_eq!(
        build_kubeconfig("https://k8s.example:6443", "a\"b", Some("CA")),
        "apiVersion: v1\nkind: Config\nclusters:\n- name: oneuptime\n  cluster:\n    server: \"https://k8s.example:6443\"\n    certificate-authority-data: Q0E=\nusers:\n- name: oneuptime\n  user:\n    token: \"a\\\"b\"\ncontexts:\n- name: oneuptime\n  context:\n    cluster: oneuptime\n    user: oneuptime\ncurrent-context: oneuptime\n"
    );
    // Without a CA, kubectl uses the host's trust store.
    assert!(
        !build_kubeconfig("https://k8s.example", "t", Some("")).contains("certificate-authority")
    );
    assert!(!build_kubeconfig("https://k8s.example", "t", None).contains("certificate-authority"));
    assert_eq!(
        build_in_cluster_kubeconfig("https://10.0.0.1:443", Path::new("/sa"), None),
        "apiVersion: v1\nkind: Config\nclusters:\n- name: in-cluster\n  cluster:\n    server: \"https://10.0.0.1:443\"\n    certificate-authority: \"/sa/ca.crt\"\nusers:\n- name: in-cluster\n  user:\n    tokenFile: \"/sa/token\"\ncontexts:\n- name: in-cluster\n  context:\n    cluster: in-cluster\n    user: in-cluster\ncurrent-context: in-cluster\n"
    );
    assert_eq!(
        format_in_cluster_server_url("fd00::1", "443"),
        "https://[fd00::1]:443"
    );
    assert_eq!(
        format_in_cluster_server_url("[fd00::1]", "443"),
        "https://[fd00::1]:443"
    );
    // Node's getRequestTimeoutMs and formatRequestTimeout.
    for (budget, timeout, written) in [
        (30_000, 24_000, "24s"),
        (120_000, 96_000, "96s"),
        (10_000, 7_000, "7s"),
        (3_000, 1_500, "1500ms"),
        (1_000, 500, "500ms"),
        (100, 100, "100ms"),
        (0, 100, "100ms"),
    ] {
        assert_eq!(kubectl_request_timeout_ms(budget), timeout, "{budget}");
        assert_eq!(format_request_timeout(timeout), written, "{budget}");
    }
}

#[tokio::test]
async fn a_request_timeout_the_step_gives_is_kept() -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    let runner = recording_runner(dir.path(), &record)?;
    runner
        .execute(&kubectl(
            json!(["get", "pods", "--request_timeout=3s"]),
            1_000,
        ))
        .await;
    assert!(!recorded(&record, "argv")?.contains("--request-timeout="));
    runner
        .execute(&kubectl(json!(["get", "pods"]), 1_000))
        .await;
    assert!(recorded(&record, "argv")?.contains("\n--request-timeout=500ms\n"));
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_without_a_usable_credential_never_runs_on_the_hosts_access() -> TestResult {
    let dir = TempDir::new()?;
    let marker = dir.path().join("ran");
    let runner = runner_with_kubectl(dir.path(), &format!("touch {}", marker.display()))?;
    for credential in [
        json!({"apiServerUrl": "https://k8s.example"}),
        json!({"token": token()}),
        json!({"apiServerUrl": "", "token": token()}),
        json!({}),
    ] {
        let job = ClaimedRunnerJob {
            credential: Some(credential.clone()),
            ..kubectl(json!(["get", "pods"]), 10_000)
        };
        assert_eq!(
            runner.execute(&job).await,
            failed(
                "",
                None,
                "The Kubernetes credential is missing an API server URL or token."
            ),
            "{credential}"
        );
    }
    // No credential: only the Kubernetes agent's in-cluster Runner may run
    // kubectl with its pod's own access, and this is not that Runner.
    for credential in [None, Some(Value::Null)] {
        let job = ClaimedRunnerJob {
            credential,
            ..kubectl(json!(["get", "pods"]), 10_000)
        };
        assert_eq!(
            runner.execute(&job).await.error_message.as_deref(),
            Some("This kubectl command has no Kubernetes credential, and only the in-cluster Runner installed by the Kubernetes agent chart may run kubectl with its pod's own ServiceAccount — this Runner is not that Runner (or is not running inside a cluster). Install the Kubernetes AI agent in that cluster (it ships with the Kubernetes agent chart: helm upgrade ... --reset-then-reuse-values --set aiAgent.enabled=true), or reach the cluster through a Runner with a Kubernetes credential.")
        );
    }
    assert!(!marker.exists());
    Ok(())
}

/// The Kubernetes agent's in-cluster Runner of cluster "Prod-EKS", its
/// pod's ServiceAccount mounted in `dir/sa`.
fn in_cluster_runner(
    dir: &Path,
    record: &Path,
) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let mut runner = recording_runner(dir, record)?;
    runner.config.is_kubernetes_agent_mode = true;
    runner.config.cluster_identifier = Some(" Prod-EKS ".to_string());
    runner.config.kubectl_posture.allow_writes = true;
    // The dashboard granted it OneUptime AI's commands.
    runner.standing.note_heartbeat(&RunnerHeartbeatReply {
        capabilities: Some(RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        }),
        is_global_runner: None,
        raised_log_level: None,
    });
    let sa = dir.join("sa");
    std::fs::create_dir_all(&sa)?;
    std::fs::write(sa.join("token"), "projected")?;
    std::fs::write(sa.join("ca.crt"), "CA")?;
    std::fs::write(sa.join("namespace"), "oneuptime-agent\n")?;
    runner.service_account_dir = sa;
    runner.base_env_override = Some(BTreeMap::from(
        [
            ("PATH", "/usr/bin:/bin"),
            ("KUBERNETES_SERVICE_HOST", "fd00::1"),
            ("KUBERNETES_SERVICE_PORT", "443"),
            ("HTTPS_PROXY", "http://proxy.internal:3128"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string())),
    ));
    Ok(runner)
}

fn in_cluster_job(args: Value, cluster: Option<&str>) -> ClaimedRunnerJob {
    let mut payload = json!({ "args": args });
    if let (Some(cluster), Some(payload)) = (cluster, payload.as_object_mut()) {
        payload.insert("clusterIdentifier".to_string(), json!(cluster));
    }
    ClaimedRunnerJob {
        origin: RunnerJobOrigin::AiInvestigation,
        payload,
        credential: None,
        ..kubectl(Value::Null, 10_000)
    }
}

#[tokio::test]
async fn the_agents_in_cluster_runner_uses_its_pods_access_for_its_own_cluster_alone() -> TestResult
{
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    let runner = in_cluster_runner(dir.path(), &record)?;
    let ran = runner
        .execute(&in_cluster_job(json!(["get", "pods"]), Some("prod-eks ")))
        .await;
    assert!(ran.success, "{ran:?}");
    assert_eq!(
        recorded(&record, "kubeconfig")?,
        build_in_cluster_kubeconfig(
            "https://[fd00::1]:443",
            &dir.path().join("sa"),
            Some("oneuptime-agent")
        )
    );
    // In-cluster, the host's proxy would only be in the way.
    assert!(!recorded_env(&record)?.contains_key("HTTPS_PROXY"));

    let marker = dir.path().join("record").join("argv");
    std::fs::remove_file(&marker)?;
    for (cluster, message) in [
        (
            Some("staging"),
            "Refused by the Runner: this kubectl command targets cluster \"staging\" but this Runner is the Kubernetes agent of cluster \"prod-eks\" and only runs credential-less kubectl for its own cluster. Check that this Runner was installed in that cluster (its ONEUPTIME_KUBERNETES_CLUSTER_NAME must match the cluster's identifier), or upgrade the Kubernetes agent chart so the Kubernetes AI agent replaces it.",
        ),
        (
            None,
            "Refused by the Runner: this kubectl command targets cluster \"(not specified)\" but this Runner is the Kubernetes agent of cluster \"prod-eks\" and only runs credential-less kubectl for its own cluster. Check that this Runner was installed in that cluster (its ONEUPTIME_KUBERNETES_CLUSTER_NAME must match the cluster's identifier), or upgrade the Kubernetes agent chart so the Kubernetes AI agent replaces it.",
        ),
    ] {
        let refused = runner
            .execute(&in_cluster_job(json!(["get", "pods"]), cluster))
            .await;
        assert_eq!(refused.error_message.as_deref(), Some(message));
    }
    // A write to the pod's own namespace, read from its ServiceAccount, is refused.
    let own = runner
        .execute(&ClaimedRunnerJob {
            origin: RunnerJobOrigin::AiRemediation,
            ..in_cluster_job(
                json!([
                    "rollout",
                    "restart",
                    "deployment/agent",
                    "-n",
                    "oneuptime-agent"
                ]),
                Some("prod-eks"),
            )
        })
        .await;
    assert!(
        own.error_message
            .as_deref()
            .is_some_and(|message| message.contains("oneuptime-agent")),
        "{own:?}"
    );
    assert!(!marker.exists());

    // Without the CA mounted, it says what is missing.
    std::fs::remove_file(dir.path().join("sa").join("ca.crt"))?;
    let no_ca = runner
        .execute(&in_cluster_job(json!(["get", "pods"]), Some("prod-eks")))
        .await;
    assert_eq!(
        no_ca.error_message,
        Some(format!(
            "Refused by the Runner: this kubectl command must run with the pod's own ServiceAccount, but {} is not mounted in this pod. Make sure the pod's ServiceAccount token is mounted (automountServiceAccountToken must not be false on the pod or its ServiceAccount).",
            dir.path().join("sa").join("ca.crt").display()
        ))
    );
    // Without its token, or outside a cluster, it is no in-cluster Runner.
    std::fs::remove_file(dir.path().join("sa").join("token"))?;
    let no_token = runner
        .execute(&in_cluster_job(json!(["get", "pods"]), Some("prod-eks")))
        .await;
    assert!(
        no_token.error_message.as_deref().is_some_and(
            |message| message.starts_with("This kubectl command has no Kubernetes credential")
        ),
        "{no_token:?}"
    );
    assert!(!marker.exists());
    Ok(())
}

#[tokio::test]
async fn a_kubeconfig_that_cannot_be_written_is_said_so() -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    let mut runner = in_cluster_runner(dir.path(), &record)?;
    // A temporary directory that is a file: no directory can be made in it.
    let file = dir.path().join("a-file");
    std::fs::write(&file, "")?;
    runner.work_dir = Some(file);
    let with_credential = runner
        .execute(&kubectl(json!(["get", "pods"]), 10_000))
        .await;
    assert!(
        with_credential.error_message.as_deref().is_some_and(
            |message| message.starts_with("Could not prepare the Kubernetes credential: ")
        ),
        "{with_credential:?}"
    );
    let in_cluster = runner
        .execute(&in_cluster_job(json!(["get", "pods"]), Some("prod-eks")))
        .await;
    assert!(
        in_cluster
            .error_message
            .as_deref()
            .is_some_and(|message| message
                .starts_with("Could not prepare the in-cluster kubeconfig for kubectl: ")),
        "{in_cluster:?}"
    );

    // A link where the Runner's kubeconfig directory belongs: nothing is
    // written where it leads, and kubectl never runs (Node's words).
    let work = dir.path().join("linked");
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir(&work)?;
    std::fs::create_dir(&elsewhere)?;
    std::os::unix::fs::symlink(&elsewhere, work.join("oneuptime-kubectl"))?;
    runner.work_dir = Some(work.clone());
    let linked = runner
        .execute(&kubectl(json!(["get", "pods"]), 10_000))
        .await;
    assert_eq!(
        linked.error_message,
        Some(format!(
            "Could not prepare the Kubernetes credential: {}/oneuptime-kubectl exists but is not a directory (a symlink or file is in its place).",
            work.display()
        ))
    );
    assert_eq!(std::fs::read_dir(&elsewhere)?.count(), 0);
    assert!(!record.join("argv").exists());
    Ok(())
}

#[tokio::test]
async fn an_in_cluster_kubectl_step_killed_without_a_word_names_the_in_cluster_api_server(
) -> TestResult {
    let dir = TempDir::new()?;
    let mut runner = in_cluster_runner(dir.path(), &dir.path().join("record"))?;
    let silent = dir.path().join("silent-kubectl");
    std::fs::write(&silent, "#!/bin/sh\nsleep 30\n")?;
    std::fs::set_permissions(&silent, std::fs::Permissions::from_mode(0o755))?;
    runner.kubectl_binary = silent.to_string_lossy().into_owned();
    let killed = runner
        .execute(&ClaimedRunnerJob {
            timeout_in_ms: 1_000,
            ..in_cluster_job(json!(["get", "pods"]), Some("prod-eks"))
        })
        .await;
    assert_eq!(
        killed,
        failed(
            "",
            None,
            "Killed (timeout 1000ms): kubectl produced no output at all, so the in-cluster Kubernetes API server is probably unreachable from this Runner. Check the API server address, the network path from the Runner (firewall, egress policy, proxy settings) and the CA certificate."
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_killed_without_a_word_names_its_api_server_as_node_does() -> TestResult {
    let dir = TempDir::new()?;
    let runner = runner_with_kubectl(dir.path(), "sleep 30")?;
    // What Node's describeApiServer gives for each (`${protocol}//${host}`).
    for (api_server_url, named) in [
        (
            "https://k8s.example:443/x",
            "the Kubernetes API server at https://k8s.example",
        ),
        (
            "https://user:pw@[fd00::1]:6443/",
            "the Kubernetes API server at https://[fd00::1]:6443",
        ),
        (
            "k8s.example:6443",
            "the Kubernetes API server at k8s.example://",
        ),
        // Node words this one so too.
        (
            "not a url",
            "the Kubernetes API server at the API server named in the Kubernetes credential",
        ),
    ] {
        let job = ClaimedRunnerJob {
            credential: Some(json!({"apiServerUrl": api_server_url, "token": token()})),
            ..kubectl(json!(["get", "pods"]), 1_000)
        };
        assert_eq!(
            runner.execute(&job).await,
            failed(
                "",
                None,
                &format!("Killed (timeout 1000ms): kubectl produced no output at all, so {named} is probably unreachable from this Runner. Check the API server address, the network path from the Runner (firewall, egress policy, proxy settings) and the CA certificate.")
            ),
            "{api_server_url}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn kubectl_runs_on_nodes_path_when_the_host_has_none() -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    let mut runner = recording_runner(dir.path(), &record)?;
    for path in [None, Some("")] {
        runner.base_env_override = Some(
            path.map(|path| BTreeMap::from([("PATH".to_string(), path.to_string())]))
                .unwrap_or_default(),
        );
        let ran = runner
            .execute(&kubectl(json!(["get", "pods"]), 10_000))
            .await;
        assert!(ran.success, "{ran:?}");
        assert_eq!(
            recorded_env(&record)?.get("PATH").map(String::as_str),
            Some("/usr/local/bin:/usr/bin:/bin"),
            "{path:?}"
        );
    }
    Ok(())
}
