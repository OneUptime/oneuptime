//! Workspace path/git guard and fail-closed `RunnerSandboxDriver`.

use super::*;
use crate::governance::SecretRedactor;
use ou_config::EnvSource;
use rustix::process::{Pid, Signal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use url::Url;
use uuid::Uuid;

// ============================================================================
// CodeAgentWorkspaceGuard (Traversal, Symlink, .git & Mutating Git Defense)
// ============================================================================

/// Canonicalized workspace path target validated by `CodeAgentWorkspaceGuard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceTarget {
    /// Real absolute path inside the canonical workspace root.
    pub absolute_path: PathBuf,
    /// Relative path from the canonical workspace root (`"."` for the root itself).
    pub relative_path: PathBuf,
}

pub(super) const REFUSED_GIT_SUBCOMMANDS: &[&str] = &[
    "push",
    "commit",
    "reset",
    "checkout",
    "switch",
    "restore",
    "stash",
    "clean",
    "rebase",
    "merge",
    "cherry-pick",
    "revert",
    "am",
    "apply",
    "filter-branch",
    "update-ref",
    "remote",
    "config",
    "credential",
    "gc",
    "prune",
];

pub(super) const GIT_OPTIONS_WITH_VALUE: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--exec-path",
];

/// Path-traversal, symlink-escape, `.git` metadata, and mutating-git guard for workspace tools.
#[derive(Debug, Clone)]
pub struct CodeAgentWorkspaceGuard {
    pub(super) root: PathBuf,
}

impl CodeAgentWorkspaceGuard {
    /// Creates a guard anchored to `workspace_root` (canonicalized immediately).
    pub fn new(workspace_root: impl AsRef<Path>) -> Result<Self, CodeAgentError> {
        Self::at(workspace_root.as_ref())
    }

    // One function whatever type `new` is called with.
    pub(super) fn at(workspace_root: &Path) -> Result<Self, CodeAgentError> {
        let canonical = fs::canonicalize(workspace_root).map_err(|e| {
            CodeAgentError::WorkspaceRefused(format!("invalid workspace root: {e}"))
        })?;
        Ok(Self { root: canonical })
    }

    /// Returns the canonical workspace root path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Lexical check refusing `..` escapes, NUL bytes, absolute outside paths, and sibling-prefix tricks.
    pub fn resolve_lexical(&self, requested_path: &str) -> Result<PathBuf, CodeAgentError> {
        if requested_path.is_empty() {
            return Err(CodeAgentError::WorkspaceRefused(
                "A file path is required".to_string(),
            ));
        }
        if requested_path.contains('\0') {
            return Err(CodeAgentError::WorkspaceRefused(
                "Path contains NUL character".to_string(),
            ));
        }
        let req = Path::new(requested_path);
        let joined = if req.is_absolute() {
            req.to_path_buf()
        } else {
            self.root.join(req)
        };
        let normalized = normalize_lexical(&joined);
        if !is_within(&self.root, &normalized) {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "Path escapes the workspace: {requested_path}"
            )));
        }
        Ok(normalized)
    }

    /// Resolves a path for reading (`read_file`, `list_directory`, `search_files`),
    /// walking component-by-component and refusing any symlink pointing outside the workspace
    /// or dangling links.
    pub fn resolve_for_read(
        &self,
        requested_path: &str,
    ) -> Result<WorkspaceTarget, CodeAgentError> {
        self.resolve_real_target(requested_path)
    }

    /// Resolves a path for writing (`write_file`, `edit_file`):
    /// refuses escaping symlinks, the workspace root itself, and anything under `.git`.
    pub fn resolve_for_write(
        &self,
        requested_path: &str,
    ) -> Result<WorkspaceTarget, CodeAgentError> {
        let target = self.resolve_real_target(requested_path)?;
        if target.relative_path == Path::new(".") || target.relative_path.as_os_str().is_empty() {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "Cannot write to the workspace root itself: {requested_path}"
            )));
        }
        if is_in_git_metadata(&target.relative_path) {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "Refused: {requested_path} is inside repository git metadata (.git)"
            )));
        }
        Ok(target)
    }

    /// Resolves a directory entry for `delete_file` / `move_file`: resolves symlinks in parent
    /// directories, does NOT follow a final symlink component, refuses root and `.git`.
    pub fn resolve_entry(&self, requested_path: &str) -> Result<WorkspaceTarget, CodeAgentError> {
        let mut parts = self.parts_below_root(requested_path)?;
        let Some(file_name) = parts.pop() else {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "Cannot delete or move the workspace root itself: {requested_path}"
            )));
        };
        let parent_str = if parts.is_empty() {
            ".".to_string()
        } else {
            parts
                .iter()
                .collect::<PathBuf>()
                .to_string_lossy()
                .into_owned()
        };
        // The parent, resolved, is inside the workspace, and so is a name in it.
        let parent_target = self.resolve_real_target(&parent_str)?;
        let abs = parent_target.absolute_path.join(file_name);
        let rel = abs
            .strip_prefix(&self.root)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        if is_in_git_metadata(&rel) {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "Refused: {requested_path} is inside repository git metadata (.git)"
            )));
        }
        Ok(WorkspaceTarget {
            absolute_path: abs,
            relative_path: rel,
        })
    }

    /// The names a path inside the workspace goes through below its root (none for the
    /// root itself), refusing one outside it. `resolve_lexical` keeps a path inside the
    /// root and leaves no `.` or `..` in it.
    pub(super) fn parts_below_root(
        &self,
        requested_path: &str,
    ) -> Result<Vec<OsString>, CodeAgentError> {
        let lexical = self.resolve_lexical(requested_path)?;
        Ok(lexical
            .strip_prefix(&self.root)
            .map(|rel| rel.iter().map(OsStr::to_os_string).collect())
            .unwrap_or_default())
    }

    /// Checks a shell command before `run_command` to block mutating `git` subcommands.
    pub fn check_shell_command(command: &str) -> Result<(), CodeAgentError> {
        for segment in split_shell_segments(command) {
            let mut tokens: Vec<&str> = segment.split_whitespace().collect();
            while tokens.first().is_some_and(|t| is_env_assignment(t)) {
                tokens.remove(0);
            }
            let Some(&first) = tokens.first() else {
                continue;
            };
            // `git`, `/usr/bin/git` and `"git"` alike: Node strips one quote from each
            // end of the executable's name before reading its last path segment. It
            // compares the name case-sensitively; refusing `GIT` too is deliberate, as on
            // a case-insensitive file system (macOS, Windows) it runs git.
            let unquoted = first.strip_prefix(['"', '\'']).unwrap_or(first);
            let unquoted = unquoted.strip_suffix(['"', '\'']).unwrap_or(unquoted);
            let bin = unquoted.rsplit('/').next().unwrap_or(unquoted);
            if !bin.eq_ignore_ascii_case("git") {
                continue;
            }
            if let Some(sub) = extract_git_subcommand(&tokens[1..]) {
                let sub_lc = sub.to_ascii_lowercase();
                if REFUSED_GIT_SUBCOMMANDS.contains(&sub_lc.as_str()) {
                    // Node's words, which tell the model what to do instead.
                    return Err(CodeAgentError::WorkspaceRefused(format!(
                        "Refused: `git {sub_lc}` is not available to you. The surrounding pipeline owns this repository's git state — it created the branch, and it stages, commits and pushes your changes once you are done. Running git yourself would hide your work from it. Change files with edit_file, write_file, delete_file and move_file and leave git alone; read-only git (status, diff, log, show, grep) is allowed."
                    )));
                }
            }
        }
        Ok(())
    }

    pub(super) fn resolve_real_target(
        &self,
        requested_path: &str,
    ) -> Result<WorkspaceTarget, CodeAgentError> {
        let parts = self.parts_below_root(requested_path)?;
        // Each step stays inside the workspace: a name joined to a directory in it, or
        // a symlink resolved and checked to be in it.
        let mut current = self.root.clone();
        for (idx, seg) in parts.iter().enumerate() {
            let next = current.join(seg);
            match fs::symlink_metadata(&next) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    let resolved = fs::canonicalize(&next).map_err(|_| {
                        CodeAgentError::WorkspaceRefused(format!(
                            "Refused: {requested_path} follows a broken or escaping symlink"
                        ))
                    })?;
                    if !is_within(&self.root, &resolved) {
                        return Err(CodeAgentError::WorkspaceRefused(format!(
                            "Refused: {requested_path} leads outside the workspace (through a symlink)"
                        )));
                    }
                    current = resolved;
                }
                Ok(_) => current = next,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // Not there yet (a new file to write): the rest of the path as given.
                    current = next;
                    current.extend(&parts[idx + 1..]);
                    break;
                }
                Err(e) => return Err(io_error(e)),
            }
        }

        let relative_path = match current.strip_prefix(&self.root) {
            Ok(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };

        Ok(WorkspaceTarget {
            absolute_path: current,
            relative_path,
        })
    }
}

/// `path` (always absolute here) with each `..` taking off the name before it.
pub(super) fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        if comp == Component::ParentDir {
            out.pop();
        } else {
            out.push(comp);
        }
    }
    out
}

pub(super) fn is_within(root: &Path, candidate: &Path) -> bool {
    candidate == root || candidate.starts_with(root)
}

pub(crate) fn is_in_git_metadata(rel: &Path) -> bool {
    rel.iter()
        .any(|part| part.to_string_lossy().eq_ignore_ascii_case(".git"))
}

pub(super) fn split_shell_segments(command: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0usize;
    let bytes = command.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let two = bytes.get(i..i + 2);
        if matches!(two, Some(b"&&" | b"||" | b"$(")) {
            segments.push(&command[start..i]);
            i += 2;
            start = i;
        } else if matches!(bytes[i], b';' | b'\n' | b'|' | b'&' | b'(' | b')' | b'`') {
            segments.push(&command[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < command.len() {
        segments.push(&command[start..]);
    }
    segments
}

pub(super) fn is_env_assignment(token: &str) -> bool {
    if let Some((name, _)) = token.split_once('=') {
        !name.is_empty()
            && name.bytes().enumerate().all(|(i, b)| {
                (i == 0 && (b.is_ascii_alphabetic() || b == b'_'))
                    || (i > 0 && (b.is_ascii_alphanumeric() || b == b'_'))
            })
    } else {
        false
    }
}

pub(super) fn extract_git_subcommand<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut i = 0;
    while i < args.len() {
        let tok = args[i];
        if GIT_OPTIONS_WITH_VALUE.contains(&tok) {
            i += 2;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(tok);
    }
    None
}

// ============================================================================
// RunnerSandboxDriver (host | docker | podman | gvisor | kata)
// ============================================================================

/// Supported sandbox execution runtimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxRuntimeMode {
    /// Direct host execution (allowed ONLY on self-hosted Project Runners; hard-refused on Global Runners).
    Host,
    /// Docker container isolation.
    Docker,
    /// Podman container isolation.
    Podman,
    /// gVisor (`--runtime=runsc`) isolation.
    GVisor,
    /// Kata Containers (`--runtime=kata-runtime`) microVM isolation.
    Kata,
}

impl SandboxRuntimeMode {
    /// Parses `ONEUPTIME_RUNNER_SANDBOX_MODE`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "host" => Some(Self::Host),
            "docker" => Some(Self::Docker),
            "podman" => Some(Self::Podman),
            "gvisor" => Some(Self::GVisor),
            "kata" => Some(Self::Kata),
            _ => None,
        }
    }

    /// Returns `true` if this mode provides container/microVM isolation.
    pub fn is_isolated(self) -> bool {
        !matches!(self, Self::Host)
    }

    /// Default container engine binary name.
    pub fn default_engine_binary(self) -> Option<&'static str> {
        match self {
            Self::Host => None,
            Self::Docker | Self::GVisor | Self::Kata => Some("docker"),
            Self::Podman => Some("podman"),
        }
    }

    /// Default OCI runtime flag value for gVisor/Kata.
    pub fn default_oci_runtime(self) -> Option<&'static str> {
        match self {
            Self::GVisor => Some(DEFAULT_GVISOR_RUNTIME),
            Self::Kata => Some(DEFAULT_KATA_RUNTIME),
            _ => None,
        }
    }
}

/// Network posture inside a sandbox container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxNetworkPolicy {
    /// `--network=none` (default fail-closed).
    None,
    /// Explicitly configured dedicated non-host egress network.
    AllowlistedEgress,
}

impl SandboxNetworkPolicy {
    /// Parses `ONEUPTIME_RUNNER_SANDBOX_NETWORK_POLICY` (`parseSandboxNetworkPolicy`).
    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("allowlisted-egress") {
            Self::AllowlistedEgress
        } else {
            Self::None
        }
    }
}

pub(super) fn default_true() -> bool {
    true
}

/// Configuration for `RunnerSandboxDriver`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerSandboxConfig {
    /// Selected sandbox runtime mode.
    pub mode: SandboxRuntimeMode,
    /// Non-`None` when `ONEUPTIME_RUNNER_SANDBOX_MODE` held an unrecognized value.
    #[serde(default)]
    pub invalid_mode_value: Option<String>,
    /// Hard-refuse `Host` mode when `true` (mandatory on Global Runners).
    pub require_isolated_sandbox: bool,
    /// Optional container engine binary override.
    pub engine_binary: Option<String>,
    /// Optional OCI runtime override (`runsc`, `kata-runtime`).
    pub oci_runtime: Option<String>,
    /// Container image reference.
    pub image: String,
    /// Container workspace mount path (default `/workspace`).
    pub workspace_mount_path: String,
    /// Non-root UID:GID inside container (default `65532:65532`).
    pub user: String,
    /// PIDs limit (default `256`, clamped `16..=4096`).
    pub pids_limit: u32,
    /// CPU limit (default `2.0`, clamped `0.25..=16.0`).
    pub cpus: f64,
    /// Memory limit in MiB (default `2048`, clamped `128..=32768`).
    pub memory_mb: u32,
    /// Optional memory+swap cap in MiB (`None` defaults to `memory_mb`, disabling swap).
    #[serde(default)]
    pub memory_swap_mb: Option<u32>,
    /// `/tmp` tmpfs size in MiB (default `512`, clamped `32..=8192`).
    pub tmpfs_size_mb: u32,
    /// Whether `/tmp` is mounted `noexec` (default `true`).
    #[serde(default = "default_true")]
    pub tmpfs_noexec: bool,
    /// Network policy (default `None` -> `--network=none`).
    pub network_policy: SandboxNetworkPolicy,
    /// Dedicated egress network name when `network_policy == AllowlistedEgress`.
    pub egress_network: Option<String>,
    /// Optional explicit allowlisted egress hosts (`ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS`).
    #[serde(default)]
    pub allowed_egress_hosts: Vec<String>,
    /// Optional HTTP(S) egress proxy URL (`ONEUPTIME_RUNNER_SANDBOX_EGRESS_PROXY_URL`).
    #[serde(default)]
    pub egress_proxy_url: Option<String>,
    /// Optional seccomp profile path (`ONEUPTIME_RUNNER_SANDBOX_SECCOMP_PROFILE`).
    #[serde(default)]
    pub seccomp_profile: Option<String>,
    /// Additional allowed non-secret environment variable names.
    pub extra_env_allowlist: Vec<String>,
}

impl Default for RunnerSandboxConfig {
    fn default() -> Self {
        Self {
            mode: SandboxRuntimeMode::Host,
            invalid_mode_value: None,
            require_isolated_sandbox: false,
            engine_binary: None,
            oci_runtime: None,
            image: DEFAULT_SANDBOX_IMAGE.to_string(),
            workspace_mount_path: DEFAULT_SANDBOX_WORKSPACE_MOUNT.to_string(),
            user: DEFAULT_SANDBOX_USER.to_string(),
            pids_limit: DEFAULT_SANDBOX_PIDS_LIMIT,
            cpus: DEFAULT_SANDBOX_CPUS,
            memory_mb: DEFAULT_SANDBOX_MEMORY_MB,
            memory_swap_mb: None,
            tmpfs_size_mb: DEFAULT_SANDBOX_TMPFS_SIZE_MB,
            tmpfs_noexec: true,
            network_policy: SandboxNetworkPolicy::None,
            egress_network: None,
            allowed_egress_hosts: Vec::new(),
            egress_proxy_url: None,
            seccomp_profile: None,
            extra_env_allowlist: Vec::new(),
        }
    }
}

pub(super) fn parse_bounded_u32(raw: Option<&str>, default_val: u32, min: u32, max: u32) -> u32 {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_val;
    };
    let Ok(parsed) = trimmed.parse::<f64>() else {
        return default_val;
    };
    if !parsed.is_finite() {
        return default_val;
    }
    let clamped = parsed.clamp(f64::from(min), f64::from(max)).floor();
    clamped as u32
}

pub(super) fn parse_bounded_f64(raw: Option<&str>, default_val: f64, min: f64, max: f64) -> f64 {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_val;
    };
    let Ok(parsed) = trimmed.parse::<f64>() else {
        return default_val;
    };
    if !parsed.is_finite() {
        return default_val;
    }
    parsed.clamp(min, max)
}

pub(super) fn parse_bool_with_default(raw: Option<&str>, default_val: bool) -> bool {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_val;
    };
    match trimmed.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        _ => default_val,
    }
}

pub(super) fn parse_csv_dedup(raw: Option<&str>) -> Vec<String> {
    let Some(text) = raw else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for part in text.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

impl RunnerSandboxConfig {
    /// Parses all `ONEUPTIME_RUNNER_SANDBOX_*` environment variables matching
    /// legacy Node's `parseRunnerSandboxConfigFromEnv`.
    pub fn from_env(env: &EnvSource, require_isolated_sandbox: bool) -> Self {
        let raw_mode = env
            .get("ONEUPTIME_RUNNER_SANDBOX_MODE")
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (mode, invalid_mode_value) = match raw_mode {
            Some(raw) => match SandboxRuntimeMode::parse(raw) {
                Some(parsed) => (parsed, None),
                None => (SandboxRuntimeMode::Host, Some(raw.to_string())),
            },
            None => (SandboxRuntimeMode::Host, None),
        };

        let non_empty = |key: &str| -> Option<String> {
            env.get(key)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        };

        let memory_mb = parse_bounded_u32(
            env.get("ONEUPTIME_RUNNER_SANDBOX_MEMORY_MB"),
            DEFAULT_SANDBOX_MEMORY_MB,
            MIN_SANDBOX_MEMORY_MB,
            MAX_SANDBOX_MEMORY_MB,
        );

        Self {
            mode,
            invalid_mode_value,
            require_isolated_sandbox,
            engine_binary: non_empty("ONEUPTIME_RUNNER_SANDBOX_ENGINE_BINARY"),
            oci_runtime: non_empty("ONEUPTIME_RUNNER_SANDBOX_RUNTIME"),
            image: non_empty("ONEUPTIME_RUNNER_SANDBOX_IMAGE")
                .unwrap_or_else(|| DEFAULT_SANDBOX_IMAGE.to_string()),
            workspace_mount_path: DEFAULT_SANDBOX_WORKSPACE_MOUNT.to_string(),
            user: non_empty("ONEUPTIME_RUNNER_SANDBOX_USER")
                .unwrap_or_else(|| DEFAULT_SANDBOX_USER.to_string()),
            pids_limit: parse_bounded_u32(
                env.get("ONEUPTIME_RUNNER_SANDBOX_PIDS_LIMIT"),
                DEFAULT_SANDBOX_PIDS_LIMIT,
                MIN_SANDBOX_PIDS_LIMIT,
                MAX_SANDBOX_PIDS_LIMIT,
            ),
            cpus: parse_bounded_f64(
                env.get("ONEUPTIME_RUNNER_SANDBOX_CPUS"),
                DEFAULT_SANDBOX_CPUS,
                MIN_SANDBOX_CPUS,
                MAX_SANDBOX_CPUS,
            ),
            memory_mb,
            memory_swap_mb: Some(memory_mb),
            tmpfs_size_mb: parse_bounded_u32(
                env.get("ONEUPTIME_RUNNER_SANDBOX_TMPFS_SIZE_MB"),
                DEFAULT_SANDBOX_TMPFS_SIZE_MB,
                MIN_SANDBOX_TMPFS_SIZE_MB,
                MAX_SANDBOX_TMPFS_SIZE_MB,
            ),
            tmpfs_noexec: parse_bool_with_default(
                env.get("ONEUPTIME_RUNNER_SANDBOX_TMPFS_NOEXEC"),
                true,
            ),
            network_policy: SandboxNetworkPolicy::parse(
                env.get("ONEUPTIME_RUNNER_SANDBOX_NETWORK_POLICY")
                    .unwrap_or_default(),
            ),
            egress_network: non_empty("ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK"),
            allowed_egress_hosts: parse_csv_dedup(
                env.get("ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS"),
            ),
            egress_proxy_url: non_empty("ONEUPTIME_RUNNER_SANDBOX_EGRESS_PROXY_URL"),
            seccomp_profile: non_empty("ONEUPTIME_RUNNER_SANDBOX_SECCOMP_PROFILE"),
            extra_env_allowlist: parse_csv_dedup(env.get("ONEUPTIME_RUNNER_SANDBOX_ENV_ALLOWLIST")),
        }
    }
}

/// Result of running a command inside `RunnerSandboxDriver`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxExecutionResult {
    /// Exit code (None if timed out / signal killed).
    pub exit_code: Option<i32>,
    /// Combined redacted stdout+stderr output.
    pub output: String,
    /// Whether the command exceeded its timeout.
    pub timed_out: bool,
}

pub(super) const DEFAULT_CONTAINER_ENV_ALLOWLIST: &[&str] = &[
    "NODE_ENV",
    "TZ",
    "LANG",
    "LC_ALL",
    "TERM",
    "FORCE_COLOR",
    "NO_COLOR",
    "NPM_CONFIG_CACHE",
    "PIP_CACHE_DIR",
    "GOPATH",
    "GOCACHE",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "PYTHONPATH",
    "PYTHONDONTWRITEBYTECODE",
    "RUST_BACKTRACE",
    "GOFLAGS",
    "CI",
];

pub(super) const BLOCKED_SANDBOX_ENV_EXACT: &[&str] = &[
    "GIT_ASKPASS",
    "ONEUPTIME_GIT_ACCESS_TOKEN",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "KUBECONFIG",
    "CONTAINER_HOST",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "NODE_OPTIONS",
    "BASH_ENV",
    "ENV",
    "PROMPT_COMMAND",
    "IFS",
];

pub(super) const BLOCKED_SANDBOX_ENV_PREFIXES: &[&str] = &[
    "AWS_",
    "AZURE_",
    "GCP_",
    "GOOGLE_CLOUD_",
    "DOCKER_",
    "PODMAN_",
    "KUBERNETES_",
    "GH_",
    "GITHUB_",
    "GITLAB_",
    "GL_",
    "NPM_TOKEN",
    "ONEUPTIME_",
];

pub(super) const BLOCKED_SANDBOX_ENV_SUBSTRINGS: &[&str] = &[
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "TOKEN",
    "PRIVATE_KEY",
    "API_KEY",
    "ACCESS_KEY",
    "CREDENTIAL",
    "AUTH",
    "COOKIE",
];

pub(super) const FORBIDDEN_WORKSPACE_ROOTS: &[&str] = &[
    "/", "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/proc", "/root", "/run", "/sbin",
    "/sys", "/usr", "/var/run", "/home",
];

pub(super) const FORBIDDEN_WORKSPACE_PREFIXES: &[&str] = &[
    "/proc/",
    "/sys/",
    "/dev/",
    "/etc/",
    "/root/",
    "/var/run/",
    "/run/secrets/",
];

pub(super) const FORBIDDEN_EGRESS_NETWORKS: &[&str] =
    &["host", "none", "default", "bridge", "slirp4netns", "pasta"];

/// Hardened container / host sandbox driver for `InHouseCodeAgent` and `BuildVerification`.
#[derive(Debug, Clone)]
pub struct RunnerSandboxDriver {
    pub(super) config: RunnerSandboxConfig,
}

impl RunnerSandboxDriver {
    /// Creates a new sandbox driver with `config`.
    pub fn new(config: RunnerSandboxConfig) -> Self {
        Self { config }
    }

    /// Returns the active sandbox configuration.
    pub fn config(&self) -> &RunnerSandboxConfig {
        &self.config
    }

    /// Returns `true` if `env_name` is hard-blocked from ever entering a sandbox container.
    pub fn is_blocked_sandbox_env_name(env_name: &str) -> bool {
        let up = env_name.to_ascii_uppercase();
        if is_runner_own_env_name(&up) {
            return true;
        }
        if BLOCKED_SANDBOX_ENV_EXACT.contains(&up.as_str()) {
            return true;
        }
        if BLOCKED_SANDBOX_ENV_PREFIXES
            .iter()
            .any(|p| up.starts_with(p))
        {
            return true;
        }
        BLOCKED_SANDBOX_ENV_SUBSTRINGS
            .iter()
            .any(|sub| up.contains(sub))
    }

    /// Validates that a host workspace path is safe to bind-mount into a container.
    pub fn validate_workspace_mount(workspace_dir: &Path) -> Result<String, CodeAgentError> {
        let s = workspace_dir.to_string_lossy();
        let trimmed = s.trim_end_matches('/');
        let normalized = if trimmed.is_empty() { "/" } else { trimmed };

        if FORBIDDEN_WORKSPACE_ROOTS.contains(&normalized) {
            return Err(CodeAgentError::SandboxRefused(format!(
                "forbidden host mount root `{normalized}`"
            )));
        }
        if FORBIDDEN_WORKSPACE_PREFIXES
            .iter()
            .any(|p| normalized.starts_with(p))
        {
            return Err(CodeAgentError::SandboxRefused(format!(
                "forbidden host mount subtree `{normalized}`"
            )));
        }
        Ok(normalized.to_string())
    }

    /// Validates that `--user` is a safe non-root `uid:gid` pair.
    pub fn validate_non_root_user(user: &str) -> Result<(), CodeAgentError> {
        let trimmed = user.trim();
        if trimmed.is_empty() {
            return Err(CodeAgentError::SandboxRefused(
                "sandbox user must not be empty".to_string(),
            ));
        }
        for part in trimmed.split(':') {
            if part.is_empty()
                || part.eq_ignore_ascii_case("root")
                || part == "0"
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            {
                return Err(CodeAgentError::SandboxRefused(format!(
                    "sandbox user `{trimmed}` must be non-root"
                )));
            }
        }
        Ok(())
    }

    /// Filters caller environment variables through strict allowlist + hard credential denylist.
    pub fn filter_container_env(
        &self,
        caller_env: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let mut allowed: HashSet<String> = DEFAULT_CONTAINER_ENV_ALLOWLIST
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        for extra in &self.config.extra_env_allowlist {
            allowed.insert(extra.clone());
        }

        let mut out = BTreeMap::new();
        for (k, v) in caller_env {
            if Self::is_blocked_sandbox_env_name(k) {
                continue;
            }
            if allowed.contains(k) {
                out.insert(k.clone(), v.clone());
            }
        }
        out.insert("CI".to_string(), "true".to_string());
        out
    }

    /// Validates posture and constructs hardened container `argv` for `(engine_bin, args)`.
    ///
    /// Hard-refuses `Host` mode whenever `require_isolated_sandbox` is `true` (Global Runners).
    pub fn build_container_argv(
        &self,
        workspace_dir: &Path,
        command: &str,
        caller_env: &BTreeMap<String, String>,
        container_name: &str,
    ) -> Result<(String, Vec<String>), CodeAgentError> {
        // Host mode runs no engine, and no container.
        let Some(engine) = self.engine() else {
            return Err(CodeAgentError::SandboxRefused(
                UNSANDBOXED_GLOBAL_RUNNER_REFUSAL.to_string(),
            ));
        };

        let host_ws = Self::validate_workspace_mount(workspace_dir)?;
        Self::validate_non_root_user(&self.config.user)?;

        let tmpfs_opts = if self.config.tmpfs_noexec {
            format!(
                "/tmp:rw,noexec,nosuid,nodev,size={}m",
                self.config.tmpfs_size_mb
            )
        } else {
            format!("/tmp:rw,nosuid,nodev,size={}m", self.config.tmpfs_size_mb)
        };
        let memory_swap_mb = self.config.memory_swap_mb.unwrap_or(self.config.memory_mb);

        let mut args = vec![
            "run".to_string(),
            "--rm".to_string(),
            "--name".to_string(),
            container_name.to_string(),
            "--read-only".to_string(),
            "--tmpfs".to_string(),
            tmpfs_opts,
            "--user".to_string(),
            self.config.user.clone(),
            "--cap-drop=ALL".to_string(),
            "--security-opt=no-new-privileges".to_string(),
            format!("--pids-limit={}", self.config.pids_limit),
            format!("--cpus={}", format_cpus(self.config.cpus)),
            format!("--memory={}m", self.config.memory_mb),
            format!("--memory-swap={memory_swap_mb}m"),
        ];

        if let Some(seccomp) = self
            .config
            .seccomp_profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push(format!("--security-opt=seccomp={seccomp}"));
        }

        // Network isolation
        let mut proxy_env: Vec<(&'static str, String)> = Vec::new();
        match self.config.network_policy {
            SandboxNetworkPolicy::None => {
                args.push("--network=none".to_string());
            }
            SandboxNetworkPolicy::AllowlistedEgress => {
                let net = self
                    .config
                    .egress_network
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CodeAgentError::SandboxRefused(
                            "allowlisted-egress requires an explicit egress_network".to_string(),
                        )
                    })?;
                if FORBIDDEN_EGRESS_NETWORKS.contains(&net.to_ascii_lowercase().as_str()) {
                    return Err(CodeAgentError::SandboxRefused(format!(
                        "forbidden egress network `{net}`"
                    )));
                }
                args.push(format!("--network={net}"));
                if let Some(proxy_raw) = self
                    .config
                    .egress_proxy_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let parsed = Url::parse(proxy_raw).map_err(|e| {
                        CodeAgentError::SandboxRefused(format!(
                            "invalid sandbox egress proxy URL `{proxy_raw}`: {e}"
                        ))
                    })?;
                    if !matches!(parsed.scheme(), "http" | "https") {
                        return Err(CodeAgentError::SandboxRefused(format!(
                            "sandbox egress proxy URL must use http or https: `{proxy_raw}`"
                        )));
                    }
                    proxy_env.push(("HTTP_PROXY", proxy_raw.to_string()));
                    proxy_env.push(("HTTPS_PROXY", proxy_raw.to_string()));
                    proxy_env.push(("NO_PROXY", "localhost,127.0.0.1,::1".to_string()));
                }
            }
        }

        // OCI runtime for gVisor (`runsc`) or Kata (`kata-runtime`)
        let runtime = self.config.oci_runtime.clone().or_else(|| {
            self.config
                .mode
                .default_oci_runtime()
                .map(ToOwned::to_owned)
        });
        if let Some(rt) = runtime {
            args.push(format!("--runtime={rt}"));
        }

        // Ephemeral workspace bind-mount ONLY
        args.push("-v".to_string());
        args.push(format!("{host_ws}:{}:rw", self.config.workspace_mount_path));
        args.push("-w".to_string());
        args.push(self.config.workspace_mount_path.clone());

        // Strict allowlisted non-secret env vars
        for (k, v) in self.filter_container_env(caller_env) {
            args.push("-e".to_string());
            args.push(format!("{k}={v}"));
        }
        for (k, v) in proxy_env {
            args.push("-e".to_string());
            args.push(format!("{k}={v}"));
        }

        args.push(self.config.image.clone());
        args.push("sh".to_string());
        args.push("-c".to_string());
        args.push(command.to_string());

        Ok((engine, args))
    }

    /// Returns Node's `RunnerSandboxCapabilityReport` JSON object for heartbeat
    /// `hostInfo[RUNNER_SANDBOX_HOST_INFO_KEY]`.
    pub fn capability_report(&self, verified: bool) -> Value {
        let is_isolated = self.config.mode.is_isolated();
        let oci_runtime = self.config.oci_runtime.clone().or_else(|| {
            self.config
                .mode
                .default_oci_runtime()
                .map(ToOwned::to_owned)
        });
        let allowlisted_egress_configured = self.config.network_policy
            == SandboxNetworkPolicy::AllowlistedEgress
            && self
                .config
                .egress_network
                .as_deref()
                .is_some_and(|n| !n.trim().is_empty());
        json!({
            "mode": self.config.mode,
            "isIsolated": is_isolated,
            "verified": verified,
            "canRunCodeFixCommandsOnGlobalRunner": is_isolated && verified,
            "posture": {
                "mode": self.config.mode,
                "isIsolated": is_isolated,
                "readOnlyRootfs": is_isolated,
                "ephemeralWorkspaceOnly": is_isolated,
                "nonRootUser": is_isolated,
                "droppedCapabilities": is_isolated,
                "noNewPrivileges": is_isolated,
                "pidsLimited": is_isolated,
                "cpuLimited": is_isolated,
                "memoryLimited": is_isolated,
                "tmpfsLimited": is_isolated,
                "networkIsolatedByDefault": is_isolated && self.config.network_policy == SandboxNetworkPolicy::None,
                "allowlistedEgressConfigured": is_isolated && allowlisted_egress_configured,
                "ociRuntime": oci_runtime,
                "image": is_isolated.then(|| self.config.image.clone()),
                "user": is_isolated.then(|| self.config.user.clone()),
            }
        })
    }

    /// Verifies sandbox posture & runtime availability at Runner startup (fail-closed).
    pub fn verify(&self) -> BoxedFuture<'_, Result<String, CodeAgentError>> {
        Box::pin(self.verify_posture())
    }

    pub(super) async fn verify_posture(&self) -> Result<String, CodeAgentError> {
        // Host mode runs no engine.
        let Some(engine) = self.engine() else {
            if self.config.require_isolated_sandbox {
                return Err(CodeAgentError::SandboxRefused(
                    UNSANDBOXED_GLOBAL_RUNNER_REFUSAL.to_string(),
                ));
            }
            return Ok("host (self-hosted project runner)".to_string());
        };

        Self::validate_non_root_user(&self.config.user)?;

        let out = engine_command(&engine)
            .arg("--version")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| {
                CodeAgentError::SandboxRefused(format!(
                    "sandbox runtime `{engine}` is unavailable: {e}"
                ))
            })?;

        if !out.status.success() {
            return Err(CodeAgentError::SandboxRefused(format!(
                "sandbox runtime `{engine} --version` failed with status {}",
                out.status
            )));
        }

        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// The container engine to run: the one configured, or the mode's own; none in host
    /// mode, which runs no engine.
    pub(super) fn engine(&self) -> Option<String> {
        self.config.mode.default_engine_binary().map(|default| {
            self.config
                .engine_binary
                .clone()
                .unwrap_or_else(|| default.to_string())
        })
    }

    /// Executes a shell command in the configured sandbox (host for self-hosted project runners,
    /// container for isolated modes) with timeout kill and secret redaction.
    pub fn execute<'a>(
        &'a self,
        workspace_dir: &'a Path,
        command: &'a str,
        caller_env: &'a BTreeMap<String, String>,
        timeout: Duration,
        redactor: &'a SecretRedactor,
    ) -> BoxedFuture<'a, Result<SandboxExecutionResult, CodeAgentError>> {
        Box::pin(self.execute_command(workspace_dir, command, caller_env, timeout, redactor))
    }

    pub(super) async fn execute_command(
        &self,
        workspace_dir: &Path,
        command: &str,
        caller_env: &BTreeMap<String, String>,
        timeout: Duration,
        redactor: &SecretRedactor,
    ) -> Result<SandboxExecutionResult, CodeAgentError> {
        if self.config.mode == SandboxRuntimeMode::Host {
            if self.config.require_isolated_sandbox {
                return Err(CodeAgentError::SandboxRefused(
                    UNSANDBOXED_GLOBAL_RUNNER_REFUSAL.to_string(),
                ));
            }
            let env = code_fix_command_environment(caller_env);
            let mut cmd = Command::new("bash");
            cmd.arg("-c")
                .arg(command)
                .current_dir(workspace_dir)
                .env_clear()
                .envs(env);
            return run_command_with_timeout(cmd, timeout, redactor, None).await;
        }

        let container_name = format!("ou-sandbox-{}", Uuid::new_v4().simple());
        let (engine, args) =
            self.build_container_argv(workspace_dir, command, caller_env, &container_name)?;

        let mut cmd = engine_command(&engine);
        cmd.args(&args);
        let mut removal = engine_command(&engine);
        removal.args(["rm", "-f", &container_name]);
        run_command_with_timeout(cmd, timeout, redactor, Some(removal)).await
    }
}

/// A container engine command, run as Node runs one: without the Runner's own settings
/// in its environment (`withoutRunnerOwnEnvironment(process.env)`), which the engine,
/// its plugins and credential helpers have no use for.
pub(super) fn engine_command(engine: &str) -> Command {
    let mut cmd = Command::new(engine);
    for (name, _) in std::env::vars_os() {
        if is_runner_own_env_name(&name.to_string_lossy()) {
            cmd.env_remove(name);
        }
    }
    cmd
}

pub(super) fn format_cpus(cpus: f64) -> String {
    if (cpus.fract()).abs() < f64::EPSILON {
        format!("{}", cpus as u32)
    } else {
        format!("{cpus}")
    }
}

/// How long the output of a command that has exited may still arrive (Node's
/// `AGENT_COMMAND_OUTPUT_DRAIN_GRACE_MS`). The end of a test run can still be in the pipe
/// when the command exits; a program the command left running holds the pipe open, so
/// past this the command is done with what has arrived.
pub(crate) const COMMAND_OUTPUT_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// How long removing the container of a command out of time may take (Node's
/// `CONTAINER_REMOVE_TIMEOUT_MS`).
pub(super) const CONTAINER_REMOVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum combined stdout+stderr bytes retained in memory for a code-agent sandbox command
/// (256 KiB head + 768 KiB tail = 1 MiB) so runaway commands cannot OOM the Runner.
pub const MAX_SANDBOX_COMMAND_OUTPUT_BYTES: usize = 1024 * 1024;
const SANDBOX_OUTPUT_KEEP_HEAD_BYTES: usize = 256 * 1024;
const SANDBOX_OUTPUT_KEEP_TAIL_BYTES: usize =
    MAX_SANDBOX_COMMAND_OUTPUT_BYTES - SANDBOX_OUTPUT_KEEP_HEAD_BYTES;
/// Bounded in-flight chunk channel capacity between pipe reader tasks and the collector
/// (64 x 8 KiB = at most 512 KiB buffered in flight).
const SANDBOX_OUTPUT_CHANNEL_CAPACITY: usize = 64;

/// Head+tail bounded byte accumulator for sandbox command output (matching Node's
/// `executeSpawnedCommand` bounded head/tail capture without unbounded memory growth).
struct BoundedSandboxOutput {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    head_max: usize,
    tail_max: usize,
    dropped_bytes: usize,
}

impl BoundedSandboxOutput {
    fn new(head_max: usize, tail_max: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            head_max,
            tail_max,
            dropped_bytes: 0,
        }
    }

    fn push(&mut self, mut chunk: &[u8]) {
        if self.head.len() < self.head_max {
            let room = self.head_max - self.head.len();
            let take = chunk.len().min(room);
            self.head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        if chunk.is_empty() {
            return;
        }
        if self.tail_max == 0 {
            self.dropped_bytes = self.dropped_bytes.saturating_add(chunk.len());
            return;
        }
        if chunk.len() >= self.tail_max {
            let skip = chunk.len() - self.tail_max;
            self.dropped_bytes = self
                .dropped_bytes
                .saturating_add(self.tail.len())
                .saturating_add(skip);
            self.tail.clear();
            self.tail.extend(&chunk[skip..]);
            return;
        }
        let overflow = (self.tail.len() + chunk.len()).saturating_sub(self.tail_max);
        if overflow > 0 {
            self.tail.drain(..overflow);
            self.dropped_bytes = self.dropped_bytes.saturating_add(overflow);
        }
        self.tail.extend(chunk);
    }

    fn finish(mut self) -> String {
        if self.dropped_bytes == 0 {
            if self.tail.is_empty() {
                return String::from_utf8_lossy(&self.head).into_owned();
            }
            let mut combined = Vec::with_capacity(self.head.len() + self.tail.len());
            combined.extend_from_slice(&self.head);
            combined.extend(self.tail);
            return String::from_utf8_lossy(&combined).into_owned();
        }
        let head_text = String::from_utf8_lossy(&self.head);
        let tail_bytes = self.tail.make_contiguous();
        let tail_text = String::from_utf8_lossy(tail_bytes);
        format!(
            "{head_text}\n... [{} bytes of output left out: the command printed more than the {} byte limit] ...\n{tail_text}",
            self.dropped_bytes,
            self.head_max + self.tail_max,
        )
    }
}

/// Runs `cmd` for at most `timeout`, as Node's `executeSpawnedCommand` runs a command:
/// with no input, in a process group of its own, its output (stdout and stderr in the
/// order they arrived, bounded to [`MAX_SANDBOX_COMMAND_OUTPUT_BYTES`]) redacted. A command
/// out of time is killed with everything it started and its container removed (`removal`),
/// and what it printed until then kept.
pub(super) async fn run_command_with_timeout(
    mut cmd: Command,
    timeout: Duration,
    redactor: &SecretRedactor,
    removal: Option<Command>,
) -> Result<SandboxExecutionResult, CodeAgentError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(io_failure("failed to spawn command"))?;
    let (sender, mut arrived) = tokio::sync::mpsc::channel(SANDBOX_OUTPUT_CHANNEL_CAPACITY);
    tokio::spawn(forward_output(child.stdout.take(), sender.clone()));
    tokio::spawn(forward_output(child.stderr.take(), sender));

    let mut output = BoundedSandboxOutput::new(
        SANDBOX_OUTPUT_KEEP_HEAD_BYTES,
        SANDBOX_OUTPUT_KEEP_TAIL_BYTES,
    );
    let mut arrived_open = true;
    let deadline = tokio::time::Instant::now() + timeout;
    let exit = loop {
        tokio::select! {
            chunk = arrived.recv(), if arrived_open => match chunk {
                Some(chunk) => output.push(&chunk),
                None => arrived_open = false,
            },
            status = child.wait() => break Some(status.map_err(io_failure("command wait error"))?),
            () = tokio::time::sleep_until(deadline) => break None,
        }
    };
    if exit.is_none() {
        kill_process_group(&mut child).await;
        if let Some(removal) = removal {
            remove_container(removal).await;
        }
    }

    // What is still on its way.
    if arrived_open {
        let grace = tokio::time::sleep(COMMAND_OUTPUT_DRAIN_GRACE);
        tokio::pin!(grace);
        while let Some(chunk) = tokio::select! {
            chunk = arrived.recv() => chunk,
            () = &mut grace => None,
        } {
            output.push(&chunk);
        }
    }

    Ok(SandboxExecutionResult {
        exit_code: exit.and_then(|status| status.code()),
        output: redactor.redact(&output.finish(), &[]),
        timed_out: exit.is_none(),
    })
}

/// The I/O error for a step running a command that failed: `context`, then what failed.
pub(super) fn io_failure(context: &'static str) -> impl FnOnce(std::io::Error) -> CodeAgentError {
    move |error| CodeAgentError::Io(format!("{context}: {error}"))
}

/// Sends on what `pipe` carries as it arrives over a bounded channel. Once the command is
/// done with and the receiver is dropped, it keeps reading and discarding until EOF so a
/// program the command left running is never cut off mid-write or blocked on a full pipe.
pub(super) async fn forward_output(
    pipe: Option<impl tokio::io::AsyncRead + Unpin>,
    sender: tokio::sync::mpsc::Sender<Vec<u8>>,
) {
    let Some(mut pipe) = pipe else { return };
    let mut chunk = vec![0u8; 8192];
    let mut receiver_open = true;
    while let Ok(read @ 1..) = tokio::io::AsyncReadExt::read(&mut pipe, &mut chunk).await {
        if receiver_open && sender.send(chunk[..read].to_vec()).await.is_err() {
            receiver_open = false;
        }
    }
}

/// Kills a command and everything it started, as Node does: they share its process
/// group, whose id is the command's own, signalled directly via safe `rustix`.
pub(crate) async fn kill_process_group(child: &mut tokio::process::Child) {
    // A command not yet reaped has an id; were it gone, signaling finds no group.
    if let Some(pgid) = child
        .id()
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pgid, Signal::KILL);
    }
    // The command itself, whatever became of its group, and reaped.
    let _ = child.kill().await;
}

/// Removes a container: `--rm` removes one whose command ends, not one whose engine
/// process was killed.
pub(super) async fn remove_container(mut removal: Command) {
    removal
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let _ = tokio::time::timeout(CONTAINER_REMOVE_TIMEOUT, removal.status()).await;
}

#[cfg(test)]
mod tests {
    use super::BoundedSandboxOutput;

    #[test]
    fn bounded_sandbox_output_preserves_exact_fit_and_truncates_middle() {
        let mut exact = BoundedSandboxOutput::new(4, 6);
        exact.push(b"abcdefghij");
        assert_eq!(exact.finish(), "abcdefghij");

        let mut head_only = BoundedSandboxOutput::new(4, 0);
        head_only.push(b"abcdefgh");
        let text = head_only.finish();
        assert!(text.starts_with("abcd\n... [4 bytes of output left out:"));

        let mut multi = BoundedSandboxOutput::new(4, 6);
        for chunk in [b"ab".as_slice(), b"cd", b"ef", b"gh", b"ij", b"kl"] {
            multi.push(chunk);
        }
        let text = multi.finish();
        assert!(text.starts_with("abcd\n... [2 bytes of output left out:"));
        assert!(text.ends_with("ghijkl"));

        let mut oversized = BoundedSandboxOutput::new(3, 4);
        oversized.push(b"0123456789abcdef");
        let text = oversized.finish();
        assert!(text.starts_with("012\n... [9 bytes of output left out:"));
        assert!(text.ends_with("cdef"));
    }
}
