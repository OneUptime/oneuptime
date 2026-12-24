//! Production OpenStack AI command policy, blast-radius change reach, and direct
//! HTTP REST executor for `oneuptime-agent --collector=resource-ai` (#14331).
//!
//! Mirrors `packages/Common/Utils/AiRemediation/Resource/OpenStackCommandPolicy.ts`,
//! `OpenStackChangeReach.ts` (both in `ou_resource_policy::openstack`), and
//! `OpenStackExecutor.ts`:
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

mod clouds;
mod connection;
mod executor;
mod posture;
mod session;

pub(crate) use executor::prepare_refusal;
pub use executor::{execute_openstack_guarded_command, format_resource_output};
pub(crate) use posture::probe_posture;

pub use ou_resource_policy::openstack::{
    build_openstack_change_reach, describe_openstack_change_reach_counts,
    get_openstack_live_scope_refusal, read_openstack_change_reach, render_openstack_change_reach,
    OpenStackChangeReachInput, OpenStackLiveTarget, OpenStackReachAgent, OpenStackReachHost,
    OpenStackReachInstance, OpenStackReachKind, OPENSTACK_COMMAND_ROUTES,
    OPENSTACK_REACH_MAX_LISTED_PROJECTS, PROTECTED_WINS_NOTE,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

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
/// Redaction placeholder matching Node's `RESOURCE_REDACTED_MARKER`.
pub const OPENSTACK_REDACTED_MARKER: &str = "[redacted]";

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
    /// The region it is for, where the command names one.
    pub region_name: Option<String>,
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
        region_name: request.region_name,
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
mod change_tests;
#[cfg(test)]
mod fake_cloud;
#[cfg(test)]
mod tests;
