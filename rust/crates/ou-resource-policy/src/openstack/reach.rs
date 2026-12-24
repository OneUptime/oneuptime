//! What a change to an OpenStack cloud touches, as its AI agent read it (Node's
//! `OpenStackChangeReach.ts`): how many instances of how many projects, which, and what state
//! their host is in. `openstack dry-run <change>` prints it, the agent prints it again with the
//! answer to a change it makes, and OneUptime keeps it on the plan's step for the person who
//! approves the change. It is never what a language model wrote.
//!
//! It travels as lines of a command's output, each saying one thing, with the words anyone can
//! write (an instance's name, a host's disabled reason) last on their line: the output is
//! redacted twice on the way, and a mask that swallows the tail of a line then costs a name.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How every line of a reach starts.
pub const OPENSTACK_REACH_LINE_PREFIX: &str = "oneuptime-openstack-reach ";
/// The most instances a reach lists: an evacuation names at most 50.
pub const OPENSTACK_REACH_MAX_LISTED_INSTANCES: usize = 60;
/// The most projects a reach lists.
pub const OPENSTACK_REACH_MAX_LISTED_PROJECTS: usize = 50;
const MAX_LISTED_LEFT_BEHIND: usize = 20;
const MAX_HOSTS: usize = 20;
const MAX_PROBLEMS: usize = 10;

/// The longest word from outside OneUptime a reach keeps.
const MAX_NAME_LENGTH: usize = 80;
const MAX_ID_LENGTH: usize = 64;
const MAX_STATUS_LENGTH: usize = 32;
const MAX_HOST_LENGTH: usize = 255;
const MAX_TEXT_LENGTH: usize = 500;

/// An instance a change touches.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenStackReachInstance {
    pub id: String,
    pub name: Option<String>,
    pub project_id: Option<String>,
    /// Keystone's name for the project, when the agent could read it.
    pub project_name: Option<String>,
    pub host: Option<String>,
    pub status: Option<String>,
}

/// A project whose instances a change touches.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenStackReachProject {
    pub id: String,
    pub name: Option<String>,
    pub instance_count: usize,
}

/// A host a change is about, or its instances are on.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenStackReachHost {
    pub name: String,
    /// nova-compute's state, up or down, when the agent could read it.
    pub state: Option<String>,
    /// enabled or disabled.
    pub status: Option<String>,
    pub forced_down: Option<bool>,
    pub disabled_reason: Option<String>,
}

/// The network agent a change is about, as the agent read it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct OpenStackReachAgent {
    pub id: String,
    pub binary: Option<String>,
    pub host: Option<String>,
}

/// What the instances of a reach are to the change.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum OpenStackReachKind {
    /// It changes them.
    Changes,
    /// It changes something on their host, and leaves them where they are.
    OnHost,
}

impl OpenStackReachKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Changes => "changes",
            Self::OnHost => "on-host",
        }
    }
}

/// What a change touches.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OpenStackChangeReach {
    /// The change's route: "server evacuate".
    pub route: String,
    pub kind: OpenStackReachKind,
    /// The real numbers, which the lists can be shorter than.
    #[serde(default)]
    pub instance_count: usize,
    #[serde(default)]
    pub project_count: usize,
    #[serde(default)]
    pub instances: Vec<OpenStackReachInstance>,
    #[serde(default)]
    pub projects: Vec<OpenStackReachProject>,
    #[serde(default)]
    pub hosts: Vec<OpenStackReachHost>,
    /// The network agent it changes, when that is what it changes.
    #[serde(default)]
    pub agent: Option<OpenStackReachAgent>,
    /// What the host of an evacuation still holds that it does not name.
    #[serde(default)]
    pub left_behind_count: usize,
    #[serde(default)]
    pub left_behind: Vec<OpenStackReachInstance>,
    /// False when a read failed or stopped at its limit: the numbers are "at least".
    #[serde(default)]
    pub is_complete: bool,
    /// What the agent could not read, in its own words.
    #[serde(default)]
    pub problems: Vec<String>,
    /// Why the agent would refuse the change if it ran it now.
    #[serde(default)]
    pub would_be_refused: Option<String>,
}

impl OpenStackChangeReach {
    /// The reach kept on a stored plan, or none when it says no route or no kind
    /// (`parseStoredOpenStackChangeReach`). A person reads it: what runs is decided again by the
    /// agent when it runs.
    pub fn parse_stored(value: &Value) -> Option<Self> {
        let reach: Self = serde_json::from_value(value.clone()).ok()?;
        (!reach.route.trim().is_empty()).then_some(reach)
    }
}

/// `value` on one line, so that nothing in it can start another, at most `length` characters
/// of it: none when nothing is left.
fn cut(value: Option<&str>, length: usize) -> Option<String> {
    let flat: String = value?
        .chars()
        .take(length)
        .map(|c| if c.is_ascii_control() { ' ' } else { c })
        .collect();
    let trimmed = flat.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn as_word(value: Option<&str>, length: usize) -> Option<String> {
    cut(value, length).filter(|text| !text.contains(' '))
}

fn or_dash(value: Option<String>) -> String {
    value.unwrap_or_else(|| "-".to_string())
}

fn from_dash(value: &str) -> Option<String> {
    (!matches!(value, "" | "-")).then(|| value.to_string())
}

fn instance_fields(instance: &OpenStackReachInstance) -> String {
    [
        instance.id.clone(),
        or_dash(as_word(instance.project_id.as_deref(), MAX_ID_LENGTH)),
        or_dash(as_word(instance.host.as_deref(), MAX_HOST_LENGTH)),
        or_dash(as_word(instance.status.as_deref(), MAX_STATUS_LENGTH)),
        or_dash(cut(instance.project_name.as_deref(), MAX_NAME_LENGTH)).replace(' ', "\u{00A0}"),
        // Anyone's words, last on the line.
        or_dash(cut(instance.name.as_deref(), MAX_NAME_LENGTH)),
    ]
    .join(" ")
}

fn read_instance_fields(fields: &str) -> Option<OpenStackReachInstance> {
    let mut words = fields.splitn(6, ' ');
    let id = as_word(words.next(), MAX_ID_LENGTH)?;
    let project_id = from_dash(words.next()?);
    let host = from_dash(words.next()?);
    let status = from_dash(words.next()?);
    let project_name = from_dash(words.next()?).map(|name| name.replace('\u{00A0}', " "));
    let name = from_dash(words.next()?);
    Some(OpenStackReachInstance {
        id,
        name,
        project_id,
        project_name,
        host,
        status,
    })
}

/// What was read about a change, for [`build_openstack_change_reach`].
#[derive(Debug, Clone)]
pub struct OpenStackChangeReachInput<'a> {
    pub route: &'a str,
    pub kind: OpenStackReachKind,
    pub instances: &'a [OpenStackReachInstance],
    pub project_names: &'a HashMap<String, String>,
    pub hosts: &'a [OpenStackReachHost],
    pub agent: Option<OpenStackReachAgent>,
    pub left_behind: &'a [OpenStackReachInstance],
    pub is_complete: bool,
    pub problems: &'a [String],
    pub would_be_refused: Option<String>,
}

/// What an instance's and a project's numbers come to, from what was read: the projects by
/// their ids, most instances first, named where a name was read (`buildOpenStackChangeReach`).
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
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for project in instances.iter().filter_map(|i| i.project_id.as_deref()) {
        *counts.entry(project).or_insert(0) += 1;
    }
    let mut projects: Vec<OpenStackReachProject> = counts
        .into_iter()
        .map(|(id, instance_count)| OpenStackReachProject {
            id: id.to_string(),
            name: project_names.get(id).cloned(),
            instance_count,
        })
        .collect();
    projects.sort_by(|a, b| {
        b.instance_count
            .cmp(&a.instance_count)
            .then_with(|| a.id.cmp(&b.id))
    });
    let named = |instance: &OpenStackReachInstance| {
        let name = instance
            .project_id
            .as_ref()
            .and_then(|id| project_names.get(id));
        OpenStackReachInstance {
            project_name: name.or(instance.project_name.as_ref()).cloned(),
            ..instance.clone()
        }
    };
    let first = |instances: &[OpenStackReachInstance], most: usize| {
        instances.iter().take(most).map(named).collect()
    };
    let project_count = projects.len();
    projects.truncate(OPENSTACK_REACH_MAX_LISTED_PROJECTS);
    OpenStackChangeReach {
        route: route.to_string(),
        kind,
        instance_count: instances.len(),
        project_count,
        instances: first(instances, OPENSTACK_REACH_MAX_LISTED_INSTANCES),
        projects,
        hosts: hosts.iter().take(MAX_HOSTS).cloned().collect(),
        agent,
        left_behind_count: left_behind.len(),
        left_behind: first(left_behind, MAX_LISTED_LEFT_BEHIND),
        is_complete,
        problems: problems.iter().take(MAX_PROBLEMS).cloned().collect(),
        would_be_refused,
    }
}

/// A reach as the lines a command prints (`renderOpenStackChangeReach`).
pub fn render_openstack_change_reach(reach: &OpenStackChangeReach) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut push = |text: String| lines.push(format!("{OPENSTACK_REACH_LINE_PREFIX}{text}"));

    push(format!("route {}", reach.route));
    push(format!("kind {}", reach.kind.as_str()));
    push(format!(
        "complete {}",
        if reach.is_complete { "yes" } else { "no" }
    ));
    push(format!("instances {}", reach.instance_count));
    push(format!("projects {}", reach.project_count));
    push(format!("left-behind {}", reach.left_behind_count));
    for instance in &reach.instances {
        push(format!("instance {}", instance_fields(instance)));
    }
    for instance in &reach.left_behind {
        push(format!(
            "left-behind-instance {}",
            instance_fields(instance)
        ));
    }
    for project in &reach.projects {
        push(format!(
            "project {} {} {}",
            project.id,
            project.instance_count,
            or_dash(cut(project.name.as_deref(), MAX_NAME_LENGTH))
        ));
    }
    for host in &reach.hosts {
        push(format!(
            "host {} {} {} {} {}",
            host.name,
            or_dash(as_word(host.state.as_deref(), MAX_STATUS_LENGTH)),
            or_dash(as_word(host.status.as_deref(), MAX_STATUS_LENGTH)),
            host.forced_down
                .map_or("-", |down| if down { "yes" } else { "no" }),
            or_dash(cut(host.disabled_reason.as_deref(), MAX_NAME_LENGTH)),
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
            or_dash(cut(Some(problem), MAX_TEXT_LENGTH))
        ));
    }
    if let Some(refused) = &reach.would_be_refused {
        push(format!(
            "refused {}",
            or_dash(cut(Some(refused), MAX_TEXT_LENGTH))
        ));
    }
    lines.join("\n")
}

/// Adds `entry` where it was read and `list` has room for it.
fn keep<T>(list: &mut Vec<T>, most: usize, entry: Option<T>) {
    if let Some(entry) = entry.filter(|_| list.len() < most) {
        list.push(entry);
    }
}

/// A reach from a command's output, or none when the output holds none
/// (`readOpenStackChangeReach`): it must at least say its route and its kind, so a line that
/// lost its tail to a mask costs a name and never invents a change.
pub fn read_openstack_change_reach(output: &str) -> Option<OpenStackChangeReach> {
    let mut route: Option<String> = None;
    let mut kind: Option<OpenStackReachKind> = None;
    let mut reach = OpenStackChangeReach {
        route: String::new(),
        kind: OpenStackReachKind::Changes,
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
    for line in output.lines() {
        let Some((key, rest)) = line
            .strip_prefix(OPENSTACK_REACH_LINE_PREFIX)
            .and_then(|body| body.split_once(' '))
        else {
            continue;
        };
        let count = || rest.parse().unwrap_or(0);
        match key {
            "route" => route = cut(Some(rest), MAX_NAME_LENGTH),
            "kind" => {
                kind = [OpenStackReachKind::Changes, OpenStackReachKind::OnHost]
                    .into_iter()
                    .find(|kind| kind.as_str() == rest);
            }
            "complete" => reach.is_complete = rest == "yes",
            "instances" => reach.instance_count = count(),
            "projects" => reach.project_count = count(),
            "left-behind" => reach.left_behind_count = count(),
            "instance" => keep(
                &mut reach.instances,
                OPENSTACK_REACH_MAX_LISTED_INSTANCES,
                read_instance_fields(rest),
            ),
            "left-behind-instance" => keep(
                &mut reach.left_behind,
                MAX_LISTED_LEFT_BEHIND,
                read_instance_fields(rest),
            ),
            "project" => keep(
                &mut reach.projects,
                OPENSTACK_REACH_MAX_LISTED_PROJECTS,
                read_project_fields(rest),
            ),
            "host" => keep(&mut reach.hosts, MAX_HOSTS, read_host_fields(rest)),
            "agent" => reach.agent = read_agent_fields(rest).or(reach.agent),
            "problem" => keep(
                &mut reach.problems,
                MAX_PROBLEMS,
                cut(Some(rest), MAX_TEXT_LENGTH),
            ),
            "refused" => reach.would_be_refused = cut(Some(rest), MAX_TEXT_LENGTH),
            _ => {}
        }
    }
    Some(OpenStackChangeReach {
        route: route?,
        kind: kind?,
        ..reach
    })
}

fn read_project_fields(fields: &str) -> Option<OpenStackReachProject> {
    let mut words = fields.splitn(3, ' ');
    let id = as_word(words.next(), MAX_ID_LENGTH)?;
    let instance_count = words.next()?.parse().unwrap_or(0);
    let name = from_dash(words.next()?);
    Some(OpenStackReachProject {
        id,
        name,
        instance_count,
    })
}

fn read_host_fields(fields: &str) -> Option<OpenStackReachHost> {
    let mut words = fields.splitn(5, ' ');
    let name = as_word(words.next(), MAX_HOST_LENGTH)?;
    let state = from_dash(words.next()?);
    let status = from_dash(words.next()?);
    let forced_down = match words.next()? {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    };
    let disabled_reason = from_dash(words.next()?);
    Some(OpenStackReachHost {
        name,
        state,
        status,
        forced_down,
        disabled_reason,
    })
}

fn read_agent_fields(fields: &str) -> Option<OpenStackReachAgent> {
    let mut words = fields.split(' ');
    let id = as_word(words.next(), MAX_ID_LENGTH)?;
    let host = from_dash(words.next()?);
    let binary = from_dash(words.next()?);
    Some(OpenStackReachAgent { id, binary, host })
}

/// The one sentence about how much a change touches, with "at least" where a read fell short:
/// what a command prints above its lines, and what a proposal says
/// (`describeOpenStackChangeReachCounts`).
pub fn describe_openstack_change_reach_counts(reach: &OpenStackChangeReach) -> String {
    let at_least = if reach.is_complete { "" } else { "at least " };
    let counted = |count: usize, one: &str, many: &str| {
        format!("{at_least}{count} {}", if count == 1 { one } else { many })
    };
    let counts = format!(
        "{} in {}",
        counted(reach.instance_count, "instance", "instances"),
        counted(reach.project_count, "project", "projects")
    );
    match reach.kind {
        OpenStackReachKind::Changes => format!("This changes {counts}."),
        OpenStackReachKind::OnHost => {
            format!("This changes no instance, and the host it is about holds {counts}.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PAYMENTS: &str = "9aee824cac87464292adffc328de1662";
    const RESEARCH: &str = "d63a8b7c2f0c4d1e8a6b4f3e2d1c0b9a";

    fn id(number: usize) -> String {
        format!("{number:08x}-ba74-40ba-a354-7ead413c5df6")
    }

    fn instance(number: usize, project: Option<&str>) -> OpenStackReachInstance {
        OpenStackReachInstance {
            id: id(number),
            name: Some(format!("web-{number}")),
            project_id: project.map(str::to_string),
            project_name: None,
            host: Some("compute-01".to_string()),
            status: Some("ACTIVE".to_string()),
        }
    }

    fn reach_of(instances: &[OpenStackReachInstance]) -> OpenStackChangeReach {
        build_openstack_change_reach(OpenStackChangeReachInput {
            route: "server evacuate",
            kind: OpenStackReachKind::Changes,
            instances,
            project_names: &HashMap::from([(PAYMENTS.to_string(), "ou payments".to_string())]),
            hosts: &[OpenStackReachHost {
                name: "compute-01".to_string(),
                state: Some("down".to_string()),
                status: Some("enabled".to_string()),
                forced_down: Some(false),
                disabled_reason: None,
            }],
            agent: None,
            left_behind: &[instance(9, Some(PAYMENTS))],
            is_complete: true,
            problems: &[],
            would_be_refused: None,
        })
    }

    fn evacuation() -> OpenStackChangeReach {
        reach_of(&[
            instance(0, Some(PAYMENTS)),
            instance(1, Some(PAYMENTS)),
            instance(2, Some(RESEARCH)),
        ])
    }

    #[test]
    fn the_fullest_project_comes_first_with_its_name() {
        let reach = evacuation();
        assert_eq!((reach.instance_count, reach.project_count), (3, 2));
        let projects: Vec<_> = reach
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.name.as_deref(), p.instance_count))
            .collect();
        assert_eq!(
            projects,
            [(PAYMENTS, Some("ou payments"), 2), (RESEARCH, None, 1)]
        );
        assert_eq!(
            reach.instances[0].project_name.as_deref(),
            Some("ou payments")
        );
        assert_eq!(reach.left_behind_count, 1);
        // One whose project could not be read is an instance all the same.
        let unread = reach_of(&[instance(0, None)]);
        assert_eq!((unread.instance_count, unread.project_count), (1, 0));
    }

    #[test]
    fn the_real_numbers_stand_where_a_list_is_cut() {
        let many = OPENSTACK_REACH_MAX_LISTED_INSTANCES + 10;
        let instances: Vec<_> = (0..many)
            .map(|number| instance(number, Some(&id(number).replace('-', ""))))
            .collect();
        let reach = reach_of(&instances);
        assert_eq!((reach.instance_count, reach.project_count), (many, many));
        assert_eq!(reach.instances.len(), OPENSTACK_REACH_MAX_LISTED_INSTANCES);
        assert_eq!(reach.projects.len(), OPENSTACK_REACH_MAX_LISTED_PROJECTS);
        let read = read_openstack_change_reach(&render_openstack_change_reach(&reach));
        assert_eq!(read, Some(reach));
    }

    #[test]
    fn one_sentence_says_how_much() {
        let says = |change: fn(&mut OpenStackChangeReach)| {
            let mut reach = evacuation();
            change(&mut reach);
            describe_openstack_change_reach_counts(&reach)
        };
        assert_eq!(says(|_| ()), "This changes 3 instances in 2 projects.");
        assert_eq!(
            says(|reach| (reach.instance_count, reach.project_count) = (1, 1)),
            "This changes 1 instance in 1 project."
        );
        assert_eq!(
            says(|reach| reach.is_complete = false),
            "This changes at least 3 instances in at least 2 projects."
        );
        assert_eq!(
            says(|reach| reach.kind = OpenStackReachKind::OnHost),
            "This changes no instance, and the host it is about holds 3 instances in 2 projects."
        );
    }

    #[test]
    fn what_is_printed_is_what_is_read() {
        let mut reach = evacuation();
        reach.instances[0].name = Some("web server (old) #1".to_string());
        reach.instances[1] = OpenStackReachInstance {
            id: id(1),
            ..OpenStackReachInstance::default()
        };
        reach.hosts[0].disabled_reason = Some("disk failing".to_string());
        reach.agent = Some(OpenStackReachAgent {
            id: id(7),
            binary: Some("neutron-l3-agent".to_string()),
            host: Some("network-01".to_string()),
        });
        reach.problems = vec!["Nova said no about one of them.".to_string()];
        reach.would_be_refused = Some("the agent is read-only".to_string());
        let output = format!(
            "[stdout]\nNothing was changed. {}\n{}\n[stderr]\nsomething else\n",
            describe_openstack_change_reach_counts(&reach),
            render_openstack_change_reach(&reach)
        );
        assert_eq!(read_openstack_change_reach(&output), Some(reach.clone()));
        // And what a plan keeps reads back as it was kept.
        assert_eq!(
            OpenStackChangeReach::parse_stored(&json!(reach)),
            Some(reach)
        );
    }

    #[test]
    fn no_name_starts_a_line_of_its_own() {
        let mut reach = reach_of(&[instance(0, Some(PAYMENTS))]);
        reach.instances[0].name = Some(format!(
            "x\n{OPENSTACK_REACH_LINE_PREFIX}instances 9999\n{OPENSTACK_REACH_LINE_PREFIX}refused nothing"
        ));
        let read = read_openstack_change_reach(&render_openstack_change_reach(&reach));
        assert_eq!(
            read.map(|read| (read.instance_count, read.would_be_refused)),
            Some((1, None))
        );
    }

    #[test]
    fn text_without_a_route_and_a_kind_says_no_change() {
        let line = |text: &str| format!("{OPENSTACK_REACH_LINE_PREFIX}{text}");
        for output in [
            String::new(),
            "nothing here".to_string(),
            line("instances 3"),
            line("route server start"),
            line("kind changes"),
            format!("{}\n{}", line("route server start"), line("kind neither")),
        ] {
            assert_eq!(read_openstack_change_reach(&output), None, "{output}");
        }
        let odd = [
            "route server start",
            "kind changes",
            "instances -3",
            "projects many",
        ]
        .map(line)
        .join("\n");
        assert_eq!(
            read_openstack_change_reach(&odd).map(|read| (
                read.instance_count,
                read.project_count,
                read.is_complete
            )),
            Some((0, 0, false))
        );
        for stored in [
            json!(null),
            json!([]),
            json!({}),
            json!({ "route": "server start" }),
            json!({ "route": "server start", "kind": "nothing" }),
            json!({ "kind": "changes" }),
        ] {
            assert_eq!(
                OpenStackChangeReach::parse_stored(&stored),
                None,
                "{stored}"
            );
        }
    }
}
