//! The openstack command policy (Node's `OpenStackCommandPolicy.ts`): what OneUptime AI may ask
//! the OpenStack AI agent to read or change on a cloud. It stands between a language model and a
//! customer's cloud, so everything here is a closed list.
//!
//! There is no openstack binary and no shell in the agent. A command is written in the openstack
//! client's grammar (`openstack <command words> [ID...] [--flag] [--name value]...
//! [--os-region-name REGION] [-f table|json]`) and the agent turns a read into ONE GET to the
//! cloud's API, and a change into the one call that makes it. [`parse_openstack_command`] is that
//! translation, and it is the SAME analysis this policy tiers, so there is no second parser whose
//! reading of the words could differ from the one that was judged.
//!
//! - Grammar: the command words come right after "openstack" and are compared exactly; IDs are
//!   positional and are IDs (no name is ever looked up); an option is `--name value` or a bare
//!   `--flag` from the command's own closed list; `--name=value`, `--` and an option given twice
//!   are refused; nothing may choose another cloud, login or API version (`--os-region-name` is
//!   the one global option); every value is held to its own pattern, ASCII only.
//! - Tiers: every route of [`OPENSTACK_COMMAND_ROUTES`] is Read. The changes are the ten of
//!   [`OPENSTACK_CHANGE_ROUTES`], each with ONE spelling, and nothing else changes a cloud: a
//!   start, a soft reboot and an enable are SafeWrite; a hard reboot, a migration, a disable are
//!   RiskyWrite; an evacuation is RiskyWrite and always asks a person. `openstack dry-run
//!   <change>` is a Read of what the change would touch.
//! - Targets: `instance:<id>`, `host:<name>` (a compute service), `agent:<id>` (a network agent)
//!   and `destination:<name>` (where a move lands). An entry of the agent's lists is
//!   `project:<id>`, `host:<name>` or `instance:<id>`, each of which may hold a `*`.
//! - Bounds: a list that crosses tenants always pages (`--limit`, at most
//!   [`OPENSTACK_MAX_LIST_LIMIT`]), a port list must say whose ports, and any other list the API
//!   can page is sent with a limit of [`OPENSTACK_DEFAULT_LIST_LIMIT`].
//!
//! Total: [`OpenStackCommandPolicy::evaluate_argv`] and [`parse_openstack_command`] never fail,
//! whatever they are handed, and read a word in time in line with its length.

mod changes;
mod reach;
mod targets_and_policy;

use self::OpenStackApiService as Service;
use crate::core::{
    denied_result, glob_matches_target, js_trim, render_resource_display_command,
    tokenize_resource_command, utf16_len, ResourceCommandPolicyResult, MAX_COMMAND_LENGTH_CHARS,
    MAX_RESOURCE_COMMAND_TOKENS,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;
use changes::*;
pub use changes::{
    get_openstack_dry_run_command, read_openstack_change, OpenStackChangeRoute,
    OPENSTACK_CHANGES_SUMMARY, OPENSTACK_CHANGE_ROUTES,
};
pub use reach::{
    build_openstack_change_reach, describe_openstack_change_reach_counts,
    read_openstack_change_reach, render_openstack_change_reach, OpenStackChangeReach,
    OpenStackChangeReachInput, OpenStackReachAgent, OpenStackReachHost, OpenStackReachInstance,
    OpenStackReachKind, OpenStackReachProject, OPENSTACK_REACH_MAX_LISTED_PROJECTS,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::LazyLock;
use targets_and_policy::*;
pub use targets_and_policy::{
    describe_openstack_target_entry_problem, get_openstack_live_scope_refusal,
    is_openstack_target_in_write_scope, is_protected_openstack_target, parse_openstack_command,
    OpenStackCommandPolicy, OpenStackLiveTarget, OPENSTACK_COMMAND_POLICY,
};

/// The program every OpenStack command starts with.
pub const OPENSTACK_PROGRAM: &str = "openstack";

/// The most rows one command may ask a list for.
pub const OPENSTACK_MAX_LIST_LIMIT: u32 = 200;

/// What a list that can page is asked for when the command names no limit.
pub const OPENSTACK_DEFAULT_LIST_LIMIT: u32 = 100;

/// The most instances an evacuation may touch and still run without a person: zero. Nova only
/// takes an evacuation once the instance's host is down, so every evacuation that can run is of
/// a dead hypervisor, and every one asks, in every mode, whatever the allowlist says.
pub const OPENSTACK_EVACUATION_UNATTENDED_MAX_INSTANCES: usize = 0;

/// The most instances one evacuation names, which a command's length has room for.
pub const OPENSTACK_MAX_INSTANCES_PER_EVACUATION: usize = 50;

/// The word that makes a change a read of what it would touch.
pub const OPENSTACK_DRY_RUN_WORD: &str = "dry-run";

/// The route of `openstack dry-run <change>`.
pub const OPENSTACK_DRY_RUN_ROUTE: &str = "dry-run";

/// The one service a change may enable or disable.
pub const OPENSTACK_CHANGEABLE_COMPUTE_SERVICE: &str = "nova-compute";

/// Nova names a service by host and binary in `/os-services/enable` and its sisters up to this
/// microversion: one call and no look-up, on three exact paths a credential's access rules can
/// list.
pub const OPENSTACK_SERVICE_ACTION_MICROVERSION: &str = "2.52";

/// What a refusal for a protected target adds: it says what it is, and which way out there is.
pub const PROTECTED_WINS_NOTE: &str = "ONEUPTIME_AI_PROTECTED_TARGETS wins over every other setting: nothing OneUptime AI does touches what is on it, whoever approves it.";

const INSTANCE_TARGET_PREFIX: &str = "instance:";
const HOST_TARGET_PREFIX: &str = "host:";
const PROJECT_TARGET_PREFIX: &str = "project:";
const AGENT_TARGET_PREFIX: &str = "agent:";
const DESTINATION_TARGET_PREFIX: &str = "destination:";

/// A move that names no destination: the scheduler picks the host, so it cannot be shown to stay
/// off a protected one or inside the write targets.
const SCHEDULER_CHOOSES_DESTINATION: &str = "destination:the-scheduler-chooses";

/// The most command words a route has: "resource provider inventory list".
const MAX_COMMAND_WORDS: usize = 4;

const FORMAT_OPTION: &str = "format";
const REGION_OPTION: &str = "os-region-name";
const LIMIT_OPTION: &str = "limit";
const MARKER_OPTION: &str = "marker";

/// Which of a cloud's services answers a command, as its catalog groups them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenStackApiService {
    Compute,
    Placement,
    Network,
    Volume,
    Image,
    Identity,
    /// A cloud may not run these: a command for one it doesn't is told so, by its catalog.
    Sharev2,
    Dns,
    ObjectStore,
    Database,
    Metric,
}

impl OpenStackApiService {
    /// Its name as Node's policy writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compute => "compute",
            Self::Placement => "placement",
            Self::Network => "network",
            Self::Volume => "volume",
            Self::Image => "image",
            Self::Identity => "identity",
            Self::Sharev2 => "sharev2",
            Self::Dns => "dns",
            Self::ObjectStore => "object-store",
            Self::Database => "database",
            Self::Metric => "metric",
        }
    }
}

/// How the agent prints an answer (`-f`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenStackOutputFormat {
    Table,
    Json,
}

impl OpenStackOutputFormat {
    const ALL: [(&'static str, OpenStackOutputFormat); 2] = [
        ("table", OpenStackOutputFormat::Table),
        ("json", OpenStackOutputFormat::Json),
    ];

    /// Its word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Json => "json",
        }
    }
}

/// What a change names, as the agent reads it before it makes the change, and as the card and
/// the part's feed say it (`OpenStackChange`). Built only for a command the policy does not deny.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackChange {
    /// The route's words: "server reboot --hard".
    pub route: String,
    pub tier: ResourceCommandTier,
    /// The instances it changes, in the order named. Empty on what is not one.
    pub instance_ids: Vec<String>,
    /// The host whose nova-compute it changes.
    pub service_host: Option<String>,
    /// The network agent it changes.
    pub agent_id: Option<String>,
    /// Whether it moves instances to another host.
    pub is_move: bool,
    /// The host a move names; `None`: the scheduler chooses, or it moves nothing.
    pub destination_host: Option<String>,
    /// Whether it always asks a person, in every mode.
    pub requires_human: bool,
}

/// The one call a command becomes: a read, or a change (`OpenStackApiRequest`). Built only for a
/// command the policy does not deny. Every Read is a GET and every change is not.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenStackApiRequest {
    /// GET, POST or PUT.
    pub method: &'static str,
    pub service: OpenStackApiService,
    /// Under the service's own URL, which holds the version: "/servers/detail". Every variable
    /// segment is validated.
    pub path: String,
    /// The query parameters, values exactly as validated, in the command's order.
    pub query: Vec<(String, String)>,
    /// --os-region-name, or `None` for the agent's own region.
    pub region_name: Option<String>,
    /// -f, or `None` when the command did not choose one.
    pub output_format: Option<OpenStackOutputFormat>,
    /// The route: "server list". How the agent knows which columns to print.
    pub route: String,
    /// Under which key a list answers with its rows; `None` for one object.
    pub list_key: Option<&'static str>,
    /// The limit this call carries, or `None` where the API has no paging.
    pub limit: Option<u32>,
    /// Headers an option sends: only ever one of the closed few a route's options name.
    pub headers: Vec<(String, String)>,
    /// A change's JSON body, built here from validated words. `None` on a read.
    pub body: Option<Value>,
    /// Every path a change calls, in order: one, except that an evacuation sends the same call
    /// once per instance it names. Empty on a read.
    pub paths: Vec<String>,
    /// The compute microversion this call needs, when it is not the agent's own.
    pub microversion: Option<&'static str>,
    /// What a change names. `None` on a read.
    pub change: Option<OpenStackChange>,
    /// On `openstack dry-run <change>`: the call that change would make.
    pub dry_run_of: Option<Box<OpenStackApiRequest>>,
}

// ---- Values ---------------------------------------------------------------------------------

/// What a valid value looks like (for refusals), and the test of one (`OpenStackValueRule`).
#[derive(Debug, Clone, Copy)]
pub struct ValueRule {
    pub expected: &'static str,
    test: fn(&str) -> bool,
}

impl ValueRule {
    pub fn accepts(&self, value: &str) -> bool {
        (self.test)(value)
    }
}

fn is_hex(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

/// `[first][rest]{least,most}` over ASCII bytes: the whole value.
fn made_of(
    value: &str,
    first: fn(u8) -> bool,
    rest: fn(u8) -> bool,
    least_rest: usize,
    most_rest: usize,
) -> bool {
    let bytes = value.as_bytes();
    let Some((head, tail)) = bytes.split_first() else {
        return false;
    };
    first(*head)
        && (least_rest..=most_rest).contains(&tail.len())
        && tail.iter().all(|byte| rest(*byte))
}

/// 8-4-4-4-12 digits of `digit`.
fn uuid_shaped(value: &str, digit: fn(u8) -> bool) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| group.len() == length && group.bytes().all(digit))
}

fn is_uuid(value: &str) -> bool {
    uuid_shaped(value, is_hex)
}

fn is_project_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (32..=64).contains(&bytes.len())
        && bytes.first().copied().is_some_and(is_hex)
        && bytes.last().copied().is_some_and(is_hex)
        && bytes.iter().all(|byte| is_hex(*byte) || *byte == b'-')
}

fn is_keystone_id(value: &str) -> bool {
    (32..=64).contains(&value.len()) && value.bytes().all(is_hex)
}

fn is_domain_id(value: &str) -> bool {
    value == "default" || is_keystone_id(value)
}

fn is_hypervisor_id(value: &str) -> bool {
    is_uuid(value)
        || made_of(
            value,
            |b| (b'1'..=b'9').contains(&b),
            |b| b.is_ascii_digit(),
            0,
            9,
        )
}

fn is_request_id(value: &str) -> bool {
    value.strip_prefix("req-").is_some_and(is_uuid)
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
}

fn is_host(value: &str) -> bool {
    made_of(value, |b| b.is_ascii_alphanumeric(), is_name_byte, 0, 254)
}

fn is_cinder_host(value: &str) -> bool {
    made_of(
        value,
        |b| b.is_ascii_alphanumeric(),
        |b| is_name_byte(b) || matches!(b, b'@' | b'#'),
        0,
        254,
    )
}

fn is_name(value: &str) -> bool {
    made_of(value, |b| b.is_ascii_alphanumeric(), is_name_byte, 0, 127)
}

fn is_region(value: &str) -> bool {
    made_of(value, |b| b.is_ascii_alphanumeric(), is_name_byte, 0, 63)
}

/// `^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:Z|[+-][0-9]{2}:[0-9]{2})?$`.
fn is_time(value: &str) -> bool {
    let shape = |text: &str, pattern: &str| {
        text.len() == pattern.len()
            && text.bytes().zip(pattern.bytes()).all(|(byte, want)| {
                if want == b'9' {
                    byte.is_ascii_digit()
                } else {
                    byte == want
                }
            })
    };
    let Some((main, zone)) = value.get(..19).zip(value.get(19..)) else {
        return false;
    };
    shape(main, "9999-99-99T99:99:99")
        && (zone.is_empty()
            || zone == "Z"
            || ((zone.starts_with('+') || zone.starts_with('-'))
                && shape(zone.get(1..).unwrap_or_default(), "99:99")))
}

fn is_limit(value: &str) -> bool {
    made_of(
        value,
        |b| (b'1'..=b'9').contains(&b),
        |b| b.is_ascii_digit(),
        0,
        3,
    ) && value
        .parse::<u32>()
        .is_ok_and(|limit| limit <= OPENSTACK_MAX_LIST_LIMIT)
}

fn is_volume_status(value: &str) -> bool {
    made_of(
        value,
        |b| b.is_ascii_lowercase(),
        |b| b.is_ascii_lowercase() || matches!(b, b'_' | b'-'),
        0,
        31,
    )
}

/// `^<prefix>[a-z-]{1,32}$`.
fn is_binary(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|rest| {
        (1..=32).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    })
}

fn is_change_id(value: &str) -> bool {
    uuid_shaped(value, is_lower_hex)
}

fn is_disable_reason(value: &str) -> bool {
    made_of(
        value,
        |b| b.is_ascii_alphanumeric(),
        |b| b.is_ascii_alphanumeric() || b" .,:_()/#+=@-".contains(&b),
        0,
        254,
    )
}

const SERVER_STATUSES: &[&str] = &[
    "ACTIVE",
    "BUILD",
    "DELETED",
    "ERROR",
    "HARD_REBOOT",
    "MIGRATING",
    "PASSWORD",
    "PAUSED",
    "REBOOT",
    "REBUILD",
    "RESCUE",
    "RESIZE",
    "REVERT_RESIZE",
    "SHELVED",
    "SHELVED_OFFLOADED",
    "SHUTOFF",
    "SOFT_DELETED",
    "SUSPENDED",
    "UNKNOWN",
    "VERIFY_RESIZE",
];
const IMAGE_STATUSES: &[&str] = &[
    "queued",
    "saving",
    "uploading",
    "importing",
    "active",
    "deactivated",
    "killed",
    "deleted",
    "pending_delete",
];
const PORT_STATUSES: &[&str] = &["ACTIVE", "BUILD", "DOWN", "ERROR", "N/A"];
const INTERFACES: &[&str] = &["public", "internal", "admin"];

const UUID_RULE: ValueRule = ValueRule {
    expected: "an ID such as 358ee736-ba74-40ba-a354-7ead413c5df6",
    test: is_uuid,
};
/// Keystone writes a project's ID as 32 hex digits (64 with an LDAP backend); some deployments
/// give projects a UUID.
const PROJECT_ID_RULE: ValueRule = ValueRule {
    expected: "a project's ID such as 9aee824cac87464292adffc328de1662, never its name",
    test: is_project_id,
};
const DOMAIN_ID_RULE: ValueRule = ValueRule {
    expected: "a domain's ID: default, or 32 hex digits",
    test: is_domain_id,
};
const KEYSTONE_ID_RULE: ValueRule = ValueRule {
    expected: "an ID such as c48e3546b38a41b19856623b528568b9",
    test: is_keystone_id,
};
/// Nova's newer hypervisors have a UUID, and older microversions a number.
const HYPERVISOR_ID_RULE: ValueRule = ValueRule {
    expected: "a hypervisor's ID, which hypervisor list prints",
    test: is_hypervisor_id,
};
/// How Nova writes a request: req- and a UUID. server event list prints them.
const REQUEST_ID_RULE: ValueRule = ValueRule {
    expected: "a request's ID such as req-6e2493c0-6eb6-4345-9deb-90826d851f67, which server event list prints",
    test: is_request_id,
};
const HOST_RULE: ValueRule = ValueRule {
    expected: "a host's name such as compute-01",
    test: is_host,
};
/// Cinder names a volume service host@backend, and a pool host@backend#pool.
const CINDER_HOST_RULE: ValueRule = ValueRule {
    expected: "a host's name such as compute-01@lvmdriver-1",
    test: is_cinder_host,
};
/// A name to filter by. Nova reads it as a regular expression on its database, so it holds no
/// pattern syntax beyond the dots a name can have.
const NAME_RULE: ValueRule = ValueRule {
    expected: "a name such as web-1: letters, digits, dots, dashes and underscores, with no spaces",
    test: is_name,
};
const REGION_RULE: ValueRule = ValueRule {
    expected: "a region's name such as RegionOne",
    test: is_region,
};
const TIME_RULE: ValueRule = ValueRule {
    expected: "a time such as 2026-11-04T12:00:00Z",
    test: is_time,
};
/// Flavors page by their own ID, which their owner chose: m1.tiny, or 1.
const FLAVOR_ID_RULE: ValueRule = ValueRule {
    expected: "a flavor's ID",
    test: is_name,
};
const LIMIT_RULE: ValueRule = ValueRule {
    expected: "a whole number from 1 to 200",
    test: is_limit,
};
const SERVER_STATUS_RULE: ValueRule = ValueRule {
    expected: "one of ACTIVE, BUILD, DELETED, ERROR, HARD_REBOOT, MIGRATING, PASSWORD, PAUSED, REBOOT, REBUILD, RESCUE, RESIZE, REVERT_RESIZE, SHELVED, SHELVED_OFFLOADED, SHUTOFF, SOFT_DELETED, SUSPENDED, UNKNOWN, VERIFY_RESIZE",
    test: |value| SERVER_STATUSES.contains(&value),
};
const VOLUME_STATUS_RULE: ValueRule = ValueRule {
    expected: "a volume's status such as available, in-use or error",
    test: is_volume_status,
};
const IMAGE_STATUS_RULE: ValueRule = ValueRule {
    expected: "one of queued, saving, uploading, importing, active, deactivated, killed, deleted, pending_delete",
    test: |value| IMAGE_STATUSES.contains(&value),
};
const PORT_STATUS_RULE: ValueRule = ValueRule {
    expected: "one of ACTIVE, BUILD, DOWN, ERROR, N/A",
    test: |value| PORT_STATUSES.contains(&value),
};
const INTERFACE_RULE: ValueRule = ValueRule {
    expected: "one of public, internal, admin",
    test: |value| INTERFACES.contains(&value),
};
const NOVA_SERVICE_RULE: ValueRule = ValueRule {
    expected: "a service's binary such as nova-compute or nova-scheduler",
    test: |value| is_binary(value, "nova-"),
};
const CINDER_SERVICE_RULE: ValueRule = ValueRule {
    expected: "a service's binary such as cinder-volume or cinder-scheduler",
    test: |value| is_binary(value, "cinder-"),
};
/// Written in lower case only, because a list prints them that way: one spelling of an instance,
/// so a word-for-word allowlist entry and a protected entry both see it.
const CHANGE_ID_RULE: ValueRule = ValueRule {
    expected:
        "an ID in lower case, such as 358ee736-ba74-40ba-a354-7ead413c5df6, which a list prints",
    test: is_change_id,
};
/// Why a person disabled a service, which Nova keeps and prints. Plain words: it travels in a
/// JSON body, and nothing about it may look like an option or a path.
const DISABLE_REASON_RULE: ValueRule = ValueRule {
    expected: "a short reason in plain words, quoted, such as \"disk failing on compute-01\"",
    test: is_disable_reason,
};

// ---- Routes ---------------------------------------------------------------------------------

/// A bare flag, or an option that takes the word after it (`OpenStackOption`).
#[derive(Debug, Clone, Copy)]
struct OpenStackOption {
    takes_value: bool,
    rule: Option<ValueRule>,
    /// The query parameter its value goes in. `None`: the flag only says how to print.
    param: Option<&'static str>,
    /// What the option sends besides, or what a flag sends.
    sends: &'static [(&'static str, &'static str)],
    /// A header it sends instead, which is how Designate says every project's.
    sends_headers: &'static [(&'static str, &'static str)],
}

const fn value_option(rule: ValueRule, param: &'static str) -> OpenStackOption {
    OpenStackOption {
        takes_value: true,
        rule: Some(rule),
        param: Some(param),
        sends: &[],
        sends_headers: &[],
    }
}

const fn flag(sends: &'static [(&'static str, &'static str)]) -> OpenStackOption {
    OpenStackOption {
        takes_value: false,
        rule: None,
        param: None,
        sends,
        sends_headers: &[],
    }
}

/// A flag that only says how to print: every list already prints its columns.
const LONG_OPTION: OpenStackOption = flag(&[]);
const ALL_PROJECTS_OPTION: OpenStackOption = flag(&[("all_tenants", "1")]);
/// As the real client does: naming a project reads it across tenants.
const PROJECT_FILTER_OPTION: OpenStackOption = OpenStackOption {
    takes_value: true,
    rule: Some(PROJECT_ID_RULE),
    param: Some("project_id"),
    sends: &[("all_tenants", "1")],
    sends_headers: &[],
};
const CROSS_TENANT_OPTIONS: &[&str] = &["all-projects", "project"];
const DESIGNATE_ALL_PROJECTS_OPTION: OpenStackOption = OpenStackOption {
    takes_value: false,
    rule: None,
    param: None,
    sends: &[],
    sends_headers: &[("X-Auth-All-Projects", "true")],
};
const NEUTRON_PROJECT_OPTION: OpenStackOption = value_option(PROJECT_ID_RULE, "project_id");

/// A positional of a route: its name in the route's path ("{id}"), and what it is in a refusal.
#[derive(Debug, Clone, Copy)]
struct OpenStackPositional {
    name: &'static str,
    what: &'static str,
    rule: ValueRule,
}

const SERVER_ID: OpenStackPositional = OpenStackPositional {
    name: "id",
    what: "the server's ID",
    rule: UUID_RULE,
};

const fn id_of(what: &'static str) -> OpenStackPositional {
    OpenStackPositional {
        name: "id",
        what,
        rule: UUID_RULE,
    }
}

/// How a list pages (`OpenStackPaging`).
#[derive(Debug, Clone, Copy)]
struct OpenStackPaging {
    /// Options that make the read cross tenants, so it must say --limit.
    limit_required_with: &'static [&'static str],
    /// Every call must say --limit.
    limit_always_required: bool,
    /// What --marker takes. `None`: the route has --limit and no --marker.
    marker: Option<ValueRule>,
}

const fn paging(
    limit_required_with: &'static [&'static str],
    marker: Option<ValueRule>,
) -> Option<OpenStackPaging> {
    Some(OpenStackPaging {
        limit_required_with,
        limit_always_required: false,
        marker,
    })
}

/// One read OneUptime AI may run on a cloud, with its one call and its closed list of options
/// (`OpenStackRoute`).
#[derive(Debug)]
pub struct OpenStackRoute {
    /// "server list": the command words, space-separated.
    pub command: &'static str,
    pub service: OpenStackApiService,
    /// Under the service's own URL, with {name} for each positional.
    path: &'static str,
    positionals: &'static [OpenStackPositional],
    /// In the order Node's route lists them.
    options: &'static [(&'static str, OpenStackOption)],
    /// Sent on every call of this route.
    fixed_query: &'static [(&'static str, &'static str)],
    /// Under which key a list answers; `None` for one object.
    pub list_key: Option<&'static str>,
    /// `None`: the API does not page this list, so it takes no limit.
    paging: Option<OpenStackPaging>,
    /// A list that must say whose it is: at least one of these options.
    scope_options: &'static [&'static str],
    /// Its output can hold secrets, which the output redactor masks.
    pub redacted: bool,
    /// What it reads, in the policy's reason: "instances from Nova".
    reads: &'static str,
}

impl OpenStackRoute {
    /// Whether `--marker value` reads on after the row it names: this list has that option, and
    /// it takes the value.
    pub fn takes_marker(&self, value: &str) -> bool {
        let paging = self.paging.as_ref();
        paging
            .and_then(|paging| paging.marker.as_ref())
            .is_some_and(|marker| marker.accepts(value))
    }
}

const fn route(
    command: &'static str,
    service: OpenStackApiService,
    path: &'static str,
    reads: &'static str,
) -> OpenStackRoute {
    OpenStackRoute {
        command,
        service,
        path,
        positionals: &[],
        options: &[],
        fixed_query: &[],
        list_key: None,
        paging: None,
        scope_options: &[],
        redacted: false,
        reads,
    }
}

/// Every read OneUptime AI may run on a cloud (`OPENSTACK_COMMAND_ROUTES`). A change is on
/// [`OPENSTACK_CHANGE_ROUTES`], and anything else is Denied.
pub static OPENSTACK_COMMAND_ROUTES: &[OpenStackRoute] = &[
    // Shared file systems (Manila), where a cloud's catalog names it.
    OpenStackRoute {
        options: &[
            ("all-projects", ALL_PROJECTS_OPTION),
            ("project", PROJECT_FILTER_OPTION),
            ("status", value_option(NAME_RULE, "status")),
            ("name", value_option(NAME_RULE, "name")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("shares"),
        paging: paging(CROSS_TENANT_OPTIONS, None),
        ..route(
            "share list",
            Service::Sharev2,
            "/shares/detail",
            "shares from Manila",
        )
    },
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        list_key: Some("services"),
        ..route(
            "share service list",
            Service::Sharev2,
            "/services",
            "Manila's services and whether each is up",
        )
    },
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        list_key: Some("pools"),
        ..route(
            "share pool list",
            Service::Sharev2,
            "/scheduler-stats/pools/detail",
            "Manila's storage pools",
        )
    },
    // DNS (Designate), where a cloud's catalog names it.
    OpenStackRoute {
        options: &[
            ("all-projects", DESIGNATE_ALL_PROJECTS_OPTION),
            ("status", value_option(NAME_RULE, "status")),
            ("name", value_option(NAME_RULE, "name")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("zones"),
        paging: paging(&["all-projects"], Some(UUID_RULE)),
        ..route(
            "zone list",
            Service::Dns,
            "/v2/zones",
            "DNS zones from Designate",
        )
    },
    OpenStackRoute {
        positionals: &[OpenStackPositional {
            name: "zone",
            what: "the zone's ID",
            rule: UUID_RULE,
        }],
        options: &[
            ("all-projects", DESIGNATE_ALL_PROJECTS_OPTION),
            ("status", value_option(NAME_RULE, "status")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("recordsets"),
        paging: paging(&[], Some(UUID_RULE)),
        ..route(
            "recordset list",
            Service::Dns,
            "/v2/zones/{zone}/recordsets",
            "one zone's recordsets from Designate",
        )
    },
    // Object storage (Swift), where a cloud's catalog names it: its URL is one project's account.
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        fixed_query: &[("format", "json")],
        list_key: Some("containers"),
        paging: paging(&[], Some(NAME_RULE)),
        ..route(
            "container list",
            Service::ObjectStore,
            "",
            "this credential's own project's containers from Swift",
        )
    },
    // Databases (Trove), where a cloud's catalog names it. Every project's: only an admin may.
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        fixed_query: &[("include_clustered", "False"), ("deleted", "False")],
        list_key: Some("instances"),
        paging: paging(&[], Some(UUID_RULE)),
        ..route(
            "database instance list",
            Service::Database,
            "/mgmt/instances",
            "every project's databases from Trove",
        )
    },
    // Metrics (Gnocchi), where a cloud's catalog names it.
    OpenStackRoute {
        fixed_query: &[("details", "true")],
        ..route(
            "metric status",
            Service::Metric,
            "/v1/status",
            "Gnocchi's backlog and processors",
        )
    },
    // Compute (Nova).
    OpenStackRoute {
        options: &[
            ("all-projects", ALL_PROJECTS_OPTION),
            ("project", PROJECT_FILTER_OPTION),
            ("host", value_option(HOST_RULE, "host")),
            ("status", value_option(SERVER_STATUS_RULE, "status")),
            ("name", value_option(NAME_RULE, "name")),
            ("uuid", value_option(UUID_RULE, "uuid")),
            (
                "availability-zone",
                value_option(NAME_RULE, "availability_zone"),
            ),
            ("changes-since", value_option(TIME_RULE, "changes-since")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("servers"),
        paging: paging(CROSS_TENANT_OPTIONS, Some(UUID_RULE)),
        redacted: true,
        ..route(
            "server list",
            Service::Compute,
            "/servers/detail",
            "instances from Nova",
        )
    },
    OpenStackRoute {
        positionals: &[SERVER_ID],
        redacted: true,
        ..route(
            "server show",
            Service::Compute,
            "/servers/{id}",
            "one instance from Nova",
        )
    },
    OpenStackRoute {
        positionals: &[SERVER_ID],
        options: &[
            ("changes-since", value_option(TIME_RULE, "changes-since")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("instanceActions"),
        ..route(
            "server event list",
            Service::Compute,
            "/servers/{id}/os-instance-actions",
            "what was done to one instance, from Nova",
        )
    },
    OpenStackRoute {
        positionals: &[
            SERVER_ID,
            OpenStackPositional {
                name: "request",
                what: "the request's ID",
                rule: REQUEST_ID_RULE,
            },
        ],
        redacted: true,
        ..route(
            "server event show",
            Service::Compute,
            "/servers/{id}/os-instance-actions/{request}",
            "one thing done to one instance, from Nova",
        )
    },
    OpenStackRoute {
        options: &[
            ("host", value_option(HOST_RULE, "host")),
            ("service", value_option(NOVA_SERVICE_RULE, "binary")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("services"),
        ..route(
            "compute service list",
            Service::Compute,
            "/os-services",
            "Nova's services and whether each is up",
        )
    },
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        list_key: Some("hypervisors"),
        paging: paging(&[], Some(HYPERVISOR_ID_RULE)),
        ..route(
            "hypervisor list",
            Service::Compute,
            "/os-hypervisors/detail",
            "hypervisors from Nova",
        )
    },
    OpenStackRoute {
        positionals: &[OpenStackPositional {
            name: "id",
            what: "the hypervisor's ID",
            rule: HYPERVISOR_ID_RULE,
        }],
        ..route(
            "hypervisor show",
            Service::Compute,
            "/os-hypervisors/{id}",
            "one hypervisor from Nova",
        )
    },
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        list_key: Some("aggregates"),
        ..route(
            "aggregate list",
            Service::Compute,
            "/os-aggregates",
            "host aggregates from Nova",
        )
    },
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        list_key: Some("availabilityZoneInfo"),
        ..route(
            "availability zone list",
            Service::Compute,
            "/os-availability-zone/detail",
            "availability zones and their services from Nova",
        )
    },
    OpenStackRoute {
        options: &[
            ("all", flag(&[("is_public", "None")])),
            ("long", LONG_OPTION),
        ],
        list_key: Some("flavors"),
        paging: paging(&[], Some(FLAVOR_ID_RULE)),
        ..route(
            "flavor list",
            Service::Compute,
            "/flavors/detail",
            "flavors from Nova",
        )
    },
    // Placement.
    OpenStackRoute {
        options: &[
            ("name", value_option(NAME_RULE, "name")),
            ("uuid", value_option(UUID_RULE, "uuid")),
        ],
        list_key: Some("resource_providers"),
        ..route(
            "resource provider list",
            Service::Placement,
            "/resource_providers",
            "resource providers from Placement",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the resource provider's ID")],
        ..route(
            "resource provider show",
            Service::Placement,
            "/resource_providers/{id}",
            "one resource provider from Placement",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the resource provider's ID")],
        ..route(
            "resource provider usage show",
            Service::Placement,
            "/resource_providers/{id}/usages",
            "what one resource provider has allocated, from Placement",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the resource provider's ID")],
        ..route(
            "resource provider inventory list",
            Service::Placement,
            "/resource_providers/{id}/inventories",
            "what one resource provider has, from Placement",
        )
    },
    // Network (Neutron).
    OpenStackRoute {
        options: &[
            ("host", value_option(HOST_RULE, "host")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("agents"),
        paging: paging(&[], Some(UUID_RULE)),
        ..route(
            "network agent list",
            Service::Network,
            "/agents",
            "Neutron's agents and whether each is alive",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the agent's ID")],
        ..route(
            "network agent show",
            Service::Network,
            "/agents/{id}",
            "one Neutron agent",
        )
    },
    OpenStackRoute {
        options: &[
            ("project", NEUTRON_PROJECT_OPTION),
            ("name", value_option(NAME_RULE, "name")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("networks"),
        paging: paging(&[], Some(UUID_RULE)),
        ..route(
            "network list",
            Service::Network,
            "/networks",
            "networks from Neutron",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the network's ID")],
        ..route(
            "network show",
            Service::Network,
            "/networks/{id}",
            "one network from Neutron",
        )
    },
    OpenStackRoute {
        options: &[
            ("network", value_option(UUID_RULE, "network_id")),
            ("project", NEUTRON_PROJECT_OPTION),
            ("long", LONG_OPTION),
        ],
        list_key: Some("subnets"),
        paging: paging(&[], Some(UUID_RULE)),
        ..route(
            "subnet list",
            Service::Network,
            "/subnets",
            "subnets from Neutron",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the subnet's ID")],
        ..route(
            "subnet show",
            Service::Network,
            "/subnets/{id}",
            "one subnet from Neutron",
        )
    },
    OpenStackRoute {
        options: &[
            ("project", NEUTRON_PROJECT_OPTION),
            ("name", value_option(NAME_RULE, "name")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("routers"),
        paging: paging(&[], Some(UUID_RULE)),
        ..route(
            "router list",
            Service::Network,
            "/routers",
            "routers from Neutron",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the router's ID")],
        ..route(
            "router show",
            Service::Network,
            "/routers/{id}",
            "one router from Neutron",
        )
    },
    OpenStackRoute {
        options: &[
            ("project", NEUTRON_PROJECT_OPTION),
            ("router", value_option(UUID_RULE, "router_id")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("floatingips"),
        paging: paging(&[], Some(UUID_RULE)),
        ..route(
            "floating ip list",
            Service::Network,
            "/floatingips",
            "floating IPs from Neutron",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the floating IP's ID")],
        ..route(
            "floating ip show",
            Service::Network,
            "/floatingips/{id}",
            "one floating IP from Neutron",
        )
    },
    OpenStackRoute {
        options: &[
            ("network", value_option(UUID_RULE, "network_id")),
            ("server", value_option(UUID_RULE, "device_id")),
            ("router", value_option(UUID_RULE, "device_id")),
            ("device-id", value_option(UUID_RULE, "device_id")),
            ("host", value_option(HOST_RULE, "binding:host_id")),
            ("project", NEUTRON_PROJECT_OPTION),
            ("status", value_option(PORT_STATUS_RULE, "status")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("ports"),
        paging: Some(OpenStackPaging {
            limit_required_with: &[],
            limit_always_required: true,
            marker: Some(UUID_RULE),
        }),
        scope_options: &[
            "network",
            "server",
            "router",
            "device-id",
            "host",
            "project",
        ],
        ..route(
            "port list",
            Service::Network,
            "/ports",
            "the ports of one network, server, router, host or project, from Neutron",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the port's ID")],
        ..route(
            "port show",
            Service::Network,
            "/ports/{id}",
            "one port from Neutron",
        )
    },
    OpenStackRoute {
        options: &[("project", NEUTRON_PROJECT_OPTION)],
        list_key: Some("network_ip_availabilities"),
        ..route(
            "ip availability list",
            Service::Network,
            "/network-ip-availabilities",
            "how full each network's address pools are, from Neutron",
        )
    },
    // Block storage (Cinder).
    OpenStackRoute {
        options: &[
            ("all-projects", ALL_PROJECTS_OPTION),
            ("project", PROJECT_FILTER_OPTION),
            ("status", value_option(VOLUME_STATUS_RULE, "status")),
            ("name", value_option(NAME_RULE, "name")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("volumes"),
        paging: paging(CROSS_TENANT_OPTIONS, Some(UUID_RULE)),
        redacted: true,
        ..route(
            "volume list",
            Service::Volume,
            "/volumes/detail",
            "volumes from Cinder",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the volume's ID")],
        redacted: true,
        ..route(
            "volume show",
            Service::Volume,
            "/volumes/{id}",
            "one volume from Cinder",
        )
    },
    OpenStackRoute {
        options: &[
            ("host", value_option(CINDER_HOST_RULE, "host")),
            ("service", value_option(CINDER_SERVICE_RULE, "binary")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("services"),
        ..route(
            "volume service list",
            Service::Volume,
            "/os-services",
            "Cinder's services and whether each is up",
        )
    },
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        fixed_query: &[("detail", "true")],
        list_key: Some("pools"),
        ..route(
            "volume backend pool list",
            Service::Volume,
            "/scheduler-stats/get_pools",
            "storage pools and how full each is, from Cinder",
        )
    },
    OpenStackRoute {
        options: &[
            ("all-projects", ALL_PROJECTS_OPTION),
            ("project", PROJECT_FILTER_OPTION),
            ("status", value_option(VOLUME_STATUS_RULE, "status")),
            ("volume", value_option(UUID_RULE, "volume_id")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("snapshots"),
        paging: paging(CROSS_TENANT_OPTIONS, Some(UUID_RULE)),
        ..route(
            "volume snapshot list",
            Service::Volume,
            "/snapshots/detail",
            "volume snapshots from Cinder",
        )
    },
    OpenStackRoute {
        options: &[
            ("all-projects", ALL_PROJECTS_OPTION),
            ("project", PROJECT_FILTER_OPTION),
            ("status", value_option(VOLUME_STATUS_RULE, "status")),
            ("volume", value_option(UUID_RULE, "volume_id")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("backups"),
        paging: paging(CROSS_TENANT_OPTIONS, Some(UUID_RULE)),
        ..route(
            "volume backup list",
            Service::Volume,
            "/backups/detail",
            "volume backups from Cinder",
        )
    },
    // Images (Glance).
    OpenStackRoute {
        options: &[
            ("status", value_option(IMAGE_STATUS_RULE, "status")),
            ("name", value_option(NAME_RULE, "name")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("images"),
        paging: paging(&[], Some(UUID_RULE)),
        redacted: true,
        ..route(
            "image list",
            Service::Image,
            "/images",
            "images from Glance",
        )
    },
    OpenStackRoute {
        positionals: &[id_of("the image's ID")],
        redacted: true,
        ..route(
            "image show",
            Service::Image,
            "/images/{id}",
            "one image from Glance",
        )
    },
    // Identity (Keystone): the cloud's shape. Never who may do what.
    OpenStackRoute {
        options: &[
            ("interface", value_option(INTERFACE_RULE, "interface")),
            ("region", value_option(REGION_RULE, "region_id")),
            ("service", value_option(KEYSTONE_ID_RULE, "service_id")),
        ],
        list_key: Some("endpoints"),
        ..route(
            "endpoint list",
            Service::Identity,
            "/endpoints",
            "the cloud's API endpoints from Keystone",
        )
    },
    OpenStackRoute {
        options: &[("long", LONG_OPTION)],
        list_key: Some("services"),
        ..route(
            "service list",
            Service::Identity,
            "/services",
            "the cloud's services from Keystone",
        )
    },
    OpenStackRoute {
        list_key: Some("regions"),
        ..route(
            "region list",
            Service::Identity,
            "/regions",
            "the cloud's regions from Keystone",
        )
    },
    OpenStackRoute {
        options: &[
            ("domain", value_option(DOMAIN_ID_RULE, "domain_id")),
            ("name", value_option(NAME_RULE, "name")),
            ("long", LONG_OPTION),
        ],
        list_key: Some("projects"),
        ..route(
            "project list",
            Service::Identity,
            "/projects",
            "projects from Keystone",
        )
    },
    OpenStackRoute {
        positionals: &[OpenStackPositional {
            name: "id",
            what: "the project's ID",
            rule: PROJECT_ID_RULE,
        }],
        ..route(
            "project show",
            Service::Identity,
            "/projects/{id}",
            "one project from Keystone",
        )
    },
    OpenStackRoute {
        list_key: Some("domains"),
        ..route(
            "domain list",
            Service::Identity,
            "/domains",
            "domains from Keystone",
        )
    },
];

/// The route these command words name exactly (`ROUTE_BY_COMMAND`): a word "server list",
/// quoted, never reads as the two words.
fn route_named(words: &[String]) -> Option<&'static OpenStackRoute> {
    OPENSTACK_COMMAND_ROUTES.iter().find(|route| {
        let mut command = route.command.split(' ');
        words
            .iter()
            .all(|word| command.next() == Some(word.as_str()))
            && command.next().is_none()
    })
}

/// What may be read, for refusals (the read guide has the options).
pub static OPENSTACK_READABLE_COMMANDS_SUMMARY: LazyLock<String> = LazyLock::new(|| {
    format!(
        "What it may run: {}",
        OPENSTACK_COMMAND_ROUTES
            .iter()
            .map(|route| route.command)
            .collect::<Vec<_>>()
            .join(", ")
    )
});

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(command: &str) -> Vec<String> {
        tokenize_resource_command(command).unwrap_or_default()
    }

    #[test]
    fn a_read_becomes_one_get_with_its_values_in_the_commands_order() -> Result<(), String> {
        let request = parse_openstack_command(&argv(
            "openstack server list --all-projects --host compute-01 --limit 50 -f json",
        ))?;
        assert_eq!(request.method, "GET");
        assert_eq!(request.path, "/servers/detail");
        assert_eq!(
            request.query,
            vec![
                ("all_tenants".to_string(), "1".to_string()),
                ("host".to_string(), "compute-01".to_string()),
                ("limit".to_string(), "50".to_string()),
            ]
        );
        assert_eq!(request.output_format, Some(OpenStackOutputFormat::Json));
        assert_eq!(request.limit, Some(50));
        let request = parse_openstack_command(&argv(
            "openstack server event show 358ee736-ba74-40ba-a354-7ead413c5df6 req-6e2493c0-6eb6-4345-9deb-90826d851f67",
        ));
        assert_eq!(
            request.map(|request| request.path),
            Ok("/servers/358ee736-ba74-40ba-a354-7ead413c5df6/os-instance-actions/req-6e2493c0-6eb6-4345-9deb-90826d851f67".to_string())
        );
        Ok(())
    }

    #[test]
    fn a_change_has_one_spelling_and_one_call() -> Result<(), String> {
        let request = parse_openstack_command(&argv(
            "openstack server evacuate 358ee736-ba74-40ba-a354-7ead413c5df6 4d955c70-df91-45ae-be57-044f4bcaefec --host compute-02",
        ))?;
        assert_eq!(request.method, "POST");
        assert_eq!(request.paths.len(), 2);
        assert_eq!(
            request.body,
            Some(json!({"evacuate": {"host": "compute-02"}}))
        );
        assert!(request
            .change
            .is_some_and(|change| change.requires_human && change.is_move));
        let result = OPENSTACK_COMMAND_POLICY.evaluate_argv(&argv(
            "openstack server migrate 358ee736-ba74-40ba-a354-7ead413c5df6",
        ));
        assert_eq!(result.tier, ResourceCommandTier::RiskyWrite);
        assert_eq!(
            result.targets,
            vec![
                "instance:358ee736-ba74-40ba-a354-7ead413c5df6".to_string(),
                SCHEDULER_CHOOSES_DESTINATION.to_string()
            ]
        );
        assert_eq!(
            get_openstack_dry_run_command(
                "openstack network agent set --disable 358ee736-ba74-40ba-a354-7ead413c5df6"
            ),
            Some(
                "openstack dry-run network agent set --disable 358ee736-ba74-40ba-a354-7ead413c5df6"
                    .to_string()
            )
        );
        assert_eq!(get_openstack_dry_run_command("openstack server list"), None);
        Ok(())
    }

    #[test]
    fn the_live_scope_holds_a_change_to_what_the_agent_read() {
        let live = OpenStackLiveTarget {
            target: "instance:358ee736-ba74-40ba-a354-7ead413c5df6".to_string(),
            project_id: Some("9aee824cac87464292adffc328de1662".to_string()),
            hosts: vec!["compute-01.example.internal".to_string()],
        };
        let said = get_openstack_live_scope_refusal(
            "openstack server start x",
            std::slice::from_ref(&live),
            &["host:compute-01".to_string()],
            &[],
        );
        assert!(said.is_some_and(|said| said.contains("on host compute-01.example.internal")));
        assert_eq!(
            get_openstack_live_scope_refusal(
                "openstack server start x",
                std::slice::from_ref(&live),
                &[],
                &["project:9aee824c*".to_string()],
            ),
            None
        );
        assert!(is_protected_openstack_target(
            "destination:compute-01",
            "HOST:compute-01.example.internal"
        ));
        assert!(!is_openstack_target_in_write_scope(
            SCHEDULER_CHOOSES_DESTINATION,
            &["host:compute-*".to_string()]
        ));

        // Cover target-entry validation, protected/write-scope checks, and missing-fact refusals.
        assert_eq!(
            describe_openstack_target_entry_problem("host:compute-*.internal"),
            None
        );
        assert_eq!(
            describe_openstack_target_entry_problem("project:9aee824c*"),
            None
        );
        assert_eq!(
            describe_openstack_target_entry_problem("instance:358ee736-*"),
            None
        );
        assert!(describe_openstack_target_entry_problem("badprefix").is_some());
        assert!(describe_openstack_target_entry_problem("host:bad/host").is_some());
        assert!(describe_openstack_target_entry_problem("project:not-hex!").is_some());

        assert!(is_protected_openstack_target(
            SCHEDULER_CHOOSES_DESTINATION,
            "host:compute-01"
        ));
        assert!(!is_protected_openstack_target(
            "host:compute-01",
            "project:9aee824c"
        ));
        assert!(is_openstack_target_in_write_scope(
            "instance:abc",
            &["instance:ab*".to_string()]
        ));
        assert!(is_openstack_target_in_write_scope(
            "agent:abc",
            &["host:compute-01".to_string()]
        ));
        assert!(is_openstack_target_in_write_scope(
            "host:compute-01.example.internal",
            &["host:compute-*".to_string()]
        ));
        assert!(is_openstack_target_in_write_scope(
            "destination:compute-01",
            &["project:9aee824c".to_string()]
        ));
        assert!(is_openstack_target_in_write_scope(
            "destination:compute-01",
            &["host:compute-01".to_string()]
        ));
        assert!(!is_openstack_target_in_write_scope("unknown:x", &[]));

        // Missing project_id or missing hosts fail closed against protected project/host entries.
        let unknown_live = OpenStackLiveTarget {
            target: "instance:358ee736-ba74-40ba-a354-7ead413c5df6".to_string(),
            project_id: None,
            hosts: vec![],
        };
        assert!(get_openstack_live_scope_refusal(
            "openstack server start x",
            std::slice::from_ref(&unknown_live),
            &["project:9aee824c*".to_string()],
            &[],
        )
        .is_some_and(|r| r.contains("could not read which project")));
        assert!(get_openstack_live_scope_refusal(
            "openstack server start x",
            std::slice::from_ref(&unknown_live),
            &["host:compute-01".to_string()],
            &[],
        )
        .is_some_and(|r| r.contains("could not read which host")));
        assert!(get_openstack_live_scope_refusal(
            "openstack server start x",
            std::slice::from_ref(&live),
            &["project:9aee824c*".to_string()],
            &[],
        )
        .is_some_and(|r| r.contains("in project 9aee824c")));
        assert!(get_openstack_live_scope_refusal(
            "openstack server start x",
            std::slice::from_ref(&live),
            &["instance:358ee736*".to_string()],
            &[],
        )
        .is_some_and(|r| r.contains("protects")));
        assert!(get_openstack_live_scope_refusal(
            "openstack server start x",
            std::slice::from_ref(&live),
            &[],
            &["host:other-node".to_string()],
        )
        .is_some_and(|r| r.contains("outside the targets")));

        for (svc, expected) in [
            (OpenStackApiService::Compute, "compute"),
            (OpenStackApiService::Placement, "placement"),
            (OpenStackApiService::Network, "network"),
            (OpenStackApiService::Volume, "volume"),
            (OpenStackApiService::Image, "image"),
            (OpenStackApiService::Identity, "identity"),
            (OpenStackApiService::Sharev2, "sharev2"),
            (OpenStackApiService::Dns, "dns"),
            (OpenStackApiService::ObjectStore, "object-store"),
            (OpenStackApiService::Database, "database"),
            (OpenStackApiService::Metric, "metric"),
        ] {
            assert_eq!(svc.as_str(), expected);
        }
        assert_eq!(OpenStackOutputFormat::Table.as_str(), "table");
        assert_eq!(OpenStackOutputFormat::Json.as_str(), "json");

        // Route & option builder helpers construct expected descriptors.
        let opt = value_option(UUID_RULE, "id");
        assert!(opt.takes_value);
        assert_eq!(opt.param, Some("id"));
        let fl = flag(&[("all_tenants", "1")]);
        assert!(!fl.takes_value);
        let pos = id_of("the volume's ID");
        assert_eq!(pos.name, "id");
        let pg = paging(&["all-projects"], Some(UUID_RULE));
        assert!(pg.is_some_and(|p| p.marker.is_some()));
        let rt = route(
            "server list",
            OpenStackApiService::Compute,
            "/servers",
            "servers",
        );
        assert_eq!(rt.command, "server list");
        assert!(!rt.redacted);
    }
}
