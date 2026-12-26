//! What is reported of a command that failed on the host: the cases about failures of Node's
//! `HostExecutor.test.ts`, and the messages that the README promises.

use super::*;
use crate::resource_ai::job_tests::words_while_waiting;
use crate::resource_ai::PrepareGuard;
use crate::test_support::{code_in_readme, is_quoted_from};
use ou_resource_policy::ResourceCommandTier;

const NO_SUCH_UNIT: &str = "No unit of that name is loaded on this host: find its exact name with systemctl list-units --all 'NAME*'.";
const NO_SYSTEMD: &str = "systemctl cannot reach systemd on this host: its pid 1 is not systemd, or systemd's bus is not available, so units cannot be read or managed here.";
const JOB_FAILED: &str = "Job for nginx.service failed because the control process exited with error code.\nSee \"systemctl status nginx.service\" and \"journalctl -xeu nginx.service\" for details.";

/// Every program of the host prints `stdout` and `stderr` and then does `then`.
fn every_program(stdout: &str, stderr: &str, then: &str) -> String {
    format!("\n*) cat <<'OUT'\n{stdout}\nOUT\ncat >&2 <<'ERR'\n{stderr}\nERR\n{then} ;;\n")
}

#[tokio::test]
async fn a_command_that_failed_says_what_to_do_about_it() -> TestResult {
    let is_an_answer = "It is an answer, not an error.";
    for (command, exit_code, stdout, stderr, error) in [
        // An answer, told as one.
        ("systemctl is-active nginx", 3, "inactive", "", format!("Exit code 3. systemctl is-active answers with its exit code: non-zero means \"no\", and the output says the state. {is_an_answer}")),
        ("systemctl is-enabled nginx", 1, "disabled", "", format!("Exit code 1. systemctl is-enabled answers with its exit code: non-zero means \"no\", and the output says the state. {is_an_answer}")),
        ("systemctl status nginx", 3, "Active: inactive (dead)", "", "Exit code 3. systemctl status exits 3 when a unit is not active: the output is its status, not an error.".to_string()),
        ("df -h", 1, "/dev/sda1 40G", "df: /mnt/nfs: Stale file handle", "Exit code 1: df: /mnt/nfs: Stale file handle. df exits 1 when it cannot read one of the filesystems (a stale or hung mount); the lines it printed are still valid.".to_string()),
        // No unit of that name.
        ("systemctl status ngnix", 4, "", "Unit ngnix.service could not be found.", format!("Exit code 4: Unit ngnix.service could not be found. {NO_SUCH_UNIT}")),
        ("systemctl restart foo", 5, "", "Failed to restart foo.service: Unit foo.service not found.", format!("Exit code 5: Failed to restart foo.service: Unit foo.service not found. {NO_SUCH_UNIT}")),
        ("systemctl is-enabled foo", 1, "", "Failed to get unit file state for foo.service: No such file or directory", format!("Exit code 1: Failed to get unit file state for foo.service: No such file or directory. {NO_SUCH_UNIT}")),
        // A unit that does not do what it was asked.
        ("systemctl restart nginx", 1, "", JOB_FAILED, "Exit code 1: See \"systemctl status nginx.service\" and \"journalctl -xeu nginx.service\" for details. The unit failed to start: read why with systemctl status nginx.service -n 50 and journalctl -u nginx.service -n 200.".to_string()),
        ("systemctl reload nginx", 1, "", "Job for nginx.service failed.", "Exit code 1: Job for nginx.service failed. The unit failed to reload: read why with systemctl status nginx.service -n 50 and journalctl -u nginx.service -n 200.".to_string()),
        ("systemctl stop redis", 1, "", "Job for redis.service failed.", "Exit code 1: Job for redis.service failed. The unit failed to stop: read why with systemctl status redis.service -n 50 and journalctl -u redis.service -n 200.".to_string()),
        // A systemd that is not there, or refuses.
        ("systemctl list-units", 1, "", "System has not been booted with systemd as init system (PID 1). Can't operate.\nFailed to connect to bus: Host is down", format!("Exit code 1: Failed to connect to bus: Host is down. {NO_SYSTEMD}")),
        ("systemctl list-units", 1, "", "Failed to connect to system scope bus via local transport: No such file or directory", format!("Exit code 1: Failed to connect to system scope bus via local transport: No such file or directory. {NO_SYSTEMD}")),
        ("systemctl restart nginx", 1, "", "Failed to restart nginx.service: Access denied", "Exit code 1: Failed to restart nginx.service: Access denied. systemd refused the request: the agent must enter the host's namespaces as root (user: \"0:0\", privileged: true).".to_string()),
        // The other programs.
        ("kill 31337", 1, "", "kill: (31337): No such process", "Exit code 1: kill: (31337): No such process. The process is already gone (or the pid is wrong): check with ps -p 31337.".to_string()),
        ("kill 31337", 1, "", "kill: (31337): Operation not permitted", "Exit code 1: kill: (31337): Operation not permitted. The kernel refused to signal that process.".to_string()),
        ("journalctl -u nginx -n 50", 1, "", "No journal files were found.", "Exit code 1: No journal files were found. This host keeps no systemd journal (journald stores nothing here), so journalctl has nothing to read.".to_string()),
        ("dmesg", 1, "", "dmesg: read kernel buffer failed: Permission denied", "Exit code 1: dmesg: read kernel buffer failed: Permission denied. dmesg was denied access on the host: the agent must run privileged, as root, with pid: host.".to_string()),
        // Nothing to add.
        ("free -h", 2, "", "free: bad option", "Exit code 2: free: bad option".to_string()),
        ("systemctl list-units", 1, "", "", "Exit code 1".to_string()),
    ] {
        let answers = every_program(stdout, stderr, &format!("exit {exit_code}"));
        let host = Host::answering(&DOCKER, &answers)?;
        let result = host.run(command).await?;
        assert_eq!(result.error, Some(error), "{command}");
        assert_eq!((result.success, result.exit_code), (false, exit_code));
        assert_eq!(result.stdout.trim(), stdout);
        assert_eq!(result.stderr.trim(), stderr);
    }

    // It has nowhere to run.
    let captured = SandboxCapture {
        setup_error: Some("Read-only file system (os error 30)".to_string()),
        ..SandboxCapture::default()
    };
    let advice = failures::advice(&guarded("df -h"), &captured);
    let writable = "The agent needs a writable /tmp (its docker-compose.yml mounts a tmpfs there).";
    assert_eq!(advice.as_deref(), Some(writable));
    Ok(())
}

#[test]
fn a_program_stopped_at_its_limit_says_what_that_means() {
    let said = |command: &str, has_printed: bool| {
        let limit = Duration::from_millis(50);
        failures::describe_time_limit(&guarded(command), limit, has_printed)
    };
    for (command, silence) in [
        ("uptime", "the host did not answer in time: it may be overloaded, or uptime is blocked"),
        ("ss -tlnp", "the host did not answer in time: it may be overloaded, or ss is blocked"),
        ("df -h", "df blocks on a filesystem that does not answer (a hung NFS or CIFS mount): df -l reads local filesystems only"),
        ("journalctl -u nginx -n 50", "journalctl was still reading the journal: narrow it with -u UNIT, a smaller -n or a later --since"),
        ("systemctl list-units", "systemd did not answer: the service manager may be busy or hung (systemctl list-jobs shows what it is doing)"),
    ] {
        let program = command.split(' ').next().unwrap_or_default();
        assert_eq!(guarded(command).tier, ResourceCommandTier::Read, "{command}");
        assert_eq!(said(command, false), format!("Killed (timeout 50ms): {program} produced no output at all, so {silence}."));
        assert_eq!(said(command, true), "Killed (timeout 50ms)");
    }
    // A change may be made all the same, and it says how to see that.
    let waiting = "Killed (timeout 50ms): systemctl was still waiting for systemd to finish the job, and systemd carries on with it: check systemctl status";
    for (command, expected) in [
        ("systemctl restart nginx", format!("{waiting} nginx.service to see how it ended.")),
        ("systemctl stop redis", format!("{waiting} redis.service to see how it ended.")),
        ("systemctl reset-failed", format!("{waiting} UNIT to see how it ended.")),
        ("kill 4711", "Killed (timeout 50ms). The signal may have been sent all the same: check with ps -p 4711 before sending it again.".to_string()),
        ("journalctl --vacuum-time=7d", "Killed (timeout 50ms). Some of the journal's old files may be gone already: check with journalctl --disk-usage before running it again.".to_string()),
    ] {
        assert_ne!(guarded(command).tier, ResourceCommandTier::Read, "{command}");
        for has_printed in [false, true] {
            assert_eq!(said(command, has_printed), expected);
        }
    }
}

#[tokio::test]
async fn what_a_program_printed_until_its_limit_is_reported() -> TestResult {
    let run = |command: &str, answers: String| {
        let mut guarded = guarded(command);
        guarded.timeout_in_ms = 1_000;
        async move {
            let host = Host::answering(&DOCKER, &answers)?;
            let result = host.process.open()?.run(&guarded).await;
            Ok::<_, Box<dyn std::error::Error>>(result)
        }
    };
    let (silent, talking, restarting) = tokio::join!(
        run("df -h", "\n*) sleep 30 ;;\n".to_string()),
        run("journalctl -n 5", every_program("partial", "", "sleep 30")),
        run(
            "systemctl restart nginx",
            every_program("", "Warning: something", "sleep 30")
        ),
    );
    let (silent, talking, restarting) = (silent?, talking?, restarting?);
    let hung =
        "Killed (timeout 1000ms): df produced no output at all, so df blocks on a filesystem";
    let error = silent.error.unwrap_or_default();
    assert!(error.starts_with(hung), "{error}");
    assert_eq!(talking.stdout.trim(), "partial");
    assert_eq!(talking.error.as_deref(), Some("Killed (timeout 1000ms)"));
    assert_eq!(restarting.stderr.trim(), "Warning: something");
    assert_eq!(restarting.exit_code, -1);
    let goes_on = "Killed (timeout 1000ms): systemctl was still waiting for systemd to finish the job, and systemd carries on with it: check systemctl status nginx.service to see how it ended.";
    assert_eq!(restarting.error.as_deref(), Some(goes_on));
    Ok(())
}

/// Whoever finds a message in one of the README's tables looks for the words of the agent.
#[tokio::test]
async fn the_readme_quotes_what_the_agent_says() -> TestResult {
    let mut said = words_while_waiting(AiResourceType::Host);
    said.push(NAME_UNKNOWN.to_string());
    // Why it runs nothing at all.
    said.push(describe_unread_namespace(&io::Error::from_raw_os_error(13)));
    let without_pid_host = Host::new(&DOCKER_WITHOUT_PID_HOST)?;
    let not_root = Host::new(&DOCKER)?.run_by(1000);
    said.extend(
        [without_pid_host, not_root]
            .iter()
            .filter_map(|host| host.process.open().err()),
    );
    // Why a command never ran, and why one was stopped.
    for complaint in [
        "nsenter: reassociate to namespace ns/ipc failed: Operation not permitted",
        "nsenter: failed to execute systemctl: No such file or directory",
    ] {
        let exit_code = if complaint.contains("execute") {
            127
        } else {
            1
        };
        let host = Host::answering(&DOCKER, &failing("*", complaint, exit_code))?;
        said.extend(host.run("systemctl status nginx").await?.error);
    }
    let limit = Duration::from_secs(60);
    said.push(failures::describe_time_limit(
        &guarded("df -h"),
        limit,
        false,
    ));
    // Why a fix is refused.
    let writes = ("ONEUPTIME_AI_ALLOW_WRITES", "true");
    for settings in [
        vec![],
        vec![writes, ("ONEUPTIME_AI_WRITE_TARGETS", "redis.service")],
        vec![writes, ("ONEUPTIME_AI_PROTECTED_TARGETS", "nginx.service")],
    ] {
        let env = EnvSource::from_pairs(settings);
        let config = ResourceAiConfig::from_env(&env, Some(AiResourceType::Host));
        let refusal = PrepareGuard::describe_write_refusal(
            &config,
            &guarded("systemctl restart nginx").policy,
            &config.protected_targets,
            AiResourceType::Host,
        );
        said.push(refusal.ok_or("a change was let through")?);
    }

    let mut quoted = code_in_readme("HostAIAgent", "| Setting | Why | Without it |", 3)?;
    let in_troubleshooting = code_in_readme("HostAIAgent", "| What you see |", 1)?;
    assert!(!quoted.is_empty() && !in_troubleshooting.is_empty());
    // The port of `/status`, which is no message.
    quoted.extend(
        in_troubleshooting
            .into_iter()
            .filter(|quote| quote != "3877"),
    );
    for quote in &quoted {
        let is_said = said.iter().any(|text| is_quoted_from(quote, text));
        assert!(is_said, "the agent never says: {quote}");
    }
    Ok(())
}
