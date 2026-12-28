//! What a failure of ceph means, and what to change (Node's `classifyCephFailure` and
//! `describeCephFailure`).

use super::connection::{
    CephConnection, CEPH_CLIENT_ID_ENV, CEPH_CONF_ENV, CEPH_KEYRING_ENV, READ_CAPS,
};

use crate::spawn_sandbox::last_stderr_line;

/// Why ceph failed, as far as what it printed tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CephFailure {
    ConfUnreadable,
    ConfInvalid,
    KeyringMissing,
    KeyringUnreadable,
    KeyringInvalid,
    NoMonitors,
    MonitorsUnresolvable,
    AuthRejected,
    MonitorsUnreachable,
    NotConnected,
    AccessDenied,
    NoOrchestrator,
    MgrModule,
    NotFound,
    Busy,
    UnknownCommand,
    InvalidArgument,
}

/// What stands after a change that was ended before ceph answered.
pub(super) const MAY_HAVE_CHANGED: &str = "The change may already have reached the monitors, which apply it on their own: check ceph status and ceph health detail before running it again.";

/// The files a line names that tells how ceph searched for a keyring.
fn searched_keyrings(line: &str) -> Option<&str> {
    if let Some((_, rest)) = line.split_once("auth: unable to find a keyring on ") {
        return rest.split_once(": (").map(|(files, _)| files);
    }
    let (registry, rest) = line.split_once(") no keyring found at ")?;
    let files = rest.strip_suffix(", disabling cephx")?;
    registry.contains("AuthRegistry(0x").then_some(files)
}

/// What ceph printed, without its search for keyrings in the places it knows by itself: it tells
/// of that search on runs that then go well. A line that names the agent's keyring stays: it is
/// the reason why the run failed.
pub(super) fn without_search_for_other_keyrings(stderr: &str, keyring: &str) -> String {
    let is_of_others = |line: &str| {
        let files = searched_keyrings(line);
        files.is_some_and(|files| files.split(',').all(|file| file != keyring))
    };
    let kept: Vec<&str> = stderr
        .split('\n')
        .filter(|line| !is_of_others(line))
        .collect();
    kept.join("\n")
}

/// Why ceph failed. The last line decides: an answer of the cluster's (`Error EACCES: ...`) is
/// about the command, a connection error about how the agent connects, of which the lines
/// before it say more.
pub(super) fn classify(stderr: &str, keyring: &str) -> Option<CephFailure> {
    let last = last_stderr_line(stderr);
    let lower = last.to_ascii_lowercase();
    let is_not_connected = lower == "timed out"
        || lower.contains("(error connecting to the cluster)")
        || [
            "cluster connection interrupted",
            "cluster connection aborted",
            "error initializing cluster client",
            "error connecting to cluster",
        ]
        .iter()
        .any(|start| lower.starts_with(start));
    if is_not_connected {
        return Some(why_not_connected(stderr, keyring));
    }
    let in_words = |character: char| !character.is_ascii_alphanumeric() && character != '_';
    let is_of_a_module = || lower.split(in_words).any(|word| word == "module");
    let has_no_orchestrator =
        || lower.contains("orchestrator") || lower.contains("orch set backend");
    let is_unknown = stderr
        .to_ascii_lowercase()
        .contains("no valid command found");
    let errno = last.strip_prefix("Error ");
    match errno.and_then(|rest| rest.split(in_words).next()) {
        Some("EACCES" | "EPERM") => Some(CephFailure::AccessDenied),
        Some("ENOENT" | "EOPNOTSUPP" | "ENOTSUP") if has_no_orchestrator() => {
            Some(CephFailure::NoOrchestrator)
        }
        Some("ENOENT") if !is_of_a_module() => Some(CephFailure::NotFound),
        Some("ENOENT" | "EOPNOTSUPP" | "ENOTSUP") => Some(CephFailure::MgrModule),
        Some("EBUSY" | "EAGAIN") => Some(CephFailure::Busy),
        Some("EINVAL") if !is_unknown && !lower.contains("invalid command") => {
            Some(CephFailure::InvalidArgument)
        }
        Some("EINVAL") => Some(CephFailure::UnknownCommand),
        _ => is_unknown.then_some(CephFailure::UnknownCommand),
    }
}

/// Why ceph never connected, from everything it printed.
fn why_not_connected(stderr: &str, keyring: &str) -> CephFailure {
    let lower = stderr.to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|words| lower.contains(words));
    let names_keyring =
        |before: &str, after: &str| stderr.contains(&format!("{before} {keyring}: {after}"));
    let had_no_time = lower.lines().any(|line| line == "timed out");
    let reasons = [
        (
            says(&["invalid argument (error calling conf_read_file)"]),
            CephFailure::ConfInvalid,
        ),
        (says(&["conf_read_file"]), CephFailure::ConfUnreadable),
        (
            names_keyring("failed to load", "") || names_keyring("error parsing file", ""),
            CephFailure::KeyringInvalid,
        ),
        (
            names_keyring("unable to find a keyring on", "(13)"),
            CephFailure::KeyringUnreadable,
        ),
        (
            names_keyring("unable to find a keyring on", "(2)")
                || says(&["monclient: keyring not found"]),
            CephFailure::KeyringMissing,
        ),
        (
            says(&[
                "unable to get monitor info from dns srv",
                "no monitors specified",
            ]),
            CephFailure::NoMonitors,
        ),
        (
            says(&[
                "server name not found",
                "unable to parse addrs",
                "cannot identify monitors to contact",
            ]),
            CephFailure::MonitorsUnresolvable,
        ),
        (
            says(&[
                "rados permission denied",
                "handle_auth_bad_method",
                "permissiondeniederror",
                "bad authorizer",
                "authentication error",
            ]),
            CephFailure::AuthRejected,
        ),
        (
            had_no_time
                || says(&[
                    "rados timed out",
                    "cluster connection interrupted or timed out",
                    "authenticate timed out",
                ]),
            CephFailure::MonitorsUnreachable,
        ),
    ];
    let reason = reasons.into_iter().find(|(is_it, _)| *is_it);
    reason.map_or(CephFailure::NotConnected, |(_, reason)| reason)
}

/// What to change for a failure like this one, of a change or of a read.
pub(super) fn advice(failure: CephFailure, connection: &CephConnection, is_change: bool) -> String {
    let client = connection.client();
    let (conf, keyring) = (&connection.conf.path, &connection.keyring.path);
    match failure {
        CephFailure::ConfUnreadable => format!("ceph could not read {conf} ({CEPH_CONF_ENV}): mount the cluster's ceph.conf there, readable by UID 1000."),
        CephFailure::ConfInvalid => format!("{conf} ({CEPH_CONF_ENV}) is not a valid ceph.conf: replace it with the output of ceph config generate-minimal-conf."),
        CephFailure::KeyringMissing => format!("ceph found no key for {client} in {keyring} ({CEPH_KEYRING_ENV}): export it with ceph auth get {client} -o <that file>."),
        CephFailure::KeyringUnreadable => format!("The agent (UID 1000) cannot read {keyring}: on the host, chown 1000:1000 and chmod 600 the keyring file."),
        CephFailure::KeyringInvalid => format!("{keyring} ({CEPH_KEYRING_ENV}) is not a valid keyring: export it again with ceph auth get {client} -o <that file>."),
        CephFailure::NoMonitors => format!("{conf} names no monitors: add mon_host (ceph config generate-minimal-conf writes it)."),
        CephFailure::MonitorsUnresolvable => format!("The agent cannot resolve the monitors in {conf} (mon_host): use IP addresses, or names this container's DNS resolves."),
        CephFailure::AuthRejected => format!("The monitors rejected {client}'s key: check that {CEPH_CLIENT_ID_ENV} names the client {keyring} holds, and that the key matches ceph auth get {client}."),
        CephFailure::MonitorsUnreachable => format!("The agent cannot reach the monitors in {conf} (mon_host): check the addresses and that this machine reaches them on TCP 3300 and 6789."),
        CephFailure::NotConnected => format!("ceph could not connect to the cluster: check the monitors in {conf} (mon_host) and {client}'s keyring {keyring}."),
        CephFailure::AccessDenied if is_change => format!("{client}'s caps do not allow this change: give it the fixes caps from the Ceph agent's README (ceph auth caps {client} ...), or leave this change to a person."),
        CephFailure::AccessDenied => format!("{client} may not read this: give it the read caps with ceph auth caps {client} {READ_CAPS}."),
        CephFailure::NoOrchestrator => "This cluster has no orchestrator backend (cephadm), so ceph orch commands do not work on it: use the osd, mon, mgr, pg and crash commands instead.".to_string(),
        CephFailure::MgrModule => "The mgr module this command needs is not enabled or not running: check ceph mgr module ls and ceph mgr stat.".to_string(),
        CephFailure::NotFound => "The object it names does not exist: look up the exact name with ceph osd tree, ceph osd pool ls, ceph pg dump_stuck, ceph crash ls or ceph orch ps.".to_string(),
        CephFailure::Busy => "The cluster cannot do it right now: check ceph status and ceph progress, and try again once the cluster has settled.".to_string(),
        CephFailure::UnknownCommand => "The cluster does not offer this command: the commands of mgr modules (pg, df, osd df, crash, orch, balancer) exist only while a mgr is active and the module is on (check ceph mgr stat), and some differ by release (check ceph versions).".to_string(),
        CephFailure::InvalidArgument => "The cluster rejected the command's arguments: check them against the command's usage for this cluster's release (ceph versions).".to_string(),
    }
}

/// What it usually means that ceph printed nothing until its time was over.
pub(super) fn what_silence_means(connection: &CephConnection) -> String {
    let conf = &connection.conf.path;
    format!("the Ceph cluster never answered: the monitors in {conf} (mon_host) may be unreachable from this agent (TCP 3300 and 6789), or the command waits for a mgr that is not running (pg, df, osd df, crash, orch and balancer commands need an active mgr: check ceph mgr stat)")
}
