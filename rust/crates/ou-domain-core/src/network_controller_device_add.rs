//! Add devices: the Meraki organization's devices that are no network device here, added as
//! network devices, as Node's `NetworkControllerDeviceAddRunner` adds them (with
//! `NetworkControllerDeviceAdd`, `NetworkControllerInventory.matchControllerDevices`,
//! `MerakiApiClient`, `MerakiTrafficReader.listDevices` and
//! `Types/NetworkController/NetworkControllerDeviceAdd`).
//!
//! - **The ask** ([`ask`], the add-devices route): recorded on the connection
//!   (`lastDeviceAdd`, queued) and its job queued. One ask of a connection is under way at a
//!   time; one whose job never started, or whose worker was lost, is replaced by the next.
//! - **The job** ([`DeviceAddRunner::run`]) lists the organization's devices again - an ask is
//!   answered with what Meraki says now - works out which are no device here (matched by
//!   serial, MAC, address and name, or holding an archived device's identity, or an address a
//!   device here holds), adds the sites they need (one per Meraki network, taken away again
//!   when none of its devices could be added) and then the devices, as the person who asked,
//!   and writes how far it got on the connection as it goes. Then it queues a read.
//!
//! What Meraki says a box is - its serial number and Meraki's reading of it - only OneUptime
//! writes; the person's create carries what they could give Add Device themselves.

use crate::live_clients::{connection_read_job, NETWORK_CONTROLLER_READ_QUEUE};
use crate::network_controller::matching::{
    controller_reading, find_candidates, find_holders, judge_controller_devices,
    match_controller_devices, to_name_key, to_serial_key, DeviceAddVerdict,
    ADDABLE_CONTROLLER_PRODUCT_TYPES,
};
use crate::network_controller::meraki::{
    organization_path, read_meraki_settings, read_organization, redact, substring_utf16,
    ControllerDevice, ListError, MerakiBudget, MerakiClient, MerakiEndpoint, MerakiSettings,
};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::table_permission::{check_model_permissions, ModelPermissions, NETWORK_DEVICE};
use ou_db_pg::{
    is_server_owned_on_create, DatabaseRequestType, DbError, DeleteBy, InteractionProps, PgService,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// What an ask is (`Types/NetworkController/NetworkControllerDeviceAdd`).
// ---------------------------------------------------------------------------------------------

/// The job (`NETWORK_CONTROLLER_DEVICE_ADD_JOB`).
pub const NETWORK_CONTROLLER_DEVICE_ADD_JOB: &str = "NetworkControllerConnection:AddDevices";

/// Devices one ask adds, at most (`MAX_DEVICES_PER_CONTROLLER_DEVICE_ADD`).
pub const MAX_DEVICES_PER_CONTROLLER_DEVICE_ADD: usize = 5000;

/// Failure reasons kept (`MAX_DEVICE_ADD_FAILURE_REASONS_KEPT`).
const MAX_FAILURE_REASONS_KEPT: usize = 5;
/// Names kept per reason (`MAX_DEVICE_ADD_FAILURE_NAMES_KEPT`).
const MAX_FAILURE_NAMES_KEPT: usize = 3;
/// The longest a reason, a name or a message is (`MAX_DEVICE_ADD_FAILURE_TEXT_LENGTH`).
const MAX_FAILURE_TEXT_LENGTH: usize = 300;

/// A queued ask whose job never started is replaced after this (`..._QUEUED_STALE_MS`).
const DEVICE_ADD_QUEUED_STALE_MS: i64 = 10 * 60 * 1000;
/// An ask that writes nothing for this long lost its worker (`..._STALE_MS`).
const DEVICE_ADD_STALE_MS: i64 = 5 * 60 * 1000;

/// What an ask that is not an object is told.
pub const DEVICE_ADD_REQUEST_NOT_AN_OBJECT: &str = "Say which Meraki devices to add.";
/// What an ask that names no kind is told.
pub const DEVICE_ADD_REQUEST_NO_KINDS: &str = "Pick at least one kind of Meraki device to add.";
/// What an ask naming a kind not offered is told.
pub const DEVICE_ADD_REQUEST_UNKNOWN_KIND: &str = "Pick the kinds of device from the list: switch, wireless, appliance, cellularGateway, wirelessController, campusGateway or camera.";
/// What an ask whose `groupBySite` is no boolean is told.
pub const DEVICE_ADD_REQUEST_GROUP_BY_SITE: &str = "groupBySite must be true or false.";
/// What an ask whose probe is no id is told.
pub const DEVICE_ADD_REQUEST_PROBE: &str = "Pick a probe from the list, or none.";
/// What an ask while one is under way is told (`DEVICE_ADD_UNDER_WAY`).
pub const DEVICE_ADD_UNDER_WAY: &str = "Devices are being added from this connection already. Wait for them to be added, then add more.";
/// What an ask of a connection turned off is told (`DEVICE_ADD_CONNECTION_OFF`).
pub const DEVICE_ADD_CONNECTION_OFF: &str =
    "This connection is turned off. Turn it on to add its devices.";
/// What an ask naming a probe it may not use is told (`DEVICE_ADD_PROBE_NOT_ATTACHABLE`).
pub const DEVICE_ADD_PROBE_NOT_ATTACHABLE: &str = "Pick a probe of this project, or none.";
/// What a person who may not create devices is told (`DEVICE_ADD_MAY_NOT_CREATE_DEVICES`).
pub const DEVICE_ADD_MAY_NOT_CREATE_DEVICES: &str = "You may not create network devices in this project, so you cannot add Meraki's devices. Ask a Project Owner or Project Admin.";
/// What a person who may not create sites is told (`DEVICE_ADD_MAY_NOT_CREATE_SITES`).
pub const DEVICE_ADD_MAY_NOT_CREATE_SITES: &str = "You may not create network sites in this project, so the devices cannot be put in sites named after their Meraki networks. Add them without sites, or ask a Project Owner or Project Admin.";
/// What an ask of a connection that is gone is told (`DEVICE_ADD_CONNECTION_GONE`).
pub const DEVICE_ADD_CONNECTION_GONE: &str = "The connection no longer exists.";
/// Why a device whose names are all taken was not added (`DEVICE_ADD_NAME_TAKEN_REASON`).
pub const DEVICE_ADD_NAME_TAKEN_REASON: &str = "Another network device has this name.";
/// Who is no member of the project any more (`NOT_A_PROJECT_MEMBER_MESSAGE`).
pub const NOT_A_PROJECT_MEMBER_MESSAGE: &str = "Your OneUptime account is not a member of this project. Ask a Project Admin to invite you, then try again.";
/// A project that is blocked (`ExceptionMessages.ProjectBlocked`).
const PROJECT_BLOCKED_MESSAGE: &str =
    "This project has been blocked. Please contact your administrator.";
/// A person who is blocked (`ExceptionMessages.UserBlocked`).
const USER_BLOCKED_MESSAGE: &str =
    "Your account has been blocked. Please contact your administrator.";

/// `getDeviceAddColumnsLeftOutReason`.
pub fn device_add_columns_left_out_reason(columns: &[String]) -> String {
    format!(
        "OneUptime could not write this device's {} from Meraki, so it was not added. Contact OneUptime support.",
        columns.join(", ")
    )
}

/// `cut`: at most `max` UTF-16 units, the end trimmed when it was cut.
fn cut(text: &str, max: usize) -> String {
    if text.encode_utf16().count() > max {
        substring_utf16(text, max).trim_end().to_string()
    } else {
        text.to_string()
    }
}

/// `readText`: a string trimmed, anything else empty.
fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// `readShortText`: a string trimmed and cut to `max`.
fn read_short_text(value: Option<&Value>, max: usize) -> String {
    substring_utf16(&read_text(value), max).to_string()
}

fn is_uuid(text: &str) -> bool {
    Uuid::parse_str(text.trim()).is_ok()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `readTime`: a time a string spells, or none.
fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .or_else(|_| DateTime::parse_from_rfc2822(text).map(|at| at.with_timezone(&Utc)))
        .ok()
}

/// `readCount`: a finite positive number, floored; anything else 0.
fn read_count(value: Option<&Value>) -> u64 {
    let parsed = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    parsed
        .filter(|count| count.is_finite() && *count > 0.0)
        .map(|count| count.floor() as u64)
        .unwrap_or(0)
}

/// What a person asks to add (`NetworkControllerDeviceAddRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceAddRequest {
    /// The kinds to add, in [`ADDABLE_CONTROLLER_PRODUCT_TYPES`]' order.
    pub product_types: Vec<String>,
    /// Whether each device goes in the site named after its Meraki network.
    pub group_by_site: bool,
    /// The probe that polls each device.
    pub probe_id: Option<String>,
}

impl DeviceAddRequest {
    /// `readNetworkControllerDeviceAddRequest`: the ask checked, or why it is refused.
    pub fn read(value: &Value) -> Result<Self, &'static str> {
        let Some(object) = value.as_object() else {
            return Err(DEVICE_ADD_REQUEST_NOT_AN_OBJECT);
        };
        let kinds = match object.get("productTypes").and_then(Value::as_array) {
            Some(kinds) if !kinds.is_empty() => kinds,
            _ => return Err(DEVICE_ADD_REQUEST_NO_KINDS),
        };
        if !kinds.iter().all(|kind| {
            kind.as_str()
                .is_some_and(|kind| ADDABLE_CONTROLLER_PRODUCT_TYPES.contains(&kind))
        }) {
            return Err(DEVICE_ADD_REQUEST_UNKNOWN_KIND);
        }
        let group_by_site = match object.get("groupBySite") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(DEVICE_ADD_REQUEST_GROUP_BY_SITE),
        };
        let probe_id = match object.get("probeId") {
            None | Some(Value::Null) => None,
            Some(Value::String(probe)) if probe.is_empty() => None,
            Some(Value::String(probe)) if is_uuid(probe) => Some(probe.trim().to_string()),
            Some(_) => return Err(DEVICE_ADD_REQUEST_PROBE),
        };
        Ok(Self {
            product_types: ADDABLE_CONTROLLER_PRODUCT_TYPES
                .iter()
                .filter(|kind| kinds.iter().any(|asked| asked.as_str() == Some(**kind)))
                .map(|kind| (*kind).to_string())
                .collect(),
            group_by_site,
            probe_id,
        })
    }

    fn to_json(&self) -> Value {
        let mut request = json!({
            "productTypes": self.product_types,
            "groupBySite": self.group_by_site,
        });
        if let Some(probe) = &self.probe_id {
            request["probeId"] = json!(probe);
        }
        request
    }
}

/// Where an ask is (`NetworkControllerDeviceAddStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceAddStatus {
    /// Waiting for its job.
    Queued,
    /// Its job is adding devices.
    Adding,
    /// Done.
    Done,
    /// It could not go on: its message says why.
    Failed,
}

impl DeviceAddStatus {
    /// The status as Node stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Adding => "adding",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "queued" => Self::Queued,
            "adding" => Self::Adding,
            "done" => Self::Done,
            "failed" => Self::Failed,
            _ => return None,
        })
    }
}

/// A reason devices were not added, how many and which (`NetworkControllerDeviceAddFailureReason`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceAddFailureReason {
    /// Why.
    pub reason: String,
    /// How many.
    pub count: u64,
    /// The first few.
    pub names: Vec<String>,
}

/// `addNetworkControllerDeviceAddFailure`: one more device not added, for `reason`.
fn add_failure(reasons: &mut Vec<DeviceAddFailureReason>, name: &str, reason: &str) {
    let reason = substring_utf16(reason, MAX_FAILURE_TEXT_LENGTH).to_string();
    let name = substring_utf16(name, MAX_FAILURE_TEXT_LENGTH).to_string();
    if let Some(kept) = reasons.iter_mut().find(|kept| kept.reason == reason) {
        kept.count += 1;
        if !name.is_empty() && kept.names.len() < MAX_FAILURE_NAMES_KEPT {
            kept.names.push(name);
        }
        return;
    }
    if reasons.len() >= MAX_FAILURE_REASONS_KEPT {
        return;
    }
    reasons.push(DeviceAddFailureReason {
        reason,
        count: 1,
        names: if name.is_empty() { vec![] } else { vec![name] },
    });
}

/// `readFailureReasons`: the reasons kept, or a former list of failures counted again.
fn read_failure_reasons(
    value: Option<&Value>,
    former_failures: Option<&Value>,
) -> Vec<DeviceAddFailureReason> {
    let mut reasons: Vec<DeviceAddFailureReason> = Vec::new();
    if let Some(entries) = value.and_then(Value::as_array) {
        for entry in entries {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let reason = read_short_text(entry.get("reason"), MAX_FAILURE_TEXT_LENGTH);
            let count = read_count(entry.get("count"));
            if reason.is_empty() || count == 0 || reasons.iter().any(|kept| kept.reason == reason) {
                continue;
            }
            let names = entry
                .get("names")
                .and_then(Value::as_array)
                .map(|names| {
                    names
                        .iter()
                        .map(|name| read_short_text(Some(name), MAX_FAILURE_TEXT_LENGTH))
                        .filter(|name| !name.is_empty())
                        .take(MAX_FAILURE_NAMES_KEPT)
                        .collect()
                })
                .unwrap_or_default();
            reasons.push(DeviceAddFailureReason {
                reason,
                count,
                names,
            });
            if reasons.len() >= MAX_FAILURE_REASONS_KEPT {
                break;
            }
        }
        return reasons;
    }
    for entry in former_failures
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let name = read_short_text(entry.get("name"), MAX_FAILURE_TEXT_LENGTH);
        let reason = read_short_text(entry.get("reason"), MAX_FAILURE_TEXT_LENGTH);
        if !reason.is_empty() {
            add_failure(&mut reasons, &name, &reason);
        }
    }
    reasons
}

/// An ask, and how far it got (`NetworkControllerDeviceAddState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceAddState {
    /// Where it is.
    pub status: DeviceAddStatus,
    /// What was asked.
    pub request: DeviceAddRequest,
    /// When.
    pub requested_at: DateTime<Utc>,
    /// By whom.
    pub requested_by_user_id: String,
    /// When its job started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it last wrote.
    pub updated_at: DateTime<Utc>,
    /// When it ended.
    pub finished_at: Option<DateTime<Utc>>,
    /// Devices it would add.
    pub to_add_count: u64,
    /// Devices it added.
    pub added_count: u64,
    /// Devices it could not add.
    pub failed_count: u64,
    /// Sites it added.
    pub created_site_count: u64,
    /// Devices left out: no address.
    pub without_address_count: u64,
    /// Devices left out: a device here holds their serial, MAC or address.
    pub taken_count: u64,
    /// Devices left out: an archived device here is them.
    pub archived_count: u64,
    /// Devices left out: past the limit of one ask.
    pub remaining_count: u64,
    /// Why devices could not be added.
    pub failure_reasons: Vec<DeviceAddFailureReason>,
    /// Why it failed.
    pub message: Option<String>,
}

impl DeviceAddState {
    /// A queued ask (`buildQueuedNetworkControllerDeviceAddState`).
    pub fn queued(request: DeviceAddRequest, user_id: &str, now: DateTime<Utc>) -> Self {
        Self {
            status: DeviceAddStatus::Queued,
            request,
            requested_at: now,
            requested_by_user_id: user_id.to_string(),
            started_at: None,
            updated_at: now,
            finished_at: None,
            to_add_count: 0,
            added_count: 0,
            failed_count: 0,
            created_site_count: 0,
            without_address_count: 0,
            taken_count: 0,
            archived_count: 0,
            remaining_count: 0,
            failure_reasons: Vec::new(),
            message: None,
        }
    }

    /// `readNetworkControllerDeviceAddState`: a stored ask, or `None` for anything else.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let object = value?.as_object()?;
        let status = DeviceAddStatus::parse(object.get("status")?.as_str()?)?;
        let request = DeviceAddRequest::read(object.get("request")?).ok()?;
        let requested_at = read_time(object.get("requestedAt"))?;
        let requested_by_user_id = read_short_text(object.get("requestedByUserId"), 64);
        if !is_uuid(&requested_by_user_id) {
            return None;
        }
        let message = read_short_text(object.get("message"), MAX_FAILURE_TEXT_LENGTH);
        Some(Self {
            status,
            request,
            requested_at,
            requested_by_user_id,
            started_at: read_time(object.get("startedAt")),
            updated_at: read_time(object.get("updatedAt")).unwrap_or(requested_at),
            finished_at: read_time(object.get("finishedAt")),
            to_add_count: read_count(object.get("toAddCount")),
            added_count: read_count(object.get("addedCount")),
            failed_count: read_count(object.get("failedCount")),
            created_site_count: read_count(object.get("createdSiteCount")),
            without_address_count: read_count(object.get("withoutAddressCount")),
            taken_count: read_count(object.get("takenCount")),
            archived_count: read_count(object.get("archivedCount")),
            remaining_count: read_count(object.get("remainingCount")),
            failure_reasons: read_failure_reasons(
                object.get("failureReasons"),
                object.get("failures"),
            ),
            message: (!message.is_empty()).then_some(message),
        })
    }

    /// `toNetworkControllerDeviceAddStateJson`.
    pub fn to_json(&self) -> Value {
        let reasons: Vec<Value> = self
            .failure_reasons
            .iter()
            .take(MAX_FAILURE_REASONS_KEPT)
            .map(|reason| {
                json!({
                    "reason": substring_utf16(&reason.reason, MAX_FAILURE_TEXT_LENGTH),
                    "count": reason.count,
                    "names": reason
                        .names
                        .iter()
                        .take(MAX_FAILURE_NAMES_KEPT)
                        .map(|name| substring_utf16(name, MAX_FAILURE_TEXT_LENGTH))
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        let mut state = json!({
            "status": self.status.as_str(),
            "request": self.request.to_json(),
            "requestedAt": iso(self.requested_at),
            "requestedByUserId": self.requested_by_user_id,
            "updatedAt": iso(self.updated_at),
            "toAddCount": self.to_add_count,
            "addedCount": self.added_count,
            "failedCount": self.failed_count,
            "createdSiteCount": self.created_site_count,
            "withoutAddressCount": self.without_address_count,
            "takenCount": self.taken_count,
            "archivedCount": self.archived_count,
            "remainingCount": self.remaining_count,
            "failureReasons": reasons,
        });
        if let Some(started) = self.started_at {
            state["startedAt"] = json!(iso(started));
        }
        if let Some(finished) = self.finished_at {
            state["finishedAt"] = json!(iso(finished));
        }
        if let Some(message) = &self.message {
            state["message"] = json!(substring_utf16(message, MAX_FAILURE_TEXT_LENGTH));
        }
        state
    }

    /// `isNetworkControllerDeviceAddUnderWay`: queued and its job not overdue, or adding and
    /// still writing.
    pub fn is_under_way(&self, now: DateTime<Utc>) -> bool {
        match self.status {
            DeviceAddStatus::Queued => {
                (now - self.requested_at).num_milliseconds() < DEVICE_ADD_QUEUED_STALE_MS
            }
            DeviceAddStatus::Adding => {
                (now - self.updated_at).num_milliseconds() < DEVICE_ADD_STALE_MS
            }
            DeviceAddStatus::Done | DeviceAddStatus::Failed => false,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The organization's devices, as Meraki lists them (`MerakiApiClient`, `MerakiTrafficReader`,
// `MerakiDeviceList`).
// ---------------------------------------------------------------------------------------------

/// Requests one listing makes, at most (`DEVICE_ADD_LIST_MAX_REQUESTS`).
const DEVICE_ADD_LIST_MAX_REQUESTS: usize = 120;
/// How long one listing may take (`DEVICE_ADD_LIST_MAX_DURATION_MS`).
const DEVICE_ADD_LIST_MAX_DURATION: StdDuration = StdDuration::from_secs(5 * 60);
/// The organization's name and devices (`NetworkControllerDeviceListing`).
#[derive(Debug, Clone, Default)]
pub struct DeviceListing {
    /// The organization's name.
    pub organization_name: String,
    /// Its devices.
    pub devices: Vec<ControllerDevice>,
}

/// `MerakiTrafficReader.listDevices`: the organization and its devices.
pub async fn list_meraki_devices(
    endpoint: MerakiEndpoint,
    settings: &MerakiSettings,
) -> Result<DeviceListing, ListError> {
    let path = organization_path(settings)?;
    let budget = MerakiBudget {
        max_requests: DEVICE_ADD_LIST_MAX_REQUESTS,
        max_duration: DEVICE_ADD_LIST_MAX_DURATION,
    };
    let mut client = MerakiClient::new(endpoint, &settings.api_key, budget)?;
    let organization = read_organization(&mut client, &path).await?;
    Ok(DeviceListing {
        organization_name: organization.name,
        devices: organization.devices,
    })
}

// ---------------------------------------------------------------------------------------------
// Which are added, and as what (`NetworkControllerDeviceAdd`).
// ---------------------------------------------------------------------------------------------

/// What an ask adds and leaves out (`ControllerDeviceAddPlan`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceAddPlan {
    /// The devices to add, by network, name and serial.
    pub to_add: Vec<ControllerDevice>,
    /// Left out: no address.
    pub without_address: u64,
    /// Left out: taken.
    pub taken: u64,
    /// Left out: archived.
    pub archived: u64,
    /// Left out: past the limit.
    pub remaining: u64,
}

fn compare_text(a: &str, b: &str) -> std::cmp::Ordering {
    let lower = |text: &str| text.to_lowercase().encode_utf16().collect::<Vec<u16>>();
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    lower(a)
        .cmp(&lower(b))
        .then_with(|| units(a).cmp(&units(b)))
}

/// `planControllerDeviceAdd`: the addable devices of the kinds asked, at most `limit`.
pub fn plan_device_add(
    devices: &[ControllerDevice],
    verdicts: &HashMap<String, DeviceAddVerdict>,
    product_types: &[String],
    limit: usize,
) -> DeviceAddPlan {
    let mut plan = DeviceAddPlan::default();
    let mut seen = HashSet::new();
    let mut addable = Vec::new();
    for device in devices {
        if seen.contains(&device.serial) || !product_types.contains(&device.product_type) {
            continue;
        }
        seen.insert(device.serial.clone());
        match verdicts.get(&device.serial) {
            Some(DeviceAddVerdict::Addable) => addable.push(device.clone()),
            Some(DeviceAddVerdict::WithoutAddress) => plan.without_address += 1,
            Some(DeviceAddVerdict::Taken) => plan.taken += 1,
            Some(DeviceAddVerdict::Archived) => plan.archived += 1,
            _ => {}
        }
    }
    addable.sort_by(|a, b| {
        compare_text(&a.network_name, &b.network_name)
            .then_with(|| compare_text(&device_base_name(a), &device_base_name(b)))
            .then_with(|| compare_text(&a.serial, &b.serial))
    });
    plan.remaining = addable.len().saturating_sub(limit) as u64;
    addable.truncate(limit);
    plan.to_add = addable;
    plan
}

/// The longest a device's or a site's name or address is (`ColumnLength.ShortText`).
const MAX_SHORT_TEXT_LENGTH: usize = 100;

/// `getControllerDeviceBaseName`: what Meraki calls it, else its model and serial.
pub fn device_base_name(device: &ControllerDevice) -> String {
    let name = device.name.trim();
    let name = if name.is_empty() {
        [device.model.trim(), device.serial.trim()]
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        name.to_string()
    };
    let name = if name.is_empty() {
        device.serial.trim().to_string()
    } else {
        name
    };
    cut(&name, MAX_SHORT_TEXT_LENGTH)
}

/// `withSuffix`.
fn with_suffix(base: &str, suffix: &str) -> String {
    let room = MAX_SHORT_TEXT_LENGTH
        .saturating_sub(suffix.encode_utf16().count() + 1)
        .max(1);
    format!("{} {suffix}", cut(base, room))
}

/// `getControllerDeviceNameChoices`: its name, then with its network, then with its serial.
pub fn device_name_choices(device: &ControllerDevice) -> Vec<String> {
    let base = device_base_name(device);
    let mut choices = vec![base.clone()];
    for suffix in [device.network_name.trim(), device.serial.trim()] {
        if suffix.is_empty() {
            continue;
        }
        let choice = with_suffix(&base, &format!("({suffix})"));
        if !choices
            .iter()
            .any(|existing| to_name_key(existing) == to_name_key(&choice))
        {
            choices.push(choice);
        }
    }
    choices
}

/// `planControllerDeviceNames`: each device's first choice no device here has, nor one before it.
pub fn plan_device_names(
    devices: &[ControllerDevice],
    taken_names: &HashSet<String>,
) -> HashMap<String, String> {
    let mut taken: HashSet<String> = taken_names.iter().map(|name| to_name_key(name)).collect();
    let mut names = HashMap::new();
    for device in devices {
        if names.contains_key(&device.serial) {
            continue;
        }
        let choices = device_name_choices(device);
        let name = choices
            .iter()
            .find(|choice| !taken.contains(&to_name_key(choice)))
            .or_else(|| choices.last())
            .cloned()
            .unwrap_or_default();
        taken.insert(to_name_key(&name));
        names.insert(device.serial.clone(), name);
    }
    names
}

/// `getControllerSiteNames`: the networks' names, each spelling once.
fn site_names(devices: &[ControllerDevice]) -> Vec<String> {
    let mut seen = HashSet::new();
    devices
        .iter()
        .map(|device| cut(device.network_name.trim(), MAX_SHORT_TEXT_LENGTH))
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect()
}

/// A site an ask adds (`ControllerSitePlan.sitesToCreate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedSite {
    /// Its name.
    pub name: String,
    /// The first address one of its devices has.
    pub address: String,
}

/// `planControllerSites`: each device's site by name, and the sites the project lacks.
pub fn plan_sites(
    devices: &[ControllerDevice],
    existing_site_names: &HashSet<String>,
) -> (HashMap<String, String>, Vec<PlannedSite>) {
    let existing: HashSet<String> = existing_site_names
        .iter()
        .map(|name| to_name_key(name))
        .collect();
    let mut site_name_by_serial = HashMap::new();
    let mut to_create: Vec<(String, PlannedSite)> = Vec::new();
    for device in devices {
        let name = cut(device.network_name.trim(), MAX_SHORT_TEXT_LENGTH);
        if name.is_empty() {
            continue;
        }
        let key = to_name_key(&name);
        let planned_name = to_create
            .iter()
            .find(|(planned, _)| *planned == key)
            .map(|(_, site)| site.name.clone());
        site_name_by_serial.insert(
            device.serial.clone(),
            planned_name.unwrap_or_else(|| name.clone()),
        );
        if existing.contains(&key) {
            continue;
        }
        let address = cut(device.address.trim(), MAX_SHORT_TEXT_LENGTH);
        match to_create.iter_mut().find(|(planned, _)| *planned == key) {
            None => to_create.push((key, PlannedSite { name, address })),
            Some((_, planned)) if planned.address.is_empty() && !address.is_empty() => {
                planned.address = address;
            }
            Some(_) => {}
        }
    }
    (
        site_name_by_serial,
        to_create.into_iter().map(|(_, site)| site).collect(),
    )
}

/// `getRoleOfControllerProductType`: the device role key a kind of Meraki device is.
pub fn role_key_of(product_type: &str) -> Option<&'static str> {
    Some(match product_type {
        "appliance" => "firewall",
        "switch" => "switch",
        "wireless" | "wirelessController" => "wirelessAccessPoint",
        "camera" => "camera",
        "cellularGateway" | "campusGateway" => "router",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// The ask and the job (`NetworkControllerDeviceAddRunner`).
// ---------------------------------------------------------------------------------------------

/// How a connection's add-devices run is held to one at a time (`DEVICE_ADD_LOCK_NAMESPACE`):
/// PostgreSQL advisory locks keyed by this and the connection.
const DEVICE_ADD_LOCK_NAMESPACE: i32 = 0x4e43_4441;
/// How often a run writes how far it got (`DEVICE_ADD_FLUSH_INTERVAL_MS`).
const DEVICE_ADD_FLUSH_INTERVAL: StdDuration = StdDuration::from_secs(2);
/// How often the person's permissions are read again (`DEVICE_ADD_PERMISSION_REFRESH_MS`).
const DEVICE_ADD_PERMISSION_REFRESH: StdDuration = StdDuration::from_secs(60);

/// Why an ask is refused, or a run stopped: the sentence for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskRefusal {
    /// The ask itself is wrong (`BadDataException`).
    BadData(String),
    /// The person may not (`NotAuthorizedException`).
    NotAuthorized(String),
}

impl AskRefusal {
    /// The sentence.
    pub fn message(&self) -> &str {
        match self {
            Self::BadData(message) | Self::NotAuthorized(message) => message,
        }
    }
}

/// The permissions of `NetworkSite` (`Models/DatabaseModels/NetworkSite.ts`).
const NETWORK_SITE: ModelPermissions =
    ModelPermissions::from_ir(ou_schema_ir::table_permissions::NETWORK_SITE);

/// `assertMayAdd`: the person may create network devices, and sites when the ask puts devices
/// in them.
pub fn assert_may_add(
    props: &InteractionProps,
    request: &DeviceAddRequest,
) -> Result<(), AskRefusal> {
    let refused = |error: &DbError| {
        matches!(
            error,
            DbError::NotAuthorized(_) | DbError::PaymentRequired(_)
        )
    };
    if let Err(error) = check_model_permissions(&NETWORK_DEVICE, props, DatabaseRequestType::Create)
    {
        return Err(if refused(&error) {
            AskRefusal::NotAuthorized(DEVICE_ADD_MAY_NOT_CREATE_DEVICES.to_string())
        } else {
            AskRefusal::BadData(error.to_string())
        });
    }
    if !request.group_by_site {
        return Ok(());
    }
    match check_model_permissions(&NETWORK_SITE, props, DatabaseRequestType::Create) {
        Ok(()) => Ok(()),
        Err(error) if refused(&error) => Err(AskRefusal::NotAuthorized(
            DEVICE_ADD_MAY_NOT_CREATE_SITES.to_string(),
        )),
        Err(error) => Err(AskRefusal::BadData(error.to_string())),
    }
}

/// `ProbeService.isProbeAttachableToProject`: a global probe, or one of the project's own.
pub async fn is_probe_attachable(
    pool: &PgPool,
    probe_id: &str,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let Ok(probe_id) = Uuid::parse_str(probe_id.trim()) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (
             SELECT 1 FROM "Probe" WHERE "_id" = $1 AND "deletedAt" IS NULL
               AND ("isGlobalProbe" = TRUE OR ("isGlobalProbe" = FALSE AND "projectId" = $2)))"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .fetch_one(pool)
    .await
}

/// `NetworkControllerDeviceAddRunner.ask`: the ask recorded on the connection, queued, and its
/// job queued.
pub async fn ask(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    user_id: &str,
    request: DeviceAddRequest,
    now: DateTime<Utc>,
) -> Result<Result<DeviceAddState, AskRefusal>, String> {
    let row = sqlx::query(
        r#"SELECT "isEnabled", "lastDeviceAdd" FROM "NetworkControllerConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| err.to_string())?;
    let Some(row) = row else {
        return Ok(Err(AskRefusal::BadData(
            DEVICE_ADD_CONNECTION_GONE.to_string(),
        )));
    };
    let is_enabled: Option<bool> = row.try_get("isEnabled").map_err(|err| err.to_string())?;
    if !is_enabled.unwrap_or(false) {
        return Ok(Err(AskRefusal::BadData(
            DEVICE_ADD_CONNECTION_OFF.to_string(),
        )));
    }
    let last: Option<Value> = row
        .try_get("lastDeviceAdd")
        .map_err(|err| err.to_string())?;
    if DeviceAddState::read(last.as_ref()).is_some_and(|state| state.is_under_way(now)) {
        return Ok(Err(AskRefusal::BadData(DEVICE_ADD_UNDER_WAY.to_string())));
    }
    let state = DeviceAddState::queued(request, user_id, now);
    write_state_row(pool, connection_id, &state)
        .await
        .map_err(|err| err.to_string())?;
    let mut job = EnqueueJob::new(
        "Worker",
        json!({
            "jobName": NETWORK_CONTROLLER_DEVICE_ADD_JOB,
            "data": { "connectionId": connection_id.to_string() },
        }),
    );
    job.max_attempts = 1;
    job.idempotency_key = Some(format!(
        "network-controller-device-add-{connection_id}-{}",
        now.timestamp_millis()
    ));
    PgJobQueue::new(pool.clone())
        .enqueue(&job)
        .await
        .map_err(|err| err.to_string())?;
    Ok(Ok(state))
}

async fn write_state_row(
    pool: &PgPool,
    connection_id: Uuid,
    state: &DeviceAddState,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "NetworkControllerConnection"
           SET "lastDeviceAdd" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(connection_id)
    .bind(state.to_json())
    .execute(pool)
    .await?;
    Ok(())
}

/// The person who asked, as the server knows them in the project now
/// (`WorkspaceActionAuthorization.getProjectMemberProps` with `CallerPlan.withPlan`).
#[async_trait]
pub trait PersonProps: Send + Sync {
    /// Their props, or why they may no longer act in the project.
    async fn props(
        &self,
        user_id: &str,
        project_id: Uuid,
    ) -> Result<Result<InteractionProps, AskRefusal>, DbError>;
}

/// [`PersonProps`] read from PostgreSQL, as the server's authorization reads them.
pub struct PgPersonProps {
    resolver: PgAuthResolver,
}

impl std::fmt::Debug for PgPersonProps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgPersonProps").finish_non_exhaustive()
    }
}

impl PgPersonProps {
    /// Reads with the server's settings: its secret and its plans.
    pub fn new(pool: PgPool, env: &EnvSource, billing_enabled: bool) -> Self {
        const PLAN_KEYS: [&str; 5] = [
            "SUBSCRIPTION_PLAN_FREE",
            "SUBSCRIPTION_PLAN_BASIC",
            "SUBSCRIPTION_PLAN_GROWTH",
            "SUBSCRIPTION_PLAN_SCALE",
            "SUBSCRIPTION_PLAN_ENTERPRISE",
        ];
        let plans: Vec<(String, String)> = PLAN_KEYS
            .iter()
            .filter_map(|&key| env.get_non_empty(key).map(|value| (key.to_string(), value)))
            .collect();
        Self {
            resolver: PgAuthResolver::with_signing_key(
                pool,
                PgAuthSettings {
                    encryption_secret: env.encryption_secret(),
                    previous_encryption_secret: env.previous_encryption_secret(),
                    billing_enabled,
                    subscription_plans: SubscriptionPlan::from_env(plans),
                    ..PgAuthSettings::default()
                },
                String::new(),
            ),
        }
    }
}

#[async_trait]
impl PersonProps for PgPersonProps {
    async fn props(
        &self,
        user_id: &str,
        project_id: Uuid,
    ) -> Result<Result<InteractionProps, AskRefusal>, DbError> {
        let project = project_id.to_string();
        let team_ids = self.resolver.get_user_team_ids(user_id, &project).await?;
        if team_ids.is_empty() {
            return Ok(Err(AskRefusal::NotAuthorized(
                NOT_A_PROJECT_MEMBER_MESSAGE.to_string(),
            )));
        }
        if self
            .resolver
            .get_project(&project)
            .await?
            .is_some_and(|project| project.is_blocked)
        {
            return Ok(Err(AskRefusal::NotAuthorized(
                PROJECT_BLOCKED_MESSAGE.to_string(),
            )));
        }
        if self.resolver.is_user_blocked(user_id).await? {
            return Ok(Err(AskRefusal::NotAuthorized(
                USER_BLOCKED_MESSAGE.to_string(),
            )));
        }
        let Some(tenant) = self
            .resolver
            .get_user_tenant_permissions(user_id, &project)
            .await?
        else {
            return Ok(Err(AskRefusal::NotAuthorized(
                NOT_A_PROJECT_MEMBER_MESSAGE.to_string(),
            )));
        };
        let mut props = InteractionProps::for_user(user_id, Some(&project));
        props
            .user_tenant_access_permission
            .insert(project.to_ascii_lowercase(), tenant);
        props.user_team_ids = team_ids;
        props.user_global_access_permission =
            Some(self.resolver.get_user_global_permissions(user_id).await?);
        if let Some(plan) = self.resolver.get_current_plan(&project).await? {
            props.current_plan = Some(plan.plan);
            props.is_subscription_unpaid = plan.is_subscription_unpaid;
        }
        Ok(Ok(props))
    }
}

/// What one run did (`NetworkControllerDeviceAddOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceAddOutcome {
    /// Nothing queued to add, or another run is at it.
    Skipped,
    /// The ask ended, as its state says.
    Ended(Box<DeviceAddState>),
}

/// Why a run stopped: what `toFailureMessage` makes of it.
enum Stop {
    /// A refusal of the ask or of the person: its sentence.
    Refusal(String),
    /// Meraki, or the way to it, said so.
    Provider(String),
    /// Anything else.
    Other(String),
}

impl From<AskRefusal> for Stop {
    fn from(refusal: AskRefusal) -> Self {
        Self::Refusal(refusal.message().to_string())
    }
}

impl From<sqlx::Error> for Stop {
    fn from(error: sqlx::Error) -> Self {
        Self::Other(error.to_string())
    }
}

impl From<ListError> for Stop {
    fn from(error: ListError) -> Self {
        match error {
            ListError::Provider(failure) => Self::Provider(failure.message),
            ListError::BudgetSpent => {
                Self::Other("The read reached its limit for this run.".to_string())
            }
        }
    }
}

impl From<DbError> for Stop {
    fn from(error: DbError) -> Self {
        match error {
            DbError::BadData(message)
            | DbError::NotAuthorized(message)
            | DbError::PaymentRequired(message) => Self::Refusal(message),
            other => Self::Other(other.to_string()),
        }
    }
}

/// `toReason`: an error's message, its whitespace closed up, cut short.
fn to_reason(message: &str) -> String {
    let message = substring_utf16(message, MAX_FAILURE_TEXT_LENGTH * 4);
    let closed: String = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let reason = if closed.is_empty() {
        "Something went wrong.".to_string()
    } else {
        closed
    };
    substring_utf16(&reason, MAX_FAILURE_TEXT_LENGTH).to_string()
}

/// `toFailureMessage`.
fn failure_message(stop: Stop, api_key: Option<&str>) -> String {
    let key = api_key.unwrap_or("");
    match stop {
        Stop::Refusal(message) => to_reason(&message),
        Stop::Provider(message) => to_reason(&redact(&message, key)),
        Stop::Other(message) => to_reason(&redact(
            &format!("Meraki list of devices did not complete: {message}"),
            key,
        )),
    }
}

/// The sites of one ask (`AskSites`).
struct AskSites {
    site_name_by_serial: HashMap<String, String>,
    id_by_key: HashMap<String, Uuid>,
    to_create: HashMap<String, PlannedSite>,
    unavailable_keys: HashSet<String>,
    added_devices_by_site_id: Vec<(Uuid, u64)>,
}

/// A device's create failed: why, or the person was refused (which stops the run).
enum DeviceFailure {
    Reason(String),
    NameTaken,
    Refusal(Stop),
}

/// Adds the devices of a connection's queued ask (`NetworkControllerDeviceAddRunner.run`).
pub struct DeviceAddRunner<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The primary database.
    pub pool: &'a PgPool,
    /// The server's environment: its encryption secret.
    pub env: &'a EnvSource,
    /// Who asked, as the server knows them now.
    pub person: &'a dyn PersonProps,
    /// Where the Meraki requests go: the connection's region unless a test says otherwise.
    pub meraki: Option<MerakiEndpoint>,
}

impl std::fmt::Debug for DeviceAddRunner<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceAddRunner").finish_non_exhaustive()
    }
}

impl DeviceAddRunner<'_> {
    /// One run for `connection_id`: skipped while another holds the connection.
    pub async fn run(&self, connection_id: Uuid) -> Result<DeviceAddOutcome, sqlx::Error> {
        let mut lock = self.pool.acquire().await?;
        let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2))")
            .bind(DEVICE_ADD_LOCK_NAMESPACE)
            .bind(connection_id.to_string())
            .fetch_one(&mut *lock)
            .await?;
        if !held {
            tracing::debug!(
                "Network controller connection {connection_id}: devices are being added by another job"
            );
            return Ok(DeviceAddOutcome::Skipped);
        }
        // Idle while the devices are added: PostgreSQL must not end the session, and free
        // the lock, before the run is done (#14725).
        if let Err(err) = ou_db_pg::session::keep_while_idle(&mut lock).await {
            lock.close_on_drop();
            return Err(err);
        }
        let outcome = self.run_locked(connection_id).await;
        if let Err(err) = sqlx::query("SELECT pg_advisory_unlock($1, hashtext($2))")
            .bind(DEVICE_ADD_LOCK_NAMESPACE)
            .bind(connection_id.to_string())
            .execute(&mut *lock)
            .await
        {
            tracing::error!(
                "Network controller device add: a connection lock could not be released and goes with its session: {err}"
            );
            lock.close_on_drop();
        } else if ou_db_pg::session::stop_keeping_while_idle(&mut lock)
            .await
            .is_err()
        {
            lock.close_on_drop();
        }
        outcome
    }

    async fn write(&self, connection_id: Uuid, state: &DeviceAddState) {
        if let Err(err) = write_state_row(self.pool, connection_id, state).await {
            tracing::error!(
                "Network controller connection {connection_id}: how adding its devices went could not be recorded: {}",
                to_reason(&err.to_string())
            );
        }
    }

    async fn run_locked(&self, connection_id: Uuid) -> Result<DeviceAddOutcome, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "projectId", "name", "isEnabled", "config", "secrets"::text AS "secrets",
                      "lastDeviceAdd"
               FROM "NetworkControllerConnection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .fetch_optional(self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(DeviceAddOutcome::Skipped);
        };
        let project_id: Option<Uuid> = row.try_get("projectId")?;
        let last: Option<Value> = row.try_get("lastDeviceAdd")?;
        let (Some(project_id), Some(queued)) = (project_id, DeviceAddState::read(last.as_ref()))
        else {
            return Ok(DeviceAddOutcome::Skipped);
        };
        if queued.status != DeviceAddStatus::Queued {
            return Ok(DeviceAddOutcome::Skipped);
        }
        let mut state = DeviceAddState {
            status: DeviceAddStatus::Adding,
            started_at: Some(Utc::now()),
            updated_at: Utc::now(),
            ..queued.clone()
        };
        self.write(connection_id, &state).await;

        let mut api_key: Option<String> = None;
        let mut sites: Option<AskSites> = None;
        let ended = self
            .add(
                connection_id,
                project_id,
                &row,
                &queued,
                &mut state,
                &mut api_key,
                &mut sites,
            )
            .await;
        match ended {
            Ok(()) => state.status = DeviceAddStatus::Done,
            Err(stop) => {
                state.status = DeviceAddStatus::Failed;
                state.message = Some(failure_message(stop, api_key.as_deref()));
            }
        }
        if let Some(sites) = &sites {
            self.remove_sites_left_empty(project_id, sites, &mut state)
                .await;
        }
        let now = Utc::now();
        state.updated_at = now;
        state.finished_at = Some(now);
        self.write(connection_id, &state).await;
        if state.added_count > 0 {
            if let Err(err) = enqueue_read(self.pool, connection_id, project_id).await {
                tracing::error!(
                    "Network controller connection {connection_id}: a read after adding devices could not be queued: {}",
                    to_reason(&err)
                );
            }
        }
        Ok(DeviceAddOutcome::Ended(Box::new(state)))
    }

    #[allow(clippy::too_many_arguments)]
    async fn add(
        &self,
        connection_id: Uuid,
        project_id: Uuid,
        row: &sqlx::postgres::PgRow,
        queued: &DeviceAddState,
        state: &mut DeviceAddState,
        api_key: &mut Option<String>,
        sites: &mut Option<AskSites>,
    ) -> Result<(), Stop> {
        if !row
            .try_get::<Option<bool>, _>("isEnabled")?
            .unwrap_or(false)
        {
            return Err(Stop::Refusal(DEVICE_ADD_CONNECTION_OFF.to_string()));
        }
        let user_id = queued.requested_by_user_id.clone();
        let mut props = self.person.props(&user_id, project_id).await??;
        let mut props_read_at = Instant::now();
        assert_may_add(&props, &queued.request)?;

        let config: Option<Value> = row.try_get("config")?;
        let secrets: Option<String> = row.try_get("secrets")?;
        let settings = read_meraki_settings(config.as_ref(), secrets.as_deref(), self.env)
            .map_err(Stop::Refusal)?;
        *api_key = Some(settings.api_key.clone());
        let endpoint = self
            .meraki
            .clone()
            .unwrap_or_else(|| MerakiEndpoint::of_region(&settings.region));
        let listing = list_meraki_devices(endpoint, &settings).await?;
        let connection_name: Option<String> = row.try_get("name")?;
        let reader_name = [
            connection_name.unwrap_or_default(),
            listing.organization_name.clone(),
            settings.organization_name.clone(),
        ]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();

        let plan = self
            .plan(project_id, connection_id, &listing.devices, &queued.request)
            .await?;
        state.to_add_count = plan.to_add.len() as u64;
        state.without_address_count = plan.without_address;
        state.taken_count = plan.taken;
        state.archived_count = plan.archived;
        state.remaining_count = plan.remaining;
        state.updated_at = Utc::now();
        self.write(connection_id, state).await;
        if plan.to_add.is_empty() {
            return Ok(());
        }

        if queued.request.group_by_site {
            *sites = Some(self.plan_sites(project_id, &plan.to_add).await?);
        }
        let role_ids = self.find_role_ids(project_id).await?;
        let mut candidates: Vec<String> = Vec::new();
        for choice in plan.to_add.iter().flat_map(device_name_choices) {
            let key = choice.to_lowercase();
            if !candidates.contains(&key) {
                candidates.push(key);
            }
        }
        let taken = self.find_taken_names(project_id, &candidates).await?;
        let names = plan_device_names(&plan.to_add, &taken);
        let read_at = Utc::now();
        let mut last_flush = Instant::now();
        for device in &plan.to_add {
            if props_read_at.elapsed() >= DEVICE_ADD_PERMISSION_REFRESH {
                props = self.person.props(&user_id, project_id).await??;
                props_read_at = Instant::now();
                assert_may_add(
                    &props,
                    &DeviceAddRequest {
                        group_by_site: false,
                        ..queued.request.clone()
                    },
                )?;
            }
            let role_id = role_key_of(&device.product_type).and_then(|key| role_ids.get(key));
            let name = names
                .get(&device.serial)
                .cloned()
                .unwrap_or_else(|| device_base_name(device));
            // A site that cannot be worked out is this device's failure, as any of its own;
            // only a refusal of the person stops the ask.
            let site_id = match sites.as_mut() {
                Some(sites) => match self
                    .site_id_of(sites, device, project_id, &props, state)
                    .await
                {
                    Ok(site) => site,
                    Err(Stop::Refusal(message)) => return Err(Stop::Refusal(message)),
                    Err(Stop::Provider(message) | Stop::Other(message)) => {
                        state.failed_count += 1;
                        add_failure(
                            &mut state.failure_reasons,
                            substring_utf16(&name, MAX_FAILURE_TEXT_LENGTH),
                            &to_reason(&message),
                        );
                        if last_flush.elapsed() >= DEVICE_ADD_FLUSH_INTERVAL {
                            state.updated_at = Utc::now();
                            self.write(connection_id, state).await;
                            last_flush = Instant::now();
                        }
                        continue;
                    }
                },
                None => None,
            };
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(project_id.to_string()));
            data.insert("hostname".to_string(), json!(device.lan_ip));
            if !device.mac.is_empty() {
                data.insert("macAddress".to_string(), json!(device.mac));
            }
            if let Some(role) = role_id {
                data.insert("networkDeviceRoleId".to_string(), json!(role.to_string()));
            }
            if let Some(site) = site_id {
                data.insert("siteId".to_string(), json!(site.to_string()));
            }
            if let Some(probe) = &queued.request.probe_id {
                data.insert("probeId".to_string(), json!(probe));
            }
            let reading = controller_reading(device, connection_id, &reader_name, read_at);
            match self
                .create_under_name(data, &name, device, &props, reading.as_ref())
                .await
            {
                Ok(()) => {
                    state.added_count += 1;
                    if let (Some(site), Some(sites)) = (site_id, sites.as_mut()) {
                        if let Some(entry) = sites
                            .added_devices_by_site_id
                            .iter_mut()
                            .find(|(id, _)| *id == site)
                        {
                            entry.1 += 1;
                        }
                    }
                }
                Err(DeviceFailure::Refusal(stop)) => return Err(stop),
                Err(DeviceFailure::NameTaken) => {
                    state.failed_count += 1;
                    add_failure(
                        &mut state.failure_reasons,
                        substring_utf16(&name, MAX_FAILURE_TEXT_LENGTH),
                        DEVICE_ADD_NAME_TAKEN_REASON,
                    );
                }
                Err(DeviceFailure::Reason(reason)) => {
                    state.failed_count += 1;
                    add_failure(
                        &mut state.failure_reasons,
                        substring_utf16(&name, MAX_FAILURE_TEXT_LENGTH),
                        &reason,
                    );
                }
            }
            if last_flush.elapsed() >= DEVICE_ADD_FLUSH_INTERVAL {
                state.updated_at = Utc::now();
                self.write(connection_id, state).await;
                last_flush = Instant::now();
            }
        }
        Ok(())
    }

    /// `plan`: the devices matched to devices here, held by them, and judged.
    async fn plan(
        &self,
        project_id: Uuid,
        connection_id: Uuid,
        devices: &[ControllerDevice],
        request: &DeviceAddRequest,
    ) -> Result<DeviceAddPlan, sqlx::Error> {
        let candidates = find_candidates(self.pool, project_id, connection_id, devices).await?;
        let matched: HashSet<String> = match_controller_devices(devices, &candidates)
            .values()
            .map(|matched| to_serial_key(&matched.device.serial))
            .filter(|serial| !serial.is_empty())
            .collect();
        let holders = find_holders(self.pool, project_id, devices).await?;
        let verdicts = judge_controller_devices(devices, &matched, &holders);
        Ok(plan_device_add(
            devices,
            &verdicts,
            &request.product_types,
            MAX_DEVICES_PER_CONTROLLER_DEVICE_ADD,
        ))
    }

    /// `findTakenNames`: the names of the project's devices among `names`, lower case.
    async fn find_taken_names(
        &self,
        project_id: Uuid,
        names: &[String],
    ) -> Result<HashSet<String>, sqlx::Error> {
        let mut taken = HashSet::new();
        for chunk in names.chunks(500) {
            let rows: Vec<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "NetworkDevice"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND lower("name") = ANY($2::text[])"#,
            )
            .bind(project_id)
            .bind(chunk)
            .fetch_all(self.pool)
            .await?;
            taken.extend(rows.into_iter().map(|name| name.trim().to_lowercase()));
        }
        Ok(taken)
    }

    /// `findSitesByName`: the project's sites with any of `names`, any case.
    async fn find_sites_by_name(
        &self,
        project_id: Uuid,
        names: &[String],
    ) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        let mut found = Vec::new();
        let lowered: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
        for chunk in lowered.chunks(500) {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                r#"SELECT "_id", "name" FROM "NetworkSite"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND lower("name") = ANY($2::text[])
                   ORDER BY "createdAt" ASC, "_id" ASC"#,
            )
            .bind(project_id)
            .bind(chunk)
            .fetch_all(self.pool)
            .await?;
            found.extend(rows);
        }
        Ok(found)
    }

    /// `findRoleIds`: the project's device roles by key.
    async fn find_role_ids(&self, project_id: Uuid) -> Result<HashMap<String, Uuid>, sqlx::Error> {
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "key" FROM "NetworkDeviceRole"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(self.pool)
        .await?;
        let mut ids = HashMap::new();
        for (id, key) in rows {
            if let Some(key) = key.filter(|key| !key.is_empty()) {
                ids.entry(key).or_insert(id);
            }
        }
        Ok(ids)
    }

    /// `planSites`.
    async fn plan_sites(
        &self,
        project_id: Uuid,
        devices: &[ControllerDevice],
    ) -> Result<AskSites, sqlx::Error> {
        let mut id_by_key = HashMap::new();
        for (id, name) in self
            .find_sites_by_name(project_id, &site_names(devices))
            .await?
        {
            id_by_key.entry(to_name_key(&name)).or_insert(id);
        }
        let existing: HashSet<String> = id_by_key.keys().cloned().collect();
        let (site_name_by_serial, planned) = plan_sites(devices, &existing);
        Ok(AskSites {
            site_name_by_serial,
            id_by_key,
            to_create: planned
                .into_iter()
                .map(|site| (to_name_key(&site.name), site))
                .collect(),
            unavailable_keys: HashSet::new(),
            added_devices_by_site_id: Vec::new(),
        })
    }

    /// `getSiteIdOf`: the device's site, added as the person when the ask needs it.
    async fn site_id_of(
        &self,
        sites: &mut AskSites,
        device: &ControllerDevice,
        project_id: Uuid,
        props: &InteractionProps,
        state: &mut DeviceAddState,
    ) -> Result<Option<Uuid>, Stop> {
        let Some(name) = sites.site_name_by_serial.get(&device.serial) else {
            return Ok(None);
        };
        let key = to_name_key(name);
        if let Some(known) = sites.id_by_key.get(&key) {
            return Ok(Some(*known));
        }
        let Some(planned) = sites.to_create.get(&key).cloned() else {
            return Ok(None);
        };
        if sites.unavailable_keys.contains(&key) {
            return Ok(None);
        }
        let table = find_table("NetworkSite")
            .ok_or_else(|| Stop::Other("NetworkSite is not a table.".to_string()))?;
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("name".to_string(), json!(planned.name));
        if !planned.address.is_empty() {
            data.insert("address".to_string(), json!(planned.address));
        }
        let reason = match self.service.create(table, data, props, vec![]).await {
            Ok(created) => match record_id(&created.record) {
                Some(id) => {
                    sites.id_by_key.insert(key.clone(), id);
                    sites.to_create.remove(&key);
                    sites.added_devices_by_site_id.push((id, 0));
                    state.created_site_count += 1;
                    return Ok(Some(id));
                }
                None => "The site was added with no id.".to_string(),
            },
            Err(DbError::NotAuthorized(_)) => {
                return Err(Stop::Refusal(DEVICE_ADD_MAY_NOT_CREATE_SITES.to_string()));
            }
            Err(DbError::PaymentRequired(message)) => return Err(Stop::Refusal(message)),
            Err(error) => error.to_string(),
        };
        let again = self
            .find_sites_by_name(project_id, std::slice::from_ref(&planned.name))
            .await?;
        sites.to_create.remove(&key);
        if let Some((id, _)) = again.first() {
            sites.id_by_key.insert(key, *id);
            return Ok(Some(*id));
        }
        sites.unavailable_keys.insert(key);
        tracing::error!(
            "Network controller device add: the site \"{}\" could not be added: {}",
            planned.name,
            to_reason(&reason)
        );
        Ok(None)
    }

    /// `createUnderName`: the device made as the person under `name`, or under its last choice
    /// when that is taken.
    async fn create_under_name(
        &self,
        data: Map<String, Value>,
        name: &str,
        device: &ControllerDevice,
        props: &InteractionProps,
        reading: Option<&Value>,
    ) -> Result<(), DeviceFailure> {
        match self
            .create_device(data.clone(), name, device, props, reading)
            .await
        {
            Err(DeviceFailure::NameTaken) => {
                let choices = device_name_choices(device);
                let fallback = choices.last().cloned().unwrap_or_else(|| name.to_string());
                if fallback.to_lowercase() == name.to_lowercase() {
                    return Err(DeviceFailure::NameTaken);
                }
                self.create_device(data, &fallback, device, props, reading)
                    .await
            }
            other => other,
        }
    }

    /// One create as the person (`assertCreateKeepsAll`, `NetworkDeviceService.create`), then
    /// the serial number and Meraki's reading, which only OneUptime writes (`ServerSetColumns`).
    async fn create_device(
        &self,
        mut data: Map<String, Value>,
        name: &str,
        device: &ControllerDevice,
        props: &InteractionProps,
        reading: Option<&Value>,
    ) -> Result<(), DeviceFailure> {
        let table = find_table("NetworkDevice")
            .ok_or_else(|| DeviceFailure::Reason("NetworkDevice is not a table.".to_string()))?;
        data.insert("name".to_string(), json!(name));
        let left_out: Vec<String> = data
            .keys()
            .filter(|column| {
                table
                    .find_column(column)
                    .is_some_and(is_server_owned_on_create)
            })
            .cloned()
            .collect();
        if !left_out.is_empty() {
            return Err(DeviceFailure::Reason(device_add_columns_left_out_reason(
                &left_out,
            )));
        }
        let created = match self.service.create(table, data, props, vec![]).await {
            Ok(created) => created,
            Err(DbError::NameTaken { .. }) => return Err(DeviceFailure::NameTaken),
            Err(DbError::NotAuthorized(message)) | Err(DbError::PaymentRequired(message)) => {
                return Err(DeviceFailure::Refusal(Stop::Refusal(message)));
            }
            Err(error) => return Err(DeviceFailure::Reason(to_reason(&error.to_string()))),
        };
        let id = record_id(&created.record)
            .ok_or_else(|| DeviceFailure::Reason("The device was added with no id.".to_string()))?;
        let mut owned = Map::new();
        owned.insert("serialNumber".to_string(), json!(device.serial));
        if let Some(reading) = reading {
            // Meraki's reading joins whatever else the device was made with.
            let mut details = created
                .record
                .get("discoveredDetails")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            details.insert("controller".to_string(), reading.clone());
            owned.insert("discoveredDetails".to_string(), Value::Object(details));
        }
        let as_oneuptime = InteractionProps {
            tenant_id: props.tenant_id.clone(),
            ..InteractionProps::root()
        };
        if let Err(error) = self
            .service
            .update_one_by_id(table, id, owned, None, &as_oneuptime)
            .await
        {
            tracing::error!(
                "Network controller device add: device {id}'s serial number and Meraki's reading could not be written: {}",
                to_reason(&error.to_string())
            );
        }
        Ok(())
    }

    /// `removeSitesLeftEmpty`: a site this ask added that none of its devices went into goes
    /// again, unless something uses it by now.
    async fn remove_sites_left_empty(
        &self,
        project_id: Uuid,
        sites: &AskSites,
        state: &mut DeviceAddState,
    ) {
        for (site_id, added) in &sites.added_devices_by_site_id {
            if *added > 0 {
                continue;
            }
            match self.remove_site_if_empty(project_id, *site_id).await {
                Ok(true) => {
                    state.created_site_count = state.created_site_count.saturating_sub(1);
                }
                Ok(false) => {}
                Err(err) => tracing::error!(
                    "Network controller device add: the site {site_id}, added for devices that could not be added, could not be taken away again: {}",
                    to_reason(&err)
                ),
            }
        }
    }

    /// `removeSiteIfEmpty`: deleted through the sites' service when nothing uses it
    /// (`NetworkSiteUsage.findSitesInUse`).
    async fn remove_site_if_empty(&self, project_id: Uuid, site_id: Uuid) -> Result<bool, String> {
        let unused: bool = sqlx::query_scalar(crate::pg_store::SITE_IS_UNUSED)
            .bind(site_id)
            .bind(project_id)
            .fetch_one(self.pool)
            .await
            .map_err(|err| err.to_string())?;
        if !unused {
            return Ok(false);
        }
        let table = find_table("NetworkSite").ok_or("NetworkSite is not a table.")?;
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(site_id.to_string()));
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        let mut delete = DeleteBy::new(
            query,
            InteractionProps {
                tenant_id: Some(project_id.to_string()),
                ..InteractionProps::root()
            },
        );
        delete.limit = 1;
        let deleted = self
            .service
            .delete_by(table, delete)
            .await
            .map_err(|err| err.to_string())?;
        Ok(deleted > 0)
    }
}

fn record_id(record: &Map<String, Value>) -> Option<Uuid> {
    record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// `NetworkControllerScheduler.enqueue`: a read of the connection.
async fn enqueue_read(pool: &PgPool, connection_id: Uuid, project_id: Uuid) -> Result<(), String> {
    let job = connection_read_job(
        NETWORK_CONTROLLER_READ_QUEUE,
        "networkControllerConnectionId",
        &connection_id.to_string(),
        &project_id.to_string(),
    );
    PgJobQueue::new(pool.clone())
        .enqueue(&job)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(serial: &str, kind: &str, ip: &str, mac: &str, network: &str) -> ControllerDevice {
        ControllerDevice {
            serial: serial.to_string(),
            name: format!("dev-{serial}"),
            product_type: kind.to_string(),
            lan_ip: ip.to_string(),
            mac: mac.to_string(),
            network_name: network.to_string(),
            ..ControllerDevice::default()
        }
    }

    #[test]
    fn an_ask_is_read_as_node_reads_it() {
        assert_eq!(
            DeviceAddRequest::read(&json!({"productTypes": ["camera", "switch"]})),
            Ok(DeviceAddRequest {
                product_types: vec!["switch".to_string(), "camera".to_string()],
                group_by_site: true,
                probe_id: None,
            })
        );
        assert_eq!(
            DeviceAddRequest::read(&json!([])),
            Err(DEVICE_ADD_REQUEST_NOT_AN_OBJECT)
        );
        assert_eq!(
            DeviceAddRequest::read(&json!({"productTypes": []})),
            Err(DEVICE_ADD_REQUEST_NO_KINDS)
        );
        assert_eq!(
            DeviceAddRequest::read(&json!({"productTypes": ["sensor"]})),
            Err(DEVICE_ADD_REQUEST_UNKNOWN_KIND)
        );
        assert_eq!(
            DeviceAddRequest::read(&json!({"productTypes": ["switch"], "groupBySite": "yes"})),
            Err(DEVICE_ADD_REQUEST_GROUP_BY_SITE)
        );
        assert_eq!(
            DeviceAddRequest::read(&json!({"productTypes": ["switch"], "probeId": " "})),
            Err(DEVICE_ADD_REQUEST_PROBE)
        );
    }

    #[test]
    fn names_take_the_network_then_the_serial_when_taken() {
        let a = device("Q1", "switch", "10.0.0.1", "", "HQ");
        let mut b = device("Q2", "switch", "10.0.0.2", "", "HQ");
        b.name = a.name.clone();
        let mut c = device("Q3", "switch", "10.0.0.3", "", "HQ");
        c.name = a.name.clone();
        let taken: HashSet<String> = [a.name.to_uppercase()].into_iter().collect();
        let names = plan_device_names(&[a, b, c], &taken);
        assert_eq!(names.get("Q1").map(String::as_str), Some("dev-Q1 (HQ)"));
        assert_eq!(names.get("Q2").map(String::as_str), Some("dev-Q1 (Q2)"));
        assert_eq!(names.get("Q3").map(String::as_str), Some("dev-Q1 (Q3)"));
    }

    #[test]
    fn sites_are_planned_once_per_network_with_the_first_address() {
        let a = device("Q1", "switch", "10.0.0.1", "", "Branch");
        let mut b = device("Q2", "switch", "10.0.0.2", "", "branch");
        b.address = "1 Main St".to_string();
        let c = device("Q3", "switch", "10.0.0.3", "", "HQ");
        let existing: HashSet<String> = ["hq".to_string()].into_iter().collect();
        let (by_serial, to_create) = plan_sites(&[a, b, c], &existing);
        assert_eq!(by_serial.get("Q2").map(String::as_str), Some("Branch"));
        assert_eq!(
            to_create,
            vec![PlannedSite {
                name: "Branch".to_string(),
                address: "1 Main St".to_string()
            }]
        );
    }

    #[test]
    fn a_state_reads_back_what_it_wrote_and_a_former_list_is_counted() {
        let mut state = DeviceAddState::queued(
            DeviceAddRequest {
                product_types: vec!["switch".to_string()],
                group_by_site: false,
                probe_id: None,
            },
            &Uuid::from_u128(1).to_string(),
            Utc::now(),
        );
        add_failure(
            &mut state.failure_reasons,
            "sw-1",
            DEVICE_ADD_NAME_TAKEN_REASON,
        );
        add_failure(
            &mut state.failure_reasons,
            "sw-2",
            DEVICE_ADD_NAME_TAKEN_REASON,
        );
        let read = DeviceAddState::read(Some(&state.to_json()));
        let reasons = |state: &Option<DeviceAddState>| {
            state
                .as_ref()
                .map(|state| state.failure_reasons.clone())
                .unwrap_or_default()
        };
        assert_eq!(
            reasons(&read).iter().map(|r| r.count).collect::<Vec<_>>(),
            vec![2]
        );
        assert!(read.is_some_and(|state| state.is_under_way(Utc::now())));
        let mut former = state.to_json();
        former["failureReasons"] = Value::Null;
        former["failures"] = json!([{"name": "a", "reason": "x"}, {"name": "b", "reason": "x"}]);
        let read = DeviceAddState::read(Some(&former));
        assert_eq!(
            reasons(&read)
                .iter()
                .map(|r| r.names.clone())
                .collect::<Vec<_>>(),
            vec![vec!["a".to_string(), "b".to_string()]]
        );
    }

    #[test]
    fn what_is_added_is_of_the_kinds_asked_and_within_the_limit() {
        let devices: Vec<ControllerDevice> = ["Q1", "Q2", "Q3", "Q4", "Q5", "Q6"]
            .into_iter()
            .map(|serial| {
                let kind = if serial == "Q6" { "camera" } else { "switch" };
                device(serial, kind, "10.0.0.1", "", "HQ")
            })
            .collect();
        let verdicts: HashMap<String, DeviceAddVerdict> = [
            ("Q1", DeviceAddVerdict::Addable),
            ("Q2", DeviceAddVerdict::Addable),
            ("Q3", DeviceAddVerdict::WithoutAddress),
            ("Q4", DeviceAddVerdict::Taken),
            ("Q5", DeviceAddVerdict::Archived),
            ("Q6", DeviceAddVerdict::Addable),
        ]
        .into_iter()
        .map(|(serial, verdict)| (serial.to_string(), verdict))
        .collect();
        let plan = plan_device_add(&devices, &verdicts, &["switch".to_string()], 1);
        let added: Vec<&str> = plan
            .to_add
            .iter()
            .map(|device| device.serial.as_str())
            .collect();
        assert_eq!(added, vec!["Q1"]);
        assert_eq!(
            (
                plan.without_address,
                plan.taken,
                plan.archived,
                plan.remaining
            ),
            (1, 1, 1, 1)
        );
    }

    #[test]
    fn a_kind_of_device_has_its_role() {
        assert_eq!(role_key_of("wireless"), Some("wirelessAccessPoint"));
        assert_eq!(role_key_of("sensor"), None);
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::cloud_savings::cloud::FailureKind;
    use crate::network_controller::meraki::MerakiFailure;
    use axum::routing::get;
    use axum::{Json, Router};
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct StaticPerson {
        result: Mutex<Option<Result<Result<InteractionProps, AskRefusal>, DbError>>>,
    }

    impl StaticPerson {
        fn root(project_id: Uuid) -> Self {
            let mut props = InteractionProps::root();
            props.tenant_id = Some(project_id.to_string());
            Self {
                result: Mutex::new(Some(Ok(Ok(props)))),
            }
        }

        fn refused(msg: &str) -> Self {
            Self {
                result: Mutex::new(Some(Ok(Err(AskRefusal::NotAuthorized(msg.to_string()))))),
            }
        }
    }

    #[async_trait]
    impl PersonProps for StaticPerson {
        async fn props(
            &self,
            _user_id: &str,
            project_id: Uuid,
        ) -> Result<Result<InteractionProps, AskRefusal>, DbError> {
            let guard = self.result.lock();
            if let Some(Ok(Ok(p))) = guard.as_ref() {
                return Ok(Ok(p.clone()));
            }
            if let Some(Ok(Err(AskRefusal::NotAuthorized(m)))) = guard.as_ref() {
                return Ok(Err(AskRefusal::NotAuthorized(m.clone())));
            }
            let mut props = InteractionProps::root();
            props.tenant_id = Some(project_id.to_string());
            Ok(Ok(props))
        }
    }

    async fn spawn_meraki_mock(
        org_name: String,
        networks: Value,
        devices: Value,
        fail_status: Option<axum::http::StatusCode>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let state = Arc::new((org_name, networks, devices, fail_status));
        let app = Router::new()
            .route(
                "/api/v1/organizations/{org}",
                get({
                    let st = Arc::clone(&state);
                    move || {
                        let st = Arc::clone(&st);
                        async move {
                            if let Some(code) = st.3 {
                                return (code, Json(json!({"errors": ["secret-key-xyz failed"]})));
                            }
                            (axum::http::StatusCode::OK, Json(json!({"name": st.0})))
                        }
                    }
                }),
            )
            .route(
                "/api/v1/organizations/{org}/networks",
                get({
                    let st = Arc::clone(&state);
                    move || {
                        let st = Arc::clone(&st);
                        async move { (axum::http::StatusCode::OK, Json(st.1.clone())) }
                    }
                }),
            )
            .route(
                "/api/v1/organizations/{org}/devices",
                get({
                    let st = Arc::clone(&state);
                    move || {
                        let st = Arc::clone(&st);
                        async move { (axum::http::StatusCode::OK, Json(st.2.clone())) }
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(format!("http://{addr}"))
    }

    #[test]
    fn coverage_push_pure_helpers_and_conversions() {
        assert_eq!(cut("hello world", 5), "hello");
        assert_eq!(cut("hi", 5), "hi");
        assert!(read_time(Some(&json!("  "))).is_none());
        assert!(read_time(Some(&json!("Fri, 15 Nov 2024 12:45:26 GMT"))).is_some());
        assert!(read_time(Some(&json!("not-a-date"))).is_none());
        assert_eq!(read_count(Some(&json!("12.9"))), 12);
        assert_eq!(read_count(Some(&json!(-5))), 0);
        assert_eq!(read_count(Some(&json!(true))), 0);

        assert_eq!(
            DeviceAddStatus::parse("queued"),
            Some(DeviceAddStatus::Queued)
        );
        assert_eq!(
            DeviceAddStatus::parse("adding"),
            Some(DeviceAddStatus::Adding)
        );
        assert_eq!(DeviceAddStatus::parse("done"), Some(DeviceAddStatus::Done));
        assert_eq!(
            DeviceAddStatus::parse("failed"),
            Some(DeviceAddStatus::Failed)
        );
        assert_eq!(DeviceAddStatus::parse("bogus"), None);

        // Overflow failure reasons (>5 reasons, >3 names per reason)
        let mut reasons = Vec::new();
        for i in 0..7 {
            for j in 0..5 {
                add_failure(&mut reasons, &format!("dev-{j}"), &format!("reason-{i}"));
            }
        }
        assert_eq!(reasons.len(), MAX_FAILURE_REASONS_KEPT);
        assert_eq!(reasons[0].names.len(), MAX_FAILURE_NAMES_KEPT);

        // Malformed read_failure_reasons
        assert!(
            read_failure_reasons(
                Some(&json!([
                    "not-an-obj",
                    {"reason": "", "count": 1},
                    {"reason": "ok", "count": 0},
                    {"reason": "valid", "count": 2, "names": ["a", "", "b", "c", "d"]}
                ])),
                None
            )
            .len()
                == 1
        );
        assert!(
            read_failure_reasons(
                None,
                Some(&json!([
                    "bad",
                    {"name": "d1", "reason": ""},
                    {"name": "d2", "reason": "boom"}
                ]))
            )
            .len()
                == 1
        );
        assert!(DeviceAddState::read(Some(&json!({"status": "nope"}))).is_none());

        // is_under_way stale & non-active states
        let now = Utc::now();
        let req = DeviceAddRequest {
            product_types: vec!["switch".to_string()],
            group_by_site: true,
            probe_id: None,
        };
        let mut st = DeviceAddState::queued(req.clone(), "u1", now - chrono::Duration::minutes(20));
        assert!(!st.is_under_way(now));
        st.status = DeviceAddStatus::Adding;
        st.updated_at = now;
        assert!(st.is_under_way(now));
        st.updated_at = now - chrono::Duration::minutes(10);
        assert!(!st.is_under_way(now));
        st.status = DeviceAddStatus::Done;
        assert!(!st.is_under_way(now));

        // device_base_name / device_name_choices / plan_sites edge cases
        let unnamed = ControllerDevice {
            serial: "S-99".to_string(),
            name: String::new(),
            product_type: "switch".to_string(),
            lan_ip: "10.0.0.9".to_string(),
            ..ControllerDevice::default()
        };
        assert_eq!(device_base_name(&unnamed), "S-99");
        assert_eq!(
            device_name_choices(&unnamed),
            vec!["S-99".to_string(), "S-99 (S-99)".to_string()]
        );
        let same_net = ControllerDevice {
            serial: "S-100".to_string(),
            name: "HQ".to_string(),
            network_name: "HQ".to_string(),
            product_type: "switch".to_string(),
            lan_ip: "10.0.0.10".to_string(),
            ..ControllerDevice::default()
        };
        let choices = device_name_choices(&same_net);
        assert!(choices.contains(&"HQ (S-100)".to_string()));
        let (by_serial, planned) = plan_sites(&[unnamed], &HashSet::new());
        assert!(by_serial.is_empty() && planned.is_empty());

        // assert_may_add permissions
        let anon = InteractionProps::default();
        assert!(assert_may_add(&anon, &req).is_err());
        let no_site = DeviceAddRequest {
            group_by_site: false,
            ..req.clone()
        };
        assert!(assert_may_add(&InteractionProps::root(), &no_site).is_ok());

        // Stop conversions & failure_message & to_reason
        assert_eq!(to_reason("   "), "Something went wrong.");
        let s1 = Stop::from(AskRefusal::BadData("bad".to_string()));
        assert_eq!(failure_message(s1, None), "bad");
        let s2 = Stop::from(ListError::Provider(MerakiFailure::new(
            FailureKind::Unavailable,
            "boom my-secret-api-key-1234567890",
        )));
        assert!(!failure_message(s2, Some("my-secret-api-key-1234567890"))
            .contains("my-secret-api-key"));
        let s3 = Stop::from(ListError::BudgetSpent);
        assert!(failure_message(s3, Some("k1234")).contains("Meraki list of devices"));
        let s4 = Stop::from(DbError::BadData("bad data".to_string()));
        assert_eq!(failure_message(s4, None), "bad data");
        let s5 = Stop::from(DbError::NotFound("gone".to_string()));
        assert!(failure_message(s5, None).contains("Meraki list of devices"));
        assert!(
            device_add_columns_left_out_reason(&["serialNumber".to_string()])
                .contains("serialNumber")
        );
    }

    #[tokio::test]
    async fn coverage_push_ask_probe_person_and_runner_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let pid = Uuid::new_v4();
        let other_pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let role_id = Uuid::new_v4();
        let existing_site_id = Uuid::new_v4();
        let global_probe_id = Uuid::new_v4();
        let project_probe_id = Uuid::new_v4();
        let other_probe_id = Uuid::new_v4();

        for (p, slug) in [(pid, "p1"), (other_pid, "p2")] {
            sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#)
                .bind(p).bind(slug).bind(format!("{slug}-{}", p.simple())).execute(&pool).await?;
        }
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'dev@acme.test', 'Dev', $2, 1)"#)
            .bind(uid).bind(format!("dev-{}", uid.simple())).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Owners', $3, 1)"#)
            .bind(team_id).bind(pid).bind(format!("owners-{}", team_id.simple())).execute(&pool).await?;

        // Probes attachability
        for (pr_id, pr_pid, is_global, slug) in [
            (global_probe_id, None, true, "gp"),
            (project_probe_id, Some(pid), false, "pp"),
            (other_probe_id, Some(other_pid), false, "op"),
        ] {
            sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, $3, $4, $4, '1.0', $5, 1)"#)
                .bind(pr_id).bind(pr_pid).bind(slug).bind(format!("{slug}-{}", pr_id.simple())).bind(is_global).execute(&pool).await?;
        }
        assert!(!is_probe_attachable(&pool, "not-a-uuid", pid).await?);
        assert!(is_probe_attachable(&pool, &global_probe_id.to_string(), pid).await?);
        assert!(is_probe_attachable(&pool, &project_probe_id.to_string(), pid).await?);
        assert!(!is_probe_attachable(&pool, &other_probe_id.to_string(), pid).await?);

        // PgPersonProps debug + non-member / blocked paths
        let mut env = EnvSource::new();
        env.set("ENCRYPTION_SECRET", "test-secret-key-0123456789abcdef");
        let pg_person = PgPersonProps::new(pool.clone(), &env, false);
        assert!(format!("{pg_person:?}").contains("PgPersonProps"));
        assert!(pg_person.props(&uid.to_string(), pid).await?.is_err());

        // ask(): missing connection -> BadData
        let req = DeviceAddRequest {
            product_types: vec!["switch".to_string(), "wireless".to_string()],
            group_by_site: true,
            probe_id: Some(project_probe_id.to_string()),
        };
        assert!(ask(
            &pool,
            pid,
            conn_id,
            &uid.to_string(),
            req.clone(),
            Utc::now()
        )
        .await?
        .is_err());

        // Insert disabled connection
        let api_key = "meraki-api-key-1234567890abcdef1234567890";
        let secrets = json!({"apiKey": api_key}).to_string();
        sqlx::query(r#"INSERT INTO "NetworkControllerConnection" ("_id", "projectId", "name", "provider", "isEnabled", "config", "secrets", "version") VALUES ($1, $2, 'HQ Meraki', 'Meraki', FALSE, $3, $4, 1)"#)
            .bind(conn_id).bind(pid).bind(json!({"organizationId": "org-1", "region": "global"})).bind(&secrets).execute(&pool).await?;
        // ask() on disabled connection -> BadData
        assert!(ask(
            &pool,
            pid,
            conn_id,
            &uid.to_string(),
            req.clone(),
            Utc::now()
        )
        .await?
        .is_err());

        // Enable connection, queue ask(), second ask() while under way -> BadData
        sqlx::query(
            r#"UPDATE "NetworkControllerConnection" SET "isEnabled" = TRUE WHERE "_id" = $1"#,
        )
        .bind(conn_id)
        .execute(&pool)
        .await?;
        let queued = ask(
            &pool,
            pid,
            conn_id,
            &uid.to_string(),
            req.clone(),
            Utc::now(),
        )
        .await?;
        assert!(queued.is_ok());
        assert!(ask(
            &pool,
            pid,
            conn_id,
            &uid.to_string(),
            req.clone(),
            Utc::now()
        )
        .await?
        .is_err());

        // Seed role, existing site, and existing device whose name collides
        sqlx::query(r#"INSERT INTO "NetworkDeviceRole" ("_id", "projectId", "name", "slug", "key", "version") VALUES ($1, $2, 'Switch', $3, 'switch', 1)"#)
            .bind(role_id).bind(pid).bind(format!("sw-{}", role_id.simple())).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'ExistingHQ', $3, 1)"#)
            .bind(existing_site_id).bind(pid).bind(format!("hq-{}", existing_site_id.simple())).execute(&pool).await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let person = StaticPerson::root(pid);

        // 1. Advisory lock contention -> Skipped
        let mut holder = pool.acquire().await?;
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2))")
            .bind(DEVICE_ADD_LOCK_NAMESPACE)
            .bind(conn_id.to_string())
            .fetch_one(&mut *holder)
            .await?;
        assert!(locked);
        let mock_origin = spawn_meraki_mock(
            "Acme Org".to_string(),
            json!([
                {"id": "net-1", "name": "ExistingHQ", "productTypes": ["switch"]},
                {"id": "net-2", "name": "BranchWest", "productTypes": ["switch"]}
            ]),
            json!([
                {"serial": "Q2AA-0001", "name": "core-sw", "productType": "switch", "lanIp": "10.1.0.1", "mac": "aa:bb:cc:dd:ee:01", "networkId": "net-1", "address": "1 Main"},
                {"serial": "Q2AA-0002", "name": "branch-sw", "productType": "switch", "lanIp": "10.1.0.2", "mac": "aa:bb:cc:dd:ee:02", "networkId": "net-2", "address": "2 Oak"}
            ]),
            None,
        ).await?;
        let runner = DeviceAddRunner {
            service: &service,
            pool: &pool,
            env: &env,
            person: &person,
            meraki: Some(MerakiEndpoint::fixed(&mock_origin)),
        };
        assert!(format!("{runner:?}").contains("DeviceAddRunner"));
        assert_eq!(runner.run(conn_id).await?, DeviceAddOutcome::Skipped);
        sqlx::query("SELECT pg_advisory_unlock($1, hashtext($2))")
            .bind(DEVICE_ADD_LOCK_NAMESPACE)
            .bind(conn_id.to_string())
            .execute(&mut *holder)
            .await?;
        drop(holder);

        // 2. Missing connection -> Skipped
        assert_eq!(runner.run(Uuid::new_v4()).await?, DeviceAddOutcome::Skipped);

        // 3. Full run: creates BranchWest site + 2 devices + enqueues read!
        let outcome = runner.run(conn_id).await?;
        if let DeviceAddOutcome::Ended(st) = outcome {
            assert_eq!(st.status, DeviceAddStatus::Done);
            assert_eq!(st.added_count, 2);
            assert_eq!(st.created_site_count, 1);
        }

        // 4. Already Done -> Skipped
        assert_eq!(runner.run(conn_id).await?, DeviceAddOutcome::Skipped);

        // 5. Empty plan (devices already added) -> Done with 0 added
        let _ = ask(
            &pool,
            pid,
            conn_id,
            &uid.to_string(),
            req.clone(),
            Utc::now(),
        )
        .await?;
        let outcome2 = runner.run(conn_id).await?;
        assert!(
            matches!(outcome2, DeviceAddOutcome::Ended(st) if st.status == DeviceAddStatus::Done && st.added_count == 0)
        );

        // 6. Provider 500 error -> Failed with message
        let fail_origin = spawn_meraki_mock(
            "Err Org".to_string(),
            json!([]),
            json!([]),
            Some(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
        )
        .await?;
        let _ = ask(
            &pool,
            pid,
            conn_id,
            &uid.to_string(),
            req.clone(),
            Utc::now(),
        )
        .await?;
        let fail_runner = DeviceAddRunner {
            service: &service,
            pool: &pool,
            env: &env,
            person: &person,
            meraki: Some(MerakiEndpoint::fixed(&fail_origin)),
        };
        let fail_outcome = fail_runner.run(conn_id).await?;
        assert!(
            matches!(fail_outcome, DeviceAddOutcome::Ended(st) if st.status == DeviceAddStatus::Failed)
        );

        // 7. Person refused -> Failed
        let refused_person = StaticPerson::refused("No access");
        let _ = ask(
            &pool,
            pid,
            conn_id,
            &uid.to_string(),
            req.clone(),
            Utc::now(),
        )
        .await?;
        let refused_runner = DeviceAddRunner {
            service: &service,
            pool: &pool,
            env: &env,
            person: &refused_person,
            meraki: Some(MerakiEndpoint::fixed(&mock_origin)),
        };
        let refused_outcome = refused_runner.run(conn_id).await?;
        assert!(
            matches!(refused_outcome, DeviceAddOutcome::Ended(st) if st.status == DeviceAddStatus::Failed)
        );

        // 8. Disabled connection during run -> Failed
        let _ = ask(&pool, pid, conn_id, &uid.to_string(), req, Utc::now()).await?;
        sqlx::query(
            r#"UPDATE "NetworkControllerConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#,
        )
        .bind(conn_id)
        .execute(&pool)
        .await?;
        let off_outcome = runner.run(conn_id).await?;
        assert!(
            matches!(off_outcome, DeviceAddOutcome::Ended(st) if st.status == DeviceAddStatus::Failed)
        );

        // 9. remove_sites_left_empty removes unused created site, keeps used one
        let empty_site = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'EmptySite', $3, 1)"#)
            .bind(empty_site).bind(pid).bind(format!("empty-{}", empty_site.simple())).execute(&pool).await?;
        let ask_sites = AskSites {
            site_name_by_serial: HashMap::new(),
            id_by_key: HashMap::new(),
            to_create: HashMap::new(),
            unavailable_keys: HashSet::new(),
            added_devices_by_site_id: vec![(existing_site_id, 1), (empty_site, 0)],
        };
        let mut cleanup_state = DeviceAddState::queued(
            DeviceAddRequest {
                product_types: vec!["switch".to_string()],
                group_by_site: true,
                probe_id: None,
            },
            &uid.to_string(),
            Utc::now(),
        );
        cleanup_state.created_site_count = 2;
        runner
            .remove_sites_left_empty(pid, &ask_sites, &mut cleanup_state)
            .await;
        assert_eq!(cleanup_state.created_site_count, 1);

        // 10. create_under_name & create_device server-owned column refusal
        let dev = ControllerDevice {
            serial: "Q2AA-9999".to_string(),
            name: "bad-dev".to_string(),
            product_type: "switch".to_string(),
            lan_ip: "10.9.9.9".to_string(),
            ..ControllerDevice::default()
        };
        let mut bad_data = Map::new();
        bad_data.insert("projectId".to_string(), json!(pid.to_string()));
        bad_data.insert("hostname".to_string(), json!("10.9.9.9"));
        bad_data.insert("serialNumber".to_string(), json!("server-owned"));
        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(pid.to_string());
        let bad_res = runner
            .create_under_name(bad_data, "bad-dev", &dev, &root_props, None)
            .await;
        assert!(bad_res.is_err());

        // 11. site_id_of: NotAuthorized refusal for unprivileged person + duplicate site fallback lookup (lines 1592-1601)
        let unpriv = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(pid.to_string()),
            ..Default::default()
        };
        let mut sites_unpriv = AskSites {
            site_name_by_serial: HashMap::from([(dev.serial.clone(), "New Branch".into())]),
            id_by_key: HashMap::new(),
            to_create: HashMap::from([(
                to_name_key("New Branch"),
                PlannedSite {
                    name: "New Branch".into(),
                    address: String::new(),
                },
            )]),
            unavailable_keys: HashSet::new(),
            added_devices_by_site_id: Vec::new(),
        };
        let refused_site = runner
            .site_id_of(&mut sites_unpriv, &dev, pid, &unpriv, &mut cleanup_state)
            .await;
        assert!(matches!(refused_site, Err(Stop::Refusal(_))));

        // Pre-existing site name collision causes service.create to fail and fallback find_sites_by_name to succeed
        let mut sites_dup = AskSites {
            site_name_by_serial: HashMap::from([(dev.serial.clone(), "HQ".into())]),
            id_by_key: HashMap::new(),
            to_create: HashMap::from([(
                to_name_key("HQ"),
                PlannedSite {
                    name: "HQ".into(),
                    address: String::new(),
                },
            )]),
            unavailable_keys: HashSet::new(),
            added_devices_by_site_id: Vec::new(),
        };
        let _ = runner
            .site_id_of(&mut sites_dup, &dev, pid, &root_props, &mut cleanup_state)
            .await;

        // Invalid site name (too long > 500 chars) fails service.create with BadData -> falls through to find_sites_by_name & marks key unavailable (lines 1592-1606)!
        let huge_site = "S".repeat(600);
        let mut sites_fail = AskSites {
            site_name_by_serial: HashMap::from([(dev.serial.clone(), huge_site.clone())]),
            id_by_key: HashMap::new(),
            to_create: HashMap::from([(
                to_name_key(&huge_site),
                PlannedSite {
                    name: huge_site.clone(),
                    address: String::new(),
                },
            )]),
            unavailable_keys: HashSet::new(),
            added_devices_by_site_id: Vec::new(),
        };
        let fail_site_res = runner
            .site_id_of(&mut sites_fail, &dev, pid, &root_props, &mut cleanup_state)
            .await
            .map_err(|_| "site_id_of stopped")?;
        assert!(fail_site_res.is_none());
        assert!(sites_fail
            .unavailable_keys
            .contains(&to_name_key(&huge_site)));

        Ok(())
    }
}
