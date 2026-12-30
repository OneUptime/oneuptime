//! Links drawn by rule: every device with all of a rule's child labels hangs off the one device
//! that has all of its parent labels, in the whole project or at each site
//! (`NetworkDeviceLinkRuleUtil`).
//!
//! Where no device has the parent labels, or several have them, a rule draws nothing: a link to
//! one of two would state a cable nobody spoke of. It says so instead, once a rule, for an empty
//! map looks like a rule that works.

use ou_kubernetes::js_builtins::locale_compare_default;
use ou_model_hooks::js;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

/// What is added to a warning when there are more devices than the rules were tried on
/// (`TRUNCATED_DEVICE_LIST_NOTE`).
pub(super) const TRUNCATED_NOTE: &str =
    "The device list was truncated, so some of these may be false alarms.";
/// How many sites a message names (`MAX_NAMED_SITES`).
const NAMED_SITES: usize = 3;
/// How many sites a warning lists (`MAX_LISTED_SITES`).
pub(super) const LISTED_SITES: usize = 100;
/// How much of a site's name a message gives (`MAX_SITE_NAME_LENGTH`).
const SITE_NAME_LENGTH: usize = 40;

/// A device as a rule sees it (`LinkRuleDeviceInput`).
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct LabelledDevice {
    pub id: String,
    pub label_ids: HashSet<String>,
    pub site_id: Option<String>,
    pub site_name: Option<String>,
}

/// A rule that is turned on (`LinkRuleInput`).
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct Rule {
    pub id: String,
    pub name: Option<String>,
    pub child_label_ids: Vec<String>,
    pub parent_label_ids: Vec<String>,
    pub scope: Option<String>,
}

impl Rule {
    /// Whether it could draw anything: without labels a rule would mean every device.
    pub(super) fn has_labels(&self) -> bool {
        !self.child_label_ids.is_empty() && !self.parent_label_ids.is_empty()
    }
}

/// A link a rule draws (`LinkRuleLink`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RuleLink {
    pub child: String,
    pub parent: String,
}

/// A site a rule could not be drawn at (`LinkRuleWarningSite`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FailingSite {
    pub site_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    pub reason: &'static str,
    /// The devices there that hang off nothing.
    pub stranded_device_count: usize,
    pub matched_parent_count: usize,
}

/// Why a rule draws nothing, or not everywhere (`LinkRuleWarning`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Warning {
    pub rule_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_name: Option<String>,
    pub reason: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sites: Option<Vec<FailingSite>>,
    /// All of them, when `sites` was cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_count: Option<usize>,
}

const NO_CHILD_LABELS: &str = "noChildLabels";
const NO_PARENT_LABELS: &str = "noParentLabels";
const NO_PARENT: &str = "noParentMatched";
const SEVERAL_PARENTS: &str = "ambiguousParent";
const NO_CHILDREN: &str = "noChildrenMatched";
const WITHOUT_SITE: &str = "devicesWithoutSite";

/// What a rule finds among some devices (`resolveGroup`).
struct Found {
    links: Vec<RuleLink>,
    parents: usize,
    children: usize,
}

fn find(rule: &Rule, devices: &[&LabelledDevice]) -> Found {
    let with = |labels: &[String]| -> Vec<&LabelledDevice> {
        devices
            .iter()
            .filter(|device| labels.iter().all(|label| device.label_ids.contains(label)))
            .copied()
            .collect()
    };
    let parents = with(&rule.parent_label_ids);
    let children = with(&rule.child_label_ids);
    let links = match parents[..] {
        [parent] => children
            .iter()
            .filter(|child| child.id != parent.id)
            .map(|child| RuleLink {
                child: child.id.clone(),
                parent: parent.id.clone(),
            })
            .collect(),
        _ => Vec::new(),
    };
    Found {
        links,
        parents: parents.len(),
        children: children.len(),
    }
}

/// What a rule draws, and what is to be said of where it could not (`resolveRule`,
/// `getWarning`).
pub(super) fn resolve(rule: &Rule, devices: &[LabelledDevice]) -> (Vec<RuleLink>, Option<Warning>) {
    let warning = |reason: &'static str, message: String| Warning {
        rule_id: rule.id.clone(),
        rule_name: rule.name.clone(),
        reason,
        message,
        sites: None,
        site_count: None,
    };
    for (labels, reason, side) in [
        (&rule.child_label_ids, NO_CHILD_LABELS, "child"),
        (&rule.parent_label_ids, NO_PARENT_LABELS, "parent"),
    ] {
        if labels.is_empty() {
            let message = format!("No {side} labels set, so this rule matches nothing.");
            return (Vec::new(), Some(warning(reason, message)));
        }
    }
    let no_children = || {
        let message = "No device carries the child labels yet.";
        warning(NO_CHILDREN, message.to_string())
    };
    if !is_per_site(rule.scope.as_deref()) {
        let found = find(rule, &devices.iter().collect::<Vec<_>>());
        let warning = match found.parents {
            _ if !found.links.is_empty() => None,
            0 => Some(warning(
                NO_PARENT,
                "No device carries the parent labels, so there is nothing to uplink to."
                    .to_string(),
            )),
            1 => Some(no_children()),
            parents => Some(warning(
                SEVERAL_PARENTS,
                format!("{parents} devices carry the parent labels. {ONE_PARENT}"),
            )),
        };
        return (found.links, warning);
    }
    let sites = at_each_site(rule, devices);
    if sites.failing.is_empty() && sites.without_site == 0 {
        let warning = sites.links.is_empty().then(no_children);
        return (sites.links, warning);
    }
    let reason = sites
        .failing_for(SEVERAL_PARENTS)
        .first()
        .copied()
        .or(sites.failing.first())
        .map_or(WITHOUT_SITE, |site| site.reason);
    let warning = Warning {
        site_count: (!sites.failing.is_empty()).then_some(sites.failing.len()),
        sites: (!sites.failing.is_empty())
            .then(|| sites.failing.iter().take(LISTED_SITES).cloned().collect()),
        ..warning(reason, sites.message())
    };
    (sites.links, Some(warning))
}

const ONE_PARENT: &str = "Exactly one must, or there is no way to tell which is the uplink.";

/// Whether a rule looks for one parent at each site (`NetworkDeviceLinkRuleScopeUtil`); every
/// other scope is the project.
fn is_per_site(scope: Option<&str>) -> bool {
    js::trim(scope.unwrap_or_default()).eq_ignore_ascii_case("site")
}

/// What a rule draws at the sites, and at which it could not.
struct AtSites {
    links: Vec<RuleLink>,
    /// The sites with devices to hang and no one parent, by name.
    failing: Vec<FailingSite>,
    /// All sites with devices to hang.
    applicable: usize,
    /// The devices to hang that are at no site: they are no site of their own.
    without_site: usize,
}

fn at_each_site(rule: &Rule, devices: &[LabelledDevice]) -> AtSites {
    let mut order: Vec<&str> = Vec::new();
    let mut by_site: HashMap<&str, Vec<&LabelledDevice>> = HashMap::new();
    for device in devices {
        let site = js::trim(device.site_id.as_deref().unwrap_or_default());
        by_site
            .entry(site)
            .or_insert_with(|| {
                order.push(site);
                Vec::new()
            })
            .push(device);
    }
    let mut sites = AtSites {
        links: Vec::new(),
        failing: Vec::new(),
        applicable: 0,
        without_site: 0,
    };
    for site in order {
        let here = by_site.get(site).map_or(&[][..], Vec::as_slice);
        let found = find(rule, here);
        if site.is_empty() {
            sites.without_site = found.children;
            continue;
        }
        if !found.links.is_empty() {
            sites.applicable += 1;
            sites.links.extend(found.links);
            continue;
        }
        // A site without devices to hang is no failure: the rule does not speak of it.
        if found.children == 0 || found.parents == 1 {
            continue;
        }
        sites.applicable += 1;
        let site_name = here
            .iter()
            .filter_map(|device| device.site_name.clone())
            .find(|name| !name.is_empty());
        sites.failing.push(FailingSite {
            site_id: site.to_string(),
            site_name,
            reason: if found.parents == 0 {
                NO_PARENT
            } else {
                SEVERAL_PARENTS
            },
            stranded_device_count: found.children,
            matched_parent_count: found.parents,
        });
    }
    // By name: the page asks every minute, and its list is not to change places by itself.
    sites.failing.sort_by(|a, b| {
        let name = |site: &FailingSite| site.site_name.clone().unwrap_or_default();
        locale_compare_default(&name(a), &name(b))
            .then_with(|| locale_compare_default(&a.site_id, &b.site_id))
    });
    sites
}

impl AtSites {
    fn failing_for(&self, reason: &str) -> Vec<&FailingSite> {
        self.failing
            .iter()
            .filter(|site| site.reason == reason)
            .collect()
    }

    fn message(&self) -> String {
        let mut said = Vec::new();
        if self.links.is_empty() {
            said.push("No site resolved this rule.".to_string());
        } else if self.applicable > 1 {
            let drawn = self.applicable - self.failing.len();
            said.push(format!("Drawing in {drawn} of {} sites.", self.applicable));
        }
        let several = self.failing_for(SEVERAL_PARENTS);
        match several[..] {
            [] => {}
            [site] => said.push(format!(
                "{} devices carry the parent labels in {}. {ONE_PARENT}",
                site.matched_parent_count,
                name_sites(&several)
            )),
            _ => said.push(format!(
                "Several devices carry the parent labels in {}. Exactly one per site must, or \
                 there is no way to tell which is the uplink.",
                name_sites(&several)
            )),
        }
        let none = self.failing_for(NO_PARENT);
        if !none.is_empty() {
            let stranded: usize = none.iter().map(|site| site.stranded_device_count).sum();
            let have = if stranded == 1 {
                "device there has"
            } else {
                "devices there have"
            };
            said.push(format!(
                "No device carries the parent labels in {}, so {stranded} {have} no uplink.",
                name_sites(&none)
            ));
        }
        match self.without_site {
            0 => {}
            1 => said.push(
                "1 device carrying the child labels is not assigned to a site, so this \
                 site-scoped rule skips it."
                    .to_string(),
            ),
            devices => said.push(format!(
                "{devices} devices carrying the child labels are not assigned to a site, so this \
                 site-scoped rule skips them."
            )),
        }
        said.join(" ")
    }
}

/// `Unit 4, Unit 9 and 2 more sites` (`describeSiteList`).
fn name_sites(sites: &[&FailingSite]) -> String {
    let mut names: Vec<String> = sites
        .iter()
        .take(NAMED_SITES)
        .map(|site| match site.site_name.as_deref() {
            None => "an unnamed site".to_string(),
            Some(name) if js::length(name) > SITE_NAME_LENGTH => {
                format!("{}…", js::slice(name, SITE_NAME_LENGTH - 1))
            }
            Some(name) => name.to_string(),
        })
        .collect();
    let last = match sites.len() - names.len() {
        0 => names.pop().unwrap_or_default(),
        1 => "1 more site".to_string(),
        more => format!("{more} more sites"),
    };
    if names.is_empty() {
        return last;
    }
    format!("{} and {last}", names.join(", "))
}
