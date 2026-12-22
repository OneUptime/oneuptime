//! How the code agent's sandbox driver runs a command, against Node's
//! (`packages/Runner/Sandbox/RunnerSandboxDriver.ts`, executeSpawnedCommand).

use ou_runbook::{
    CodeAgentError, RunnerSandboxConfig, RunnerSandboxDriver, SandboxExecutionResult,
    SandboxRuntimeMode, SecretRedactor, MAX_SANDBOX_COMMAND_OUTPUT_BYTES,
    UNSANDBOXED_GLOBAL_RUNNER_REFUSAL,
};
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
             case \"$1\" in\n--version) echo \"engine 1.0 $seen\";;\nrun) echo \"$seen\"; exec sleep 30;;\nesac\n",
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

    assert_eq!(driver.verify().await?, "engine 1.0 key= probe=visible");
    let result = run(&driver, &workspace, "npm test", OUT_OF_TIME).await?;
    assert_eq!(result.output, "key= probe=visible\n");
    assert_eq!(
        fs::read_to_string(&calls)?,
        "--version key= probe=visible\nrun key= probe=visible\nrm key= probe=visible\n"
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
async fn the_sandbox_is_checked_before_a_runner_starts() -> TestResult {
    let dir = TempDir::new()?;
    let refused = Some(CodeAgentError::SandboxRefused(
        UNSANDBOXED_GLOBAL_RUNNER_REFUSAL.to_string(),
    ));
    assert_eq!(
        RunnerSandboxDriver::new(RunnerSandboxConfig::default())
            .verify()
            .await?,
        "host (self-hosted project runner)"
    );
    let global_host = RunnerSandboxDriver::new(RunnerSandboxConfig {
        require_isolated_sandbox: true,
        ..RunnerSandboxConfig::default()
    });
    assert_eq!(global_host.verify().await.err(), refused);
    // A container run as root is refused before the engine is asked anything.
    let as_root = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Docker,
        user: "root".to_string(),
        ..RunnerSandboxConfig::default()
    });
    assert!(matches!(
        as_root.verify().await,
        Err(CodeAgentError::SandboxRefused(_))
    ));
    let missing = "/nonexistent/engine".to_string();
    assert_eq!(
        container(SandboxRuntimeMode::Docker, missing.clone())
            .verify()
            .await
            .err(),
        Some(CodeAgentError::SandboxRefused(format!(
            "sandbox runtime `{missing}` is unavailable: No such file or directory (os error 2)"
        )))
    );
    let broken = fake_engine(dir.path(), "broken", "exit 3")?;
    assert_eq!(
        container(SandboxRuntimeMode::Docker, broken.clone())
            .verify()
            .await
            .err(),
        Some(CodeAgentError::SandboxRefused(format!(
            "sandbox runtime `{broken} --version` failed with status exit status: 3"
        )))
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
            ("CI".to_string(), "true".to_string()),
            ("LANG".to_string(), "C".to_string())
        ]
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
