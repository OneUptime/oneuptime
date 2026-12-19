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

/// Builds a normalized [`OpenStackChangeReach`] summary.
#[allow(clippy::too_many_arguments)]
pub fn build_openstack_change_reach(
    route: &str,
    kind: &str,
    instances: &[OpenStackReachInstance],
    project_names: &HashMap<String, String>,
    hosts: &[OpenStackReachHost],
    agent: Option<OpenStackReachAgent>,
    left_behind: &[OpenStackReachInstance],
    is_complete: bool,
    problems: &[String],
    would_be_refused: Option<String>,
) -> OpenStackChangeReach {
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

// ---------------------------------------------------------------------------
// Direct HTTP Keystone + OpenStack Service Client
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct KeystoneSession {
    token: String,
    endpoints: HashMap<OpenStackApiService, String>,
}

fn build_http_client(
    conn: &OpenStackConnection,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout)
        .danger_accept_invalid_certs(!conn.verify_tls);

    if let Some(ca_path) = &conn.ca_file {
        let pem = fs::read(ca_path)
            .map_err(|e| format!("Failed to read OpenStack CA file {ca_path}: {e}"))?;
        let cert = reqwest::Certificate::from_pem(&pem)
            .map_err(|e| format!("Invalid OpenStack CA certificate {ca_path}: {e}"))?;
        builder = builder.add_root_certificate(cert);
    }

    builder
        .build()
        .map_err(|e| format!("Failed to construct OpenStack HTTP client: {e}"))
}

fn build_keystone_auth_body(cred: &OpenStackCredential) -> Value {
    match cred {
        OpenStackCredential::ApplicationCredential { id, secret } => json!({
            "auth": {
                "identity": {
                    "methods": ["application_credential"],
                    "application_credential": {
                        "id": id,
                        "secret": secret
                    }
                }
            }
        }),
        OpenStackCredential::Password {
            username,
            password,
            user_domain_name,
            user_domain_id,
            project_name,
            project_id,
            project_domain_name,
            project_domain_id,
        } => {
            let mut user = Map::new();
            user.insert("name".to_string(), Value::String(username.clone()));
            user.insert("password".to_string(), Value::String(password.clone()));
            if let Some(id) = user_domain_id {
                user.insert("domain".to_string(), json!({ "id": id }));
            } else {
                user.insert(
                    "domain".to_string(),
                    json!({ "name": user_domain_name.as_deref().unwrap_or("Default") }),
                );
            }

            let mut auth = Map::new();
            auth.insert(
                "identity".to_string(),
                json!({
                    "methods": ["password"],
                    "password": { "user": Value::Object(user) }
                }),
            );

            if project_id.is_some() || project_name.is_some() {
                let mut project = Map::new();
                if let Some(pid) = project_id {
                    project.insert("id".to_string(), Value::String(pid.clone()));
                } else if let Some(pname) = project_name {
                    project.insert("name".to_string(), Value::String(pname.clone()));
                    if let Some(pdid) = project_domain_id {
                        project.insert("domain".to_string(), json!({ "id": pdid }));
                    } else {
                        project.insert(
                            "domain".to_string(),
                            json!({ "name": project_domain_name.as_deref().unwrap_or("Default") }),
                        );
                    }
                }
                auth.insert(
                    "scope".to_string(),
                    json!({ "project": Value::Object(project) }),
                );
            }
            json!({ "auth": Value::Object(auth) })
        }
    }
}

async fn keystone_login(
    client: &reqwest::Client,
    conn: &OpenStackConnection,
) -> Result<KeystoneSession, String> {
    let url = format!("{}/auth/tokens", conn.auth_url.trim_end_matches('/'));
    let body = build_keystone_auth_body(&conn.credential);
    let resp = client
        .post(&url)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Keystone login failed: {e}"))?;

    let status = resp.status();
    let token = resp
        .headers()
        .get("x-subject-token")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let raw_bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed reading Keystone login body: {e}"))?;
    if !status.is_success() {
        let preview = String::from_utf8_lossy(&raw_bytes);
        return Err(format!(
            "Keystone login returned HTTP {}: {}",
            status.as_u16(),
            redact_openstack_text(preview.trim())
        ));
    }
    let token = token.ok_or_else(|| "Keystone response missing X-Subject-Token".to_string())?;
    let parsed: Value = serde_json::from_slice(&raw_bytes)
        .map_err(|e| format!("Invalid JSON in Keystone login response: {e}"))?;

    let catalog = parsed
        .get("token")
        .and_then(|t| t.get("catalog"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let all_services = [
        OpenStackApiService::Compute,
        OpenStackApiService::Placement,
        OpenStackApiService::Network,
        OpenStackApiService::Volume,
        OpenStackApiService::Image,
        OpenStackApiService::Identity,
        OpenStackApiService::Sharev2,
        OpenStackApiService::Dns,
        OpenStackApiService::ObjectStore,
        OpenStackApiService::Database,
        OpenStackApiService::Metric,
    ];

    let mut endpoints = HashMap::new();
    for service in all_services {
        'svc: for wanted_type in service.catalog_types() {
            for entry in &catalog {
                if entry.get("type").and_then(Value::as_str) != Some(*wanted_type) {
                    continue;
                }
                let eps = entry
                    .get("endpoints")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let picked = eps.iter().find(|ep| {
                    let iface_ok = ep.get("interface").and_then(Value::as_str)
                        == Some(conn.endpoint_interface.as_str());
                    let region_ok = conn.region_name.as_deref().is_none_or(|r| {
                        ep.get("region_id")
                            .or_else(|| ep.get("region"))
                            .and_then(Value::as_str)
                            == Some(r)
                    });
                    iface_ok && region_ok
                });
                if let Some(ep_url) = picked.and_then(|e| e.get("url")).and_then(Value::as_str) {
                    endpoints.insert(service, to_service_base_url(service, ep_url));
                    break 'svc;
                }
            }
        }
    }

    Ok(KeystoneSession { token, endpoints })
}

struct ServiceResponse {
    status: u16,
    body_text: String,
    json: Option<Value>,
}

#[allow(clippy::too_many_arguments)]
async fn call_openstack_service(
    client: &reqwest::Client,
    session: &KeystoneSession,
    service: OpenStackApiService,
    method: &str,
    path: &str,
    query: &BTreeMap<String, String>,
    extra_headers: &BTreeMap<String, String>,
    microversion: Option<&str>,
    body: Option<&Value>,
) -> Result<ServiceResponse, String> {
    let base = session.endpoints.get(&service).ok_or_else(|| {
        format!(
            "Service {} ({}) is not present in the Keystone catalog",
            service.display_name(),
            service.as_str()
        )
    })?;

    let mut url = if path.is_empty() {
        base.clone()
    } else {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    };
    if !query.is_empty() {
        let qs = query
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    utf8_percent_encode(k, URL_ENCODE_SET),
                    utf8_percent_encode(v, URL_ENCODE_SET)
                )
            })
            .collect::<Vec<_>>()
            .join("&");
        url.push('?');
        url.push_str(&qs);
    }

    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    let token_hdr = HeaderValue::from_str(&session.token)
        .map_err(|_| "Keystone token contains invalid HTTP header characters".to_string())?;
    headers.insert("x-auth-token", token_hdr);

    match service {
        OpenStackApiService::Compute => {
            let mv = microversion.unwrap_or(WANTED_COMPUTE_MICROVERSION);
            if let Ok(v) = HeaderValue::from_str(&format!("compute {mv}")) {
                headers.insert("openstack-api-version", v);
            }
            if let Ok(v) = HeaderValue::from_str(mv) {
                headers.insert("x-openstack-nova-api-version", v);
            }
        }
        OpenStackApiService::Volume => {
            if let Ok(v) = HeaderValue::from_str(&format!("volume {VOLUME_MICROVERSION}")) {
                headers.insert("openstack-api-version", v);
            }
        }
        OpenStackApiService::Placement => {
            if let Ok(v) = HeaderValue::from_str(&format!("placement {PLACEMENT_MICROVERSION}")) {
                headers.insert("openstack-api-version", v);
            }
        }
        OpenStackApiService::Sharev2 => {
            if let Ok(v) =
                HeaderValue::from_str(&format!("shared-file-system {MANILA_MICROVERSION}"))
            {
                headers.insert("openstack-api-version", v.clone());
                headers.insert("x-openstack-manila-api-version", v);
            }
        }
        _ => {}
    }

    for (k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }

    let req_method = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|e| format!("Invalid HTTP method {method}: {e}"))?;
    let mut builder = client.request(req_method, &url).headers(headers);
    if let Some(json_body) = body {
        builder = builder.json(json_body);
    }

    let resp = builder
        .send()
        .await
        .map_err(|e| format!("OpenStack {} request failed: {e}", service.display_name()))?;
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.map_err(|e| {
        format!(
            "Failed reading {} response body: {e}",
            service.display_name()
        )
    })?;
    if bytes.len() > MAX_OPENSTACK_RESPONSE_BYTES {
        return Err(format!(
            "{} response exceeded 8 MiB safety limit",
            service.display_name()
        ));
    }
    let body_text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_slice::<Value>(&bytes).ok();
    Ok(ServiceResponse {
        status,
        body_text,
        json,
    })
}

fn to_reach_instance(row: &Value) -> OpenStackReachInstance {
    let obj = row.as_object();
    let str_field = |k: &str| {
        obj.and_then(|o| o.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    OpenStackReachInstance {
        id: str_field("id").unwrap_or_default(),
        name: str_field("name"),
        project_id: str_field("tenant_id").or_else(|| str_field("project_id")),
        project_name: None,
        host: str_field("OS-EXT-SRV-ATTR:host").or_else(|| str_field("host")),
        status: str_field("status"),
    }
}

struct ChangeFacts {
    instances: Vec<OpenStackReachInstance>,
    live_targets: Vec<OpenStackLiveTarget>,
    hosts: Vec<OpenStackReachHost>,
    on_host: Vec<OpenStackReachInstance>,
    agent: Option<OpenStackReachAgent>,
    is_complete: bool,
    problems: Vec<String>,
}

async fn read_host_fact(
    client: &reqwest::Client,
    session: &KeystoneSession,
    host: &str,
    problems: &mut Vec<String>,
) -> OpenStackReachHost {
    let mut query = BTreeMap::new();
    query.insert("host".to_string(), host.to_string());
    query.insert(
        "binary".to_string(),
        OPENSTACK_CHANGEABLE_COMPUTE_SERVICE.to_string(),
    );
    match call_openstack_service(
        client,
        session,
        OpenStackApiService::Compute,
        "GET",
        "/os-services",
        &query,
        &BTreeMap::new(),
        None,
        None,
    )
    .await
    {
        Ok(resp) if (200..300).contains(&resp.status) => {
            let row = resp
                .json
                .as_ref()
                .and_then(|j| j.get("services"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_object);
            if let Some(obj) = row {
                OpenStackReachHost {
                    name: host.to_string(),
                    state: obj.get("state").and_then(Value::as_str).map(str::to_string),
                    status: obj
                        .get("status")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    forced_down: obj.get("forced_down").and_then(Value::as_bool),
                    disabled_reason: obj
                        .get("disabled_reason")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                }
            } else {
                problems.push(format!("Nova has no nova-compute on a host called {host}."));
                OpenStackReachHost {
                    name: host.to_string(),
                    state: None,
                    status: None,
                    forced_down: None,
                    disabled_reason: None,
                }
            }
        }
        Ok(resp) => {
            problems.push(format!(
                "Nova /os-services for {host} returned HTTP {}",
                resp.status
            ));
            OpenStackReachHost {
                name: host.to_string(),
                state: None,
                status: None,
                forced_down: None,
                disabled_reason: None,
            }
        }
        Err(err) => {
            problems.push(err);
            OpenStackReachHost {
                name: host.to_string(),
                state: None,
                status: None,
                forced_down: None,
                disabled_reason: None,
            }
        }
    }
}

async fn read_instances_on_host(
    client: &reqwest::Client,
    session: &KeystoneSession,
    host: &str,
    problems: &mut Vec<String>,
) -> (Vec<OpenStackReachInstance>, bool) {
    let mut query = BTreeMap::new();
    query.insert("all_tenants".to_string(), "1".to_string());
    query.insert("host".to_string(), host.to_string());
    query.insert("limit".to_string(), OPENSTACK_MAX_LIST_LIMIT.to_string());
    match call_openstack_service(
        client,
        session,
        OpenStackApiService::Compute,
        "GET",
        "/servers/detail",
        &query,
        &BTreeMap::new(),
        None,
        None,
    )
    .await
    {
        Ok(resp) if (200..300).contains(&resp.status) => {
            let rows = resp
                .json
                .as_ref()
                .and_then(|j| j.get("servers"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let complete = rows.len() < OPENSTACK_MAX_LIST_LIMIT;
            let filtered = rows
                .iter()
                .map(to_reach_instance)
                .filter(|inst| inst.host.as_deref() == Some(host))
                .collect();
            (filtered, complete)
        }
        Ok(resp) => {
            problems.push(format!(
                "Nova /servers/detail for host {host} returned HTTP {}",
                resp.status
            ));
            (Vec::new(), false)
        }
        Err(err) => {
            problems.push(err);
            (Vec::new(), false)
        }
    }
}

async fn read_change_facts(
    client: &reqwest::Client,
    session: &KeystoneSession,
    change: &OpenStackChange,
    for_dry_run: bool,
) -> ChangeFacts {
    let mut facts = ChangeFacts {
        instances: Vec::new(),
        live_targets: Vec::new(),
        hosts: Vec::new(),
        on_host: Vec::new(),
        agent: None,
        is_complete: true,
        problems: Vec::new(),
    };

    if !change.servers.is_empty() {
        let mut seen_hosts: BTreeSet<String> = BTreeSet::new();
        for server_id in &change.servers {
            let path = format!("/servers/{server_id}");
            match call_openstack_service(
                client,
                session,
                OpenStackApiService::Compute,
                "GET",
                &path,
                &BTreeMap::new(),
                &BTreeMap::new(),
                None,
                None,
            )
            .await
            {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    if let Some(srv) = resp.json.as_ref().and_then(|j| j.get("server")) {
                        let inst = to_reach_instance(srv);
                        if let Some(h) = &inst.host {
                            seen_hosts.insert(h.clone());
                        }
                        facts.live_targets.push(OpenStackLiveTarget {
                            target: format!("{INSTANCE_TARGET_PREFIX}{}", inst.id),
                            project_id: inst.project_id.clone(),
                            hosts: inst.host.iter().cloned().collect(),
                        });
                        facts.instances.push(inst);
                    } else {
                        facts
                            .problems
                            .push(format!("Nova returned no server object for {server_id}"));
                        facts.is_complete = false;
                    }
                }
                Ok(resp) => {
                    facts.problems.push(format!(
                        "Nova /servers/{server_id} returned HTTP {}",
                        resp.status
                    ));
                    facts.is_complete = false;
                }
                Err(err) => {
                    facts.problems.push(err);
                    facts.is_complete = false;
                }
            }
        }
        if for_dry_run {
            let named_ids: BTreeSet<&str> = change.servers.iter().map(String::as_str).collect();
            for host in seen_hosts {
                let host_fact = read_host_fact(client, session, &host, &mut facts.problems).await;
                facts.hosts.push(host_fact);
                if change.route == "server evacuate" {
                    let (host_instances, complete) =
                        read_instances_on_host(client, session, &host, &mut facts.problems).await;
                    if !complete {
                        facts.is_complete = false;
                    }
                    for inst in host_instances {
                        if !named_ids.contains(inst.id.as_str()) {
                            facts.on_host.push(inst);
                        }
                    }
                }
            }
        }
    } else if let Some(host) = &change.host {
        let host_fact = read_host_fact(client, session, host, &mut facts.problems).await;
        facts.hosts.push(host_fact);
        facts.live_targets.push(OpenStackLiveTarget {
            target: format!("{HOST_TARGET_PREFIX}{host}"),
            project_id: None,
            hosts: vec![host.clone()],
        });
        if for_dry_run {
            let (host_instances, complete) =
                read_instances_on_host(client, session, host, &mut facts.problems).await;
            if !complete {
                facts.is_complete = false;
            }
            facts.on_host = host_instances;
        }
    } else if let Some(agent_id) = &change.agent {
        let path = format!("/agents/{agent_id}");
        match call_openstack_service(
            client,
            session,
            OpenStackApiService::Network,
            "GET",
            &path,
            &BTreeMap::new(),
            &BTreeMap::new(),
            None,
            None,
        )
        .await
        {
            Ok(resp) if (200..300).contains(&resp.status) => {
                let obj = resp
                    .json
                    .as_ref()
                    .and_then(|j| j.get("agent"))
                    .and_then(Value::as_object);
                let host = obj
                    .and_then(|o| o.get("host"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let binary = obj
                    .and_then(|o| o.get("binary"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                facts.live_targets.push(OpenStackLiveTarget {
                    target: format!("{AGENT_TARGET_PREFIX}{agent_id}"),
                    project_id: None,
                    hosts: host.iter().cloned().collect(),
                });
                facts.agent = Some(OpenStackReachAgent {
                    id: agent_id.clone(),
                    binary,
                    host,
                });
            }
            Ok(resp) => {
                facts.problems.push(format!(
                    "Neutron /agents/{agent_id} returned HTTP {}",
                    resp.status
                ));
                facts.is_complete = false;
            }
            Err(err) => {
                facts.problems.push(err);
                facts.is_complete = false;
            }
        }
    }

    facts
}

async fn read_project_names(
    client: &reqwest::Client,
    session: &KeystoneSession,
    project_ids: &[String],
) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for pid in project_ids.iter().take(OPENSTACK_REACH_MAX_LISTED_PROJECTS) {
        let path = format!("/projects/{pid}");
        if let Ok(resp) = call_openstack_service(
            client,
            session,
            OpenStackApiService::Identity,
            "GET",
            &path,
            &BTreeMap::new(),
            &BTreeMap::new(),
            None,
            None,
        )
        .await
        {
            if (200..300).contains(&resp.status) {
                if let Some(name) = resp
                    .json
                    .as_ref()
                    .and_then(|j| j.get("project"))
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str)
                {
                    names.insert(pid.clone(), name.to_string());
                }
            }
        }
    }
    names
}

/// Executes a [`GuardedCommand`] for `AiResourceType::OpenStackCloud` directly against
/// OpenStack REST endpoints using the configured read/write credentials.
pub async fn execute_openstack_guarded_command(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    let refused_prefix = refusal_prefix(Some(AiResourceType::OpenStackCloud));
    let parsed = match parse_openstack_argv(&guarded.argv) {
        OpenStackParseOutcome::Allowed(req) => req,
        OpenStackParseOutcome::Denied(reason) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!("{refused_prefix}: {reason}.")),
            };
        }
    };

    let read_conn = match resolve_openstack_read_connection(env) {
        Ok(c) => c,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!("{refused_prefix}: {err}")),
            };
        }
    };

    let timeout = Duration::from_millis(guarded.timeout_in_ms.max(1_000));
    let read_client = match build_http_client(&read_conn, timeout) {
        Ok(c) => c,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };

    let read_session = match keystone_login(&read_client, &read_conn).await {
        Ok(s) => s,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };

    // 1. Dry run (`openstack dry-run <change>`).
    if let Some(inner) = parsed.dry_run_of.as_deref() {
        let Some(change) = inner.change.as_ref() else {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!("{refused_prefix}: dry-run target is not a change")),
            };
        };
        let facts = read_change_facts(&read_client, &read_session, change, true).await;
        let project_ids: Vec<String> = facts
            .instances
            .iter()
            .chain(facts.on_host.iter())
            .filter_map(|i| i.project_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let project_names = read_project_names(&read_client, &read_session, &project_ids).await;

        let inner_argv: Vec<String> = std::iter::once(OPENSTACK_PROGRAM.to_string())
            .chain(guarded.argv.iter().skip(2).cloned())
            .collect();
        let inner_policy = evaluate_openstack_argv(&inner_argv);
        let merged_protected = merge_targets(&[&config.protected_targets]);

        let mut would_be_refused = PrepareGuard::describe_write_refusal(
            config,
            &inner_policy,
            &merged_protected,
            AiResourceType::OpenStackCloud,
        );
        if would_be_refused.is_none() {
            would_be_refused = get_openstack_live_scope_refusal(
                &inner_policy.display_command,
                &facts.live_targets,
                &merged_protected,
                &config.write_targets,
            );
        }
        if would_be_refused.is_none() {
            if let Err(err) = resolve_openstack_write_connection(env, &read_conn) {
                would_be_refused = Some(err);
            }
        }
        if would_be_refused.is_none() && change.route == "server evacuate" {
            if let Some(running) = facts
                .hosts
                .iter()
                .find(|h| h.state.as_deref() == Some("up"))
            {
                would_be_refused = Some(format!(
                    "Nova only takes an evacuation once the instance's host is down, and nova-compute on {} reads up. Evacuating a host that is alive would run an instance twice.",
                    running.name
                ));
            }
        }

        let is_about_instances = !change.servers.is_empty();
        let reach = build_openstack_change_reach(
            &change.route,
            if is_about_instances {
                "changes"
            } else {
                "on-host"
            },
            if is_about_instances {
                &facts.instances
            } else {
                &facts.on_host
            },
            &project_names,
            &facts.hosts,
            facts.agent.clone(),
            if is_about_instances {
                &facts.on_host
            } else {
                &[]
            },
            facts.is_complete,
            &facts.problems,
            would_be_refused,
        );

        let body = format!(
            "Nothing was changed. {}\n{}",
            describe_openstack_change_reach_counts(&reach),
            render_openstack_change_reach(&reach)
        );
        let redacted = redact_openstack_text(&body);
        let (capped, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
        return ResourceCommandExecutionResult {
            success: true,
            exit_code: 0,
            stdout: capped,
            stderr: String::new(),
            truncated,
            error: None,
        };
    }

    // 2. Write change (`SafeWrite` / `RiskyWrite`).
    if let Some(change) = parsed.change.as_ref() {
        let write_conn = match resolve_openstack_write_connection(env, &read_conn) {
            Ok(c) => c,
            Err(err) => {
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                    error: Some(format!("{refused_prefix}: {err}")),
                };
            }
        };

        let facts = read_change_facts(&read_client, &read_session, change, false).await;
        if let Some(first_problem) = facts.problems.first() {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(redact_openstack_text(&format!(
                    "{refused_prefix}: it could not read what \"{}\" would touch, so it changed nothing. {first_problem}",
                    guarded.display_command
                ))),
            };
        }

        let merged_protected = merge_targets(&[&config.protected_targets]);
        if let Some(scope_refusal) = get_openstack_live_scope_refusal(
            &guarded.display_command,
            &facts.live_targets,
            &merged_protected,
            &config.write_targets,
        ) {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(redact_openstack_text(&format!(
                    "{refused_prefix}: {scope_refusal}"
                ))),
            };
        }

        let write_client = match build_http_client(&write_conn, timeout) {
            Ok(c) => c,
            Err(err) => {
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                    error: Some(err),
                };
            }
        };
        let write_session = match keystone_login(&write_client, &write_conn).await {
            Ok(s) => s,
            Err(err) => {
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                    error: Some(err),
                };
            }
        };

        let mut lines: Vec<String> = Vec::new();
        for path in &parsed.paths {
            match call_openstack_service(
                &write_client,
                &write_session,
                parsed.service,
                &parsed.method,
                path,
                &parsed.query,
                &parsed.headers,
                parsed.microversion.as_deref(),
                parsed.body.as_ref(),
            )
            .await
            {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    lines.push(format!(
                        "{} {} {} -> HTTP {}",
                        parsed.service.display_name(),
                        parsed.method,
                        path,
                        resp.status
                    ));
                }
                Ok(resp) => {
                    let msg = format!(
                        "{} {} {} returned HTTP {}: {}",
                        parsed.service.display_name(),
                        parsed.method,
                        path,
                        resp.status,
                        redact_openstack_text(resp.body_text.trim())
                    );
                    let (capped, truncated) =
                        cap_output_bytes(&lines.join("\n"), MAX_RESOURCE_OUTPUT_BYTES);
                    return ResourceCommandExecutionResult {
                        success: false,
                        exit_code: 1,
                        stdout: capped,
                        stderr: msg.clone(),
                        truncated,
                        error: Some(msg),
                    };
                }
                Err(err) => {
                    let (capped, truncated) =
                        cap_output_bytes(&lines.join("\n"), MAX_RESOURCE_OUTPUT_BYTES);
                    return ResourceCommandExecutionResult {
                        success: false,
                        exit_code: 1,
                        stdout: capped,
                        stderr: err.clone(),
                        truncated,
                        error: Some(err),
                    };
                }
            }
        }

        let redacted = redact_openstack_text(&lines.join("\n"));
        let (capped, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
        return ResourceCommandExecutionResult {
            success: true,
            exit_code: 0,
            stdout: capped,
            stderr: String::new(),
            truncated,
            error: None,
        };
    }

    // 3. Regular Read route (`GET`).
    let resp = match call_openstack_service(
        &read_client,
        &read_session,
        parsed.service,
        &parsed.method,
        &parsed.path,
        &parsed.query,
        &parsed.headers,
        parsed.microversion.as_deref(),
        None,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };

    if !(200..300).contains(&resp.status) {
        let msg = format!(
            "{} returned HTTP {}: {}",
            parsed.service.display_name(),
            resp.status,
            redact_openstack_text(resp.body_text.trim())
        );
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: 1,
            stdout: String::new(),
            stderr: msg.clone(),
            truncated: false,
            error: Some(msg),
        };
    }

    let rendered = if let Some(json_body) = resp.json {
        let masked_body = mask_secret_fields(&json_body, 0);
        if let Some(list_key) = &parsed.list_key {
            let rows = masked_body
                .as_array()
                .cloned()
                .or_else(|| masked_body.get(list_key).and_then(Value::as_array).cloned())
                .unwrap_or_default();
            let projected = project_list_rows(&parsed.route, &rows);
            let masked_projected = mask_secret_fields(&Value::Array(projected), 0);
            match parsed.format {
                OpenStackOutputFormat::Json => {
                    serde_json::to_string_pretty(&masked_projected).unwrap_or_default()
                }
                OpenStackOutputFormat::Table => {
                    let arr = masked_projected.as_array().cloned().unwrap_or_default();
                    render_table(&arr)
                }
            }
        } else {
            let unwrapped = unwrap_object_answer(&masked_body);
            let masked_unwrapped = mask_secret_fields(&unwrapped, 0);
            serde_json::to_string_pretty(&masked_unwrapped).unwrap_or_default()
        }
    } else {
        resp.body_text
    };

    let redacted = redact_openstack_text(&rendered);
    let (capped, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    ResourceCommandExecutionResult {
        success: true,
        exit_code: 0,
        stdout: capped,
        stderr: String::new(),
        truncated,
        error: None,
    }
}

/// Formats a [`ResourceCommandExecutionResult`] into the `[stdout]` / `[stderr]`
/// wire envelope expected by the server and E2E record rig.
pub fn format_resource_output(result: &ResourceCommandExecutionResult) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !result.stdout.is_empty() {
        parts.push(format!("[stdout]\n{}", result.stdout));
    }
    if !result.stderr.is_empty() {
        parts.push(format!("[stderr]\n{}", result.stderr));
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_ai::{render_resource_display_command, tokenize_resource_command};
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post, put};
    use axum::{Json, Router};
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tempfile::NamedTempFile;
    use tokio::net::TcpListener;

    #[test]
    fn policy_evaluates_reads_writes_dry_run_and_denials() {
        let read = evaluate_openstack_argv(&[
            "openstack".into(),
            "compute".into(),
            "service".into(),
            "list".into(),
            "--service".into(),
            "nova-compute".into(),
        ]);
        assert_eq!(read.tier, ResourceCommandTier::Read);

        let enable = evaluate_openstack_argv(&[
            "openstack".into(),
            "compute".into(),
            "service".into(),
            "set".into(),
            "--enable".into(),
            "compute-01".into(),
            "nova-compute".into(),
        ]);
        assert_eq!(enable.tier, ResourceCommandTier::SafeWrite);
        assert!(!enable.requires_human);

        let evacuate = evaluate_openstack_argv(&[
            "openstack".into(),
            "server".into(),
            "evacuate".into(),
            "11111111-1111-4111-8111-111111111111".into(),
        ]);
        assert_eq!(evacuate.tier, ResourceCommandTier::RiskyWrite);
        assert!(evacuate.requires_human);

        let dry = get_openstack_dry_run_command(
            "openstack compute service set --enable compute-01 nova-compute",
        );
        assert_eq!(
            dry.as_deref(),
            Some("openstack dry-run compute service set --enable compute-01 nova-compute")
        );
        assert!(get_openstack_dry_run_command("openstack server list").is_none());

        for denied_cmd in [
            "openstack server delete srv-1",
            "openstack server stop srv-1",
            "openstack server set --state error srv-1",
            "openstack user list",
            "openstack quota set --instances 100 ou-research",
            "openstack security group delete default",
            "openstack compute service set --down compute-01 nova-compute",
            "openstack server migrate confirm srv-1",
            "openstack server reboot srv-1 --hard",
        ] {
            let argv = tokenize_resource_command(denied_cmd).unwrap_or_default();
            let res = evaluate_openstack_argv(&argv);
            assert_eq!(
                res.tier,
                ResourceCommandTier::Denied,
                "expected {denied_cmd} to be denied"
            );
        }
    }

    fn policy_of(command: &str) -> ResourceCommandPolicyResult {
        evaluate_openstack_argv(&tokenize_resource_command(command).unwrap_or_default())
    }

    fn entries(list: &[&str]) -> Vec<String> {
        list.iter().map(|entry| (*entry).to_string()).collect()
    }

    const INSTANCE: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_INSTANCE: &str = "22222222-2222-4222-8222-222222222222";

    #[test]
    fn a_change_names_its_targets_as_node_names_them() {
        let cases: [(String, Vec<String>); 6] = [
            (
                format!("openstack server start {INSTANCE}"),
                vec![format!("instance:{INSTANCE}")],
            ),
            (
                format!("openstack server migrate {INSTANCE}"),
                vec![
                    format!("instance:{INSTANCE}"),
                    "destination:the-scheduler-chooses".to_string(),
                ],
            ),
            (
                format!("openstack server migrate live {INSTANCE} --host compute-02"),
                vec![
                    format!("instance:{INSTANCE}"),
                    "destination:compute-02".to_string(),
                ],
            ),
            (
                format!("openstack server evacuate {INSTANCE}"),
                vec![
                    format!("instance:{INSTANCE}"),
                    "destination:the-scheduler-chooses".to_string(),
                ],
            ),
            (
                "openstack compute service set --enable compute-01 nova-compute".to_string(),
                vec!["host:compute-01".to_string()],
            ),
            (
                format!("openstack network agent set --disable {INSTANCE}"),
                vec![format!("agent:{INSTANCE}")],
            ),
        ];
        for (command, targets) in cases {
            let policy = policy_of(&command);
            assert!(policy.tier.is_write(), "{command}: {policy:?}");
            assert_eq!(policy.targets, targets, "{command}");
        }
        // A read names nothing it changes.
        assert!(policy_of("openstack server list").targets.is_empty());
    }

    #[test]
    fn protected_and_write_entries_hold_a_change_as_node_held_it() {
        let refusal = |command: &str, write: &[&str], protected: &[&str]| {
            ou_resource_policy::get_write_scope_refusal(
                &policy_of(command),
                true,
                &entries(write),
                &entries(protected),
                AiResourceType::OpenStackCloud,
            )
        };
        let disable = "openstack compute service set --disable --disable-reason \"patching\" compute-01 nova-compute";
        // A protected host: its own service, a move the scheduler places, and a move to it by
        // its full name.
        for command in [
            disable.to_string(),
            format!("openstack server migrate {INSTANCE}"),
            format!("openstack server migrate {INSTANCE} --host compute-01.example.internal"),
        ] {
            let refused = refusal(&command, &[], &["host:compute-01"]);
            assert!(
                refused
                    .as_deref()
                    .is_some_and(|r| r.contains("protects (host:compute-01)")
                        && r.ends_with(PROTECTED_WINS_NOTE)),
                "{command}: {refused:?}"
            );
        }
        // A move named to another host stays off it.
        assert_eq!(
            refusal(
                &format!("openstack server migrate {INSTANCE} --host compute-02"),
                &[],
                &["host:compute-01"]
            ),
            None
        );
        // A protected instance, compared as the dispatcher compares (any case, a glob).
        assert!(refusal(
            &format!("openstack server start {INSTANCE}"),
            &[],
            &["INSTANCE:11111111-*"]
        )
        .is_some());
        assert_eq!(
            refusal(
                &format!("openstack server start {OTHER_INSTANCE}"),
                &[],
                &["instance:11111111-*"]
            ),
            None
        );

        // Write targets: an instance held to a project is decided on what the agent reads.
        assert_eq!(
            refusal(
                &format!("openstack server start {INSTANCE}"),
                &["project:abc123"],
                &[]
            ),
            None
        );
        assert_eq!(
            refusal(
                &format!("openstack server start {INSTANCE}"),
                &[&format!("instance:{INSTANCE}")],
                &[]
            ),
            None
        );
        let outside = refusal(
            &format!("openstack server start {OTHER_INSTANCE}"),
            &[&format!("instance:{INSTANCE}")],
            &[],
        );
        assert!(
            outside
                .as_deref()
                .is_some_and(|r| r.contains("which is outside the targets")),
            "{outside:?}"
        );
        // A host list holds a host's service and every move's destination.
        assert!(refusal(disable, &["host:compute-0*"], &[]).is_none());
        assert!(refusal(
            "openstack compute service set --enable compute-11 nova-compute",
            &["host:compute-0*"],
            &[]
        )
        .is_some());
        assert!(refusal(
            &format!("openstack server migrate {INSTANCE}"),
            &["host:compute-0*"],
            &[]
        )
        .is_some());
        // Reads are never held to either list.
        assert_eq!(
            refusal("openstack server list", &["host:x"], &["host:y"]),
            None
        );
    }

    #[test]
    fn what_the_agent_read_holds_a_change_to_protected_projects_and_hosts() {
        let instance = |project: Option<&str>, hosts: &[&str]| OpenStackLiveTarget {
            target: format!("instance:{INSTANCE}"),
            project_id: project.map(str::to_string),
            hosts: hosts.iter().map(|host| (*host).to_string()).collect(),
        };
        let shown = "openstack server start";
        let refusal = |live: OpenStackLiveTarget, protected: &[&str], write: &[&str]| {
            get_openstack_live_scope_refusal(shown, &[live], &entries(protected), &entries(write))
        };
        assert_eq!(
            refusal(instance(Some("ab12"), &["compute-01"]), &["project:AB12"], &[]),
            Some(format!("\"{shown}\" would change instance:{INSTANCE}, in project ab12, which the OpenStack AI agent protects (project:AB12). {PROTECTED_WINS_NOTE}"))
        );
        assert_eq!(
            refusal(instance(None, &["compute-01"]), &["project:ab12"], &[]),
            Some(format!("\"{shown}\" would change instance:{INSTANCE}, and the agent could not read which project it is in, so it cannot show that it stays off project:ab12. It did not run."))
        );
        assert!(
            refusal(
                instance(Some("ab12"), &["compute-01.example.internal"]),
                &["host:compute-01"],
                &[]
            )
            .is_some_and(|r| r.contains(
                "on host compute-01.example.internal, which the OpenStack AI agent protects"
            ))
        );
        assert!(
            refusal(instance(Some("ab12"), &[]), &["host:compute-01"], &[])
                .is_some_and(|r| r.contains("could not read which host it is on"))
        );
        assert!(refusal(
            instance(Some("ab12"), &["compute-01"]),
            &[&format!("instance:{INSTANCE}")],
            &[]
        )
        .is_some());
        // A host that is not protected, in a project that is not: nothing to refuse.
        assert_eq!(
            refusal(
                instance(Some("ab12"), &["compute-02"]),
                &["host:compute-01", "project:cd34"],
                &[]
            ),
            None
        );

        // Write targets, on what it read.
        assert_eq!(
            refusal(
                instance(Some("ab12"), &["compute-01"]),
                &[],
                &["project:ab*"]
            ),
            None
        );
        assert_eq!(
            refusal(
                instance(Some("ab12"), &["compute-01"]),
                &[],
                &["host:compute-01"]
            ),
            None
        );
        let outside = refusal(
            instance(Some("ab12"), &["compute-01"]),
            &[],
            &["project:cd34"],
        );
        assert_eq!(
            outside,
            Some(format!("\"{shown}\" would change instance:{INSTANCE}, in project ab12, on host compute-01, which is outside the targets the OpenStack AI agent may change (ONEUPTIME_AI_WRITE_TARGETS=project:cd34). Add it there and restart the agent, or leave this change to a person."))
        );
        // What it could not read is never in scope.
        assert!(refusal(instance(None, &[]), &[], &["project:ab12"]).is_some());
    }

    #[test]
    fn an_entry_that_does_not_say_what_it_is_keeps_the_agent_read_only() {
        for (entry, problem) in [
            ("web-1", Some("\"web-1\" does not say what it is: write project:ID, host:NAME or instance:ID.")),
            ("Instance:ab12", Some("\"Instance:ab12\" does not say what it is: write project:ID, host:NAME or instance:ID.")),
            (":ab12", Some("\":ab12\" does not say what it is: write project:ID, host:NAME or instance:ID.")),
            ("host:bad name", Some("\"host:bad name\" is not a host's name: letters, digits, dots, dashes and underscores, with * for any run of them.")),
            ("instance:my-vm", Some("\"instance:my-vm\" is not an ID: write the ID a list prints (with * for any run of it), because a name can be reused. openstack project show NAME -f value -c id prints a project's.")),
            ("host:compute_01.example", None),
            ("host:*", None),
            ("instance:11111111-*", None),
            ("project:AB12cd", None),
        ] {
            assert_eq!(
                policy::describe_openstack_target_entry_problem(entry).as_deref(),
                problem,
                "{entry}"
            );
        }
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
                "id",
            ),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
                "secret",
            ),
            ("ONEUPTIME_AI_PROTECTED_TARGETS", "web-1,host:compute-01"),
        ]);
        let config = crate::resource_ai::ResourceAiConfig::from_env(
            &env,
            Some(AiResourceType::OpenStackCloud),
        );
        assert!(!config.allow_writes);
        assert_eq!(
            config.writes_off_reason.as_deref(),
            Some("ONEUPTIME_AI_PROTECTED_TARGETS: \"web-1\" does not say what it is: write project:ID, host:NAME or instance:ID.")
        );
    }

    #[test]
    fn auto_execution_ladder_always_asks_for_evacuate() {
        let ladder = |command: &str, allowlist: &[String], bypass: bool| {
            ou_resource_policy::evaluate_for_auto_execution(
                AiResourceType::OpenStackCloud,
                command,
                allowlist,
                bypass,
            )
        };
        let cmd = "openstack server evacuate 11111111-1111-4111-8111-111111111111";
        for bypass in [false, true] {
            for allowlist in [vec![], vec![cmd.to_string()]] {
                let eval = ladder(cmd, &allowlist, bypass);
                assert_eq!(
                    eval.verdict,
                    ou_resource_policy::AutoExecutionVerdict::RequiresApproval
                );
                assert!(eval.requires_human);
            }
        }
        // A safe change runs unattended; a riskier one once allowlisted, or approvals bypassed.
        let enable = "openstack compute service set --enable compute-01 nova-compute";
        assert_eq!(
            ladder(enable, &[], false).verdict,
            ou_resource_policy::AutoExecutionVerdict::AutoApproved
        );
        let hard = "openstack server reboot --hard 11111111-1111-4111-8111-111111111111";
        assert_eq!(
            ladder(hard, &[], false).verdict,
            ou_resource_policy::AutoExecutionVerdict::RequiresApproval
        );
        assert_eq!(
            ladder(hard, &[hard.to_string()], false).verdict,
            ou_resource_policy::AutoExecutionVerdict::AutoApproved
        );
        assert_eq!(
            ladder(hard, &[], true).verdict,
            ou_resource_policy::AutoExecutionVerdict::AutoApproved
        );
    }

    #[test]
    fn change_reach_round_trips_and_masks_user_data() {
        let mut projects = HashMap::new();
        projects.insert("proj-1".to_string(), "ou-research".to_string());
        let reach = build_openstack_change_reach(
            "server evacuate",
            "changes",
            &[OpenStackReachInstance {
                id: "srv-1".to_string(),
                name: Some("ou-evacuate-research".to_string()),
                project_id: Some("proj-1".to_string()),
                project_name: None,
                host: Some("ou-fake-compute".to_string()),
                status: Some("ACTIVE".to_string()),
            }],
            &projects,
            &[OpenStackReachHost {
                name: "ou-fake-compute".to_string(),
                state: Some("down".to_string()),
                status: Some("enabled".to_string()),
                forced_down: Some(false),
                disabled_reason: None,
            }],
            None,
            &[],
            true,
            &[],
            None,
        );
        let rendered = render_openstack_change_reach(&reach);
        let parsed = read_openstack_change_reach(&rendered);
        assert_eq!(parsed, Some(reach));

        let masked = mask_secret_fields(
            &json!({
                "id": "srv-1",
                "OS-EXT-SRV-ATTR:user_data": "cGFzc3dvcmQ6IHNlY3JldA==",
                "empty_user_data": "",
                "null_user_data": null
            }),
            0,
        );
        assert_eq!(masked["OS-EXT-SRV-ATTR:user_data"], "[redacted]");
        assert_eq!(masked["empty_user_data"], "");
        assert!(masked["null_user_data"].is_null());
    }

    #[derive(Clone)]
    struct FakeCloudState {
        base_url: String,
        service_status: Arc<Mutex<String>>,
        write_tokens_seen: Arc<Mutex<Vec<String>>>,
    }

    #[tokio::test]
    async fn live_mock_openstack_read_mask_dry_run_and_enable_write() {
        let listener = match TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(_) => return,
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(_) => return,
        };
        let base_url = format!("http://{addr}");
        let state = FakeCloudState {
            base_url: base_url.clone(),
            service_status: Arc::new(Mutex::new("disabled".to_string())),
            write_tokens_seen: Arc::new(Mutex::new(Vec::new())),
        };

        let app = Router::new()
            .route(
                "/identity/v3/auth/tokens",
                post(|State(st): State<FakeCloudState>, Json(body): Json<Value>| async move {
                    let is_write = body
                        .pointer("/auth/identity/application_credential/id")
                        .and_then(Value::as_str)
                        == Some("write-cred-id");
                    let token = if is_write { "write-token" } else { "read-token" };
                    let catalog = json!({
                        "token": {
                            "catalog": [
                                { "type": "compute", "endpoints": [{ "interface": "public", "url": format!("{}/compute/v2.1", st.base_url) }] },
                                { "type": "identity", "endpoints": [{ "interface": "public", "url": format!("{}/identity/v3", st.base_url) }] }
                            ]
                        }
                    });
                    (
                        StatusCode::CREATED,
                        [("x-subject-token", token)],
                        Json(catalog),
                    )
                }),
            )
            .route(
                "/compute/v2.1/servers/11111111-1111-4111-8111-111111111111",
                get(|| async {
                    Json(json!({
                        "server": {
                            "id": "11111111-1111-4111-8111-111111111111",
                            "name": "ou-user-data",
                            "status": "ACTIVE",
                            "tenant_id": "proj-1",
                            "OS-EXT-SRV-ATTR:host": "compute-01",
                            "OS-EXT-SRV-ATTR:user_data": "c2VjcmV0LXBhc3N3b3Jk"
                        }
                    }))
                }),
            )
            .route(
                "/compute/v2.1/servers/detail",
                get(|| async {
                    Json(json!({
                        "servers": [{
                            "id": "11111111-1111-4111-8111-111111111111",
                            "name": "ou-user-data",
                            "status": "ACTIVE",
                            "tenant_id": "proj-1",
                            "host_status": "UP",
                            "OS-EXT-SRV-ATTR:host": "compute-01"
                        }]
                    }))
                }),
            )
            .route(
                "/compute/v2.1/os-services",
                get(|State(st): State<FakeCloudState>| async move {
                    let status = st.service_status.lock().clone();
                    Json(json!({
                        "services": [{
                            "id": "1",
                            "binary": "nova-compute",
                            "host": "compute-01",
                            "zone": "nova",
                            "status": status,
                            "state": "up",
                            "forced_down": false,
                            "disabled_reason": "ou rig: planned"
                        }]
                    }))
                }),
            )
            .route(
                "/compute/v2.1/os-services/enable",
                put(
                    |State(st): State<FakeCloudState>, headers: axum::http::HeaderMap| async move {
                        let tok = headers
                            .get("x-auth-token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        st.write_tokens_seen.lock().push(tok.clone());
                        if tok != "write-token" {
                            return StatusCode::FORBIDDEN.into_response();
                        }
                        *st.service_status.lock() = "enabled".to_string();
                        Json(json!({ "service": { "status": "enabled" } })).into_response()
                    },
                ),
            )
            .route(
                "/identity/v3/projects/proj-1",
                get(|| async {
                    Json(json!({ "project": { "id": "proj-1", "name": "ou-research" } }))
                }),
            )
            .with_state(state.clone());

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds_file = match NamedTempFile::new() {
            Ok(f) => f,
            Err(_) => return,
        };
        let clouds_yaml = format!(
            "clouds:\n  devstack-admin:\n    auth:\n      auth_url: {base_url}/identity/v3\n      username: admin\n      password: read-password\n      project_name: admin\n"
        );
        assert!(fs::write(clouds_file.path(), clouds_yaml).is_ok());

        let env = EnvSource::from_pairs(vec![
            (
                "OS_CLIENT_CONFIG_FILE",
                clouds_file.path().to_string_lossy().into_owned(),
            ),
            ("ONEUPTIME_AI_OPENSTACK_CLOUD", "devstack-admin".to_string()),
            ("OPENSTACK_CLOUD_NAME", "rig".to_string()),
            ("ONEUPTIME_AI_ALLOW_WRITES", "true".to_string()),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
                "write-cred-id".to_string(),
            ),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
                "write-cred-secret".to_string(),
            ),
            ("OPENSTACK_AUTH_URL", format!("{base_url}/identity/v3")),
        ]);
        let config = ResourceAiConfig::from_env(&env, Some(AiResourceType::OpenStackCloud));

        // 1. Read server show redacts user_data
        let guarded_read = GuardedCommand {
            resource_type: AiResourceType::OpenStackCloud,
            program: "openstack".to_string(),
            args: vec![
                "server".into(),
                "show".into(),
                "11111111-1111-4111-8111-111111111111".into(),
                "-f".into(),
                "json".into(),
            ],
            argv: vec![
                "openstack".into(),
                "server".into(),
                "show".into(),
                "11111111-1111-4111-8111-111111111111".into(),
                "-f".into(),
                "json".into(),
            ],
            tier: ResourceCommandTier::Read,
            display_command: "openstack server show 11111111-1111-4111-8111-111111111111 -f json"
                .to_string(),
            policy: evaluate_openstack_argv(&[
                "openstack".into(),
                "server".into(),
                "show".into(),
                "11111111-1111-4111-8111-111111111111".into(),
                "-f".into(),
                "json".into(),
            ]),
            timeout_in_ms: 10_000,
        };
        let res = execute_openstack_guarded_command(&config, &env, &guarded_read).await;
        assert!(res.success, "read failed: {:?}", res.error);
        assert!(res.stdout.contains("\"[redacted]\""));
        assert!(!res.stdout.contains("c2VjcmV0LXBhc3N3b3Jk"));

        // 2. Dry-run reports disabled host and zero refusal
        let dry_argv = vec![
            "openstack".into(),
            "dry-run".into(),
            "compute".into(),
            "service".into(),
            "set".into(),
            "--enable".into(),
            "compute-01".into(),
            "nova-compute".into(),
        ];
        let guarded_dry = GuardedCommand {
            resource_type: AiResourceType::OpenStackCloud,
            program: "openstack".to_string(),
            args: dry_argv[1..].to_vec(),
            argv: dry_argv.clone(),
            tier: ResourceCommandTier::Read,
            display_command: render_resource_display_command(&dry_argv),
            policy: evaluate_openstack_argv(&dry_argv),
            timeout_in_ms: 10_000,
        };
        let dry_res = execute_openstack_guarded_command(&config, &env, &guarded_dry).await;
        assert!(dry_res.success, "dry-run failed: {:?}", dry_res.error);
        let reach = read_openstack_change_reach(&dry_res.stdout);
        assert!(reach.is_some());
        if let Some(reach) = reach {
            assert_eq!(reach.hosts.len(), 1);
            assert_eq!(reach.hosts[0].status.as_deref(), Some("disabled"));
            assert!(reach.would_be_refused.is_none());
            assert_eq!(reach.projects.len(), 1);
            assert_eq!(reach.projects[0].name.as_deref(), Some("ou-research"));
        }
        // Service stayed disabled during dry run.
        assert_eq!(*state.service_status.lock(), "disabled");

        // 3. Approved write uses dedicated write token and enables service
        let write_argv = vec![
            "openstack".into(),
            "compute".into(),
            "service".into(),
            "set".into(),
            "--enable".into(),
            "compute-01".into(),
            "nova-compute".into(),
        ];
        let guarded_write = GuardedCommand {
            resource_type: AiResourceType::OpenStackCloud,
            program: "openstack".to_string(),
            args: write_argv[1..].to_vec(),
            argv: write_argv.clone(),
            tier: ResourceCommandTier::SafeWrite,
            display_command: render_resource_display_command(&write_argv),
            policy: evaluate_openstack_argv(&write_argv),
            timeout_in_ms: 10_000,
        };
        let write_res = execute_openstack_guarded_command(&config, &env, &guarded_write).await;
        assert!(write_res.success, "write failed: {:?}", write_res.error);
        assert_eq!(*state.service_status.lock(), "enabled");
        assert_eq!(*state.write_tokens_seen.lock(), vec!["write-token"]);
    }
}
