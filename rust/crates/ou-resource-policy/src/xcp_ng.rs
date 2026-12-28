//! The xo-cli command policy (Node's `XcpNgCommandPolicy.ts`): what OneUptime AI may ask the
//! XCP-ng AI agent to do on an XCP-ng pool, through the Xen Orchestra that manages it.
//!
//! There is no xo-cli binary in the agent. A command is written in the grammar of xo-cli's REST
//! mode:
//!
//! ```text
//! xo-cli rest get <path> [name=value]...
//! xo-cli rest post <path>/actions/<action> [name=value]...
//! ```
//!
//! and the agent turns it into ONE call to Xen Orchestra's REST API
//! (`https://<Xen Orchestra>/rest/v0<path>`): get is a GET with its parameters as the query
//! string, post is a POST with them as a JSON body. [`parse_xcp_ng_command`] is that translation,
//! and it is the SAME analysis this policy tiers: it only ever returns a request for a command
//! the policy does not deny, so no second reading of the words can differ from the one that was
//! judged. Every path is built from validated segments alone (letters, digits, `-`, `_` and `.`,
//! never empty, `.` or `..`), every id is checked against its collection's id shape.
//!
//! Reads are an ALLOWLIST of path shapes over the pool's own objects and Xen Orchestra's records
//! of the pool's work; Xen Orchestra's users, groups, roles, tokens, servers, plugins, proxies and
//! backup repositories, downloads and the event stream are Denied. post is Denied except:
//! SafeWrite `vms/<uuid>/actions/{start|resume|unpause}`, `pbds/<uuid>/actions/plug`,
//! `schedules/<uuid>/actions/run`; RiskyWrite `vms/<uuid>/actions/{clean_reboot|hard_reboot|
//! clean_shutdown|hard_shutdown|suspend|pause|snapshot}`, `hosts/<uuid>/actions/enable`;
//! RiskyWrite that always asks a person `vms/<uuid>/actions/migrate hostId=<uuid>` and
//! `hosts/<uuid>/actions/restart_toolstack`.

use crate::core::{
    denied_result, glob_matches_target, js_trim, render_resource_display_command, utf16_len,
    ResourceCommandPolicyResult, MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;
use crate::xcp_ng_filter::{
    describe_xen_orchestra_filter_problem, parse_xen_orchestra_filter, shorten,
};

pub const XO_CLI_PROGRAM: &str = "xo-cli";

/// xo-cli's subcommand for Xen Orchestra's REST API.
pub const XO_CLI_REST_COMMAND: &str = "rest";

/// Where Xen Orchestra serves its REST API.
pub const XO_REST_API_BASE_PATH: &str = "/rest/v0";

/// The longest path this policy reads.
pub const MAX_XO_API_PATH_CHARS: usize = 300;

/// The most fields one read names, and how long each may be.
pub const MAX_XO_FIELDS: usize = 40;
pub const MAX_XO_FIELD_CHARS: usize = 64;

/// The most objects one read lists.
pub const MAX_XO_LIMIT: u64 = 5000;

/// The longest snapshot name.
pub const MAX_XO_SNAPSHOT_NAME_CHARS: usize = 128;

/// The collections of a pool's own objects (XAPI's), which carry `$pool`.
pub const XO_POOL_COLLECTIONS: &[&str] = &[
    "pools",
    "hosts",
    "vms",
    "vm-controllers",
    "vm-snapshots",
    "vm-templates",
    "srs",
    "pbds",
    "vdis",
    "vdi-snapshots",
    "vbds",
    "vifs",
    "pifs",
    "networks",
    "alarms",
    "messages",
];

/// Xen Orchestra's own records of the pool's work.
pub const XO_OWN_COLLECTIONS: &[&str] = &[
    "tasks",
    "backup-jobs",
    "backup-logs",
    "restore-logs",
    "schedules",
];

/// The kinds of object a change targets, as `<kind>/<uuid>`.
pub const XCP_NG_TARGET_KINDS: &[&str] = &["vm", "pbd", "host", "schedule"];

/// A method Xen Orchestra's REST API is called with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XenOrchestraApiMethod {
    Get,
    Post,
}

/// How the agent keeps a read to its own pool (`XenOrchestraPoolScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XenOrchestraPoolScope {
    /// A list of the pool's objects: `$pool:<pool>` is added to the filter.
    Collection,
    /// One object of the pool's (or what belongs to one): it must be the agent's pool's.
    Object { collection: String, id: String },
    /// Xen Orchestra's own records.
    None,
}

/// A value a state check compares a property with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XenOrchestraStateValue {
    Text(&'static str),
    Flag(bool),
}

/// The state an object is in when a change has nothing left to do, or must be in for it to make
/// sense (`XenOrchestraStateCheck`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XenOrchestraStateCheck {
    pub property: &'static str,
    pub values: &'static [XenOrchestraStateValue],
}

/// What a change acts on, for the agent's checks before it sends it (`XenOrchestraChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XenOrchestraChange {
    /// `vms`, `pbds`, `hosts` or `schedules`.
    pub collection: String,
    pub id: String,
    pub action: String,
    /// The object must be in the agent's pool (a schedule is Xen Orchestra's).
    pub must_be_in_pool: bool,
    /// Another host the change involves: a migration's destination.
    pub destination_host_id: Option<String>,
    pub already_when: Option<XenOrchestraStateCheck>,
    pub requires: Option<XenOrchestraStateCheck>,
    /// The privileges the fix token's user needs (Xen Orchestra's RBAC).
    pub privileges: Vec<&'static str>,
}

/// The HTTPS call an xo-cli command becomes, built only for a command the policy does not deny
/// (`XenOrchestraApiRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XenOrchestraApiRequest {
    pub method: XenOrchestraApiMethod,
    /// The canonical path under `/rest/v0`: starts with "/", no trailing "/", every segment
    /// validated, so nothing in it needs encoding.
    pub path: String,
    /// A GET's parameters, the query string, exactly as validated, in the order given.
    pub query: Vec<(String, String)>,
    /// A POST's parameters, its JSON body (strings, as xo-cli sends them).
    pub body: Option<Vec<(String, String)>>,
    pub scope: XenOrchestraPoolScope,
    /// What a POST changes; `None` for a read.
    pub change: Option<XenOrchestraChange>,
}

// ---- Values ---------------------------------------------------------------------------------

/// How a parameter's value is checked (`XoValueRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum XoValueRule {
    Integer { min: u64, max: u64 },
    Granularity,
    Uuid,
    Fields,
    SnapshotName,
    Filter,
}

const GRANULARITIES: &[&str] = &["seconds", "minutes", "hours", "days"];

fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length
                    && group
                        .chars()
                        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
            })
}

fn is_uuid_any_case(text: &str) -> bool {
    is_uuid(&text.to_ascii_lowercase()) && text.is_ascii()
}

/// `^(?:0|[1-9][0-9]{0,9})$`.
fn read_decimal(text: &str) -> Option<u64> {
    let is_one = text == "0"
        || ((1..=10).contains(&text.len())
            && text.bytes().all(|byte| byte.is_ascii_digit())
            && !text.starts_with('0'));
    if is_one {
        text.parse().ok()
    } else {
        None
    }
}

/// `FIELD_REGEX`: `^[$A-Za-z_][$A-Za-z0-9_-]*(?:\.[$A-Za-z0-9_-]+)*$`.
fn is_field(text: &str) -> bool {
    let mut parts = text.split('.');
    let first = parts.next().unwrap_or_default();
    let body = |c: char| c.is_ascii_alphanumeric() || matches!(c, '$' | '_' | '-');
    first.starts_with(|c: char| c.is_ascii_alphabetic() || c == '$' || c == '_')
        && first.chars().all(body)
        && parts.all(|part| !part.is_empty() && part.chars().all(body))
}

impl XoValueRule {
    /// What a valid value looks like, for refusals (`expected`).
    fn expected(self) -> String {
        match self {
            XoValueRule::Integer { min, max } => format!("a whole number from {min} to {max}"),
            XoValueRule::Granularity => format!("one of {}", GRANULARITIES.join(", ")),
            XoValueRule::Uuid => "a UUID in lower case, as Xen Orchestra shows it".to_string(),
            XoValueRule::Fields => "a comma-separated list of property names (fields=name_label,power_state), or * for whole objects".to_string(),
            XoValueRule::SnapshotName => format!("a name of 1 to {MAX_XO_SNAPSHOT_NAME_CHARS} characters"),
            XoValueRule::Filter => "a filter in Xen Orchestra's syntax on named properties, such as power_state:Halted, !attached? or |(status:failure status:interrupted)".to_string(),
        }
    }

    /// The problem `check` returns is a sentence of its own, not what the value must be.
    fn explains_itself(self) -> bool {
        self == XoValueRule::Filter
    }

    /// `None` when the value is valid, else why not (`check`).
    fn check(self, value: &str) -> Option<String> {
        match self {
            XoValueRule::Integer { min, max } => match read_decimal(value) {
                Some(number) if number >= min && number <= max => None,
                _ => Some(self.expected()),
            },
            XoValueRule::Granularity => (!GRANULARITIES.contains(&value)).then(|| self.expected()),
            XoValueRule::Uuid => {
                if is_uuid(value) {
                    None
                } else if is_uuid_any_case(value) {
                    Some(
                        "a UUID in lower case, as Xen Orchestra shows it (write it in lower case)"
                            .to_string(),
                    )
                } else {
                    Some("a UUID in lower case, as Xen Orchestra shows it".to_string())
                }
            }
            XoValueRule::Fields => {
                if value == "*" {
                    return None;
                }
                let fields: Vec<&str> = value.split(',').collect();
                if fields.len() > MAX_XO_FIELDS {
                    return Some(format!("at most {MAX_XO_FIELDS} property names"));
                }
                for field in fields {
                    if field.is_empty() {
                        return Some("a comma-separated list of property names with no empty one (fields=name_label,power_state)".to_string());
                    }
                    if utf16_len(field) > MAX_XO_FIELD_CHARS {
                        return Some(format!(
                            "property names of at most {MAX_XO_FIELD_CHARS} characters"
                        ));
                    }
                    if !is_field(field) {
                        return Some(format!(
                            "property names of letters, digits, \"_\", \"-\" and \"$\", dotted for a property inside another (memory.size); \"{}\" is not one",
                            shorten(field)
                        ));
                    }
                    if field
                        .split('.')
                        .any(|segment| matches!(segment, "__proto__" | "prototype" | "constructor"))
                    {
                        return Some(format!(
                            "property names of the objects themselves; \"{}\" is not one",
                            shorten(field)
                        ));
                    }
                }
                None
            }
            XoValueRule::SnapshotName => {
                let length = utf16_len(value);
                (length == 0
                    || length > MAX_XO_SNAPSHOT_NAME_CHARS
                    || value.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f))
                .then(|| {
                    format!(
                        "a name of 1 to {MAX_XO_SNAPSHOT_NAME_CHARS} characters with no control character"
                    )
                })
            }
            XoValueRule::Filter => match parse_xen_orchestra_filter(value) {
                Err(problem) => Some(problem),
                Ok(node) => describe_xen_orchestra_filter_problem(&node, None),
            },
        }
    }
}

const LIMIT_RULE: XoValueRule = XoValueRule::Integer {
    min: 1,
    max: MAX_XO_LIMIT,
};

/// What every list of objects takes (`COLLECTION_PARAMS`), in Node's order.
const COLLECTION_PARAMS: &[(&str, XoValueRule)] = &[
    ("fields", XoValueRule::Fields),
    ("filter", XoValueRule::Filter),
    ("limit", LIMIT_RULE),
];

const NO_PARAMS: &[(&str, XoValueRule)] = &[];

const STATS_PARAMS: &[(&str, XoValueRule)] = &[("granularity", XoValueRule::Granularity)];

// ---- Reads ----------------------------------------------------------------------------------

const OBJECT_ACTIVITY_COLLECTIONS: &[&str] = &[
    "pools",
    "hosts",
    "vms",
    "vm-controllers",
    "vm-snapshots",
    "vm-templates",
    "srs",
    "vdis",
    "networks",
    "pifs",
    "vbds",
    "vifs",
];

/// The parameters a path takes, each with its rule.
type ParamRules = &'static [(&'static str, XoValueRule)];

/// What may be read of one object, at `<collection>/<uuid>/<this>` (`SUB_READS`): its parameters
/// and the collections whose objects have it.
fn sub_read(name: &str) -> Option<(ParamRules, &'static [&'static str])> {
    match name {
        "alarms" | "messages" | "tasks" => Some((COLLECTION_PARAMS, OBJECT_ACTIVITY_COLLECTIONS)),
        "vdis" => Some((
            COLLECTION_PARAMS,
            &["vms", "vm-controllers", "vm-snapshots", "vm-templates"],
        )),
        "backup-jobs" => Some((COLLECTION_PARAMS, &["vms"])),
        "stats" => Some((STATS_PARAMS, &["pools", "hosts", "vms"])),
        "dashboard" => Some((NO_PARAMS, &["pools", "vms"])),
        "missing_patches" => Some((NO_PARAMS, &["pools", "hosts"])),
        _ => None,
    }
}

/// How a collection's ids are written (`ID_RULES`): whether this is one, and what one looks like.
fn id_rule_of(collection: &str) -> (fn(&str) -> bool, &'static str, bool) {
    // TASK_ID_REGEX: /^[0-9a-z]{6,24}$/; LOG_ID_REGEX: /^[0-9]{10,16}$/
    fn task(text: &str) -> bool {
        (6..=24).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
    }
    fn log(text: &str) -> bool {
        (10..=16).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    }
    match collection {
        "tasks" => (
            task,
            "a task id as Xen Orchestra lists it, such as 0mdd1basu",
            false,
        ),
        "backup-logs" => (
            log,
            "a backup log id as Xen Orchestra lists it, such as 1753776067468",
            false,
        ),
        "restore-logs" => (
            log,
            "a restore log id as Xen Orchestra lists it, such as 1753776067468",
            false,
        ),
        _ => (
            is_uuid,
            "a UUID in lower case, as Xen Orchestra shows it",
            true,
        ),
    }
}

/// What get may read, for refusals (`XCP_NG_READABLE_PATHS_SUMMARY`).
pub fn xcp_ng_readable_paths_summary() -> String {
    format!(
        "Readable: this pool's {} and Xen Orchestra's {} (each as <collection> or <collection>/<id>); per object <collection>/<uuid>/alarms, messages or tasks; vms (and vm-controllers, vm-snapshots, vm-templates)/<uuid>/vdis; vms/<uuid>/backup-jobs; pools, hosts or vms/<uuid>/stats; pools or vms/<uuid>/dashboard; pools or hosts/<uuid>/missing_patches",
        XO_POOL_COLLECTIONS.join(", "),
        XO_OWN_COLLECTIONS.join(", ")
    )
}

// ---- Writes ---------------------------------------------------------------------------------

/// One action a post may take (`XoWriteAction`).
#[derive(Debug, Clone, Copy)]
struct XoWriteAction {
    name: &'static str,
    tier: ResourceCommandTier,
    requires_human: bool,
    params: &'static [(&'static str, XoValueRule)],
    required: &'static [&'static str],
    /// Why it has its tier.
    because: &'static str,
    already_when: Option<XenOrchestraStateCheck>,
    requires: Option<XenOrchestraStateCheck>,
}

const fn state(
    property: &'static str,
    values: &'static [XenOrchestraStateValue],
) -> Option<XenOrchestraStateCheck> {
    Some(XenOrchestraStateCheck { property, values })
}

const RUNNING: &[XenOrchestraStateValue] = &[XenOrchestraStateValue::Text("Running")];
const HALTED: &[XenOrchestraStateValue] = &[XenOrchestraStateValue::Text("Halted")];
const SUSPENDED: &[XenOrchestraStateValue] = &[XenOrchestraStateValue::Text("Suspended")];
const PAUSED: &[XenOrchestraStateValue] = &[XenOrchestraStateValue::Text("Paused")];
const TRUE: &[XenOrchestraStateValue] = &[XenOrchestraStateValue::Flag(true)];

const SAFE: ResourceCommandTier = ResourceCommandTier::SafeWrite;
const RISKY: ResourceCommandTier = ResourceCommandTier::RiskyWrite;

const VM_ACTIONS: &[XoWriteAction] = &[
    XoWriteAction { name: "start", tier: SAFE, requires_human: false, params: &[("hostId", XoValueRule::Uuid)], required: &[], because: "one named VM, and shutting it down again undoes it", already_when: state("power_state", RUNNING), requires: state("power_state", HALTED) },
    XoWriteAction { name: "resume", tier: SAFE, requires_human: false, params: NO_PARAMS, required: &[], because: "one named VM, and suspending it again undoes it", already_when: state("power_state", RUNNING), requires: state("power_state", SUSPENDED) },
    XoWriteAction { name: "unpause", tier: SAFE, requires_human: false, params: NO_PARAMS, required: &[], because: "one named VM, and pausing it again undoes it", already_when: state("power_state", RUNNING), requires: state("power_state", PAUSED) },
    XoWriteAction { name: "clean_reboot", tier: RISKY, requires_human: false, params: NO_PARAMS, required: &[], because: "the VM serves nothing while it restarts", already_when: None, requires: None },
    XoWriteAction { name: "hard_reboot", tier: RISKY, requires_human: false, params: NO_PARAMS, required: &[], because: "it is pressing the reset button: what the VM had not written is lost", already_when: None, requires: None },
    XoWriteAction { name: "clean_shutdown", tier: RISKY, requires_human: false, params: NO_PARAMS, required: &[], because: "the VM stays down, serving nothing, until someone starts it", already_when: state("power_state", HALTED), requires: None },
    XoWriteAction { name: "hard_shutdown", tier: RISKY, requires_human: false, params: NO_PARAMS, required: &[], because: "it is pulling the plug: what the VM had not written is lost, and it stays down until someone starts it", already_when: state("power_state", HALTED), requires: None },
    XoWriteAction { name: "suspend", tier: RISKY, requires_human: false, params: NO_PARAMS, required: &[], because: "the VM serves nothing until someone resumes it", already_when: state("power_state", SUSPENDED), requires: state("power_state", RUNNING) },
    XoWriteAction { name: "pause", tier: RISKY, requires_human: false, params: NO_PARAMS, required: &[], because: "the VM serves nothing until someone unpauses it", already_when: state("power_state", PAUSED), requires: state("power_state", RUNNING) },
    XoWriteAction { name: "snapshot", tier: RISKY, requires_human: false, params: &[("name_label", XoValueRule::SnapshotName)], required: &[], because: "it takes space on the VM's storage until someone deletes it, which OneUptime AI never does", already_when: None, requires: None },
    XoWriteAction { name: "migrate", tier: RISKY, requires_human: true, params: &[("hostId", XoValueRule::Uuid)], required: &["hostId"], because: "it loads another host and moves the VM's memory while it runs, so a human always decides", already_when: None, requires: None },
];

const PBD_ACTIONS: &[XoWriteAction] = &[XoWriteAction {
    name: "plug",
    tier: SAFE,
    requires_human: false,
    params: NO_PARAMS,
    required: &[],
    because: "one storage repository on one host, and unplugging it undoes it",
    already_when: state("attached", TRUE),
    requires: None,
}];

const SCHEDULE_ACTIONS: &[XoWriteAction] = &[XoWriteAction { name: "run", tier: SAFE, requires_human: false, params: NO_PARAMS, required: &[], because: "it is one more run of a job someone scheduled: it snapshots and exports the job's VMs, which loads the pool and its storage, and keeps the backups its retention says", already_when: None, requires: None }];

const HOST_ACTIONS: &[XoWriteAction] = &[
    XoWriteAction { name: "enable", tier: RISKY, requires_human: false, params: NO_PARAMS, required: &[], because: "VMs may start and HA may place VMs on it again, perhaps while someone works on it; disabling it again undoes it", already_when: state("enabled", TRUE), requires: None },
    XoWriteAction { name: "restart_toolstack", tier: RISKY, requires_human: true, params: NO_PARAMS, required: &[], because: "its VMs keep running, but the host - and on the pool master, the whole pool - cannot be managed until it is back, so a human always decides", already_when: None, requires: None },
];

fn write_actions(collection: &str) -> Option<&'static [XoWriteAction]> {
    match collection {
        "vms" => Some(VM_ACTIONS),
        "pbds" => Some(PBD_ACTIONS),
        "schedules" => Some(SCHEDULE_ACTIONS),
        "hosts" => Some(HOST_ACTIONS),
        _ => None,
    }
}

/// What an action does, completed with its object (`describe`).
fn describe_action(
    collection: &str,
    action: &str,
    id: &str,
    params: &[(String, String)],
) -> String {
    let param = |name: &str| {
        params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    match (collection, action) {
        ("vms", "start") => format!(
            "starts VM {id}{}",
            param("hostId").map_or_else(String::new, |host| format!(" on host {host}"))
        ),
        ("vms", "resume") => format!("resumes suspended VM {id}"),
        ("vms", "unpause") => format!("unpauses VM {id}"),
        ("vms", "clean_reboot") => format!("cleanly reboots VM {id} (through its guest tools)"),
        ("vms", "hard_reboot") => format!("hard-reboots VM {id}"),
        ("vms", "clean_shutdown") => {
            format!("cleanly shuts down VM {id} (through its guest tools)")
        }
        ("vms", "hard_shutdown") => format!("hard-stops VM {id}"),
        ("vms", "suspend") => format!("suspends VM {id} to disk"),
        ("vms", "pause") => format!("pauses VM {id}"),
        ("vms", "snapshot") => format!(
            "takes a snapshot of VM {id}{}",
            param("name_label")
                .map_or_else(String::new, |name| format!(" named \"{}\"", shorten(name)))
        ),
        ("vms", "migrate") => format!(
            "moves VM {id} to host {} within the pool",
            param("hostId").unwrap_or("(none)")
        ),
        ("pbds", "plug") => {
            format!("plugs PBD {id}, attaching its storage repository on its host again")
        }
        ("schedules", "run") => {
            format!("runs backup schedule {id} now, as its next scheduled run would")
        }
        ("hosts", "enable") => format!("enables host {id}"),
        ("hosts", "restart_toolstack") => format!("restarts the toolstack (XAPI) of host {id}"),
        _ => format!("{action} {id}"),
    }
}

/// The privileges the fix token's user needs for an action (`privileges`).
fn privileges_of(collection: &str, action: &str, params: &[(String, String)]) -> Vec<&'static str> {
    let with_host = params
        .iter()
        .any(|(key, value)| key == "hostId" && !value.is_empty());
    match (collection, action) {
        ("vms", "start") if with_host => vec!["vm:start", "host:allow-vm"],
        ("vms", "start") => vec!["vm:start"],
        ("vms", "resume") => vec!["vm:resume"],
        ("vms", "unpause") => vec!["vm:unpause"],
        ("vms", "clean_reboot") => vec!["vm:reboot:clean"],
        ("vms", "hard_reboot") => vec!["vm:reboot:hard"],
        ("vms", "clean_shutdown") => vec!["vm:shutdown:clean"],
        ("vms", "hard_shutdown") => vec!["vm:shutdown:hard"],
        ("vms", "suspend") => vec!["vm:suspend"],
        ("vms", "pause") => vec!["vm:pause"],
        ("vms", "snapshot") => vec!["vm:snapshot"],
        ("vms", "migrate") => vec!["vm:migrate-send", "host:migrate-receive"],
        ("pbds", "plug") => vec!["pbd:plug"],
        ("schedules", "run") => vec!["schedule:run"],
        ("hosts", "enable") => vec!["host:enable"],
        ("hosts", "restart_toolstack") => vec!["host:restart-toolstack"],
        _ => Vec::new(),
    }
}

/// What post may do, for refusals (`XCP_NG_ACTIONS_SUMMARY`).
pub const XCP_NG_ACTIONS_SUMMARY: &str = "xo-cli rest post may only start, resume, unpause, reboot (clean_reboot, hard_reboot), shut down (clean_shutdown, hard_shutdown), suspend, pause, snapshot or migrate (hostId=<host uuid>, within the pool) one VM (vms/<uuid>/actions/<action>), plug one PBD (pbds/<uuid>/actions/plug), run one backup schedule (schedules/<uuid>/actions/run), or enable or restart the toolstack of one host (hosts/<uuid>/actions/enable, restart_toolstack)";

// ---- Never ----------------------------------------------------------------------------------

const XO_ACCOUNTS_REASON: &str = "Xen Orchestra's own users, groups, roles, privileges and tokens are off-limits to OneUptime AI, to read or to change: a user's tokens are listed in full";

/// Top-level paths no command may read or change, and why (`FORBIDDEN_ROOTS`).
fn forbidden_root(root: &str) -> Option<&'static str> {
    Some(match root {
        "users" | "groups" | "acl-roles" | "acl-privileges" => XO_ACCOUNTS_REASON,
        "servers" => "Xen Orchestra's servers are its connections to the pools' masters (their address and XAPI user), off-limits to OneUptime AI; the pools themselves are readable at pools",
        "plugins" => "Xen Orchestra's plugins hold their configuration, secrets included, so they are off-limits to OneUptime AI",
        "proxies" => "Xen Orchestra's proxies are off-limits to OneUptime AI; a backup's outcome is readable at backup-logs",
        "backup-repositories" | "remotes" => "a backup repository's address carries the credentials of its storage, so backup repositories are off-limits to OneUptime AI; a backup's outcome is readable at backup-logs",
        "events" => "the event stream never ends, so it is not something a command can read; read the collection itself",
        "browser-media" => "inserting media from a browser is never allowed, so there is nothing to read there",
        "v2v" => "importing VMs from another hypervisor is never allowed, so there is nothing to read there",
        "mcp" => "Xen Orchestra's MCP server is not something the agent calls: it calls the REST API itself",
        "docs" => "the REST API's own documentation is not something the agent reads",
        "gui-routes" => "Xen Orchestra's interface routes are not something the agent reads",
        "dashboard" => "Xen Orchestra's own dashboard is for administrators; read this pool's at pools/<uuid>/dashboard",
        "ping" => "the agent checks Xen Orchestra itself; there is nothing to read at ping",
        "sms" => "storage managers say nothing about this pool's health; read srs and pbds instead",
        "pcis" => "a host's PCI devices are not something an investigation needs; read hosts/<uuid> instead",
        "pgpus" => "a host's GPUs are not something an investigation needs; read hosts/<uuid> instead",
        "backup-archives" => "the backups a repository holds are read through Xen Orchestra's backup repositories, which are off-limits; a backup's outcome is readable at backup-logs",
        _ => return None,
    })
}

const DEPRECATED_BACKUP_REASON: &str = "Xen Orchestra deprecated the \"backup\" paths (they go away in 2026): read backup-jobs and backup-logs instead";

const DOWNLOAD_REASON: &str = "exports and downloads (a VM, a snapshot, a template or a disk as a file, a host's logs or audit log) are never allowed: they copy the pool's data out";

/// `EXPORT_SEGMENT_REGEX`: a UUID (any case) and an extension.
fn is_export_segment(segment: &str) -> bool {
    segment.split_once('.').is_some_and(|(id, extension)| {
        is_uuid_any_case(id)
            && !extension.is_empty()
            && extension.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// Actions of a VM that are never allowed, and why (`NEVER_VM_ACTIONS`).
fn never_vm_action(action: &str) -> Option<&'static str> {
    Some(match action {
        "revert_snapshot" => "reverting a VM to a snapshot is never allowed: it discards everything written since the snapshot",
        "clone" => "cloning a VM is never allowed: it creates a VM",
        "insert_browser_iso" => "inserting media into a VM is never allowed: it changes what the VM boots and reads",
        _ => return None,
    })
}

/// Actions of a host that are never allowed, and why (`NEVER_HOST_ACTIONS`).
fn never_host_action(action: &str) -> Option<&'static str> {
    Some(match action {
        "disable" => "disabling a host is never allowed: HA and new VMs stop using it until someone enables it again",
        "evacuate" => "evacuating a host is never allowed: it moves every VM on it at once; migrate one VM at a time, which a human approves",
        "clean_shutdown" => "shutting a host down is never allowed: every VM on it goes down or moves",
        "emergency_shutdown" => "shutting a host down is never allowed: every VM on it goes down",
        "clean_reboot" => "rebooting a host is never allowed: every VM on it goes down or moves",
        "smart_reboot" => "rebooting a host is never allowed: every VM on it goes down or moves",
        "start" => "powering a host on is never allowed: it is a human's call, and it changes how the pool's VMs are placed",
        "detach" => "ejecting a host from its pool is never allowed: it changes what the pool is",
        "forget" => "forgetting a host is never allowed: it changes what the pool is",
        "management_reconfigure" | "move_management_ip" => "changing a host's management interface is never allowed: it is the host's configuration, and a mistake cuts the host off",
        "scan_pifs" => "rescanning a host's network interfaces is never allowed: it changes the pool's network configuration",
        _ => return None,
    })
}

/// Why a path is never allowed, whatever xo-cli rest does with it (`describeForbiddenPath`).
fn describe_forbidden_path(segments: &[String]) -> Option<String> {
    let root = segments.first().map_or("", String::as_str);
    if let Some(reason) = forbidden_root(root) {
        return Some(reason.to_string());
    }
    if root == "backup" {
        return Some(DEPRECATED_BACKUP_REASON.to_string());
    }
    if segments.len() == 2
        && segments
            .get(1)
            .is_some_and(|segment| is_export_segment(segment))
    {
        return Some(DOWNLOAD_REASON.to_string());
    }
    if root == "hosts"
        && segments.len() == 3
        && segments
            .get(2)
            .is_some_and(|segment| segment == "logs.tgz" || segment == "audit.txt")
    {
        return Some(DOWNLOAD_REASON.to_string());
    }
    None
}

/// Why a post on this path is refused, when it is a well-known action with a better answer than
/// the generic list (`describeRefusedPost`).
fn describe_refused_post(segments: &[String]) -> Option<String> {
    let root = segments.first().map_or("", String::as_str);
    let action = segments.get(3).map_or("", String::as_str);
    let is_action = segments.len() == 4 && segments.get(2).map(String::as_str) == Some("actions");
    if segments.len() == 1 {
        return Some(format!(
            "creating {root} is never allowed: OneUptime AI acts on what exists, one object at a time"
        ));
    }
    let reason = match root {
        "pools" => {
            if segments.len() == 3 && segments.get(2).map(String::as_str) == Some("vms") {
                "creating a VM is never allowed"
            } else {
                "actions on a whole pool (rolling reboots and updates, emergency shutdown, creating networks or VMs, adding hosts) are never allowed: OneUptime AI acts on one VM, PBD, schedule or host at a time"
            }
        }
        "vms" if is_action => return never_vm_action(action).map(str::to_string),
        "hosts" if is_action => {
            if action.starts_with("probe_") {
                return Some("probing storage from a host is never allowed: it makes the host connect wherever it is told".to_string());
            }
            return never_host_action(action).map(str::to_string);
        }
        "pbds" if is_action && action == "unplug" => {
            "unplugging storage is never allowed: the VMs on that host lose their disks there; a human detaches storage"
        }
        "srs" => "actions on a storage repository (creating, scanning, forgetting, reclaiming space, importing disks) are never allowed; to attach one on a host again, plug its PBD (pbds/<uuid>/actions/plug)",
        "vdis" | "vdi-snapshots" => "changing a virtual disk (migrating, importing, exporting) is never allowed",
        "vbds" | "vifs" => "connecting or disconnecting a VM's disks or network interfaces is never allowed",
        "networks" | "pifs" => "changing the pool's networks is never allowed",
        "tasks" => "aborting or deleting Xen Orchestra's tasks is never allowed",
        "backup-jobs" => "creating or changing backup jobs is never allowed; to run one again, run its schedule (schedules/<uuid>/actions/run)",
        "vm-snapshots" | "vm-templates" | "vm-controllers" => {
            "changing snapshots, templates and control domains is never allowed"
        }
        _ => return None,
    };
    Some(reason.to_string())
}

/// Why each rest command word OneUptime AI may not use is refused (`REFUSED_REST_COMMANDS`).
fn refused_rest_command(command: &str) -> Option<String> {
    Some(match command {
        "patch" => format!("xo-cli rest patch changes an object's configuration (an HTTP PATCH), which OneUptime AI never does; {XCP_NG_ACTIONS_SUMMARY}"),
        "put" => format!("xo-cli rest put adds to an object (a tag, an object to a collection: an HTTP PUT), which OneUptime AI never does; {XCP_NG_ACTIONS_SUMMARY}"),
        "del" => format!("xo-cli rest del deletes (a VM, a disk, a snapshot, a storage repository, a tag: an HTTP DELETE), which OneUptime AI never does; {XCP_NG_ACTIONS_SUMMARY}"),
        "delete" => format!("deleting anything (an HTTP DELETE) is never allowed; {XCP_NG_ACTIONS_SUMMARY}"),
        _ => return None,
    })
}

const WHAT_IS_ALLOWED: &str =
    "read with xo-cli rest get <path> and act with xo-cli rest post <path>/actions/<action>";

/// xo-cli's own commands other than rest (`OTHER_XO_CLI_COMMANDS`).
const OTHER_XO_CLI_COMMANDS: &[&str] = &[
    "register",
    "unregister",
    "create-token",
    "list-commands",
    "list-objects",
    "watch",
    "help",
];

/// Global flags of xo-cli, and why each is refused (`REFUSED_GLOBAL_FLAGS`).
fn refused_global_flag(flag: &str) -> Option<&'static str> {
    Some(match flag {
        "--allowUnauthorized" => "the agent always checks Xen Orchestra's certificate, so --allowUnauthorized is never used",
        "--au" => "the agent always checks Xen Orchestra's certificate, so --au is never used",
        "--url" => "the agent only talks to its own Xen Orchestra, so --url is never used",
        "-u" => "the agent only talks to its own Xen Orchestra, so -u is never used",
        "--json" => "the agent always prints Xen Orchestra's answer as JSON: drop --json",
        _ => return None,
    })
}

// ---- Analysis -------------------------------------------------------------------------------

/// The words after the rest command word, split into the path and the name=value parameters
/// (`XoWords`).
struct XoWords {
    positionals: Vec<String>,
    params: Vec<(String, String)>,
    /// The first problem with how the words are written.
    problem: Option<String>,
}

/// `PARAM_NAME_REGEX`: `^[A-Za-z][A-Za-z0-9_]*$`.
fn is_param_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Split the words (`splitWords`). Never stops early: it records the first problem and keeps
/// going, so the path is still found for a better refusal.
fn split_words(words: &[String]) -> XoWords {
    let mut positionals: Vec<String> = Vec::new();
    let mut params: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut problem: Option<String> = None;
    let note = |text: String, problem: &mut Option<String>| {
        if problem.is_none() {
            *problem = Some(text);
        }
    };
    for word in words {
        if word.starts_with('-') {
            let flag = word.split('=').next().unwrap_or(word);
            let text = match flag {
                "--output" | "-o" => "--output is not available: the agent prints Xen Orchestra's answer, and never writes it to a file".to_string(),
                "--input" | "-i" => "--input is not available: an action's parameters are name=value words after its path".to_string(),
                _ => refused_global_flag(flag).map_or_else(
                    || format!(
                        "\"{}\" is not available: after the path, every parameter is one name=value word (fields=name_label,power_state)",
                        shorten(word)
                    ),
                    str::to_string,
                ),
            };
            note(text, &mut problem);
            continue;
        }
        let equals = word.find('=');
        // "vms?fields=x" or "vms/x=y" is a path, whose own problem readPath says.
        let is_path_shaped = equals.is_some_and(|at| {
            let name = word.get(..at).unwrap_or_default();
            name.contains('/') || name.contains('?')
        });
        let Some(equals) = equals.filter(|_| !is_path_shaped) else {
            if !positionals.is_empty() {
                note(
                    format!(
                        "\"{}\" is not a parameter: write each one as name=value (limit=20){}",
                        shorten(word),
                        if word == "wait" {
                            "; the agent itself waits for an action's task to end"
                        } else {
                            ""
                        }
                    ),
                    &mut problem,
                );
            }
            positionals.push(word.clone());
            continue;
        };
        if positionals.is_empty() {
            note(
                format!(
                    "\"{}\" comes before the path: write the path first, then its parameters (xo-cli rest get vms fields=name_label)",
                    shorten(word)
                ),
                &mut problem,
            );
            continue;
        }
        let name = word.get(..equals).unwrap_or_default();
        let value = word.get(equals + 1..).unwrap_or_default();
        if !is_param_name(name) {
            note(
                if name.contains('.') {
                    format!(
                        "\"{}\" is a dotted name, which xo-cli would send as a nested object: no parameter OneUptime AI may pass is one",
                        shorten(name)
                    )
                } else {
                    format!(
                        "\"{}\" is not a parameter OneUptime AI may pass: names are letters, digits and \"_\" (fields=name_label)",
                        shorten(word)
                    )
                },
                &mut problem,
            );
            continue;
        }
        if value.is_empty() {
            note(
                format!("{name}= has no value: write {name}=<value>"),
                &mut problem,
            );
            continue;
        }
        if value.starts_with("json:") {
            note(
                format!("{name}=json:... would be read as JSON: every value OneUptime AI may pass is plain text"),
                &mut problem,
            );
            continue;
        }
        if seen.iter().any(|known| known == name) {
            note(
                format!("{name} is given more than once: give each parameter once"),
                &mut problem,
            );
            continue;
        }
        seen.push(name.to_string());
        params.push((name.to_string(), value.to_string()));
    }
    XoWords {
        positionals,
        params,
        problem,
    }
}

/// A path, canonical: `/vms/<uuid>/alarms` and its segments (`XoPath`).
struct XoPath {
    path: String,
    segments: Vec<String>,
}

/// The path, canonical, or why it cannot be one (`readPath`).
fn read_path(raw: &str) -> Result<XoPath, String> {
    if raw.is_empty() {
        return Err("the path is empty: name one, such as vms".to_string());
    }
    if utf16_len(raw) > MAX_XO_API_PATH_CHARS {
        return Err(format!(
            "the path is longer than {MAX_XO_API_PATH_CHARS} characters"
        ));
    }
    if raw.contains(['?', '&', '#']) {
        return Err(format!(
            "\"{}\" carries a query string: write each parameter as name=value after the path instead (xo-cli rest get vms fields=name_label,power_state filter=power_state:Halted)",
            shorten(raw)
        ));
    }
    if raw.contains('%') {
        return Err(format!(
            "\"{}\" is percent-encoded: write the path plainly",
            shorten(raw)
        ));
    }
    // PATH_CHARACTERS_REGEX: /^[A-Za-z0-9._/-]+$/
    if !raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
    {
        return Err(format!(
            "\"{}\" holds a character no path OneUptime AI may use has (paths use letters, digits and . _ -)",
            shorten(raw)
        ));
    }
    // REST_PREFIX_REGEX: /^\/?rest\/v0(?:\/|$)/
    let without_slash = raw.strip_prefix('/').unwrap_or(raw);
    let mut value = match without_slash.strip_prefix("rest/v0") {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            rest.strip_prefix('/').unwrap_or(rest).to_string()
        }
        _ => raw.strip_prefix('/').unwrap_or(raw).to_string(),
    };
    if value.ends_with('/') {
        value.pop();
    }
    if value.is_empty() {
        return Err(format!(
            "\"{}\" is the root of the REST API, not a path OneUptime AI may use. {}",
            shorten(raw),
            xcp_ng_readable_paths_summary()
        ));
    }
    let segments: Vec<String> = value.split('/').map(str::to_string).collect();
    if segments
        .iter()
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(format!(
            "\"{}\" has an empty, \".\" or \"..\" segment: write the path out plainly",
            shorten(raw)
        ));
    }
    Ok(XoPath {
        path: format!("/{}", segments.join("/")),
        segments,
    })
}

fn list_params(allowed: &[(&str, XoValueRule)]) -> String {
    if allowed.is_empty() {
        "it takes no parameters".to_string()
    } else {
        format!(
            "its parameters are {}",
            allowed
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Check every parameter against the ones `place` takes, and the required ones against those
/// given (`checkParams`): the values, in the order given, or why not.
fn check_params(
    params: &[(String, String)],
    allowed: &[(&str, XoValueRule)],
    required: &[&str],
    place: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut values: Vec<(String, String)> = Vec::new();
    for (name, value) in params {
        let Some((_, rule)) = allowed.iter().find(|(allowed, _)| allowed == name) else {
            return Err(match name.as_str() {
                "ndjson" | "markdown" => format!(
                    "{name} is not available: the agent always prints Xen Orchestra's answer as JSON"
                ),
                "sync" => "sync is not available: the agent runs every action as Xen Orchestra's task and waits for it itself".to_string(),
                "wait" | "watch" => format!(
                    "{name} is not available: a read answers at once (the agent itself waits for an action's task)"
                ),
                _ => format!(
                    "{name} is not a parameter OneUptime AI may pass to {place}: {}",
                    list_params(allowed)
                ),
            });
        };
        if let Some(problem) = rule.check(value) {
            return Err(if rule.explains_itself() {
                format!(
                    "{name}=\"{}\" on {place} is refused: {problem}",
                    shorten(value)
                )
            } else {
                format!(
                    "{name} on {place} must be {problem} (got \"{}\")",
                    shorten(value)
                )
            });
        }
        values.push((name.clone(), value.clone()));
    }
    for name in required {
        if !values.iter().any(|(given, _)| given == name) {
            let expected = allowed
                .iter()
                .find(|(allowed, _)| allowed == name)
                .map_or_else(
                    || "<value>".to_string(),
                    |(_, rule)| format!("<{}>", rule.expected()),
                );
            return Err(format!("{place} needs {name}={expected}"));
        }
    }
    Ok(values)
}

/// A command the policy allows: its tier, reason, verb, targets, approval and request.
struct XoAllowance {
    tier: ResourceCommandTier,
    reason: String,
    verb: String,
    targets: Vec<String>,
    requires_human: bool,
    request: XenOrchestraApiRequest,
}

fn is_known_collection(collection: &str) -> bool {
    XO_POOL_COLLECTIONS.contains(&collection) || XO_OWN_COLLECTIONS.contains(&collection)
}

/// The whole judgement of one argv, program included: what it may do, or why it may not
/// (`analyzeXcpNgArgv`).
fn analyze_xcp_ng_argv(argv: &[String]) -> Result<XoAllowance, String> {
    if argv.is_empty() {
        return Err("Empty command.".to_string());
    }
    if argv.len() > MAX_RESOURCE_COMMAND_TOKENS {
        return Err(format!(
            "A command may have at most {MAX_RESOURCE_COMMAND_TOKENS} words."
        ));
    }
    let total: usize = argv.iter().map(|word| utf16_len(word)).sum();
    if total > MAX_COMMAND_LENGTH_CHARS {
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
    let word = |index: usize| argv.get(index).map_or("", String::as_str);
    if word(0) != XO_CLI_PROGRAM {
        return Err(format!(
            "an XCP-ng command starts with \"{XO_CLI_PROGRAM}\": {WHAT_IS_ALLOWED}"
        ));
    }
    let subcommand = word(1);
    if subcommand.is_empty() {
        return Err(format!(
            "name what xo-cli should do: {WHAT_IS_ALLOWED}, such as xo-cli rest get vms fields=name_label,power_state"
        ));
    }
    if subcommand.starts_with('-') {
        let flag = subcommand.split('=').next().unwrap_or(subcommand);
        return Err(refused_global_flag(flag).map_or_else(
            || {
                format!(
                    "\"{}\" is not available: {WHAT_IS_ALLOWED}",
                    shorten(subcommand)
                )
            },
            str::to_string,
        ));
    }
    if subcommand != XO_CLI_REST_COMMAND {
        if OTHER_XO_CLI_COMMANDS.contains(&subcommand) {
            return Err(format!(
                "xo-cli {subcommand} is not available: the agent calls Xen Orchestra's REST API only, with its own token; {WHAT_IS_ALLOWED}"
            ));
        }
        return Err(if subcommand.contains('.') {
            format!(
                "Xen Orchestra's JSON-RPC API (xo-cli {} ...) is not available: the agent calls its REST API only; {WHAT_IS_ALLOWED}",
                shorten(subcommand)
            )
        } else {
            format!(
                "\"{}\" is not an xo-cli command OneUptime AI may run: {WHAT_IS_ALLOWED}",
                shorten(subcommand)
            )
        });
    }
    let command = word(2);
    if command.is_empty() {
        return Err(format!(
            "name what xo-cli rest should do: {WHAT_IS_ALLOWED}, such as xo-cli rest get vms fields=name_label,power_state"
        ));
    }
    if command.starts_with('-') {
        let flag = command.split('=').next().unwrap_or(command);
        return Err(refused_global_flag(flag).map_or_else(
            || format!(
                "the rest command (get or post) comes right after xo-cli rest, before anything else: {WHAT_IS_ALLOWED}"
            ),
            str::to_string,
        ));
    }
    if let Some(reason) = refused_rest_command(command) {
        return Err(reason);
    }
    if command != "get" && command != "post" {
        return Err(format!(
            "\"{}\" is not an xo-cli rest command OneUptime AI may run: {WHAT_IS_ALLOWED}",
            shorten(command)
        ));
    }
    let is_read = command == "get";
    let words = split_words(argv.get(3..).unwrap_or_default());
    let Some(raw_path) = words.positionals.first() else {
        return Err(words.problem.unwrap_or_else(|| {
            format!(
                "name the path after xo-cli rest {command}, such as xo-cli rest {command} {}",
                if is_read {
                    "vms fields=name_label,power_state"
                } else {
                    "vms/<uuid>/actions/start"
                }
            )
        }));
    };
    let path = match read_path(raw_path) {
        Ok(path) => path,
        Err(problem) => return Err(words.problem.unwrap_or(problem)),
    };
    if let Some(forbidden) = describe_forbidden_path(&path.segments) {
        return Err(forbidden);
    }
    if let Some(problem) = words.problem {
        return Err(problem);
    }
    if let Some(second) = words.positionals.get(1) {
        return Err(format!(
            "xo-cli rest {command} takes exactly one path, but \"{}\" follows it: write each parameter as name=value",
            shorten(second)
        ));
    }
    if is_read {
        analyze_read(&path, &words.params)
    } else {
        analyze_post(&path, &words.params)
    }
}

fn analyze_read(path: &XoPath, params: &[(String, String)]) -> Result<XoAllowance, String> {
    let segments = &path.segments;
    let collection = segments.first().map_or("", String::as_str);
    let shown = path.path.get(1..).unwrap_or_default();
    if !is_known_collection(collection) {
        return Err(format!(
            "{} is not a path OneUptime AI may read. {}",
            path.path,
            xcp_ng_readable_paths_summary()
        ));
    }
    let is_pool_collection = XO_POOL_COLLECTIONS.contains(&collection);
    let place = format!("xo-cli rest get {shown}");
    let read_of = |allowed: &[(&str, XoValueRule)],
                   scope: XenOrchestraPoolScope|
     -> Result<XoAllowance, String> {
        let values = check_params(params, allowed, &[], &place)?;
        Ok(XoAllowance {
            tier: ResourceCommandTier::Read,
            reason: format!(
                "reads {shown} from Xen Orchestra's REST API and changes nothing; passwords, keys and tokens in it are redacted before anyone sees the output"
            ),
            verb: "get".to_string(),
            targets: Vec::new(),
            requires_human: false,
            request: XenOrchestraApiRequest {
                method: XenOrchestraApiMethod::Get,
                path: path.path.clone(),
                query: values,
                body: None,
                scope,
                change: None,
            },
        })
    };
    if segments.len() == 1 {
        return read_of(
            COLLECTION_PARAMS,
            if is_pool_collection {
                XenOrchestraPoolScope::Collection
            } else {
                XenOrchestraPoolScope::None
            },
        );
    }
    let id = segments.get(1).map_or("", String::as_str);
    let (is_id, expected, is_uuid_rule) = id_rule_of(collection);
    if !is_id(id) {
        if segments.len() == 2 && sub_read(id).is_some() {
            return Err(format!(
                "{} names no object: {id} is read per object, at {collection}/<uuid>/{id}",
                path.path
            ));
        }
        return Err(format!(
            "\"{}\" in {collection}/<id> must be {}",
            shorten(id),
            if is_uuid_any_case(id) && is_uuid_rule {
                "a UUID in lower case, as Xen Orchestra shows it (write it in lower case)"
            } else {
                expected
            }
        ));
    }
    let object_scope = if is_pool_collection {
        XenOrchestraPoolScope::Object {
            collection: collection.to_string(),
            id: id.to_string(),
        }
    } else {
        XenOrchestraPoolScope::None
    };
    if segments.len() == 2 {
        return read_of(NO_PARAMS, object_scope);
    }
    let sub = segments.get(2).map_or("", String::as_str);
    if let Some((allowed, collections)) = sub_read(sub) {
        if segments.len() == 3 && collections.contains(&collection) {
            return read_of(allowed, object_scope);
        }
    }
    if sub == "actions" {
        return Err(format!(
            "{} is an action for xo-cli rest post, not something to read; {XCP_NG_ACTIONS_SUMMARY}",
            path.path
        ));
    }
    Err(format!(
        "{} is not a path OneUptime AI may read. {}",
        path.path,
        xcp_ng_readable_paths_summary()
    ))
}

fn analyze_post(path: &XoPath, params: &[(String, String)]) -> Result<XoAllowance, String> {
    let segments = &path.segments;
    let collection = segments.first().map_or("", String::as_str);
    let id = segments.get(1).map_or("", String::as_str);
    let shown = path.path.get(1..).unwrap_or_default();
    if let Some(refused) = describe_refused_post(segments) {
        return Err(refused);
    }
    let actions = write_actions(collection);
    let Some(actions) = actions.filter(|_| {
        segments.len() == 4
            && segments.get(2).map(String::as_str) == Some("actions")
            && is_known_collection(collection)
    }) else {
        if is_known_collection(collection) && analyze_read(path, &[]).is_ok() {
            return Err(format!(
                "{} is a path to read (xo-cli rest get {shown}), not an action; {XCP_NG_ACTIONS_SUMMARY}",
                path.path
            ));
        }
        return Err(format!(
            "xo-cli rest post {shown} is not allowed; {XCP_NG_ACTIONS_SUMMARY}"
        ));
    };
    if let Some(problem) = XoValueRule::Uuid.check(id) {
        return Err(format!(
            "\"{}\" in {collection}/<uuid>/actions/{} must be {problem}",
            shorten(id),
            segments
                .get(3)
                .map(String::as_str)
                .filter(|action| !action.is_empty())
                .unwrap_or("<action>")
        ));
    }
    let action_name = segments.get(3).map_or("", String::as_str);
    let Some(action) = actions.iter().find(|action| action.name == action_name) else {
        return Err(format!(
            "\"{}\" is not an action OneUptime AI may take on {collection}: it may {} ({collection}/<uuid>/actions/<action>). {XCP_NG_ACTIONS_SUMMARY}",
            shorten(action_name),
            actions.iter().map(|action| action.name).collect::<Vec<_>>().join(", ")
        ));
    };
    let place = format!("xo-cli rest post {collection}/<uuid>/actions/{action_name}");
    if collection == "vms" && action_name == "migrate" {
        for (name, _) in params {
            if name == "srId"
                || name == "migrationNetworkId"
                || name.starts_with("srIdByVdiId")
                || name.starts_with("networkIdByVifId")
            {
                return Err("only a move within the pool is allowed (hostId=<host uuid> alone): moving a VM's disks or networks, or to another pool, is never allowed".to_string());
            }
            if name == "bypassCpuCheck" {
                return Err("bypassCpuCheck is never allowed: Xen Orchestra warns that the VM may crash after such a migration".to_string());
            }
        }
    }
    if collection == "hosts"
        && action_name == "restart_toolstack"
        && params.iter().any(|(name, _)| name == "bypassBackupCheck")
    {
        return Err("bypassBackupCheck is never allowed: a toolstack restart waits for running backups, and skipping that check breaks them".to_string());
    }
    let values = check_params(params, action.params, action.required, &place)?;
    let kind = match collection {
        "pbds" => "pbd",
        "hosts" => "host",
        "schedules" => "schedule",
        _ => "vm",
    };
    let destination_host_id = (collection == "vms" && action_name == "migrate")
        .then(|| {
            values
                .iter()
                .find(|(name, _)| name == "hostId")
                .map(|(_, value)| value.clone())
        })
        .flatten()
        .filter(|host| !host.is_empty());
    Ok(XoAllowance {
        tier: action.tier,
        reason: format!(
            "{}: {}",
            describe_action(collection, action_name, id, &values),
            action.because
        ),
        verb: format!("{kind} {action_name}"),
        targets: vec![format!("{kind}/{id}")],
        requires_human: action.requires_human,
        request: XenOrchestraApiRequest {
            method: XenOrchestraApiMethod::Post,
            path: path.path.clone(),
            query: Vec::new(),
            body: Some(values.clone()),
            scope: if collection == "schedules" {
                XenOrchestraPoolScope::None
            } else {
                XenOrchestraPoolScope::Object {
                    collection: collection.to_string(),
                    id: id.to_string(),
                }
            },
            change: Some(XenOrchestraChange {
                collection: collection.to_string(),
                id: id.to_string(),
                action: action_name.to_string(),
                must_be_in_pool: collection != "schedules",
                destination_host_id,
                already_when: action.already_when,
                requires: action.requires,
                privileges: privileges_of(collection, action_name, &values),
            }),
        },
    })
}

/// The Xen Orchestra REST request an xo-cli command becomes (program included), or the policy's
/// reason it may not run (`parseXcpNgCommand`). The agent's executor calls this on the argv it
/// received after the policy passed it, and sends exactly the request it returns.
pub fn parse_xcp_ng_command(argv: &[String]) -> Result<XenOrchestraApiRequest, String> {
    analyze_xcp_ng_argv(argv).map(|allowance| allowance.request)
}

// ---- Targets --------------------------------------------------------------------------------

/// An entry with no kind names an object by its UUID alone, whatever it is
/// (`matchesBareUuidEntry`).
fn matches_bare_uuid_entry(target: &str, entry: &str) -> bool {
    let target = js_trim(target).to_lowercase();
    let Some((_, id)) = target.split_once('/') else {
        return false;
    };
    let pattern = js_trim(entry).to_lowercase();
    !pattern.is_empty() && !pattern.contains('/') && glob_matches_target(&pattern, id)
}

/// Why an entry of `ONEUPTIME_AI_WRITE_TARGETS` or `ONEUPTIME_AI_PROTECTED_TARGETS` means nothing
/// to this agent (`describeTargetEntryProblem`): a VM's name would never match a target, which is
/// always a kind and a UUID, so the agent stays read-only until the entry is fixed.
pub fn describe_xcp_ng_target_entry_problem(entry: &str) -> Option<String> {
    let value = js_trim(entry);
    if value.is_empty() || value == "*" {
        return None;
    }
    // TARGET_ENTRY_REGEX: /^(?:(vm|pbd|host|schedule|\*)\/)?([0-9a-f*-]+)$/i
    let id = match value.split_once('/') {
        Some((kind, id))
            if ["vm", "pbd", "host", "schedule", "*"]
                .iter()
                .any(|known| known.eq_ignore_ascii_case(kind)) =>
        {
            Some(id)
        }
        Some(_) => None,
        None => Some(value),
    }
    .filter(|id| {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '*' || c == '-')
    });
    let Some(id) = id else {
        return Some(format!(
            "\"{}\" names nothing the XCP-ng AI agent changes: its targets are vm/<uuid>, pbd/<uuid>, host/<uuid> and schedule/<uuid> (or a UUID alone), never a name; * matches any run of characters",
            shorten(value)
        ));
    };
    if id != "*" && !id.contains('*') && !is_uuid_any_case(id) {
        return Some(format!(
            "\"{}\" is not a UUID: write the object's UUID as Xen Orchestra shows it (vm/e8a5b2c1-3d4e-4f5a-8b6c-7d8e9f0a1b2c), or a glob of one",
            shorten(value)
        ));
    }
    None
}

// ---- Guides ---------------------------------------------------------------------------------

const READ_COMMAND_GUIDE: &str = "- `xo-cli rest get <path> [name=value]...` reads Xen Orchestra's REST API for this XCP-ng pool. Name the fields you need (`fields=name_label,power_state`): without fields a list holds only paths; `fields=*` returns whole objects. `filter=` takes Xen Orchestra's syntax on named properties - quote it when it has spaces or `!` (`filter='power_state:Halted tags:prod'`); `limit=N` caps a list. No query strings (`?a=b`); one path per command.\n- This pool's objects, listed for this pool only: `pools`, `hosts`, `vms`, `vm-controllers` (control domains), `vm-snapshots`, `vm-templates`, `srs`, `pbds` (a storage repository on one host: `attached`, `host`, `SR`), `vdis`, `vdi-snapshots`, `vbds`, `vifs`, `pifs`, `networks`, `alarms`, `messages`. Xen Orchestra's records: `tasks`, `backup-jobs`, `backup-logs`, `restore-logs`, `schedules`.\n- One object: `xo-cli rest get vms/<uuid>`; what belongs to it: `<collection>/<uuid>/alarms`, `/messages`, `/tasks`, `vms/<uuid>/vdis`, `vms/<uuid>/backup-jobs`, `pools|hosts|vms/<uuid>/stats [granularity=seconds|minutes|hours|days]`, `pools|vms/<uuid>/dashboard`, `pools|hosts/<uuid>/missing_patches`.\n- Examples: halted VMs `xo-cli rest get vms fields=name_label,power_state,$container filter=power_state:Halted`; which host a storage repository is unplugged from `xo-cli rest get pbds fields=attached,host,SR filter='!attached?'`; failed backups `xo-cli rest get backup-logs fields=jobName,status,start,result filter=status:failure limit=10`; recent failed tasks `xo-cli rest get tasks fields=name_label,status,properties,result filter=status:failure limit=20`.\n- Never: Xen Orchestra's users, groups, roles, tokens, servers, plugins, proxies and backup repositories, downloads (exports, a host's logs), the event stream, `xo-cli rest patch|put|del`, a filter term with no property name or one on passwords, keys or config bags (device_config, xenStoreData, other_config).";

const WRITE_COMMAND_GUIDE: &str = "- `xo-cli rest post <collection>/<uuid>/actions/<action> [name=value]...` runs one action of Xen Orchestra's REST API on one object of this pool, and the agent waits for its task.\n- Safe (runs unattended in Automatic mode): `xo-cli rest post vms/<uuid>/actions/start [hostId=<host uuid>]` (a halted VM), `vms/<uuid>/actions/resume` (suspended), `vms/<uuid>/actions/unpause` (paused), `pbds/<uuid>/actions/plug` (attach a storage repository on one host again; find the PBD with `xo-cli rest get pbds fields=attached,host,SR filter='!attached?'`), `schedules/<uuid>/actions/run` (run a backup job again: its backup log's scheduleId).\n- Riskier (needs approval unless allowlisted or approvals are bypassed): `vms/<uuid>/actions/clean_reboot`, `hard_reboot`, `clean_shutdown`, `hard_shutdown`, `suspend`, `pause`, `snapshot [name_label=<name>]`; `hosts/<uuid>/actions/enable`.\n- Always asks a human: `vms/<uuid>/actions/migrate hostId=<host uuid>` (to another host of this pool), `hosts/<uuid>/actions/restart_toolstack`.\n- Never: deleting anything (`xo-cli rest del`), configuration, tags or HA (`rest patch`, `rest put`), cloning or reverting a VM, unplugging storage, a host's shutdown, reboot, evacuation, detach or forget, pool-wide actions, imports and exports.";

/// The xo-cli policy (`XcpNgCommandPolicy`).
#[derive(Debug)]
pub struct XcpNgCommandPolicy;

pub static XCP_NG_COMMAND_POLICY: XcpNgCommandPolicy = XcpNgCommandPolicy;

impl ResourceToolPolicy for XcpNgCommandPolicy {
    fn name(&self) -> &'static str {
        "xo-cli"
    }

    fn programs(&self) -> &'static [&'static str] {
        &[XO_CLI_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        READ_COMMAND_GUIDE.to_string()
    }

    fn write_command_guide(&self) -> String {
        WRITE_COMMAND_GUIDE.to_string()
    }

    /// An entry for a change that always asks a person (a migration, a toolstack restart) would
    /// read as pre-approving it: refused when saved.
    fn refuses_always_asking_allowlist_entries(&self) -> bool {
        true
    }

    fn is_protected_target(&self, target: &str, protected_target: &str) -> Option<bool> {
        Some(matches_bare_uuid_entry(target, protected_target))
    }

    fn protected_target_note(&self) -> Option<&'static str> {
        Some("The XCP-ng AI agent protects what ONEUPTIME_AI_PROTECTED_TARGETS names: put the UUIDs of the VM it runs in and of Xen Orchestra's own VM there.")
    }

    fn is_target_in_write_scope(&self, target: &str, write_targets: &[String]) -> bool {
        write_targets
            .iter()
            .any(|entry| matches_bare_uuid_entry(target, entry))
    }

    fn describe_target_entry_problem(&self, entry: &str) -> Option<String> {
        describe_xcp_ng_target_entry_problem(entry)
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        match analyze_xcp_ng_argv(argv) {
            Err(reason) => denied_result(argv, reason),
            Ok(allowance) => ResourceCommandPolicyResult {
                tier: allowance.tier,
                reason: allowance.reason,
                program: XO_CLI_PROGRAM.to_string(),
                args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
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
    fn xcp_ng_parse_target_entries_and_bounds() {
        assert_eq!(
            XCP_NG_COMMAND_POLICY.evaluate_argv(&[]).tier,
            ResourceCommandTier::Denied
        );
        let too_many: Vec<String> = std::iter::once("xo-cli".to_string())
            .chain((0..=MAX_RESOURCE_COMMAND_TOKENS).map(|_| "a".to_string()))
            .collect();
        assert_eq!(
            XCP_NG_COMMAND_POLICY.evaluate_argv(&too_many).tier,
            ResourceCommandTier::Denied
        );
        let too_long = vec![
            "xo-cli".to_string(),
            "a".repeat(MAX_COMMAND_LENGTH_CHARS + 1),
        ];
        assert_eq!(
            XCP_NG_COMMAND_POLICY.evaluate_argv(&too_long).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            XCP_NG_COMMAND_POLICY
                .evaluate_argv(&s(&["xo-cli", "rest\nget", "vms"]))
                .tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            XCP_NG_COMMAND_POLICY
                .evaluate_argv(&s(&["xe", "vm-list"]))
                .tier,
            ResourceCommandTier::Denied
        );

        assert!(parse_xcp_ng_command(&s(&["xo-cli", "rest", "get", "vms"])).is_ok());
        assert!(parse_xcp_ng_command(&s(&["xo-cli", "rest", "del", "vms"])).is_err());

        // Target entry validation + bare UUID protected target matching.
        assert_eq!(describe_xcp_ng_target_entry_problem(""), None);
        assert_eq!(describe_xcp_ng_target_entry_problem("*"), None);
        assert_eq!(
            describe_xcp_ng_target_entry_problem("vm/e8a5b2c1-3d4e-4f5a-8b6c-7d8e9f0a1b2c"),
            None
        );
        assert_eq!(describe_xcp_ng_target_entry_problem("vm/e8a5*"), None);
        assert!(describe_xcp_ng_target_entry_problem("vm/not-a-uuid").is_some());
        assert!(describe_xcp_ng_target_entry_problem("vm/abcdef")
            .is_some_and(|m| m.contains("is not a UUID")));
        assert!(describe_xcp_ng_target_entry_problem(
            "badkind/e8a5b2c1-3d4e-4f5a-8b6c-7d8e9f0a1b2c"
        )
        .is_some());
        assert_eq!(
            XCP_NG_COMMAND_POLICY
                .is_protected_target("vm/e8a5b2c1-3d4e-4f5a-8b6c-7d8e9f0a1b2c", "e8a5b2c1-*"),
            Some(true)
        );
        assert_eq!(
            XCP_NG_COMMAND_POLICY.is_protected_target("no-slash", "e8a5*"),
            Some(false)
        );
        let st = state("power_state", &[XenOrchestraStateValue::Text("Halted")]);
        assert!(st.is_some_and(|s| s.property == "power_state"));
        assert_eq!(
            XCP_NG_COMMAND_POLICY
                .evaluate_argv(&s(&["xo-cli", "rest", "get", "vms", "extra"]))
                .tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            XCP_NG_COMMAND_POLICY
                .evaluate_argv(&s(&["xo-cli", "rest", "get", "vms", "fields="]))
                .tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            XCP_NG_COMMAND_POLICY
                .evaluate_argv(&s(&["xo-cli", "rest", "get", "vms", "filter="]))
                .tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            XCP_NG_COMMAND_POLICY
                .evaluate_argv(&s(&[
                    "xo-cli",
                    "rest",
                    "post",
                    "vms/e8a5b2c1-3d4e-4f5a-8b6c-7d8e9f0a1b2c/actions/snapshot",
                    "name_label="
                ]))
                .tier,
            ResourceCommandTier::Denied
        );
    }
}
