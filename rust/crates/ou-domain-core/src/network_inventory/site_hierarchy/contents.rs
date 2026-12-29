//! What is at the sites of a page: the devices and the monitors that the status of a site is
//! rolled up from (`crate::network_site_rollup`), its own and those of the sites below it.

use super::super::fleet::{devices_by_site, HealthCounts};
use super::super::reads::{ProjectReads, Statuses};
use super::super::site_monitors::{monitors_by_site, MonitorBucket};
use super::{sites_below, Site, MAX_SITES_NAMED};
use crate::DomainError;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// The devices and the monitors at a site and at every site below it, by how they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Contents {
    pub device_stats: HealthCounts,
    pub monitor_stats: HealthCounts,
}

/// How many monitors there are at each site of the project and at the sites below it, as its status
/// counts them, for the sites with any.
pub(in super::super) async fn monitors_of_each_site(
    reads: &ProjectReads,
) -> Result<Vec<(String, i64)>, DomainError> {
    // How they are makes no difference.
    let monitors = monitors_by_site(reads, None, &Statuses::new()).await?;
    if monitors.is_empty() {
        return Ok(Vec::new());
    }
    let sites = sites_below(reads, None, &["parentSiteId", "materializedPath"]).await?;
    let at_sites = AtSites {
        sites: by_id(&sites),
        devices: Vec::new(),
        monitors,
    };
    let of_each = at_sites.of_each(&sites).into_iter();
    let mut counts: Vec<(String, i64)> = of_each
        .map(|(site, contents)| (site.to_string(), contents.monitor_stats.total))
        .collect();
    counts.sort();
    Ok(counts)
}

fn by_id(sites: &[Site]) -> HashMap<&str, &Site> {
    sites.iter().map(|site| (site.id.as_str(), site)).collect()
}

/// The devices and monitors at the sites of a page.
pub(super) struct AtSites<'a> {
    /// The sites of the page, by their ids.
    sites: HashMap<&'a str, &'a Site>,
    devices: Vec<(String, HealthCounts)>,
    monitors: Vec<MonitorBucket>,
}

impl<'a> AtSites<'a> {
    /// Those at `site`, whose page it is, and at the sites `below` it: from the top, all that are
    /// at a site.
    pub(super) async fn read(
        reads: &ProjectReads,
        site: Option<&str>,
        below: &'a [Site],
        statuses: &Statuses,
    ) -> Result<Self, DomainError> {
        let in_view: Option<Vec<String>> = site
            .map(|site| {
                let below = below.iter().map(|site| site.id.clone());
                std::iter::once(site.to_string()).chain(below).collect()
            })
            .filter(|sites: &Vec<String>| sites.len() <= MAX_SITES_NAMED);
        // The map only adds them to what it says of a site: who may not read them still sees it.
        let devices = if reads.may_read("NetworkDevice") {
            devices_by_site(reads, in_view.as_deref()).await?
        } else {
            Vec::new()
        };
        Ok(Self {
            sites: by_id(below),
            devices: devices
                .into_iter()
                .filter_map(|bucket| {
                    let health = bucket.health(statuses);
                    Some((bucket.site_id?, health))
                })
                .collect(),
            monitors: monitors_by_site(reads, in_view.as_deref(), statuses).await?,
        })
    }

    /// The site and those above it, as far as the page knows it.
    fn lineage<'s>(&'s self, id: &'s str) -> HashSet<&'s str> {
        let site = self.sites.get(id);
        let above = site.into_iter().flat_map(|site| site.above());
        let parent = site.and_then(|site| site.parent.as_deref());
        above.chain(parent).chain([id]).collect()
    }

    /// What is at each of `sites` and below it, for those with anything.
    pub(super) fn of_each<'s>(
        &'s self,
        sites: impl IntoIterator<Item = &'s Site>,
    ) -> HashMap<&'s str, Contents> {
        let asked: HashSet<&str> = sites.into_iter().map(|site| site.id.as_str()).collect();
        let mut contents: HashMap<&str, Contents> = HashMap::new();
        for (site, devices) in &self.devices {
            for site in self.lineage(site).intersection(&asked) {
                let at_site = contents.entry(*site).or_default();
                at_site.device_stats.add(*devices);
            }
        }
        for monitors in &self.monitors {
            // Where the devices are counted that they stand for, they are not.
            let device_sites = monitors.device_sites.iter();
            let counted: HashSet<&str> = device_sites.flat_map(|site| self.lineage(site)).collect();
            for site in self.lineage(&monitors.site_id).intersection(&asked) {
                if !counted.contains(site) {
                    let at_site = contents.entry(*site).or_default();
                    at_site.monitor_stats.add(monitors.health);
                }
            }
        }
        contents
    }

    /// What is at `site` itself, whose page it is, and at none of the sites below it. A monitor
    /// that stands for a device at one of those is not counted: the site counts the device.
    pub(super) fn of_itself(&self, site: &str) -> Contents {
        let mut contents = Contents::default();
        for (_, devices) in self.devices.iter().filter(|(at, _)| at == site) {
            contents.device_stats.add(*devices);
        }
        let is_in_view = |at: &String| at == site || self.sites.contains_key(at.as_str());
        for monitors in self.monitors.iter().filter(|it| it.site_id == site) {
            if !monitors.device_sites.iter().any(is_in_view) {
                contents.monitor_stats.add(monitors.health);
            }
        }
        contents
    }
}
