//! What the VMware AI agent reads from its environment to reach vCenter, and the closed
//! environment it gives govc (Node's `GovcExecutor` settings): the endpoint as the URL govc
//! wants, never plain http:// (the agent never sends its vCenter password unencrypted), a user
//! name or password written into the endpoint dropped (the agent logs in with the variables
//! only), and the AI login pair only as a whole. How it runs a command is here too; what a person
//! can do about one that failed is in `failures`, and what the agent sees of its vCenter in
//! `posture`.

use crate::host_ai::vcenter_endpoint_protected_targets;
use crate::resource_ai::{
    exec_result_from_capture, never_ran, refusal_prefix, GuardedCommand, ResourceAiConfig,
    ResourceCommandExecutionResult, PROTECTED_TARGETS_ENV,
};
use crate::spawn_sandbox::{self, SandboxCapture, SandboxRequest};
use ou_config::EnvSource;
use ou_resource_policy::govc::govc_inventory_name;
use ou_resource_policy::ResourceCommandTier;
use std::path::Path;
use std::time::Duration;

mod failures;
mod posture;

pub(crate) use posture::probe_posture;

/// The collector's settings, shared through the same .env.
pub const VCENTER_ENDPOINT_ENV: &str = "VCENTER_ENDPOINT";
pub const VCENTER_USERNAME_ENV: &str = "VCENTER_USERNAME";
pub const VCENTER_PASSWORD_ENV: &str = "VCENTER_PASSWORD";
pub const VCENTER_INSECURE_SKIP_VERIFY_ENV: &str = "VCENTER_INSECURE_SKIP_VERIFY";

/// The agent's own: a vCenter user for fixes, a CA bundle, a datacenter.
pub const AI_VCENTER_USERNAME_ENV: &str = "ONEUPTIME_AI_VCENTER_USERNAME";
pub const AI_VCENTER_PASSWORD_ENV: &str = "ONEUPTIME_AI_VCENTER_PASSWORD";
pub const VCENTER_CA_FILE_ENV: &str = "VCENTER_CA_FILE";
pub const GOVC_DATACENTER_ENV: &str = "GOVC_DATACENTER";

/// Names earlier Rust agents read the endpoint and switches by, still honoured.
const LEGACY_ENDPOINT_ENVS: &[&str] = &["ONEUPTIME_AI_VCENTER_URL", "VCENTER_URL", "GOVC_URL"];
const LEGACY_INSECURE_ENVS: &[&str] = &["VCENTER_INSECURE", "GOVC_INSECURE"];
const LEGACY_DATACENTER_ENVS: &[&str] = &["VCENTER_DATACENTER"];

/// Inside each command's private directory: govc's own state directory.
pub const GOVMOMI_HOME_DIR_NAME: &str = "govmomi";

const WHERE_TO_SET: &str = "in the .env file the AI agent shares with the collector";

/// The endpoint as govc takes it, or why it cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VCenterEndpoint {
    /// `https://HOST[:PORT]/sdk`, or `None` when unusable.
    pub url: Option<String>,
    /// The host, lower case, without brackets.
    pub host: Option<String>,
    /// A user name or password was written into the endpoint (and dropped).
    pub had_credentials: bool,
    pub problem: Option<String>,
}

/// The configured value for a message, unless it holds a credential.
fn show_endpoint(raw: &str) -> String {
    if raw.contains('@') {
        "(its value is not shown: it contains a user name or password)".to_string()
    } else {
        format!("\"{raw}\"")
    }
}

fn has_scheme(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let Some(first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let Some(colon) = raw.find("://") else {
        return false;
    };
    raw.get(1..colon).is_some_and(|rest| {
        rest.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
    })
}

/// `VCENTER_ENDPOINT` (scheme + host, as the collector takes it) as the URL govc wants
/// (`normalizeVCenterEndpoint`): a bare host gets https://, a path of its own is kept (a trailing
/// slash dropped), a user name or password in it is dropped, plain http:// is refused.
pub fn normalize_vcenter_endpoint(value: Option<&str>) -> VCenterEndpoint {
    let raw = value.map(str::trim).unwrap_or_default();
    let unusable = |problem: String| VCenterEndpoint {
        url: None,
        host: None,
        had_credentials: false,
        problem: Some(problem),
    };
    if raw.is_empty() {
        return unusable(format!(
            "{VCENTER_ENDPOINT_ENV} is not set. Set it {WHERE_TO_SET} to your vCenter's address, e.g. https://vcsa.example.com."
        ));
    }
    let with_scheme = if has_scheme(raw) {
        raw.to_string()
    } else {
        format!("https://{raw}")
    };
    let Ok(parsed) = url::Url::parse(&with_scheme) else {
        return unusable(format!(
            "{VCENTER_ENDPOINT_ENV} {} is not an address. Set it {WHERE_TO_SET} to scheme + host of your vCenter, e.g. https://vcsa.example.com.",
            show_endpoint(raw)
        ));
    };
    if parsed.scheme() == "http" {
        return unusable(format!(
            "{VCENTER_ENDPOINT_ENV} {} is a plain http:// address. vCenter serves its API over HTTPS only, and the agent never sends its vCenter password unencrypted: use https://.",
            show_endpoint(raw)
        ));
    }
    if parsed.scheme() != "https" {
        return unusable(format!(
            "{VCENTER_ENDPOINT_ENV} {} is not an https:// address. Set it {WHERE_TO_SET} to scheme + host of your vCenter, e.g. https://vcsa.example.com.",
            show_endpoint(raw)
        ));
    }
    let host_str = parsed.host_str().unwrap_or_default();
    let host = host_str
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return unusable(format!(
            "{VCENTER_ENDPOINT_ENV} {} names no host. Set it {WHERE_TO_SET} to scheme + host of your vCenter, e.g. https://vcsa.example.com.",
            show_endpoint(raw)
        ));
    }
    let had_credentials = !parsed.username().is_empty() || parsed.password().is_some();
    let path = parsed.path().trim_end_matches('/');
    let path = if path.is_empty() { "/sdk" } else { path };
    let authority = match parsed.port() {
        Some(port) => format!("{}:{port}", host_str.to_ascii_lowercase()),
        None => host_str.to_ascii_lowercase(),
    };
    VCenterEndpoint {
        url: Some(format!("https://{authority}{path}")),
        host: Some(host),
        had_credentials,
        problem: None,
    }
}

/// Everything govc needs from the agent's environment (`GovcSettings`).
#[derive(Clone, PartialEq, Eq)]
pub struct GovcSettings {
    pub url: Option<String>,
    pub host: Option<String>,
    pub endpoint_had_credentials: bool,
    pub username: String,
    pub password: String,
    pub username_variable: &'static str,
    pub password_variable: &'static str,
    pub insecure_skip_verify: bool,
    pub ca_file: Option<String>,
    pub datacenter: Option<String>,
    /// What stops govc from running at all; empty when nothing does.
    pub problems: Vec<String>,
}

impl std::fmt::Debug for GovcSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GovcSettings")
            .field("url", &self.url)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("problems", &self.problems)
            .finish_non_exhaustive()
    }
}

fn read_trimmed(env: &EnvSource, name: &str) -> String {
    env.get(name).map(str::trim).unwrap_or_default().to_string()
}

/// A password is used exactly as set: surrounding spaces may be part of it.
fn read_raw(env: &EnvSource, name: &str) -> String {
    env.get(name).unwrap_or_default().to_string()
}

fn first_set(env: &EnvSource, names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| env.get(name).filter(|value| !value.trim().is_empty()))
        .map(ToString::to_string)
}

/// Only "true" (any case, whitespace ignored) turns a switch on (`parseSwitch`).
pub fn parse_switch(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
}

/// What govc needs, read from the agent's environment (`resolveGovcSettings`). Never fails:
/// what is missing or unusable is in `problems`, each naming the variable to set.
///
/// Credentials: the AI pair when either half is set (a vCenter user whose role may carry out
/// fixes), else the collector's read-only pair. Half an AI pair is a problem, not a silent
/// fallback: the operator meant the agent to use another user.
pub fn resolve_govc_settings(env: &EnvSource) -> GovcSettings {
    let mut problems = Vec::new();
    let mut names = vec![VCENTER_ENDPOINT_ENV];
    names.extend_from_slice(LEGACY_ENDPOINT_ENVS);
    let endpoint = normalize_vcenter_endpoint(first_set(env, &names).as_deref());
    if let Some(problem) = &endpoint.problem {
        problems.push(problem.clone());
    }

    let ai_username = read_trimmed(env, AI_VCENTER_USERNAME_ENV);
    let ai_password = read_raw(env, AI_VCENTER_PASSWORD_ENV);
    let (username, password, username_variable, password_variable) = if !ai_username.is_empty()
        || !ai_password.is_empty()
    {
        if ai_username.is_empty() {
            problems.push(format!(
                    "{AI_VCENTER_PASSWORD_ENV} is set but {AI_VCENTER_USERNAME_ENV} is not. Set both {WHERE_TO_SET} (the vCenter user OneUptime AI works as), or neither, and the agent uses {VCENTER_USERNAME_ENV} / {VCENTER_PASSWORD_ENV}."
                ));
        } else if ai_password.is_empty() {
            problems.push(format!(
                    "{AI_VCENTER_USERNAME_ENV} is set but {AI_VCENTER_PASSWORD_ENV} is not. Set that user's password {WHERE_TO_SET}, or remove {AI_VCENTER_USERNAME_ENV} to use {VCENTER_USERNAME_ENV} / {VCENTER_PASSWORD_ENV}."
                ));
        }
        (
            ai_username,
            ai_password,
            AI_VCENTER_USERNAME_ENV,
            AI_VCENTER_PASSWORD_ENV,
        )
    } else {
        let username = read_trimmed(env, VCENTER_USERNAME_ENV);
        let password = read_raw(env, VCENTER_PASSWORD_ENV);
        if username.is_empty() {
            problems.push(format!(
                    "{VCENTER_USERNAME_ENV} is not set. Set it {WHERE_TO_SET} to the vSphere user the agent logs in as (e.g. oneuptime@vsphere.local), or set {AI_VCENTER_USERNAME_ENV} / {AI_VCENTER_PASSWORD_ENV}."
                ));
        }
        if password.is_empty() {
            problems.push(format!(
                    "{VCENTER_PASSWORD_ENV} is not set. Set it {WHERE_TO_SET} to the password of {VCENTER_USERNAME_ENV}."
                ));
        }
        (
            username,
            password,
            VCENTER_USERNAME_ENV,
            VCENTER_PASSWORD_ENV,
        )
    };

    let mut insecure_names = vec![VCENTER_INSECURE_SKIP_VERIFY_ENV];
    insecure_names.extend_from_slice(LEGACY_INSECURE_ENVS);
    let mut datacenter_names = vec![GOVC_DATACENTER_ENV];
    datacenter_names.extend_from_slice(LEGACY_DATACENTER_ENVS);
    GovcSettings {
        url: endpoint.url,
        host: endpoint.host,
        endpoint_had_credentials: endpoint.had_credentials,
        username,
        password,
        username_variable,
        password_variable,
        insecure_skip_verify: parse_switch(first_set(env, &insecure_names).as_deref()),
        ca_file: Some(read_trimmed(env, VCENTER_CA_FILE_ENV)).filter(|ca| !ca.is_empty()),
        datacenter: first_set(env, &datacenter_names).map(|dc| dc.trim().to_string()),
        problems,
    }
}

/// Why the configured CA file cannot be used, or `None` (`getCaFileProblem`). Checked before
/// every command (a mount can come and go), so the operator reads "not mounted" rather than a TLS
/// error.
pub fn ca_file_problem(ca_file: Option<&str>) -> Option<String> {
    let ca_file = ca_file?;
    let Ok(metadata) = std::fs::metadata(ca_file) else {
        return Some(format!(
            "{VCENTER_CA_FILE_ENV}=\"{ca_file}\" does not exist in the agent's container. Mount the CA bundle that signed vCenter's certificate there (read-only), or unset {VCENTER_CA_FILE_ENV}."
        ));
    };
    if !metadata.is_file() {
        return Some(format!(
            "{VCENTER_CA_FILE_ENV}=\"{ca_file}\" is not a file. Point it at the PEM file with the CA that signed vCenter's certificate."
        ));
    }
    if std::fs::File::open(ca_file).is_err() {
        return Some(format!(
            "{VCENTER_CA_FILE_ENV}=\"{ca_file}\" is not readable by the agent (it runs as UID 1000 unless its compose file says otherwise). Make the file world-readable: it holds only public certificates."
        ));
    }
    None
}

impl GovcSettings {
    /// Why govc cannot run at all right now, or `None` (`getConfigurationProblem`).
    pub fn configuration_problem(&self) -> Option<String> {
        if !self.problems.is_empty() {
            return Some(self.problems.join(" "));
        }
        ca_file_problem(self.ca_file.as_deref())
    }

    /// govc's COMPLETE environment for one command (`buildGovcEnvironment`): nothing of the
    /// agent's own environment is merged in.
    pub fn environment(&self, home: &Path, govmomi_home: Option<&Path>) -> Vec<(String, String)> {
        let mut env = vec![
            (
                "PATH".to_string(),
                crate::spawn_sandbox::DEFAULT_SPAWN_PATH.to_string(),
            ),
            ("HOME".to_string(), home.display().to_string()),
            ("GOVC_URL".to_string(), self.url.clone().unwrap_or_default()),
            ("GOVC_USERNAME".to_string(), self.username.clone()),
            ("GOVC_PASSWORD".to_string(), self.password.clone()),
            (
                "GOVC_INSECURE".to_string(),
                if self.insecure_skip_verify {
                    "true"
                } else {
                    "false"
                }
                .to_string(),
            ),
            ("GOVC_PERSIST_SESSION".to_string(), "false".to_string()),
        ];
        if let Some(govmomi_home) = govmomi_home {
            env.push((
                "GOVMOMI_HOME".to_string(),
                govmomi_home.display().to_string(),
            ));
        }
        if let Some(ca_file) = &self.ca_file {
            env.push(("GOVC_TLS_CA_CERTS".to_string(), ca_file.clone()));
        }
        if let Some(datacenter) = &self.datacenter {
            env.push(("GOVC_DATACENTER".to_string(), datacenter.clone()));
        }
        env
    }
}

/// Runs govc with `args` in the closed environment of these settings.
async fn run(
    settings: &GovcSettings,
    binary: &str,
    args: &[String],
    timeout: Duration,
) -> SandboxCapture {
    let request = SandboxRequest {
        binary: binary.to_string(),
        args: args.to_vec(),
        private_dirs: vec![GOVMOMI_HOME_DIR_NAME.to_string()],
        timeout,
        max_output_bytes: spawn_sandbox::MAX_OUTPUT_BYTES,
    };
    let captured = spawn_sandbox::capture(&request, |paths| {
        settings.environment(paths.job.home(), paths.private_dir(GOVMOMI_HOME_DIR_NAME))
    });
    captured.await
}

/// Runs one command the policy allowed on vCenter, its arguments exactly as judged. When it fails
/// and a person can do something about that, the error says what.
pub(crate) async fn execute(
    env: &EnvSource,
    guarded: &GuardedCommand,
    binary: &str,
    timeout: Duration,
) -> ResourceCommandExecutionResult {
    let settings = resolve_govc_settings(env);
    if let Some(problem) = settings.configuration_problem() {
        let refused = refusal_prefix(Some(guarded.resource_type));
        return never_ran(format!(
            "{refused}: it cannot reach vCenter as configured. {problem}"
        ));
    }
    let captured = run(&settings, binary, &guarded.args, timeout).await;
    let is_change = guarded.tier != ResourceCommandTier::Read;
    let is_out_of_time = captured.timed_out;
    let failure = failures::GovcFailure::of(&captured.stderr);
    let kind = guarded.resource_type;
    let mut result = exec_result_from_capture(kind, "govc", binary, timeout, captured);
    if is_out_of_time {
        let has_printed = result.has_printed();
        let why = failures::describe_time_limit(&settings, timeout, is_change, has_printed);
        result.error = Some(why);
        return result;
    }
    result.with_advice(failure.map(|failure| failure.advice(&settings, is_change)))
}

/// What the VMware agent says in its log as it starts, of settings that do something else than
/// they seem to: a login in the address, an address by which it cannot tell the appliance, and a
/// protected entry that fits every object of the vCenter.
pub(crate) fn start_warnings(config: &ResourceAiConfig, env: &EnvSource) -> Vec<String> {
    let settings = resolve_govc_settings(env);
    let mut warnings = Vec::new();
    if settings.endpoint_had_credentials {
        warnings.push(format!(
            "{VCENTER_ENDPOINT_ENV} contains a user name or password. The VMware AI agent ignores them and logs in with {} / {}; remove them from {VCENTER_ENDPOINT_ENV}.",
            settings.username_variable, settings.password_variable
        ));
    }
    // The appliance is protected by its name only, and an IP address names no VM.
    let knows_no_appliance =
        config.allow_writes && vcenter_endpoint_protected_targets(env).is_empty();
    if let Some(host) = settings.host.filter(|_| knows_no_appliance) {
        warnings.push(format!("{VCENTER_ENDPOINT_ENV} reaches vCenter by its IP address ({host}), so the VMware AI agent cannot tell which VM is the vCenter appliance and does not protect it on its own. Put the appliance's VM name in {PROTECTED_TARGETS_ENV}, unless it is there already."));
    }
    // `*` alone is meant as it is read; at the end of a path it reads as one folder of it.
    let paths = config.protected_targets.iter();
    for entry in paths.filter(|entry| entry.contains('/')) {
        let name = govc_inventory_name(entry);
        if !name.is_empty() && name.chars().all(|letter| letter == '*') {
            warnings.push(format!("{PROTECTED_TARGETS_ENV} entry \"{entry}\" is read by the object's own name, its last path segment \"{name}\", because vCenter reaches one VM by many paths. So it protects every VM and host, and no fix will run. Name the VMs to protect (or a name glob such as db-*) instead."));
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_endpoint_is_https_without_credentials() {
        let bare = normalize_vcenter_endpoint(Some(" VCSA.example.com "));
        assert_eq!(bare.url.as_deref(), Some("https://vcsa.example.com/sdk"));
        assert_eq!(bare.host.as_deref(), Some("vcsa.example.com"));
        let with_path = normalize_vcenter_endpoint(Some("https://vcsa:8443/custom/"));
        assert_eq!(with_path.url.as_deref(), Some("https://vcsa:8443/custom"));
        let with_login = normalize_vcenter_endpoint(Some("https://admin:secret@vcsa.example.com"));
        assert_eq!(
            with_login.url.as_deref(),
            Some("https://vcsa.example.com/sdk")
        );
        assert!(with_login.had_credentials);
        let plain = normalize_vcenter_endpoint(Some("http://admin:secret@vcsa.example.com"));
        assert!(plain.url.is_none());
        let problem = plain.problem.unwrap_or_default();
        assert!(problem.contains("plain http://"), "{problem}");
        assert!(!problem.contains("secret"), "{problem}");
        assert!(normalize_vcenter_endpoint(Some("ftp://vcsa"))
            .problem
            .is_some());
        assert!(normalize_vcenter_endpoint(None)
            .problem
            .is_some_and(|problem| problem.starts_with("VCENTER_ENDPOINT is not set.")));
        let ipv6 = normalize_vcenter_endpoint(Some("https://[FD00::1]:443"));
        assert_eq!(ipv6.host.as_deref(), Some("fd00::1"));
    }

    #[test]
    fn half_an_ai_login_is_a_problem_not_a_fallback() {
        let env = EnvSource::from_pairs([
            ("VCENTER_ENDPOINT", "vcsa.example.com"),
            ("VCENTER_USERNAME", "reader@vsphere.local"),
            ("VCENTER_PASSWORD", "read-pass"),
            ("ONEUPTIME_AI_VCENTER_USERNAME", "fixer@vsphere.local"),
        ]);
        let settings = resolve_govc_settings(&env);
        assert_eq!(settings.username, "fixer@vsphere.local");
        assert!(
            settings.configuration_problem().is_some_and(
                |problem| problem.starts_with("ONEUPTIME_AI_VCENTER_USERNAME is set but")
            )
        );

        let env = EnvSource::from_pairs([
            ("ONEUPTIME_AI_VCENTER_URL", "https://vcsa.example.com"),
            ("VCENTER_USERNAME", "reader@vsphere.local"),
            ("VCENTER_PASSWORD", " spaced "),
            ("VCENTER_INSECURE", "1"),
        ]);
        let settings = resolve_govc_settings(&env);
        assert_eq!(settings.configuration_problem(), None);
        assert_eq!(settings.password, " spaced ");
        // Only "true" turns verification off.
        assert!(!settings.insecure_skip_verify);
        assert!(!format!("{settings:?}").contains("spaced"));
    }
}
