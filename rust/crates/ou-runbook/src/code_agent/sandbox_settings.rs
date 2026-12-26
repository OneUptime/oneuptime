//! What the settings of the sandbox for the commands of code fixes (`ONEUPTIME_RUNNER_SANDBOX_*`)
//! may hold. Every problem is a sentence that names the setting: an operator reads it in the
//! Runner's log and has to know which one to change. Node: the `validate*` functions of
//! `packages/Runner/Sandbox/RunnerSandboxDriver.ts`.

use super::{
    RunnerSandboxConfig, SandboxNetworkPolicy, DEFAULT_SANDBOX_IMAGE, DEFAULT_SANDBOX_USER,
};
use url::Url;

/// Networks that are the host's, the engine's or another container's, and the word for none:
/// never one the operator made.
const SHARED_NETWORKS: &[&str] = &["host", "none", "default", "bridge", "slirp4netns", "pasta"];
const SHARED_NETWORK_STARTS: &[&str] = &["container:", "ns:"];
/// Ends of names that mean something only inside a network.
const INTERNAL_HOST_ENDS: &[&str] = &["localhost", "local", "internal"];
/// What a proxy is never asked for: the container itself, and a cloud's own data of a machine.
const NOT_THROUGH_THE_PROXY: &str = "localhost,127.0.0.1,::1,169.254.169.254";

impl RunnerSandboxConfig {
    /// What the settings hold that cannot be used, a sentence for each.
    pub fn problems(&self) -> Vec<String> {
        [
            user_problem(self.user.trim()),
            image_problem(self.image.trim()),
            self.runtime().and_then(runtime_problem),
            given(self.egress_network.as_deref()).and_then(network_problem),
            given(self.egress_proxy_url.as_deref()).and_then(proxy_problem),
            given(self.seccomp_profile.as_deref()).and_then(seccomp_problem),
        ]
        .into_iter()
        .flatten()
        .chain(
            self.allowed_egress_hosts
                .iter()
                .filter_map(|host| host_problem(host)),
        )
        .collect()
    }

    /// The container runtime the engine is told to use: the one set, or the mode's own.
    pub(super) fn runtime(&self) -> Option<&str> {
        given(self.oci_runtime.as_deref()).or(self.mode.default_oci_runtime())
    }

    /// The network that a repository's setup command gets, to install what the repository
    /// depends on: one the operator made for it, named together with the public hosts it
    /// reaches. No other command gets a network.
    pub(super) fn setup_network(&self) -> Option<&str> {
        given(self.egress_network.as_deref()).filter(|_| {
            self.network_policy == SandboxNetworkPolicy::AllowlistedEgress
                && !self.allowed_egress_hosts.is_empty()
        })
    }

    /// What tells a setup command how its network is meant: the hosts it reaches, and the
    /// operator's proxy in both spellings that programs read.
    pub(super) fn setup_network_env(&self) -> Vec<(String, String)> {
        let mut env = vec![(
            "ONEUPTIME_SANDBOX_ALLOWED_EGRESS_HOSTS",
            self.allowed_egress_hosts.join(","),
        )];
        if let Some(proxy) = given(self.egress_proxy_url.as_deref()) {
            env.extend(
                ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"]
                    .map(|name| (name, proxy.to_string())),
            );
            env.extend(["NO_PROXY", "no_proxy"].map(|name| (name, NOT_THROUGH_THE_PROXY.into())));
        }
        env.into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect()
    }

    /// What an operator has still to do who asked for a network that no setup command gets.
    pub fn unused_network(&self) -> Option<&'static str> {
        let asked = given(self.egress_network.as_deref()).is_some()
            || self.network_policy == SandboxNetworkPolicy::AllowlistedEgress;
        (self.mode.is_isolated() && asked && self.setup_network().is_none()).then_some(
            "The setup commands of repositories run without a network. For them to get yours, \
             give its name in ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK and the public hosts it \
             reaches in ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS, and leave \
             ONEUPTIME_RUNNER_SANDBOX_NETWORK_POLICY unset or set it to allowlisted-egress.",
        )
    }
}

/// A setting that holds something.
fn given(setting: Option<&str>) -> Option<&str> {
    setting.map(str::trim).filter(|value| !value.is_empty())
}

/// Whether `text` starts with a letter or a digit, goes on with those and what `also` holds,
/// and has at most `longest` characters.
fn is_name(text: &str, longest: usize, also: &[u8]) -> bool {
    text.len() <= longest
        && text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || also.contains(&byte))
}

fn user_problem(user: &str) -> Option<String> {
    let parts: Vec<&str> = user.split(':').collect();
    if parts.iter().any(|part| {
        part.eq_ignore_ascii_case("root")
            || (!part.is_empty() && part.bytes().all(|digit| digit == b'0'))
    }) {
        return Some(format!(
            "ONEUPTIME_RUNNER_SANDBOX_USER is {user:?}, and the commands of code fixes never run \
             as root. Give a user and a group other than 0, such as {DEFAULT_SANDBOX_USER}."
        ));
    }
    let is_user = parts.len() <= 2
        && !user.starts_with('-')
        && parts.iter().all(|part| {
            (1..=64).contains(&part.len())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        });
    (!is_user).then(|| {
        format!(
            "ONEUPTIME_RUNNER_SANDBOX_USER is {user:?}, which is no user. Give a user, or a user \
             and a group with a colon between them, such as {DEFAULT_SANDBOX_USER}."
        )
    })
}

fn image_problem(image: &str) -> Option<String> {
    (!is_name(image, 256, b"._/:@-")).then(|| {
        format!(
            "ONEUPTIME_RUNNER_SANDBOX_IMAGE is {image:?}, which is no container image. Give one \
             such as {DEFAULT_SANDBOX_IMAGE}."
        )
    })
}

fn runtime_problem(runtime: &str) -> Option<String> {
    (!is_name(runtime, 64, b"._-")).then(|| {
        format!(
            "ONEUPTIME_RUNNER_SANDBOX_RUNTIME is {runtime:?}, which is no container runtime. Give \
             the name the container engine knows it by, such as runsc."
        )
    })
}

fn network_problem(network: &str) -> Option<String> {
    let name = network.to_ascii_lowercase();
    if SHARED_NETWORKS.contains(&name.as_str())
        || SHARED_NETWORK_STARTS
            .iter()
            .any(|start| name.starts_with(start))
    {
        return Some(format!(
            "ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK is {network:?}. The commands of code fixes \
             never get the network of the host, of the container engine or of another container: \
             make a network for them, and give its name."
        ));
    }
    (!is_name(network, 128, b"._-")).then(|| {
        format!(
            "ONEUPTIME_RUNNER_SANDBOX_EGRESS_NETWORK is {network:?}, which is no name of a \
             container network."
        )
    })
}

/// A name, or `*.` and a name, of at least two parts, the last of which starts with a letter:
/// one that starts with a digit makes an address.
fn host_problem(host: &str) -> Option<String> {
    let name = host.trim().to_ascii_lowercase();
    let parts: Vec<&str> = name
        .strip_prefix("*.")
        .unwrap_or(&name)
        .split('.')
        .collect();
    let is_public = parts.len() >= 2
        && parts
            .iter()
            .all(|part| is_name(part, 63, b"-") && !part.ends_with('-'))
        && parts.last().is_some_and(|last| {
            last.starts_with(|first: char| first.is_ascii_alphabetic())
                && !INTERNAL_HOST_ENDS.contains(last)
        });
    (!is_public).then(|| {
        format!(
            "ONEUPTIME_RUNNER_SANDBOX_ALLOWED_EGRESS_HOSTS holds {host:?}. It takes the names of \
             public hosts, such as registry.npmjs.org or *.example.com, and no addresses, ports \
             or paths."
        )
    })
}

fn proxy_problem(proxy: &str) -> Option<String> {
    let is_proxy = !proxy.contains(char::is_whitespace)
        && Url::parse(proxy).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some_and(|host| !host.is_empty())
        });
    // Not the address itself, which can hold a password.
    (!is_proxy).then(|| {
        "ONEUPTIME_RUNNER_SANDBOX_EGRESS_PROXY_URL is no address of a proxy. Give one that starts \
         with http:// or https://."
            .to_string()
    })
}

fn seccomp_problem(profile: &str) -> Option<String> {
    profile
        .contains(|c: char| c.is_whitespace() || c == ',')
        .then(|| {
            format!(
                "ONEUPTIME_RUNNER_SANDBOX_SECCOMP_PROFILE is {profile:?}. The path of a profile \
                 holds no spaces and no commas."
            )
        })
}
