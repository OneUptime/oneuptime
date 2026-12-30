//! Which parts of a cloud read as down, failed or full, and why (`OpenStackAttentionSummary.ts`),
//! and the log lines that are one part's (`OpenStackPartLogFacts.ts`).
//!
//! The rows are those that the cloud's Overview asks for, which hold more than what is wrong: a
//! healthy hypervisor is among them, so that the page can count. Here each says why it is named,
//! and one that has no reason is left out.

use crate::openstack_inventory::attention::Attention;
use crate::openstack_inventory::PartRow;
use crate::openstack_reach::FoundPart;
use chrono::{DateTime, Utc};
use ou_openstack::control_plane::{
    dependency_of_row, is_control_plane_row_current, ControlPlaneRow,
};
use ou_openstack::health_rules::{is_service_down, percent_of, short_host_name};
use ou_telemetry::inventory::openstack::{kind, service, STATUS_DOWN};
use ou_telemetry::openstack_logs::attribute;
use serde_json::Value;

/// The most parts of a kind that are named (`MAX_OPENSTACK_ATTENTION_ROWS_PER_KIND`).
const ROWS_NAMED: usize = 8;
/// A pool or a database that holds more than this is full (`OPENSTACK_STORAGE_POOL_WARNING_PERCENT`).
const FULL_PERCENT: f64 = 85.0;
/// The longest a status is.
const MAX_STATUS_LENGTH: usize = 40;
/// How long an API that not every cloud runs may be quiet (`OPENSTACK_QUIET_SERVICE_MINUTES`).
const QUIET_MINUTES: i64 = 20;

/// The kinds, in the order they are told: what everything stands on comes first (`KIND_ORDER`).
const KINDS: [&str; 22] = [
    kind::API,
    kind::CONTROL_PLANE,
    kind::SERVICE,
    kind::HYPERVISOR,
    kind::BARE_METAL_NODE,
    kind::STORAGE_POOL,
    kind::INSTANCE,
    kind::VOLUME,
    kind::SHARE,
    kind::DATABASE_INSTANCE,
    kind::STACK,
    kind::CONTAINER_CLUSTER,
    kind::LOAD_BALANCER,
    kind::LOAD_BALANCER_POOL,
    kind::AMPHORA,
    kind::ROUTER,
    kind::NETWORK,
    kind::FLOATING_IP,
    kind::DNS_ZONE,
    kind::DNS_RECORDSET,
    kind::IMAGE,
    kind::PROJECT,
];
/// The kinds whose rows are read together with healthy ones, so that only what was found counts.
const READ_WITH_HEALTHY_ONES: [&str; 5] = [
    kind::SERVICE,
    kind::HYPERVISOR,
    kind::CONTROL_PLANE,
    kind::STORAGE_POOL,
    kind::ROUTER,
];
/// The kinds that no command reads by the id of their row.
const NOT_READ_BY_ID: [&str; 5] = [
    kind::API,
    kind::CONTROL_PLANE,
    kind::SERVICE,
    kind::HYPERVISOR,
    kind::STORAGE_POOL,
];

/// A part that needs someone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Need {
    pub(super) kind: &'static str,
    pub(super) name: String,
    /// Its id, where a command can read it by that.
    pub(super) id: Option<String>,
    /// What it sits on, or its region.
    pub(super) on: Option<String>,
    pub(super) why: String,
    /// What Nova recorded about why it failed, in its own words.
    pub(super) message: Option<String>,
}

/// What is wrong on a cloud.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Needs {
    pub(super) named: Vec<Need>,
    /// How many more of a kind there are than are named.
    pub(super) more: Vec<(&'static str, i64)>,
    /// Whether the cloud has reported its services at all: nothing wrong means little otherwise.
    pub(super) has_services: bool,
}

impl Needs {
    /// `summarizeOpenStackAttention`.
    pub(super) fn of(read: &Attention, now: DateTime<Utc>) -> Self {
        let mut rows = read.rows.iter();
        let mut needs = Self {
            has_services: rows.any(|row| row.kind == kind::SERVICE),
            ..Self::default()
        };
        for of_kind in KINDS {
            let rows = read.rows.iter().filter(|row| row.kind == of_kind);
            let found: Vec<Need> = rows.filter_map(|row| need(of_kind, row, now)).collect();
            let count = i64::try_from(found.len()).unwrap_or(i64::MAX);
            let total = if READ_WITH_HEALTHY_ONES.contains(&of_kind) {
                count
            } else {
                let total = read.totals_by_kind.get(of_kind).copied();
                total.unwrap_or_default().max(count)
            };
            needs.named.extend(found.into_iter().take(ROWS_NAMED));
            let named = count.min(i64::try_from(ROWS_NAMED).unwrap_or(i64::MAX));
            if total > named {
                needs.more.push((of_kind, total - named));
            }
        }
        needs
    }
}

fn need(of_kind: &'static str, row: &PartRow, now: DateTime<Utc>) -> Option<Need> {
    let why = why(row, now)?;
    let named = |text: Option<&str>| {
        text.filter(|text| !text.is_empty())
            .map(ToString::to_string)
    };
    let on = match of_kind {
        kind::SERVICE => row.fact("host"),
        kind::INSTANCE => row.hypervisor_name.as_deref(),
        _ => row.region_name.as_deref(),
    };
    Some(Need {
        kind: of_kind,
        name: named(row.name.as_deref()).unwrap_or_else(|| row.external_id.clone()),
        id: (!NOT_READ_BY_ID.contains(&of_kind)).then(|| row.external_id.clone()),
        on: named(on),
        why,
        message: named(row.fact("faultMessage")),
    })
}

/// Why this row needs someone, or none when it was read only so that the page can count it
/// (`whyOf`). A kind whose read keeps only what is wrong says what it kept it for.
fn why(row: &PartRow, now: DateTime<Utc>) -> Option<String> {
    let status = row.status.as_deref().filter(|status| !status.is_empty());
    let reads = status_word(status);
    let is_down = is_service_down(status, row.admin_state.as_deref());
    let says = |what: &str| Some(what.to_string());
    match row.kind.as_str() {
        kind::API if status == Some(STATUS_DOWN) => says("not answering"),
        kind::API => {
            let quiet = row.last_seen_at.map(|at| (now - at).num_minutes());
            match quiet.filter(|minutes| *minutes >= QUIET_MINUTES) {
                Some(minutes) => Some(format!("not heard from for {minutes} minutes")),
                None => says("answering, but behind with its own work"),
            }
        }
        kind::CONTROL_PLANE => {
            let member = ControlPlaneRow {
                name: row.name.clone(),
                region_name: row.region_name.clone(),
                status: row.status.clone(),
                facts: row.facts.clone(),
                last_seen_at: row.last_seen_at,
            };
            let is_current = is_control_plane_row_current(&member, now);
            (is_down && is_current && dependency_of_row(&member).is_some())
                .then(|| "down".to_string())
        }
        kind::SERVICE if is_down => {
            let is_forced = status == Some(STATUS_DOWN) && has(row, "forcedDown");
            says(if is_forced {
                "down, and an operator forced it down"
            } else {
                "down"
            })
        }
        kind::HYPERVISOR if is_down => Some(match row.instance_count {
            Some(1) => "down, holding 1 instance".to_string(),
            Some(count) if count > 1 => format!("down, holding {count} instances"),
            _ => "down".to_string(),
        }),
        kind::SERVICE | kind::HYPERVISOR => None,
        kind::STORAGE_POOL => percent_used(row)
            .filter(|used| *used > FULL_PERCENT)
            .map(percent_full),
        kind::NETWORK => says("almost out of addresses"),
        kind::ROUTER if status.is_some_and(|status| status != "ACTIVE") => {
            Some(format!("status {reads}"))
        }
        kind::ROUTER => is_without_agent(row).then(|| "no L3 agent alive to hold it".to_string()),
        kind::FLOATING_IP => Some(format!("in use, status {reads}")),
        kind::PROJECT => says("near a quota"),
        _ if has_failed(reads) => Some(format!("status {reads}")),
        kind::DATABASE_INSTANCE if percent_used(row).is_some_and(|used| used >= FULL_PERCENT) => {
            percent_used(row).map(percent_full)
        }
        kind::CONTAINER_CLUSTER if row.fact("healthStatus") == Some("UNHEALTHY") => {
            says("its nodes or its API are not healthy")
        }
        kind::LOAD_BALANCER if masters(row) > 1 => {
            says("more than one of its amphorae says that it is the master")
        }
        kind::LOAD_BALANCER_POOL => says("every member of it is down"),
        kind::AMPHORA => {
            let expires = row.fact("certExpiresAt").unwrap_or("soon");
            Some(format!("its certificate expires {expires}"))
        }
        kind::BARE_METAL_NODE if row.admin_state.as_deref() == Some("maintenance") => {
            says("in maintenance for a week or longer")
        }
        kind::BARE_METAL_NODE if status == Some("active") => says("deployed, with its power off"),
        _ => Some(format!("status {reads}, for longer than it should take")),
    }
}

/// A status as a service writes one. Anything else is none, and might be words for the model.
pub(super) fn status_word(status: Option<&str>) -> &str {
    let is_word = |text: &&str| {
        let mut letters = text.chars();
        text.len() <= MAX_STATUS_LENGTH
            && letters.all(|letter| letter.is_ascii_alphanumeric() || "_-() ".contains(letter))
    };
    status.filter(is_word).unwrap_or("unknown")
}

/// Whether a status says that what the part was asked for did not work.
fn has_failed(status: &str) -> bool {
    let status = status.to_lowercase();
    status.contains("error") || status.contains("failed")
}

/// How much of it is used.
fn percent_used(row: &PartRow) -> Option<f64> {
    let bytes = |bytes: Option<i64>| bytes.map(|bytes| bytes as f64);
    percent_of(
        bytes(row.disk_allocated_bytes),
        bytes(row.disk_capacity_bytes),
    )
}

fn percent_full(used: f64) -> String {
    format!("{}% full", used.round())
}

/// How many of a load balancer's amphorae say that they are the master.
fn masters(row: &PartRow) -> i64 {
    let facts = row.facts.as_ref();
    let count = facts.and_then(|facts| facts.get("masterAmphoraCount"));
    count.and_then(Value::as_i64).unwrap_or_default()
}

/// A fact that is true.
fn has(row: &PartRow, fact: &str) -> bool {
    let facts = row.facts.as_ref();
    facts.and_then(|facts| facts.get(fact)) == Some(&Value::Bool(true))
}

/// Whether a router has agents to hold it, and none of them is alive and up
/// (`getOpenStackRouterAgents`).
fn is_without_agent(row: &PartRow) -> bool {
    let agents = row.facts.as_ref().and_then(|facts| facts.get("l3Agents"));
    let Some(Value::Object(agents)) = agents else {
        return false;
    };
    let holds = |agent: &Value| {
        ["isAlive", "isAdminUp"]
            .iter()
            .all(|is| agent.get(is) == Some(&Value::Bool(true)))
    };
    !agents.is_empty() && !agents.values().any(holds)
}

/// The log attributes that make a line the part's, beside its cloud's own
/// (`getOpenStackPartLogAttributes`). None for a kind that no line can be said to be about.
pub(super) fn log_attributes(part: &FoundPart) -> Option<Vec<(&'static str, String)>> {
    let name = part.name.as_deref().filter(|name| !name.is_empty());
    match part.kind.as_str() {
        kind::INSTANCE => Some(vec![(attribute::INSTANCE_ID, part.external_id.clone())]),
        kind::HYPERVISOR => {
            let host = short_host_name(part.hypervisor_name.as_deref().or(name));
            (!host.is_empty()).then(|| vec![(attribute::HOST, host)])
        }
        kind::SERVICE => {
            let mut attributes = vec![(attribute::SERVICE, name?.to_string())];
            // A cinder-volume keeps its backend after an @.
            let host = part.worker_host.as_deref().unwrap_or_default().trim();
            let machine = match host.split_once('@') {
                Some((machine, _)) if !machine.is_empty() => machine,
                _ => host,
            };
            let machine = short_host_name(Some(machine));
            if !machine.is_empty() {
                attributes.push((attribute::HOST, machine));
            }
            Some(attributes)
        }
        kind::API => {
            let component = component_of_api(&name?.to_lowercase())?;
            Some(vec![(attribute::COMPONENT, component.to_string())])
        }
        _ => None,
    }
}

/// The project that an API's logs go by, from its service type (`COMPONENT_OF_API`).
fn component_of_api(service_type: &str) -> Option<&'static str> {
    Some(match service_type {
        service::COMPUTE => "nova",
        service::NETWORK => "neutron",
        service::VOLUME => "cinder",
        service::IMAGE => "glance",
        service::IDENTITY => "keystone",
        service::PLACEMENT => "placement",
        service::BARE_METAL => "ironic",
        _ => return None,
    })
}
