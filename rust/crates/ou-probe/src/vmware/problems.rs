//! What vCenter itself reports as wrong on its ESXi hosts, virtual machines, clusters and
//! datastores: the alarms triggered on them and their configuration issues (#21623).
//!
//! The Read-Only role is enough. The alarms of everything in a datacenter are one property of the
//! datacenter, what they are called is one more call, and only the objects vCenter marks red or
//! yellow are asked for configuration issues: a vCenter with thousands of machines answers a few
//! calls more, not thousands.

use crate::vmware::inventory::{push_warning, VMwareDatacenter, COLLECTION_PAGE_SIZE};
use crate::vmware::soap::{read_moref, MoRef, VSphereObject, VSphereSoapClient};
use crate::vmware::xml::XmlElement;
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, HashMap};

/// The most characters of a problem's name that are kept: a configuration issue's name is a
/// sentence of vCenter's.
pub const MAX_PROBLEM_NAME_CHARS: usize = 500;

/// The configuration issues that are a warning of themselves, whatever else is wrong with the
/// host: SSH or the ESXi Shell is switched on.
const WARNING_ISSUE_EVENTS: [&str; 2] = ["RemoteTSMEnabledEvent", "LocalTSMEnabledEvent"];

/// What kind of problem it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VMwareProblemType {
    /// An alarm is triggered on the object.
    Alarm,
    /// vCenter found something wrong with how the object is set up.
    ConfigurationIssue,
}

impl VMwareProblemType {
    /// As the server and the pages know it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Alarm => "alarm",
            Self::ConfigurationIssue => "configuration-issue",
        }
    }
}

/// How bad vCenter says it is, the worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VMwareProblemSeverity {
    /// Red.
    Critical,
    /// Yellow.
    Warning,
}

impl VMwareProblemSeverity {
    /// Both, the worst first.
    pub const ALL: [Self; 2] = [Self::Critical, Self::Warning];

    /// The severity a `ManagedEntityStatus` stands for; none for green and gray.
    pub fn of_status(status: Option<&str>) -> Option<Self> {
        match status.map(str::trim) {
            Some("red") => Some(Self::Critical),
            Some("yellow") => Some(Self::Warning),
            _ => None,
        }
    }

    /// As the server and the pages know it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::Warning => "warning",
        }
    }

    /// As vCenter colours it.
    pub fn status(self) -> &'static str {
        match self {
            Self::Critical => "red",
            Self::Warning => "yellow",
        }
    }
}

/// One thing vCenter reports as wrong on an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VMwareProblem {
    pub problem_type: VMwareProblemType,
    pub severity: VMwareProblemSeverity,
    /// The alarm's name, or vCenter's words for the configuration issue.
    pub name: String,
    /// What vCenter calls an alarm it comes with, the same in every language and after somebody
    /// renamed it: `alarm.HostConnectionStateAlarm`.
    pub system_name: Option<String>,
    /// Since when it is so.
    pub started_at: Option<DateTime<Utc>>,
    /// Whether somebody acknowledged the alarm in vCenter.
    pub is_acknowledged: bool,
}

/// The problems of a datacenter's objects, by the object's reference.
pub type VMwareProblems = BTreeMap<String, Vec<VMwareProblem>>;

/// What the alarms met in a collection are called, by the alarm's reference: datacenters share
/// them, and each is asked for once.
#[derive(Debug, Default)]
pub(crate) struct AlarmNames(HashMap<String, AlarmName>);

#[derive(Debug, Clone)]
struct AlarmName {
    name: String,
    system_name: Option<String>,
}

/// Reads what vCenter reports as wrong in `dc` into its `problems`. What cannot be read is a
/// warning, never a failed collection: `problems` stays empty when the alarms could not be read,
/// so that nobody takes it for "nothing is wrong".
pub(crate) async fn collect_problems(
    client: &mut VSphereSoapClient,
    dc: &mut VMwareDatacenter,
    names: &mut AlarmNames,
    warnings: &mut Vec<String>,
) {
    let mut problems = match read_triggered_alarms(client, dc, names, warnings).await {
        Ok(problems) => problems,
        Err(reason) => {
            push_warning(
                warnings,
                format!(
                    "The alarms triggered in datacenter {} could not be read, so which hosts, virtual machines, clusters and datastores they are on is left out: {reason}",
                    dc.name
                ),
            );
            return;
        }
    };
    if let Err(reason) = read_configuration_issues(client, dc, &mut problems).await {
        push_warning(
            warnings,
            format!(
                "The configuration issues in datacenter {} could not be read, so they are left out: {reason}",
                dc.name
            ),
        );
    }
    dc.problems = Some(problems);
}

/// The red and yellow alarms triggered on the datacenter's objects, with their names.
async fn read_triggered_alarms(
    client: &mut VSphereSoapClient,
    dc: &VMwareDatacenter,
    names: &mut AlarmNames,
    warnings: &mut Vec<String>,
) -> Result<VMwareProblems, String> {
    const PATH: &str = "triggeredAlarmState";
    // A datacenter's alarms are those of everything in it: one property tells them all.
    let datacenter = client
        .retrieve_object(&dc.mo_ref, "Datacenter", &[PATH])
        .await
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "vCenter did not answer with the datacenter.".to_string())?;
    if let Some(fault) = datacenter.missing.get(PATH) {
        return Err(fault.clone());
    }
    let states: Vec<TriggeredAlarm> = datacenter
        .properties
        .get(PATH)
        .map(|states| {
            states
                .children
                .iter()
                .filter_map(TriggeredAlarm::read)
                .filter(|state| is_part_of(dc, &state.entity.value))
                .collect()
        })
        .unwrap_or_default();

    names.learn(client, &states, warnings).await;

    let mut problems = VMwareProblems::new();
    for state in states {
        let known = names.0.get(&state.alarm.value);
        add_problem(
            &mut problems,
            &state.entity.value,
            VMwareProblem {
                problem_type: VMwareProblemType::Alarm,
                severity: state.severity,
                name: known.map_or(state.alarm.value, |known| known.name.clone()),
                system_name: known.and_then(|known| known.system_name.clone()),
                started_at: state.started_at,
                is_acknowledged: state.is_acknowledged,
            },
        );
    }
    Ok(problems)
}

/// One `AlarmState` that is red or yellow.
struct TriggeredAlarm {
    entity: MoRef,
    alarm: MoRef,
    severity: VMwareProblemSeverity,
    started_at: Option<DateTime<Utc>>,
    is_acknowledged: bool,
}

impl TriggeredAlarm {
    fn read(state: &XmlElement) -> Option<Self> {
        let is = |name: &str| state.child_text(name).map(str::trim) == Some("true");
        if is("disabled") {
            return None;
        }
        Some(Self {
            entity: read_moref(state.child("entity"))?,
            alarm: read_moref(state.child("alarm"))?,
            severity: VMwareProblemSeverity::of_status(state.child_text("overallStatus"))?,
            started_at: read_time(state.child_text("time")),
            is_acknowledged: is("acknowledged"),
        })
    }
}

impl AlarmNames {
    /// Asks for the names of the alarms in `states` it does not know yet, all in one call.
    async fn learn(
        &mut self,
        client: &mut VSphereSoapClient,
        states: &[TriggeredAlarm],
        warnings: &mut Vec<String>,
    ) {
        let mut unknown: Vec<MoRef> = Vec::new();
        for state in states {
            if !self.0.contains_key(&state.alarm.value) && !unknown.contains(&state.alarm) {
                unknown.push(state.alarm.clone());
            }
        }
        let mut are_all_named = true;
        for chunk in unknown.chunks(COLLECTION_PAGE_SIZE) {
            match client
                .retrieve_objects(chunk, "Alarm", &["info.name", "info.systemName"])
                .await
            {
                Ok(alarms) => {
                    for alarm in &alarms {
                        if let Some(name) = read_text(alarm, "info.name") {
                            let system_name = read_text(alarm, "info.systemName");
                            let alarm = alarm.mo_ref.value.clone();
                            self.0.insert(alarm, AlarmName { name, system_name });
                        }
                    }
                    are_all_named &= chunk.iter().all(|alarm| self.0.contains_key(&alarm.value));
                }
                Err(err) => push_warning(
                    warnings,
                    format!(
                        "The names of the triggered alarms could not be read, so OneUptime shows their IDs: {err}"
                    ),
                ),
            }
        }
        if !are_all_named {
            push_warning(
                warnings,
                "The names of some triggered alarms could not be read, so OneUptime shows their IDs. Give the vCenter account the Read-Only role on the top-level vCenter Server object, with Propagate to children."
                    .to_string(),
            );
        }
        // An alarm without a name goes by its ID, which is still something to look for.
        for alarm in unknown {
            self.0
                .entry(alarm.value.clone())
                .or_insert_with(|| AlarmName {
                    name: alarm.value,
                    system_name: None,
                });
        }
    }
}

/// Adds the configuration issues of the objects vCenter marks red or yellow.
async fn read_configuration_issues(
    client: &mut VSphereSoapClient,
    dc: &VMwareDatacenter,
    problems: &mut VMwareProblems,
) -> Result<(), String> {
    for chunk in marked_objects(dc).chunks(COLLECTION_PAGE_SIZE) {
        let objects = client
            .retrieve_objects(chunk, "ManagedEntity", &["configStatus", "configIssue"])
            .await
            .map_err(|err| err.to_string())?;
        for object in &objects {
            for issue in configuration_issues_of(object) {
                add_problem(problems, &object.mo_ref.value, issue);
            }
        }
    }
    Ok(())
}

/// The configuration issues of one object. vCenter says how bad they are together, not each: the
/// ones that are a warning of themselves stay one beside a worse one.
fn configuration_issues_of(object: &VSphereObject) -> Vec<VMwareProblem> {
    let status = object
        .properties
        .get("configStatus")
        .map(|status| status.text.as_str());
    let (Some(worst), Some(issues)) = (
        VMwareProblemSeverity::of_status(status),
        object.properties.get("configIssue"),
    ) else {
        return Vec::new();
    };
    let is_only_a_warning = |issue: &XmlElement| {
        issue
            .xsi_type()
            .is_some_and(|event| WARNING_ISSUE_EVENTS.contains(&event))
            || issue.child_text("severity").map(str::trim) == Some("warning")
    };
    let has_a_worse_one = issues
        .children
        .iter()
        .any(|issue| !is_only_a_warning(issue));
    issues
        .children
        .iter()
        .filter_map(|issue| {
            let name = ["fullFormattedMessage", "message", "eventTypeId"]
                .into_iter()
                .find_map(|part| to_name(issue.child_text(part)))
                .or_else(|| to_name(issue.xsi_type()))?;
            Some(VMwareProblem {
                problem_type: VMwareProblemType::ConfigurationIssue,
                severity: if has_a_worse_one && is_only_a_warning(issue) {
                    VMwareProblemSeverity::Warning
                } else {
                    worst
                },
                name,
                system_name: None,
                started_at: read_time(issue.child_text("createdTime")),
                is_acknowledged: false,
            })
        })
        .collect()
}

/// The hosts, machines, clusters and datastores vCenter marks red or yellow.
fn marked_objects(dc: &VMwareDatacenter) -> Vec<MoRef> {
    let hosts = dc
        .hosts
        .values()
        .map(|host| (&host.mo_ref, &host.overall_status));
    let machines = dc
        .vms
        .values()
        .filter(|vm| !vm.is_template)
        .map(|vm| (&vm.mo_ref, &vm.overall_status));
    let clusters = dc
        .computes
        .values()
        .filter(|compute| compute.is_cluster)
        .map(|compute| (&compute.mo_ref, &compute.overall_status));
    let datastores = dc
        .datastores
        .iter()
        .map(|datastore| (&datastore.mo_ref, &datastore.overall_status));
    hosts
        .chain(machines)
        .chain(clusters)
        .chain(datastores)
        .filter(|(_, status)| VMwareProblemSeverity::of_status(status.as_deref()).is_some())
        .map(|(mo_ref, _)| mo_ref.clone())
        .collect()
}

/// Whether the reference is a part of the datacenter that has a page of its own: an alarm of a
/// folder, a distributed switch or the datacenter itself is on none.
fn is_part_of(dc: &VMwareDatacenter, reference: &str) -> bool {
    dc.hosts.contains_key(reference)
        || dc.vms.get(reference).is_some_and(|vm| !vm.is_template)
        || dc
            .computes
            .get(reference)
            .is_some_and(|compute| compute.is_cluster)
        || dc
            .datastores
            .iter()
            .any(|datastore| datastore.mo_ref.value == reference)
}

/// Adds a problem to its object's; one that is there already is not told twice.
fn add_problem(problems: &mut VMwareProblems, reference: &str, problem: VMwareProblem) {
    let own = problems.entry(reference.to_string()).or_default();
    match own
        .iter_mut()
        .find(|known| known.problem_type == problem.problem_type && known.name == problem.name)
    {
        Some(known) => {
            known.severity = known.severity.min(problem.severity);
            known.started_at = match (known.started_at, problem.started_at) {
                (Some(known), Some(other)) => Some(known.min(other)),
                (known, other) => known.or(other),
            };
            known.is_acknowledged &= problem.is_acknowledged;
        }
        None => own.push(problem),
    }
}

fn read_time(text: Option<&str>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text?.trim())
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

fn read_text(object: &VSphereObject, path: &str) -> Option<String> {
    to_name(object.properties.get(path).map(|value| value.text.as_str()))
}

/// The text as a name: on one line, without a sentence's full stop, no longer than is kept.
fn to_name(text: Option<&str>) -> Option<String> {
    let line = text?.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = line
        .strip_suffix('.')
        .unwrap_or(&line)
        .chars()
        .take(MAX_PROBLEM_NAME_CHARS)
        .collect();
    (!name.is_empty()).then_some(name)
}
