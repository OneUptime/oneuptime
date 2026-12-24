//! Where a cluster's API is and how the agent signs in to it, from the settings it shares with
//! the Proxmox collector.

pub(super) use crate::proxmox::api_settings::{PVE_CA_FILE_ENV, PVE_PORT_ENV, PVE_VERIFY_SSL_ENV};

use crate::proxmox::api_settings::{parse_port, port_setting, CertificateCheck};
use crate::proxmox::DEFAULT_PVE_PORT;
use ou_config::EnvSource;
use std::fmt;
use std::net::Ipv6Addr;

pub(super) const PVE_HOST_ENV: &str = "PVE_HOST";
pub(super) const PVE_NODES_ENV: &str = "PVE_NODES";
/// The collector's token, which only reads.
const PVE_API_TOKEN_ID_ENV: &str = "PVE_API_TOKEN_ID";
const PVE_API_TOKEN_SECRET_ENV: &str = "PVE_API_TOKEN_SECRET";
/// A token of the AI agent's own, which a change needs: used in the other's place once set.
pub(super) const AI_PVE_API_TOKEN_ID_ENV: &str = "ONEUPTIME_AI_PVE_API_TOKEN_ID";
pub(super) const AI_PVE_API_TOKEN_SECRET_ENV: &str = "ONEUPTIME_AI_PVE_API_TOKEN_SECRET";

/// Where the API is below a node's address.
pub(super) const PVE_API_BASE_PATH: &str = "/api2/json";

const WHERE_TO_SET: &str = "in the .env file the AI agent shares with the Proxmox collector (or the agent container's environment)";

/// One node's API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PveNode {
    /// A name or an address, an IPv6 one without brackets.
    pub(super) host: String,
    pub(super) port: u16,
}

impl PveNode {
    /// `https://host:port`, as messages name it.
    pub(super) fn endpoint(&self) -> String {
        let Self { host, port } = self;
        if host.contains(':') {
            format!("https://[{host}]:{port}")
        } else {
            format!("https://{host}:{port}")
        }
    }

    fn is_same_as(&self, other: &Self) -> bool {
        self.port == other.port && self.host.eq_ignore_ascii_case(&other.host)
    }
}

/// The API token every call carries.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PveToken {
    /// `user@realm!tokenname`.
    pub(super) id: String,
    /// Sent in the Authorization header, and shown nowhere.
    pub(super) secret: String,
    /// The settings the two come from.
    pub(super) id_env: &'static str,
    pub(super) secret_env: &'static str,
}

impl fmt::Debug for PveToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PveToken")
            .field("id", &self.id)
            .field("id_env", &self.id_env)
            .finish_non_exhaustive()
    }
}

impl PveToken {
    /// It is the AI agent's own, not the collector's.
    pub(super) fn is_agents_own(&self) -> bool {
        self.id_env == AI_PVE_API_TOKEN_ID_ENV
    }

    /// The token of a command: the AI agent's own when one is set, else the collector's.
    fn from_env(env: &EnvSource) -> Result<Self, String> {
        let is_set = |name: &str| env.get_non_empty(name).is_some();
        if is_set(AI_PVE_API_TOKEN_ID_ENV) || is_set(AI_PVE_API_TOKEN_SECRET_ENV) {
            Self::of_settings(env, AI_PVE_API_TOKEN_ID_ENV, AI_PVE_API_TOKEN_SECRET_ENV)
        } else {
            Self::of_settings(env, PVE_API_TOKEN_ID_ENV, PVE_API_TOKEN_SECRET_ENV)
        }
    }

    /// The token the guests' task log is read with: the collector's when it is set. That one may
    /// audit the cluster, and sees what everybody did; one that may only start and stop guests
    /// sees no tasks but its own (`resolveTaskLogConnection`).
    fn for_task_log(env: &EnvSource) -> Result<Self, String> {
        let is_set = |name: &str| env.get_non_empty(name).is_some();
        if is_set(PVE_API_TOKEN_ID_ENV) && is_set(PVE_API_TOKEN_SECRET_ENV) {
            Self::of_settings(env, PVE_API_TOKEN_ID_ENV, PVE_API_TOKEN_SECRET_ENV)
        } else {
            Self::from_env(env)
        }
    }

    fn of_settings(
        env: &EnvSource,
        id_env: &'static str,
        secret_env: &'static str,
    ) -> Result<Self, String> {
        let setting = |name: &str| env.get_non_empty(name).unwrap_or_default();
        let (id, secret) = (setting(id_env), setting(secret_env));
        if id.is_empty() && secret.is_empty() {
            return Err(format!("No Proxmox VE API token is set. Set {PVE_API_TOKEN_ID_ENV} and {PVE_API_TOKEN_SECRET_ENV} (the collector's read-only PVEAuditor token) {WHERE_TO_SET}, or {AI_PVE_API_TOKEN_ID_ENV} and {AI_PVE_API_TOKEN_SECRET_ENV} for a token of the AI agent's own."));
        }
        if id.is_empty() || secret.is_empty() {
            let (present, missing) = if secret.is_empty() {
                (id_env, secret_env)
            } else {
                (secret_env, id_env)
            };
            let or_neither = if id_env == AI_PVE_API_TOKEN_ID_ENV {
                format!(
                    ", or neither, to use {PVE_API_TOKEN_ID_ENV} and {PVE_API_TOKEN_SECRET_ENV}"
                )
            } else {
                String::new()
            };
            return Err(format!("{present} is set but {missing} is not. Set both {WHERE_TO_SET}: the token id (user@realm!tokenname) and its secret{or_neither}."));
        }
        if !is_token_id(&id) {
            return Err(format!("{id_env} is not a Proxmox VE API token id. Write it exactly as the Proxmox UI shows it, user@realm!tokenname (e.g. oneuptime@pve!ai), without \"PVEAPIToken=\" or the secret."));
        }
        if secret.len() > 256 || !secret.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(format!("{secret_env} is not a Proxmox VE API token secret (the UUID Proxmox printed when the token was created, with no spaces)."));
        }
        Ok(Self {
            id,
            secret,
            id_env,
            secret_env,
        })
    }
}

/// Whether `id` is `user@realm!tokenname`, of characters a header can hold. The name of a user
/// from another directory can have an "@" of its own.
fn is_token_id(id: &str) -> bool {
    let is_name = |name: &str| {
        name.len() <= 64
            && name.starts_with(|first: char| first.is_ascii_alphabetic())
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    };
    let Some((account, token)) = id.split_once('!') else {
        return false;
    };
    let Some((user, realm)) = account.rsplit_once('@') else {
        return false;
    };
    (1..=64).contains(&user.len())
        && user
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b':' | b'/' | b'='))
        && is_name(realm)
        && is_name(token)
}

/// Everything the agent needs to reach a cluster's API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PveConnection {
    /// `PVE_HOST`'s.
    pub(super) node: PveNode,
    /// The others of `PVE_NODES`, in its order: asked while `PVE_HOST` cannot be reached.
    pub(super) other_nodes: Vec<PveNode>,
    /// What `PVE_NODES` holds that is no node's address, and is left out.
    pub(super) ignored_nodes: Vec<String>,
    pub(super) token: PveToken,
    /// Whether the API's certificate is checked.
    pub(super) verifies_tls: bool,
    /// What it is checked against, instead of the authorities the agent trusts anywhere.
    pub(super) ca_file: Option<String>,
}

impl PveConnection {
    /// A command's connection as the settings describe it, or the first problem with them
    /// (`resolveProxmoxConnection`).
    pub(super) fn from_env(env: &EnvSource) -> Result<Self, String> {
        Self::with_token(env, PveToken::from_env)
    }

    /// The connection the guests' task log is read with, which differs by its token alone.
    pub(super) fn for_task_log(env: &EnvSource) -> Result<Self, String> {
        Self::with_token(env, PveToken::for_task_log)
    }

    fn with_token(
        env: &EnvSource,
        token_of: fn(&EnvSource) -> Result<PveToken, String>,
    ) -> Result<Self, String> {
        let (node, other_nodes, ignored_nodes) = nodes_of(env)?;
        let token = token_of(env)?;
        let CertificateCheck { is_on, ca_file } = CertificateCheck::from_env(env);
        Ok(Self {
            node,
            other_nodes,
            ignored_nodes,
            token,
            verifies_tls: is_on,
            ca_file,
        })
    }
}

/// `PVE_HOST`'s node, the others of `PVE_NODES`, and what of that list is no address. The list
/// alone will do, as it does for the collector: its first node then stands in for `PVE_HOST`'s.
fn nodes_of(env: &EnvSource) -> Result<(PveNode, Vec<PveNode>, Vec<String>), String> {
    let setting = |name: &str| env.get_non_empty(name).unwrap_or_default();
    let (host_setting, nodes_setting) = (setting(PVE_HOST_ENV), setting(PVE_NODES_ENV));
    if host_setting.is_empty() && !nodes_setting.is_empty() {
        let default_port = port_setting(env)?.unwrap_or(DEFAULT_PVE_PORT);
        let (mut nodes, ignored) = parse_pve_nodes(&nodes_setting, default_port);
        if !nodes.is_empty() {
            let first = nodes.remove(0);
            return Ok((first, nodes, ignored));
        }
    }
    let (host, own_port) = parse_pve_host(&host_setting)?;
    let node = PveNode {
        host,
        port: port_of(&host_setting, own_port, port_setting(env)?)?,
    };
    let (mut others, ignored) = parse_pve_nodes(&nodes_setting, node.port);
    others.retain(|other| !other.is_same_as(&node));
    Ok((node, others, ignored))
}

/// The API's port: the one `PVE_HOST` names, or `PVE_PORT`'s, or Proxmox VE's own.
fn port_of(host_setting: &str, own: Option<u16>, setting: Option<u16>) -> Result<u16, String> {
    match (own, setting) {
        (Some(own), Some(set)) if own != set => Err(format!("{PVE_HOST_ENV}=\"{host_setting}\" names port {own} and {PVE_PORT_ENV} says {set}. Set the port in one of them.")),
        (own, set) => Ok(own.or(set).unwrap_or(DEFAULT_PVE_PORT)),
    }
}

/// The scheme of an address and what follows it.
fn split_scheme(value: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = value.split_once("://")?;
    let is_scheme = scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'));
    is_scheme.then_some((scheme, rest))
}

/// `[address]` or `[address]:port`: what the brackets hold, and the port.
fn split_brackets(value: &str) -> Option<(&str, Option<&str>)> {
    let (host, after) = value.strip_prefix('[')?.split_once(']')?;
    if host.is_empty() {
        return None;
    }
    if after.is_empty() {
        return Some((host, None));
    }
    let port = after.strip_prefix(':')?;
    (!port.contains(':')).then_some((host, Some(port)))
}

fn is_ipv6(host: &str) -> bool {
    host.parse::<Ipv6Addr>().is_ok()
}

fn is_host_name(host: &str) -> bool {
    let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let bytes = host.as_bytes();
    bytes.len() <= 253
        && bytes.first().is_some_and(is_word)
        && bytes.last().is_some_and(is_word)
        && bytes
            .iter()
            .all(|byte| is_word(byte) || matches!(byte, b'.' | b'-'))
}

/// `PVE_HOST` as the collector takes it, a node's name or address, and as people paste it: with
/// `https://`, a port, a "/" or "/api2/json" behind it, an IPv6 address with or without brackets
/// (`parsePveHost`). An entry of `PVE_NODES` is read the same way.
fn parse_pve_host(raw: &str) -> Result<(String, Option<u16>), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(format!("{PVE_HOST_ENV} is not set. Set it {WHERE_TO_SET} to the address of any node of the cluster (e.g. 192.168.1.10), the same value the collector uses."));
    }
    // Not shown: a password can stand before an "@".
    if raw.contains('@') {
        return Err(format!("{PVE_HOST_ENV} holds an \"@\", as if it carried a user name or password. Set it to a node's address only (e.g. 192.168.1.10): the agent signs in with its API token."));
    }
    let mut value = raw;
    if let Some((scheme, rest)) = split_scheme(raw) {
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "https" {
            return Err(format!("{PVE_HOST_ENV}=\"{raw}\" is a {scheme}:// address, but the Proxmox VE API is served over HTTPS only. Set it to the node's host name or address (e.g. 192.168.1.10)."));
        }
        value = rest;
    }
    value = value.trim_end_matches('/');
    let base_path_at = value.len().saturating_sub(PVE_API_BASE_PATH.len());
    if let Some((host, path)) = value.split_at_checked(base_path_at) {
        if path.eq_ignore_ascii_case(PVE_API_BASE_PATH) {
            value = host.trim_end_matches('/');
        }
    }
    if value.contains(['/', '?', '#']) {
        return Err(format!("{PVE_HOST_ENV}=\"{raw}\" is not a host name or address. Set it to a node's address only (e.g. 192.168.1.10 or pve1.example.com); the agent adds the port and {PVE_API_BASE_PATH} itself."));
    }
    let (host, port) = if let Some((host, port)) = split_brackets(value) {
        if !is_ipv6(host) {
            return Err(format!(
                "{PVE_HOST_ENV}=\"{raw}\" has brackets but no IPv6 address inside them."
            ));
        }
        (host, port)
    } else if is_ipv6(value) {
        (value, None)
    } else {
        let (host, port) = match value.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (value, None),
        };
        if !is_host_name(host) {
            return Err(format!("{PVE_HOST_ENV}=\"{raw}\" is not a host name or address. Set it to a node's address (e.g. 192.168.1.10 or pve1.example.com)."));
        }
        (host, port)
    };
    let port = port
        .map(|text| {
            parse_port(text).ok_or_else(|| {
                format!(
                    "{PVE_HOST_ENV}=\"{raw}\" names a port that is not a number from 1 to 65535."
                )
            })
        })
        .transpose()?;
    Ok((host.to_string(), port))
}

/// `PVE_NODES` as the collector reads it, every node's own address, comma-separated in square
/// brackets, and what of it is no address (`parsePveNodes`). An entry without a port takes
/// `default_port`; one with an "@" is named by its place alone.
fn parse_pve_nodes(raw: &str, default_port: u16) -> (Vec<PveNode>, Vec<String>) {
    let raw = raw.trim();
    let list = raw
        .strip_prefix('[')
        .and_then(|list| list.strip_suffix(']'))
        .unwrap_or(raw);
    let mut nodes: Vec<PveNode> = Vec::new();
    let mut ignored: Vec<String> = Vec::new();
    for (index, entry) in list.split(',').enumerate() {
        let entry = entry.trim().trim_matches(['"', '\'']).trim();
        if entry.is_empty() {
            continue;
        }
        let Ok((host, port)) = parse_pve_host(entry) else {
            ignored.push(if entry.contains('@') {
                format!("entry {}", index + 1)
            } else {
                entry.to_string()
            });
            continue;
        };
        let node = PveNode {
            host,
            port: port.unwrap_or(default_port),
        };
        if !nodes.iter().any(|known| known.is_same_as(&node)) {
            nodes.push(node);
        }
    }
    (nodes, ignored)
}

#[cfg(test)]
mod tests;
