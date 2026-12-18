//! What an OpenStack notification says happened (`OpenStackNotifications.ts`).
//!
//! OpenStack says what changed through its notifications, which go to a message bus
//! nobody reads. oslo.messaging's `log` driver writes each one as JSON, with passwords
//! masked, to the logger `oslo.messaging.notification.<event_type>`, and the log pipeline
//! carries it. This reads one: Nova's versioned notifications (`nova_object.data`) and its
//! older unversioned ones, Neutron's `<resource>.<operation>.<phase>`, Cinder's and
//! Glance's. A probe's instance actions arrive in the same shape.
//!
//! Pure, with no server in it. What it reads is text a service wrote, sometimes with a
//! tenant's words in it: every value is bounded, and nothing here is ever Markdown.
//!
//! The attribute keys are stored in customers' logs and monitors: never rename one.

use super::kind;
use super::short_host_name;
use crate::inventory::js::{js_number_to_string, parse_js_date};
use crate::pipelines::trim_js;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// The logger the `log` driver writes a notification to, before its event type.
pub const NOTIFICATION_LOGGER_PREFIX: &str = "oslo.messaging.notification.";

/// What the message ID of a probe's instance action starts with: the one way to tell
/// one from what Nova itself sent.
pub const PROBE_ACTION_MESSAGE_PREFIX: &str = "os-instance-actions/";

/// The longest reason an event keeps.
pub const MAX_EVENT_REASON_LENGTH: usize = 500;

const MAX_EVENT_VALUE_LENGTH: usize = 255;

/// `OpenStackEventAttribute`: what a notification's log record is stamped with.
pub mod attribute {
    /// The event type: `instance.create.end`.
    pub const TYPE: &str = "openstack.event.type";
    /// The notification's priority: `INFO`, `ERROR`.
    pub const PRIORITY: &str = "openstack.event.priority";
    /// [`super::Outcome`].
    pub const OUTCOME: &str = "openstack.event.outcome";
    /// [`super::Importance`].
    pub const IMPORTANCE: &str = "openstack.event.importance";
    /// Who sent it: `nova-compute:compute-01`.
    pub const PUBLISHER: &str = "openstack.event.publisher";
    /// The notification's own id.
    pub const MESSAGE_ID: &str = "openstack.event.message_id";
    /// Why it failed, in its service's words.
    pub const REASON: &str = "openstack.event.reason";
    /// The exception it failed with.
    pub const EXCEPTION: &str = "openstack.event.exception";
    /// The kind of part it is about.
    pub const PART_KIND: &str = "openstack.event.part_kind";
    /// The part's own id.
    pub const PART_ID: &str = "openstack.event.part_id";
    /// The part's name.
    pub const PART_NAME: &str = "openstack.event.part_name";
    /// [`super::Failure`]: the word a monitor groups a failure by.
    pub const FAILURE: &str = "openstack.event.failure";
}

/// What a part's change events are read by: the host they were on.
pub const EVENT_HOST_ATTRIBUTE: &str = "openstack.host";
/// What a part's change events are read by: the service that wrote them.
pub const EVENT_SERVICE_ATTRIBUTE: &str = "openstack.service";

/// `OpenStackEventImportance`: where a record stands among what is worth keeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Importance {
    /// Said over and over about nothing changing: dropped by default.
    Routine,
    /// A step on the way to something: kept as a log, drawn nowhere else.
    Trail,
    /// Something happened: on the part's feed, its charts, and for OneUptime AI.
    Change,
}

impl Importance {
    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Routine => "routine",
            Self::Trail => "trail",
            Self::Change => "change",
        }
    }
}

/// `OpenStackEventOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// `*.start`.
    Started,
    /// `*.end`.
    Succeeded,
    /// `*.error`, or a priority of error.
    Failed,
    /// No start or end to it, such as a service being disabled.
    Changed,
}

impl Outcome {
    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Changed => "changed",
        }
    }
}

/// `OpenStackEventFailure`: which of the two alerts on what fails a failure is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// No host or backend could be found for it.
    Scheduling,
    /// Anything else that failed.
    Action,
}

impl Failure {
    /// The stored word.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scheduling => "scheduling",
            Self::Action => "action",
        }
    }
}

/// `OpenStackEventPart`: the part of the cloud an event is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPart {
    /// Its kind ([`kind`]).
    pub kind: &'static str,
    /// Its own id: a UUID for most kinds, a flavor's flavorid, `<host>/<binary>` for a
    /// service.
    pub id: String,
    /// Its name, when the notification says it.
    pub name: String,
    /// Only a service's: what its row is found by.
    pub binary: String,
}

/// `OpenStackEvent`: what one notification says happened.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenStackEvent {
    /// The event type.
    pub event_type: String,
    /// Its priority, as sent.
    pub priority: String,
    /// Its publisher, as sent.
    pub publisher: String,
    /// The service of the publisher: `nova-compute`.
    pub publisher_service: String,
    /// The machine of the publisher.
    pub publisher_host: String,
    /// The notification's id.
    pub message_id: String,
    /// When it happened, in the notification's own words (else the line's).
    pub time: Option<DateTime<Utc>>,
    /// How it ended.
    pub outcome: Outcome,
    /// Where it stands among what is worth keeping.
    pub importance: Importance,
    /// Which alert a failure is for.
    pub failure: Option<Failure>,
    /// The part it is about.
    pub part: Option<EventPart>,
    /// A sentence for the feed and the chart's marker.
    pub title: String,
    /// Why it failed.
    pub reason: String,
    /// The exception it failed with.
    pub exception: String,
    /// Whose it is: the OpenStack project.
    pub project_id: String,
    /// Whose it is: the OpenStack user.
    pub user_id: String,
    /// The request it was part of.
    pub request_id: String,
    /// The instance it is about.
    pub instance_id: String,
    /// The machine it happened on.
    pub host: String,
    /// A hypervisor's full name, when Nova says it.
    pub hypervisor: String,
    /// Whether this moved the part into a state, for how long it has been there.
    pub moves_state: bool,
    /// Nova's and Cinder's own word for the state it is in now.
    pub status: String,
}

/// What the log line itself said, for what a notification leaves out.
#[derive(Debug, Clone, Copy, Default)]
pub struct LineContext<'a> {
    /// The instance the line names.
    pub instance_id: &'a str,
    /// The line's request.
    pub request_id: &'a str,
    /// The line's user.
    pub user_id: &'a str,
    /// The line's project.
    pub project_id: &'a str,
    /// The line's own time.
    pub line_time: Option<DateTime<Utc>>,
}

type Object = Map<String, Value>;

/// `cut`: `value`, or its first `limit - 1` characters and an ellipsis.
pub(crate) fn cut(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    let mut out: String = value.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn as_object(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object)
}

/// `readText`: the first of `keys` that holds text or a number, trimmed and bounded.
fn read_text(source: Option<&Object>, keys: &[&str]) -> String {
    let Some(source) = source else {
        return String::new();
    };
    for key in keys {
        match source.get(*key) {
            Some(Value::String(text)) => {
                let trimmed = trim_js(text);
                if !trimmed.is_empty() {
                    return cut(trimmed, MAX_EVENT_VALUE_LENGTH);
                }
            }
            Some(Value::Number(number)) => {
                if let Some(value) = number.as_f64().filter(|value| value.is_finite()) {
                    return js_number_to_string(value);
                }
            }
            _ => {}
        }
    }
    String::new()
}

/// `readFullText`: a string field, trimmed and not bounded.
fn read_full_text(source: Option<&Object>, key: &str) -> String {
    source
        .and_then(|source| source.get(key))
        .and_then(Value::as_str)
        .map(|text| trim_js(text).to_string())
        .unwrap_or_default()
}

/// `dataOf`: Nova's versioned payloads hold their fields one level down.
fn data_of(value: Option<&Value>) -> Option<&Object> {
    let object = as_object(value)?;
    Some(as_object(object.get("nova_object.data")).unwrap_or(object))
}

/// `readOpenStackNotificationTime`: oslo.messaging writes UTC with no zone,
/// `2026-10-30 10:00:00.123456`. Anything else a `Date` reads is read as a `Date` does.
pub fn read_notification_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let Some(Value::String(raw)) = value else {
        return None;
    };
    if trim_js(raw).is_empty() || raw.encode_utf16().count() > 64 {
        return None;
    }
    let text = trim_js(raw);
    let iso = if text.as_bytes().get(10) == Some(&b' ') {
        text.replacen(' ', "T", 1)
    } else {
        text.to_string()
    };
    // Node added a `Z` to a time with no zone; `parse_js_date` reads one as UTC itself.
    parse_js_date(&iso)
}

const ROUTINE_EVENT_TYPES: &[&str] = &["metrics.update", "compute.metrics.update"];

/// What a service says on a timer: Cinder's capacity, Neutron's traffic counters.
const ROUTINE_EVENT_PREFIXES: &[&str] = &["capacity.", "l3.meter"];

fn is_routine_event(event_type: &str) -> bool {
    ROUTINE_EVENT_TYPES.contains(&event_type)
        || event_type.ends_with(".exists")
        || event_type.ends_with(".usage")
        || ROUTINE_EVENT_PREFIXES
            .iter()
            .any(|prefix| event_type.starts_with(prefix))
}

/// Steps of something bigger, each read off what a real cloud sends for one action.
const TRAIL_EVENT_PREFIXES: &[&str] = &[
    "port.",
    "instance.update",
    "compute.instance.update",
    "instance.shutdown.",
    "instance.resize_prep.",
    "instance.resize.",
    "instance.live_migration_pre.",
    "instance.live_migration_post_dest.",
    "scheduler.",
    "compute_task.",
    "image.send",
    "image.prepare",
    "image.upload",
    "identity.",
    "audit.",
];

/// An image being uploaded says update for each step of it.
const IMAGE_STATUSES_ON_THE_WAY: &[&str] = &["queued", "saving", "uploading", "importing"];

fn is_trail_event(event_type: &str, fields: Option<&Object>) -> bool {
    event_type.ends_with(".start")
        || event_type.ends_with("_scheduled")
        || (event_type == "image.update"
            && IMAGE_STATUSES_ON_THE_WAY.contains(&read_text(fields, &["status"]).as_str()))
        || TRAIL_EVENT_PREFIXES
            .iter()
            .any(|prefix| event_type.starts_with(prefix))
}

fn read_outcome(event_type: &str, priority: &str) -> Outcome {
    let lower_priority = priority.to_lowercase();
    if event_type.ends_with(".error")
        || event_type == "compute.exception"
        || matches!(lower_priority.as_str(), "error" | "critical" | "fatal")
    {
        return Outcome::Failed;
    }
    if event_type.ends_with(".start") {
        return Outcome::Started;
    }
    if event_type.ends_with(".end") {
        return Outcome::Succeeded;
    }
    Outcome::Changed
}

/// Which of the two alerts a failure belongs to. What Nova sends when no host can be
/// found is `compute_task.<method>.error` with `NoValidHost` as its reason, so both count.
fn read_failure(
    event_type: &str,
    outcome: Outcome,
    exception: &str,
    reason: &str,
) -> Option<Failure> {
    if outcome != Outcome::Failed {
        return None;
    }
    if event_type.starts_with("scheduler.")
        || exception.contains("NoValidHost")
        || reason.contains("No valid host")
    {
        return Some(Failure::Scheduling);
    }
    Some(Failure::Action)
}

/// What a failure says about why, wherever its service keeps that.
fn read_reason(data: Option<&Object>) -> (String, String) {
    let Some(data) = data else {
        return (String::new(), String::new());
    };
    let nested = data_of(data.get("fault")).or_else(|| data_of(data.get("reason")));
    let holder = nested.unwrap_or(data);
    let exception = read_text(Some(holder), &["exception"]);
    let mut message = read_full_text(Some(holder), "exception_message");
    if message.is_empty() {
        message = read_full_text(Some(holder), "message");
    }
    if message.is_empty() && data.get("reason").is_some_and(Value::is_string) {
        message = read_full_text(Some(data), "reason");
    }
    if message.is_empty() && data.get("fault").is_some_and(Value::is_string) {
        message = read_full_text(Some(data), "fault");
    }
    (cut(&message, MAX_EVENT_REASON_LENGTH), exception)
}

/// Neutron's resources that are parts of a cloud, and the word it names each by.
fn neutron_part(family: &str) -> Option<&'static str> {
    match family {
        "network" => Some(kind::NETWORK),
        "subnet" => Some(kind::SUBNET),
        "router" => Some(kind::ROUTER),
        "floatingip" => Some(kind::FLOATING_IP),
        _ => None,
    }
}

const NEUTRON_RESOURCES: &[&str] = &[
    "network",
    "subnet",
    "subnetpool",
    "port",
    "router",
    "floatingip",
    "security_group",
    "security_group_rule",
    "segment",
    "trunk",
];

/// What a resource with no page of its own is called.
fn partless_noun(family: &str) -> Option<&'static str> {
    match family {
        "aggregate" => Some("Aggregate"),
        "keypair" => Some("Key pair"),
        "server_group" => Some("Server group"),
        "security_group" => Some("Security group"),
        "security_group_rule" => Some("Security group rule"),
        "subnetpool" => Some("Subnet pool"),
        "segment" => Some("Network segment"),
        "trunk" => Some("Trunk"),
        "port" => Some("Port"),
        _ => None,
    }
}

/// The object a Neutron resource's fields are in: `payload.network` for a network.
/// Adding an interface to a router says `payload.router_interface`.
fn read_neutron_resource<'a>(family: &str, payload: &'a Object) -> Option<&'a Object> {
    as_object(payload.get(family)).or_else(|| {
        (family == "router")
            .then(|| as_object(payload.get("router_interface")))
            .flatten()
    })
}

/// An instance's own port says so.
fn read_instance_of_resource(family: &str, resource: Option<&Object>) -> String {
    if family == "port" && read_text(resource, &["device_owner"]).starts_with("compute:") {
        read_text(resource, &["device_id"])
    } else {
        String::new()
    }
}

/// The first word of an event type: Nova's `instance.`, `compute.instance.` and the rest.
fn read_family(event_type: &str) -> &str {
    if event_type.starts_with("compute.instance.") {
        return "instance";
    }
    event_type
        .split_once('.')
        .map_or(event_type, |(family, _)| family)
}

struct VolumeOfRequest {
    id: String,
    name: String,
    project_id: String,
    user_id: String,
}

fn read_volume_of_request(payload: &Object) -> Option<VolumeOfRequest> {
    let request = as_object(payload.get("request_spec"));
    let volume = request.and_then(|request| as_object(request.get("volume")));
    let mut id = read_text(request, &["volume_id"]);
    if id.is_empty() {
        id = read_text(volume, &["id"]);
    }
    (!id.is_empty()).then(|| VolumeOfRequest {
        id,
        name: read_text(volume, &["display_name"]),
        project_id: read_text(volume, &["project_id"]),
        user_id: read_text(volume, &["user_id"]),
    })
}

fn part_of(kind: &'static str, id: String, name: String) -> Option<EventPart> {
    (!id.is_empty()).then(|| EventPart {
        kind,
        id,
        name,
        binary: String::new(),
    })
}

fn or_else(first: String, second: impl FnOnce() -> String) -> String {
    if first.is_empty() {
        second()
    } else {
        first
    }
}

fn read_part(
    family: &str,
    payload: &Object,
    fields: Option<&Object>,
    instance_from_line: &str,
) -> Option<EventPart> {
    match family {
        "instance" => part_of(
            kind::INSTANCE,
            or_else(
                read_text(fields, &["uuid", "instance_id", "instance_uuid"]),
                || instance_from_line.to_string(),
            ),
            read_text(fields, &["display_name", "hostname"]),
        ),
        "compute" | "compute_task" | "scheduler" => {
            let id = or_else(read_text(fields, &["instance_uuid", "uuid"]), || {
                instance_from_line.to_string()
            });
            if !id.is_empty() {
                return part_of(kind::INSTANCE, id, String::new());
            }
            // Cinder's scheduler: what it could not place is in the request it was given.
            read_volume_of_request(payload)
                .and_then(|volume| part_of(kind::VOLUME, volume.id, volume.name))
        }
        "service" => {
            let binary = read_text(fields, &["binary"]);
            let host = read_text(fields, &["host"]);
            (!binary.is_empty() && !host.is_empty()).then(|| EventPart {
                kind: kind::SERVICE,
                id: format!("{host}/{binary}"),
                name: binary.clone(),
                binary,
            })
        }
        "flavor" => part_of(
            kind::FLAVOR,
            read_text(fields, &["flavorid", "id"]),
            read_text(fields, &["name"]),
        ),
        "volume" => part_of(
            kind::VOLUME,
            read_text(fields, &["volume_id", "id"]),
            read_text(fields, &["display_name", "name"]),
        ),
        "snapshot" => part_of(
            kind::SNAPSHOT,
            read_text(fields, &["snapshot_id", "id"]),
            read_text(fields, &["display_name", "name"]),
        ),
        "backup" => part_of(
            kind::BACKUP,
            read_text(fields, &["backup_id", "id"]),
            read_text(fields, &["display_name", "name"]),
        ),
        "image" => part_of(
            kind::IMAGE,
            read_text(fields, &["id"]),
            read_text(fields, &["name"]),
        ),
        _ => {
            let kind = neutron_part(family)?;
            let resource = read_neutron_resource(family, payload);
            let id = or_else(read_text(resource, &["id"]), || {
                read_text(Some(payload), &[&format!("{family}_id"), "id"])
            });
            part_of(kind, id, read_text(resource, &["name"]))
        }
    }
}

/// What each step of an event is called on a feed.
fn action_word(action: &str) -> Option<&'static str> {
    Some(match action {
        "create" => "created",
        "delete" => "deleted",
        "update" => "updated",
        "power_on" => "started",
        "power_off" => "stopped",
        "shutdown" => "shut down",
        "reboot" => "rebooted",
        "rebuild" => "rebuilt",
        "resize" => "resized",
        "migrate" => "migrated",
        "live_migration" => "live migrated",
        "resize_finish" => "resize finished",
        "resize_prep" => "resize prepared",
        "resize_confirm" => "resize confirmed",
        "resize_revert" => "resize reverted",
        "live_migration_pre" => "live migration prepared",
        "live_migration_rollback" => "live migration rolled back",
        "live_migration_abort" => "live migration aborted",
        "live_migration_post" => "live migrated",
        "live_migration_post_dest" => "live migration finished on its destination",
        "live_migration_force_complete" => "live migration forced to complete",
        "evacuate" => "evacuated",
        "pause" => "paused",
        "unpause" => "unpaused",
        "suspend" => "suspended",
        "resume" => "resumed",
        "shelve" => "shelved",
        "shelve_offload" => "shelved and offloaded",
        "unshelve" => "unshelved",
        "rescue" => "rescued",
        "unrescue" => "unrescued",
        "soft_delete" => "soft deleted",
        "restore" => "restored",
        "lock" => "locked",
        "unlock" => "unlocked",
        "snapshot" => "snapshotted",
        "volume_attach" => "volume attached",
        "volume_detach" => "volume detached",
        "volume_swap" => "volume swapped",
        "interface_attach" => "interface attached",
        "interface_detach" => "interface detached",
        "trigger_crash_dump" => "crash dump triggered",
        "attach" => "attached",
        "detach" => "detached",
        "extend" => "extended",
        "retype" => "retyped",
        "activate" => "activated",
        "deactivate" => "deactivated",
        "reactivate" => "reactivated",
        "upload" => "uploaded",
        "add_host" => "host added",
        "remove_host" => "host removed",
        "update_metadata" => "metadata updated",
        "update_prop" => "properties updated",
        _ => return None,
    })
}

/// What the steps Nova's compute tasks and scheduler name are called when they fail.
fn failed_step_word(action: &str) -> Option<&'static str> {
    Some(match action {
        "build_instances" => "build",
        "migrate_server" => "migration",
        "rebuild_server" => "rebuild",
        "unshelve_instance" => "unshelve",
        "select_destinations" => "scheduling",
        "create_volume" => "create",
        "live_migration" | "live_migration_pre" | "live_migration_post" => "live migration",
        "power_off" => "stop",
        "power_on" => "start",
        "volume_attach" => "volume attach",
        "volume_detach" => "volume detach",
        "interface_attach" => "interface attach",
        "interface_detach" => "interface detach",
        "resize_prep" | "resize_finish" => "resize",
        "resize_confirm" => "resize confirm",
        "resize_revert" => "resize revert",
        "shelve_offload" => "shelve",
        "soft_delete" => "delete",
        _ => return None,
    })
}

fn kind_noun(part_kind: &str) -> Option<&'static str> {
    Some(match part_kind {
        kind::INSTANCE => "Instance",
        kind::SERVICE => "Service",
        kind::FLAVOR => "Flavor",
        kind::VOLUME => "Volume",
        kind::SNAPSHOT => "Snapshot",
        kind::BACKUP => "Backup",
        kind::IMAGE => "Image",
        kind::NETWORK => "Network",
        kind::SUBNET => "Subnet",
        kind::ROUTER => "Router",
        kind::FLOATING_IP => "Floating IP",
        _ => return None,
    })
}

/// The step's own word: `instance.volume_attach.end` is `volume_attach`.
fn read_action(event_type: &str) -> &str {
    let mut parts: Vec<&str> = event_type.split('.').collect();
    if matches!(parts.last(), Some(&"start" | &"end" | &"error")) {
        parts.pop();
    }
    parts.last().copied().unwrap_or(event_type)
}

struct TitleInput<'a> {
    event_type: &'a str,
    family: &'a str,
    part: Option<&'a EventPart>,
    outcome: Outcome,
    reason: &'a str,
    fields: Option<&'a Object>,
    resource: Option<&'a Object>,
    host: &'a str,
}

fn build_title(data: &TitleInput<'_>) -> String {
    let action = read_action(data.event_type);

    // A service being disabled is what its update says, and what a person wants to read.
    if data.event_type.starts_with("service.") {
        if let (Some(part), Some(fields)) = (data.part, data.fields) {
            let name = format!("{} on {}", part.binary, data.host);
            if fields.get("forced_down") == Some(&Value::Bool(true)) {
                return format!("Service {name}: forced down");
            }
            if fields.get("disabled") == Some(&Value::Bool(true)) {
                let why = read_text(Some(fields), &["disabled_reason"]);
                return if why.is_empty() {
                    format!("Service {name}: disabled")
                } else {
                    format!("Service {name}: disabled: {why}")
                };
            }
            if fields.get("disabled") == Some(&Value::Bool(false)) && action == "update" {
                return format!("Service {name}: enabled");
            }
        }
    }

    // What has no row of its own still has a name a person calls it by.
    let partless = if data.part.is_some() {
        None
    } else {
        partless_noun(data.family)
    };
    let noun = match data.part {
        Some(part) => kind_noun(part.kind).unwrap_or("Part"),
        None => partless.unwrap_or("OpenStack"),
    };
    let name = match data.part {
        Some(part) if !part.name.is_empty() => part.name.clone(),
        Some(part) => part.id.clone(),
        None if partless.is_some() => read_text(data.resource.or(data.fields), &["name"]),
        None => String::new(),
    };
    let subject = if name.is_empty() {
        noun.to_string()
    } else {
        format!("{noun} {name}")
    };

    if data.outcome == Outcome::Failed {
        if data.event_type == "compute.exception" {
            // Nova's versioned form names no instance, so what it says is about the machine.
            let about = if data.part.is_some() || data.host.is_empty() {
                subject
            } else {
                format!("Host {}", data.host)
            };
            return if data.reason.is_empty() {
                format!("{about}: compute failed")
            } else {
                format!("{about}: compute failed: {}", data.reason)
            };
        }
        let step = failed_step_word(action).unwrap_or(action);
        return if data.reason.is_empty() {
            format!("{subject}: {step} failed")
        } else {
            format!("{subject}: {step} failed: {}", data.reason)
        };
    }

    // Only a change is drawn anywhere, and what has only started has not done anything yet.
    if data.outcome == Outcome::Started {
        return format!("{subject}: {}", data.event_type);
    }
    if data.event_type.starts_with("router.interface.") {
        let what = if action == "create" {
            "added"
        } else {
            "removed"
        };
        return format!("{subject}: interface {what}");
    }
    match action_word(action) {
        Some(word) => format!("{subject}: {word}"),
        None => format!("{subject}: {}", data.event_type),
    }
}

/// An instance's and a volume's states are worth saying how long it has been in.
const INSTANCE_STATE_ACTIONS: &[&str] = &[
    "create",
    "power_on",
    "power_off",
    "shutdown",
    "reboot",
    "rebuild",
    "resize",
    "migrate",
    "live_migration",
    "resize_finish",
    "resize_confirm",
    "resize_revert",
    "live_migration_post",
    "live_migration_rollback",
    "evacuate",
    "pause",
    "unpause",
    "suspend",
    "resume",
    "shelve",
    "shelve_offload",
    "unshelve",
    "rescue",
    "unrescue",
    "soft_delete",
    "restore",
];

const VOLUME_STATE_ACTIONS: &[&str] = &["create", "attach", "detach", "extend", "retype"];

const IMAGE_STATE_ACTIONS: &[&str] = &["activate", "deactivate", "reactivate"];

/// JavaScript's `!==` between two parsed JSON values: objects and arrays are never the
/// same, and a field that is missing is not a field that is null.
fn js_differs(first: Option<&Value>, second: Option<&Value>) -> bool {
    match (first, second) {
        (None, None) => false,
        (Some(Value::Object(_) | Value::Array(_)), _)
        | (_, Some(Value::Object(_) | Value::Array(_))) => true,
        (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() != b.as_f64(),
        (first, second) => first != second,
    }
}

fn read_moves_state(
    event_type: &str,
    part: Option<&EventPart>,
    outcome: Outcome,
    fields: Option<&Object>,
) -> bool {
    let Some(part) = part else {
        return false;
    };
    if outcome == Outcome::Started || event_type.contains(".delete") {
        return false;
    }
    let action = read_action(event_type);
    match part.kind {
        kind::INSTANCE => {
            if action == "update" {
                return data_of(fields.and_then(|fields| fields.get("state_update"))).is_some_and(
                    |change| {
                        js_differs(change.get("old_state"), change.get("state"))
                            || js_differs(
                                change.get("old_task_state"),
                                change.get("new_task_state"),
                            )
                    },
                );
            }
            outcome == Outcome::Failed || INSTANCE_STATE_ACTIONS.contains(&action)
        }
        kind::VOLUME => outcome == Outcome::Failed || VOLUME_STATE_ACTIONS.contains(&action),
        kind::IMAGE => IMAGE_STATE_ACTIONS.contains(&action),
        kind::SERVICE => fields.is_some_and(|fields| {
            fields.get("disabled").is_some_and(Value::is_boolean)
                || fields.get("forced_down").is_some_and(Value::is_boolean)
        }),
        _ => false,
    }
}

/// The machine in what a service calls its host: cinder-volume says `host@backend#pool`.
/// Glance says `localhost` whichever machine it is on, which names none.
fn read_machine(host: &str) -> String {
    let machine = match host.find('@') {
        Some(at) if at > 0 => &host[..at],
        _ => host,
    };
    if machine == "localhost" {
        String::new()
    } else {
        machine.to_string()
    }
}

/// A `service.host` publisher: `nova-compute:compute-01`, or `image.localhost`.
fn read_publisher(publisher: &str) -> (String, String) {
    if let Some(colon) = publisher.find(':').filter(|colon| *colon > 0) {
        return (
            publisher[..colon].to_string(),
            read_machine(&publisher[colon + 1..]),
        );
    }
    if let Some(dot) = publisher.find('.').filter(|dot| *dot > 0) {
        return (
            publisher[..dot].to_string(),
            read_machine(&publisher[dot + 1..]),
        );
    }
    (publisher.to_string(), String::new())
}

fn first_non_empty(values: impl IntoIterator<Item = String>) -> String {
    values
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

/// `readOpenStackNotification`: one notification, whole, as the log driver wrote it.
/// `None` when it is not one: every notification names its type and carries a payload.
pub fn read_notification(message: &Value, line: &LineContext<'_>) -> Option<OpenStackEvent> {
    let message = message.as_object()?;
    if !message.get("event_type").is_some_and(Value::is_string) {
        return None;
    }
    let event_type = read_text(Some(message), &["event_type"]);
    if event_type.is_empty() {
        return None;
    }
    let payload = as_object(message.get("payload"))?;
    let fields = data_of(message.get("payload"));
    let priority = read_text(Some(message), &["priority"]);
    let publisher = read_text(Some(message), &["publisher_id"]);
    let (publisher_service, publisher_host) = read_publisher(&publisher);
    let family = read_family(&event_type);
    let is_neutron = NEUTRON_RESOURCES.contains(&family);
    let resource = if is_neutron {
        read_neutron_resource(family, payload)
    } else {
        None
    };
    let part = if is_neutron {
        read_part(family, payload, Some(payload), line.instance_id)
    } else {
        read_part(family, payload, fields, line.instance_id)
    };
    let outcome = read_outcome(&event_type, &priority);
    let (reason, exception) = if outcome == Outcome::Failed || event_type == "compute.exception" {
        read_reason(fields)
    } else {
        (String::new(), String::new())
    };
    let hypervisor = read_text(fields, &["node"]);
    let host = first_non_empty([
        read_machine(&read_text(fields, &["host"])),
        publisher_host.clone(),
        hypervisor.clone(),
    ]);

    let importance = if is_routine_event(&event_type) {
        Importance::Routine
    } else if outcome != Outcome::Failed && is_trail_event(&event_type, fields) {
        Importance::Trail
    } else {
        Importance::Change
    };

    let moves_state = read_moves_state(&event_type, part.as_ref(), outcome, fields);
    let volume_of_request = read_volume_of_request(payload);
    let failure = read_failure(&event_type, outcome, &exception, &reason);
    let title = build_title(&TitleInput {
        event_type: &event_type,
        family,
        part: part.as_ref(),
        outcome,
        reason: &reason,
        fields,
        resource,
        host: short_host_name(&host),
    });
    let project_id = first_non_empty([
        read_text(
            resource.or(fields),
            &["action_initiator_project", "project_id", "tenant_id"],
        ),
        volume_of_request
            .as_ref()
            .map(|volume| volume.project_id.clone())
            .unwrap_or_default(),
        line.project_id.to_string(),
    ]);
    let user_id = first_non_empty([
        read_text(fields, &["action_initiator_user", "user_id"]),
        volume_of_request
            .as_ref()
            .map(|volume| volume.user_id.clone())
            .unwrap_or_default(),
        line.user_id.to_string(),
    ]);
    let request_id = first_non_empty([
        read_text(fields, &["request_id"]),
        line.request_id.to_string(),
    ]);
    let instance_id = match part.as_ref() {
        Some(part) if part.kind == kind::INSTANCE => part.id.clone(),
        _ => first_non_empty([
            read_text(fields, &["instance_uuid", "instance_id"]),
            read_instance_of_resource(family, resource),
            line.instance_id.to_string(),
        ]),
    };

    Some(OpenStackEvent {
        message_id: read_text(Some(message), &["message_id"]),
        time: read_notification_time(message.get("timestamp")).or(line.line_time),
        status: read_text(fields, &["state", "status"]),
        event_type,
        priority,
        publisher,
        publisher_service,
        publisher_host,
        outcome,
        importance,
        failure,
        part,
        title,
        reason,
        exception,
        project_id,
        user_id,
        request_id,
        instance_id,
        host,
        hypervisor,
        moves_state,
    })
}

#[cfg(test)]
mod tests;
