//! What a change on a container engine really touches: the container, Swarm service or node the
//! engine finds for each word of the command, what it belongs to, and what its state makes of
//! the change.

use serde_json::Value;

const SWARM_SERVICE_NAME_LABEL: &str = "com.docker.swarm.service.name";
const STACK_NAMESPACE_LABEL: &str = "com.docker.stack.namespace";
const COMPOSE_SERVICE_LABEL: &str = "com.docker.compose.service";
const COMPOSE_PROJECT_LABEL: &str = "com.docker.compose.project";
/// What `docker compose run` puts on the containers it makes.
const COMPOSE_ONE_OFF_LABEL: &str = "com.docker.compose.oneoff";

/// The `Spec.Mode` keys of a Swarm job service, and how its mode reads.
const SWARM_JOB_MODES: &[(&str, &str)] = &[
    ("ReplicatedJob", "replicated-job"),
    ("GlobalJob", "global-job"),
];

/// The verbs that stop a container and that start one, as the policy names them, and every
/// change to a service: each one starts a job service's tasks over.
const CONTAINER_STOP_VERBS: &[&str] = &["stop", "container stop", "kill", "container kill"];
const CONTAINER_START_VERBS: &[&str] =
    &["start", "container start", "restart", "container restart"];
const SERVICE_WRITE_VERBS: &[&str] = &["service update", "service scale", "service rollback"];

/// The kind of object a change names, as `docker KIND inspect` looks it up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TargetKind {
    Container,
    Service,
    Node,
}

impl TargetKind {
    /// The Swarm changes name services and nodes; every engine change names containers.
    pub(super) fn of_command(args: &[String]) -> Self {
        match args.first().map(String::as_str) {
            Some("service") => Self::Service,
            Some("node") => Self::Node,
            _ => Self::Container,
        }
    }

    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Service => "service",
            Self::Node => "node",
        }
    }
}

/// The object the engine finds for one word of a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TargetIdentity {
    /// The word as the command wrote it.
    pub target: String,
    pub kind: TargetKind,
    /// The engine's full id for the object.
    pub id: String,
    /// The names the object itself goes by: a container's name, a service's, a node's name and
    /// host name.
    pub names: Vec<String>,
    /// What the object belongs to: the Swarm service a container is a task of and its stack, the
    /// Compose service it was made for and its project. They stay when somebody gives the
    /// container a name of its own.
    pub member_of: Vec<String>,
    pub running: bool,
    /// Started with `--rm`: docker deletes the container when it exits.
    pub auto_remove: bool,
    /// Made by `docker compose run`.
    pub one_off: bool,
    /// A service whose mode is a job: `replicated-job` or `global-job`.
    pub job_mode: Option<&'static str>,
}

/// Adds a name the engine gave, without the `/` it prints before a container's.
fn add_name(names: &mut Vec<String>, value: &Value) {
    let name = value.as_str().unwrap_or_default().trim();
    let bare = name.trim_start_matches('/');
    if !bare.is_empty() && !names.iter().any(|known| known == bare) {
        names.push(bare.to_string());
    }
}

/// The objects of an `inspect` answer: a JSON array of objects, or `None`.
fn inspected_objects(text: &str) -> Option<Vec<Value>> {
    let parsed: Value = serde_json::from_str(text.trim()).ok()?;
    let objects = parsed.as_array()?;
    objects
        .iter()
        .all(Value::is_object)
        .then(|| objects.clone())
}

impl TargetIdentity {
    /// `None` when the engine gave the object no id.
    fn read(kind: TargetKind, target: &str, object: &Value) -> Option<Self> {
        let id = ["Id", "ID"]
            .iter()
            .filter_map(|key| object[*key].as_str().map(str::trim))
            .find(|id| !id.is_empty())?;
        let mut identity = Self {
            target: target.to_string(),
            kind,
            id: id.to_string(),
            names: Vec::new(),
            member_of: Vec::new(),
            running: false,
            auto_remove: false,
            one_off: false,
            job_mode: None,
        };
        let spec = &object["Spec"];
        match kind {
            TargetKind::Container => {
                add_name(&mut identity.names, &object["Name"]);
                let labels = &object["Config"]["Labels"];
                for label in [
                    SWARM_SERVICE_NAME_LABEL,
                    COMPOSE_SERVICE_LABEL,
                    STACK_NAMESPACE_LABEL,
                    COMPOSE_PROJECT_LABEL,
                ] {
                    add_name(&mut identity.member_of, &labels[label]);
                }
                identity.running = object["State"]["Running"].as_bool().unwrap_or_default();
                identity.auto_remove = object["HostConfig"]["AutoRemove"]
                    .as_bool()
                    .unwrap_or_default();
                identity.one_off = labels[COMPOSE_ONE_OFF_LABEL]
                    .as_str()
                    .is_some_and(|one_off| one_off.trim().eq_ignore_ascii_case("true"));
            }
            TargetKind::Service => {
                add_name(&mut identity.names, &spec["Name"]);
                add_name(
                    &mut identity.member_of,
                    &spec["Labels"][STACK_NAMESPACE_LABEL],
                );
                identity.job_mode = SWARM_JOB_MODES
                    .iter()
                    .find(|(mode, _)| !spec["Mode"][*mode].is_null())
                    .map(|(_, shown)| *shown);
            }
            TargetKind::Node => {
                add_name(&mut identity.names, &spec["Name"]);
                add_name(&mut identity.names, &object["Description"]["Hostname"]);
            }
        }
        Some(identity)
    }

    /// `the container web-1 (9f8e7d6c5b4a)`, for a refusal.
    pub(super) fn describe(&self) -> String {
        let kind = self.kind.word();
        let short_id = short_id(&self.id);
        if self.names.is_empty() {
            format!("the {kind} {short_id}")
        } else {
            format!("the {kind} {} ({short_id})", self.names.join(" / "))
        }
    }

    /// Why the state of the object makes the change something other than its tier says, or
    /// `None`. The policy judges the words; only the engine knows this:
    /// - a container started with `--rm` is deleted, with its anonymous volumes, the moment it
    ///   exits: the deletion OneUptime AI never makes, and nothing could start it again;
    /// - a one-off container that is not running runs its command again from the start when it is
    ///   started: a migration, a backup, a reset;
    /// - any change to a Swarm job service runs the job again.
    ///
    /// The agent cannot tell whether a person approved the command, so it leaves these to one.
    pub(super) fn state_refusal(&self, verb: &str, display_command: &str) -> Option<String> {
        let shown = self.describe();
        match self.kind {
            TargetKind::Container
                if self.auto_remove && CONTAINER_STOP_VERBS.contains(&verb) =>
            {
                Some(format!(
                    "{shown} was started with --rm (AutoRemove), so \"{display_command}\" would not just stop it: docker deletes the container, and its anonymous volumes with it, the moment it exits, and nothing could start it again. OneUptime AI never deletes a container; leave this change to a human."
                ))
            }
            TargetKind::Container
                if self.one_off && !self.running && CONTAINER_START_VERBS.contains(&verb) =>
            {
                Some(format!(
                    "{shown} is a one-off container (docker compose run) that is not running, so \"{display_command}\" would run its command again from the start. Re-running a one-off job (a migration, a backup, a reset) is left to a human."
                ))
            }
            TargetKind::Service if SERVICE_WRITE_VERBS.contains(&verb) => {
                self.job_mode.map(|job_mode| {
                    format!(
                        "{shown} is a {job_mode} service, so \"{display_command}\" would run the job again: an update, a scale or a rollback of a job service starts its tasks over. Re-running a job is left to a human."
                    )
                })
            }
            _ => None,
        }
    }
}

/// The first 12 characters of an id, as docker prints it.
pub(super) fn short_id(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

/// What the engine answered for each of `targets`, in the order they were named: `None` unless
/// every one of them is there with an id, for a change that cannot be fully identified does not
/// run.
pub(super) fn parse_target_inspect(
    kind: TargetKind,
    targets: &[String],
    text: &str,
) -> Option<Vec<TargetIdentity>> {
    let objects = inspected_objects(text).filter(|objects| objects.len() == targets.len())?;
    targets
        .iter()
        .zip(&objects)
        .map(|(target, object)| TargetIdentity::read(kind, target, object))
        .collect()
}

/// What the engine says about the agent's own container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct OwnContainerFacts {
    pub name: Option<String>,
    pub swarm_service: Option<String>,
    pub stack: Option<String>,
}

/// The agent's own container out of `docker container inspect`, or `None` when the answer
/// describes none.
pub(super) fn parse_own_container_inspect(text: &str) -> Option<OwnContainerFacts> {
    let objects = inspected_objects(text)?;
    let own = objects.first()?;
    let labels = &own["Config"]["Labels"];
    let named = |value: &Value| {
        let mut names = Vec::new();
        add_name(&mut names, value);
        names.pop()
    };
    Some(OwnContainerFacts {
        name: named(&own["Name"]),
        swarm_service: named(&labels[SWARM_SERVICE_NAME_LABEL]),
        stack: named(&labels[STACK_NAMESPACE_LABEL]),
    })
}
