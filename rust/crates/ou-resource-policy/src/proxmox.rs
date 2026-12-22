//! The pvesh command policy (Node's `ProxmoxCommandPolicy.ts`): what OneUptime AI may ask the
//! Proxmox AI agent to do on a Proxmox VE cluster.
//!
//! There is no pvesh binary in the agent. A command is written in pvesh's grammar
//! (`pvesh <get|ls|create> <api-path> [--name value | --name=value]... [--output-format F]`) and
//! the agent turns it into ONE call to the Proxmox VE HTTPS API with its own API token: get and ls
//! are a GET, create is a POST. [`parse_proxmox_command`] is that translation, and it is the SAME
//! analysis this policy tiers, so there is no second parser whose reading could differ.
//!
//! - Read (get, ls) is an allowlist of path shapes whose variable segments are validated.
//!   Everything under /access, consoles, the QEMU monitor and the guest agent's exec, file and
//!   password calls are Denied.
//! - create is Denied except a guest's start / resume / reboot (SafeWrite), shutdown / stop /
//!   suspend / reset and a restartable node service (RiskyWrite), and a migrate or a cluster
//!   service restart (RiskyWrite, always a human).
//! - Targets: a guest write targets its VMID; a node-service write `<node>/<service>`.

use crate::core::{
    denied_result, render_resource_display_command, utf16_len, utf16_prefix,
    ResourceCommandPolicyResult, MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;

/// The program a Proxmox command starts with.
pub const PVESH_PROGRAM: &str = "pvesh";

/// The one option every path takes: how the agent prints the API's answer.
pub const PROXMOX_OUTPUT_FORMAT_OPTION: &str = "output-format";

/// The longest API path this policy reads.
pub const MAX_PROXMOX_API_PATH_CHARS: usize = 512;

/// How the agent prints the API's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxmoxOutputFormat {
    Json,
    JsonPretty,
    Text,
}

impl ProxmoxOutputFormat {
    const ALL: [(&'static str, ProxmoxOutputFormat); 3] = [
        ("json", ProxmoxOutputFormat::Json),
        ("json-pretty", ProxmoxOutputFormat::JsonPretty),
        ("text", ProxmoxOutputFormat::Text),
    ];
}

/// The HTTP method a pvesh command becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxmoxApiMethod {
    Get,
    Post,
}

/// The HTTPS call a pvesh command becomes, built only for a command the policy does not deny
/// (`ProxmoxApiRequest`): GET params go in the query string, POST params in the form body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxmoxApiRequest {
    pub method: ProxmoxApiMethod,
    /// The canonical path under /api2/json: starts with `/`, no trailing `/`, every segment
    /// validated. Encode each segment (a UPID holds `:`, `@` and `!`) when building the URL.
    pub path: String,
    /// The options by API parameter name, in the order given, values exactly as validated.
    pub params: Vec<(String, String)>,
    /// --output-format, or `None` when the command did not choose one.
    pub output_format: Option<ProxmoxOutputFormat>,
}

// ---- Values ------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Accepts {
    OneOf(&'static [&'static str]),
    Integer(u64, u64),
    Pattern(fn(&str) -> bool),
    StorageContent,
}

#[derive(Clone, Copy)]
struct ValueRule {
    expected: &'static str,
    accepts: Accepts,
}

impl ValueRule {
    fn accepts(&self, value: &str) -> bool {
        match self.accepts {
            Accepts::OneOf(values) => values.contains(&value),
            Accepts::Integer(min, max) => {
                is_decimal(value)
                    && value
                        .parse::<u64>()
                        .is_ok_and(|parsed| parsed >= min && parsed <= max)
            }
            Accepts::Pattern(matches) => matches(value),
            Accepts::StorageContent => {
                let parts: Vec<&str> = value.split(',').collect();
                parts.len() <= STORAGE_CONTENT_TYPES.len()
                    && parts
                        .iter()
                        .all(|part| STORAGE_CONTENT_TYPES.contains(part))
            }
        }
    }
}

/// `DECIMAL_REGEX`: 0, or up to ten digits with no leading zero.
fn is_decimal(value: &str) -> bool {
    value == "0"
        || (!value.starts_with('0')
            && (1..=10).contains(&value.len())
            && value.bytes().all(|b| b.is_ascii_digit()))
}

fn all_bytes(value: &str, min: usize, max: usize, allowed: impl Fn(u8) -> bool) -> bool {
    (min..=max).contains(&value.len()) && value.bytes().all(allowed)
}

/// `NODE_NAME_REGEX`: a hostname label (dots allowed, as some clusters use FQDNs).
fn is_node_name(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && all_bytes(value, 1, 63, |b| {
            b.is_ascii_alphanumeric() || b == b'.' || b == b'-'
        })
}

/// `VMID_REGEX`: 10 to 999999999, no leading zero.
fn is_vmid(value: &str) -> bool {
    !value.starts_with('0') && all_bytes(value, 2, 9, |b| b.is_ascii_digit())
}

fn is_hex(value: &str, min: usize, max: usize) -> bool {
    all_bytes(value, min, max, |b| b.is_ascii_hexdigit())
}

/// `UPID_REGEX`: `UPID:<node>:<pid>:<pstart>:<starttime>:<type>:<id>:<user>:`.
fn is_upid(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    let user_byte =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b'!' | b'-');
    matches!(
        parts.as_slice(),
        ["UPID", node, pid, pstart, starttime, kind, id, user, ""]
            if is_node_name(node)
                && is_hex(pid, 8, 8)
                && is_hex(pstart, 8, 9)
                && is_hex(starttime, 8, 8)
                && all_bytes(kind, 1, 64, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && all_bytes(id, 0, 128, user_byte)
                && all_bytes(user, 1, 128, user_byte)
    )
}

/// `STORAGE_ID_REGEX`: a letter, then letters, digits, `-`, `_` or `.`, not ending in one of
/// the last three.
fn is_storage_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    match (bytes.first(), bytes.last()) {
        (Some(first), Some(last)) => {
            first.is_ascii_alphabetic()
                && bytes.len() <= 64
                && (bytes.len() == 1 || last.is_ascii_alphanumeric())
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        }
        _ => false,
    }
}

/// `SERVICE_ID_REGEX`: a systemd service name as /nodes/{node}/services lists them.
fn is_service_id(value: &str) -> bool {
    value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && all_bytes(value, 1, 64, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
        })
}

fn is_disk_segment(segment: &str) -> bool {
    segment
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && all_bytes(segment, 1, 128, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-')
        })
}

/// `DISK_PATH_REGEX`: `/dev/` and one to four segments.
fn is_disk_path(value: &str) -> bool {
    value.strip_prefix("/dev/").is_some_and(|rest| {
        let segments: Vec<&str> = rest.split('/').collect();
        segments.len() <= 4 && segments.iter().all(|segment| is_disk_segment(segment))
    })
}

fn is_syslog_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    let digits = |from: usize, count: usize| {
        bytes
            .get(from..from + count)
            .is_some_and(|run| run.iter().all(u8::is_ascii_digit))
    };
    let date = digits(0, 4)
        && bytes.get(4) == Some(&b'-')
        && digits(5, 2)
        && bytes.get(7) == Some(&b'-')
        && digits(8, 2);
    if !date {
        return false;
    }
    match bytes.len() {
        10 => true,
        16 => {
            bytes.get(10) == Some(&b' ')
                && digits(11, 2)
                && bytes.get(13) == Some(&b':')
                && digits(14, 2)
        }
        19 => {
            bytes.get(10) == Some(&b' ')
                && digits(11, 2)
                && bytes.get(13) == Some(&b':')
                && digits(14, 2)
                && bytes.get(16) == Some(&b':')
                && digits(17, 2)
        }
        _ => false,
    }
}

const BOOLEAN_RULE: ValueRule = ValueRule {
    expected: "0 or 1",
    accepts: Accepts::OneOf(&["0", "1"]),
};

const VMID_RULE: ValueRule = ValueRule {
    expected: "a guest id (VMID) such as 101",
    accepts: Accepts::Pattern(is_vmid),
};

const NODE_NAME_RULE: ValueRule = ValueRule {
    expected: "a node name such as pve2",
    accepts: Accepts::Pattern(is_node_name),
};

const EPOCH_RULE: ValueRule = ValueRule {
    expected: "a whole number from 0 to 9999999999",
    accepts: Accepts::Integer(0, 9_999_999_999),
};

const COUNT_RULE: ValueRule = ValueRule {
    expected: "a whole number from 1 to 5000",
    accepts: Accepts::Integer(1, 5000),
};

const OFFSET_RULE: ValueRule = ValueRule {
    expected: "a whole number from 0 to 1000000",
    accepts: Accepts::Integer(0, 1_000_000),
};

const SYSLOG_TIME_RULE: ValueRule = ValueRule {
    expected: "a time such as 2025-01-31 or '2025-01-31 14:05' (quote it)",
    accepts: Accepts::Pattern(is_syslog_time),
};

const GUEST_TIMEOUT_RULE: ValueRule = ValueRule {
    expected: "a whole number from 0 to 3600",
    accepts: Accepts::Integer(0, 3600),
};

const RRD_PARAMS: &[(&str, ValueRule)] = &[
    (
        "timeframe",
        ValueRule {
            expected: "one of hour, day, week",
            accepts: Accepts::OneOf(&["hour", "day", "week"]),
        },
    ),
    (
        "cf",
        ValueRule {
            expected: "one of AVERAGE, MAX",
            accepts: Accepts::OneOf(&["AVERAGE", "MAX"]),
        },
    ),
];

const STORAGE_CONTENT_TYPES: &[&str] = &[
    "images", "rootdir", "vztmpl", "iso", "backup", "snippets", "import",
];

const STORAGE_CONTENT_RULE: ValueRule = ValueRule {
    expected: "a comma-separated list of images, rootdir, vztmpl, iso, backup, snippets, import",
    accepts: Accepts::StorageContent,
};

// ---- Segments ----------------------------------------------------------------

const GUEST_TYPES: &[&str] = &["qemu", "lxc"];

/// The guest-agent reads OneUptime AI may make.
const GUEST_AGENT_READS: &[&str] = &[
    "info",
    "get-osinfo",
    "get-fsinfo",
    "network-get-interfaces",
    "get-host-name",
    "get-time",
];

/// A variable segment of a read route, and what it must be.
/// What a segment must be: the check, and how a refusal describes it.
type SegmentRule = (fn(&str) -> bool, &'static str);

fn segment_rule(name: &str) -> Option<SegmentRule> {
    Some(match name {
        "{node}" => (is_node_name as fn(&str) -> bool, "a node name such as pve1"),
        "{guest}" => (|value| GUEST_TYPES.contains(&value), "qemu (a VM) or lxc (a container)"),
        "{vmid}" => (is_vmid, "a guest id (VMID) such as 101, without leading zeros"),
        "{upid}" => (is_upid, "a task id (UPID) exactly as /nodes/{node}/tasks lists it, such as UPID:pve1:0001A2B3:0C4D5E6F:65A1B2C3:qmstart:101:root@pam:"),
        "{storage}" => (is_storage_id, "a storage id such as local-lvm"),
        "{service}" => (is_service_id, "a service name such as pveproxy"),
        "{agent}" => (
            |value| GUEST_AGENT_READS.contains(&value),
            "one of info, get-osinfo, get-fsinfo, network-get-interfaces, get-host-name, get-time",
        ),
        _ => return None,
    })
}

// ---- Reads -------------------------------------------------------------------

struct ReadRoute {
    path: &'static str,
    params: &'static [(&'static str, ValueRule)],
    required: &'static [&'static str],
    redacted: bool,
}

const fn route(path: &'static str, params: &'static [(&'static str, ValueRule)]) -> ReadRoute {
    ReadRoute {
        path,
        params,
        required: &[],
        redacted: false,
    }
}

const fn one_of(expected: &'static str, values: &'static [&'static str]) -> ValueRule {
    ValueRule {
        expected,
        accepts: Accepts::OneOf(values),
    }
}

/// Every path get and ls may read, with its options (`READ_ROUTES`). Anything else is Denied.
const READ_ROUTES: &[ReadRoute] = &[
    route("/version", &[]),
    route("/cluster/status", &[]),
    route(
        "/cluster/resources",
        &[("type", one_of("one of vm, storage, node, sdn", &["vm", "storage", "node", "sdn"]))],
    ),
    route("/cluster/ha/status/current", &[]),
    route("/cluster/ha/resources", &[("type", one_of("one of vm, ct", &["vm", "ct"]))]),
    route("/cluster/log", &[("max", COUNT_RULE)]),
    route("/cluster/tasks", &[]),
    route("/cluster/replication", &[]),
    route("/cluster/backup", &[]),
    route("/nodes", &[]),
    route("/nodes/{node}/status", &[]),
    route("/nodes/{node}/version", &[]),
    route(
        "/nodes/{node}/tasks",
        &[
            ("errors", BOOLEAN_RULE),
            ("limit", COUNT_RULE),
            ("vmid", VMID_RULE),
            ("source", one_of("one of archive, active, all", &["archive", "active", "all"])),
            ("start", OFFSET_RULE),
            (
                "typefilter",
                ValueRule {
                    expected: "a task type such as qmstart or vzdump",
                    accepts: Accepts::Pattern(|value| {
                        all_bytes(value, 1, 64, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    }),
                },
            ),
            (
                "userfilter",
                ValueRule {
                    expected: "a user such as root@pam",
                    accepts: Accepts::Pattern(|value| {
                        all_bytes(value, 1, 128, |b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b'!' | b'-')
                        })
                    }),
                },
            ),
            ("since", EPOCH_RULE),
            ("until", EPOCH_RULE),
        ],
    ),
    route("/nodes/{node}/tasks/{upid}/status", &[]),
    route(
        "/nodes/{node}/tasks/{upid}/log",
        &[("limit", COUNT_RULE), ("start", OFFSET_RULE)],
    ),
    route(
        "/nodes/{node}/syslog",
        &[
            ("limit", COUNT_RULE),
            ("start", OFFSET_RULE),
            ("since", SYSLOG_TIME_RULE),
            ("until", SYSLOG_TIME_RULE),
            (
                "service",
                ValueRule {
                    expected: "a systemd unit such as pveproxy",
                    accepts: Accepts::Pattern(|value| {
                        all_bytes(value, 1, 128, |b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b'-')
                        })
                    }),
                },
            ),
        ],
    ),
    route(
        "/nodes/{node}/journal",
        &[("lastentries", COUNT_RULE), ("since", EPOCH_RULE), ("until", EPOCH_RULE)],
    ),
    route("/nodes/{node}/services", &[]),
    route("/nodes/{node}/services/{service}/state", &[]),
    route(
        "/nodes/{node}/storage",
        &[("content", STORAGE_CONTENT_RULE), ("enabled", BOOLEAN_RULE)],
    ),
    route("/nodes/{node}/storage/{storage}/status", &[]),
    route(
        "/nodes/{node}/disks/list",
        &[("skipsmart", BOOLEAN_RULE), ("include-partitions", BOOLEAN_RULE)],
    ),
    ReadRoute {
        path: "/nodes/{node}/disks/smart",
        params: &[
            (
                "disk",
                ValueRule {
                    expected: "a block device such as /dev/sda",
                    accepts: Accepts::Pattern(is_disk_path),
                },
            ),
            ("healthonly", BOOLEAN_RULE),
        ],
        required: &["disk"],
        redacted: false,
    },
    route(
        "/nodes/{node}/network",
        &[(
            "type",
            one_of(
                "one of bridge, bond, eth, alias, vlan, OVSBridge, OVSBond, OVSPort, OVSIntPort, any_bridge, any_local_bridge",
                &[
                    "bridge",
                    "bond",
                    "eth",
                    "alias",
                    "vlan",
                    "OVSBridge",
                    "OVSBond",
                    "OVSPort",
                    "OVSIntPort",
                    "any_bridge",
                    "any_local_bridge",
                ],
            ),
        )],
    ),
    route("/nodes/{node}/netstat", &[]),
    ReadRoute {
        path: "/nodes/{node}/rrddata",
        params: RRD_PARAMS,
        required: &["timeframe"],
        redacted: false,
    },
    route("/nodes/{node}/qemu", &[("full", BOOLEAN_RULE)]),
    route("/nodes/{node}/lxc", &[]),
    route("/nodes/{node}/{guest}/{vmid}/status/current", &[]),
    ReadRoute {
        path: "/nodes/{node}/{guest}/{vmid}/config",
        params: &[("current", BOOLEAN_RULE)],
        required: &[],
        redacted: true,
    },
    ReadRoute {
        path: "/nodes/{node}/{guest}/{vmid}/pending",
        params: &[],
        required: &[],
        redacted: true,
    },
    ReadRoute {
        path: "/nodes/{node}/{guest}/{vmid}/rrddata",
        params: RRD_PARAMS,
        required: &["timeframe"],
        redacted: false,
    },
    route("/nodes/{node}/{guest}/{vmid}/snapshot", &[]),
    route("/nodes/{node}/qemu/{vmid}/agent/{agent}", &[]),
    route("/nodes/{node}/replication", &[("guest", VMID_RULE)]),
    route("/nodes/{node}/apt/update", &[]),
    route("/nodes/{node}/ceph/status", &[]),
    route("/pools", &[]),
    ReadRoute {
        path: "/storage",
        params: &[],
        required: &[],
        redacted: true,
    },
];

/// What get and ls may read, for refusals.
pub const PROXMOX_READABLE_PATHS_SUMMARY: &str = "Readable paths: /version; /cluster/status, /cluster/resources, /cluster/tasks, /cluster/log, /cluster/replication, /cluster/backup, /cluster/ha/status/current, /cluster/ha/resources; /pools; /storage; /nodes; /nodes/{node}/ followed by status, version, tasks, tasks/{upid}/status, tasks/{upid}/log, syslog, journal, services, services/{service}/state, storage, storage/{storage}/status, disks/list, disks/smart, network, netstat, rrddata, replication, apt/update or ceph/status; /nodes/{node}/qemu and /nodes/{node}/lxc; /nodes/{node}/{qemu|lxc}/{vmid}/ followed by status/current, config, pending, rrddata or snapshot; /nodes/{node}/qemu/{vmid}/agent/ followed by info, get-osinfo, get-fsinfo, network-get-interfaces, get-host-name or get-time";

// ---- Writes ------------------------------------------------------------------

/// Node services OneUptime AI may start, restart or reload (RiskyWrite).
pub const PROXMOX_RESTARTABLE_SERVICES: &[&str] = &[
    "pveproxy",
    "pvedaemon",
    "pvestatd",
    "pve-ha-lrm",
    "pve-ha-crm",
    "spiceproxy",
    "pvescheduler",
    "pve-firewall",
    "chrony",
    "cron",
    "postfix",
];

/// Node services a restart of which can take the node out of the cluster: always a human.
pub const PROXMOX_CLUSTER_CRITICAL_SERVICES: &[&str] = &["corosync", "pve-cluster"];

const SERVICE_ACTIONS: &[&str] = &["start", "restart", "reload"];

struct GuestAction {
    name: &'static str,
    tier: ResourceCommandTier,
    qemu: Option<&'static [(&'static str, ValueRule)]>,
    lxc: Option<&'static [(&'static str, ValueRule)]>,
    describe: &'static str,
    because: &'static str,
}

const TIMEOUT_ONLY: &[(&str, ValueRule)] = &[("timeout", GUEST_TIMEOUT_RULE)];

const SHUTDOWN_PARAMS: &[(&str, ValueRule)] = &[
    ("timeout", GUEST_TIMEOUT_RULE),
    ("forceStop", one_of("exactly 0", &["0"])),
];

/// The guest power actions pvesh create may take, in Node's order (`GUEST_STATUS_ACTIONS`).
const GUEST_STATUS_ACTIONS: &[GuestAction] = &[
    GuestAction {
        name: "start",
        tier: ResourceCommandTier::SafeWrite,
        qemu: Some(TIMEOUT_ONLY),
        lxc: Some(&[]),
        describe: "starts",
        because: "one named guest, and shutting it down again undoes it",
    },
    GuestAction {
        name: "resume",
        tier: ResourceCommandTier::SafeWrite,
        qemu: Some(&[]),
        lxc: Some(&[]),
        describe: "resumes the paused",
        because: "one named guest, and suspending it again undoes it",
    },
    GuestAction {
        name: "reboot",
        tier: ResourceCommandTier::SafeWrite,
        qemu: Some(TIMEOUT_ONLY),
        lxc: Some(TIMEOUT_ONLY),
        describe: "cleanly reboots",
        because: "one named guest, shut down cleanly and started again on its own",
    },
    GuestAction {
        name: "shutdown",
        tier: ResourceCommandTier::RiskyWrite,
        qemu: Some(SHUTDOWN_PARAMS),
        lxc: Some(SHUTDOWN_PARAMS),
        describe: "shuts down",
        because: "the guest stays down, serving nothing, until someone starts it",
    },
    GuestAction {
        name: "stop",
        tier: ResourceCommandTier::RiskyWrite,
        qemu: Some(&[]),
        lxc: Some(&[]),
        describe: "hard-stops",
        because: "it is pulling the plug: what the guest had not written is lost, and it stays down until someone starts it",
    },
    GuestAction {
        name: "suspend",
        tier: ResourceCommandTier::RiskyWrite,
        qemu: Some(&[]),
        lxc: Some(&[]),
        describe: "pauses",
        because: "the guest serves nothing until someone resumes it",
    },
    GuestAction {
        name: "reset",
        tier: ResourceCommandTier::RiskyWrite,
        qemu: Some(&[]),
        lxc: None,
        describe: "hard-resets",
        because: "it is pressing the reset button: what the VM had not written is lost",
    },
];

impl GuestAction {
    fn params_for(&self, guest: &str) -> Option<&'static [(&'static str, ValueRule)]> {
        match guest {
            "qemu" => self.qemu,
            "lxc" => self.lxc,
            _ => None,
        }
    }
}

const MIGRATE_QEMU_PARAMS: &[(&str, ValueRule)] =
    &[("target", NODE_NAME_RULE), ("online", BOOLEAN_RULE)];

const MIGRATE_LXC_PARAMS: &[(&str, ValueRule)] = &[
    ("target", NODE_NAME_RULE),
    ("online", BOOLEAN_RULE),
    ("restart", BOOLEAN_RULE),
];

/// What pvesh create may do, for refusals.
pub const PROXMOX_CREATE_PATHS_SUMMARY: &str = "pvesh create may only start, resume, reboot, shut down, stop or suspend one guest (/nodes/{node}/{qemu|lxc}/{vmid}/status/ followed by start, resume, reboot, shutdown, stop or suspend), reset one VM (/nodes/{node}/qemu/{vmid}/status/reset), migrate one guest (/nodes/{node}/{qemu|lxc}/{vmid}/migrate --target {node}), or start, restart or reload one node service (/nodes/{node}/services/{service}/ followed by start, restart or reload)";

// ---- Never -------------------------------------------------------------------

const ACCESS_REASON: &str = "everything under /access (users, groups, roles, API tokens, ACLs, two-factor, tickets and passwords) is off-limits to OneUptime AI, to read or to change";

const CONSOLE_REASON: &str = "console and terminal proxies (vncproxy, vncwebsocket, termproxy, spiceproxy, vncshell, spiceshell, mtunnel) hand out an interactive shell or screen, the Proxmox equivalent of exec, so they are never allowed";

const GUEST_EXEC_REASON: &str = "the QEMU monitor and the guest agent's exec, file and password calls run commands in, read files from or change passwords of a guest, so they are never allowed; the guest agent reads OneUptime AI may make are info, get-osinfo, get-fsinfo, network-get-interfaces, get-host-name and get-time";

const NODE_EXECUTE_REASON: &str = "/nodes/{node}/execute runs a batch of arbitrary API calls, so it is never allowed; run each read on its own";

const NODE_CONSOLE_SEGMENTS: &[&str] = &["vncshell", "spiceshell", "termproxy", "vncwebsocket"];

const GUEST_CONSOLE_SEGMENTS: &[&str] = &[
    "vncproxy",
    "vncwebsocket",
    "termproxy",
    "spiceproxy",
    "mtunnel",
    "mtunnelwebsocket",
];

const GUEST_AGENT_EXEC_SEGMENTS: &[&str] = &[
    "exec",
    "exec-status",
    "file-read",
    "file-write",
    "set-user-password",
];

const NODE_BULK_SEGMENTS: &[&str] = &["startall", "stopall", "suspendall", "migrateall"];

fn segment(segments: &[String], index: usize) -> &str {
    segments.get(index).map_or("", String::as_str)
}

/// Why a path is never allowed, whatever the command word (`describeForbiddenPath`).
fn describe_forbidden_path(segments: &[String]) -> Option<&'static str> {
    if segment(segments, 0) == "access" {
        return Some(ACCESS_REASON);
    }
    if segment(segments, 0) != "nodes" {
        return None;
    }
    let third = segment(segments, 2);
    let fifth = segment(segments, 4);
    if segments.len() == 3 && NODE_CONSOLE_SEGMENTS.contains(&third) {
        return Some(CONSOLE_REASON);
    }
    if third == "execute" {
        return Some(NODE_EXECUTE_REASON);
    }
    if !GUEST_TYPES.contains(&third) {
        return None;
    }
    if segments.len() == 5 && GUEST_CONSOLE_SEGMENTS.contains(&fifth) {
        return Some(CONSOLE_REASON);
    }
    if third == "qemu" && fifth == "monitor" {
        return Some(GUEST_EXEC_REASON);
    }
    if fifth == "agent" && GUEST_AGENT_EXEC_SEGMENTS.contains(&segment(segments, 5)) {
        return Some(GUEST_EXEC_REASON);
    }
    None
}

/// Why a create on this path is refused, when it is a well-known action with a better answer
/// than the generic list (`describeRefusedAction`).
fn describe_refused_action(segments: &[String]) -> Option<String> {
    if segment(segments, 0) != "nodes" || segments.len() < 3 {
        return None;
    }
    let third = segment(segments, 2);
    if segments.len() == 3 && third == "status" {
        return Some("rebooting or shutting down a node takes every guest on it down, so it is never allowed".to_string());
    }
    if segments.len() == 3 && NODE_BULK_SEGMENTS.contains(&third) {
        return Some(format!("/nodes/{{node}}/{third} acts on every guest on the node at once, so it is never allowed; act on one guest at a time"));
    }
    if GUEST_TYPES.contains(&third) && segment(segments, 4) == "snapshot" && segments.len() >= 5 {
        return Some("creating, rolling back or deleting snapshots is never allowed: a rollback discards everything written since the snapshot".to_string());
    }
    None
}

// ---- Analysis ----------------------------------------------------------------

struct ProxmoxWords {
    positionals: Vec<String>,
    options: Vec<(String, String)>,
    problem: Option<String>,
}

/// A word shown inside a refusal, cut so a huge argument cannot flood it (`shorten`).
fn shorten(text: &str) -> String {
    if utf16_len(text) > 80 {
        format!("{}...", utf16_prefix(text, 77))
    } else {
        text.to_string()
    }
}

/// `OPTION_NAME_REGEX`: `--output-format`, `--forceStop`, `--include-partitions`.
fn is_option_name(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Split the words after the command word into the API path and the options (`splitWords`).
/// Records the first problem and keeps going, so the path is still found.
fn split_words(words: &[String]) -> ProxmoxWords {
    let mut positionals = Vec::new();
    let mut options: Vec<(String, String)> = Vec::new();
    let mut problem: Option<String> = None;
    let note = |text: String, problem: &mut Option<String>| {
        if problem.is_none() {
            *problem = Some(text);
        }
    };
    let mut index = 0usize;
    while let Some(word) = words.get(index) {
        index += 1;
        if word == "--" {
            note(
                "pvesh commands never need \"--\": write the API path, then each option as --name value".to_string(),
                &mut problem,
            );
            continue;
        }
        if let Some(after_dashes) = word.strip_prefix("--") {
            let equals = word.find('=');
            let name = match equals {
                Some(at) => word.get(2..at).unwrap_or_default(),
                None => after_dashes,
            };
            let value = match equals {
                Some(at) => word[at + 1..].to_string(),
                None => {
                    let next = words.get(index);
                    match next {
                        Some(next) if !next.starts_with('-') => {
                            index += 1;
                            next.clone()
                        }
                        _ => {
                            let short = shorten(name);
                            note(
                                format!(
                                    "--{short} needs a value right after it (--{short} VALUE or --{short}=VALUE{}); booleans are written 0 or 1",
                                    next.map_or_else(String::new, |next| format!("; got the option \"{}\"", shorten(next)))
                                ),
                                &mut problem,
                            );
                            continue;
                        }
                    }
                }
            };
            if !is_option_name(name) {
                note(
                    format!("\"{}\" is not an option pvesh understands: options are written --name value", shorten(word)),
                    &mut problem,
                );
                continue;
            }
            if options.iter().any(|(seen, _)| seen == name) {
                note(
                    format!("--{name} is given more than once: give each option once"),
                    &mut problem,
                );
                continue;
            }
            options.push((name.to_string(), value));
            continue;
        }
        if word.starts_with('-') {
            note(
                format!("\"{}\" is not supported: pvesh options are written with two dashes and a value (--name value or --name=value), never as single-dash or combined short options", shorten(word)),
                &mut problem,
            );
            continue;
        }
        positionals.push(word.clone());
    }
    ProxmoxWords {
        positionals,
        options,
        problem,
    }
}

struct ProxmoxPath {
    path: String,
    segments: Vec<String>,
}

/// `PATH_CHARACTERS_REGEX`: letters, digits and `. _ : @ ! / -`.
fn is_path_characters(raw: &str) -> bool {
    !raw.is_empty()
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'!' | b'/' | b'-')
        })
}

/// The API path, canonical, or why it cannot be one (`readPath`).
fn read_path(raw: &str) -> Result<ProxmoxPath, String> {
    if raw.is_empty() {
        return Err("the API path is empty: name one, such as /cluster/status".to_string());
    }
    if utf16_len(raw) > MAX_PROXMOX_API_PATH_CHARS {
        return Err(format!(
            "the API path is longer than {MAX_PROXMOX_API_PATH_CHARS} characters"
        ));
    }
    if raw.contains('?') || raw.contains('&') || raw.contains('#') {
        return Err(format!("\"{}\" carries a query string: write each parameter as an option after the path instead (pvesh get /nodes/pve1/tasks --errors 1 --limit 20)", shorten(raw)));
    }
    if raw.contains('%') {
        return Err(format!(
            "\"{}\" is percent-encoded: write the path plainly (a UPID with its colons as they are)",
            shorten(raw)
        ));
    }
    if !raw.starts_with('/') {
        return Err(format!(
            "\"{}\" is not an API path: paths start with \"/\", such as /nodes/pve1/status",
            shorten(raw)
        ));
    }
    if !is_path_characters(raw) {
        return Err(format!("\"{}\" holds a character no API path OneUptime AI may read has (paths use letters, digits and . _ - : @ !)", shorten(raw)));
    }
    if raw == "/" {
        return Err(format!(
            "\"/\" is the root of the API, not a path OneUptime AI may read. {PROXMOX_READABLE_PATHS_SUMMARY}"
        ));
    }
    let trimmed = raw.strip_suffix('/').unwrap_or(raw);
    let segments: Vec<String> = trimmed
        .get(1..)
        .unwrap_or_default()
        .split('/')
        .map(str::to_string)
        .collect();
    if segments
        .iter()
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(format!(
            "\"{}\" has an empty, \".\" or \"..\" segment: write the path out plainly",
            shorten(raw)
        ));
    }
    Ok(ProxmoxPath {
        path: format!("/{}", segments.join("/")),
        segments,
    })
}

/// The read route this path is (`Ok`), or the closest one and what is wrong (`Err(Some)`), or
/// none at all (`Err(None)`) (`findReadRoute`).
fn find_read_route(segments: &[String]) -> Result<&'static ReadRoute, Option<String>> {
    let mut near_miss: Option<String> = None;
    let mut near_miss_failures = usize::MAX;
    for candidate in READ_ROUTES {
        let pattern: Vec<&str> = candidate.path[1..].split('/').collect();
        if pattern.len() != segments.len() {
            continue;
        }
        let mut literals_match = true;
        let mut failures = 0usize;
        let mut first_failure: Option<String> = None;
        for (expected, actual) in pattern.iter().zip(segments) {
            match segment_rule(expected) {
                None => {
                    if expected != actual {
                        literals_match = false;
                        break;
                    }
                }
                Some((matches, description)) => {
                    if !matches(actual) {
                        failures += 1;
                        if first_failure.is_none() {
                            first_failure = Some(format!(
                                "\"{}\" in {} must be {description}",
                                shorten(actual),
                                candidate.path
                            ));
                        }
                    }
                }
            }
        }
        if !literals_match {
            continue;
        }
        if failures == 0 {
            return Ok(candidate);
        }
        if failures < near_miss_failures {
            near_miss_failures = failures;
            near_miss = first_failure;
        }
    }
    Err(near_miss)
}

struct CheckedOptions {
    params: Vec<(String, String)>,
    output_format: Option<ProxmoxOutputFormat>,
}

fn list_options(allowed: &[(&str, ValueRule)]) -> String {
    if allowed.is_empty() {
        return format!("it takes no options besides --{PROXMOX_OUTPUT_FORMAT_OPTION}");
    }
    format!(
        "its options are {} and --{PROXMOX_OUTPUT_FORMAT_OPTION}",
        allowed
            .iter()
            .map(|(name, _)| format!("--{name}"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Check every option against the ones `place` takes, and the required ones against those given
/// (`checkOptions`).
fn check_options(
    options: &[(String, String)],
    allowed: &[(&str, ValueRule)],
    required: &[&str],
    place: &str,
) -> Result<CheckedOptions, String> {
    let mut params: Vec<(String, String)> = Vec::new();
    let mut output_format = None;
    for (name, value) in options {
        if name == PROXMOX_OUTPUT_FORMAT_OPTION {
            let Some((_, format)) = ProxmoxOutputFormat::ALL
                .iter()
                .find(|(spelling, _)| spelling == value)
            else {
                return Err(format!(
                    "--{PROXMOX_OUTPUT_FORMAT_OPTION} must be one of json, json-pretty, text (got \"{}\")",
                    shorten(value)
                ));
            };
            output_format = Some(*format);
            continue;
        }
        let Some((_, rule)) = allowed
            .iter()
            .find(|(allowed_name, _)| allowed_name == name)
        else {
            return Err(format!(
                "--{name} is not an option OneUptime AI may pass to {place}: {}",
                list_options(allowed)
            ));
        };
        if !rule.accepts(value) {
            return Err(format!(
                "--{name} on {place} must be {} (got \"{}\")",
                rule.expected,
                shorten(value)
            ));
        }
        params.push((name.clone(), value.clone()));
    }
    for name in required {
        if !params.iter().any(|(given, _)| given == name) {
            let expected = allowed
                .iter()
                .find(|(allowed_name, _)| allowed_name == name)
                .map_or_else(String::new, |(_, rule)| format!(" ({})", rule.expected));
            return Err(format!("{place} needs --{name}{expected}"));
        }
    }
    Ok(CheckedOptions {
        params,
        output_format,
    })
}

struct Allowance {
    tier: ResourceCommandTier,
    reason: String,
    verb: String,
    targets: Vec<String>,
    requires_human: bool,
    request: ProxmoxApiRequest,
}

const WHAT_IS_ALLOWED: &str =
    "read with pvesh get <path> (or pvesh ls <path>) and act with pvesh create <path>";

fn refused_command(command: &str) -> Option<String> {
    Some(match command {
        "set" => format!("pvesh set changes configuration (an HTTP PUT), which OneUptime AI never does; {PROXMOX_CREATE_PATHS_SUMMARY}"),
        "delete" => format!("pvesh delete removes objects (an HTTP DELETE), which OneUptime AI never does; {PROXMOX_CREATE_PATHS_SUMMARY}"),
        "usage" | "help" => format!("pvesh {command} is not available: the agent calls the Proxmox VE API directly, and only the paths it allows. {PROXMOX_READABLE_PATHS_SUMMARY}"),
        _ => return None,
    })
}

fn guest_noun(guest: &str, vmid: &str) -> String {
    if guest == "lxc" {
        format!("container {vmid}")
    } else {
        format!("VM {vmid}")
    }
}

/// The whole judgement of one argv (program included): what it may do, or why it may not
/// (`analyzeProxmoxArgv`). Both [`ProxmoxCommandPolicy`] and [`parse_proxmox_command`] are
/// views of this, so the request the agent sends is exactly what was tiered.
fn analyze_proxmox_argv(argv: &[String]) -> Result<Allowance, String> {
    if argv.is_empty() {
        return Err("Empty command.".to_string());
    }
    if argv.len() > MAX_RESOURCE_COMMAND_TOKENS {
        return Err(format!(
            "A command may have at most {MAX_RESOURCE_COMMAND_TOKENS} words."
        ));
    }
    if argv.iter().map(|word| utf16_len(word)).sum::<usize>() > MAX_COMMAND_LENGTH_CHARS {
        return Err(format!(
            "Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."
        ));
    }
    if argv
        .iter()
        .any(|word| word.contains('\n') || word.contains('\r') || word.contains('\0'))
    {
        return Err(
            "A command must be a single line: no word may hold a newline or a NUL character."
                .to_string(),
        );
    }
    if argv.first().map(String::as_str) != Some(PVESH_PROGRAM) {
        return Err(format!(
            "a Proxmox command starts with \"{PVESH_PROGRAM}\": {WHAT_IS_ALLOWED}"
        ));
    }
    let command = argv.get(1).map_or("", String::as_str);
    if command.is_empty() {
        return Err(format!(
            "name what pvesh should do: {WHAT_IS_ALLOWED}, such as pvesh get /cluster/status"
        ));
    }
    if command.starts_with('-') {
        return Err("the pvesh command (get, ls or create) comes right after pvesh, before any option: pvesh reads its first word as the command".to_string());
    }
    if let Some(refusal) = refused_command(command) {
        return Err(refusal);
    }
    let is_read = matches!(command, "get" | "ls");
    if !is_read && command != "create" {
        return Err(format!(
            "\"{}\" is not a pvesh command OneUptime AI may run: {WHAT_IS_ALLOWED}",
            shorten(command)
        ));
    }
    let words = split_words(argv.get(2..).unwrap_or_default());
    let Some(raw_path) = words.positionals.first() else {
        return Err(words.problem.unwrap_or_else(|| {
            format!(
                "name the API path after pvesh {command}, such as pvesh {command} {}",
                if is_read {
                    "/cluster/status"
                } else {
                    "/nodes/pve1/qemu/101/status/start"
                }
            )
        }));
    };
    let path = match read_path(raw_path) {
        Ok(path) => path,
        Err(problem) => return Err(words.problem.unwrap_or(problem)),
    };
    if let Some(forbidden) = describe_forbidden_path(&path.segments) {
        return Err(forbidden.to_string());
    }
    if let Some(problem) = words.problem {
        return Err(problem);
    }
    if let Some(second) = words.positionals.get(1) {
        return Err(format!(
            "pvesh takes exactly one API path, but \"{}\" follows it: write options as --name value",
            shorten(second)
        ));
    }
    if is_read {
        analyze_read(command, &path, &words.options)
    } else {
        analyze_create(&path, &words.options)
    }
}

fn analyze_read(
    command: &str,
    path: &ProxmoxPath,
    options: &[(String, String)],
) -> Result<Allowance, String> {
    let found = match find_read_route(&path.segments) {
        Ok(found) => found,
        Err(Some(near_miss)) => return Err(near_miss),
        Err(None) => {
            if is_create_shape(&path.segments) {
                return Err(format!("{} is an action for pvesh create, not something to read: a guest's state is at /nodes/{{node}}/{{qemu|lxc}}/{{vmid}}/status/current and a node service's at /nodes/{{node}}/services/{{service}}/state. {PROXMOX_READABLE_PATHS_SUMMARY}", path.path));
            }
            return Err(format!(
                "{} is not a path OneUptime AI may read. {PROXMOX_READABLE_PATHS_SUMMARY}",
                path.path
            ));
        }
    };
    let checked = check_options(
        options,
        found.params,
        found.required,
        &format!("pvesh {command} {}", found.path),
    )?;
    Ok(Allowance {
        tier: ResourceCommandTier::Read,
        reason: format!(
            "reads {} from the Proxmox VE API and changes nothing{}",
            path.path,
            if found.redacted {
                "; passwords and keys in it are redacted before anyone sees the output"
            } else {
                ""
            }
        ),
        verb: command.to_string(),
        targets: Vec::new(),
        requires_human: false,
        request: ProxmoxApiRequest {
            method: ProxmoxApiMethod::Get,
            path: path.path.clone(),
            params: checked.params,
            output_format: checked.output_format,
        },
    })
}

/// Does this path have the shape of an action pvesh create may take?
fn is_create_shape(segments: &[String]) -> bool {
    if segment(segments, 0) != "nodes" {
        return false;
    }
    match segments.len() {
        6 => GUEST_TYPES.contains(&segment(segments, 2)) && segment(segments, 4) == "status",
        5 => {
            (GUEST_TYPES.contains(&segment(segments, 2)) && segment(segments, 4) == "migrate")
                || segment(segments, 2) == "services"
        }
        _ => false,
    }
}

/// A write names its node: a malformed name, or `localhost`, is refused.
fn describe_write_node_problem(node: &str, place: &str) -> Option<String> {
    if !is_node_name(node) {
        return Some(format!(
            "\"{}\" in {place} must be a node name such as pve1",
            shorten(node)
        ));
    }
    if node.to_lowercase() == "localhost" {
        return Some(format!("a change must name its node, not \"{node}\" (which is whichever node the agent's API endpoint is): read /nodes, then write /nodes/<name>/..."));
    }
    None
}

fn analyze_create(path: &ProxmoxPath, options: &[(String, String)]) -> Result<Allowance, String> {
    let segments = &path.segments;
    if let Some(refused) = describe_refused_action(segments) {
        return Err(refused);
    }
    let node = segment(segments, 1);
    let third = segment(segments, 2);
    if segment(segments, 0) == "nodes"
        && segments.len() == 6
        && GUEST_TYPES.contains(&third)
        && segment(segments, 4) == "status"
    {
        return analyze_guest_status(
            path,
            node,
            third,
            segment(segments, 3),
            segment(segments, 5),
            options,
        );
    }
    if segment(segments, 0) == "nodes"
        && segments.len() == 5
        && GUEST_TYPES.contains(&third)
        && segment(segments, 4) == "migrate"
    {
        return analyze_migrate(path, node, third, segment(segments, 3), options);
    }
    if segment(segments, 0) == "nodes" && segments.len() == 5 && third == "services" {
        return analyze_service(
            path,
            node,
            segment(segments, 3),
            segment(segments, 4),
            options,
        );
    }
    if find_read_route(segments).is_ok() {
        return Err(format!(
            "{} is a path to read (pvesh get {}), not an action; {PROXMOX_CREATE_PATHS_SUMMARY}",
            path.path, path.path
        ));
    }
    Err(format!(
        "pvesh create {} is not allowed; {PROXMOX_CREATE_PATHS_SUMMARY}",
        path.path
    ))
}

const VMID_SEGMENT_EXPECTED: &str = "a guest id (VMID) such as 101, without leading zeros";

fn analyze_guest_status(
    path: &ProxmoxPath,
    node: &str,
    guest: &str,
    vmid: &str,
    action: &str,
    options: &[(String, String)],
) -> Result<Allowance, String> {
    let template = format!("/nodes/{{node}}/{guest}/{{vmid}}/status/{action}");
    if let Some(problem) = describe_write_node_problem(node, &template) {
        return Err(problem);
    }
    if !is_vmid(vmid) {
        return Err(format!(
            "\"{}\" in {template} must be {VMID_SEGMENT_EXPECTED}",
            shorten(vmid)
        ));
    }
    let known = GUEST_STATUS_ACTIONS
        .iter()
        .find(|candidate| candidate.name == action);
    let Some((known, allowed)) =
        known.and_then(|known| known.params_for(guest).map(|allowed| (known, allowed)))
    else {
        let actions: Vec<&str> = GUEST_STATUS_ACTIONS
            .iter()
            .filter(|candidate| candidate.params_for(guest).is_some())
            .map(|candidate| candidate.name)
            .collect();
        return Err(format!(
            "\"{}\" is not a {} status action OneUptime AI may take: it may {} one (/nodes/{{node}}/{guest}/{{vmid}}/status/<action>){}",
            shorten(action),
            if guest == "lxc" { "container" } else { "VM" },
            actions.join(", "),
            if guest == "lxc" && action == "reset" {
                "; containers have no reset, reboot one instead"
            } else {
                ""
            }
        ));
    };
    let checked = check_options(options, allowed, &[], &format!("pvesh create {template}"))?;
    Ok(Allowance {
        tier: known.tier,
        reason: format!(
            "{} {} on node {node}: {}",
            known.describe,
            guest_noun(guest, vmid),
            known.because
        ),
        verb: format!("{guest} {action}"),
        targets: vec![vmid.to_string()],
        requires_human: false,
        request: ProxmoxApiRequest {
            method: ProxmoxApiMethod::Post,
            path: path.path.clone(),
            params: checked.params,
            output_format: checked.output_format,
        },
    })
}

fn analyze_migrate(
    path: &ProxmoxPath,
    node: &str,
    guest: &str,
    vmid: &str,
    options: &[(String, String)],
) -> Result<Allowance, String> {
    let template = format!("/nodes/{{node}}/{guest}/{{vmid}}/migrate");
    if let Some(problem) = describe_write_node_problem(node, &template) {
        return Err(problem);
    }
    if !is_vmid(vmid) {
        return Err(format!(
            "\"{}\" in {template} must be {VMID_SEGMENT_EXPECTED}",
            shorten(vmid)
        ));
    }
    let allowed = if guest == "lxc" {
        MIGRATE_LXC_PARAMS
    } else {
        MIGRATE_QEMU_PARAMS
    };
    let checked = check_options(
        options,
        allowed,
        &["target"],
        &format!("pvesh create {template}"),
    )?;
    let target = checked
        .params
        .iter()
        .find(|(name, _)| name == "target")
        .map_or("", |(_, value)| value.as_str())
        .to_string();
    if target.to_lowercase() == "localhost" {
        return Err(format!(
            "--target must name the node to move to, not \"{target}\": read /nodes for the node names"
        ));
    }
    if target.to_lowercase() == node.to_lowercase() {
        return Err(format!(
            "{} is already on node {node}: --target must name a different node",
            guest_noun(guest, vmid)
        ));
    }
    Ok(Allowance {
        tier: ResourceCommandTier::RiskyWrite,
        reason: format!(
            "moves {} from node {node} to node {target}: it loads another node and, unless it moves online, stops the guest while it moves, so a human always decides",
            guest_noun(guest, vmid)
        ),
        verb: format!("{guest} migrate"),
        targets: vec![vmid.to_string()],
        requires_human: true,
        request: ProxmoxApiRequest {
            method: ProxmoxApiMethod::Post,
            path: path.path.clone(),
            params: checked.params,
            output_format: checked.output_format,
        },
    })
}

fn analyze_service(
    path: &ProxmoxPath,
    node: &str,
    service: &str,
    action: &str,
    options: &[(String, String)],
) -> Result<Allowance, String> {
    let template = format!("/nodes/{{node}}/services/{{service}}/{action}");
    if let Some(problem) = describe_write_node_problem(node, &template) {
        return Err(problem);
    }
    if action == "stop" {
        return Err("stopping a node service is never allowed: it stays down until someone starts it. Restart or reload it instead (/nodes/{node}/services/{service}/restart)".to_string());
    }
    if !SERVICE_ACTIONS.contains(&action) {
        return Err(format!(
            "\"{}\" is not a service action OneUptime AI may take: it may {} a node service (/nodes/{{node}}/services/{{service}}/<action>)",
            shorten(action),
            SERVICE_ACTIONS.join(", ")
        ));
    }
    let is_critical = PROXMOX_CLUSTER_CRITICAL_SERVICES.contains(&service);
    if !is_critical && !PROXMOX_RESTARTABLE_SERVICES.contains(&service) {
        return Err(format!(
            "\"{}\" is not a node service OneUptime AI may {action}: it may start, restart or reload {}",
            shorten(service),
            PROXMOX_RESTARTABLE_SERVICES
                .iter()
                .chain(PROXMOX_CLUSTER_CRITICAL_SERVICES)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let checked = check_options(options, &[], &[], &format!("pvesh create {template}"))?;
    let reason = if is_critical {
        format!(
            "{action}s {service} on node {node}: {}, and a restart that goes wrong can take the node out of the cluster, so a human always decides",
            if service == "corosync" {
                "corosync carries cluster membership and quorum"
            } else {
                "pve-cluster serves /etc/pve, the configuration every node shares"
            }
        )
    } else {
        format!(
            "{action}s the {service} service on node {node}: what it serves pauses while it {}",
            if action == "reload" {
                "reloads"
            } else {
                "restarts"
            }
        )
    };
    Ok(Allowance {
        tier: ResourceCommandTier::RiskyWrite,
        reason,
        verb: format!("service {action}"),
        targets: vec![format!("{node}/{service}")],
        requires_human: is_critical,
        request: ProxmoxApiRequest {
            method: ProxmoxApiMethod::Post,
            path: path.path.clone(),
            params: checked.params,
            output_format: checked.output_format,
        },
    })
}

/// The Proxmox VE API request a pvesh command becomes (program included in argv), or the
/// policy's reason it may not run (`parseProxmoxCommand`). The agent's executor calls this on
/// the argv it received after the policy passed it, and sends exactly the request it returns.
pub fn parse_proxmox_command(argv: &[String]) -> Result<ProxmoxApiRequest, String> {
    analyze_proxmox_argv(argv).map(|allowance| allowance.request)
}

/// The pvesh policy (`ProxmoxCommandPolicy`).
#[derive(Debug, Clone, Copy)]
pub struct ProxmoxCommandPolicy;

/// The one pvesh policy Proxmox clusters are routed to.
pub static PROXMOX_COMMAND_POLICY: ProxmoxCommandPolicy = ProxmoxCommandPolicy;

impl ResourceToolPolicy for ProxmoxCommandPolicy {
    fn name(&self) -> &'static str {
        "pvesh"
    }

    fn programs(&self) -> &'static [&'static str] {
        &[PVESH_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        [
            "- `pvesh get <path> [--name value]...` (or `pvesh ls <path>`) reads the Proxmox VE API; options are `--name value` or `--name=value`, booleans 0 or 1, and `--output-format json|json-pretty|text` picks the output. No query strings (`?a=b`); one path per command.",
            "- Cluster: `pvesh get /version`, `/cluster/status`, `/cluster/resources [--type vm|storage|node|sdn]`, `/cluster/ha/status/current`, `/cluster/ha/resources [--type vm|ct]`, `/cluster/log [--max N]`, `/cluster/tasks`, `/cluster/replication`, `/cluster/backup`, `/pools`, `/storage`, `/nodes`.",
            "- A node: `/nodes/{node}/status`, `/version`, `/services`, `/services/{service}/state`, `/storage [--content images] [--enabled 1]`, `/storage/{storage}/status`, `/disks/list`, `/disks/smart --disk /dev/sda`, `/network`, `/netstat`, `/replication [--guest VMID]`, `/apt/update`, `/ceph/status`, `/rrddata --timeframe hour|day|week [--cf AVERAGE|MAX]`.",
            "- Tasks and logs: `/nodes/{node}/tasks [--errors 1] [--limit N] [--vmid VMID] [--source archive|active|all] [--typefilter TYPE] [--userfilter USER] [--start N] [--since EPOCH] [--until EPOCH]`, `/nodes/{node}/tasks/{upid}/status`, `/nodes/{node}/tasks/{upid}/log [--limit N] [--start N]`, `/nodes/{node}/syslog [--limit N] [--start N] [--since 'YYYY-MM-DD HH:MM'] [--until ...] [--service UNIT]`, `/nodes/{node}/journal [--lastentries N] [--since EPOCH] [--until EPOCH]`.",
            "- Guests ({type} is qemu for VMs, lxc for containers; {vmid} like 101): `/nodes/{node}/qemu [--full 1]`, `/nodes/{node}/lxc`, `/nodes/{node}/{type}/{vmid}/status/current`, `/config [--current 1]` (secrets redacted), `/pending`, `/snapshot`, `/rrddata --timeframe hour|day|week`; QEMU guest agent: `/nodes/{node}/qemu/{vmid}/agent/info|get-osinfo|get-fsinfo|network-get-interfaces|get-host-name|get-time`.",
            "- Never: anything under /access (users, API tokens, ACLs), consoles (vncproxy, termproxy, spiceproxy), the QEMU monitor, guest-agent exec or file access, `pvesh set`, `pvesh delete`, `pvesh usage`.",
        ]
        .join("\n")
    }

    fn write_command_guide(&self) -> String {
        [
            "- `pvesh create <path> [--name value]...` is one POST to the Proxmox VE API. {type} is qemu (VM) or lxc (container), {vmid} the guest id; always name the node (read /nodes; never localhost).",
            "- Safe (runs unattended in Automatic mode): `pvesh create /nodes/{node}/{type}/{vmid}/status/start`, `/status/resume`, `/status/reboot` (`--timeout N` on a qemu start and on reboots).",
            "- Riskier (needs approval unless allowlisted or approvals are bypassed): `/nodes/{node}/{type}/{vmid}/status/shutdown [--timeout N] [--forceStop 0]`, `/status/stop`, `/status/suspend`, `/nodes/{node}/qemu/{vmid}/status/reset`; `pvesh create /nodes/{node}/services/{service}/start|restart|reload` for pveproxy, pvedaemon, pvestatd, pve-ha-lrm, pve-ha-crm, spiceproxy, pvescheduler, pve-firewall, chrony, cron, postfix.",
            "- Always asks a human: `pvesh create /nodes/{node}/{type}/{vmid}/migrate --target {othernode} [--online 0|1]` (`--restart 0|1` for lxc), and starting, restarting or reloading corosync or pve-cluster.",
            "- Never: `pvesh set` (configuration), `pvesh delete`, stopping a node service, node reboot or shutdown, startall/stopall/migrateall, snapshots, anything under /access, consoles, guest-agent exec.",
        ]
        .join("\n")
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        match analyze_proxmox_argv(argv) {
            Err(reason) => denied_result(argv, reason),
            Ok(allowance) => ResourceCommandPolicyResult {
                tier: allowance.tier,
                reason: allowance.reason,
                program: PVESH_PROGRAM.to_string(),
                args: argv.get(1..).unwrap_or_default().to_vec(),
                verb: allowance.verb,
                display_command: render_resource_display_command(argv),
                targets: allowance.targets,
                requires_human: allowance.requires_human,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn proxmox_policy_bounds_upid_and_route_helpers() {
        assert_eq!(
            PROXMOX_COMMAND_POLICY.evaluate_argv(&[]).tier,
            ResourceCommandTier::Denied
        );
        let too_many: Vec<String> = std::iter::once("pvesh".to_string())
            .chain((0..=MAX_RESOURCE_COMMAND_TOKENS).map(|_| "a".to_string()))
            .collect();
        assert_eq!(
            PROXMOX_COMMAND_POLICY.evaluate_argv(&too_many).tier,
            ResourceCommandTier::Denied
        );
        let too_long = vec![
            "pvesh".to_string(),
            "a".repeat(MAX_COMMAND_LENGTH_CHARS + 1),
        ];
        assert_eq!(
            PROXMOX_COMMAND_POLICY.evaluate_argv(&too_long).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            PROXMOX_COMMAND_POLICY
                .evaluate_argv(&s(&["pvesh", "get\n/version"]))
                .tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            PROXMOX_COMMAND_POLICY
                .evaluate_argv(&s(&["qm", "list"]))
                .tier,
            ResourceCommandTier::Denied
        );

        assert!(is_upid(
            "UPID:pve1:00001A2B:00123456:65ABCDEF:qmstart:100:root@pam:"
        ));
        assert!(!is_upid(
            "UPID:pve1:bad:00123456:65ABCDEF:qmstart:100:root@pam:"
        ));
        let rt = route("/version", &[]);
        assert_eq!(rt.path, "/version");
        let rule = one_of("yes or no", &["yes", "no"]);
        assert_eq!(rule.expected, "yes or no");

        let parsed = parse_proxmox_command(&s(&["pvesh", "get", "/version"]));
        assert!(parsed.is_ok());
        assert!(parse_proxmox_command(&s(&["pvesh", "delete", "/nodes/pve1"])).is_err());
        assert!(parse_proxmox_command(&s(&[
            "pvesh",
            "get",
            "/nodes/pve1/tasks/UPID:pve1:00001A2B:00123456:65ABCDEF:qmstart:100:root@pam:/status"
        ]))
        .is_ok());
        assert!(shorten(&"x".repeat(100)).ends_with("..."));
        let too_long_path = format!("/nodes/{}", "a".repeat(MAX_PROXMOX_API_PATH_CHARS + 5));
        assert!(parse_proxmox_command(&s(&["pvesh", "get", &too_long_path])).is_err());
    }
}
