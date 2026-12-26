//! The words an investigation is told it in, as Node's investigations had them
//! (`LinkedInfrastructureContext.buildContextSection`). Each part starts with an empty line, and
//! says nothing where nothing was read. A name is a tenant's own word: it is quoted, so that it
//! ends where it ends.

use super::needs::{status_word, Need, Needs};
use super::{Clean, Place, Through, CLOUD, HOST, KUBERNETES_CLUSTER};
use crate::openstack_reach::AlertContext;
use ou_openstack::alert_context::RegionWide;
use ou_openstack::blast_radius::{
    describe_blast_radius, describe_holdings, is_blast_radius_empty, BlastRadius, BlastRadiusOwner,
};
use ou_openstack::instance_metrics::BusyInstance;
use ou_openstack::links::{
    describe_reach_across_products, is_reach_across_products_empty, ReachAcrossProducts,
};
use ou_telemetry::inventory::openstack::events::CLOUD_LOG_ATTRIBUTE;
use ou_telemetry::inventory::openstack::kind;
use ou_telemetry::openstack_logs::attribute;
use serde_json::Value;

const MAX_NAME_LENGTH: usize = 200;
const MAX_MESSAGE_LENGTH: usize = 300;

/// A text between quotation marks, which end where it ends.
fn json(text: &str) -> String {
    Value::from(text).to_string()
}

/// A name, cleaned and quoted.
fn quoted(name: &str, clean: Clean) -> String {
    json(&clean(name, MAX_NAME_LENGTH))
}

/// An id as it is, or quoted when it holds more than an id does.
fn id(text: &str, clean: Clean) -> String {
    let mut letters = text.chars();
    let is_id = text.len() <= MAX_NAME_LENGTH
        && letters.all(|letter| letter.is_ascii_alphanumeric() || "-_./:".contains(letter));
    if is_id {
        text.to_string()
    } else {
        quoted(text, clean)
    }
}

/// The name of something, or its id where it has none.
fn name_or_id<'a>(name: Option<&'a str>, id: &'a str) -> &'a str {
    name.filter(|name| !name.is_empty()).unwrap_or(id)
}

/// `lines` as a part of the section, after an empty line; nothing for none.
fn part(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    format!("\n{}\n", lines.join("\n"))
}

/// What the record is about, and what that takes with it (`describeOpenStack`).
pub(super) fn about(about: &AlertContext, clean: Clean) -> String {
    let mut lines = Vec::new();
    if let Some(project_id) = about.project_id.as_deref() {
        let name = name_or_id(about.project_name.as_deref(), project_id);
        lines.push(format!(
            "It is about OpenStack project {} (id: {}).",
            quoted(name, clean),
            id(project_id, clean)
        ));
    }
    if let Some(wide) = &about.region_wide {
        lines.push(region_wide(wide, clean));
    }
    if let Some(radius) = &about.radius {
        add_radius(&mut lines, radius, about.region_wide.is_some(), clean);
        if let Some(reach) = &radius.across_products {
            add_reach(&mut lines, reach, clean);
        }
    }
    if !about.busiest_instances.is_empty() {
        lines.push("The instances using the most of this hypervisor:".to_string());
        let busiest = about.busiest_instances.iter();
        lines.extend(busiest.map(|instance| format!("- {}", busy_instance(instance, clean))));
    }
    part(&lines)
}

/// `describeRegionWide`.
fn region_wide(wide: &RegionWide, clean: Clean) -> String {
    let title = wide.service_title();
    if wide.is_whole_cloud {
        return format!("This is about the whole cloud, not one part of it: the {title} API, which every region depends on.");
    }
    let region = wide.region_name.as_deref().filter(|name| !name.is_empty());
    let region = region.map(|name| format!(" of region {}", quoted(name, clean)));
    format!(
        "This is about a whole region, not one part of it: the {title} API{}.",
        region.unwrap_or_default()
    )
}

/// What the part holds, project by project, and what it belongs to.
fn add_radius(lines: &mut Vec<String>, radius: &BlastRadius, is_region_wide: bool, clean: Clean) {
    if !radius.is_known {
        lines.push("What was collected from this cloud does not say what this part holds, so do not read that as nothing.".to_string());
    } else if !is_blast_radius_empty(radius) {
        let what = if is_region_wide {
            "What it takes with it, every project there with anything on it"
        } else {
            "What this part takes with it"
        };
        lines.push(format!("{what}: {}.", describe_blast_radius(radius)));
        for project in &radius.projects {
            let name = name_or_id(project.name.as_deref(), &project.project_id);
            lines.push(format!(
                "- OpenStack project {} (id: {}): {}",
                quoted(name, clean),
                id(&project.project_id, clean),
                describe_holdings(&project.holdings)
            ));
        }
        let more = radius.project_count - radius.projects.len() as f64;
        if more > 0.0 {
            let projects = if more == 1.0 { "project" } else { "projects" };
            lines.push(format!("- and {more} more {projects}"));
        }
    }
    let owner_name = |owner: &BlastRadiusOwner| {
        quoted(name_or_id(owner.name.as_deref(), &owner.external_id), clean)
    };
    for owner in radius.belongs_to.iter().flatten() {
        let what = if owner.kind == kind::CONTAINER_CLUSTER {
            "Magnum Kubernetes cluster"
        } else {
            "Heat stack"
        };
        let status = owner.status.as_deref().filter(|status| !status.is_empty());
        let reads = status.map(|status| format!(", which reads {}", status_word(Some(status))));
        lines.push(format!(
            "Part of {what} {}{}.",
            owner_name(owner),
            reads.unwrap_or_default()
        ));
    }
    let clusters = radius.magnum_clusters.iter().flatten();
    let clusters: Vec<String> = clusters.map(owner_name).collect();
    if !clusters.is_empty() {
        lines.push(format!(
            "Magnum Kubernetes clusters with a server on it: {}.",
            clusters.join(", ")
        ));
    }
}

/// What the part takes with it beyond the cloud.
fn add_reach(lines: &mut Vec<String>, reach: &ReachAcrossProducts, clean: Clean) {
    if is_reach_across_products_empty(reach) {
        return;
    }
    lines.push(format!(
        "Beyond the cloud it takes: {}.",
        describe_reach_across_products(reach)
    ));
    for host in &reach.hosts {
        let what = if host.is_hypervisor {
            ": this hypervisor's own machine"
        } else {
            ""
        };
        lines.push(format!(
            "- Host {} (resourceType: {HOST}, resourceId: {}){what}",
            quoted(&host.name, clean),
            host.id
        ));
    }
    for cluster in &reach.kubernetes_clusters {
        let nodes = if cluster.node_count == 1 {
            "node"
        } else {
            "nodes"
        };
        lines.push(format!(
            "- Kubernetes cluster {} (resourceType: {KUBERNETES_CLUSTER}, resourceId: {}): {} {nodes}",
            quoted(&cluster.name, clean),
            cluster.id,
            cluster.node_count
        ));
    }
    for service in &reach.services {
        lines.push(format!(
            "- Service {} (serviceId: {})",
            quoted(&service.name, clean),
            service.id
        ));
    }
}

/// `describeBusyInstance`.
fn busy_instance(instance: &BusyInstance, clean: Clean) -> String {
    let reading = &instance.reading;
    let threads = reading
        .cpu_cores
        .map(|cores| format!("{cores:.1} CPU threads"));
    let waits = reading.contention_percent.map(|percent| {
        format!(
            "waiting {}% of its time for the hypervisor",
            percent.round()
        )
    });
    let facts: Vec<String> = threads.into_iter().chain(waits).collect();
    let name = name_or_id(instance.name.as_deref(), &reading.instance_id);
    let mut line = format!(
        "Instance {} (id: {})",
        quoted(name, clean),
        id(&reading.instance_id, clean)
    );
    if !facts.is_empty() {
        line.push_str(": ");
        line.push_str(&facts.join(", "));
    }
    line
}

/// What needs someone on `cloud`, as the investigation calls it (`describeOpenStackAttention`).
pub(super) fn needs(cloud: &str, needs: &Needs, clean: Clean) -> String {
    let mut lines = Vec::new();
    if !needs.named.is_empty() {
        lines.push(format!("What reads as down, failed or full on {cloud} right now, from what its Needs attention list reads, what everything stands on first. This is what was last collected, so check each with a command before you rely on it:"));
        lines.extend(needs.named.iter().map(|one| need(one, clean)));
        let more = needs.more.iter();
        lines.extend(more.map(|(of_kind, count)| format!("- and {count} more of kind {of_kind}")));
    } else if needs.has_services {
        lines.push(format!("Nothing reads as down, failed or full on {cloud} right now, from what its Needs attention list reads."));
    }
    part(&lines)
}

/// `describeOpenStackAttentionRow`.
fn need(need: &Need, clean: Clean) -> String {
    let named = |before: &str, name: &Option<String>, after: &str| {
        let name = name.as_deref();
        name.map(|name| format!("{before}{}{after}", quoted(name, clean)))
            .unwrap_or_default()
    };
    let message = need.message.as_deref().map(|message| {
        let message = json(&clean(message, MAX_MESSAGE_LENGTH));
        format!(" It failed with: {message}")
    });
    format!(
        "- {} {}{}{}: {}.{}",
        need.kind,
        quoted(&need.name, clean),
        named(" on ", &need.on, ""),
        named(" (id: ", &need.id, ")"),
        need.why,
        message.unwrap_or_default()
    )
}

/// How the cloud's logs are read: those of the part the record is about, and a request's across
/// every service, which is how a failure is followed through a cloud (`describeOpenStackLogs`).
pub(super) fn logs(
    cloud_name: &str,
    of_part: Option<Vec<(&'static str, String)>>,
    clean: Clean,
) -> String {
    let filter = |attributes: &[(&str, String)]| {
        let of_cloud = (!cloud_name.is_empty()).then_some((CLOUD_LOG_ATTRIBUTE, cloud_name));
        let attributes = attributes.iter().map(|(key, value)| (*key, value.as_str()));
        let pairs: Vec<String> = of_cloud
            .into_iter()
            .chain(attributes)
            .map(|(key, value)| format!("{}:{}", json(key), quoted(value, clean)))
            .collect();
        format!("{{{}}}", pairs.join(","))
    };
    let of_part = of_part.map(|attributes| {
        format!(
            "This part's logs, where the cloud sends them: search_logs with attributes {}.",
            filter(&attributes)
        )
    });
    let of_request = filter(&[(attribute::REQUEST_ROOT_ID, "req-...".to_string())]);
    let of_request = format!("To follow a request through the cloud: `openstack server event list <instance id>`, run through the agent, names the request behind each thing that happened to an instance (req-...), and search_logs with attributes {of_request} reads what every service wrote about it. No lines means this cloud does not send its logs, not that nothing happened.");
    let lines: Vec<String> = of_part.into_iter().chain([of_request]).collect();
    part(&lines)
}

/// Where what the record is linked to runs: how to walk down from a service to a hypervisor
/// (`describeOpenStackPlacements`).
pub(super) fn places(places: &[Place<'_>], clean: Clean) -> String {
    if places.is_empty() {
        return String::new();
    }
    let mut lines = vec!["Where this infrastructure runs in OpenStack, which the same tools can read as an OpenStack cloud:".to_string()];
    lines.extend(places.iter().map(|place| describe_place(place, clean)));
    part(&lines)
}

fn describe_place(place: &Place<'_>, clean: Clean) -> String {
    let at = &place.placement;
    let known = |name: Option<&str>| quoted(name_or_id(name, "unknown"), clean);
    let through = place.through.as_ref().map(|Through { noun, name, .. }| {
        let name = quoted(name, clean);
        format!(", through {noun} {name},")
    });
    let hypervisor = known(at.hypervisor_name.as_deref());
    let part = if at.is_hypervisor() {
        format!("OpenStack hypervisor {hypervisor}")
    } else {
        let name = name_or_id(at.name.as_deref(), &at.external_id);
        format!(
            "OpenStack instance {} (id: {}) on hypervisor {hypervisor}",
            quoted(name, clean),
            id(&at.external_id, clean)
        )
    };
    let zone = at.availability_zone.as_deref();
    let zone = zone.map(|zone| format!(" in zone {}", quoted(zone, clean)));
    let project = at.open_stack_project_id.as_deref().map(|project_id| {
        let name = name_or_id(at.open_stack_project_name.as_deref(), project_id);
        format!(", in project {}", quoted(name, clean))
    });
    format!(
        "- {}{} is {part}{}{}, of cloud {} (resourceType: {CLOUD}, resourceId: {})",
        place.resource.described,
        through.unwrap_or_default(),
        zone.unwrap_or_default(),
        project.unwrap_or_default(),
        known(at.cloud_name.as_deref()),
        at.open_stack_cloud_id
    )
}
