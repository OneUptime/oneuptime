//! What on a status page an External Status Page monitor watches (`ExternalStatusPageScope.ts`,
//! `ExternalStatusPageComponentNames.ts`): the whole page, one group of it, the components it
//! chose by name, or the chosen components of one group. Its criteria see only those. What is
//! left out is reported too: the chosen names no component has, and how many incidents are open
//! elsewhere on the page.

use super::{PageComponent, ParsedFeedContents, ParsedIncident, ParsedPageContents};
use crate::wire::{ExternalStatusPageComponentStatus, ExternalStatusPageMonitorResponse};
use ou_config::js;
use serde_json::Value;
use std::collections::BTreeSet;

/// The most names a monitor keeps, and the longest of them.
const MAX_NAMES: usize = 500;
const MAX_NAME_LENGTH: usize = 255;
/// The most stars one of them has. What follows the last is left out: that star stands for it.
const MAX_STARS: usize = 16;
/// How much of a name or a title is read to compare it.
const MAX_COMPARED_LENGTH: usize = 1000;
/// The most components and incidents that are read from a page.
pub(super) const MAX_COMPONENTS: usize = 5000;
const MAX_INCIDENTS: usize = 1000;
/// The most incidents a check names, and the longest of their names. The maintenance that a
/// component is in is named by as many titles.
pub(super) const MAX_REPORTED_INCIDENTS: usize = 20;
pub(super) const MAX_REPORTED_INCIDENT_LENGTH: usize = 200;

/// What a monitor watches of a status page: by default all of it.
#[derive(Debug, Clone, Default)]
pub struct PageScope {
    /// The components whose group's name contains this.
    group: Option<String>,
    /// The components of these names, a `*` in a name standing for any text.
    names: Vec<String>,
}

impl PageScope {
    pub(super) fn new(group: Option<&str>, names: &[String]) -> Self {
        let group = js::trim(group.unwrap_or_default());
        Self {
            group: (!group.is_empty()).then(|| group.to_string()),
            names: kept_names(names),
        }
    }

    /// What a monitor's step says it watches. A monitor saved before it could watch several
    /// components has one filter, which watches every component whose name contains it.
    pub(crate) fn of_step(step: &Value) -> Self {
        let text = |field: &str| step.get(field).and_then(Value::as_str).map(js::trim);
        let names: Vec<String> = match step.get("componentNames").and_then(Value::as_array) {
            Some(names) => names
                .iter()
                .filter_map(|name| name.as_str().map(ToString::to_string))
                .collect(),
            None => text("componentName")
                .map(|name| format!("*{name}*"))
                .into_iter()
                .collect(),
        };
        Self::new(text("componentGroupName"), &names)
    }

    fn is_whole_page(&self) -> bool {
        self.group.is_none() && self.names.is_empty()
    }

    /// The names as a report shows them.
    pub(super) fn chosen_names(&self) -> Option<Vec<String>> {
        (!self.names.is_empty()).then(|| self.names.clone())
    }

    /// The one name that templates show and that a server of an older version reads: of a single
    /// chosen name, the longest text between its stars. Several names have none.
    fn single_name(&self) -> Option<String> {
        let [name] = self.names.as_slice() else {
            return None;
        };
        let texts = name.split('*').map(js::trim);
        texts
            .rev()
            .max_by_key(|text| text.len())
            .map(ToString::to_string)
    }

    /// The answer of a check that has read nothing from the page yet.
    pub(super) fn answer(
        &self,
        overall_status: &str,
        response_time_in_ms: f64,
    ) -> ExternalStatusPageMonitorResponse {
        ExternalStatusPageMonitorResponse {
            is_online: true,
            overall_status: overall_status.to_string(),
            component_statuses: Vec::new(),
            active_incident_count: 0,
            response_time_in_ms,
            failure_cause: String::new(),
            provider: None,
            component_group_name: self.group.clone(),
            component_name: self.single_name(),
            component_names: self.chosen_names(),
            unmatched_component_names: None,
            incidents_outside_scope_count: None,
            active_incident_names: None,
            raw_body: None,
            is_timeout: Some(false),
            probe_attempts: None,
            total_attempts: None,
        }
    }

    /// The answer of a check of a page that has components (`ExternalStatusPageScope.apply`).
    ///
    /// The whole page has the status the page gives itself. A part of it is as its worst
    /// component is, and an incident counts when it affects a component of that part.
    pub(super) fn answer_of_page(
        &self,
        page: ParsedPageContents,
        response_time_in_ms: f64,
    ) -> ExternalStatusPageMonitorResponse {
        let ParsedPageContents {
            provider,
            overall_status,
            mut components,
            active_incidents: mut incidents,
        } = page;
        components.truncate(MAX_COMPONENTS);
        incidents.truncate(MAX_INCIDENTS);
        let page_has_keys = components.iter().any(|component| component.key.is_some());
        let open_incidents = incidents.len();

        let group = self.group.as_deref().map(comparable);
        let is_in_group = |component: &PageComponent| {
            group.as_deref().is_none_or(|group| {
                let name = component.group_name.as_deref().map(comparable);
                name.is_some_and(|name| name.contains(group))
            })
        };
        // Every chosen name, and whether a component of the group has it.
        let mut chosen: Vec<(String, bool)> = self
            .names
            .iter()
            .map(|name| (comparable(name), false))
            .collect();
        components.retain(|component| {
            if !is_in_group(component) {
                return false;
            }
            let name = comparable(&component.name);
            let mut is_watched = chosen.is_empty();
            for (pattern, is_on_page) in &mut chosen {
                if wildcard_matches(pattern, &name) {
                    *is_on_page = true;
                    is_watched = true;
                }
            }
            is_watched
        });
        let unmatched: Vec<String> = self
            .names
            .iter()
            .zip(&chosen)
            .filter(|(_, (_, is_on_page))| !is_on_page)
            .map(|(name, _)| name.clone())
            .collect();

        if !self.is_whole_page() {
            keep_incidents_of(&components, page_has_keys, &mut incidents);
        }
        let overall_status = overall_status
            .filter(|_| self.is_whole_page())
            .unwrap_or_else(|| status_of(&components, !incidents.is_empty()));

        ExternalStatusPageMonitorResponse {
            provider: Some(provider.as_str().to_string()),
            active_incident_count: incidents.len(),
            active_incident_names: reported_names(incidents.iter().map(|i| i.name.as_str())),
            incidents_outside_scope_count: (!self.is_whole_page())
                .then(|| open_incidents - incidents.len()),
            unmatched_component_names: (!unmatched.is_empty()).then_some(unmatched),
            component_statuses: components
                .into_iter()
                .map(|component| ExternalStatusPageComponentStatus {
                    name: component.name,
                    status: component.status,
                    description: component.description,
                    group_name: component.group_name,
                })
                .collect(),
            ..self.answer(&overall_status, response_time_in_ms)
        }
    }

    /// The answer of a check of a feed: each recent item in scope is an incident. A feed has
    /// titles but no components and no groups, so a chosen name is looked for in the titles.
    pub(super) fn answer_of_feed(
        &self,
        feed: ParsedFeedContents,
        response_time_in_ms: f64,
    ) -> ExternalStatusPageMonitorResponse {
        let recent_items = feed.recent_items.len();
        let patterns: Vec<String> = self
            .names
            .iter()
            .map(|name| format!("*{}*", comparable(name)))
            .collect();
        let incidents: Vec<ExternalStatusPageComponentStatus> = feed
            .recent_items
            .into_iter()
            .filter(|item| {
                let title = comparable(&item.title);
                patterns.is_empty() || patterns.iter().any(|name| wildcard_matches(name, &title))
            })
            .map(|item| ExternalStatusPageComponentStatus {
                name: item.title,
                status: "incident".to_string(),
                description: item.description,
                group_name: None,
            })
            .collect();
        let overall_status = if incidents.is_empty() {
            "operational"
        } else {
            "degraded_performance"
        };

        ExternalStatusPageMonitorResponse {
            provider: Some(feed.provider.as_str().to_string()),
            active_incident_count: incidents.len(),
            active_incident_names: reported_names(incidents.iter().map(|i| i.name.as_str())),
            incidents_outside_scope_count: (!self.names.is_empty())
                .then(|| recent_items - incidents.len()),
            component_statuses: incidents,
            ..self.answer(overall_status, response_time_in_ms)
        }
    }
}

/// The names a monitor keeps of what was chosen or typed: each once and none too long. Stars
/// beside each other are one, which stands for as much. A name of stars alone is left out: it
/// stands for the whole page, as no name at all does.
fn kept_names(names: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    names
        .iter()
        .map(|name| {
            let mut name: Vec<char> = js::trim(name).chars().collect();
            name.dedup_by(|next, kept| *next == '*' && *kept == '*');
            let name: String = name.into_iter().collect();
            let name: String = name.split_inclusive('*').take(MAX_STARS).collect();
            js::trim(js::utf16_prefix(&name, MAX_NAME_LENGTH)).to_string()
        })
        .filter(|name| {
            let name = comparable(name);
            name.chars().any(|ch| ch != '*') && seen.insert(name)
        })
        .take(MAX_NAMES)
        .collect()
}

/// A name as names are compared: in lower case, each run of white space as one space.
fn comparable(name: &str) -> String {
    js::utf16_prefix(name, MAX_COMPARED_LENGTH)
        .split(js::is_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether `pattern`, each `*` in it standing for any text, is the whole of `text`. Taking each
/// piece between two stars where it is first found is never wrong.
fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut left) = text.strip_prefix(start) else {
        return false;
    };
    for piece in middle.split('*') {
        let Some((_, after)) = left.split_once(piece) else {
            return false;
        };
        left = after;
    }
    left.ends_with(end)
}

/// Keeps the incidents that affect one of `components`: by the page's ids when both have them,
/// which tells two components of one name apart, and by name otherwise. An incident that names
/// no component is not known to affect them.
fn keep_incidents_of(
    components: &[PageComponent],
    page_has_keys: bool,
    incidents: &mut Vec<ParsedIncident>,
) {
    let keys: BTreeSet<&str> = components.iter().filter_map(|c| c.key.as_deref()).collect();
    let names: BTreeSet<String> = components.iter().map(|c| comparable(&c.name)).collect();
    incidents.retain(|incident| {
        if page_has_keys && !incident.affected_component_keys.is_empty() {
            let mut affected = incident.affected_component_keys.iter();
            affected.any(|key| keys.contains(key.as_str()))
        } else {
            let mut affected = incident.affected_component_names.iter();
            affected.any(|name| names.contains(&comparable(name)))
        }
    });
}

/// How bad a component's status is. A word that says neither well nor maintenance nor an outage
/// is read as degraded: it is not operational.
fn severity(status: &str) -> u8 {
    match status {
        "operational" => 0,
        "under_maintenance" | "maintenance" => 1,
        "partial_outage" => 3,
        "major_outage" | "full_outage" | "critical" => 4,
        _ => 2,
    }
}

/// How `components` are together (`deriveOverallStatus`): as the worst of them is, and degraded
/// while an incident on them is open although all say they are well. A component nothing checks
/// decides nothing; when nothing checks any of them, nobody knows.
fn status_of(components: &[PageComponent], has_open_incident: bool) -> String {
    let mut worst = "operational";
    for component in components.iter().filter(|c| c.is_monitored) {
        if severity(&component.status) > severity(worst) {
            worst = &component.status;
        }
    }
    let is_unknown = !components.is_empty() && components.iter().all(|c| !c.is_monitored);
    match severity(worst) {
        0 if has_open_incident => "degraded_performance",
        0 if is_unknown => "unknown",
        _ => worst,
    }
    .to_string()
}

/// The names of incidents for the texts of the criteria: of the first few, each cut short.
fn reported_names<'a>(names: impl Iterator<Item = &'a str>) -> Option<Vec<String>> {
    let names: Vec<String> = names
        .take(MAX_REPORTED_INCIDENTS)
        .map(js::trim)
        .filter(|name| !name.is_empty())
        .map(|name| cut_short(name, MAX_REPORTED_INCIDENT_LENGTH))
        .collect();
    (!names.is_empty()).then_some(names)
}

/// What a page says once and a check reports of each of many components: the name of their
/// group, or the maintenance they are in. No more of it is reported than is compared.
pub(super) fn said_of_many(text: &str) -> String {
    cut_short(text, MAX_COMPARED_LENGTH)
}

/// The first `most` characters of `text`.
fn cut_short(text: &str, most: usize) -> String {
    if js::utf16_len(text) > most {
        format!("{}…", js::utf16_prefix(text, most - 1))
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests;
