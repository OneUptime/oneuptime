//! An SSH step on the Runner: what it asks its transport for (all of it
//! from the step's credential, as Node's `SSHExecutor` takes it), how the
//! answer becomes the step's result, and the OpenSSH client the Runner signs
//! in with, against a stand-in `ssh` and, where this host has one, a real
//! `sshd`.

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_config::EnvSource;
use ou_runbook::{
    host_key_type_mismatch_message, ssh_host_key_algorithms, ssh_host_key_fingerprint,
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor, SshFailure, SshHostKey, SshRun, SshSignIn, SshTransport,
    SystemSshTransport, MAX_BASH_OUTPUT_BYTES,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::process::{Child, Command};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Answer = Result<SshRun, SshFailure>;

/// A transport that answers as told and remembers what it was asked.
#[derive(Debug)]
struct StandIn {
    answer: Answer,
    asked: Mutex<Vec<SshSignIn>>,
}

#[async_trait]
impl SshTransport for StandIn {
    async fn run_ssh(&self, sign_in: &SshSignIn) -> Answer {
        self.asked.lock().push(sign_in.clone());
        self.answer.clone()
    }
}

/// A private key as a credential holds one; never a real key.
fn key_text() -> String {
    [
        "-----BEGIN OPENSSH ",
        "PRIVATE KEY-----\nAAAA\n-----END OPENSSH ",
        "PRIVATE KEY-----\n",
    ]
    .concat()
}

fn ran(exit_code: i32, output: &str, presented: Option<&str>) -> Answer {
    Ok(SshRun {
        exit_code,
        output: output.to_string(),
        presented_host_key: presented.map(|fingerprint| SshHostKey {
            fingerprint: fingerprint.to_string(),
            key_type: Some("ssh-ed25519".to_string()),
        }),
    })
}

fn ssh_job(payload: Value, credential: Option<Value>) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Ssh,
        script: String::new(),
        payload,
        credential,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 10_000,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

async fn ssh(
    answer: Answer,
    payload: Value,
    credential: Option<Value>,
) -> Result<(RunnerJobResult, Vec<SshSignIn>), Box<dyn std::error::Error>> {
    let transport = Arc::new(StandIn {
        answer,
        asked: Mutex::new(Vec::new()),
    });
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-ssh-tests",
    );
    executor.ssh_transport = transport.clone();
    let result = executor.execute(&ssh_job(payload, credential)).await;
    let asked = transport.asked.lock().clone();
    Ok((result, asked))
}

#[tokio::test]
async fn an_ssh_step_signs_in_where_its_credential_says_never_where_its_instructions_say(
) -> TestResult {
    let (result, asked) = ssh(
        ran(0, "up", Some("SHA256:aaa")),
        // What the step's instructions say of the machine counts for nothing.
        json!({
            "hostname": "attacker.example",
            "username": "root",
            "port": 2200,
            "command": "uptime",
            "hostKeys": [{"fingerprint": "SHA256:from-the-instructions"}],
        }),
        Some(json!({
            "hostname": "db-1",
            "username": "ops",
            "port": "2222",
            "privateKey": key_text(),
            "hostKeys": [
                {"fingerprint": "SHA256:aaa", "keyType": "ssh-ed25519"},
                {"fingerprint": "MD5:aa:bb"},
                {"fingerprint": "SHA256:"},
                "SHA256:not-an-object",
                5,
            ],
        })),
    )
    .await?;
    assert_eq!(asked.len(), 1);
    let sign_in = &asked[0];
    assert_eq!(
        (
            sign_in.hostname.as_str(),
            sign_in.port,
            sign_in.username.as_str(),
            sign_in.command.as_str()
        ),
        ("db-1", 2222, "ops", "uptime")
    );
    assert_eq!(sign_in.private_key, Some(key_text()));
    assert_eq!((&sign_in.password, &sign_in.passphrase), (&None, &None));
    assert_eq!(
        sign_in.pinned_host_keys,
        vec![SshHostKey {
            fingerprint: "SHA256:aaa".to_string(),
            key_type: Some("ssh-ed25519".to_string()),
        }]
    );
    assert_eq!(sign_in.timeout, Duration::from_secs(10));
    // The key was pinned and checked: no note of an unchecked key.
    assert_eq!(
        result,
        RunnerJobResult {
            success: true,
            output: "up".to_string(),
            structured_output: None,
            exit_code: Some(0),
            error_message: None,
        }
    );
    Ok(())
}

#[tokio::test]
async fn an_ssh_script_runs_with_bash_quoted_once_and_a_password_signs_in() -> TestResult {
    let (_, asked) = ssh(
        ran(0, "", None),
        json!({"script": "echo 'hi'; uptime", "command": "what an older Runner runs"}),
        Some(json!({
            "hostname": "db-1",
            "username": "ops",
            "port": 0,
            "password": "pw-for-the-ssh-test",
            "passphrase": "only-with-a-key",
        })),
    )
    .await?;
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].command, "bash -c 'echo '\\''hi'\\''; uptime'");
    // `Number(credential.port || 22)`: a port of 0 is no port, and 22 is used.
    assert_eq!(asked[0].port, 22);
    assert_eq!(asked[0].password.as_deref(), Some("pw-for-the-ssh-test"));
    assert_eq!(asked[0].private_key, None);
    assert_eq!(asked[0].passphrase.as_deref(), Some("only-with-a-key"));
    // Neither secret is printed with the rest of the sign-in.
    let printed = format!("{:?}", asked[0]);
    assert!(printed.contains("db-1"), "{printed}");
    assert!(
        !printed.contains("pw-for-the-ssh-test") && !printed.contains("only-with-a-key"),
        "{printed}"
    );
    Ok(())
}

#[tokio::test]
async fn an_ssh_command_that_is_no_text_runs_as_nodes_string_writes_it() -> TestResult {
    // `String(payload.command || "")`.
    for (command, runs) in [(json!(true), "true"), (json!(7), "7")] {
        let (_, asked) = ssh(
            ran(0, "", None),
            json!({ "command": command }),
            Some(json!({"hostname": "db-1", "username": "ops", "password": "pw"})),
        )
        .await?;
        assert_eq!(asked.len(), 1, "{command}");
        assert_eq!(asked[0].command, runs);
    }
    Ok(())
}

#[tokio::test]
async fn an_ssh_step_without_what_it_needs_is_refused_in_nodes_words_before_it_signs_in(
) -> TestResult {
    let machine = |extra: Value| {
        let mut credential = json!({"hostname": "db-1", "username": "ops", "password": "pw"});
        if let (Some(credential), Some(extra)) = (credential.as_object_mut(), extra.as_object()) {
            credential.extend(extra.clone());
        }
        credential
    };
    let command = json!({"command": "uptime"});
    let cases = [
        (
            command.clone(),
            None,
            "SSH step arrived without its credential.",
        ),
        (
            command.clone(),
            Some(Value::Null),
            "SSH step arrived without its credential.",
        ),
        (
            Value::Null,
            Some(machine(json!({}))),
            "SSH step arrived without its instructions.",
        ),
        (
            command.clone(),
            Some(machine(json!({"hostname": ""}))),
            "SSH credential is missing a hostname or username.",
        ),
        (
            command.clone(),
            Some(machine(json!({"username": null}))),
            "SSH credential is missing a hostname or username.",
        ),
        (
            json!({"command": "", "script": "   "}),
            Some(machine(json!({}))),
            "SSH step has no script to run.",
        ),
        (
            command.clone(),
            Some(
                json!({"hostname": "db-1", "username": "ops", "password": "", "privateKey": false}),
            ),
            "SSH credential has neither a private key nor a password.",
        ),
        (
            command.clone(),
            Some(machine(json!({"port": "ssh"}))),
            "The SSH credential's port is not a port number (1 to 65535).",
        ),
        (
            command.clone(),
            Some(machine(json!({"port": 70_000}))),
            "The SSH credential's port is not a port number (1 to 65535).",
        ),
    ];
    for (payload, credential, message) in cases {
        let (result, asked) = ssh(ran(0, "ran", None), payload, credential).await?;
        assert!(asked.is_empty(), "{message}");
        assert_eq!(
            result,
            RunnerJobResult {
                success: false,
                output: String::new(),
                structured_output: None,
                exit_code: None,
                error_message: Some(message.to_string()),
            }
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_ssh_step_reports_how_its_command_ended_as_node_does() -> TestResult {
    let credential = Some(json!({"hostname": "db-1", "username": "ops", "privateKey": key_text()}));
    let command = json!({"command": "false"});

    let (failed, _) = ssh(ran(3, "out", None), command.clone(), credential.clone()).await?;
    assert_eq!(
        failed,
        RunnerJobResult {
            success: false,
            output: "out".to_string(),
            structured_output: None,
            exit_code: Some(3),
            error_message: Some("Command exited with code 3.".to_string()),
        }
    );

    // A step that names no host key says which one the machine presented.
    let note = "[OneUptime] The machine's host key was not checked: it presented SHA256:zzz (ssh-ed25519). Put it in the step's Host key, under More fields, to check it on every run.";
    let (spoke, _) = ssh(
        ran(0, "up", Some("SHA256:zzz")),
        command.clone(),
        credential.clone(),
    )
    .await?;
    assert_eq!(spoke.output, format!("up\n{note}"));
    let (quiet, _) = ssh(
        ran(0, "", Some("SHA256:zzz")),
        command.clone(),
        credential.clone(),
    )
    .await?;
    assert_eq!(quiet.output, note);
    // A key whose type the transport did not tell is named by its
    // fingerprint alone (Node's describePresentedHostKey).
    let (untyped, _) = ssh(
        Ok(SshRun {
            exit_code: 0,
            output: String::new(),
            presented_host_key: Some(SshHostKey {
                fingerprint: "SHA256:zzz".to_string(),
                key_type: None,
            }),
        }),
        command.clone(),
        credential.clone(),
    )
    .await?;
    assert_eq!(
        untyped.output,
        "[OneUptime] The machine's host key was not checked: it presented SHA256:zzz. Put it in the step's Host key, under More fields, to check it on every run."
    );

    let long = "x".repeat(MAX_BASH_OUTPUT_BYTES + 10);
    let (cut, _) = ssh(ran(0, &long, None), command.clone(), credential.clone()).await?;
    assert_eq!(
        cut.output,
        format!(
            "{}\n... [output truncated]",
            "x".repeat(MAX_BASH_OUTPUT_BYTES)
        )
    );

    // It never signed in, or its time ran out: no exit code, what it printed kept.
    let (unreached, _) = ssh(
        Err(SshFailure {
            message: "SSH step timed out after 10000ms.".to_string(),
            output: "partial".to_string(),
        }),
        command,
        credential,
    )
    .await?;
    assert_eq!(
        unreached,
        RunnerJobResult {
            success: false,
            output: "partial".to_string(),
            structured_output: None,
            exit_code: None,
            error_message: Some("SSH step timed out after 10000ms.".to_string()),
        }
    );
    Ok(())
}

#[test]
fn host_keys_are_asked_for_and_described_as_node_does() {
    let key = |fingerprint: &str, key_type: Option<&str>| SshHostKey {
        fingerprint: fingerprint.to_string(),
        key_type: key_type.map(str::to_string),
    };
    assert_eq!(ssh_host_key_algorithms(&[]), None);
    // A key named by its fingerprint alone: the machine presents what it prefers.
    assert_eq!(
        ssh_host_key_algorithms(&[key("SHA256:a", Some("ssh-ed25519")), key("SHA256:b", None)]),
        None
    );
    assert_eq!(
        ssh_host_key_algorithms(&[
            key("SHA256:a", Some("ssh-rsa")),
            key("SHA256:b", Some("ssh-ed25519")),
            key("SHA256:c", Some("ssh-rsa")),
        ]),
        Some(
            ["rsa-sha2-512", "rsa-sha2-256", "ssh-rsa", "ssh-ed25519"]
                .map(str::to_string)
                .to_vec()
        )
    );
    assert_eq!(
        host_key_type_mismatch_message(&[
            key("SHA256:a", Some("ssh-rsa")),
            key("SHA256:b", Some("ssh-rsa")),
            key("SHA256:c", Some("ecdsa-sha2-nistp256")),
        ]),
        "The machine has no host key of the type this step names (ssh-rsa, ecdsa-sha2-nistp256), so the step did not sign in. Put the key the machine has in the step's Host key, or its SHA256 fingerprint."
    );
    // SHA-256 of "abc", unpadded, as `ssh-keygen -l` writes a fingerprint.
    assert_eq!(
        ssh_host_key_fingerprint(b"abc"),
        "SHA256:ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0"
    );
}

/// A stand-in `ssh`: it writes down its argv, its environment, the key and
/// what the askpass helper answers into `record`, then acts as `scenario`
/// there says (`run`, `long`, `refused`, `silent` or `slow`). A connection
/// that signs in with nothing (the probe) learns the key and is refused.
fn stand_in_ssh(dir: &Path, record: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let path = dir.join("ssh");
    let script = format!(
        r#"#!/bin/bash
rec='{record}'
i=$(( $(cat "$rec/count" 2>/dev/null || echo 0) + 1 ))
echo "$i" > "$rec/count"
printf '%s\n' "$@" > "$rec/argv.$i"
env | sort > "$rec/env.$i"
log= kh= id= pubkey=
args=("$@")
for ((n = 0; n < ${{#args[@]}}; n++)); do
  case "${{args[$n]}}" in
    -E) log="${{args[$((n + 1))]}}" ;;
    UserKnownHostsFile=*) kh="${{args[$n]#UserKnownHostsFile=}}" ;;
    IdentityFile=*) id="${{args[$n]#IdentityFile=}}" ;;
    PubkeyAuthentication=*) pubkey="${{args[$n]#PubkeyAuthentication=}}" ;;
  esac
done
if [ -n "$id" ]; then cp "$id" "$rec/id.$i"; stat -c %a "$id" > "$rec/id-mode.$i"; fi
if [ -n "$SSH_ASKPASS" ]; then
  "$SSH_ASKPASS" "Enter passphrase for key '$id': " > "$rec/passphrase.$i"
  "$SSH_ASKPASS" "ops@db-1's password: " > "$rec/password.$i"
  "$SSH_ASKPASS" "Verification code: " > "$rec/other.$i"; echo $? > "$rec/other-status.$i"
fi
scenario=$(cat "$rec/scenario")
presented() {{ echo "[db-1]:2222 ssh-ed25519 $(printf 'stand-in host key' | base64 -w0)" > "$kh"; }}
if [ "$pubkey" = no ] && [ -z "$SSH_ASKPASS" ]; then
  presented
  printf 'Warning: Permanently added it.\r\nops@db-1: Permission denied (publickey).\r\n' >> "$log"
  exit 255
fi
case "$scenario" in
  run) presented; printf 'Authenticated to db-1 ([10.0.0.1]:2222) using "publickey".\r\nTransferred: sent 1, received 2 bytes\r\n' >> "$log"; echo out; echo err >&2; exit 7 ;;
  long) printf 'Authenticated to db-1 ([10.0.0.1]:2222) using "publickey".\r\n' >> "$log"; head -c 1000100 /dev/zero | tr '\0' a ;;
  refused) presented; printf 'ops@db-1: Permission denied (publickey,password).\r\n' >> "$log"; echo 'a banner' >&2; exit 255 ;;
  silent) exit 255 ;;
  slow) echo started; sleep 60 ;;
esac
"#,
        record = record.display()
    );
    std::fs::write(&path, script)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

fn sign_in(command: &str) -> SshSignIn {
    SshSignIn {
        hostname: "db-1".to_string(),
        port: 2222,
        username: "ops".to_string(),
        command: command.to_string(),
        private_key: Some(key_text().replace('\n', "\r\n")),
        passphrase: None,
        password: None,
        pinned_host_keys: Vec::new(),
        timeout: Duration::from_secs(10),
    }
}

fn read(path: PathBuf) -> Result<String, Box<dyn std::error::Error>> {
    Ok(std::fs::read_to_string(path)?)
}

#[tokio::test]
async fn openssh_is_run_with_the_credential_alone_and_nothing_of_the_runners_host() -> TestResult {
    let tmp = TempDir::new()?;
    let record = tmp.path().join("record");
    std::fs::create_dir(&record)?;
    let work = tmp.path().join("work");
    std::fs::create_dir(&work)?;
    let ssh = SystemSshTransport {
        binary: stand_in_ssh(tmp.path(), &record)?.display().to_string(),
        work_dir: Some(work.clone()),
    };
    std::fs::write(record.join("scenario"), "run")?;

    let run = ssh.run_ssh(&sign_in("uptime; echo done")).await;
    let presented = SshHostKey {
        fingerprint: ssh_host_key_fingerprint(b"stand-in host key"),
        key_type: Some("ssh-ed25519".to_string()),
    };
    assert_eq!(
        run,
        Ok(SshRun {
            exit_code: 7,
            output: "out\n\nerr\n".to_string(),
            presented_host_key: Some(presented.clone()),
        })
    );
    let argv: Vec<String> = read(record.join("argv.1"))?
        .lines()
        .map(str::to_string)
        .collect();
    let dir = PathBuf::from(
        read(record.join("env.1"))?
            .lines()
            .find_map(|line| line.strip_prefix("HOME="))
            .unwrap_or_default(),
    );
    // A directory of its own, in the Runner's SSH directory.
    assert_eq!(dir.parent(), Some(work.join("oneuptime-ssh").as_path()));
    let at = |name: &str| dir.join(name).display().to_string();
    let mut expected: Vec<String> = ["-F", "/dev/null", "-E"].map(str::to_string).to_vec();
    expected.push(at("ssh.log"));
    for option in [
        "BatchMode=yes".to_string(),
        "IdentitiesOnly=yes".to_string(),
        "IdentityAgent=none".to_string(),
        "PubkeyAuthentication=yes".to_string(),
        "PasswordAuthentication=no".to_string(),
        "NumberOfPasswordPrompts=1".to_string(),
        "KbdInteractiveAuthentication=no".to_string(),
        "HostbasedAuthentication=no".to_string(),
        "GSSAPIAuthentication=no".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        format!("UserKnownHostsFile={}", at("known_hosts")),
        "GlobalKnownHostsFile=/dev/null".to_string(),
        "CheckHostIP=no".to_string(),
        "UpdateHostKeys=no".to_string(),
        "LogLevel=VERBOSE".to_string(),
        format!("IdentityFile={}", at("id")),
        "PubkeyAcceptedKeyTypes=+ssh-rsa".to_string(),
        "HostKeyAlgorithms=+ssh-rsa".to_string(),
    ] {
        expected.push("-o".to_string());
        expected.push(option);
    }
    // The user is an option's value and the machine follows "--".
    for word in ["-p", "2222", "-l", "ops", "--", "db-1", "uptime; echo done"] {
        expected.push(word.to_string());
    }
    assert_eq!(argv, expected);
    // Nothing of the Runner's environment but where programs are.
    let names: Vec<String> = read(record.join("env.1"))?
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name.to_string()))
        .filter(|name| !["PWD", "SHLVL", "_", "OLDPWD"].contains(&name.as_str()))
        .collect();
    assert_eq!(names, ["HOME", "PATH"]);
    // The key, without carriage returns, readable by the Runner's user alone.
    assert_eq!(read(record.join("id.1"))?, key_text());
    assert_eq!(read(record.join("id-mode.1"))?.trim(), "600");
    // The step's directory is gone with its key once the step is done; the
    // Runner's SSH directory is its user's alone.
    assert!(!dir.exists(), "{dir:?}");
    let parent = work.join("oneuptime-ssh");
    assert_eq!(std::fs::read_dir(&parent)?.count(), 0);
    assert_eq!(
        std::fs::metadata(&parent)?.permissions().mode() & 0o777,
        0o700
    );

    // Pinned to the key the machine presents: it is learned signing in
    // with nothing, then the only key the run accepts.
    let pinned = SshSignIn {
        pinned_host_keys: vec![presented.clone()],
        ..sign_in("uptime")
    };
    let run = ssh.run_ssh(&pinned).await;
    assert_eq!(run.map(|run| run.exit_code), Ok(7));
    let probe = read(record.join("argv.2"))?;
    assert!(probe.contains("\nPubkeyAuthentication=no\n"), "{probe}");
    assert!(probe.contains("\nPasswordAuthentication=no\n"), "{probe}");
    assert!(!probe.contains("IdentityFile="), "{probe}");
    assert!(
        probe.contains("\nHostKeyAlgorithms=ssh-ed25519\n"),
        "{probe}"
    );
    assert!(probe.ends_with("\n--\ndb-1\ntrue\n"), "{probe}");
    let run_argv = read(record.join("argv.3"))?;
    assert!(
        run_argv.contains("\nStrictHostKeyChecking=yes\n"),
        "{run_argv}"
    );
    assert!(
        run_argv.contains("\nHostKeyAlgorithms=ssh-ed25519\n"),
        "{run_argv}"
    );

    // Pinned to another key: refused before anything of the step is sent.
    let other = SshSignIn {
        pinned_host_keys: vec![SshHostKey {
            fingerprint: "SHA256:another".to_string(),
            key_type: None,
        }],
        ..sign_in("uptime")
    };
    let refused = ssh.run_ssh(&other).await;
    assert_eq!(
        refused,
        Err(SshFailure {
            message: format!(
                "The machine presented the host key {}, which is not one this step names, so the step did not sign in. If the machine's key was changed on purpose, put the new one in the step's Host key; if not, something between the Runner and the machine may be pretending to be it.",
                presented.describe()
            ),
            output: String::new(),
        })
    );
    assert_eq!(read(record.join("count"))?.trim(), "4");
    Ok(())
}

#[tokio::test]
async fn an_ssh_step_whose_output_was_cut_says_so() -> TestResult {
    let tmp = TempDir::new()?;
    let record = tmp.path().join("record");
    std::fs::create_dir(&record)?;
    std::fs::write(record.join("scenario"), "long")?;
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-ssh-tests",
    );
    executor.ssh_transport = Arc::new(SystemSshTransport {
        binary: stand_in_ssh(tmp.path(), &record)?.display().to_string(),
        work_dir: Some(tmp.path().to_path_buf()),
    });
    let credential = json!({"hostname": "db-1", "username": "ops", "privateKey": key_text()});
    let job = ssh_job(json!({"command": "cat big.log"}), Some(credential));
    let result = executor.execute(&job).await;
    assert_eq!(result.error_message, None);
    let kept = "a".repeat(MAX_BASH_OUTPUT_BYTES);
    assert!(
        result.output == format!("{kept}\n... [output truncated]"),
        "{} bytes",
        result.output.len()
    );
    Ok(())
}

#[tokio::test]
async fn a_password_and_a_passphrase_reach_ssh_through_a_private_helper_alone() -> TestResult {
    let tmp = TempDir::new()?;
    let record = tmp.path().join("record");
    std::fs::create_dir(&record)?;
    let ssh = SystemSshTransport {
        binary: stand_in_ssh(tmp.path(), &record)?.display().to_string(),
        work_dir: Some(tmp.path().to_path_buf()),
    };
    std::fs::write(record.join("scenario"), "run")?;
    let with_secrets = SshSignIn {
        passphrase: Some("the key's 'passphrase'".to_string()),
        password: Some("the password".to_string()),
        ..sign_in("uptime")
    };
    assert!(ssh.run_ssh(&with_secrets).await.is_ok());
    assert_eq!(read(record.join("passphrase.1"))?, "the key's 'passphrase'");
    assert_eq!(read(record.join("password.1"))?, "the password");
    // Any other prompt gets nothing.
    assert_eq!(read(record.join("other.1"))?, "");
    assert_eq!(read(record.join("other-status.1"))?.trim(), "1");
    let argv = read(record.join("argv.1"))?;
    assert!(argv.contains("\nBatchMode=no\n"), "{argv}");
    assert!(argv.contains("\nPasswordAuthentication=yes\n"), "{argv}");
    let env = read(record.join("env.1"))?;
    assert!(env.contains("SSH_ASKPASS_REQUIRE=force\n"), "{env}");
    // Neither secret is in ssh's environment or argv.
    assert!(!env.contains("the password") && !argv.contains("the password"));
    assert!(!env.contains("passphrase'") && !argv.contains("passphrase'"));

    // A password alone: no key is written, and no key is tried.
    let password_only = SshSignIn {
        private_key: None,
        password: Some("the password".to_string()),
        ..sign_in("uptime")
    };
    assert!(ssh.run_ssh(&password_only).await.is_ok());
    let argv = read(record.join("argv.2"))?;
    assert!(argv.contains("\nPubkeyAuthentication=no\n"), "{argv}");
    assert!(!argv.contains("IdentityFile="), "{argv}");
    assert_eq!(read(record.join("password.2"))?, "the password");
    assert_eq!(read(record.join("passphrase.2"))?, "");
    Ok(())
}

#[tokio::test]
async fn an_ssh_step_that_does_not_sign_in_or_run_out_its_time_says_why() -> TestResult {
    let tmp = TempDir::new()?;
    let record = tmp.path().join("record");
    std::fs::create_dir(&record)?;
    let ssh = SystemSshTransport {
        binary: stand_in_ssh(tmp.path(), &record)?.display().to_string(),
        work_dir: Some(tmp.path().to_path_buf()),
    };

    // Refused: no exit code, ssh's reason, and what was printed.
    std::fs::write(record.join("scenario"), "refused")?;
    assert_eq!(
        ssh.run_ssh(&sign_in("uptime")).await,
        Err(SshFailure {
            message: "ops@db-1: Permission denied (publickey,password).".to_string(),
            output: "\na banner\n".to_string(),
        })
    );
    std::fs::write(record.join("scenario"), "silent")?;
    assert_eq!(
        ssh.run_ssh(&sign_in("uptime")).await,
        Err(SshFailure {
            message: "ssh did not sign in to the machine, and did not say why.".to_string(),
            output: String::new(),
        })
    );
    // A pinned step whose machine was never reached says why the probe failed.
    let pinned = SshSignIn {
        pinned_host_keys: vec![SshHostKey {
            fingerprint: "SHA256:any".to_string(),
            key_type: None,
        }],
        ..sign_in("uptime")
    };
    let silent_probe = SystemSshTransport {
        binary: "/bin/false".to_string(),
        work_dir: Some(tmp.path().to_path_buf()),
    };
    assert_eq!(
        silent_probe
            .run_ssh(&pinned)
            .await
            .map_err(|failed| failed.message),
        Err("ssh did not sign in to the machine, and did not say why.".to_string())
    );

    // Five seconds, so that what ssh prints first is printed before its time
    // is up however loaded the machine is.
    std::fs::write(record.join("scenario"), "slow")?;
    let started = Instant::now();
    let slow = SshSignIn {
        timeout: Duration::from_secs(5),
        ..sign_in("sleep 60")
    };
    assert_eq!(
        ssh.run_ssh(&slow).await,
        Err(SshFailure {
            message: "SSH step timed out after 5000ms.".to_string(),
            output: "started\n".to_string(),
        })
    );
    // Ended at its timeout, long before the stand-in's sleep would have.
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );

    // A word that ssh would read as an option is no user and no machine.
    for (hostname, username) in [
        ("-oProxyCommand=touch pwned", "ops"),
        ("db-1", "-oProxyCommand=x"),
    ] {
        let odd = SshSignIn {
            hostname: hostname.to_string(),
            username: username.to_string(),
            ..sign_in("uptime")
        };
        assert_eq!(
            ssh.run_ssh(&odd).await.map_err(|failed| failed.message),
            Err("The SSH credential's hostname or username starts with \"-\", so the step did not sign in.".to_string())
        );
    }

    let missing = SystemSshTransport {
        binary: tmp.path().join("no-ssh-here").display().to_string(),
        work_dir: Some(tmp.path().to_path_buf()),
    };
    let not_started = missing.run_ssh(&sign_in("uptime")).await;
    assert!(
        not_started.as_ref().is_err_and(|failed| failed
            .message
            .starts_with("ssh could not be started on this Runner (")),
        "{not_started:?}"
    );
    // A temporary directory that is a file: no directory can be made in it.
    let file = tmp.path().join("a-file");
    std::fs::write(&file, "")?;
    let nowhere = SystemSshTransport {
        binary: "ssh".to_string(),
        work_dir: Some(file),
    };
    let unwritten = nowhere.run_ssh(&sign_in("uptime")).await;
    assert!(
        unwritten.as_ref().is_err_and(|failed| failed
            .message
            .starts_with("The Runner could not write the SSH credential to a private directory: ")),
        "{unwritten:?}"
    );
    // A link where the Runner's SSH directory belongs: nothing is written
    // where it leads.
    let linked = tmp.path().join("linked");
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir(&linked)?;
    std::fs::create_dir(&elsewhere)?;
    std::os::unix::fs::symlink(&elsewhere, linked.join("oneuptime-ssh"))?;
    let refused = SystemSshTransport {
        binary: "ssh".to_string(),
        work_dir: Some(linked.clone()),
    };
    assert_eq!(
        refused.run_ssh(&sign_in("uptime")).await,
        Err(SshFailure {
            message: format!(
                "The Runner could not write the SSH credential to a private directory: {}/oneuptime-ssh exists but is not a directory (a symlink or file is in its place).",
                linked.display()
            ),
            output: String::new(),
        })
    );
    assert_eq!(std::fs::read_dir(&elsewhere)?.count(), 0);
    Ok(())
}

/// A real `sshd` on a free port of 127.0.0.1, signing in only the user who
/// runs the tests, with the key at `client`: `None` when this host has no
/// OpenSSH server.
struct Sshd {
    _child: Child,
    port: u16,
    user: String,
    host_key: SshHostKey,
}

async fn tool(program: &str, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| format!("{program} {args:?} did not finish within 30s"))??;
    if !out.status.success() {
        return Err(format!(
            "{program} {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn start_sshd(dir: &Path, client: &Path) -> Result<Option<Sshd>, Box<dyn std::error::Error>> {
    let sshd = Path::new("/usr/sbin/sshd");
    if !sshd.exists() || tool("ssh", &["-V"]).await.is_err() {
        return Ok(None);
    }
    let host = dir.join("host_ed25519");
    let host_text = host.display().to_string();
    tool(
        "ssh-keygen",
        &["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", &host_text],
    )
    .await?;
    let fingerprint = tool("ssh-keygen", &["-l", "-f", &format!("{host_text}.pub")]).await?;
    let host_key = SshHostKey {
        fingerprint: fingerprint
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string(),
        key_type: Some("ssh-ed25519".to_string()),
    };
    std::fs::copy(
        PathBuf::from(format!("{}.pub", client.display())),
        dir.join("authorized_keys"),
    )?;
    let port = ou_runtime::testing::port_of_its_own()?;
    let config = dir.join("sshd_config");
    std::fs::write(
        &config,
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {host_text}\nAuthorizedKeysFile {}\nPidFile {}\nStrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n",
            dir.join("authorized_keys").display(),
            dir.join("sshd.pid").display(),
        ),
    )?;
    let mut child = Command::new(sshd)
        .arg("-D")
        .arg("-f")
        .arg(&config)
        .arg("-E")
        .arg(dir.join("sshd.log"))
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let connect = tokio::net::TcpStream::connect(("127.0.0.1", port));
        if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(1), connect).await {
            break;
        }
        // An sshd this host cannot run as this user: nothing to test against.
        if child.try_wait()?.is_some() {
            return Ok(None);
        }
        if Instant::now() > deadline {
            return Err(format!("sshd did not listen on {port}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(Some(Sshd {
        _child: child,
        port,
        user: tool("id", &["-un"]).await?,
        host_key,
    }))
}

#[tokio::test]
async fn an_ssh_step_signs_in_to_a_real_machine_only_with_a_host_key_it_names() -> TestResult {
    let tmp = TempDir::new()?;
    let client = tmp.path().join("client");
    let client_text = client.display().to_string();
    // Sign-in material is made here, never written in the source.
    let passphrase = format!("pass-{}", Uuid::new_v4().simple());
    if tool(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "ed25519",
            "-N",
            &passphrase,
            "-C",
            "",
            "-f",
            &client_text,
        ],
    )
    .await
    .is_err()
    {
        return Ok(());
    }
    let Some(sshd) = start_sshd(tmp.path(), &client).await? else {
        return Ok(());
    };
    let marker = tmp.path().join("ran");
    let step = SshSignIn {
        hostname: "127.0.0.1".to_string(),
        port: sshd.port,
        username: sshd.user.clone(),
        command: format!("touch {}; echo out; echo err >&2; exit 7", marker.display()),
        private_key: Some(std::fs::read_to_string(&client)?),
        passphrase: Some(passphrase),
        password: None,
        pinned_host_keys: Vec::new(),
        timeout: Duration::from_secs(20),
    };
    let ssh = SystemSshTransport {
        binary: "ssh".to_string(),
        work_dir: Some(tmp.path().to_path_buf()),
    };

    // Unpinned: it runs, and says which key the machine presented.
    assert_eq!(
        ssh.run_ssh(&step).await,
        Ok(SshRun {
            exit_code: 7,
            output: "out\n\nerr\n".to_string(),
            presented_host_key: Some(sshd.host_key.clone()),
        })
    );
    std::fs::remove_file(&marker)?;

    // Pinned to the machine's key, by fingerprint alone or with its type.
    for key_type in [None, Some("ssh-ed25519".to_string())] {
        let pinned = SshSignIn {
            pinned_host_keys: vec![SshHostKey {
                key_type,
                ..sshd.host_key.clone()
            }],
            ..step.clone()
        };
        assert_eq!(ssh.run_ssh(&pinned).await.map(|run| run.exit_code), Ok(7));
        std::fs::remove_file(&marker)?;
    }

    // Pinned to another key: refused, and nothing ran on the machine.
    let impostor = SshSignIn {
        pinned_host_keys: vec![SshHostKey {
            fingerprint: ssh_host_key_fingerprint(b"another machine's key"),
            key_type: None,
        }],
        ..step.clone()
    };
    let refused = ssh.run_ssh(&impostor).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|failed| failed.message.starts_with(&format!(
            "The machine presented the host key {} (ssh-ed25519), which is not one this step names",
            sshd.host_key.fingerprint
        ))),
        "{refused:?}"
    );
    // Pinned to a type of key the machine does not have: Node's words.
    let other_type = SshSignIn {
        pinned_host_keys: vec![SshHostKey {
            fingerprint: ssh_host_key_fingerprint(b"an ecdsa key"),
            key_type: Some("ecdsa-sha2-nistp256".to_string()),
        }],
        ..step.clone()
    };
    assert_eq!(
        ssh.run_ssh(&other_type)
            .await
            .map_err(|failed| failed.message),
        Err(host_key_type_mismatch_message(&other_type.pinned_host_keys))
    );
    assert!(!marker.exists());

    // A key the machine does not take: no exit code, ssh's reason.
    let stranger = tmp.path().join("stranger");
    tool(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "",
            "-f",
            &stranger.display().to_string(),
        ],
    )
    .await?;
    let unknown_key = SshSignIn {
        private_key: Some(std::fs::read_to_string(&stranger)?),
        passphrase: None,
        ..step.clone()
    };
    let denied = ssh.run_ssh(&unknown_key).await;
    assert!(
        denied
            .as_ref()
            .is_err_and(|failed| failed.message.contains("Permission denied")),
        "{denied:?}"
    );
    assert!(!marker.exists());

    // Its time runs out: the command is ended with ssh.
    let slow = SshSignIn {
        command: "echo started; sleep 30".to_string(),
        timeout: Duration::from_secs(3),
        ..step.clone()
    };
    let started = Instant::now();
    let timed_out = ssh.run_ssh(&slow).await;
    assert_eq!(
        timed_out.map_err(|failed| failed.message),
        Err("SSH step timed out after 3000ms.".to_string())
    );
    assert!(started.elapsed() < Duration::from_secs(15));
    // Every step's private directory is gone.
    let left: Vec<String> = std::fs::read_dir(tmp.path().join("oneuptime-ssh"))?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}

/// Encodes an SSH wire string (`u32` big-endian length + bytes).
fn push_ssh_string(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    buf.extend_from_slice(bytes);
}

/// RFC 2104 HMAC-SHA256 with empty key (used by unencrypted PPKv3 `Private-MAC`).
fn hmac_sha256_empty_key(msg: &[u8]) -> [u8; 32] {
    let mut inner = Sha256::new();
    inner.update([0x36u8; 64]);
    inner.update(msg);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update([0x5cu8; 64]);
    outer.update(inner_digest);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// Formats a freshly generated OpenSSH Ed25519 key pair into an unencrypted PuTTY PPKv3 file
/// dynamically at test time (no key material committed in source).
fn ed25519_openssh_to_ppk_v3(
    openssh_private_pem: &str,
    openssh_pub_line: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let parsed = russh::keys::decode_secret_key(openssh_private_pem, None)?;
    let ed = parsed
        .key_data()
        .ed25519()
        .ok_or("expected ed25519 private key")?;
    let pub_b64 = openssh_pub_line
        .split_whitespace()
        .nth(1)
        .ok_or("missing public key blob")?;
    let pub_blob = STANDARD.decode(pub_b64)?;
    let mut priv_blob = Vec::new();
    push_ssh_string(&mut priv_blob, ed.private.as_ref());

    let mut mac_buf = Vec::new();
    push_ssh_string(&mut mac_buf, b"ssh-ed25519");
    push_ssh_string(&mut mac_buf, b"none");
    push_ssh_string(&mut mac_buf, b"test-ppk");
    push_ssh_string(&mut mac_buf, &pub_blob);
    push_ssh_string(&mut mac_buf, &priv_blob);
    let mac = hmac_sha256_empty_key(&mac_buf);
    let mac_hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();

    Ok(format!(
        "PuTTY-User-Key-File-3: ssh-ed25519\n\
         Encryption: none\n\
         Comment: test-ppk\n\
         Public-Lines: 1\n\
         {}\n\
         Private-Lines: 1\n\
         {}\n\
         Private-MAC: {mac_hex}\n",
        STANDARD.encode(&pub_blob),
        STANDARD.encode(&priv_blob),
    ))
}

async fn start_sshd_with_options(
    dir: &Path,
    host_key_type: &str,
    client_pub: &Path,
    extra_config: &str,
) -> Result<Option<Sshd>, Box<dyn std::error::Error>> {
    let sshd = Path::new("/usr/sbin/sshd");
    if !sshd.exists() || tool("ssh", &["-V"]).await.is_err() {
        return Ok(None);
    }
    let host = dir.join(format!("host_{host_key_type}"));
    let host_text = host.display().to_string();
    let mut keygen_args = vec![
        "-q",
        "-t",
        host_key_type,
        "-N",
        "",
        "-C",
        "",
        "-f",
        &host_text,
    ];
    if host_key_type == "rsa" {
        keygen_args.extend(["-b", "2048"]);
    }
    tool("ssh-keygen", &keygen_args).await?;
    let fingerprint = tool("ssh-keygen", &["-l", "-f", &format!("{host_text}.pub")]).await?;
    let key_type_name = if host_key_type == "rsa" {
        "ssh-rsa"
    } else {
        "ssh-ed25519"
    };
    let host_key = SshHostKey {
        fingerprint: fingerprint
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string(),
        key_type: Some(key_type_name.to_string()),
    };
    std::fs::copy(client_pub, dir.join("authorized_keys"))?;
    let port = ou_runtime::testing::port_of_its_own()?;
    let config = dir.join("sshd_config");
    std::fs::write(
        &config,
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {host_text}\nAuthorizedKeysFile {}\nPidFile {}\nStrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n{extra_config}\n",
            dir.join("authorized_keys").display(),
            dir.join("sshd.pid").display(),
        ),
    )?;
    let mut child = Command::new(sshd)
        .arg("-D")
        .arg("-f")
        .arg(&config)
        .arg("-E")
        .arg(dir.join("sshd.log"))
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let connect = tokio::net::TcpStream::connect(("127.0.0.1", port));
        if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(1), connect).await {
            break;
        }
        if child.try_wait()?.is_some() {
            return Ok(None);
        }
        if Instant::now() > deadline {
            return Err(format!("sshd did not listen on {port}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(Some(Sshd {
        _child: child,
        port,
        user: tool("id", &["-un"]).await?,
        host_key,
    }))
}

/// Regression test for #21712: SSH steps reach legacy servers offering only `ssh-rsa` host keys
/// or `ssh-rsa` public key authentication, sign in with PuTTY (PPK) keys, and diagnose missing
/// or wrong passphrases clearly instead of saying only "Permission denied".
#[tokio::test]
async fn ssh_supports_legacy_rsa_putty_ppk_and_clear_passphrase_errors() -> TestResult {
    let tmp = TempDir::new()?;
    let ssh = SystemSshTransport {
        binary: "ssh".to_string(),
        work_dir: Some(tmp.path().to_path_buf()),
    };

    // 1. Encrypted OpenSSH key: missing passphrase and wrong passphrase fail clearly before
    // connecting instead of reporting "Permission denied".
    let enc_key_path = tmp.path().join("enc_ed25519");
    let enc_key_text = enc_key_path.display().to_string();
    let real_pass = format!("pass-{}", Uuid::new_v4().simple());
    if tool(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "ed25519",
            "-N",
            &real_pass,
            "-C",
            "",
            "-f",
            &enc_key_text,
        ],
    )
    .await
    .is_err()
    {
        return Ok(());
    }
    let enc_pem = std::fs::read_to_string(&enc_key_path)?;
    let missing_pass = SshSignIn {
        hostname: "127.0.0.1".to_string(),
        port: 1,
        username: "ops".to_string(),
        command: "echo ok".to_string(),
        private_key: Some(enc_pem.clone()),
        passphrase: None,
        password: None,
        pinned_host_keys: Vec::new(),
        timeout: Duration::from_secs(5),
    };
    let err_missing = ssh
        .run_ssh(&missing_pass)
        .await
        .err()
        .ok_or("expected missing passphrase error")?;
    assert!(
        err_missing.message.contains("no passphrase was provided"),
        "unexpected missing-passphrase message: {:?}",
        err_missing.message
    );

    let wrong_pass = SshSignIn {
        passphrase: Some("definitely-wrong-passphrase".to_string()),
        ..missing_pass.clone()
    };
    let err_wrong = ssh
        .run_ssh(&wrong_pass)
        .await
        .err()
        .ok_or("expected wrong passphrase error")?;
    assert!(
        err_wrong.message.contains("Invalid passphrase"),
        "unexpected wrong-passphrase message: {:?}",
        err_wrong.message
    );

    // 2. Encrypted PuTTY PPKv3 key: missing passphrase and wrong passphrase are named clearly.
    let encrypted_ppk = format!(
        "PuTTY-User-Key-File-3: ssh-ed25519\n\
         Encryption: aes256-cbc\n\
         Comment: enc-ppk\n\
         Public-Lines: 1\n\
         AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n\
         Key-Derivation: Argon2id\n\
         Argon2-Memory: 16\n\
         Argon2-Passes: 1\n\
         Argon2-Parallelism: 1\n\
         Argon2-Salt: 00112233445566778899aabbccddeeff\n\
         Private-Lines: 1\n\
         AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n\
         Private-MAC: {}\n",
        "00".repeat(32)
    );
    let ppk_missing = SshSignIn {
        private_key: Some(encrypted_ppk.clone()),
        passphrase: None,
        ..missing_pass.clone()
    };
    let err_ppk_missing = ssh
        .run_ssh(&ppk_missing)
        .await
        .err()
        .ok_or("expected encrypted PPK missing passphrase error")?;
    assert!(
        err_ppk_missing.message.contains("PuTTY")
            && err_ppk_missing.message.contains("no passphrase"),
        "unexpected encrypted-PPK missing-passphrase message: {:?}",
        err_ppk_missing.message
    );
    let ppk_wrong = SshSignIn {
        passphrase: Some("wrong-ppk-pass".to_string()),
        ..ppk_missing
    };
    let err_ppk_wrong = ssh
        .run_ssh(&ppk_wrong)
        .await
        .err()
        .ok_or("expected encrypted PPK wrong passphrase error")?;
    assert!(
        err_ppk_wrong.message.contains("Invalid passphrase"),
        "unexpected encrypted-PPK wrong-passphrase message: {:?}",
        err_ppk_wrong.message
    );

    // 3. Real sshd tests (skipped cleanly when sshd is unavailable on the host).
    // 3a. Legacy server offering only `ssh-rsa` host keys and `ssh-rsa` pubkey auth.
    let rsa_client = tmp.path().join("client_rsa");
    let rsa_client_text = rsa_client.display().to_string();
    tool(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "rsa",
            "-b",
            "2048",
            "-N",
            "",
            "-C",
            "",
            "-f",
            &rsa_client_text,
        ],
    )
    .await?;
    let legacy_dir = tmp.path().join("sshd_legacy_rsa");
    std::fs::create_dir(&legacy_dir)?;
    let Some(legacy_sshd) = start_sshd_with_options(
        &legacy_dir,
        "rsa",
        &PathBuf::from(format!("{rsa_client_text}.pub")),
        "HostKeyAlgorithms ssh-rsa\nPubkeyAcceptedAlgorithms ssh-rsa",
    )
    .await?
    else {
        return Ok(());
    };
    let rsa_step = SshSignIn {
        hostname: "127.0.0.1".to_string(),
        port: legacy_sshd.port,
        username: legacy_sshd.user.clone(),
        command: "echo legacy-rsa-ok".to_string(),
        private_key: Some(std::fs::read_to_string(&rsa_client)?),
        passphrase: None,
        password: None,
        pinned_host_keys: Vec::new(),
        timeout: Duration::from_secs(20),
    };
    let unpinned_rsa = ssh
        .run_ssh(&rsa_step)
        .await
        .map_err(|failed| failed.message)?;
    assert_eq!(unpinned_rsa.exit_code, 0);
    assert_eq!(unpinned_rsa.output.trim(), "legacy-rsa-ok");

    // Pinned by SHA256 fingerprint alone (no keyType) also reaches the ssh-rsa server.
    let pinned_fp_only = SshSignIn {
        pinned_host_keys: vec![SshHostKey {
            fingerprint: legacy_sshd.host_key.fingerprint.clone(),
            key_type: None,
        }],
        ..rsa_step
    };
    let pinned_rsa = ssh
        .run_ssh(&pinned_fp_only)
        .await
        .map_err(|failed| failed.message)?;
    assert_eq!(pinned_rsa.exit_code, 0);
    assert_eq!(pinned_rsa.output.trim(), "legacy-rsa-ok");

    // 3b. Real sshd signing in with a PuTTY PPKv3 key.
    let plain_ed = tmp.path().join("client_ed_plain");
    let plain_ed_text = plain_ed.display().to_string();
    tool(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "",
            "-f",
            &plain_ed_text,
        ],
    )
    .await?;
    let ppk_text = ed25519_openssh_to_ppk_v3(
        &std::fs::read_to_string(&plain_ed)?,
        &std::fs::read_to_string(format!("{plain_ed_text}.pub"))?,
    )?;
    let ppk_dir = tmp.path().join("sshd_ppk");
    std::fs::create_dir(&ppk_dir)?;
    let Some(ppk_sshd) = start_sshd_with_options(
        &ppk_dir,
        "ed25519",
        &PathBuf::from(format!("{plain_ed_text}.pub")),
        "",
    )
    .await?
    else {
        return Ok(());
    };
    let ppk_step = SshSignIn {
        hostname: "127.0.0.1".to_string(),
        port: ppk_sshd.port,
        username: ppk_sshd.user.clone(),
        command: "echo putty-ppk-ok".to_string(),
        private_key: Some(ppk_text),
        passphrase: None,
        password: None,
        pinned_host_keys: Vec::new(),
        timeout: Duration::from_secs(20),
    };
    let ppk_run = ssh
        .run_ssh(&ppk_step)
        .await
        .map_err(|failed| failed.message)?;
    assert_eq!(ppk_run.exit_code, 0);
    assert_eq!(ppk_run.output.trim(), "putty-ppk-ok");
    Ok(())
}
