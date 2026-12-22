//! A global Runner's JavaScript step, kept apart as the Runner's image keeps it: the launcher,
//! its step side and the no-network filter this package builds (`src/bin`), run as the Runner
//! runs them (Node's `SandboxProcess`, `SandboxIdentity` and `SandboxNetwork` suites, and its
//! image's runtime suite against a step that got out of its isolate).
//!
//! - Off the network: a step's process may open no socket, even with code that got out of the
//!   interpreter; the Runner's real step runs under the filter.
//! - A user of its own: in the image the launcher is setuid root, `root:nonroot`, mode 4750. The
//!   tests that need that install a copy so, with `sudo -n` (or as root), in a temporary folder
//!   every user may enter, beside copies of the other programs, and run the Runner's side as this
//!   test's own user, as the image runs it as `nonroot`. Where neither root nor `sudo -n` is
//!   there, they say so and check nothing; CI's runners have `sudo -n`.
//! - Its end: everything a step started dies at its deadline: as the Runner's user its process
//!   group is killed; as a user of its own the launcher's end ends it, and the launcher's `reap`
//!   whatever its user still runs.
//!
//! Each test that runs steps as users of their own keeps a range of users to itself, so tests
//! running at once never share one.

use ou_js_step_sandbox::identity::{live_processes_of_user, ProcessStatus};
use ou_runbook::js_step_process::{
    ProcessJsStepEvaluator, StepProcessCommand, RUN_JAVASCRIPT_STEP_FLAG,
    STEP_RAN_OUT_OF_TIME_MESSAGE,
};
use ou_runbook::js_step_sandbox::StepSandboxPrograms;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const LAUNCHER: &str = env!("CARGO_BIN_EXE_javascript-sandbox");
const STEP_SIDE: &str = env!("CARGO_BIN_EXE_javascript-sandbox-step");
const NO_NETWORK: &str = env!("CARGO_BIN_EXE_javascript-sandbox-no-network");
const RUNNER: &str = env!("CARGO_BIN_EXE_oneuptime-runner");

/// A marker no other process's command line holds, for a test to find its own processes by.
fn marker() -> String {
    format!(
        "{}{:09}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default()
    )
}

/// The processes here whose command line holds `needle`.
fn processes_with(needle: &str) -> Vec<String> {
    ou_js_step_sandbox::identity::process_ids()
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .map(|line| String::from_utf8_lossy(&line).replace('\0', " "))
                .is_ok_and(|line| line.contains(needle))
        })
        .collect()
}

/// The processes here whose `argv[0]` is `program` (matching the step binary itself once
/// `javascript-sandbox` / `javascript-sandbox-step` / `javascript-sandbox-no-network` have
/// finished setting up uid/seccomp and `exec`ed it, never the wrapper before seccomp is loaded).
fn processes_running(program: &str) -> Vec<String> {
    ou_js_step_sandbox::identity::process_ids()
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .ok()
                .and_then(|line| {
                    line.split(|&byte| byte == 0)
                        .next()
                        .map(|arg0| arg0 == program.as_bytes())
                })
                .unwrap_or(false)
        })
        .collect()
}

/// Whether the process `pid` still runs (a zombie does not).
fn is_running(pid: &str) -> bool {
    ProcessStatus::of(pid).is_some_and(|status| !matches!(status.state, Some('Z' | 'X')))
}

/// Waits up to `limit` for `condition`.
fn eventually(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    condition()
}

/// A bash script standing in for a step that got out of its interpreter, through the filter.
fn under_the_filter(script: &str, args: &[&str]) -> TestResult<std::process::Output> {
    Ok(Command::new(NO_NETWORK)
        .args(["/bin/bash", "-c", script, "escaped"])
        .args(args)
        .output()?)
}

/// What bash tries to reach: a TCP and a UDP socket to `port` on IPv4, and a TCP one on IPv6.
const OPEN_SOCKETS: &str = r#"
for target in "/dev/tcp/127.0.0.1/$1" "/dev/udp/127.0.0.1/$1" "/dev/tcp/::1/$1"; do
  if (exec 3<>"$target") 2>/dev/null; then echo "opened $target"; else echo "refused $target"; fi
done
grep -E '^(NoNewPrivs|Seccomp):' /proc/self/status
"#;

/// Proof: a step's process can open no socket, whatever code it runs. A stand-in for code that
/// got out of the interpreter, run through the image's filter as the Runner runs a step, is
/// refused a TCP and a UDP socket on IPv4 and a TCP socket on IPv6, and its process holds the
/// filter and `no_new_privs`; the same script without the filter reaches the test's listener,
/// so the refusal is the filter's.
#[test]
fn a_steps_process_may_open_no_socket_even_with_code_that_got_out_of_its_interpreter() -> TestResult
{
    let check = Command::new(NO_NETWORK).arg("check").status()?;
    assert_eq!(
        check.code(),
        Some(0),
        "the kernel lets a process filter its calls"
    );

    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port().to_string();

    let filtered = under_the_filter(OPEN_SOCKETS, &[&port])?;
    let said = String::from_utf8_lossy(&filtered.stdout);
    assert!(filtered.status.success(), "{said}");
    for target in [
        "/dev/tcp/127.0.0.1/",
        "/dev/udp/127.0.0.1/",
        "/dev/tcp/::1/",
    ] {
        assert!(said.contains(&format!("refused {target}{port}")), "{said}");
    }
    assert!(!said.contains("opened"), "{said}");
    assert!(
        said.contains("NoNewPrivs:\t1") && said.contains("Seccomp:\t2"),
        "{said}"
    );
    assert!(listener.accept().is_err(), "nothing reached the listener");

    // Without the filter, the same script reaches it.
    let unfiltered = Command::new("/bin/bash")
        .args(["-c", OPEN_SOCKETS, "unfiltered", &port])
        .output()?;
    let said = String::from_utf8_lossy(&unfiltered.stdout);
    assert!(
        said.contains(&format!("opened /dev/tcp/127.0.0.1/{port}")),
        "{said}"
    );
    assert!(eventually(Duration::from_secs(5), || listener
        .accept()
        .is_ok()));
    Ok(())
}

/// The Runner's step, its own binary in its one-step mode, kept apart by `sandbox`.
fn runner_step(runner: &Path, sandbox: StepSandboxPrograms) -> StepProcessCommand {
    StepProcessCommand {
        program: runner.to_path_buf(),
        args: vec![RUN_JAVASCRIPT_STEP_FLAG.to_string()],
        sandbox,
    }
}

/// Runs `script` as a global Runner's step, and reads the status of the step's process (found by
/// `needle` on its command line) while it runs.
async fn run_watched(
    evaluator: &ProcessJsStepEvaluator,
    script: &str,
    needle: &str,
) -> TestResult<(ou_runbook::RunnerJobResult, Vec<ProcessStatus>)> {
    let watching = needle.to_string();
    let watcher = tokio::task::spawn_blocking(move || {
        let mut seen = Vec::new();
        let started = Instant::now();
        while seen.is_empty() && started.elapsed() < Duration::from_secs(20) {
            seen = processes_running(&watching)
                .iter()
                .filter_map(|pid| ProcessStatus::of(pid))
                .filter(|status| !matches!(status.state, Some('Z' | 'X')))
                .collect();
            std::thread::sleep(Duration::from_millis(20));
        }
        seen
    });
    let ran = evaluator
        .evaluate_from_environment(
            script,
            &serde_json::json!({ "inputs": { "answer": 42 } }),
            Duration::from_secs(20),
            &BTreeMap::new(),
        )
        .await;
    Ok((ran, watcher.await?))
}

/// The JavaScript a step runs while the test looks at its process: it waits, asks for a private
/// address (which the Runner refuses, in a global Runner's words), and returns.
const WATCHED_STEP: &str = "await sleep(1500); try { await axios.get('http://10.0.0.1:9/'); } catch (error) { console.log(error.message); } return args.inputs.answer;";

/// The Runner's own step, its binary in its one-step mode, runs under the no-network filter as a
/// global Runner runs it where the container does not let it switch users: its process holds the
/// filter, its interpreter's timers and HTTP (through the Runner) work, and its heartbeat says
/// each step gets no network but the Runner's user.
#[tokio::test]
async fn a_global_runners_step_runs_off_the_network_in_a_process_of_its_own() -> TestResult {
    let sandbox = StepSandboxPrograms {
        launcher: None,
        no_network: Some(PathBuf::from(NO_NETWORK)),
        ..StepSandboxPrograms::none()
    };
    // The Runner's binary under a name of this test's own, so the step's process is told from
    // the other tests' steps, which run beside it unfiltered.
    let folder = tempfile::Builder::new()
        .prefix("ou-js-step-sandbox-off-network-")
        .tempdir()?;
    let runner = folder.path().join("oneuptime-runner");
    if std::fs::hard_link(RUNNER, &runner).is_err() {
        std::fs::copy(RUNNER, &runner)?;
    }
    let evaluator = ProcessJsStepEvaluator::trusting_this_process(runner_step(&runner, sandbox));
    let needle = runner.display().to_string();
    let (ran, seen) = run_watched(&evaluator, WATCHED_STEP, &needle).await?;
    assert!(ran.success, "{:?}", ran.error_message);
    assert!(
        ran.output
            .contains("Global Runners reach the internet only"),
        "{}",
        ran.output
    );
    assert!(ran.output.ends_with("Return: 42"), "{}", ran.output);

    let mine = rustix_uid();
    let step = seen
        .iter()
        .find(|status| status.uids.first() == Some(&mine))
        .ok_or("the step's process was not seen")?;
    assert_eq!(step.seccomp, Some(2), "{step:?}");
    assert_eq!(step.no_new_privs, Some(true), "{step:?}");

    use ou_runbook::runner_runtime::JsStepEvaluator as _;
    assert_eq!(
        evaluator.sandbox_report().await,
        Some(serde_json::json!({
            "user": "runner-user",
            "userReason": "not-installed",
            "network": "none",
        }))
    );
    Ok(())
}

/// This process's real user.
fn rustix_uid() -> u32 {
    ProcessStatus::of("self")
        .and_then(|status| status.uids.first().copied())
        .unwrap_or(u32::MAX)
}

/// A shell standing in for a step's process, as the Runner starts one.
fn shell_step(script: &str, sandbox: StepSandboxPrograms) -> StepProcessCommand {
    StepProcessCommand {
        program: "/bin/bash".into(),
        args: vec!["-c".to_string(), script.to_string()],
        sandbox,
    }
}

/// Runs a stand-in step whose time is 200 ms, and gives up on it 500 ms later.
async fn run_briefly(command: StepProcessCommand) -> ou_runbook::RunnerJobResult {
    ProcessJsStepEvaluator::trusting_this_process(command)
        .with_deadline_grace(Duration::from_millis(500))
        .evaluate_from_environment(
            "return 1;",
            &serde_json::json!({}),
            Duration::from_millis(200),
            &BTreeMap::new(),
        )
        .await
}

/// Proof, where a step runs as the Runner's user: everything it started dies at its deadline,
/// and what it left running when it answered dies with its answer: its process group is killed
/// whole (`process.kill(-pid)`).
#[tokio::test]
async fn a_steps_children_are_killed_at_its_deadline() -> TestResult {
    let marker = marker();
    let left = format!("300.{marker}1");
    let waiting = format!("300.{marker}2");
    let script = format!("read request; sleep {left} & sleep {waiting}");
    let started = Instant::now();
    let watched = left.clone();
    let watcher = tokio::task::spawn_blocking(move || {
        let mut seen = Vec::new();
        eventually(Duration::from_secs(10), || {
            seen = processes_with(&watched);
            !seen.is_empty()
        });
        seen
    });
    let ran = run_briefly(shell_step(&script, StepSandboxPrograms::none())).await;
    assert_eq!(
        ran.error_message.as_deref(),
        Some(STEP_RAN_OUT_OF_TIME_MESSAGE)
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    let children = watcher.await?;
    assert!(!children.is_empty(), "the step's child was not seen");
    assert!(
        eventually(Duration::from_secs(5), || {
            children.iter().all(|pid| !is_running(pid))
                && processes_with(&waiting).iter().all(|pid| !is_running(pid))
        }),
        "the step's children outlived its deadline"
    );

    // A step that answers, and leaves a process behind: the group goes with its answer.
    let behind = format!("300.{marker}3");
    let script = format!(
        r#"read request; sleep {behind} & printf '{{"kind":"result","success":true,"output":"answered","errorMessage":null}}\n'"#
    );
    let ran = run_briefly(shell_step(&script, StepSandboxPrograms::none())).await;
    assert_eq!(ran.output, "answered", "{:?}", ran.error_message);
    assert!(eventually(Duration::from_secs(5), || processes_with(
        &behind
    )
    .iter()
    .all(|pid| !is_running(pid))));
    Ok(())
}

/// The launcher, its step side and the filter refuse what they do not serve, in Node's codes:
/// no command (64), a user outside the steps' (65), a program not by its full path (64); and
/// without the privilege to switch users the launcher's check says so (71). The step side runs
/// for a step's user alone (66).
#[test]
fn the_sandbox_programs_refuse_what_they_do_not_serve() -> TestResult {
    let code = |program: &str, args: &[&str]| -> TestResult<Option<i32>> {
        Ok(Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .code())
    };
    assert_eq!(code(LAUNCHER, &[])?, Some(64));
    assert_eq!(code(LAUNCHER, &["launch"])?, Some(64));
    assert_eq!(code(LAUNCHER, &["run", "1000", "/bin/true"])?, Some(65));
    assert_eq!(code(LAUNCHER, &["run", "65000", "/bin/true"])?, Some(65));
    assert_eq!(code(LAUNCHER, &["reap", "0"])?, Some(65));
    let root = rustix_uid() == 0;
    // Not installed setuid: the check finds no privilege to switch users, unless this is root.
    assert_eq!(code(LAUNCHER, &["check"])?, Some(if root { 0 } else { 71 }));
    assert_eq!(code(STEP_SIDE, &["/bin/true"])?, Some(66));
    assert_eq!(code(NO_NETWORK, &[])?, Some(64));
    assert_eq!(code(NO_NETWORK, &["bin/true"])?, Some(64));
    assert_eq!(code(NO_NETWORK, &["/bin/true"])?, Some(0));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// As the image installs them: the launcher setuid root
// ---------------------------------------------------------------------------------------------

/// `O_CLOEXEC`, as `/proc/<pid>/fdinfo` writes a descriptor's flags (octal).
const CLOSE_ON_EXEC: u32 = 0o2_000_000;

/// The descriptors this process holds beside its standard streams that a program it starts
/// inherits (no close-on-exec), each with what it is. The step side refuses to run beside any
/// (70), so a step started from here would end without a result; a Runner holds none. GitHub's
/// runner hands every step's processes descriptors of its own (#14398), which the Rust Test
/// job closes before the tests.
fn inherited_descriptors() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/proc/self/fdinfo") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let fd: u32 = entry.file_name().to_str()?.parse().ok()?;
            let flags = std::fs::read_to_string(entry.path()).ok()?;
            let flags = flags
                .lines()
                .find_map(|line| line.strip_prefix("flags:"))
                .and_then(|flags| u32::from_str_radix(flags.trim(), 8).ok())?;
            (fd > 2 && flags & CLOSE_ON_EXEC == 0).then(|| {
                let what = std::fs::read_link(format!("/proc/self/fd/{fd}"))
                    .map(|target| target.display().to_string())
                    .unwrap_or_default();
                format!("{fd} ({what})")
            })
        })
        .collect()
}

/// The four programs in a folder every user may enter, the launcher setuid root and runnable by
/// this test's group alone (`root:<group>`, 4750), as the image installs them in
/// `/usr/lib/oneuptime-runner` (`root:nonroot`).
struct Installed {
    folder: tempfile::TempDir,
}

impl Installed {
    /// None, saying why, where this test may not install a program setuid root.
    fn setuid() -> TestResult<Option<Self>> {
        let root = rustix_uid() == 0;
        let sudo = !root
            && Command::new("sudo")
                .args(["-n", "true"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
        if !root && !sudo {
            eprintln!(
                "skipped: installing the launcher setuid root needs root or `sudo -n`, as CI's runners have"
            );
            return Ok(None);
        }
        let inherited = inherited_descriptors();
        if !inherited.is_empty() {
            return Err(format!(
                "this test's process holds descriptors every program it starts inherits: {}. The \
                 step side refuses to run beside them (70) and a Runner holds none: start the \
                 tests without them",
                inherited.join(", ")
            )
            .into());
        }
        let folder = tempfile::Builder::new()
            .prefix("ou-js-step-sandbox-")
            .tempdir_in(std::env::temp_dir())?;
        std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o755))?;
        for (program, name) in [
            (STEP_SIDE, "javascript-sandbox-step"),
            (NO_NETWORK, "javascript-sandbox-no-network"),
            (RUNNER, "oneuptime-runner"),
        ] {
            let target = folder.path().join(name);
            if std::fs::hard_link(program, &target).is_err() {
                std::fs::copy(program, &target)?;
            }
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))?;
        }
        let launcher = folder.path().join("javascript-sandbox");
        let group = std::fs::metadata("/proc/self")?.gid().to_string();
        let installed = if root {
            Command::new("install")
                .args(["-o", "root", "-g", &group, "-m", "4750", LAUNCHER])
                .arg(&launcher)
                .status()?
        } else {
            Command::new("sudo")
                .args([
                    "-n", "install", "-o", "root", "-g", &group, "-m", "4750", LAUNCHER,
                ])
                .arg(&launcher)
                .status()?
        };
        if !installed.success() {
            return Err("could not install the launcher setuid root".into());
        }
        let check = Command::new(&launcher).arg("check").status()?;
        if check.code() != Some(0) {
            return Err(format!(
                "the launcher installed setuid root cannot switch users here (check: {check})"
            )
            .into());
        }
        Ok(Some(Self { folder }))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// The programs as the Runner finds them, its steps taking turns at `identities`.
    fn programs(&self, identities: std::ops::RangeInclusive<u32>) -> StepSandboxPrograms {
        StepSandboxPrograms {
            launcher: Some(self.path("javascript-sandbox")),
            no_network: Some(self.path("javascript-sandbox-no-network")),
            identities,
        }
    }

    /// A folder in the installed one a step's user may write in, which this test may empty.
    fn writable(&self) -> TestResult<PathBuf> {
        let folder = self.path("writable");
        std::fs::create_dir_all(&folder)?;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o777))?;
        Ok(folder)
    }
}

/// What a step that got out of its interpreter tries, as the step's user, through the image's
/// launcher and filter, reporting each attempt on a line of its own (Node's `EscapedStep.js`).
const ESCAPED_STEP: &str = r#"
trap '' XFSZ
runner_pid=$1 key_file=$2 runner_folder=$3 launcher=$4 writable=$5 port=$6
echo "uid=$(id -u) gid=$(id -g) groups=$(id -G)"
grep -E '^(NoNewPrivs|Seccomp|CapEff):' /proc/self/status
echo "cwd=$(pwd)"
# What the process was given: bash adds PWD, SHLVL and _ of its own, and a build instrumented for
# coverage (cargo llvm-cov) sets __LLVM_PROFILE_RT_INIT_ONCE in each of its programs as it starts.
echo "environment=$(env | cut -d= -f1 | grep -v -E '^(_|PWD|OLDPWD|SHLVL|__LLVM_PROFILE_RT_INIT_ONCE)$' | sort | tr '\n' ' ')"
attempt() { if out=$("$@" 2>&1); then echo "$1 got: $out"; else echo "$1 refused: $out"; fi; }
attempt cat "$key_file"
attempt cat "/proc/$runner_pid/environ"
attempt cat "/proc/$runner_pid/maps"
attempt ls "$runner_folder"
attempt kill -0 "$runner_pid"
attempt "$launcher" check
if (echo a-byte > "$writable/written") 2>/dev/null; then echo "write got"; else echo "write refused"; fi
if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then echo "socket got"; else echo "socket refused"; fi
"#;

/// Proof: a global Runner's step runs as a user of its own, not the Runner's, and can read
/// none of the Runner's files, its key among them. Its process (the Runner's real step) is a
/// sandbox user's, in no group, with no capability, `no_new_privs` and the filter; code that got
/// out of its interpreter, run as the Runner runs a step, finds none of the Runner's environment,
/// and may read neither the Runner's key, environment, memory map nor folder, signal it, start
/// the launcher again, write a byte to a file or open a socket.
#[tokio::test]
async fn a_global_runners_step_runs_as_a_user_of_its_own_and_cannot_read_the_runners_files(
) -> TestResult {
    let Some(installed) = Installed::setuid()? else {
        return Ok(());
    };
    let mine = rustix_uid();

    // The Runner's own step, through the launcher and the filter.
    let evaluator = ProcessJsStepEvaluator::trusting_this_process(runner_step(
        &installed.path("oneuptime-runner"),
        installed.programs(64_980..=64_984),
    ));
    let needle = installed.path("oneuptime-runner").display().to_string();
    let (ran, seen) = run_watched(&evaluator, WATCHED_STEP, &needle).await?;
    assert!(ran.success, "{:?} {}", ran.error_message, ran.output);
    assert!(ran.output.ends_with("Return: 42"), "{}", ran.output);
    let step = seen
        .iter()
        .find(|status| status.uids.first() != Some(&mine))
        .ok_or("the step's process was not seen")?;
    let user = step.uids.first().copied().unwrap_or_default();
    assert!((64_980..=64_984).contains(&user), "{step:?}");
    assert!(step.is_only(user), "{step:?}");
    assert_eq!(step.no_new_privs, Some(true), "{step:?}");
    assert_eq!(step.seccomp, Some(2), "{step:?}");
    assert_eq!(
        step.effective_capabilities.as_deref(),
        Some("0000000000000000"),
        "{step:?}"
    );
    assert!(
        live_processes_of_user(user).is_empty(),
        "the step's user still runs"
    );
    use ou_runbook::runner_runtime::JsStepEvaluator as _;
    assert_eq!(
        evaluator.sandbox_report().await,
        Some(serde_json::json!({ "user": "own-user", "network": "none" }))
    );

    // Code that got out of the interpreter, beside a Runner's private key and folder.
    let private = tempfile::Builder::new()
        .prefix("ou-js-step-sandbox-runner-")
        .tempdir()?;
    std::fs::set_permissions(private.path(), std::fs::Permissions::from_mode(0o700))?;
    let key_file = private.path().join("runner-key");
    std::fs::write(&key_file, "the-runners-key")?;
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port().to_string();
    let writable = installed.writable()?;
    let launched = Command::new(installed.path("javascript-sandbox"))
        .arg("run")
        .arg("64985")
        .arg(installed.path("javascript-sandbox-no-network"))
        .args(["/bin/bash", "-c", ESCAPED_STEP, "escaped"])
        .arg(std::process::id().to_string())
        .arg(&key_file)
        .arg(private.path())
        .arg(installed.path("javascript-sandbox"))
        .arg(&writable)
        .arg(&port)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("ONEUPTIME_RUNNER_KEY", "the-runners-key")
        .env("LD_PRELOAD", "/tmp/not-loaded.so")
        .env("TZ", "Europe/Berlin")
        .current_dir("/")
        .output()?;
    let report = String::from_utf8_lossy(&launched.stdout);
    assert!(launched.status.success(), "{report}");
    assert!(
        report.contains("uid=64985 gid=64985 groups=64985\n"),
        "a user of its own, in no group but its own: {report}"
    );
    assert!(
        report.contains("NoNewPrivs:\t1") && report.contains("Seccomp:\t2"),
        "{report}"
    );
    assert!(report.contains("CapEff:\t0000000000000000"), "{report}");
    assert!(report.contains("cwd=/\n"), "{report}");
    // Of what the Runner handed the launcher, only the names it allows.
    assert!(report.contains("environment=PATH TZ \n"), "{report}");
    for attempt in ["cat", "ls", "kill"] {
        assert!(!report.contains(&format!("{attempt} got")), "{report}");
    }
    assert_eq!(report.matches("cat refused").count(), 3, "{report}");
    assert!(report.contains("ls refused"), "{report}");
    assert!(report.contains("kill refused"), "{report}");
    assert!(
        report.contains(&format!(
            "{} refused",
            installed.path("javascript-sandbox").display()
        )),
        "{report}"
    );
    assert!(report.contains("write refused\n"), "{report}");
    assert!(report.contains("socket refused\n"), "{report}");
    assert!(!report.contains("the-runners-key"), "{report}");
    let written = std::fs::metadata(writable.join("written")).map(|file| file.len());
    assert!(matches!(written, Ok(0) | Err(_)), "{written:?}");
    let _ = std::fs::remove_file(writable.join("written"));
    assert!(live_processes_of_user(64_985).is_empty());
    Ok(())
}

/// Proof, where a step runs as a user of its own: everything it started dies at its deadline. A
/// stand-in that starts a child, and one in a session of its own (out of its process group, as
/// code that got out might), and outlives its time: the Runner ends the launcher, the step dies
/// with it, the launcher's `reap` kills what its user left, and its user goes to the next step.
/// And a step whose launcher is killed dies with it.
#[tokio::test]
async fn a_steps_children_are_killed_at_its_deadline_as_a_user_of_its_own() -> TestResult {
    let Some(installed) = Installed::setuid()? else {
        return Ok(());
    };
    let marker = marker();
    let script = format!(
        "read request; sleep 300.{marker}1 & setsid sleep 300.{marker}2 & sleep 300.{marker}3"
    );
    let user = 64_990;
    let watcher = tokio::task::spawn_blocking(move || {
        let mut most = 0;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) && most < 4 {
            most = most.max(live_processes_of_user(user).len());
            std::thread::sleep(Duration::from_millis(20));
        }
        most
    });
    let evaluator = ProcessJsStepEvaluator::trusting_this_process(shell_step(
        &script,
        installed.programs(user..=user),
    ))
    .with_deadline_grace(Duration::from_millis(1500));
    let ran = evaluator
        .evaluate_from_environment(
            "return 1;",
            &serde_json::json!({}),
            Duration::from_millis(200),
            &BTreeMap::new(),
        )
        .await;
    assert_eq!(
        ran.error_message.as_deref(),
        Some(STEP_RAN_OUT_OF_TIME_MESSAGE)
    );
    let most = watcher.await?;
    assert!(
        most >= 4,
        "the step and its three children ran as its user ({most} seen)"
    );
    assert_eq!(live_processes_of_user(user), Vec::<String>::new());
    // Nothing was left, so the user goes to the next step.
    let next = evaluator
        .evaluate_from_environment(
            "return 1;",
            &serde_json::json!({}),
            Duration::from_millis(200),
            &BTreeMap::new(),
        )
        .await;
    assert_eq!(
        next.error_message.as_deref(),
        Some(STEP_RAN_OUT_OF_TIME_MESSAGE)
    );

    // A step whose launcher is killed dies with it; what it started is the reap's.
    let mut launched = Command::new(installed.path("javascript-sandbox"))
        .arg("run")
        .arg("64991")
        .args([
            "/bin/bash",
            "-c",
            "sleep 300.$1 & echo \"$$ $!\"; wait",
            "escaped",
            &marker,
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .stdout(Stdio::piped())
        .spawn()?;
    let mut said = String::new();
    if let Some(stdout) = launched.stdout.as_mut() {
        let mut byte = [0u8; 1];
        while stdout.read(&mut byte)? == 1 && byte[0] != b'\n' {
            said.push(char::from(byte[0]));
        }
    }
    let pids: Vec<String> = said.split_whitespace().map(str::to_string).collect();
    assert_eq!(pids.len(), 2, "{said:?}");
    launched.kill()?;
    launched.wait()?;
    assert!(
        eventually(Duration::from_secs(5), || !is_running(&pids[0])),
        "the step outlived its launcher"
    );
    assert!(is_running(&pids[1]), "its child is the reap's");
    let reaped = Command::new(installed.path("javascript-sandbox"))
        .args(["reap", "64991"])
        .status()?;
    assert_eq!(reaped.code(), Some(0));
    assert!(eventually(Duration::from_secs(5), || {
        live_processes_of_user(64_991).is_empty()
    }));
    Ok(())
}

/// Regression test for #16373 / #16483: `javascript-sandbox run` clears the caller's
/// supplementary groups (`setgroups(0, NULL)`) before spawning `javascript-sandbox-step`.
///
/// Without `setgroups(0, NULL)`, any runner holding supplementary groups (such as Kubernetes
/// `fsGroup`, `supplementalGroups`, or default Linux user groups) passes those groups to
/// `javascript-sandbox-step`, causing `holds_only(identity)` to reject every step with exit 71.
#[test]
fn launcher_clears_callers_supplementary_groups_for_step() -> TestResult {
    // 1. Even without root / sudo -n, running the real compiled `javascript-sandbox` binary
    //    beside `javascript-sandbox-step` must fail with exit 71 (`NO_PRIVILEGE`) when
    //    `setgroups(0, NULL)` is refused, never exit 70 or silent group inheritance.
    let unpriv_dir = tempfile::Builder::new()
        .prefix("ou-js-sandbox-unpriv-")
        .tempdir()?;
    for (src, name) in [
        (LAUNCHER, "javascript-sandbox"),
        (STEP_SIDE, "javascript-sandbox-step"),
    ] {
        let dst = unpriv_dir.path().join(name);
        std::fs::copy(src, &dst)?;
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755))?;
    }
    let unpriv_uid = rustix_uid();
    if unpriv_uid != 0 {
        let unpriv_status = Command::new(unpriv_dir.path().join("javascript-sandbox"))
            .args(["run", "64992", "/bin/true"])
            .status()?;
        assert_eq!(
            unpriv_status.code(),
            Some(ou_js_step_sandbox::exit::NO_PRIVILEGE.into()),
            "unprivileged launcher must fail cleanly with NO_PRIVILEGE (71), got {unpriv_status}"
        );
    }

    // 2. End-to-end setuid launcher -> step-side execution when root or `sudo -n` is available
    //    (as on CI runners and inside the Runner container image), ensuring the caller holds
    //    non-empty supplementary groups and verifying the step runs with exit 0 and empty
    //    `Groups:` in `/proc/self/status`.
    let Some(installed) = Installed::setuid()? else {
        return Ok(());
    };
    let caller_status = ProcessStatus::of("self").ok_or("cannot read /proc/self/status")?;
    let probe_script = "cat /proc/self/status | grep -E '^(Uid|Gid|Groups|NoNewPrivs|CapEff):'";
    let output = if !caller_status.groups.is_empty() {
        Command::new(installed.path("javascript-sandbox"))
            .args(["run", "64993", "/bin/sh", "-c", probe_script])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .output()?
    } else if unpriv_uid == 0 {
        // Running directly as root with no supplementary groups: use `setpriv` (if present)
        // to attach a supplementary group before invoking the launcher so the clearing path
        // is genuinely exercised.
        let mut cmd = Command::new("setpriv");
        cmd.args(["--reuid=0", "--regid=0", "--groups=100,200"])
            .arg(installed.path("javascript-sandbox"))
            .args(["run", "64993", "/bin/sh", "-c", probe_script])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/");
        match cmd.output() {
            Ok(out) => out,
            Err(_) => Command::new(installed.path("javascript-sandbox"))
                .args(["run", "64993", "/bin/sh", "-c", probe_script])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .current_dir("/")
                .output()?,
        }
    } else {
        Command::new(installed.path("javascript-sandbox"))
            .args(["run", "64993", "/bin/sh", "-c", probe_script])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .output()?
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "launcher -> step must succeed even with caller supplementary groups (stdout={stdout:?}, stderr={stderr:?})"
    );
    let child_status = ProcessStatus::parse(&stdout);
    assert!(
        child_status.is_only(64_993),
        "step must hold only uid/gid 64993 and empty Groups:, got {child_status:?} from:\n{stdout}"
    );
    assert!(
        child_status.groups.is_empty(),
        "step must have empty supplementary groups, got {:?}",
        child_status.groups
    );
    assert_eq!(child_status.no_new_privs, Some(true), "{child_status:?}");
    assert_eq!(
        child_status.effective_capabilities.as_deref(),
        Some("0000000000000000"),
        "{child_status:?}"
    );
    Ok(())
}
