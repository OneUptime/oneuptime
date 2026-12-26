//! Where a cluster's API is and how the agent signs in to it, from the settings it shares with
//! the Proxmox collector.

use crate::proxmox::DEFAULT_PVE_PORT;
use ou_config::EnvSource;
use std::fmt;
use std::net::Ipv6Addr;

pub(super) const PVE_HOST_ENV: &str = "PVE_HOST";
pub(super) const PVE_NODES_ENV: &str = "PVE_NODES";
pub(super) const PVE_PORT_ENV: &str = "PVE_PORT";
pub(super) const PVE_VERIFY_SSL_ENV: &str = "PVE_VERIFY_SSL";
pub(super) const PVE_CA_FILE_ENV: &str = "PVE_CA_FILE";
/// The collector's token, which only reads.
const PVE_API_TOKEN_ID_ENV: &str = "PVE_API_TOKEN_ID";
const PVE_API_TOKEN_SECRET_ENV: &str = "PVE_API_TOKEN_SECRET";
/// A token of the AI agent's own, which a change needs: used in the other's place once set.
pub(super) const AI_PVE_API_TOKEN_ID_ENV: &str = "ONEUPTIME_AI_PVE_API_TOKEN_ID";
pub(super) const AI_PVE_API_TOKEN_SECRET_ENV: &str = "ONEUPTIME_AI_PVE_API_TOKEN_SECRET";

/// Where the API is below a node's address.
pub(super) const PVE_API_BASE_PATH: &str = "/api2/json";

const WHERE_TO_SET: &str = "in the .env file the AI agent shares with the Proxmox collector (or the agent container's environment)";

/// What turns the check of the API's certificate off. Anything else that is set turns it on: a
/// typing error never turns it off.
const VERIFY_OFF_VALUES: [&str; 4] = ["false", "0", "no", "off"];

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

    fn from_env(env: &EnvSource) -> Result<Self, String> {
        let setting = |name: &str| env.get_non_empty(name).unwrap_or_default();
        let own = (AI_PVE_API_TOKEN_ID_ENV, AI_PVE_API_TOKEN_SECRET_ENV);
        let is_own = !setting(own.0).is_empty() || !setting(own.1).is_empty();
        let (id_env, secret_env) = if is_own {
            own
        } else {
            (PVE_API_TOKEN_ID_ENV, PVE_API_TOKEN_SECRET_ENV)
        };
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
            let or_neither = if is_own {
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
    /// The connection the settings describe, or the first problem with them
    /// (`resolveProxmoxConnection`).
    pub(super) fn from_env(env: &EnvSource) -> Result<Self, String> {
        let setting = |name: &str| env.get_non_empty(name).unwrap_or_default();
        let host_setting = setting(PVE_HOST_ENV);
        let (host, own_port) = parse_pve_host(&host_setting)?;
        let node = PveNode {
            host,
            port: port_of(&host_setting, own_port, &setting(PVE_PORT_ENV))?,
        };
        let token = PveToken::from_env(env)?;
        let (mut other_nodes, ignored_nodes) = parse_pve_nodes(&setting(PVE_NODES_ENV), node.port);
        other_nodes.retain(|other| !other.is_same_as(&node));
        let ca_file = env.get_non_empty(PVE_CA_FILE_ENV);
        let verify = setting(PVE_VERIFY_SSL_ENV).to_lowercase();
        // A CA file is there to check against, whatever the switch says: the compose file turns
        // that one off for the collector's exporter.
        let verifies_tls = ca_file.is_some()
            || (!verify.is_empty() && !VERIFY_OFF_VALUES.contains(&verify.as_str()));
        Ok(Self {
            node,
            other_nodes,
            ignored_nodes,
            token,
            verifies_tls,
            ca_file,
        })
    }
}

/// The API's port: the one `PVE_HOST` names, or `PVE_PORT`'s, or Proxmox VE's own.
fn port_of(host_setting: &str, own_port: Option<u16>, setting: &str) -> Result<u16, String> {
    if setting.is_empty() {
        return Ok(own_port.unwrap_or(DEFAULT_PVE_PORT));
    }
    let port = parse_port(setting).ok_or_else(|| {
        format!("{PVE_PORT_ENV}=\"{setting}\" is not a port (1-65535). Leave it unset for the Proxmox VE default, {DEFAULT_PVE_PORT}.")
    })?;
    match own_port {
        Some(own) if own != port => Err(format!("{PVE_HOST_ENV}=\"{host_setting}\" names port {own} and {PVE_PORT_ENV} says {port}. Set the port in one of them.")),
        _ => Ok(port),
    }
}

fn parse_port(text: &str) -> Option<u16> {
    let is_number = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let port = is_number.then(|| text.parse::<u16>().ok()).flatten()?;
    (port > 0).then_some(port)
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
