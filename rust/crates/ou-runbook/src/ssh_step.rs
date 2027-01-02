//! An SSH step on the Runner, as Node's `SSHExecutor`
//! (Runner/Services/SSHExecutor.ts) runs one: where and as whom it signs in
//! (the step's credential, never its instructions), the host keys it is
//! pinned to, and the OpenSSH client the Rust Runner runs it with.

use crate::runner_runtime::{
    describe_signal_termination, run_command, shell_quote, CommandRun, Keep, MAX_BASH_OUTPUT_BYTES,
};
use crate::step_dirs::{step_dir, PrivateDir, SSH_DIRS};
use async_trait::async_trait;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine as _;
use russh::keys::ssh_key::{self, LineEnding, PrivateKey};
use russh::keys::{decode_secret_key, Error as SshKeyDecodeError};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::process::Command;

/// Node's `SSH_FINGERPRINT_PREFIX` (Common/Types/Runbook/SshHostKey.ts).
const SSH_FINGERPRINT_PREFIX: &str = "SHA256:";

/// A host key: its SHA256 fingerprint as OpenSSH writes it, and its type
/// when known (Node's `SshPinnedHostKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshHostKey {
    /// `SHA256:` and the key's digest in unpadded base64.
    pub fingerprint: String,
    /// `ssh-ed25519`, `ssh-rsa`, ...
    pub key_type: Option<String>,
}

impl SshHostKey {
    /// The key as a step's output and errors name it (Node's `describePresentedHostKey`).
    pub fn describe(&self) -> String {
        match &self.key_type {
            Some(key_type) => format!("{} ({key_type})", self.fingerprint),
            None => self.fingerprint.clone(),
        }
    }
}

/// The host keys a claimed step names (`credential.hostKeys`), read as
/// Node's `readPinnedSshHostKeys`: only fingerprints as OpenSSH writes them.
pub fn read_pinned_ssh_host_keys(raw: Option<&Value>) -> Vec<SshHostKey> {
    let items = raw.and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    items
        .iter()
        .filter_map(|item| {
            let fingerprint = item.get("fingerprint")?.as_str()?;
            let named = fingerprint.len() > SSH_FINGERPRINT_PREFIX.len()
                && fingerprint.starts_with(SSH_FINGERPRINT_PREFIX);
            named.then(|| SshHostKey {
                fingerprint: fingerprint.to_string(),
                key_type: item
                    .get("keyType")
                    .and_then(Value::as_str)
                    .filter(|key_type| !key_type.is_empty())
                    .map(str::to_string),
            })
        })
        .collect()
}

/// The host key algorithms to ask the machine for, so it presents a key the
/// step names (Node's `getSshHostKeyAlgorithms`): when every key named has
/// its type, only those, an RSA key with SHA-2 first; otherwise none, and
/// the machine presents the one it prefers.
pub fn ssh_host_key_algorithms(keys: &[SshHostKey]) -> Option<Vec<String>> {
    if keys.is_empty() || keys.iter().any(|key| key.key_type.is_none()) {
        return None;
    }
    let mut algorithms: Vec<String> = Vec::new();
    for key_type in keys.iter().filter_map(|key| key.key_type.as_deref()) {
        let names: &[&str] = if key_type == "ssh-rsa" {
            &["rsa-sha2-512", "rsa-sha2-256", "ssh-rsa"]
        } else {
            &[key_type]
        };
        for name in names {
            if !algorithms.iter().any(|known| known == name) {
                algorithms.push((*name).to_string());
            }
        }
    }
    Some(algorithms)
}

/// Why the step did not sign in: the machine presented a key the step does
/// not name (Node's `getHostKeyMismatchMessage`).
pub fn host_key_mismatch_message(presented: &SshHostKey) -> String {
    format!(
        "The machine presented the host key {}, which is not one this step names, so the step did not sign in. If the machine's key was changed on purpose, put the new one in the step's Host key; if not, something between the Runner and the machine may be pretending to be it.",
        presented.describe()
    )
}

/// Why the step did not sign in: it named its keys with their types, and
/// the machine has a key of none of them (Node's `getHostKeyTypeMismatchMessage`).
pub fn host_key_type_mismatch_message(keys: &[SshHostKey]) -> String {
    let mut key_types: Vec<&str> = Vec::new();
    for key_type in keys.iter().filter_map(|key| key.key_type.as_deref()) {
        if !key_types.contains(&key_type) {
            key_types.push(key_type);
        }
    }
    format!(
        "The machine has no host key of the type this step names ({}), so the step did not sign in. Put the key the machine has in the step's Host key, or its SHA256 fingerprint.",
        key_types.join(", ")
    )
}

/// What a step that names no host key says after it ran (Node's
/// `getUncheckedHostKeyNote`).
pub fn unchecked_host_key_note(presented: &SshHostKey) -> String {
    format!(
        "[OneUptime] The machine's host key was not checked: it presented {}. Put it in the step's Host key, under More fields, to check it on every run.",
        presented.describe()
    )
}

/// Where and as whom an SSH step signs in, and what it runs there: all of
/// it from the step's credential, but the command.
#[derive(Clone)]
pub struct SshSignIn {
    /// The machine (`credential.hostname`).
    pub hostname: String,
    /// Its SSH port (`credential.port`, 22 by default).
    pub port: u16,
    /// Who signs in (`credential.username`).
    pub username: String,
    /// What runs there (Node's `getSshCommandToRun`).
    pub command: String,
    /// The private key it signs in with (`credential.privateKey`).
    pub private_key: Option<String>,
    /// That key's passphrase (`credential.passphrase`).
    pub passphrase: Option<String>,
    /// The password it signs in with (`credential.password`).
    pub password: Option<String>,
    /// The host keys the machine must present one of; none checks none.
    pub pinned_host_keys: Vec<SshHostKey>,
    /// One deadline for signing in and running the command together.
    pub timeout: Duration,
}

/// Its key, passphrase and password are secrets: none of them is printed.
impl fmt::Debug for SshSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshSignIn")
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("command", &self.command)
            .field("pinned_host_keys", &self.pinned_host_keys)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// How an SSH step's command ended, once the step signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshRun {
    /// Its exit code.
    pub exit_code: i32,
    /// What it printed: stdout, then stderr on a line of its own.
    pub output: String,
    /// The key the machine presented, when the transport saw it.
    pub presented_host_key: Option<SshHostKey>,
}

/// Why an SSH step did not run its command to the end: it never signed in,
/// or its time ran out. `output` is what the command printed before that,
/// as Node keeps it (stdout then stderr).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshFailure {
    /// The step's error, in Node's words where Node has them.
    pub message: String,
    /// What the command printed before it stopped.
    pub output: String,
}

impl SshFailure {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            output: String::new(),
        }
    }
}

/// How the Runner reaches a machine over SSH.
#[async_trait]
pub trait SshTransport: Send + Sync + fmt::Debug {
    /// Signs in as `sign_in` says and runs its command. A machine whose key
    /// is not one `sign_in` pins is refused before anything of the step
    /// (its key's signature, its password, its command) is sent to it.
    async fn run_ssh(&self, sign_in: &SshSignIn) -> Result<SshRun, SshFailure>;
}

/// The OpenSSH client (`ssh`), run with an argv, never a shell, and none of
/// the host's own SSH configuration, keys, agent or known hosts: only the
/// credential's key, its password and passphrase (handed over by a helper
/// that reads them from files, never from an argv or an environment), and
/// a known-hosts file of the step's own, all in a private directory removed
/// when the step ends.
#[derive(Debug)]
pub struct SystemSshTransport {
    /// SSH executable name/path (defaults to `"ssh"`).
    pub binary: String,
    /// The temporary directory each step's private directory is made in
    /// (defaults to the system's, read when the step runs; the Runner's
    /// executor names the Runner's).
    pub work_dir: Option<PathBuf>,
}

impl Default for SystemSshTransport {
    fn default() -> Self {
        Self {
            binary: "ssh".to_string(),
            work_dir: None,
        }
    }
}

/// The files one SSH step signs in with, in a directory of its own.
#[derive(Debug)]
struct SshFiles {
    dir: PrivateDir,
    /// The credential's private key, when it has one.
    identity: Option<PathBuf>,
    /// The helper ssh asks for the password or the key's passphrase, when
    /// the credential has either.
    askpass: Option<PathBuf>,
}

/// Private key prepared for OpenSSH: PuTTY (PPK) keys are converted to OpenSSH PEM (already
/// decrypted in memory before writing to the ephemeral 0600 identity file), and encrypted keys
/// with a missing or wrong passphrase are diagnosed clearly before connecting (#21712).
struct PreparedPrivateKey {
    content: String,
    already_decrypted: bool,
}

fn prepare_private_key(
    raw_key: &str,
    passphrase: Option<&str>,
) -> Result<PreparedPrivateKey, SshFailure> {
    let normalized = raw_key.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    let passphrase = passphrase.filter(|p| !p.is_empty());

    // 1. PuTTY Private Key (PPKv2 / PPKv3): OpenSSH cannot read PPK directly, so decode it and
    // emit OpenSSH PEM into the ephemeral private directory.
    if trimmed.starts_with("PuTTY-User-Key-File-") {
        let key = decode_secret_key(trimmed, passphrase).map_err(|err| match err {
            SshKeyDecodeError::KeyIsEncrypted
            | SshKeyDecodeError::SshKey(ssh_key::Error::Encrypted) => SshFailure::new(
                "Encrypted private PuTTY key detected, but no passphrase was provided.",
            ),
            SshKeyDecodeError::SshKey(ssh_key::Error::Ppk(ref ppk_err)) => {
                let text = ppk_err.to_string();
                if text.contains("encrypted") {
                    SshFailure::new(
                        "Encrypted private PuTTY key detected, but no passphrase was provided.",
                    )
                } else if text.contains("incorrect MAC") && passphrase.is_some() {
                    SshFailure::new("Invalid passphrase for the SSH private key.")
                } else {
                    SshFailure::new(format!("Could not read the PuTTY private key: {text}"))
                }
            }
            other => SshFailure::new(format!("Could not read the PuTTY private key: {other}")),
        })?;
        let openssh = key.to_openssh(LineEnding::LF).map_err(|err| {
            SshFailure::new(format!(
                "Could not convert the PuTTY private key to OpenSSH format: {err}"
            ))
        })?;
        return Ok(PreparedPrivateKey {
            content: format!("{}\n", openssh.trim_end()),
            already_decrypted: true,
        });
    }

    // 2. OpenSSH private key: check encryption & passphrase upfront for clear errors.
    if trimmed.contains("-----BEGIN OPENSSH PRIVATE KEY-----") {
        if let Ok(pk) = PrivateKey::from_openssh(trimmed) {
            if pk.is_encrypted() {
                let Some(pass) = passphrase else {
                    return Err(SshFailure::new(
                        "Encrypted private SSH key detected, but no passphrase was provided.",
                    ));
                };
                if pk.decrypt(pass).is_err() {
                    return Err(SshFailure::new(
                        "Invalid passphrase for the SSH private key.",
                    ));
                }
            }
        }
    } else if trimmed.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----") {
        // 3. PKCS#8 encrypted PEM key.
        let Some(pass) = passphrase else {
            return Err(SshFailure::new(
                "Encrypted private SSH key detected, but no passphrase was provided.",
            ));
        };
        if let Err(err) = decode_secret_key(trimmed, Some(pass)) {
            if matches!(
                err,
                SshKeyDecodeError::Pkcs8(_)
                    | SshKeyDecodeError::Pad(_)
                    | SshKeyDecodeError::Unpad(_)
                    | SshKeyDecodeError::SshKey(ssh_key::Error::Crypto)
            ) {
                return Err(SshFailure::new(
                    "Invalid passphrase for the SSH private key.",
                ));
            }
        }
    } else if trimmed.contains("Proc-Type: 4,ENCRYPTED") || trimmed.contains("DEK-Info:") {
        // 4. Legacy encrypted PEM (PKCS#1 / SEC1): require passphrase upfront; let OpenSSH
        // decrypt ciphers (such as AES-256-CBC / 3DES) and translate any bad-passphrase log.
        if passphrase.is_none() {
            return Err(SshFailure::new(
                "Encrypted private SSH key detected, but no passphrase was provided.",
            ));
        }
    }

    Ok(PreparedPrivateKey {
        content: format!("{}\n", normalized.trim_end()),
        already_decrypted: false,
    })
}

impl SshFiles {
    /// Writes `sign_in`'s secrets, each in a file only the Runner's user
    /// reads, in a directory of the step's own in the Runner's SSH directory
    /// in `temp_dir`.
    fn write(
        sign_in: &SshSignIn,
        prepared_key: Option<&PreparedPrivateKey>,
        temp_dir: &Path,
    ) -> std::io::Result<Self> {
        let dir = step_dir(temp_dir, &SSH_DIRS)?;
        let identity = match prepared_key {
            Some(key) => Some(dir.write_file("id", &key.content, 0o600)?),
            None => None,
        };
        let passphrase_for_askpass = match prepared_key {
            Some(key) if key.already_decrypted => None,
            _ => sign_in.passphrase.as_ref(),
        };
        // Which prompt gets which secret: ssh asks for a key's passphrase
        // with "Enter passphrase for key '...': " and for a password with
        // "user@host's password: ". Keyboard-interactive is off, so no
        // prompt comes from the machine.
        let mut branches = String::new();
        for (name, secret, pattern) in [
            (
                "passphrase",
                passphrase_for_askpass,
                "\"Enter passphrase for \"*",
            ),
            ("password", sign_in.password.as_ref(), "*\"password: \""),
        ] {
            if let Some(secret) = secret {
                let path = dir.write_file(name, secret, 0o600)?;
                let file = shell_quote(&path.to_string_lossy());
                branches.push_str(&format!("{pattern}) exec cat -- {file} ;;\n"));
            }
        }
        let askpass = if branches.is_empty() {
            None
        } else {
            let script = format!("#!/bin/sh\ncase \"$1\" in\n{branches}esac\nexit 1\n");
            Some(dir.write_file("askpass", &script, 0o700)?)
        };
        Ok(Self {
            dir,
            identity,
            askpass,
        })
    }

    fn known_hosts(&self) -> PathBuf {
        self.dir.path().join("known_hosts")
    }
}

/// Which of a step's two connections a command is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Connection {
    /// Learns the key the machine presents, signing in with nothing.
    Probe,
    /// Signs in with the credential and runs the command.
    Run,
}

impl Connection {
    /// Where ssh writes what it has to say of the connection, apart from
    /// the command's own output.
    fn log_name(self) -> &'static str {
        match self {
            Self::Probe => "probe.log",
            Self::Run => "ssh.log",
        }
    }
}

/// How one `ssh` ended, when its time did not run out.
struct SshEnded {
    exit_code: i32,
    output: String,
    log: String,
}

#[async_trait]
impl SshTransport for SystemSshTransport {
    async fn run_ssh(&self, sign_in: &SshSignIn) -> Result<SshRun, SshFailure> {
        // After "--" ssh reads nothing as an option; a word starting with "-"
        // is still no machine and no user.
        if sign_in.username.starts_with('-') || sign_in.hostname.starts_with('-') {
            return Err(SshFailure::new("The SSH credential's hostname or username starts with \"-\", so the step did not sign in."));
        }
        let prepared_key = match &sign_in.private_key {
            Some(raw_key) => Some(prepare_private_key(raw_key, sign_in.passphrase.as_deref())?),
            None => None,
        };
        let deadline = Instant::now() + sign_in.timeout;
        let parent = self.work_dir.clone().unwrap_or_else(std::env::temp_dir);
        let files = SshFiles::write(sign_in, prepared_key.as_ref(), &parent).map_err(|err| {
            SshFailure::new(format!(
                "The Runner could not write the SSH credential to a private directory: {err}"
            ))
        })?;
        let known_hosts = files.known_hosts();

        let pinned = !sign_in.pinned_host_keys.is_empty();
        if pinned {
            let probe = self.command(sign_in, &files, Connection::Probe);
            let ended =
                run_ssh_command(probe, sign_in, &files, Connection::Probe, deadline).await?;
            let Some(presented) = read_known_host_key(&known_hosts) else {
                return Err(SshFailure::new(sign_in_failure(&ended.log, sign_in)));
            };
            if !sign_in
                .pinned_host_keys
                .iter()
                .any(|key| key.fingerprint == presented.fingerprint)
            {
                return Err(SshFailure::new(host_key_mismatch_message(&presented)));
            }
        }
        let command = self.command(sign_in, &files, Connection::Run);
        let ended = run_ssh_command(command, sign_in, &files, Connection::Run, deadline).await?;
        if !signed_in(&ended.log) {
            return Err(SshFailure {
                message: sign_in_failure(&ended.log, sign_in),
                output: ended.output,
            });
        }
        Ok(SshRun {
            exit_code: ended.exit_code,
            output: ended.output,
            presented_host_key: read_known_host_key(&known_hosts),
        })
    }
}

impl SystemSshTransport {
    /// `ssh` for `sign_in`'s `connection`, with the step's directory as its
    /// home and nothing else of this host's.
    fn command(&self, sign_in: &SshSignIn, files: &SshFiles, connection: Connection) -> Command {
        let probe = connection == Connection::Probe;
        let identity = files.identity.as_deref().filter(|_| !probe);
        let askpass = files.askpass.as_deref().filter(|_| !probe);
        let yes_no = |on: bool| if on { "yes" } else { "no" };
        // Pinned, the run accepts only the key the probe found and checked.
        let checking = if !probe && !sign_in.pinned_host_keys.is_empty() {
            "yes"
        } else {
            "accept-new"
        };
        let mut options: Vec<String> = vec![
            // A prompt is answered by the helper, or not at all.
            format!("BatchMode={}", yes_no(askpass.is_none())),
            "IdentitiesOnly=yes".to_string(),
            "IdentityAgent=none".to_string(),
            format!("PubkeyAuthentication={}", yes_no(identity.is_some())),
            format!(
                "PasswordAuthentication={}",
                yes_no(!probe && sign_in.password.is_some())
            ),
            "NumberOfPasswordPrompts=1".to_string(),
            "KbdInteractiveAuthentication=no".to_string(),
            "HostbasedAuthentication=no".to_string(),
            "GSSAPIAuthentication=no".to_string(),
            format!("StrictHostKeyChecking={checking}"),
            format!("UserKnownHostsFile={}", files.known_hosts().display()),
            "GlobalKnownHostsFile=/dev/null".to_string(),
            "CheckHostIP=no".to_string(),
            "UpdateHostKeys=no".to_string(),
            // "Authenticated to ..." says the step signed in (`signed_in`).
            "LogLevel=VERBOSE".to_string(),
        ];
        if let Some(identity) = identity {
            options.push(format!("IdentityFile={}", identity.display()));
            // Match Node's ssh2 defaults so RSA keys still authenticate against older servers
            // that only offer `ssh-rsa` pubkey signatures (#21712).
            options.push("PubkeyAcceptedKeyTypes=+ssh-rsa".to_string());
        }
        if let Some(algorithms) = ssh_host_key_algorithms(&sign_in.pinned_host_keys) {
            options.push(format!("HostKeyAlgorithms={}", algorithms.join(",")));
        } else {
            // Keep modern host key algorithms preferred while allowing `ssh-rsa` fallback for
            // older Linux hosts and network appliances (#21712).
            options.push("HostKeyAlgorithms=+ssh-rsa".to_string());
        }

        let mut command = Command::new(&self.binary);
        command
            .args(["-F", "/dev/null", "-E"])
            .arg(files.dir.path().join(connection.log_name()));
        for option in options {
            command.arg("-o").arg(option);
        }
        // The user is an option's value and the machine follows "--": ssh
        // reads neither as an option, whatever they hold.
        command
            .arg("-p")
            .arg(sign_in.port.to_string())
            .arg("-l")
            .arg(&sign_in.username)
            .arg("--")
            .arg(&sign_in.hostname)
            .arg(if probe { "true" } else { &sign_in.command })
            .env_clear()
            .env("HOME", files.dir.path())
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)));
        if let Some(askpass) = askpass {
            command
                .env("SSH_ASKPASS", askpass)
                .env("SSH_ASKPASS_REQUIRE", "force")
                // An OpenSSH older than SSH_ASKPASS_REQUIRE asks the helper
                // only when there is a display.
                .env("DISPLAY", ":0");
        }
        command
    }
}

/// Runs one `ssh` until `deadline`: its exit code (Node's 1 when a signal
/// ended it), what the command printed (stdout, then stderr on a line of
/// its own) and what ssh logged.
async fn run_ssh_command(
    command: Command,
    sign_in: &SshSignIn,
    files: &SshFiles,
    connection: Connection,
    deadline: Instant,
) -> Result<SshEnded, SshFailure> {
    let left = deadline.saturating_duration_since(Instant::now());
    // A deadline already passed is no timeout to `run_command`: one millisecond is.
    let left_ms = u64::try_from(left.as_millis()).unwrap_or(u64::MAX).max(1);
    // One more than the step's output keeps, so that the output says that it was cut.
    let keep = Keep::Head(MAX_BASH_OUTPUT_BYTES + 1);
    let (stdout, stderr, exit_code, timed_out, signal) = match run_command(
        command, left_ms, keep, keep,
    )
    .await
    {
        CommandRun::NotStarted(err) => {
            return Err(SshFailure::new(format!(
                    "ssh could not be started on this Runner ({err}). Install the OpenSSH client (ssh) on the Runner's host."
                )));
        }
        CommandRun::Ended {
            stdout,
            stderr,
            exit_code,
            timed_out,
            signal,
            ..
        } => (stdout.text, stderr.text, exit_code, timed_out, signal),
    };
    if timed_out {
        return Err(SshFailure {
            message: format!(
                "SSH step timed out after {}ms.",
                sign_in.timeout.as_millis()
            ),
            output: format!("{stdout}{stderr}"),
        });
    }
    if let Some(sig) = signal {
        return Err(SshFailure {
            message: describe_signal_termination(sig),
            output: format!("{stdout}{stderr}"),
        });
    }
    let mut output = stdout;
    if !stderr.is_empty() {
        output.push('\n');
        output.push_str(&stderr);
    }
    let log =
        std::fs::read_to_string(files.dir.path().join(connection.log_name())).unwrap_or_default();
    Ok(SshEnded {
        exit_code: exit_code.unwrap_or(1),
        output,
        log,
    })
}

/// Whether ssh signed in: it logs so, at `VERBOSE`, before the command runs.
fn signed_in(log: &str) -> bool {
    log.lines()
        .any(|line| line.trim_start().starts_with("Authenticated to "))
}

/// Why ssh did not sign in, in its own words: the last thing it logged that
/// is not news of a connection going as it should. A machine with no key of
/// the types the step names is told in Node's words.
fn sign_in_failure(log: &str, sign_in: &SshSignIn) -> String {
    if log.lines().any(|line| {
        line.contains("incorrect passphrase supplied to decrypt private key")
            || line.contains("bad decrypt")
            || (line.contains("Load key") && line.contains("error in libcrypto"))
    }) {
        return if sign_in.passphrase.as_deref().is_some_and(|p| !p.is_empty()) {
            "Invalid passphrase for the SSH private key.".to_string()
        } else {
            "Encrypted private SSH key detected, but no passphrase was provided.".to_string()
        };
    }
    if log
        .lines()
        .any(|line| line.contains("Load key") && line.contains("invalid format"))
    {
        return "The SSH private key could not be read: invalid key format.".to_string();
    }
    let reason = log.lines().map(str::trim).rfind(|line| {
        !line.is_empty()
            && ![
                "Warning: Permanently added",
                "Authenticated to ",
                "Transferred:",
                "Bytes per second:",
            ]
            .iter()
            .any(|news| line.starts_with(news))
    });
    match reason {
        Some(reason)
            if reason.contains("no matching host key type found")
                && ssh_host_key_algorithms(&sign_in.pinned_host_keys).is_some() =>
        {
            host_key_type_mismatch_message(&sign_in.pinned_host_keys)
        }
        Some(reason) => reason.to_string(),
        None => "ssh did not sign in to the machine, and did not say why.".to_string(),
    }
}

/// The key a known-hosts file of one step's own holds: the one the machine
/// presented. `None` when it holds none (the machine was never reached).
fn read_known_host_key(path: &Path) -> Option<SshHostKey> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace().skip(1);
        let key_type = words.next()?;
        let blob = STANDARD.decode(words.next()?).ok()?;
        Some(SshHostKey {
            fingerprint: ssh_host_key_fingerprint(&blob),
            key_type: Some(key_type.to_string()),
        })
    })
}

/// A key's fingerprint as OpenSSH writes it: `SHA256:` and its digest in
/// unpadded base64 (Node's `getSshHostKeyFingerprint`).
pub fn ssh_host_key_fingerprint(blob: &[u8]) -> String {
    format!(
        "{SSH_FINGERPRINT_PREFIX}{}",
        STANDARD_NO_PAD.encode(Sha256::digest(blob))
    )
}
