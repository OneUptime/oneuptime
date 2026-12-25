//! WHAT MAKING A STATUS PAGE FOR A CLOUD, OR FOR ONE OF ITS PROJECTS, WILL DO, BEFORE IT DOES IT
//! (Node's `Types/OpenStack/OpenStackStatusPagePlan.ts`).
//!
//! Regions as groups, and each region's services as rows, each backed by the monitors that say
//! whether it works. A monitor that already watches what a row needs is reused: a second one
//! beside it would open a second incident for the same failure. Making a page is two steps with
//! one answer: this says what would be made, a person reads it, and that is what is made, or the
//! make is refused because the cloud has changed since.

use crate::status_page_service::STATUS_PAGE_SERVICES;
use ou_kubernetes::js_builtins::locale_compare_default;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A region of a cloud, and the API rows it has: `compute`, `network` and so on.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRegion {
    /// None for a cloud whose API rows name no region.
    pub region_name: Option<String>,
    /// The services it has. One it does not have shows no trace.
    pub api_names: BTreeSet<String>,
}

/// A monitor of the cloud that is there already, made from one of its templates.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExistingMonitor {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The template it was made from.
    pub template_id: String,
    /// The region it is narrowed to, or none for a monitor of the whole cloud.
    pub region_name: Option<String>,
}

/// A monitor behind a row: one that is there, or one that will be made.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedMonitor {
    /// The template it was, or will be, made from.
    pub template_id: &'static str,
    /// What it is called, or will be.
    pub name: String,
    /// The region of its row.
    pub region_name: Option<String>,
    /// None when it will be made.
    pub existing_monitor_id: Option<String>,
    /// Set when this one will open nothing itself: the monitor of the whole cloud of this name
    /// already opens the incident for the failure, and this one only says which region it is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incidents_opened_by: Option<String>,
}

/// A service in a region: a row of the page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedRow {
    /// What the page calls it.
    pub service: &'static str,
    /// What says whether it works.
    pub monitors: Vec<PlannedMonitor>,
    /// What an objective for this row reads too, once a check from outside is on. Never on the
    /// page's row.
    pub check_monitors: Vec<PlannedMonitor>,
}

/// A region of the page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedGroup {
    /// None for a cloud whose API rows name no region.
    pub region_name: Option<String>,
    /// What the page calls it.
    pub name: String,
    /// Its services.
    pub rows: Vec<PlannedRow>,
}

/// What making a cloud's page will do.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPagePlan {
    /// What the page will be called.
    pub name: String,
    /// Its regions.
    pub groups: Vec<PlannedGroup>,
    /// How many monitors its rows still need.
    pub monitors_to_make: usize,
    /// How many of its monitors are there already.
    pub monitors_reused: usize,
}

/// `name`, and which region it is of.
pub fn in_region(name: &str, region_name: Option<&str>) -> String {
    match region_name {
        Some(region) => format!("{name} ({region})"),
        None => name.to_string(),
    }
}

/// `planMonitor`: the monitor of a template for one region's row.
fn plan_monitor(
    template_id: &'static str,
    template_name: &str,
    region_name: Option<&str>,
    cloud_name: &str,
    is_only_region: bool,
    existing: &[ExistingMonitor],
) -> PlannedMonitor {
    let planned = |name: String, existing: Option<&ExistingMonitor>| PlannedMonitor {
        template_id,
        name,
        region_name: region_name.map(str::to_string),
        existing_monitor_id: existing.map(|monitor| monitor.id.clone()),
        incidents_opened_by: None,
    };
    let of_region = |region: Option<&str>| {
        existing.iter().find(|monitor| {
            monitor.template_id == template_id && monitor.region_name.as_deref() == region
        })
    };
    if let Some(monitor) = of_region(region_name) {
        return planned(monitor.name.clone(), Some(monitor));
    }
    let whole_cloud = of_region(None);
    // With one region, one that reads the whole cloud reads that region: it is the row's monitor.
    if let Some(monitor) = whole_cloud.filter(|_| is_only_region) {
        return planned(monitor.name.clone(), Some(monitor));
    }
    // With several, one region failing would turn every region's row red on it, so the row needs
    // its own. That one opens nothing, or one failure would open two incidents.
    let name = in_region(&format!("{cloud_name} - {template_name}"), region_name);
    PlannedMonitor {
        incidents_opened_by: whole_cloud.map(|monitor| monitor.name.clone()),
        ..planned(name, None)
    }
}

/// What making a page for this cloud will do (`buildOpenStackStatusPagePlan`). `template_name`
/// names a template the cloud is offered; one it names none for is not planned.
pub fn status_page_plan<'n>(
    cloud_name: &str,
    regions: &[CloudRegion],
    existing: &[ExistingMonitor],
    template_name: impl Fn(&str) -> Option<&'n str>,
) -> StatusPagePlan {
    let mut regions: Vec<&CloudRegion> = regions.iter().collect();
    regions.sort_by(|first, second| {
        compare_regions(first.region_name.as_deref(), second.region_name.as_deref())
    });
    let is_only_region = regions.len() == 1;
    let plan = |template_ids: &[&'static str], region_name: Option<&str>| -> Vec<PlannedMonitor> {
        template_ids
            .iter()
            .copied()
            .filter_map(|template_id| {
                Some(plan_monitor(
                    template_id,
                    template_name(template_id)?,
                    region_name,
                    cloud_name,
                    is_only_region,
                    existing,
                ))
            })
            .collect()
    };
    let groups: Vec<PlannedGroup> = regions
        .into_iter()
        .filter_map(|region| {
            let region_name = region.region_name.as_deref();
            let rows: Vec<PlannedRow> = STATUS_PAGE_SERVICES
                .iter()
                .filter(|service| region.api_names.contains(service.api_name))
                .map(|service| PlannedRow {
                    service: service.service,
                    monitors: plan(service.template_ids, region_name),
                    check_monitors: plan(service.check_template_ids, region_name),
                })
                // Nothing to say whether it works is nothing to show.
                .filter(|row| !row.monitors.is_empty())
                .collect();
            (!rows.is_empty()).then(|| PlannedGroup {
                region_name: region.region_name.clone(),
                name: region_name.unwrap_or(cloud_name).to_string(),
                rows,
            })
        })
        .collect();
    let existing_ids: Vec<Option<&str>> = groups
        .iter()
        .flat_map(|group| &group.rows)
        .flat_map(|row| &row.monitors)
        .map(|monitor| monitor.existing_monitor_id.as_deref())
        .collect();
    let monitors_to_make = existing_ids.iter().filter(|id| id.is_none()).count();
    let monitors_reused = existing_ids
        .into_iter()
        .flatten()
        .collect::<BTreeSet<&str>>()
        .len();
    StatusPagePlan {
        name: format!("{cloud_name} status"),
        groups,
        monitors_to_make,
        monitors_reused,
    }
}

/// How regions are ordered on a page: by name, one without a name first.
fn compare_regions(first: Option<&str>, second: Option<&str>) -> std::cmp::Ordering {
    locale_compare_default(first.unwrap_or(""), second.unwrap_or(""))
}

/// The kinds of parts a project's page has rows for, each with its service
/// (`SERVICE_OF_PROJECT_KIND`).
pub const PROJECT_PAGE_KINDS: [(&str, &str); 5] = [
    ("Instance", "Compute"),
    ("Router", "Networking"),
    ("FloatingIp", "Networking"),
    ("Volume", "Block Storage"),
    ("LoadBalancer", "Load Balancing"),
];

/// How many parts of a kind a project has in a region.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectHolding {
    /// The parts' kind.
    pub kind: String,
    /// The region they are in, or none for a cloud that names none.
    pub region_name: Option<String>,
    /// How many there are.
    pub count: i64,
}

/// A row of a project's page: a service it uses, in a region it uses it in.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPageRow {
    /// None for a cloud that names no region.
    pub region_name: Option<String>,
    /// What the page calls the service.
    pub service: &'static str,
    /// What the row's own monitor will be called.
    pub monitor_name: String,
    /// How much of it the project has, so that the project recognises itself in the plan.
    pub holding_count: i64,
}

/// What making a project's page will do.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPagePlan {
    /// What the page will be called.
    pub name: String,
    /// What the project uses, and only that: nothing on the page can come from anyone else.
    pub rows: Vec<ProjectPageRow>,
}

/// What making a page for this project of the cloud will do (`buildOpenStackProjectPagePlan`).
pub fn project_page_plan(
    project_name: Option<&str>,
    project_id: &str,
    holdings: &[ProjectHolding],
) -> ProjectPagePlan {
    let name = project_name
        .filter(|name| !name.is_empty())
        .unwrap_or(project_id);
    let mut rows: Vec<ProjectPageRow> = Vec::new();
    for holding in holdings.iter().filter(|holding| holding.count > 0) {
        let Some((_, service)) = PROJECT_PAGE_KINDS
            .iter()
            .find(|(kind, _)| *kind == holding.kind)
        else {
            continue;
        };
        match rows
            .iter_mut()
            .find(|row| row.service == *service && row.region_name == holding.region_name)
        {
            Some(row) => row.holding_count += holding.count,
            None => rows.push(ProjectPageRow {
                region_name: holding.region_name.clone(),
                service,
                monitor_name: in_region(
                    &format!("{name} - {service}"),
                    holding.region_name.as_deref(),
                ),
                holding_count: holding.count,
            }),
        }
    }
    let place = |row: &ProjectPageRow| {
        STATUS_PAGE_SERVICES
            .iter()
            .position(|service| service.service == row.service)
    };
    rows.sort_by(|first, second| {
        compare_regions(first.region_name.as_deref(), second.region_name.as_deref())
            .then_with(|| place(first).cmp(&place(second)))
    });
    ProjectPagePlan {
        name: format!("{name} status"),
        rows,
    }
}
