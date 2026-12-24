//! How the code agent's sandbox driver runs a command, against Node's
//! (`packages/Runner/Sandbox/RunnerSandboxDriver.ts`, executeSpawnedCommand).

use ou_config::EnvSource;
use ou_runbook::{
    CodeAgentError, RunnerSandboxConfig, RunnerSandboxDriver, SandboxExecutionResult,
    SandboxRuntimeMode, SecretRedactor, MAX_SANDBOX_COMMAND_OUTPUT_BYTES,
    UNSANDBOXED_GLOBAL_RUNNER_REFUSAL,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn run(
    driver: &RunnerSandboxDriver,
    dir: &Path,
    command: &str,
    timeout: Duration,
) -> Result<SandboxExecutionResult, CodeAgentError> {
    driver
        .execute(
            dir,
            command,
            &BTreeMap::new(),
            timeout,
            &SecretRedactor::new(),
        )
        .await
}

async fn run_on_host(
    dir: &Path,
    command: &str,
    timeout: Duration,
) -> Result<SandboxExecutionResult, CodeAgentError> {
    run(
        &RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        dir,
        command,
        timeout,
    )
    .await
}

/// Whether the process `pid` has ended (gone, or a zombie waiting to be reaped),
/// waiting up to ten seconds for it to.
async fn ended(pid: &str) -> bool {
    for _ in 0..100 {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return true;
        };
        let state = stat.rsplit(')').next().unwrap_or_default().trim_start();
        if state.starts_with('Z') {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

fn stop(pid: &str) {
    let _ = std::process::Command::new("kill").arg(pid).status();
}

/// The time limit of a command that runs out of it: long enough that what it
/// does first (print, write a file) is done before its time is up however
/// loaded the machine is, and far shorter than the `sleep` that outlives it.
const OUT_OF_TIME: Duration = Duration::from_secs(5);

#[tokio::test]
async fn a_command_out_of_time_keeps_what_it_printed() -> TestResult {
    let dir = TempDir::new()?;
    let result = run_on_host(
        dir.path(),
        "echo started; echo warming up >&2; sleep 60",
        OUT_OF_TIME,
    )
    .await?;
    assert!(result.timed_out);
    assert_eq!(result.exit_code, None);
    assert_eq!(result.output, "started\nwarming up\n");
    Ok(())
}

#[tokio::test]
async fn a_command_out_of_time_is_killed_with_everything_it_started() -> TestResult {
    let dir = TempDir::new()?;
    let result = run_on_host(
        dir.path(),
        "sleep 60 & echo $! > background.pid; sleep 60",
        OUT_OF_TIME,
    )
    .await?;
    assert!(result.timed_out);
    let pid = fs::read_to_string(dir.path().join("background.pid"))?;
    let pid = pid.trim();
    let killed = ended(pid).await;
    stop(pid);
    assert!(killed, "a program the command started outlived it");
    Ok(())
}

#[tokio::test]
async fn a_command_is_done_when_it_exits_though_a_program_it_started_runs_on() -> TestResult {
    let dir = TempDir::new()?;
    let started = Instant::now();
    let result = run_on_host(
        dir.path(),
        "sleep 60 & echo $! > background.pid; echo started",
        Duration::from_secs(30),
    )
    .await?;
    let pid = fs::read_to_string(dir.path().join("background.pid"))?;
    stop(pid.trim());
    assert!(!result.timed_out);
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.output, "started\n");
    // Node waits two seconds after the exit for the rest of the output, no
    // more: done with room for a loaded machine, long before the time limit
    // or the program it started would have ended.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    Ok(())
}

#[tokio::test]
async fn output_reads_in_the_order_it_was_printed() -> TestResult {
    let dir = TempDir::new()?;
    let result = run_on_host(
        dir.path(),
        "echo one; sleep 0.3; echo two >&2; sleep 0.3; printf three",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(result.output, "one\ntwo\nthree");
    Ok(())
}

#[tokio::test]
async fn a_command_gets_no_input() -> TestResult {
    // A command that waits for input fails at once rather than at its time limit.
    let dir = TempDir::new()?;
    let result = run_on_host(
        dir.path(),
        "read -r line; echo \"read $?\"",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(result.output, "read 1\n");
    Ok(())
}

#[tokio::test]
async fn a_container_out_of_time_is_removed() -> TestResult {
    // An engine that logs how it was called and runs a "container" that never ends.
    let dir = TempDir::new()?;
    let engine = dir.path().join("engine");
    let calls = dir.path().join("calls.log");
    fs::write(
        &engine,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nif [ \"$1\" = run ]; then echo container up; exec sleep 30; fi\n",
            calls.display()
        ),
    )?;
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o755))?;
    let workspace = dir.path().join("workspace");
    fs::create_dir(&workspace)?;
    let driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Docker,
        engine_binary: Some(engine.display().to_string()),
        ..RunnerSandboxConfig::default()
    });

    let result = run(&driver, &workspace, "npm test", OUT_OF_TIME).await?;
    assert!(result.timed_out);
    assert_eq!(result.output, "container up\n");
    let log = fs::read_to_string(&calls)?;
    let lines: Vec<&str> = log.lines().collect();
    let name = lines
        .first()
        .and_then(|run| run.split(" --name ").nth(1))
        .and_then(|rest| rest.split(' ').next())
        .ok_or("the container was not named")?;
    assert_eq!(lines.get(1), Some(&format!("rm -f {name}").as_str()));
    Ok(())
}

#[tokio::test]
async fn the_container_engine_runs_without_the_runners_own_settings() -> TestResult {
    // Node runs the engine with withoutRunnerOwnEnvironment(process.env): its key and
    // settings are nothing the engine, its plugins or credential helpers need. Each
    // test runs in a process of its own, so these stay here.
    std::env::set_var("ONEUPTIME_RUNNER_PROBE_KEY", "runner-secret");
    std::env::set_var("CODE_AGENT_PROBE", "visible");
    let dir = TempDir::new()?;
    let engine = dir.path().join("engine");
    let calls = dir.path().join("calls.log");
    fs::write(
        &engine,
        format!(
            "#!/bin/sh\nseen=\"key=$ONEUPTIME_RUNNER_PROBE_KEY probe=$CODE_AGENT_PROBE\"\n\
             echo \"$1 $seen\" >> '{}'\n\
             case \"$1\" in\ninfo) echo \"Server Version: 1.0 $seen\";;\nrun) echo \"$seen\"; exec sleep 30;;\nesac\n",
            calls.display()
        ),
    )?;
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o755))?;
    let workspace = dir.path().join("workspace");
    fs::create_dir(&workspace)?;
    let driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Podman,
        engine_binary: Some(engine.display().to_string()),
        ..RunnerSandboxConfig::default()
    });

    assert_eq!(
        driver.verify().await.engine_version.as_deref(),
        Some("1.0 key= probe=visible")
    );
    let result = run(&driver, &workspace, "npm test", OUT_OF_TIME).await?;
    assert_eq!(result.output, "key= probe=visible\n");
    assert_eq!(
        fs::read_to_string(&calls)?,
        "info key= probe=visible\nrun key= probe=visible\nrm key= probe=visible\n"
    );
    Ok(())
}

/// A container engine at `dir/name` running `script` (a POSIX shell script body).
fn fake_engine(dir: &Path, name: &str, script: &str) -> Result<String, std::io::Error> {
    let engine = dir.join(name);
    fs::write(&engine, format!("#!/bin/sh\n{script}\n"))?;
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o755))?;
    Ok(engine.display().to_string())
}

fn container(mode: SandboxRuntimeMode, engine: String) -> RunnerSandboxDriver {
    RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode,
        engine_binary: Some(engine),
        ..RunnerSandboxConfig::default()
    })
}

#[tokio::test]
async fn host_mode_has_no_engine_to_ask() -> TestResult {
    let own = RunnerSandboxDriver::new(RunnerSandboxConfig::default())
        .verify()
        .await;
    assert!(own.verified && !own.is_isolated);
    assert_eq!(own.engine_binary, None);
    assert_eq!(
        own.reason.as_deref(),
        Some("host (self-hosted project runner)")
    );
    let global = RunnerSandboxDriver::new(RunnerSandboxConfig {
        require_isolated_sandbox: true,
        ..RunnerSandboxConfig::default()
    })
    .verify()
    .await;
    assert!(!global.verified);
    assert_eq!(
        global.reason.as_deref(),
        Some(UNSANDBOXED_GLOBAL_RUNNER_REFUSAL)
    );
    Ok(())
}

#[tokio::test]
async fn a_command_the_sandbox_cannot_run_is_an_error() -> TestResult {
    let dir = TempDir::new()?;
    let global_host = RunnerSandboxDriver::new(RunnerSandboxConfig {
        require_isolated_sandbox: true,
        ..RunnerSandboxConfig::default()
    });
    assert_eq!(
        run(&global_host, dir.path(), "npm test", Duration::from_secs(5))
            .await
            .err(),
        Some(CodeAgentError::SandboxRefused(
            UNSANDBOXED_GLOBAL_RUNNER_REFUSAL.to_string()
        ))
    );
    let engine = fake_engine(dir.path(), "engine", "exit 0")?;
    // The host's root is no workspace to mount.
    assert!(matches!(
        run(
            &container(SandboxRuntimeMode::Docker, engine),
            Path::new("/"),
            "npm test",
            Duration::from_secs(5)
        )
        .await,
        Err(CodeAgentError::SandboxRefused(_))
    ));
    assert_eq!(
        run(
            &container(
                SandboxRuntimeMode::Docker,
                "/nonexistent/engine".to_string()
            ),
            dir.path(),
            "npm test",
            Duration::from_secs(5)
        )
        .await
        .err(),
        Some(CodeAgentError::Io(
            "failed to spawn command: No such file or directory (os error 2)".to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn output_printed_just_after_the_command_exits_is_kept() -> TestResult {
    let dir = TempDir::new()?;
    let result = run_on_host(
        dir.path(),
        "(sleep 0.3; echo late) & echo early",
        Duration::from_secs(10),
    )
    .await?;
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.output, "early\nlate\n");
    Ok(())
}

#[test]
fn a_container_gets_only_the_settings_it_is_allowed() {
    assert_eq!(SandboxRuntimeMode::Host.default_engine_binary(), None);
    let driver = RunnerSandboxDriver::new(RunnerSandboxConfig::default());
    let caller: BTreeMap<String, String> = [("EDITOR", "vim"), ("LANG", "C"), ("AWS_SECRET", "x")]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let allowed: Vec<(String, String)> = driver.filter_container_env(&caller).into_iter().collect();
    assert_eq!(
        allowed,
        [
            ("CI", "true"),
            ("HOME", "/tmp"),
            ("LANG", "C"),
            ("LC_ALL", "C.UTF-8"),
            ("TERM", "dumb"),
            ("TMPDIR", "/tmp"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()))
    );
}

#[tokio::test]
async fn huge_stdout_and_stderr_are_bounded_without_deadlock_or_oom() -> TestResult {
    let dir = TempDir::new()?;
    // Emit >5.5 MiB across both stdout and stderr so any unbounded buffer would allocate
    // multiple megabytes and any pipe-drain deadlock would hang until timeout.
    let result = run_on_host(
        dir.path(),
        "printf 'START-MARKER\\n'; \
         head -c 3145728 /dev/zero | tr '\\0' 'A'; \
         head -c 2621440 /dev/zero | tr '\\0' 'B' >&2; \
         printf '\\nEND-MARKER\\n'",
        Duration::from_secs(30),
    )
    .await?;
    assert!(!result.timed_out);
    assert_eq!(result.exit_code, Some(0));
    assert!(
        result.output.len() <= MAX_SANDBOX_COMMAND_OUTPUT_BYTES + 256,
        "output length {} exceeded bounded cap {}",
        result.output.len(),
        MAX_SANDBOX_COMMAND_OUTPUT_BYTES
    );
    assert!(result.output.starts_with("START-MARKER\n"));
    assert!(
        result.output.contains("bytes of output left out"),
        "expected truncation marker in bounded output"
    );
    assert!(result.output.ends_with("\nEND-MARKER\n"));
    Ok(())
}

#[tokio::test]
async fn runaway_output_command_that_times_out_stays_bounded() -> TestResult {
    let dir = TempDir::new()?;
    let result = run_on_host(
        dir.path(),
        "printf 'RUNAWAY-HEAD\\n'; while true; do printf '%01024d\\n' 0; done",
        Duration::from_secs(1),
    )
    .await?;
    assert!(result.timed_out);
    assert_eq!(result.exit_code, None);
    assert!(
        result.output.len() <= MAX_SANDBOX_COMMAND_OUTPUT_BYTES + 256,
        "timed-out runaway output length {} exceeded bounded cap {}",
        result.output.len(),
        MAX_SANDBOX_COMMAND_OUTPUT_BYTES
    );
    assert!(result.output.starts_with("RUNAWAY-HEAD\n"));
    Ok(())
}

/// The environment a container is given, by name.
fn env_of(args: &[String]) -> BTreeMap<&str, &str> {
    args.windows(2)
        .filter(|pair| pair[0] == "-e")
        .filter_map(|pair| pair[1].split_once('='))
        .collect()
}

#[test]
fn a_command_in_the_container_has_a_home_it_can_write_to_and_runs_in_bash() -> TestResult {
    let workspace = TempDir::new()?;
    let driver = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Docker,
        // Even where the operator lets the Runner's own through: they are folders of the host.
        extra_env_allowlist: vec!["HOME".to_string(), "TMPDIR".to_string()],
        ..RunnerSandboxConfig::default()
    });
    let runners = [
        ("HOME", "/home/runner"),
        ("TMPDIR", "/var/tmp"),
        ("TZ", "UTC"),
    ]
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .into();
    let (_, args) = driver.build_container_argv(workspace.path(), "npm test", &runners, "c")?;
    assert_eq!(
        env_of(&args),
        BTreeMap::from([
            ("CI", "true"),
            ("HOME", "/tmp"),
            ("LANG", "C.UTF-8"),
            ("LC_ALL", "C.UTF-8"),
            ("TERM", "dumb"),
            ("TMPDIR", "/tmp"),
            ("TZ", "UTC"),
        ])
    );
    let ran = ["node:22-bookworm-slim", "bash", "-c", "npm test"].map(str::to_string);
    assert!(args.ends_with(&ran), "{args:?}");
    Ok(())
}

/// The sandbox settings `vars` give, each named without `ONEUPTIME_RUNNER_SANDBOX_`.
fn settings(vars: &[(&str, &str)]) -> RunnerSandboxConfig {
    let mut env = EnvSource::new();
    for (name, value) in vars {
        env.set(format!("ONEUPTIME_RUNNER_SANDBOX_{name}"), *value);
    }
    RunnerSandboxConfig::from_env(&env, false)
}

#[tokio::test]
async fn a_setup_command_gets_a_network_only_when_it_is_named_with_the_hosts_it_reaches(
) -> TestResult {
    let dir = TempDir::new()?;
    let engine = fake_engine(dir.path(), "engine", "echo \"$*\"")?;
    let network = ("EGRESS_NETWORK", "ou-egress");
    let hosts = ("ALLOWED_EGRESS_HOSTS", "registry.npmjs.org, *.example.com");
    let allowed = ("NETWORK_POLICY", "allowlisted-egress");
    for (vars, gets_it, asked_for_one) in [
        (vec![network, hosts], true, true),
        (vec![network, hosts, allowed], true, true),
        (
            vec![network, hosts, ("NETWORK_POLICY", "none")],
            false,
            true,
        ),
        (vec![network, allowed], false, true),
        (vec![hosts, allowed], false, true),
        (vec![hosts], false, false),
        (vec![], false, false),
    ] {
        let mode = [("MODE", "docker"), ("ENGINE_BINARY", engine.as_str())];
        let config = settings(&[&mode[..], &vars[..]].concat());
        // An operator who asked for a network that no command gets is told what is missing.
        assert_eq!(
            config.unused_network().is_some(),
            asked_for_one && !gets_it,
            "{vars:?}"
        );
        let ran = RunnerSandboxDriver::new(config)
            .execute_stage(
                "setup",
                dir.path(),
                "npm ci",
                &BTreeMap::new(),
                Duration::from_secs(10),
                &SecretRedactor::new(),
            )
            .await?;
        assert_eq!(
            ran.output.contains("--network=ou-egress "),
            gets_it,
            "{vars:?}: {}",
            ran.output
        );
        assert_eq!(ran.output.contains("--network=none "), !gets_it, "{vars:?}");
        assert_eq!(
            ran.output.contains(
                "ONEUPTIME_SANDBOX_ALLOWED_EGRESS_HOSTS=registry.npmjs.org,*.example.com "
            ),
            gets_it,
            "{vars:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_sandbox_setting_that_cannot_be_used_is_refused_by_its_name() -> TestResult {
    let dir = TempDir::new()?;
    let asked = dir.path().join("asked");
    let engine = fake_engine(
        dir.path(),
        "engine",
        &format!("echo \"$*\" >> '{}'", asked.display()),
    )?;
    for (name, values) in [
        (
            "USER",
            &[
                "root",
                "0",
                "00",
                "0:65532",
                "65532:Root",
                "65532:0",
                "a:b:c",
                "-u",
                "65532:",
                "no one",
            ][..],
        ),
        ("IMAGE", &["--privileged", "node 22", "node;sh"]),
        ("RUNTIME", &["--privileged", "/usr/bin/runsc", "run sc"]),
        (
            "EGRESS_NETWORK",
            &[
                "host",
                "Bridge",
                "default",
                "none",
                "container:database",
                "ns:/proc/1/ns/net",
                "my network",
                "--privileged",
            ],
        ),
        (
            "ALLOWED_EGRESS_HOSTS",
            &[
                "*",
                "localhost",
                "app.localhost",
                "database.local",
                "metadata.google.internal",
                "10.0.0.5",
                "169.254.169.254",
                "127.1",
                "registry.npmjs.org:443",
                "https://registry.npmjs.org",
                "registry",
                "-a.example.com",
                "[::1]",
            ],
        ),
        (
            "EGRESS_PROXY_URL",
            &[
                "proxy.example.com:3128",
                "socks5://proxy.example.com",
                "http://runner:pass word@proxy.example.com",
            ],
        ),
        ("SECCOMP_PROFILE", &["a profile.json", "a.json,unconfined"]),
    ] {
        for value in values {
            let config = settings(&[
                ("MODE", "docker"),
                ("ENGINE_BINARY", &engine),
                (name, value),
            ]);
            let problems = config.problems();
            let [problem] = &problems[..] else {
                return Err(format!("{name}={value}: {problems:?}").into());
            };
            assert!(
                problem.starts_with(&format!("ONEUPTIME_RUNNER_SANDBOX_{name} ")),
                "{problem}"
            );
            assert!(!problem.contains("pass word"), "{problem}");
            let driver = RunnerSandboxDriver::new(config);
            let found = driver.verify().await;
            assert!(!found.verified, "{name}={value}");
            assert_eq!(found.reason.as_ref(), Some(problem));
            assert_eq!(
                run(&driver, dir.path(), "npm test", Duration::from_secs(5))
                    .await
                    .err(),
                Some(CodeAgentError::SandboxRefused(problem.clone()))
            );
        }
    }
    assert!(!asked.exists(), "the engine was asked to run something");

    let usable = settings(&[
        ("MODE", "docker"),
        ("USER", "node:1000"),
        (
            "IMAGE",
            "registry.example.com:5000/tools/node@sha256:0123abcd",
        ),
        ("RUNTIME", "io.containerd.runsc.v1"),
        ("EGRESS_NETWORK", "ou-egress_1.internal"),
        (
            "ALLOWED_EGRESS_HOSTS",
            "registry.npmjs.org,*.example.com,3.example.com",
        ),
        ("EGRESS_PROXY_URL", "http://runner:password@10.0.0.5:3128"),
        ("SECCOMP_PROFILE", "/etc/oneuptime/seccomp.json"),
    ]);
    assert_eq!(usable.problems(), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn the_container_engine_itself_is_asked_and_for_the_runtime() -> TestResult {
    const DOCKER: &str =
        r#"echo '{"ServerVersion":"27.3.1","Runtimes":{"runc":{"path":"runc"},"runsc":{}}}'"#;
    const PODMAN: &str =
        r#"echo '{"host":{"ociRuntime":{"name":"crun"}},"version":{"Version":"5.2.0"}}'"#;
    const PLAIN: &str = "printf 'Server:\\n Server Version: 24.0\\n Runtimes: runc runsc\\n'";
    // A client alone: it ends badly, or, as some versions do, well.
    const NO_SERVER: &str = "echo 'Cannot connect to the server' >&2; exit 1";
    const NO_SERVER_AND_WELL: &str =
        r#"echo '{"ServerVersion":""}'; echo 'Cannot connect to the server' >&2"#;
    let dir = TempDir::new()?;
    for (at, (mode, answer, version, why)) in [
        (SandboxRuntimeMode::Docker, DOCKER, Some("27.3.1"), None),
        (SandboxRuntimeMode::GVisor, DOCKER, Some("27.3.1"), None),
        (
            SandboxRuntimeMode::Kata,
            DOCKER,
            Some("27.3.1"),
            Some("has no runtime \"kata-runtime\""),
        ),
        (SandboxRuntimeMode::Podman, PODMAN, Some("5.2.0"), None),
        (SandboxRuntimeMode::GVisor, PLAIN, Some("24.0"), None),
        (
            SandboxRuntimeMode::Kata,
            PLAIN,
            Some("24.0"),
            Some("has no runtime \"kata-runtime\""),
        ),
        (
            SandboxRuntimeMode::Docker,
            NO_SERVER,
            None,
            Some("is not available: Cannot connect to the server"),
        ),
        (
            SandboxRuntimeMode::Docker,
            NO_SERVER_AND_WELL,
            None,
            Some("is not available: Cannot connect to the server"),
        ),
        (
            SandboxRuntimeMode::Docker,
            "exit 3",
            None,
            Some("is not available: asked about itself, it ended with exit status: 3."),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let engine = fake_engine(
            dir.path(),
            &format!("engine-{at}"),
            &format!("[ \"$*\" = 'info --format {{{{json .}}}}' ] || exit 9\n{answer}"),
        )?;
        let found = container(mode, engine.clone()).verify().await;
        assert_eq!(found.verified, why.is_none(), "{answer}: {found:?}");
        assert_eq!(found.is_isolated, why.is_none());
        assert_eq!(found.engine_version.as_deref(), version, "{answer}");
        assert_eq!(found.engine_binary, Some(engine));
        assert_eq!(found.oci_runtime.as_deref(), mode.default_oci_runtime());
        match why {
            None => assert_eq!(found.reason, None),
            Some(why) => assert!(
                found.reason.as_deref().unwrap_or_default().contains(why),
                "{found:?}"
            ),
        }
    }

    let missing = "/nonexistent/engine".to_string();
    assert_eq!(
        container(SandboxRuntimeMode::Docker, missing)
            .verify()
            .await
            .reason
            .as_deref(),
        Some(
            "The container engine \"/nonexistent/engine\" is not available: No such file or \
             directory (os error 2)."
        )
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_container_engine_that_does_not_answer_is_not_waited_for() -> TestResult {
    let dir = TempDir::new()?;
    let engine = fake_engine(dir.path(), "engine", "exec sleep 60")?;
    let found = container(SandboxRuntimeMode::Docker, engine).verify().await;
    assert!(!found.verified);
    let reason = found.reason.unwrap_or_default();
    assert!(
        reason.ends_with("is not available: it did not answer within 10 seconds."),
        "{reason}"
    );
    Ok(())
}

#[tokio::test]
async fn a_global_runner_runs_commands_only_in_a_sandbox_that_answered() -> TestResult {
    let dir = TempDir::new()?;
    let engine = fake_engine(
        dir.path(),
        "engine",
        r#"[ "$1" = info ] && echo '{"ServerVersion":"27.3.1","Runtimes":{"runsc":{}}}'"#,
    )?;
    let global = |mode| {
        RunnerSandboxDriver::new(RunnerSandboxConfig {
            mode,
            engine_binary: Some(engine.clone()),
            require_isolated_sandbox: true,
            ..RunnerSandboxConfig::default()
        })
    };
    let refused = Some(CodeAgentError::SandboxRefused(
        UNSANDBOXED_GLOBAL_RUNNER_REFUSAL.to_string(),
    ));
    for (mode, is_asked, runs) in [
        (SandboxRuntimeMode::GVisor, false, false),
        (SandboxRuntimeMode::GVisor, true, true),
        // The engine has no such runtime.
        (SandboxRuntimeMode::Kata, true, false),
        (SandboxRuntimeMode::Host, true, false),
    ] {
        let mut driver = global(mode);
        if is_asked {
            let found = driver.verify().await;
            driver = driver.with_verification(Some(found));
        }
        assert_eq!(driver.can_run_commands(), runs, "{mode:?}");
        let ran = run(&driver, dir.path(), "npm test", Duration::from_secs(10)).await;
        assert_eq!(ran.err(), refused.clone().filter(|_| !runs), "{mode:?}");
        // What a heartbeat says of it.
        let report = driver.capability_report();
        assert_eq!(report["mode"], json!(mode));
        assert_eq!(report["verified"], json!(runs));
        assert_eq!(report["canRunCodeFixCommandsOnGlobalRunner"], json!(runs));
        assert_eq!(report["verification"].is_null(), !is_asked);
        if is_asked {
            assert_eq!(report["verification"]["verified"], json!(runs));
            assert_eq!(report["verification"]["reason"].is_null(), runs);
        }
    }

    // On a project's own Runner the commands run on the host, which is no sandbox: they do,
    // and the heartbeat calls nothing verified.
    let own = RunnerSandboxDriver::new(RunnerSandboxConfig::default());
    let found = own.verify().await;
    assert!(found.verified && !found.is_isolated);
    let own = own.with_verification(Some(found));
    assert!(own.can_run_commands());
    assert_eq!(own.capability_report()["verified"], json!(false));
    assert_eq!(own.capability_report()["isIsolated"], json!(false));
    Ok(())
}
