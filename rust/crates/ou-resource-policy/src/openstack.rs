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

use crate::core::{
    denied_result, glob_matches_target, js_trim, render_resource_display_command,
    tokenize_resource_command, utf16_len, ResourceCommandPolicyResult, MAX_COMMAND_LENGTH_CHARS,
    MAX_RESOURCE_COMMAND_TOKENS,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::LazyLock;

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

use OpenStackApiService as Service;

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

// ---- Changes --------------------------------------------------------------------------------

/// The values a change's spelling held.
#[derive(Debug, Clone, Default)]
struct ChangeValues {
    servers: Vec<String>,
    host: Option<String>,
    agent: Option<String>,
    reason: Option<String>,
    destination: Option<String>,
}

/// The call a change is.
struct ChangeCall {
    service: OpenStackApiService,
    method: &'static str,
    paths: Vec<String>,
    body: Value,
    microversion: Option<&'static str>,
    /// What it does, in the policy's reason.
    does: String,
}

/// One change OneUptime AI may make on a cloud, with the call it is (`OpenStackChangeRoute`).
#[derive(Debug)]
pub struct OpenStackChangeRoute {
    /// Its one spelling after "openstack": exact words, with {server}, {servers}, {host},
    /// {agent} and {reason} where a value goes.
    pub spelling: &'static str,
    /// Its words as a label: "server reboot --hard". The change's route.
    pub route: &'static str,
    pub tier: ResourceCommandTier,
    /// Whether [--host HOST] may follow, naming where it lands.
    pub takes_destination: bool,
    /// Whether every use always asks a person.
    pub always_asks: bool,
    build: fn(&ChangeValues) -> ChangeCall,
}

fn server_action_path(id: &str) -> String {
    format!("/servers/{id}/action")
}

fn first_server(values: &ChangeValues) -> &str {
    values.servers.first().map_or("", String::as_str)
}

fn server_action(values: &ChangeValues, body: Value, does: &str) -> ChangeCall {
    ChangeCall {
        service: OpenStackApiService::Compute,
        method: "POST",
        paths: vec![server_action_path(first_server(values))],
        body,
        microversion: None,
        does: does.to_string(),
    }
}

/// Every change OneUptime AI may make on a cloud, with the call each one is
/// (`OPENSTACK_CHANGE_ROUTES`). There is no other: a command that is not one of these is Denied,
/// whoever approves it.
pub static OPENSTACK_CHANGE_ROUTES: &[OpenStackChangeRoute] = &[
    OpenStackChangeRoute {
        spelling: "server start {server}",
        route: "server start",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "os-start": null }),
                "starts one stopped instance",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server reboot --soft {server}",
        route: "server reboot --soft",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "reboot": { "type": "SOFT" } }),
                "asks one instance's guest to restart",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server reboot --hard {server}",
        route: "server reboot --hard",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "reboot": { "type": "HARD" } }),
                "power-cycles one instance, whatever its guest is doing",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server migrate {server}",
        route: "server migrate",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: true,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "migrate": values.destination.as_ref().map(|host| json!({ "host": host })) }),
                "stops one instance and moves it to another host, where it waits in VERIFY_RESIZE for a person to confirm",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server migrate live {server}",
        route: "server migrate live",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: true,
        always_asks: false,
        build: |values| {
            server_action(
                values,
                json!({ "os-migrateLive": { "host": values.destination, "block_migration": "auto" } }),
                "moves one running instance to another host",
            )
        },
    },
    OpenStackChangeRoute {
        spelling: "server evacuate {servers}",
        route: "server evacuate",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: true,
        always_asks: true,
        build: |values| {
            ChangeCall {
            service: OpenStackApiService::Compute,
            method: "POST",
            paths: values
                .servers
                .iter()
                .map(|id| server_action_path(id))
                .collect(),
            body: json!({
                "evacuate": values.destination.as_ref().map_or_else(|| json!({}), |host| json!({ "host": host }))
            }),
            microversion: None,
            does: format!(
                "rebuilds {} {} of a dead host on another, which loses what was on their local disks",
                values.servers.len(),
                if values.servers.len() == 1 {
                    "instance"
                } else {
                    "instances"
                }
            ),
        }
        },
    },
    OpenStackChangeRoute {
        spelling: "compute service set --enable {host} nova-compute",
        route: "compute service set --enable",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| ChangeCall {
            service: OpenStackApiService::Compute,
            method: "PUT",
            paths: vec!["/os-services/enable".to_string()],
            body: json!({ "host": values.host, "binary": OPENSTACK_CHANGEABLE_COMPUTE_SERVICE }),
            microversion: Some(OPENSTACK_SERVICE_ACTION_MICROVERSION),
            does: "lets the scheduler place instances on one host again, and moves nothing"
                .to_string(),
        },
    },
    OpenStackChangeRoute {
        spelling: "compute service set --disable --disable-reason {reason} {host} nova-compute",
        route: "compute service set --disable",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| {
            ChangeCall {
            service: OpenStackApiService::Compute,
            method: "PUT",
            paths: vec!["/os-services/disable-log-reason".to_string()],
            body: json!({
                "host": values.host,
                "binary": OPENSTACK_CHANGEABLE_COMPUTE_SERVICE,
                "disabled_reason": values.reason,
            }),
            microversion: Some(OPENSTACK_SERVICE_ACTION_MICROVERSION),
            does: "stops the scheduler placing new instances on one host, and leaves those on it running"
                .to_string(),
        }
        },
    },
    OpenStackChangeRoute {
        spelling: "network agent set --enable {agent}",
        route: "network agent set --enable",
        tier: ResourceCommandTier::SafeWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| ChangeCall {
            service: OpenStackApiService::Network,
            method: "PUT",
            paths: vec![format!(
                "/agents/{}",
                values.agent.as_deref().unwrap_or_default()
            )],
            body: json!({ "agent": { "admin_state_up": true } }),
            microversion: None,
            does: "turns one Neutron agent back on".to_string(),
        },
    },
    OpenStackChangeRoute {
        spelling: "network agent set --disable {agent}",
        route: "network agent set --disable",
        tier: ResourceCommandTier::RiskyWrite,
        takes_destination: false,
        always_asks: false,
        build: |values| ChangeCall {
            service: OpenStackApiService::Network,
            method: "PUT",
            paths: vec![format!(
                "/agents/{}",
                values.agent.as_deref().unwrap_or_default()
            )],
            body: json!({ "agent": { "admin_state_up": false } }),
            microversion: None,
            does: "turns one Neutron agent off, so what it serves is not scheduled to it"
                .to_string(),
        },
    },
];

/// The words that open a change: a command that starts with one is judged as one.
const CHANGE_HEADS: &[&[&str]] = &[
    &["server", "start"],
    &["server", "reboot"],
    &["server", "migrate"],
    &["server", "evacuate"],
    &["compute", "service", "set"],
    &["network", "agent", "set"],
];

fn change_routes_of(head: &[&str]) -> Vec<&'static OpenStackChangeRoute> {
    let opening = format!("{} ", head.join(" "));
    OPENSTACK_CHANGE_ROUTES
        .iter()
        .filter(|route| route.spelling.starts_with(&opening))
        .collect()
}

/// `spellChange`: a route's spelling as a person writes it, upper case where a value goes.
fn spell_change(route: &OpenStackChangeRoute) -> String {
    let spelled = route
        .spelling
        .replace("{servers}", "SERVER-ID...")
        .replace("{server}", "SERVER-ID")
        .replace("{host}", "HOST")
        .replace("{agent}", "AGENT-ID")
        .replace("{reason}", "\"REASON\"");
    format!(
        "openstack {spelled}{}",
        if route.takes_destination {
            " [--host HOST]"
        } else {
            ""
        }
    )
}

/// Every change OneUptime AI may make, spelled, for refusals (`OPENSTACK_CHANGES_SUMMARY`).
pub static OPENSTACK_CHANGES_SUMMARY: LazyLock<String> = LazyLock::new(|| {
    OPENSTACK_CHANGE_ROUTES
        .iter()
        .map(spell_change)
        .collect::<Vec<_>>()
        .join("; ")
});

/// How far into the words a spelling was read before it stopped, and what was wrong with the
/// word it stopped at, when it was a value.
#[derive(Debug, Clone)]
struct SpellingFailure {
    read_to: i64,
    reason: Option<String>,
}

/// `shorten`: a word shown inside a refusal, cut so a huge argument cannot flood it.
fn shorten(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() > 80 {
        format!("{}...", String::from_utf16_lossy(&units[..77]))
    } else {
        text.to_string()
    }
}

fn refuse_value(at: usize, what: &str, rule: &ValueRule, word: Option<&String>) -> SpellingFailure {
    SpellingFailure {
        read_to: at as i64,
        reason: Some(format!(
            "{what} must be {}{}",
            rule.expected,
            word.map_or_else(String::new, |word| format!(" (got \"{}\")", shorten(word)))
        )),
    }
}

/// `readChangeSpelling`: whether these words (after "openstack") are this route's one spelling.
/// Every word is compared exactly and in order, and only [--host HOST] and then
/// [--os-region-name REGION] may follow the spelling.
fn read_change_spelling(
    route: &OpenStackChangeRoute,
    words: &[String],
) -> Result<(ChangeValues, Option<String>), SpellingFailure> {
    let mut values = ChangeValues::default();
    let mut at = 0usize;
    for piece in route.spelling.split(' ') {
        let word = words.get(at);
        match piece {
            "{servers}" => {
                while let Some(id) = words.get(at).filter(|word| !word.starts_with('-')) {
                    if !CHANGE_ID_RULE.accepts(id) {
                        return Err(refuse_value(at, "each instance", &CHANGE_ID_RULE, Some(id)));
                    }
                    if values.servers.contains(id) {
                        return Err(SpellingFailure {
                            read_to: at as i64,
                            reason: Some(format!(
                                "\"{id}\" is named twice: name each instance once"
                            )),
                        });
                    }
                    if values.servers.len() >= OPENSTACK_MAX_INSTANCES_PER_EVACUATION {
                        return Err(SpellingFailure {
                            read_to: at as i64,
                            reason: Some(format!(
                                "one evacuation names at most {OPENSTACK_MAX_INSTANCES_PER_EVACUATION} instances: propose the rest as another command of the plan"
                            )),
                        });
                    }
                    values.servers.push(id.clone());
                    at += 1;
                }
                if values.servers.is_empty() {
                    return Err(refuse_value(
                        at,
                        "each instance",
                        &CHANGE_ID_RULE,
                        words.get(at),
                    ));
                }
            }
            "{server}" => match word.filter(|word| CHANGE_ID_RULE.accepts(word)) {
                Some(word) => {
                    values.servers.push(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the instance", &CHANGE_ID_RULE, word)),
            },
            "{agent}" => match word.filter(|word| CHANGE_ID_RULE.accepts(word)) {
                Some(word) => {
                    values.agent = Some(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the agent", &CHANGE_ID_RULE, word)),
            },
            "{host}" => match word.filter(|word| HOST_RULE.accepts(word)) {
                Some(word) => {
                    values.host = Some(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the host", &HOST_RULE, word)),
            },
            "{reason}" => match word.filter(|word| DISABLE_REASON_RULE.accepts(word)) {
                Some(word) => {
                    values.reason = Some(word.clone());
                    at += 1;
                }
                None => return Err(refuse_value(at, "the reason", &DISABLE_REASON_RULE, word)),
            },
            literal => {
                if word.map(String::as_str) != Some(literal) {
                    return Err(SpellingFailure {
                        read_to: at as i64,
                        reason: None,
                    });
                }
                at += 1;
            }
        }
    }
    let mut region_name: Option<String> = None;
    if route.takes_destination && words.get(at).map(String::as_str) == Some("--host") {
        at += 1;
        let destination = words.get(at);
        match destination.filter(|destination| HOST_RULE.accepts(destination)) {
            Some(destination) => values.destination = Some(destination.clone()),
            None => return Err(refuse_value(at, "--host", &HOST_RULE, destination)),
        }
        at += 1;
    }
    if words.get(at).map(String::as_str) == Some("--os-region-name") {
        at += 1;
        let region = words.get(at);
        match region.filter(|region| REGION_RULE.accepts(region)) {
            Some(region) => region_name = Some(region.clone()),
            None => {
                return Err(refuse_value(
                    at,
                    &format!("--{REGION_OPTION}"),
                    &REGION_RULE,
                    region,
                ))
            }
        }
        at += 1;
    }
    if at < words.len() {
        return Err(SpellingFailure {
            read_to: at as i64,
            reason: None,
        });
    }
    Ok((values, region_name))
}

/// `getChangeTargets`: what a change names, as the targets the agent's write scope is compared
/// with.
fn change_targets(values: &ChangeValues, is_move: bool) -> Vec<String> {
    let mut targets: Vec<String> = values
        .servers
        .iter()
        .map(|id| format!("{INSTANCE_TARGET_PREFIX}{id}"))
        .collect();
    if let Some(host) = values.host.as_ref() {
        targets.push(format!("{HOST_TARGET_PREFIX}{host}"));
    }
    if let Some(agent) = values.agent.as_ref() {
        targets.push(format!("{AGENT_TARGET_PREFIX}{agent}"));
    }
    if is_move {
        targets.push(values.destination.as_ref().map_or_else(
            || SCHEDULER_CHOOSES_DESTINATION.to_string(),
            |host| format!("{DESTINATION_TARGET_PREFIX}{host}"),
        ));
    }
    targets
}

/// What a command may do (`OpenStackAllowance`).
#[derive(Debug, Clone)]
struct Allowance {
    tier: ResourceCommandTier,
    reason: String,
    verb: String,
    targets: Vec<String>,
    request: OpenStackApiRequest,
    requires_human: bool,
}

/// The judgement of one argv: what it may do, or why it may not (`OpenStackAnalysis`).
type Analysis = Result<Allowance, String>;

/// `analyzeChange`: a command that opens with a change's words - exactly one of its spellings,
/// or refused with them written out. `None` when it opens with no change's words.
fn analyze_change(words: &[String]) -> Option<Analysis> {
    let head = CHANGE_HEADS.iter().find(|candidate| {
        candidate
            .iter()
            .enumerate()
            .all(|(index, word)| words.get(index).map(String::as_str) == Some(*word))
    })?;
    if words.iter().any(|word| word == "--down" || word == "--up") {
        return Some(Err(format!(
            "\"openstack {}\": {FORCED_DOWN_REASON}",
            shorten(&words.join(" "))
        )));
    }
    let routes = change_routes_of(head);
    let mut furthest = SpellingFailure {
        read_to: -1,
        reason: None,
    };
    for route in &routes {
        match read_change_spelling(route, words) {
            Err(failure) => {
                if failure.read_to > furthest.read_to
                    || (failure.read_to == furthest.read_to
                        && furthest.reason.is_none()
                        && failure.reason.is_some())
                {
                    furthest = failure;
                }
            }
            Ok((values, region_name)) => {
                let call = (route.build)(&values);
                let is_move = route.takes_destination;
                let requires_human = route.always_asks
                    && values.servers.len() > OPENSTACK_EVACUATION_UNATTENDED_MAX_INSTANCES;
                let change = OpenStackChange {
                    route: route.route.to_string(),
                    tier: route.tier,
                    instance_ids: values.servers.clone(),
                    service_host: values.host.clone(),
                    agent_id: values.agent.clone(),
                    is_move,
                    destination_host: values.destination.clone(),
                    requires_human,
                };
                return Some(Ok(Allowance {
                    tier: route.tier,
                    reason: format!(
                        "{}{}",
                        call.does,
                        if requires_human {
                            ", which always asks a person, in every mode"
                        } else {
                            ""
                        }
                    ),
                    verb: route.route.to_string(),
                    targets: change_targets(&values, is_move),
                    requires_human,
                    request: OpenStackApiRequest {
                        method: call.method,
                        service: call.service,
                        path: call.paths.first().cloned().unwrap_or_default(),
                        query: Vec::new(),
                        region_name,
                        output_format: None,
                        route: route.route.to_string(),
                        list_key: None,
                        limit: None,
                        headers: Vec::new(),
                        body: Some(call.body),
                        paths: call.paths,
                        microversion: call.microversion,
                        change: Some(change),
                        dry_run_of: None,
                    },
                }));
            }
        }
    }
    Some(Err(format!(
        "\"openstack {}\" is not a change OneUptime AI may make{}. A change has one spelling, in this order, so what a person approves is what runs: {}",
        shorten(&words.join(" ")),
        furthest
            .reason
            .map_or_else(String::new, |reason| format!(": {reason}")),
        routes
            .iter()
            .map(|route| spell_change(route))
            .collect::<Vec<_>>()
            .join("; ")
    )))
}

/// `analyzeDryRun`: `openstack dry-run <change>`, a read of what the change would touch.
fn analyze_dry_run(words: &[String]) -> Analysis {
    let Some(inner) = analyze_change(words) else {
        return Err(format!(
            "{OPENSTACK_DRY_RUN_WORD} reads what one change would touch, and \"{}\" is not one. The changes: {}",
            shorten(&words.join(" ")),
            *OPENSTACK_CHANGES_SUMMARY
        ));
    };
    let inner = inner?;
    Ok(Allowance {
        tier: ResourceCommandTier::Read,
        reason: format!("reads what {} would touch, and changes nothing", inner.verb),
        verb: OPENSTACK_DRY_RUN_ROUTE.to_string(),
        targets: Vec::new(),
        requires_human: false,
        request: OpenStackApiRequest {
            method: "GET",
            service: inner.request.service,
            path: "/".to_string(),
            query: Vec::new(),
            region_name: inner.request.region_name.clone(),
            output_format: None,
            route: OPENSTACK_DRY_RUN_ROUTE.to_string(),
            list_key: None,
            limit: None,
            headers: Vec::new(),
            body: None,
            paths: Vec::new(),
            microversion: None,
            change: None,
            dry_run_of: Some(Box::new(inner.request)),
        },
    })
}

/// `getOpenStackDryRunCommand`: the dry run of a change (`openstack dry-run <change>`), or `None`
/// when the command is not a change the policy allows.
pub fn get_openstack_dry_run_command(command: &str) -> Option<String> {
    let argv = tokenize_resource_command(command).ok()?;
    if argv.first().map(String::as_str) != Some(OPENSTACK_PROGRAM) {
        return None;
    }
    analyze_change(argv.get(1..).unwrap_or_default())?.ok()?;
    let mut dry: Vec<String> = vec![
        OPENSTACK_PROGRAM.to_string(),
        OPENSTACK_DRY_RUN_WORD.to_string(),
    ];
    dry.extend(argv.into_iter().skip(1));
    Some(render_resource_display_command(&dry))
}

/// `readOpenStackChange`: what a change names, read from the words alone, or `None` when the
/// command is not a change the policy allows.
pub fn read_openstack_change(argv: &[String]) -> Option<OpenStackChange> {
    analyze_openstack_argv(argv).ok()?.request.change
}

// ---- What a target entry may say ------------------------------------------------------------

/// `HOST_TARGET_ENTRY`: `^[A-Za-z0-9*][A-Za-z0-9._*-]{0,254}$`.
fn is_host_target_entry(value: &str) -> bool {
    made_of(
        value,
        |b| b.is_ascii_alphanumeric() || b == b'*',
        |b| is_name_byte(b) || b == b'*',
        0,
        254,
    )
}

/// `ID_TARGET_ENTRY`: `^[0-9a-fA-F*][0-9a-fA-F*-]{0,63}$`.
fn is_id_target_entry(value: &str) -> bool {
    made_of(
        value,
        |b| is_hex(b) || b == b'*',
        |b| is_hex(b) || b == b'*' || b == b'-',
        0,
        63,
    )
}

/// `describeOpenStackTargetEntryProblem`: why an entry of ONEUPTIME_AI_PROTECTED_TARGETS or
/// ONEUPTIME_AI_WRITE_TARGETS means nothing here, or `None` when it reads. A project and an
/// instance go by their IDs: a name can be reused, and a tenant can rename its instance into or
/// out of a list.
pub fn describe_openstack_target_entry_problem(entry: &str) -> Option<String> {
    let text = js_trim(entry);
    let (kind, value) = match text.find(':') {
        Some(colon) if colon > 0 => (&text[..=colon], &text[colon + 1..]),
        _ => ("", ""),
    };
    let shown = shorten(text);
    if kind != PROJECT_TARGET_PREFIX && kind != HOST_TARGET_PREFIX && kind != INSTANCE_TARGET_PREFIX
    {
        return Some(format!(
            "\"{shown}\" does not say what it is: write project:ID, host:NAME or instance:ID."
        ));
    }
    if kind == HOST_TARGET_PREFIX {
        return (!is_host_target_entry(value)).then(|| {
            format!("\"{shown}\" is not a host's name: letters, digits, dots, dashes and underscores, with * for any run of them.")
        });
    }
    (!is_id_target_entry(value)).then(|| {
        format!("\"{shown}\" is not an ID: write the ID a list prints (with * for any run of it), because a name can be reused. openstack project show NAME -f value -c id prints a project's.")
    })
}

/// `shortHostName`: a host's name without its domain, the way Nova's services write it.
fn short_host_name(name: &str) -> &str {
    let is_address = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    match name.find('.') {
        Some(dot) if dot > 0 && !is_address && !name.contains(':') => &name[..dot],
        _ => name,
    }
}

/// `hostEntryNames`: whether a host entry names this host - compute-01 and
/// compute-01.example.internal are one machine. A pattern with a * is read as written.
fn host_entry_names(entry: &str, host: &str) -> bool {
    let pattern = js_trim(entry).to_lowercase();
    let name = js_trim(host).to_lowercase();
    if pattern.is_empty() || name.is_empty() {
        return false;
    }
    if pattern.contains('*') {
        return glob_matches_target(&pattern, &name)
            || glob_matches_target(&pattern, short_host_name(&name));
    }
    short_host_name(&pattern) == short_host_name(&name)
}

/// `readEntry`: the part of an entry after its kind's prefix, read without regard to case.
fn read_entry<'a>(entry: &'a str, prefix: &str) -> Option<&'a str> {
    let text = js_trim(entry);
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

fn id_entry_names(pattern: &str, id: &str) -> bool {
    glob_matches_target(&pattern.to_lowercase(), &js_trim(id).to_lowercase())
}

/// `isProtectedOpenStackTarget`: does this protected entry name this target?
pub fn is_protected_openstack_target(target: &str, protected_target: &str) -> bool {
    let Some(host_entry) = read_entry(protected_target, HOST_TARGET_PREFIX) else {
        return false;
    };
    if target == SCHEDULER_CHOOSES_DESTINATION {
        return true;
    }
    [HOST_TARGET_PREFIX, DESTINATION_TARGET_PREFIX]
        .iter()
        .find_map(|prefix| target.strip_prefix(prefix))
        .is_some_and(|host| host_entry_names(host_entry, host))
}

/// `isOpenStackTargetInWriteScope`: may this target still be inside these write targets? It
/// answers on what the words say: an instance held to a project or a host entry, and an agent
/// held to a host entry, pass here - only the agent can read those, and
/// [`get_openstack_live_scope_refusal`] decides when it runs the change. A move's destination is
/// held to the host entries, when there are any.
pub fn is_openstack_target_in_write_scope(target: &str, write_targets: &[String]) -> bool {
    let host_entries: Vec<&str> = write_targets
        .iter()
        .filter_map(|entry| read_entry(entry, HOST_TARGET_PREFIX))
        .collect();
    let has_project_entry = write_targets
        .iter()
        .any(|entry| read_entry(entry, PROJECT_TARGET_PREFIX).is_some());
    if let Some(id) = target.strip_prefix(INSTANCE_TARGET_PREFIX) {
        return !host_entries.is_empty()
            || has_project_entry
            || write_targets.iter().any(|entry| {
                read_entry(entry, INSTANCE_TARGET_PREFIX)
                    .is_some_and(|pattern| id_entry_names(pattern, id))
            });
    }
    if target.starts_with(AGENT_TARGET_PREFIX) {
        return !host_entries.is_empty();
    }
    if let Some(host) = target.strip_prefix(HOST_TARGET_PREFIX) {
        return host_entries
            .iter()
            .any(|entry| host_entry_names(entry, host));
    }
    if let Some(host) = target.strip_prefix(DESTINATION_TARGET_PREFIX) {
        if host_entries.is_empty() {
            return true;
        }
        if target == SCHEDULER_CHOOSES_DESTINATION {
            return false;
        }
        return host_entries
            .iter()
            .any(|entry| host_entry_names(entry, host));
    }
    false
}

/// What the agent read of one thing a change touches, just before it changes it
/// (`OpenStackLiveTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackLiveTarget {
    /// As the policy names it: instance:<id>, host:<name> or agent:<id>.
    pub target: String,
    /// `None` when what it read did not say (or it is not an instance).
    pub project_id: Option<String>,
    /// What its host goes by. Empty when what it read did not say.
    pub hosts: Vec<String>,
}

/// `getOpenStackLiveScopeRefusal`: the agent's last word on where a change lands, on what it
/// just read. Protected entries first, because they win over every other setting. What it could
/// not read is never in scope.
pub fn get_openstack_live_scope_refusal(
    display_command: &str,
    targets: &[OpenStackLiveTarget],
    protected_targets: &[String],
    write_targets: &[String],
) -> Option<String> {
    let shown = display_command;
    for live in targets {
        let id = live
            .target
            .strip_prefix(INSTANCE_TARGET_PREFIX)
            .unwrap_or_default();
        for entry in protected_targets {
            let project = read_entry(entry, PROJECT_TARGET_PREFIX);
            let host = read_entry(entry, HOST_TARGET_PREFIX);
            let instance = read_entry(entry, INSTANCE_TARGET_PREFIX);
            if let Some(project) = project.filter(|_| !id.is_empty()) {
                let Some(project_id) = live.project_id.as_deref() else {
                    return Some(format!(
                        "\"{shown}\" would change {}, and the agent could not read which project it is in, so it cannot show that it stays off {entry}. It did not run.",
                        live.target
                    ));
                };
                if id_entry_names(project, project_id) {
                    return Some(format!(
                        "\"{shown}\" would change {}, in project {project_id}, which the OpenStack AI agent protects ({entry}). {PROTECTED_WINS_NOTE}",
                        live.target
                    ));
                }
            }
            if let Some(host) = host {
                if live.hosts.is_empty() {
                    return Some(format!(
                        "\"{shown}\" would change {}, and the agent could not read which host it is on, so it cannot show that it stays off {entry}. It did not run.",
                        live.target
                    ));
                }
                if let Some(named) = live
                    .hosts
                    .iter()
                    .find(|candidate| host_entry_names(host, candidate))
                {
                    return Some(format!(
                        "\"{shown}\" would change {}, on host {named}, which the OpenStack AI agent protects ({entry}). {PROTECTED_WINS_NOTE}",
                        live.target
                    ));
                }
            }
            if let Some(instance) = instance {
                if !id.is_empty() && id_entry_names(instance, id) {
                    return Some(format!(
                        "\"{shown}\" would change {}, which the OpenStack AI agent protects ({entry}). {PROTECTED_WINS_NOTE}",
                        live.target
                    ));
                }
            }
        }
    }
    if write_targets.is_empty() {
        return None;
    }
    for live in targets {
        let id = live
            .target
            .strip_prefix(INSTANCE_TARGET_PREFIX)
            .unwrap_or_default();
        let in_scope = write_targets.iter().any(|entry| {
            read_entry(entry, PROJECT_TARGET_PREFIX).is_some_and(|project| {
                live.project_id
                    .as_deref()
                    .is_some_and(|project_id| id_entry_names(project, project_id))
            }) || read_entry(entry, HOST_TARGET_PREFIX).is_some_and(|host| {
                live.hosts
                    .iter()
                    .any(|candidate| host_entry_names(host, candidate))
            }) || read_entry(entry, INSTANCE_TARGET_PREFIX)
                .is_some_and(|instance| !id.is_empty() && id_entry_names(instance, id))
        });
        if !in_scope {
            return Some(format!(
                "\"{shown}\" would change {}{}{}, which is outside the targets the OpenStack AI agent may change (ONEUPTIME_AI_WRITE_TARGETS={}). Add it there and restart the agent, or leave this change to a person.",
                live.target,
                live.project_id
                    .as_deref()
                    .filter(|project| !project.is_empty())
                    .map_or_else(String::new, |project| format!(", in project {project}")),
                live.hosts
                    .first()
                    .filter(|host| !host.is_empty())
                    .map_or_else(String::new, |host| format!(", on host {host}")),
                write_targets.join(",")
            ));
        }
    }
    None
}

// ---- Refusals -------------------------------------------------------------------------------

/// Keystone's identity data. Off-limits whoever could read it, and the commands are named only
/// so the model hears why: the allowlist alone keeps them out.
const KEYSTONE_IDENTITY_COMMANDS: &[&str] = &[
    "user",
    "credential",
    "role",
    "implied role",
    "application credential",
    "access rule",
    "access token",
    "request token",
    "ec2 credentials",
    "token",
    "trust",
    "group",
    "mapping",
    "identity provider",
    "service provider",
    "federation",
    "federation protocol",
    "consumer",
    "policy",
    "limit",
    "registered limit",
    "keypair",
];
const KEYSTONE_IDENTITY_REASON: &str = "Keystone's users, groups, credentials, role assignments and tokens, and everything else that says who may do what, are off-limits to OneUptime AI, to read or to change";
const SECRET_STORE_COMMANDS: &[&str] = &["secret", "acl", "ca", "order"];
const SECRET_STORE_REASON: &str =
    "Barbican's secrets, orders and certificates are off-limits to OneUptime AI";
const CONSOLE_COMMANDS: &[&str] = &["console", "server console", "server ssh", "server exec"];
const CONSOLE_REASON: &str = "a console hands out a guest's screen, and its log holds whatever the guest printed, so OneUptime AI never reads them; server show and server event list say how an instance is";
/// Why a change nobody listed is refused, in the truest words there are. Only for the reason:
/// anything the routes do not list is refused whether or not it is named here.
const DELETING_WORDS: &[&str] = &["delete", "purge", "cleanup"];
const DELETING_REASON: &str = "it deletes, and nothing OneUptime AI runs on a cloud ever deletes. If that is the fix, say so in the report, for a person to do";
const QUOTA_COMMANDS: &[&str] = &["quota", "limits"];
const QUOTA_REASON: &str = "a project's quotas are for a person to change, never OneUptime AI";
const SECURITY_GROUP_COMMANDS: &[&str] = &["security group", "security group rule"];
const SECURITY_GROUP_REASON: &str = "security groups decide who can reach what, so they are for a person to change, never OneUptime AI";
const FORCED_STATE_REASON: &str = "forcing a state only changes what the database says, and hides what went wrong, so it is for a person to do, never OneUptime AI";
const FORCED_DOWN_REASON: &str = "forcing a service down tells Nova a host is dead without anyone having checked, so it is for a person to do, never OneUptime AI";
const WRITE_WORDS: &[&str] = &[
    "abort", "add", "attach", "confirm", "create", "detach", "evacuate", "expand", "extend",
    "failover", "freeze", "import", "lock", "migrate", "pause", "reboot", "rebuild", "remove",
    "rescue", "reset", "resize", "restore", "resume", "retype", "revert", "revoke", "set",
    "shelve", "start", "stop", "suspend", "thaw", "unlock", "unpause", "unrescue", "unset",
    "unshelve", "update",
];
/// Options that would choose another cloud, login, API version or client behaviour. The agent's
/// own settings decide all of those.
const GLOBAL_OPTION_REASON: &str = "a command may not choose another cloud, login, API version or endpoint: the agent uses its own credential, and its settings say where. --os-region-name is the one global option, for another region";
const GLOBAL_OPTIONS: &[&str] = &[
    "insecure",
    "verify",
    "debug",
    "verbose",
    "quiet",
    "timing",
    "log-file",
    "help",
    "version",
    "no-paging",
    "profile",
    "enable-beta-commands",
];

/// `describeRefusedCommand`: why these command words are refused, in the truest words there are.
/// `words` is every word before the first one starting with "-", and `rest` all of them.
fn describe_refused_command(words: &[String], rest: &[String]) -> String {
    let joined = shorten(&words.join(" "));
    for length in [3usize, 2, 1] {
        if words.len() < length {
            continue;
        }
        let prefix = words[..length].join(" ");
        let prefix = prefix.as_str();
        if KEYSTONE_IDENTITY_COMMANDS.contains(&prefix) {
            return KEYSTONE_IDENTITY_REASON.to_string();
        }
        if SECRET_STORE_COMMANDS.contains(&prefix) {
            return SECRET_STORE_REASON.to_string();
        }
        if CONSOLE_COMMANDS.contains(&prefix) {
            return CONSOLE_REASON.to_string();
        }
        if QUOTA_COMMANDS.contains(&prefix) {
            return QUOTA_REASON.to_string();
        }
        if SECURITY_GROUP_COMMANDS.contains(&prefix) {
            return SECURITY_GROUP_REASON.to_string();
        }
    }
    if words
        .iter()
        .any(|word| DELETING_WORDS.contains(&word.as_str()))
    {
        return format!("\"openstack {joined}\": {DELETING_REASON}");
    }
    if rest
        .iter()
        .any(|word| word == "--state" || word == "--reset-status")
    {
        return format!("\"openstack {joined}\": {FORCED_STATE_REASON}");
    }
    if words
        .iter()
        .any(|word| WRITE_WORDS.contains(&word.as_str()))
    {
        return format!(
            "\"openstack {joined}\": it would change the cloud in a way OneUptime AI may not. The changes it may make: {}. If another change is the fix, say so in the report, for a person to make",
            *OPENSTACK_CHANGES_SUMMARY
        );
    }
    format!(
        "\"openstack {joined}\" is not a command OneUptime AI may run. {}",
        *OPENSTACK_READABLE_COMMANDS_SUMMARY
    )
}

// ---- Analysis -------------------------------------------------------------------------------

/// `listOptionNames`: a route's options, for refusals.
fn list_option_names(route: &OpenStackRoute) -> String {
    let mut names: Vec<&str> = route.options.iter().map(|(name, _)| *name).collect();
    if let Some(paging) = route.paging.as_ref() {
        names.push(LIMIT_OPTION);
        if paging.marker.is_some() {
            names.push(MARKER_OPTION);
        }
    }
    if names.is_empty() {
        "it takes no options but -f and --os-region-name".to_string()
    } else {
        format!(
            "its options are {}, -f and --os-region-name",
            names
                .iter()
                .map(|name| format!("--{name}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// A JavaScript object's own string keys, in insertion order: a key set again keeps its place.
fn set_entry(entries: &mut Vec<(String, String)>, key: &str, value: &str) {
    match entries.iter_mut().find(|(known, _)| known == key) {
        Some(entry) => entry.1 = value.to_string(),
        None => entries.push((key.to_string(), value.to_string())),
    }
}

/// `analyzeOpenStackArgv`: the whole judgement of one argv (program included). Both
/// `evaluate_argv` and [`parse_openstack_command`] are views of this, so the request the agent
/// sends is exactly what was tiered.
fn analyze_openstack_argv(argv: &[String]) -> Analysis {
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
    if argv.iter().any(|word| word.contains(['\n', '\r', '\0'])) {
        return Err(
            "A command must be a single line: no word may hold a newline or a NUL character."
                .to_string(),
        );
    }
    if argv[0] != OPENSTACK_PROGRAM {
        return Err(format!(
            "an OpenStack command starts with \"{OPENSTACK_PROGRAM}\". {}",
            *OPENSTACK_READABLE_COMMANDS_SUMMARY
        ));
    }
    let Some(first) = argv.get(1) else {
        return Err(format!(
            "name what to read, such as openstack compute service list. {}",
            *OPENSTACK_READABLE_COMMANDS_SUMMARY
        ));
    };
    if first.starts_with('-') {
        return Err(format!(
            "the command words come right after openstack, before any option (openstack server list --os-region-name RegionTwo). {}{}",
            if *first == format!("--{REGION_OPTION}") {
                String::new()
            } else {
                format!("{GLOBAL_OPTION_REASON}. ")
            },
            *OPENSTACK_READABLE_COMMANDS_SUMMARY
        ));
    }
    if first == OPENSTACK_DRY_RUN_WORD {
        return analyze_dry_run(argv.get(2..).unwrap_or_default());
    }
    if let Some(change) = analyze_change(&argv[1..]) {
        return change;
    }
    // The longest run of words that is a route: server event list, not server.
    let mut leading: Vec<String> = Vec::new();
    for word in &argv[1..] {
        if word.starts_with('-') || leading.len() > MAX_COMMAND_WORDS {
            break;
        }
        leading.push(word.clone());
    }
    let mut found: Option<(&'static OpenStackRoute, usize)> = None;
    for length in (1..=leading.len().min(MAX_COMMAND_WORDS)).rev() {
        if let Some(route) = route_named(&leading[..length]) {
            found = Some((route, length));
            break;
        }
    }
    let Some((route, command_length)) = found else {
        return Err(describe_refused_command(&leading, &argv[1..]));
    };
    analyze_route(route, &argv[1 + command_length..])
}

/// `analyzeRoute`: the words after the command words, read against the route's closed lists.
fn analyze_route(route: &'static OpenStackRoute, words: &[String]) -> Analysis {
    let place = format!("openstack {}", route.command);
    let mut values: Vec<(String, String)> = Vec::new();
    let mut positionals: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut query: Vec<(String, String)> = route
        .fixed_query
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut output_format: Option<OpenStackOutputFormat> = None;
    let mut region_name: Option<String> = None;
    let mut i = 0usize;
    while i < words.len() {
        let word = &words[i];
        if word == "--" {
            return Err("openstack commands never need \"--\": write the IDs, then each option as --name value".to_string());
        }
        if word == "-f" || *word == format!("--{FORMAT_OPTION}") {
            if !seen.insert(FORMAT_OPTION.to_string()) {
                return Err(format!(
                    "{word} is given more than once: give each option once"
                ));
            }
            let next = words.get(i + 1);
            let format = OpenStackOutputFormat::ALL
                .iter()
                .find(|(name, _)| next.map(String::as_str) == Some(*name))
                .map(|(_, format)| *format);
            let Some(format) = format else {
                return Err(format!(
                    "{word} must be one of table, json{}",
                    next.map_or_else(String::new, |next| format!(" (got \"{}\")", shorten(next)))
                ));
            };
            output_format = Some(format);
            i += 2;
            continue;
        }
        if let Some(name) = word.strip_prefix("--") {
            if word.contains('=') {
                return Err(format!(
                    "\"{}\" is written with an equals sign: write the value as its own word (--name value), so what is judged is what runs",
                    shorten(word)
                ));
            }
            if name == REGION_OPTION {
                if !seen.insert(name.to_string()) {
                    return Err(format!(
                        "--{name} is given more than once: give each option once"
                    ));
                }
                let next = words.get(i + 1);
                match next.filter(|next| REGION_RULE.accepts(next)) {
                    Some(next) => region_name = Some(next.clone()),
                    None => {
                        return Err(format!(
                            "--{name} must be {}{}",
                            REGION_RULE.expected,
                            next.map_or_else(String::new, |next| format!(
                                " (got \"{}\")",
                                shorten(next)
                            ))
                        ))
                    }
                }
                i += 2;
                continue;
            }
            if name.starts_with("os-") || GLOBAL_OPTIONS.contains(&name) {
                return Err(format!("--{}: {GLOBAL_OPTION_REASON}", shorten(name)));
            }
            let mut option: Option<OpenStackOption> = route
                .options
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, option)| *option);
            if option.is_none() && route.paging.is_some() && name == LIMIT_OPTION {
                option = Some(OpenStackOption {
                    takes_value: true,
                    rule: Some(LIMIT_RULE),
                    param: None,
                    sends: &[],
                    sends_headers: &[],
                });
            }
            if option.is_none() && name == MARKER_OPTION {
                if let Some(marker) = route.paging.as_ref().and_then(|paging| paging.marker) {
                    option = Some(OpenStackOption {
                        takes_value: true,
                        rule: Some(marker),
                        param: None,
                        sends: &[],
                        sends_headers: &[],
                    });
                }
            }
            let Some(option) = option else {
                return Err(format!(
                    "--{} is not an option OneUptime AI may pass to {place}: {}",
                    shorten(name),
                    list_option_names(route)
                ));
            };
            if !seen.insert(name.to_string()) {
                return Err(format!(
                    "--{name} is given more than once: give each option once"
                ));
            }
            if !option.takes_value {
                for (key, value) in option.sends {
                    set_entry(&mut query, key, value);
                }
                for (key, value) in option.sends_headers {
                    set_entry(&mut headers, key, value);
                }
                i += 1;
                continue;
            }
            let expected = option.rule.map_or("a value", |rule| rule.expected);
            let value = match words.get(i + 1) {
                Some(value) if !value.starts_with('-') => value,
                value => {
                    return Err(format!(
                        "--{name} needs a value right after it{}: {expected}",
                        value.map_or_else(String::new, |value| format!(
                            " (got the option \"{}\")",
                            shorten(value)
                        ))
                    ))
                }
            };
            if !option.rule.is_some_and(|rule| rule.accepts(value)) {
                return Err(format!(
                    "--{name} on {place} must be {expected} (got \"{}\")",
                    shorten(value)
                ));
            }
            set_entry(&mut values, name, value);
            if let Some(param) = option.param {
                if query.iter().any(|(key, _)| key == param) {
                    return Err(format!(
                        "--{name} says the same thing as another option here: give one of them"
                    ));
                }
                query.push((param.to_string(), value.clone()));
            }
            for (key, sent) in option.sends {
                set_entry(&mut query, key, sent);
            }
            i += 2;
            continue;
        }
        if word.starts_with('-') {
            return Err(format!(
                "\"{}\" is not supported on {place}: options are written with two dashes (--name value), and -f is the one short option. The agent prints every column, so there is no -c. {}",
                shorten(word),
                list_option_names(route)
            ));
        }
        let Some(positional) = route.positionals.get(positionals.len()) else {
            return Err(if route.positionals.is_empty() {
                format!(
                    "{place} takes no IDs, but \"{}\" follows it: {}",
                    shorten(word),
                    list_option_names(route)
                )
            } else {
                format!(
                    "{place} takes {}, but \"{}\" follows: write options as --name value",
                    route
                        .positionals
                        .iter()
                        .map(|positional| positional.what)
                        .collect::<Vec<_>>()
                        .join(" and "),
                    shorten(word)
                )
            });
        };
        if !positional.rule.accepts(word) {
            return Err(format!(
                "\"{}\" on {place} must be {}: {}. The agent makes one call and looks nothing up, so a name will not do: a list prints the IDs",
                shorten(word),
                positional.what,
                positional.rule.expected
            ));
        }
        positionals.push(word.clone());
        i += 1;
    }
    if let Some(missing) = route.positionals.get(positionals.len()) {
        return Err(format!(
            "{place} needs {}: {}",
            missing.what, missing.rule.expected
        ));
    }
    // Bounds: what must page, and what must say whose it is.
    let limit_value = values
        .iter()
        .find(|(name, _)| name == LIMIT_OPTION)
        .map(|(_, value)| value.clone());
    if !route.scope_options.is_empty()
        && !route.scope_options.iter().any(|name| seen.contains(*name))
    {
        return Err(format!(
            "{place} must say whose it is, because listing every one in a cloud can saturate the service: give one of {}, and --{LIMIT_OPTION}",
            route
                .scope_options
                .iter()
                .map(|name| format!("--{name}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(paging) = route.paging.as_ref().filter(|_| limit_value.is_none()) {
        let crossing = paging
            .limit_required_with
            .iter()
            .find(|name| seen.contains(**name));
        if crossing.is_some() || paging.limit_always_required {
            return Err(format!(
                "{place}{} reads across a cloud, so it always pages: add --{LIMIT_OPTION} N, up to {OPENSTACK_MAX_LIST_LIMIT}{}",
                crossing.map_or_else(String::new, |name| format!(" --{name}")),
                if paging.marker.is_some() {
                    format!(", and continue with --{MARKER_OPTION} and the last ID it printed")
                } else {
                    String::new()
                }
            ));
        }
    }
    let mut limit: Option<u32> = None;
    if route.paging.is_some() {
        let chosen = limit_value
            .as_deref()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(OPENSTACK_DEFAULT_LIST_LIMIT);
        limit = Some(chosen);
        set_entry(&mut query, LIMIT_OPTION, &chosen.to_string());
        if let Some((_, marker)) = values.iter().find(|(name, _)| name == MARKER_OPTION) {
            set_entry(&mut query, MARKER_OPTION, marker);
        }
    }
    let mut path = route.path.to_string();
    for (positional, value) in route.positionals.iter().zip(&positionals) {
        path = path.replacen(&format!("{{{}}}", positional.name), value, 1);
    }
    Ok(Allowance {
        tier: ResourceCommandTier::Read,
        reason: format!(
            "reads {} and changes nothing{}",
            route.reads,
            if route.redacted {
                "; what it holds of secrets (user data, metadata marked secret, credentials) is redacted before anyone sees the output"
            } else {
                ""
            }
        ),
        verb: route.command.to_string(),
        targets: Vec::new(),
        requires_human: false,
        request: OpenStackApiRequest {
            method: "GET",
            service: route.service,
            path,
            query,
            region_name,
            output_format,
            route: route.command.to_string(),
            list_key: route.list_key,
            limit,
            headers,
            body: None,
            paths: Vec::new(),
            microversion: None,
            change: None,
            dry_run_of: None,
        },
    })
}

/// `parseOpenStackCommand`: the API call an openstack command becomes (program included in
/// argv), or the policy's reason it may not run. The agent's executor calls this on the argv it
/// received after the policy has passed it, and sends exactly the request it returns.
pub fn parse_openstack_command(argv: &[String]) -> Result<OpenStackApiRequest, String> {
    analyze_openstack_argv(argv).map(|allowance| allowance.request)
}

// ---- Guides ---------------------------------------------------------------------------------

const READ_COMMAND_GUIDE: &str = "- `openstack <command> [ID...] [--name value] [--flag]` is one read of the cloud's API with the agent's own credential. An ID must be an ID: a list prints them, and a name is never looked up. No `--name=value`, no `-c`; `-f table|json` picks the output, and `--os-region-name REGION` another region.
- Lists: a list across tenants (`--all-projects`, `--project ID`) must say `--limit N` (up to 200), and continues with `--marker ID`. Others stop at 100 rows unless you say otherwise, and say when there are more.
- Instances: `openstack server list --all-projects --limit N [--host HOST] [--status ERROR] [--name NAME] [--project ID] [--availability-zone ZONE] [--changes-since TIME]`, `server show ID`, `server event list ID [--changes-since TIME]`, `server event show ID REQUEST-ID`.
- Compute: `compute service list [--host HOST] [--service nova-compute]`, `hypervisor list`, `hypervisor show ID`, `aggregate list`, `availability zone list`, `flavor list [--all]`.
- Capacity: `resource provider list [--name HOST]`, `resource provider show ID`, `resource provider usage show ID`, `resource provider inventory list ID`.
- Network: `network agent list [--host HOST]`, `network agent show ID`, `network list`, `network show ID`, `subnet list [--network ID]`, `subnet show ID`, `router list`, `router show ID`, `floating ip list [--router ID]`, `floating ip show ID`, `ip availability list`, `port show ID`, and `port list --limit N` with one of `--server ID`, `--network ID`, `--router ID`, `--device-id ID`, `--host HOST`, `--project ID`.
- Storage: `volume service list [--host HOST] [--service cinder-volume]`, `volume backend pool list`, `volume list --all-projects --limit N [--status error]`, `volume show ID`, `volume snapshot list --all-projects --limit N`, `volume backup list --all-projects --limit N`, `image list [--status STATUS]`, `image show ID`.
- What a cloud may not run, where its catalog names it: `share list --all-projects --limit N [--status error]`, `share service list`, `share pool list` (Manila); `zone list --all-projects --limit N [--status ERROR]`, `recordset list ZONE-ID --all-projects` (Designate); `container list` (Swift, this credential's own project's alone); `database instance list` (Trove, every project's: only an admin may); `metric status` (Gnocchi's backlog and processors).
- The cloud's shape: `endpoint list [--interface public] [--region REGION]`, `service list`, `region list`, `project list [--name NAME]`, `project show ID`, `domain list`.
- Nova names a service by its short host (`compute-01`) and a hypervisor by its full one (`compute-01.example.internal`), and Placement agrees with the hypervisor. A stopped `nova-compute` leaves its instances reading ACTIVE: `host_status` UNKNOWN on them, and `state` down on the service, are what says so.
- Before a change: `openstack dry-run <change>` reads which instances and projects it would touch, and changes nothing.
- Never: Keystone's users, credentials, role assignments and tokens, consoles and console logs, Barbican's secrets, `--os-cloud` and every other login or endpoint option.";

const WRITE_COMMAND_GUIDE: &str = "- A change has one spelling, in this order: anything else is refused. An ID is an ID, in lower case, which a list prints. It goes through the agent's own write credential, as one call to the cloud's API.
- Safe (runs unattended in Automatic mode): `openstack server start SERVER-ID`, `openstack server reboot --soft SERVER-ID`, `openstack compute service set --enable HOST nova-compute`, `openstack network agent set --enable AGENT-ID`.
- Riskier (needs approval unless allowlisted or approvals are bypassed): `openstack server reboot --hard SERVER-ID`, `openstack server migrate SERVER-ID [--host HOST]`, `openstack server migrate live SERVER-ID [--host HOST]`, `openstack compute service set --disable --disable-reason \"REASON\" HOST nova-compute`, `openstack network agent set --disable AGENT-ID`.
- Always asks a person, in every mode: `openstack server evacuate SERVER-ID... [--host HOST]`. Name every instance to evacuate, up to 50 in one command (`openstack server list --all-projects --host HOST --limit 200` prints them). Nova only takes it once that host's `nova-compute` reads down.
- A cold `server migrate` leaves the instance in VERIFY_RESIZE until a person confirms it, which OneUptime AI never does, so say that in the plan. When a list of hosts is kept off limits, name the destination with `--host`: a move that leaves it to the scheduler cannot be shown to stay inside it.
- The undo of a disable is the enable of the same thing, which is safe. A start, a reboot, a move and an evacuation have no undo: omit the rollbackCommand.
- Never: anything that deletes (`server delete`, `volume delete`, `project delete`, ...), anything in Keystone (users, roles, credentials), quotas, security groups, forcing a state (`server set --state`, `volume set --state`) or forcing a service down (`--down`), and every command not named here. Say so in the report instead, for a person.";

// ---- The tool policy ------------------------------------------------------------------------

/// The openstack tool policy (`OpenStackCommandPolicy`).
#[derive(Debug)]
pub struct OpenStackCommandPolicy;

pub static OPENSTACK_COMMAND_POLICY: OpenStackCommandPolicy = OpenStackCommandPolicy;

impl ResourceToolPolicy for OpenStackCommandPolicy {
    fn name(&self) -> &'static str {
        "openstack"
    }

    fn programs(&self) -> &'static [&'static str] {
        &[OPENSTACK_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        READ_COMMAND_GUIDE.to_string()
    }

    fn write_command_guide(&self) -> String {
        WRITE_COMMAND_GUIDE.to_string()
    }

    fn allowlist_stand_ins(&self) -> &'static [&'static str] {
        &[
            "358ee736-ba74-40ba-a354-7ead413c5df6",
            "4d955c70-df91-45ae-be57-044f4bcaefec",
            OPENSTACK_CHANGEABLE_COMPUTE_SERVICE,
        ]
    }

    fn is_protected_target(&self, target: &str, protected_target: &str) -> Option<bool> {
        Some(is_protected_openstack_target(target, protected_target))
    }

    fn protected_target_note(&self) -> Option<&'static str> {
        Some(PROTECTED_WINS_NOTE)
    }

    fn is_target_in_write_scope(&self, target: &str, write_targets: &[String]) -> bool {
        is_openstack_target_in_write_scope(target, write_targets)
    }

    fn describe_target_entry_problem(&self, entry: &str) -> Option<String> {
        describe_openstack_target_entry_problem(entry)
    }

    /// An entry for an evacuation, which always asks a person, would read as pre-approving it:
    /// refused when saved.
    fn refuses_always_asking_allowlist_entries(&self) -> bool {
        true
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        match analyze_openstack_argv(argv) {
            Err(reason) => denied_result(argv, reason),
            Ok(allowance) => ResourceCommandPolicyResult {
                tier: allowance.tier,
                reason: allowance.reason,
                program: OPENSTACK_PROGRAM.to_string(),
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
    }
}
