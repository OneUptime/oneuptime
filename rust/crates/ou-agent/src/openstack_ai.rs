//! Production OpenStack AI command policy, blast-radius change reach, and direct
//! HTTP REST executor for `oneuptime-agent --collector=resource-ai` (#14331).
//!
//! Mirrors `packages/Common/Utils/AiRemediation/Resource/OpenStackCommandPolicy.ts`,
//! `OpenStackChangeReach.ts`, and `OpenStackExecutor.ts`:
//! - No `openstack` CLI or shell is ever spawned; commands are parsed from argv into
//!   exact OpenStack REST API calls (Keystone, Nova, Placement, Neutron, Cinder,
//!   Glance, Manila, Designate, Swift, Trove, Gnocchi).
//! - Separate read and write credentials (`clouds.yaml` / read app credential for
//!   reads; `ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID`/_`SECRET` only
//!   for writes).
//! - `openstack dry-run <change>` gathers live blast-radius facts (hosts, instances,
//!   projects, left-behind instances, and refusal reasons) without mutating anything.
//! - Secret fields (`user_data`, `OS-EXT-SRV-ATTR:user_data`, `adminPass`,
//!   `direct_url`, `provider_auth`, credentials) and Fernet tokens are masked to
//!   `[redacted]` before output leaves the agent.

use crate::resource_ai::{
    cap_output_bytes, merge_targets, refusal_prefix, AiResourceType, GuardedCommand, PrepareGuard,
    ResourceAiConfig, ResourceCommandExecutionResult, ResourceCommandPolicyResult,
    ResourceCommandTier, MAX_RESOURCE_OUTPUT_BYTES,
};
use ou_config::EnvSource;
use ou_resource_policy::openstack as policy;

mod executor;

pub use executor::*;

pub use ou_resource_policy::openstack::{
    get_openstack_live_scope_refusal, OpenStackLiveTarget, OPENSTACK_COMMAND_ROUTES,
    PROTECTED_WINS_NOTE,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::time::Duration;

/// RFC 3986 unreserved-safe percent-encoding set (matches JS `encodeURIComponent` for IDs/UUIDs).
const URL_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// Program name for OpenStack commands.
pub const OPENSTACK_PROGRAM: &str = "openstack";
/// Maximum `--limit` allowed on list commands.
pub const OPENSTACK_MAX_LIST_LIMIT: usize = 200;
/// Default `--limit` on paged list commands.
pub const OPENSTACK_DEFAULT_LIST_LIMIT: usize = 100;
/// Maximum instances allowed in one `server evacuate` command.
pub const OPENSTACK_MAX_INSTANCES_PER_EVACUATION: usize = 50;
/// Compute service binary that may be enabled/disabled by AI remediation.
pub const OPENSTACK_CHANGEABLE_COMPUTE_SERVICE: &str = "nova-compute";
/// Microversion for Nova `/os-services/*` enable/disable actions.
pub const OPENSTACK_SERVICE_ACTION_MICROVERSION: &str = "2.52";
/// Target Nova compute microversion.
pub const WANTED_COMPUTE_MICROVERSION: &str = "2.90";
/// Cinder volume microversion.
pub const VOLUME_MICROVERSION: &str = "3.50";
/// Placement microversion.
pub const PLACEMENT_MICROVERSION: &str = "1.14";
/// Manila microversion.
pub const MANILA_MICROVERSION: &str = "2.65";
/// Wire prefix for every line of rendered `OpenStackChangeReach`.
pub const OPENSTACK_REACH_LINE_PREFIX: &str = "oneuptime-openstack-reach ";
/// Redaction placeholder matching Node's `RESOURCE_REDACTED_MARKER`.
pub const OPENSTACK_REDACTED_MARKER: &str = "[redacted]";

/// Maximum response body size read from OpenStack APIs (8 MiB).
const MAX_OPENSTACK_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// Maximum clouds.yaml file size (1 MiB).
const MAX_CLOUDS_FILE_BYTES: usize = 1024 * 1024;

const OPENSTACK_REACH_MAX_LISTED_INSTANCES: usize = 60;
const OPENSTACK_REACH_MAX_LISTED_PROJECTS: usize = 50;
const OPENSTACK_REACH_MAX_LISTED_LEFT_BEHIND: usize = 20;
const OPENSTACK_REACH_MAX_HOSTS: usize = 20;
const OPENSTACK_REACH_MAX_PROBLEMS: usize = 10;

const MAX_NAME_LENGTH: usize = 80;
const MAX_ID_LENGTH: usize = 64;
const MAX_STATUS_LENGTH: usize = 32;
const MAX_HOST_LENGTH: usize = 255;
const MAX_TEXT_LENGTH: usize = 500;

/// OpenStack service identifier in the Keystone catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OpenStackApiService {
    Compute,
    Placement,
    Network,
    Volume,
    Image,
    Identity,
    Sharev2,
    Dns,
    ObjectStore,
    Database,
    Metric,
}

impl OpenStackApiService {
    /// Wire name matching `OpenStackCommandPolicy.ts`.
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

    /// Preferred Keystone service catalog `type` names in lookup priority order.
    pub fn catalog_types(self) -> &'static [&'static str] {
        match self {
            Self::Compute => &["compute"],
            Self::Placement => &["placement"],
            Self::Network => &["network"],
            Self::Volume => &["block-storage", "volumev3"],
            Self::Image => &["image"],
            Self::Identity => &["identity"],
            Self::Sharev2 => &["sharev2", "shared-file-system"],
            Self::Dns => &["dns"],
            Self::ObjectStore => &["object-store"],
            Self::Database => &["database"],
            Self::Metric => &["metric"],
        }
    }

    /// Human-readable OpenStack project name.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Compute => "Nova",
            Self::Placement => "Placement",
            Self::Network => "Neutron",
            Self::Volume => "Cinder",
            Self::Image => "Glance",
            Self::Identity => "Keystone",
            Self::Sharev2 => "Manila",
            Self::Dns => "Designate",
            Self::ObjectStore => "Swift",
            Self::Database => "Trove",
            Self::Metric => "Gnocchi",
        }
    }
}

/// Output format requested via `-f`/`--format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenStackOutputFormat {
    Table,
    Json,
}

/// How the policy names what a change touches, which the agent reads before it runs one: an
/// instance, the host of a compute service, a network agent.
const INSTANCE_TARGET_PREFIX: &str = "instance:";
const HOST_TARGET_PREFIX: &str = "host:";
const AGENT_TARGET_PREFIX: &str = "agent:";

/// Parsed change metadata for write & dry-run requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackChange {
    pub route: String,
    pub tier: ResourceCommandTier,
    pub requires_human: bool,
    pub servers: Vec<String>,
    pub host: Option<String>,
    pub agent: Option<String>,
    pub destination: Option<String>,
    pub reason: Option<String>,
}

/// Parsed OpenStack API request (read, change, or dry-run of a change).
#[derive(Debug, Clone)]
pub struct OpenStackApiRequest {
    pub route: String,
    pub tier: ResourceCommandTier,
    pub requires_human: bool,
    pub reason: String,
    pub service: OpenStackApiService,
    pub method: String,
    pub path: String,
    pub paths: Vec<String>,
    pub query: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Value>,
    pub microversion: Option<String>,
    pub format: OpenStackOutputFormat,
    pub list_key: Option<String>,
    pub limit: Option<usize>,
    pub targets: Vec<String>,
    pub change: Option<OpenStackChange>,
    pub dry_run_of: Option<Box<OpenStackApiRequest>>,
}

/// Result of parsing an OpenStack argv.
#[derive(Debug, Clone)]
pub enum OpenStackParseOutcome {
    Allowed(Box<OpenStackApiRequest>),
    Denied(String),
}

/// The call an argv becomes, as Node's OpenStack policy reads it
/// ([`ou_resource_policy::openstack::parse_openstack_command`], `parseOpenStackCommand`): the
/// request the policy built while it judged the words, in the shape the executor sends - so
/// what runs is exactly what was judged, and there is no second parser.
pub fn parse_openstack_argv(argv: &[String]) -> OpenStackParseOutcome {
    match policy::parse_openstack_command(argv) {
        Err(reason) => OpenStackParseOutcome::Denied(reason),
        Ok(request) => OpenStackParseOutcome::Allowed(Box::new(executor_request(request, argv))),
    }
}

/// The policy's request as the executor sends it, with the verdict's tier, reason and targets.
fn executor_request(request: policy::OpenStackApiRequest, argv: &[String]) -> OpenStackApiRequest {
    let verdict = evaluate_openstack_argv(argv);
    let dry_run_of = request.dry_run_of.map(|inner| {
        // The change a dry run reads: its words without "dry-run".
        let change: Vec<String> = std::iter::once(OPENSTACK_PROGRAM.to_string())
            .chain(argv.iter().skip(2).cloned())
            .collect();
        Box::new(executor_request(*inner, &change))
    });
    let disabled_reason = request
        .body
        .as_ref()
        .and_then(|body| body.get("disabled_reason"))
        .and_then(Value::as_str)
        .map(str::to_string);
    OpenStackApiRequest {
        route: request.route,
        tier: verdict.tier,
        requires_human: verdict.requires_human,
        reason: verdict.reason,
        service: service_of(request.service),
        method: request.method.to_string(),
        path: request.path,
        paths: request.paths,
        query: request.query.into_iter().collect(),
        headers: request.headers.into_iter().collect(),
        body: request.body,
        microversion: request.microversion.map(str::to_string),
        format: match request.output_format {
            Some(policy::OpenStackOutputFormat::Json) => OpenStackOutputFormat::Json,
            _ => OpenStackOutputFormat::Table,
        },
        list_key: request.list_key.map(str::to_string),
        limit: request.limit.and_then(|limit| usize::try_from(limit).ok()),
        targets: verdict.targets,
        change: request.change.map(|change| OpenStackChange {
            route: change.route,
            tier: change.tier,
            requires_human: change.requires_human,
            servers: change.instance_ids,
            host: change.service_host,
            agent: change.agent_id,
            destination: change.destination_host,
            reason: disabled_reason,
        }),
        dry_run_of,
    }
}

/// The executor's name for the service the policy says answers a command.
fn service_of(service: policy::OpenStackApiService) -> OpenStackApiService {
    match service {
        policy::OpenStackApiService::Compute => OpenStackApiService::Compute,
        policy::OpenStackApiService::Placement => OpenStackApiService::Placement,
        policy::OpenStackApiService::Network => OpenStackApiService::Network,
        policy::OpenStackApiService::Volume => OpenStackApiService::Volume,
        policy::OpenStackApiService::Image => OpenStackApiService::Image,
        policy::OpenStackApiService::Identity => OpenStackApiService::Identity,
        policy::OpenStackApiService::Sharev2 => OpenStackApiService::Sharev2,
        policy::OpenStackApiService::Dns => OpenStackApiService::Dns,
        policy::OpenStackApiService::ObjectStore => OpenStackApiService::ObjectStore,
        policy::OpenStackApiService::Database => OpenStackApiService::Database,
        policy::OpenStackApiService::Metric => OpenStackApiService::Metric,
    }
}

/// An argv's verdict under Node's OpenStack policy, as the agent's guard judges it.
pub fn evaluate_openstack_argv(argv: &[String]) -> ResourceCommandPolicyResult {
    ou_resource_policy::evaluate_argv(AiResourceType::OpenStackCloud, argv)
}

/// `openstack dry-run <change>` of a change the policy allows (`getOpenStackDryRunCommand`).
pub fn get_openstack_dry_run_command(command: &str) -> Option<String> {
    policy::get_openstack_dry_run_command(command)
}

// ---------------------------------------------------------------------------
// OpenStack Change Reach (exact port of OpenStackChangeReach.ts)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackReachInstance {
    pub id: String,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub host: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackReachProject {
    pub id: String,
    pub name: Option<String>,
    pub instance_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackReachHost {
    pub name: String,
    pub state: Option<String>,
    pub status: Option<String>,
    pub forced_down: Option<bool>,
    pub disabled_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackReachAgent {
    pub id: String,
    pub binary: Option<String>,
    pub host: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackChangeReach {
    pub route: String,
    pub kind: String,
    pub instance_count: usize,
    pub project_count: usize,
    pub instances: Vec<OpenStackReachInstance>,
    pub projects: Vec<OpenStackReachProject>,
    pub hosts: Vec<OpenStackReachHost>,
    pub agent: Option<OpenStackReachAgent>,
    pub left_behind_count: usize,
    pub left_behind: Vec<OpenStackReachInstance>,
    pub is_complete: bool,
    pub problems: Vec<String>,
    pub would_be_refused: Option<String>,
}

fn cut_text(value: Option<&str>, max_len: usize) -> Option<String> {
    let raw = value?;
    let mut flat = String::with_capacity(raw.len().min(max_len));
    for ch in raw.chars() {
        if flat.chars().count() >= max_len {
            break;
        }
        let code = ch as u32;
        if code < 32 || code == 127 {
            flat.push(' ');
        } else {
            flat.push(ch);
        }
    }
    let trimmed = flat.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn as_word(value: Option<&str>, max_len: usize) -> Option<String> {
    let text = cut_text(value, max_len)?;
    if text.contains(' ') {
        None
    } else {
        Some(text)
    }
}

fn or_dash(value: Option<String>) -> String {
    value.unwrap_or_else(|| "-".to_string())
}

fn from_dash(value: Option<&str>) -> Option<String> {
    match value {
        None | Some("-") | Some("") => None,
        Some(s) => Some(s.to_string()),
    }
}

fn instance_fields(instance: &OpenStackReachInstance) -> String {
    let proj_name = or_dash(cut_text(instance.project_name.as_deref(), MAX_NAME_LENGTH))
        .replace(' ', "\u{00A0}");
    let inst_name = or_dash(cut_text(instance.name.as_deref(), MAX_NAME_LENGTH));
    [
        instance.id.clone(),
        or_dash(as_word(instance.project_id.as_deref(), MAX_ID_LENGTH)),
        or_dash(as_word(instance.host.as_deref(), MAX_HOST_LENGTH)),
        or_dash(as_word(instance.status.as_deref(), MAX_STATUS_LENGTH)),
        proj_name,
        inst_name,
    ]
    .join(" ")
}

/// Inputs for building a normalized [`OpenStackChangeReach`] summary.
#[derive(Debug, Clone)]
pub struct OpenStackChangeReachInput<'a> {
    pub route: &'a str,
    pub kind: &'a str,
    pub instances: &'a [OpenStackReachInstance],
    pub project_names: &'a HashMap<String, String>,
    pub hosts: &'a [OpenStackReachHost],
    pub agent: Option<OpenStackReachAgent>,
    pub left_behind: &'a [OpenStackReachInstance],
    pub is_complete: bool,
    pub problems: &'a [String],
    pub would_be_refused: Option<String>,
}

/// Builds a normalized [`OpenStackChangeReach`] summary.
pub fn build_openstack_change_reach(input: OpenStackChangeReachInput<'_>) -> OpenStackChangeReach {
    let OpenStackChangeReachInput {
        route,
        kind,
        instances,
        project_names,
        hosts,
        agent,
        left_behind,
        is_complete,
        problems,
        would_be_refused,
    } = input;
    let mut counts: HashMap<String, usize> = HashMap::new();
    for inst in instances {
        if let Some(pid) = &inst.project_id {
            *counts.entry(pid.clone()).or_insert(0) += 1;
        }
    }
    let mut projects: Vec<OpenStackReachProject> = counts
        .into_iter()
        .map(|(id, instance_count)| OpenStackReachProject {
            name: project_names.get(&id).cloned(),
            id,
            instance_count,
        })
        .collect();
    projects.sort_by(|a, b| {
        b.instance_count
            .cmp(&a.instance_count)
            .then_with(|| a.id.cmp(&b.id))
    });

    let attach_project_name = |inst: &OpenStackReachInstance| {
        let mut cloned = inst.clone();
        if let Some(pid) = &cloned.project_id {
            if let Some(name) = project_names.get(pid) {
                cloned.project_name = Some(name.clone());
            }
        }
        cloned
    };

    OpenStackChangeReach {
        route: route.to_string(),
        kind: kind.to_string(),
        instance_count: instances.len(),
        project_count: projects.len(),
        instances: instances
            .iter()
            .take(OPENSTACK_REACH_MAX_LISTED_INSTANCES)
            .map(attach_project_name)
            .collect(),
        projects: projects
            .into_iter()
            .take(OPENSTACK_REACH_MAX_LISTED_PROJECTS)
            .collect(),
        hosts: hosts
            .iter()
            .take(OPENSTACK_REACH_MAX_HOSTS)
            .cloned()
            .collect(),
        agent,
        left_behind_count: left_behind.len(),
        left_behind: left_behind
            .iter()
            .take(OPENSTACK_REACH_MAX_LISTED_LEFT_BEHIND)
            .map(attach_project_name)
            .collect(),
        is_complete,
        problems: problems
            .iter()
            .take(OPENSTACK_REACH_MAX_PROBLEMS)
            .cloned()
            .collect(),
        would_be_refused,
    }
}

/// Renders an [`OpenStackChangeReach`] into `oneuptime-openstack-reach ...` lines.
pub fn render_openstack_change_reach(reach: &OpenStackChangeReach) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut push = |text: String| lines.push(format!("{OPENSTACK_REACH_LINE_PREFIX}{text}"));

    push(format!("route {}", reach.route));
    push(format!("kind {}", reach.kind));
    push(format!(
        "complete {}",
        if reach.is_complete { "yes" } else { "no" }
    ));
    push(format!("instances {}", reach.instance_count));
    push(format!("projects {}", reach.project_count));
    push(format!("left-behind {}", reach.left_behind_count));

    for inst in &reach.instances {
        push(format!("instance {}", instance_fields(inst)));
    }
    for inst in &reach.left_behind {
        push(format!("left-behind-instance {}", instance_fields(inst)));
    }
    for proj in &reach.projects {
        push(format!(
            "project {} {} {}",
            proj.id,
            proj.instance_count,
            or_dash(cut_text(proj.name.as_deref(), MAX_NAME_LENGTH))
        ));
    }
    for host in &reach.hosts {
        let forced = match host.forced_down {
            None => "-",
            Some(true) => "yes",
            Some(false) => "no",
        };
        push(format!(
            "host {} {} {} {} {}",
            host.name,
            or_dash(as_word(host.state.as_deref(), MAX_STATUS_LENGTH)),
            or_dash(as_word(host.status.as_deref(), MAX_STATUS_LENGTH)),
            forced,
            or_dash(cut_text(host.disabled_reason.as_deref(), MAX_NAME_LENGTH)),
        ));
    }
    if let Some(agent) = &reach.agent {
        push(format!(
            "agent {} {} {}",
            agent.id,
            or_dash(as_word(agent.host.as_deref(), MAX_HOST_LENGTH)),
            or_dash(as_word(agent.binary.as_deref(), MAX_NAME_LENGTH)),
        ));
    }
    for problem in &reach.problems {
        push(format!(
            "problem {}",
            or_dash(cut_text(Some(problem.as_str()), MAX_TEXT_LENGTH))
        ));
    }
    if let Some(refused) = &reach.would_be_refused {
        push(format!(
            "refused {}",
            or_dash(cut_text(Some(refused.as_str()), MAX_TEXT_LENGTH))
        ));
    }

    lines.join("\n")
}

/// Parses `oneuptime-openstack-reach ...` lines from command output.
pub fn read_openstack_change_reach(output: &str) -> Option<OpenStackChangeReach> {
    if !output.contains(OPENSTACK_REACH_LINE_PREFIX) {
        return None;
    }

    let mut route: Option<String> = None;
    let mut kind: Option<String> = None;
    let mut reach = OpenStackChangeReach {
        route: String::new(),
        kind: "changes".to_string(),
        instance_count: 0,
        project_count: 0,
        instances: Vec::new(),
        projects: Vec::new(),
        hosts: Vec::new(),
        agent: None,
        left_behind_count: 0,
        left_behind: Vec::new(),
        is_complete: false,
        problems: Vec::new(),
        would_be_refused: None,
    };

    let parse_instance = |fields: &str| -> Option<OpenStackReachInstance> {
        let words: Vec<&str> = fields.split(' ').collect();
        if words.len() < 6 {
            return None;
        }
        let id = as_word(Some(words[0]), MAX_ID_LENGTH)?;
        let project_name = from_dash(Some(words[4])).map(|s| s.replace('\u{00A0}', " "));
        let name = from_dash(Some(&words[5..].join(" ")));
        Some(OpenStackReachInstance {
            id,
            project_id: from_dash(Some(words[1])),
            host: from_dash(Some(words[2])),
            status: from_dash(Some(words[3])),
            project_name,
            name,
        })
    };

    for raw in output.lines() {
        let Some(body) = raw.strip_prefix(OPENSTACK_REACH_LINE_PREFIX) else {
            continue;
        };
        let Some((key, rest)) = body.split_once(' ') else {
            continue;
        };
        match key {
            "route" => route = cut_text(Some(rest), MAX_NAME_LENGTH),
            "kind" => {
                kind = if rest == "changes" || rest == "on-host" {
                    Some(rest.to_string())
                } else {
                    None
                };
            }
            "complete" => reach.is_complete = rest == "yes",
            "instances" => reach.instance_count = rest.parse().unwrap_or(0),
            "projects" => reach.project_count = rest.parse().unwrap_or(0),
            "left-behind" => reach.left_behind_count = rest.parse().unwrap_or(0),
            "instance" => {
                if reach.instances.len() < OPENSTACK_REACH_MAX_LISTED_INSTANCES {
                    if let Some(inst) = parse_instance(rest) {
                        reach.instances.push(inst);
                    }
                }
            }
            "left-behind-instance" => {
                if reach.left_behind.len() < OPENSTACK_REACH_MAX_LISTED_LEFT_BEHIND {
                    if let Some(inst) = parse_instance(rest) {
                        reach.left_behind.push(inst);
                    }
                }
            }
            "project" => {
                let words: Vec<&str> = rest.split(' ').collect();
                if words.len() >= 3 && reach.projects.len() < OPENSTACK_REACH_MAX_LISTED_PROJECTS {
                    if let Some(id) = as_word(Some(words[0]), MAX_ID_LENGTH) {
                        reach.projects.push(OpenStackReachProject {
                            id,
                            instance_count: words[1].parse().unwrap_or(0),
                            name: from_dash(Some(&words[2..].join(" "))),
                        });
                    }
                }
            }
            "host" => {
                let words: Vec<&str> = rest.split(' ').collect();
                if words.len() >= 5 && reach.hosts.len() < OPENSTACK_REACH_MAX_HOSTS {
                    if let Some(name) = as_word(Some(words[0]), MAX_HOST_LENGTH) {
                        let forced_down = match words[3] {
                            "yes" => Some(true),
                            "no" => Some(false),
                            _ => None,
                        };
                        reach.hosts.push(OpenStackReachHost {
                            name,
                            state: from_dash(Some(words[1])),
                            status: from_dash(Some(words[2])),
                            forced_down,
                            disabled_reason: from_dash(Some(&words[4..].join(" "))),
                        });
                    }
                }
            }
            "agent" => {
                let words: Vec<&str> = rest.split(' ').collect();
                if words.len() >= 3 {
                    if let Some(id) = as_word(Some(words[0]), MAX_ID_LENGTH) {
                        reach.agent = Some(OpenStackReachAgent {
                            id,
                            host: from_dash(Some(words[1])),
                            binary: from_dash(Some(words[2])),
                        });
                    }
                }
            }
            "problem" => {
                if reach.problems.len() < OPENSTACK_REACH_MAX_PROBLEMS {
                    if let Some(p) = cut_text(Some(rest), MAX_TEXT_LENGTH) {
                        reach.problems.push(p);
                    }
                }
            }
            "refused" => {
                reach.would_be_refused = cut_text(Some(rest), MAX_TEXT_LENGTH);
            }
            _ => {}
        }
    }

    let route = route?;
    let kind = kind?;
    reach.route = route;
    reach.kind = kind;
    Some(reach)
}

/// Human-readable one-line reach summary matching `describeOpenStackChangeReachCounts`.
pub fn describe_openstack_change_reach_counts(reach: &OpenStackChangeReach) -> String {
    let at_least = if reach.is_complete { "" } else { "at least " };
    let inst_word = if reach.instance_count == 1 {
        "instance"
    } else {
        "instances"
    };
    let proj_word = if reach.project_count == 1 {
        "project"
    } else {
        "projects"
    };
    let counts = format!(
        "{at_least}{} {inst_word} in {at_least}{} {proj_word}",
        reach.instance_count, reach.project_count
    );
    if reach.kind == "changes" {
        format!("This changes {counts}.")
    } else {
        format!("This changes no instance, and the host it is about holds {counts}.")
    }
}

// ---------------------------------------------------------------------------
// clouds.yaml parsing & dual read/write OpenStack connection resolution
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum OpenStackCredential {
    ApplicationCredential {
        id: String,
        secret: String,
    },
    Password {
        username: String,
        password: String,
        user_domain_name: Option<String>,
        user_domain_id: Option<String>,
        project_name: Option<String>,
        project_id: Option<String>,
        project_domain_name: Option<String>,
        project_domain_id: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct OpenStackConnection {
    pub auth_url: String,
    pub credential: OpenStackCredential,
    pub region_name: Option<String>,
    pub endpoint_interface: String,
    pub verify_tls: bool,
    pub ca_file: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CloudsYamlEntry {
    pub name: String,
    pub fields: HashMap<String, String>,
    pub auth: HashMap<String, String>,
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        if let Ok(Value::String(s)) = serde_json::from_str::<Value>(trimmed) {
            return s;
        }
        return trimmed[1..trimmed.len() - 1].to_string();
    }
    if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        return trimmed[1..trimmed.len() - 1].replace("''", "'");
    }
    match trimmed.find(" #") {
        Some(idx) => trimmed[..idx].trim().to_string(),
        None => trimmed.to_string(),
    }
}

/// Parses OpenStack `clouds.yaml` block mappings (matching `OpenStackExecutor.ts`).
pub fn parse_clouds_yaml(text: &str) -> Result<Vec<CloudsYamlEntry>, String> {
    let mut entries: Vec<CloudsYamlEntry> = Vec::new();
    let mut in_clouds = false;
    let mut clouds_indent: usize = 0;
    let mut current: Option<(CloudsYamlEntry, usize)> = None;
    let mut in_auth = false;
    let mut auth_indent: usize = 0;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start_matches(' ').len();

        let Some((key_raw, val_raw)) = trimmed.split_once(':') else {
            continue;
        };
        let key = unquote_yaml_scalar(key_raw);
        let val = val_raw.trim();

        if !in_clouds {
            if key == "clouds" && val.is_empty() {
                in_clouds = true;
                clouds_indent = indent;
            }
            continue;
        }

        if indent <= clouds_indent {
            if let Some((entry, _)) = current.take() {
                entries.push(entry);
            }
            in_clouds = false;
            in_auth = false;
            continue;
        }

        if current
            .as_ref()
            .is_none_or(|(_, entry_indent)| indent <= *entry_indent)
        {
            if let Some((entry, _)) = current.take() {
                entries.push(entry);
            }
            in_auth = false;
            current = Some((
                CloudsYamlEntry {
                    name: key,
                    fields: HashMap::new(),
                    auth: HashMap::new(),
                },
                indent,
            ));
            continue;
        }

        if let Some((entry, _)) = current.as_mut() {
            if in_auth && indent <= auth_indent {
                in_auth = false;
            }
            if !in_auth && key == "auth" && val.is_empty() {
                in_auth = true;
                auth_indent = indent;
            } else if in_auth {
                if !val.is_empty() {
                    entry.auth.insert(key, unquote_yaml_scalar(val));
                }
            } else if !val.is_empty() {
                entry.fields.insert(key, unquote_yaml_scalar(val));
            }
        }
    }

    if let Some((entry, _)) = current.take() {
        entries.push(entry);
    }

    Ok(entries)
}

/// Normalizes a Keystone auth URL to end with `/v3`.
pub fn normalize_auth_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return None;
    }
    if trimmed.ends_with("/v3") {
        Some(trimmed.to_string())
    } else {
        Some(format!("{trimmed}/v3"))
    }
}

fn env_trimmed(env: &EnvSource, key: &str) -> Option<String> {
    env.get(key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn find_clouds_yaml_path(env: &EnvSource) -> Option<String> {
    if let Some(p) = env_trimmed(env, "OS_CLIENT_CONFIG_FILE") {
        if Path::new(&p).is_file() {
            return Some(p);
        }
    }
    let mut candidates = vec!["clouds.yaml".to_string()];
    if let Some(home) = env_trimmed(env, "HOME") {
        candidates.push(format!("{home}/.config/openstack/clouds.yaml"));
    }
    candidates.push("/etc/openstack/clouds.yaml".to_string());
    candidates.into_iter().find(|p| Path::new(p).is_file())
}

/// Resolves the OpenStack read connection from environment variables and/or `clouds.yaml`.
pub fn resolve_openstack_read_connection(env: &EnvSource) -> Result<OpenStackConnection, String> {
    let region_override = env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_REGION");
    let interface_override = env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_INTERFACE");
    let ca_override = env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_CA_FILE");

    // Dedicated read application credential wins over clouds.yaml.
    if let (Some(id), Some(secret)) = (
        env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID"),
        env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET"),
    ) {
        let raw_url = env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_AUTH_URL")
            .or_else(|| env_trimmed(env, "OPENSTACK_AUTH_URL"))
            .ok_or_else(|| {
                "ONEUPTIME_AI_OPENSTACK_AUTH_URL or OPENSTACK_AUTH_URL must be set with application credentials".to_string()
            })?;
        let auth_url = normalize_auth_url(&raw_url)
            .ok_or_else(|| format!("Invalid OpenStack auth URL: {raw_url}"))?;
        return Ok(OpenStackConnection {
            auth_url,
            credential: OpenStackCredential::ApplicationCredential { id, secret },
            region_name: region_override,
            endpoint_interface: interface_override.unwrap_or_else(|| "public".to_string()),
            verify_tls: true,
            ca_file: ca_override,
        });
    }

    let clouds_path = find_clouds_yaml_path(env).ok_or_else(|| {
        "No readable clouds.yaml found and no ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID/_SECRET set".to_string()
    })?;
    let meta = fs::metadata(&clouds_path)
        .map_err(|e| format!("Failed to stat clouds.yaml at {clouds_path}: {e}"))?;
    if meta.len() as usize > MAX_CLOUDS_FILE_BYTES {
        return Err(format!("clouds.yaml at {clouds_path} exceeds 1 MiB limit"));
    }
    let content = fs::read_to_string(&clouds_path)
        .map_err(|e| format!("Failed to read clouds.yaml at {clouds_path}: {e}"))?;
    let entries = parse_clouds_yaml(&content)?;
    if entries.is_empty() {
        return Err(format!("clouds.yaml at {clouds_path} defines no clouds"));
    }

    let wanted_cloud =
        env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_CLOUD").or_else(|| env_trimmed(env, "OS_CLOUD"));
    let entry = match wanted_cloud {
        Some(name) => entries
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| format!("Cloud \"{name}\" not found in {clouds_path}"))?,
        None if entries.len() == 1 => &entries[0],
        None => {
            return Err(format!(
                "Multiple clouds in {clouds_path}; set ONEUPTIME_AI_OPENSTACK_CLOUD"
            ));
        }
    };

    let raw_auth_url = env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_AUTH_URL")
        .or_else(|| entry.auth.get("auth_url").cloned())
        .or_else(|| env_trimmed(env, "OPENSTACK_AUTH_URL"))
        .ok_or_else(|| format!("Cloud \"{}\" in {clouds_path} has no auth_url", entry.name))?;
    let auth_url = normalize_auth_url(&raw_auth_url)
        .ok_or_else(|| format!("Invalid auth_url in {clouds_path}: {raw_auth_url}"))?;

    let credential = if let (Some(id), Some(secret)) = (
        entry.auth.get("application_credential_id").cloned(),
        entry.auth.get("application_credential_secret").cloned(),
    ) {
        OpenStackCredential::ApplicationCredential { id, secret }
    } else if let (Some(username), Some(password)) = (
        entry.auth.get("username").cloned(),
        entry.auth.get("password").cloned(),
    ) {
        OpenStackCredential::Password {
            username,
            password,
            user_domain_name: entry.auth.get("user_domain_name").cloned(),
            user_domain_id: entry.auth.get("user_domain_id").cloned(),
            project_name: entry.auth.get("project_name").cloned(),
            project_id: entry.auth.get("project_id").cloned(),
            project_domain_name: entry.auth.get("project_domain_name").cloned(),
            project_domain_id: entry.auth.get("project_domain_id").cloned(),
        }
    } else {
        return Err(format!(
            "Cloud \"{}\" in {clouds_path} has neither application_credential nor username/password",
            entry.name
        ));
    };

    let verify_tls = entry
        .fields
        .get("verify")
        .map(|v| !matches!(v.to_ascii_lowercase().as_str(), "false" | "0" | "no"))
        .unwrap_or(true);
    let ca_file = ca_override.or_else(|| entry.fields.get("cacert").cloned());
    let region_name = region_override.or_else(|| entry.fields.get("region_name").cloned());
    let endpoint_interface = interface_override
        .or_else(|| entry.fields.get("interface").cloned())
        .unwrap_or_else(|| "public".to_string());

    Ok(OpenStackConnection {
        auth_url,
        credential,
        region_name,
        endpoint_interface,
        verify_tls,
        ca_file,
    })
}

/// Resolves the dedicated OpenStack write connection. Never falls back to the read credential.
pub fn resolve_openstack_write_connection(
    env: &EnvSource,
    read: &OpenStackConnection,
) -> Result<OpenStackConnection, String> {
    let id = env_trimmed(
        env,
        "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
    )
    .ok_or_else(|| {
        "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID and ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET must be set to make changes".to_string()
    })?;
    let secret = env_trimmed(
        env,
        "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
    )
    .ok_or_else(|| {
        "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID and ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET must be set to make changes".to_string()
    })?;

    // Refuse if the write credential reuses the read credential ID.
    if let OpenStackCredential::ApplicationCredential { id: read_id, .. } = &read.credential {
        if read_id == &id {
            return Err(
                "The write credential must be separate from the read credential".to_string(),
            );
        }
    }

    let auth_url = env_trimmed(env, "ONEUPTIME_AI_OPENSTACK_AUTH_URL")
        .or_else(|| env_trimmed(env, "OPENSTACK_AUTH_URL"))
        .and_then(|u| normalize_auth_url(&u))
        .unwrap_or_else(|| read.auth_url.clone());

    Ok(OpenStackConnection {
        auth_url,
        credential: OpenStackCredential::ApplicationCredential { id, secret },
        region_name: read.region_name.clone(),
        endpoint_interface: read.endpoint_interface.clone(),
        verify_tls: read.verify_tls,
        ca_file: read.ca_file.clone(),
    })
}

// ---------------------------------------------------------------------------
// URL normalization, secret masking, row projection & formatting
// ---------------------------------------------------------------------------

/// Normalizes a Keystone catalog URL into the base URL for `service`.
pub fn to_service_base_url(service: OpenStackApiService, catalog_url: &str) -> String {
    let url = catalog_url.trim_end_matches('/');
    let last_seg = url.rsplit('/').next().unwrap_or("");
    match service {
        OpenStackApiService::Compute => {
            if url.contains("/v2.1") {
                url.to_string()
            } else if let Some(idx) = url.rfind("/v2") {
                format!("{}/v2.1", &url[..idx])
            } else {
                format!("{url}/v2.1")
            }
        }
        OpenStackApiService::Network => {
            if last_seg == "v2.0" {
                url.to_string()
            } else {
                format!("{url}/v2.0")
            }
        }
        OpenStackApiService::Image => {
            if last_seg == "v2" {
                url.to_string()
            } else {
                format!("{url}/v2")
            }
        }
        OpenStackApiService::Volume => {
            if url.contains("/v3") {
                url.to_string()
            } else {
                format!("{url}/v3")
            }
        }
        OpenStackApiService::Identity => {
            if last_seg == "v3" {
                url.to_string()
            } else {
                format!("{url}/v3")
            }
        }
        _ => url.to_string(),
    }
}

/// Returns true if an OpenStack response JSON key holds sensitive data that must be masked.
pub fn is_openstack_secret_field_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let tail = lower.rsplit(':').next().unwrap_or(&lower);
    matches!(
        tail,
        "user_data"
            | "userdata"
            | "adminpass"
            | "admin_pass"
            | "direct_url"
            | "provider_auth"
            | "password"
            | "passwd"
            | "secret"
            | "token"
            | "private_key"
            | "access_secret"
            | "application_credential_secret"
    ) || tail.ends_with("_secret")
        || tail.ends_with("_password")
        || tail.ends_with("_token")
        || tail.ends_with("user_data")
}

/// Recursively masks secret fields on parsed JSON answers while leaving null/empty values intact.
pub fn mask_secret_fields(value: &Value, depth: usize) -> Value {
    if depth > 32 {
        return Value::String(OPENSTACK_REDACTED_MARKER.to_string());
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| mask_secret_fields(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                let is_empty_or_null =
                    matches!(v, Value::Null) || matches!(v, Value::String(s) if s.is_empty());
                if is_openstack_secret_field_name(k) && !is_empty_or_null {
                    out.insert(
                        k.clone(),
                        Value::String(OPENSTACK_REDACTED_MARKER.to_string()),
                    );
                } else {
                    out.insert(k.clone(), mask_secret_fields(v, depth + 1));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// What the OpenStack AI agent sends of a text (Node's `OpenStackExecutor.redactText`): the
/// openstack program's own rules (user data, admin passwords, backend URLs, Keystone Fernet
/// tokens), then the generic ones.
pub fn redact_openstack_text(text: &str) -> String {
    crate::resource_ai::redact_output(AiResourceType::OpenStackCloud, OPENSTACK_PROGRAM, text)
}

fn pick_fields(row: &Map<String, Value>, names: &[&str]) -> Map<String, Value> {
    let mut out = Map::new();
    for &name in names {
        if let Some(v) = row.get(name) {
            out.insert(name.to_string(), v.clone());
        }
    }
    out
}

fn project_server(row: &Map<String, Value>) -> Value {
    let mut out = pick_fields(row, &["id", "name", "status"]);
    out.insert(
        "task_state".to_string(),
        row.get("OS-EXT-STS:task_state")
            .cloned()
            .unwrap_or(Value::Null),
    );
    let power_str = match row.get("OS-EXT-STS:power_state") {
        Some(Value::Number(n)) => match n.as_u64() {
            Some(0) => Value::String("NOSTATE".to_string()),
            Some(1) => Value::String("Running".to_string()),
            Some(3) => Value::String("Paused".to_string()),
            Some(4) => Value::String("Shutdown".to_string()),
            Some(6) => Value::String("Crashed".to_string()),
            Some(7) => Value::String("Suspended".to_string()),
            _ => Value::Number(n.clone()),
        },
        Some(other) => other.clone(),
        None => Value::Null,
    };
    out.insert("power_state".to_string(), power_str);
    out.insert(
        "host".to_string(),
        row.get("OS-EXT-SRV-ATTR:host")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "hypervisor".to_string(),
        row.get("OS-EXT-SRV-ATTR:hypervisor_hostname")
            .cloned()
            .unwrap_or(Value::Null),
    );
    if let Some(hs) = row.get("host_status") {
        out.insert("host_status".to_string(), hs.clone());
    }
    out.insert(
        "availability_zone".to_string(),
        row.get("OS-EXT-AZ:availability_zone")
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "project_id".to_string(),
        row.get("tenant_id").cloned().unwrap_or(Value::Null),
    );
    let flavor = row
        .get("flavor")
        .and_then(Value::as_object)
        .and_then(|f| f.get("original_name").or_else(|| f.get("id")))
        .cloned()
        .unwrap_or(Value::Null);
    out.insert("flavor".to_string(), flavor);
    if let Some(updated) = row.get("updated") {
        out.insert("updated".to_string(), updated.clone());
    }
    if let Some(locked) = row.get("locked") {
        out.insert("locked".to_string(), locked.clone());
    }
    let fault = row
        .get("fault")
        .and_then(Value::as_object)
        .and_then(|f| f.get("message"))
        .cloned()
        .unwrap_or(Value::Null);
    out.insert("fault".to_string(), fault);
    Value::Object(out)
}

fn project_hypervisor(row: &Map<String, Value>) -> Value {
    let mut out = pick_fields(
        row,
        &[
            "id",
            "hypervisor_hostname",
            "state",
            "status",
            "hypervisor_type",
            "host_ip",
            "vcpus",
            "vcpus_used",
            "memory_mb",
            "memory_mb_used",
            "local_gb",
            "local_gb_used",
            "running_vms",
        ],
    );
    let svc_host = row
        .get("service")
        .and_then(Value::as_object)
        .and_then(|s| s.get("host"))
        .cloned()
        .unwrap_or(Value::Null);
    out.insert("service_host".to_string(), svc_host);
    let disabled_reason = row
        .get("service")
        .and_then(Value::as_object)
        .and_then(|s| s.get("disabled_reason"))
        .cloned()
        .unwrap_or(Value::Null);
    out.insert("disabled_reason".to_string(), disabled_reason);
    Value::Object(out)
}

/// Projects list rows for concise, stable investigation output.
pub fn project_list_rows(route: &str, rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .filter_map(|v| {
            let obj = v.as_object()?;
            let projected = match route {
                "server list" => project_server(obj),
                "server event list" => Value::Object(pick_fields(
                    obj,
                    &[
                        "action",
                        "request_id",
                        "start_time",
                        "updated_at",
                        "message",
                        "user_id",
                    ],
                )),
                "compute service list" => Value::Object(pick_fields(
                    obj,
                    &[
                        "id",
                        "binary",
                        "host",
                        "zone",
                        "status",
                        "state",
                        "updated_at",
                        "disabled_reason",
                        "forced_down",
                    ],
                )),
                "hypervisor list" => project_hypervisor(obj),
                "resource provider list" => {
                    let mut out = Map::new();
                    out.insert(
                        "id".to_string(),
                        obj.get("uuid").cloned().unwrap_or(Value::Null),
                    );
                    for (k, v) in pick_fields(
                        obj,
                        &[
                            "name",
                            "generation",
                            "parent_provider_uuid",
                            "root_provider_uuid",
                        ],
                    ) {
                        out.insert(k, v);
                    }
                    Value::Object(out)
                }
                "network agent list" => Value::Object(pick_fields(
                    obj,
                    &[
                        "id",
                        "binary",
                        "agent_type",
                        "host",
                        "availability_zone",
                        "alive",
                        "admin_state_up",
                        "heartbeat_timestamp",
                    ],
                )),
                "volume service list" => Value::Object(pick_fields(
                    obj,
                    &[
                        "binary",
                        "host",
                        "zone",
                        "status",
                        "state",
                        "updated_at",
                        "disabled_reason",
                    ],
                )),
                _ => Value::Object(obj.clone()),
            };
            Some(projected)
        })
        .collect()
}

fn unwrap_object_answer(body: &Value) -> Value {
    if let Some(map) = body.as_object() {
        if map.len() == 1 {
            if let Some((_, inner)) = map.iter().next() {
                if inner.is_object() {
                    return inner.clone();
                }
            }
        }
    }
    body.clone()
}

fn format_cell(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.replace(['\r', '\n'], " "),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn render_table(rows: &[Value]) -> String {
    if rows.is_empty() {
        return "(no rows)".to_string();
    }
    let mut columns: Vec<String> = Vec::new();
    for row in rows {
        if let Some(obj) = row.as_object() {
            for k in obj.keys() {
                if !columns.contains(k) {
                    columns.push(k.clone());
                }
            }
        }
    }
    if columns.is_empty() {
        return serde_json::to_string_pretty(rows).unwrap_or_default();
    }
    let mut widths: Vec<usize> = columns.iter().map(String::len).collect();
    let matrix: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            columns
                .iter()
                .enumerate()
                .map(|(idx, col)| {
                    let cell = row
                        .as_object()
                        .and_then(|o| o.get(col))
                        .map(format_cell)
                        .unwrap_or_default();
                    widths[idx] = widths[idx].max(cell.len());
                    cell
                })
                .collect()
        })
        .collect();

    let mut lines: Vec<String> = Vec::with_capacity(matrix.len() + 2);
    let header: String = columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{c:<width$}", width = widths[i]))
        .collect::<Vec<_>>()
        .join("  ");
    lines.push(header);
    let sep: String = widths
        .iter()
        .map(|w| "-".repeat(*w))
        .collect::<Vec<_>>()
        .join("  ");
    lines.push(sep);
    for row in matrix {
        let line: String = row
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c:<width$}", width = widths[i]))
            .collect::<Vec<_>>()
            .join("  ");
        lines.push(line);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests;
