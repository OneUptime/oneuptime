//! What a person can do about a govc command that failed (Node's `classifyGovcFailure`,
//! `describeGovcFailure`): a refused login, a certificate the agent does not trust, a vCenter
//! that cannot be reached, a user who may not make the change, a name that fits no object or
//! several. And what it means that govc did not end within its time.
//!
//! All of it is fixed words and the agent's own settings, never what govc printed, in which no
//! credential is masked yet.

use super::{
    GovcSettings, AI_VCENTER_USERNAME_ENV, GOVC_DATACENTER_ENV, VCENTER_CA_FILE_ENV,
    VCENTER_ENDPOINT_ENV, VCENTER_INSECURE_SKIP_VERIFY_ENV,
};
use crate::spawn_sandbox::describe_kill;
use std::time::Duration;

/// What went wrong with a govc command (`GovcFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GovcFailure {
    Login,
    /// The certificate names another host.
    TlsName,
    TlsExpired,
    TlsUntrusted,
    Dns,
    Refused,
    Network,
    Permission,
    /// The command names no datacenter, and there are several.
    Datacenter,
    /// The name fits more than one object.
    Ambiguous,
    /// VMware Tools do not run in the guest.
    Tools,
    State,
    NotFound,
}

/// What govc and vCenter say of each, in lower case. The first that fits counts: a certificate
/// that names another host is also said to be one that failed to be verified.
const SIGNS: [(GovcFailure, &[&str]); 13] = [
    (
        GovcFailure::Login,
        &[
            "incorrect user name or password",
            "invalidlogin",
            "cannot complete login",
            "notauthenticated",
            "session is not authenticated",
        ],
    ),
    (
        GovcFailure::TlsName,
        &[
            "doesn't contain any ip sans",
            "certificate is valid for ",
            "certificate is not valid for any names",
        ],
    ),
    (
        GovcFailure::TlsExpired,
        &["certificate has expired", "certificate is not yet valid"],
    ),
    (
        GovcFailure::TlsUntrusted,
        &[
            "x509:",
            "unknown authority",
            "failed to verify certificate",
            "certificate is not trusted",
            "self-signed certificate",
            "self signed certificate",
        ],
    ),
    (
        GovcFailure::Dns,
        &["no such host", "server misbehaving", "name resolution"],
    ),
    (GovcFailure::Refused, &["connection refused"]),
    (
        GovcFailure::Network,
        &[
            "i/o timeout",
            "no route to host",
            "network is unreachable",
            "connection reset",
            "context deadline exceeded",
            "handshake timeout",
            "dial tcp",
        ],
    ),
    (
        GovcFailure::Permission,
        &[
            "nopermission",
            "permission to perform this operation was denied",
            "notauthorized",
            "not authorized",
        ],
    ),
    (
        GovcFailure::Datacenter,
        &[
            "default datacenter resolves to multiple",
            "resolves to multiple datacenters",
            "specify a datacenter",
        ],
    ),
    (
        GovcFailure::Ambiguous,
        &["resolves to multiple", "matches multiple"],
    ),
    (
        GovcFailure::Tools,
        &[
            "tools is not running",
            "tools are not running",
            "toolsunavailable",
        ],
    ),
    (
        GovcFailure::State,
        &[
            "invalidpowerstate",
            "invalidstate",
            "taskinprogress",
            "task is already in progress",
            "cannot be performed in the current state",
            "not allowed in the current state",
        ],
    ),
    (GovcFailure::NotFound, &["not found"]),
];

impl GovcFailure {
    /// What `stderr` says went wrong, or `None` when it is nothing a person can be told more of.
    pub(super) fn of(stderr: &str) -> Option<Self> {
        let said = stderr.to_lowercase();
        let mut signs = SIGNS.iter();
        let found = signs.find(|(_, signs)| signs.iter().any(|sign| said.contains(sign)));
        found.map(|(failure, _)| *failure)
    }

    /// What to do about it, for the agent of `settings`.
    pub(super) fn advice(self, settings: &GovcSettings, is_change: bool) -> String {
        let (user, password) = (settings.username_variable, settings.password_variable);
        let address = settings.url.as_deref().unwrap_or(VCENTER_ENDPOINT_ENV);
        match self {
            Self::Login => format!("vCenter rejected the agent's login: check {user} (the full principal, such as oneuptime@vsphere.local) and {password}, and that the account is not locked."),
            Self::TlsName => format!("vCenter's TLS certificate does not name the host in {VCENTER_ENDPOINT_ENV}: use the host name the certificate was issued to."),
            Self::TlsExpired => "vCenter's TLS certificate has expired or is not valid yet: renew it in vCenter (Certificate Management).".to_string(),
            Self::TlsUntrusted => match &settings.ca_file {
                Some(file) => format!("The CA file in {VCENTER_CA_FILE_ENV} ({file}) does not include the CA that signed vCenter's TLS certificate: add vCenter's VMCA root certificate to it."),
                None => format!("The agent does not trust vCenter's TLS certificate: set {VCENTER_CA_FILE_ENV} to a mounted file with vCenter's CA (its VMCA root), or {VCENTER_INSECURE_SKIP_VERIFY_ENV}=true on a private network."),
            },
            Self::Dns => format!("The agent cannot resolve {} ({VCENTER_ENDPOINT_ENV}): check the name and the DNS the agent's container uses.", settings.host.as_deref().unwrap_or("the host")),
            Self::Refused => format!("Nothing accepts connections at {address}: check the host and port in {VCENTER_ENDPOINT_ENV} and that vCenter is running."),
            Self::Network => format!("The agent cannot reach vCenter at {address}: check the network and firewall between them (TCP 443)."),
            Self::Permission if is_change => format!("The vCenter user in {user} may not make this change: give the user in {AI_VCENTER_USERNAME_ENV} a role with VirtualMachine.Interact.PowerOn, PowerOff and Reset (Host.Config.Maintenance for maintenance mode, Resource.HotMigrate for vm.migrate) on these objects, then restart the agent."),
            Self::Permission => format!("The vCenter user in {user} cannot see this object: grant it the Read-Only role on the top-level vCenter object with \"Propagate to children\"."),
            Self::Datacenter => format!("This vCenter has more than one datacenter: add -dc DATACENTER to the command (or set {GOVC_DATACENTER_ENV} on the agent), or name objects by their full inventory path."),
            Self::Ambiguous => "The name matches more than one object: name it by its full inventory path (/DATACENTER/vm/FOLDER/NAME), as govc find or govc ls prints it.".to_string(),
            Self::Tools => "vm.power -r and -s need VMware Tools running in the guest (see govc vm.info); without it, only -reset or -off restart or stop the VM.".to_string(),
            Self::State => "The object is not in a state that allows this (it is already in that power state, or another task is changing it): check govc vm.info and govc tasks.".to_string(),
            Self::NotFound => "No object has that name: find it with govc find . -name NAME or govc ls /DATACENTER/vm, and use the exact name or path.".to_string(),
        }
    }
}

/// Why govc was stopped at its time limit. vCenter carries a change out as a task of its own,
/// which goes on without govc: only a reading that heard nothing says that it is out of reach.
pub(super) fn describe_time_limit(
    settings: &GovcSettings,
    timeout: Duration,
    is_change: bool,
    has_printed: bool,
) -> String {
    let killed = describe_kill(timeout);
    if is_change {
        return format!("{killed}. The change may already have reached vCenter, which carries it out as a task that can still complete: check govc tasks and the object's state before running it again.");
    }
    if has_printed {
        return killed;
    }
    let address = settings.url.as_deref().unwrap_or(VCENTER_ENDPOINT_ENV);
    format!("{killed}: govc produced no output at all, so vCenter at {address} is probably unreachable from this agent (check {VCENTER_ENDPOINT_ENV} and the network between them on TCP 443).")
}

#[cfg(all(test, unix))]
mod tests;
