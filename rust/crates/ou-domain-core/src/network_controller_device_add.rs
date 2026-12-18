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

use crate::infra_jobs::discovered_inventory::clean_discovered_text;
use crate::live_clients::{decrypt_secrets_text, meraki_region_spec, MerakiRegionSpec};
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
use std::net::IpAddr;
use std::time::{Duration as StdDuration, Instant};
use url::Url;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// What an ask is (`Types/NetworkController/NetworkControllerDeviceAdd`).
// ---------------------------------------------------------------------------------------------

/// The job (`NETWORK_CONTROLLER_DEVICE_ADD_JOB`).
pub const NETWORK_CONTROLLER_DEVICE_ADD_JOB: &str = "NetworkControllerConnection:AddDevices";

/// The job that reads a connection (`NETWORK_CONTROLLER_READ_JOB`).
const NETWORK_CONTROLLER_READ_JOB: &str = "NetworkControllerConnection:Read";

/// The kinds of device an ask may add (`ADDABLE_CONTROLLER_PRODUCT_TYPES`), in this order.
pub const ADDABLE_CONTROLLER_PRODUCT_TYPES: [&str; 7] = [
    "switch",
    "wireless",
    "appliance",
    "cellularGateway",
    "wirelessController",
    "campusGateway",
    "camera",
];

/// The product types a Meraki device list names (`NETWORK_CONTROLLER_PRODUCT_TYPES`).
const NETWORK_CONTROLLER_PRODUCT_TYPES: [&str; 10] = [
    "appliance",
    "camera",
    "campusGateway",
    "cellularGateway",
    "secureConnect",
    "sensor",
    "switch",
    "systemsManager",
    "wireless",
    "wirelessController",
];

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

/// The first `max` UTF-16 units of `text` (`substring(0, max)`), never half a character.
fn substring_utf16(text: &str, max: usize) -> &str {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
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

fn to_serial_key(text: &str) -> String {
    text.trim().to_uppercase()
}

fn to_name_key(text: &str) -> String {
    text.trim().to_lowercase()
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
/// Requests a second (`MERAKI_REQUESTS_PER_SECOND`), and at least (`MERAKI_MIN_...`).
const MERAKI_REQUESTS_PER_SECOND: f64 = 3.0;
const MERAKI_MIN_REQUESTS_PER_SECOND: f64 = 1.0;
const MAX_RATE_LIMIT_RETRIES: u32 = 3;
const MAX_RETRY_AFTER_SECONDS: u64 = 60;
const MAX_SERVER_ERROR_RETRIES: u32 = 2;
const MAX_REDIRECTS: u32 = 3;
const MERAKI_REQUEST_TIMEOUT: StdDuration = StdDuration::from_secs(60);
const MAX_ERROR_BODY_LENGTH: usize = 500;
/// A page's size, and the pages one list reads (`LIST_PAGE_SIZE`, `MAX_LIST_PAGES`).
const LIST_PAGE_SIZE: usize = 1000;
const MAX_LIST_PAGES: usize = 50;
/// The path every Meraki dashboard API address is under (`MERAKI_API_BASE_PATH`).
const MERAKI_API_BASE_PATH: &str = "/api/v1";
/// What a secret is shown as (`LlmProviderError.redact`).
const REDACTED: &str = "[REDACTED]";

/// Meraki's lengths for what it says (`TEXT_LIMITS`, `MAX_CONTROLLER_VALUE_LENGTH`).
mod limits {
    pub const NETWORK_NAME: usize = 128;
    pub const DEVICE_NAME: usize = 128;
    pub const SERIAL: usize = 32;
    pub const CLIENT_MAC: usize = 17;
    pub const NETWORK_ID: usize = 64;
    pub const MODEL: usize = 32;
    pub const IP_ADDRESS: usize = 45;
    pub const FIRMWARE: usize = 100;
    pub const PRODUCT_TYPE: usize = 32;
    pub const ADDRESS: usize = 255;
}

/// `cleanText` (`MerakiUsageRecords`): every control character a space, runs closed up,
/// trimmed and cut to `limit`.
fn meraki_text(value: Option<&Value>, limit: usize) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return String::new(),
    };
    let text = substring_utf16(&text, limit * 4);
    let mut cleaned = String::new();
    let mut last_was_space = false;
    for ch in text.chars() {
        let code = ch as u32;
        let is_space = code <= 0x20 || code == 0x7f || (0x80..=0x9f).contains(&code);
        if is_space {
            if !last_was_space && !cleaned.is_empty() {
                cleaned.push(' ');
            }
            last_was_space = true;
            continue;
        }
        cleaned.push(ch);
        last_was_space = false;
    }
    substring_utf16(cleaned.trim(), limit).trim().to_string()
}

/// `normalizeMac` (`EndpointAttachmentUtil`): twelve hex digits however written, as
/// `aa:bb:cc:dd:ee:ff`.
pub fn normalize_mac(value: &str) -> Option<String> {
    let mut hex = value.trim().to_lowercase();
    if let Some(rest) = hex.strip_prefix("0x") {
        hex = rest.to_string();
    }
    let hex: String = hex
        .chars()
        .filter(|ch| !matches!(ch, ':' | '-' | '.') && !ch.is_whitespace())
        .collect();
    if hex.len() != 12 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    Some(
        (0..12)
            .step_by(2)
            .map(|at| &hex[at..at + 2])
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// One of the organization's devices (`NetworkControllerDevice`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ControllerDevice {
    /// Its serial number, upper case.
    pub serial: String,
    /// What Meraki calls it.
    pub name: String,
    /// Its model.
    pub model: String,
    /// Its MAC, `aa:bb:cc:dd:ee:ff`, or empty.
    pub mac: String,
    /// Its LAN address, an IP literal, or empty.
    pub lan_ip: String,
    /// Its firmware.
    pub firmware: String,
    /// What it is (`switch`, `wireless`, ...), or empty.
    pub product_type: String,
    /// Its Meraki network.
    pub controller_network_id: String,
    /// That network's name.
    pub network_name: String,
    /// Its street address.
    pub address: String,
}

/// `readMerakiDevices`: the devices of `/organizations/{id}/devices`, each once by serial,
/// each in a network.
pub fn read_meraki_devices(
    values: &[Value],
    network_names: &HashMap<String, String>,
) -> Vec<ControllerDevice> {
    let mut seen = HashSet::new();
    let mut devices = Vec::new();
    for device in values.iter().filter_map(Value::as_object) {
        let serial = meraki_text(device.get("serial"), limits::SERIAL).to_uppercase();
        let network_id = meraki_text(device.get("networkId"), limits::NETWORK_ID);
        if serial.is_empty() || network_id.is_empty() || !seen.insert(serial.clone()) {
            continue;
        }
        let lan_ip = meraki_text(device.get("lanIp"), limits::IP_ADDRESS);
        let product_type = meraki_text(device.get("productType"), limits::PRODUCT_TYPE);
        let mac = meraki_text(device.get("mac"), limits::CLIENT_MAC).to_lowercase();
        devices.push(ControllerDevice {
            serial,
            name: meraki_text(device.get("name"), limits::DEVICE_NAME),
            model: meraki_text(device.get("model"), limits::MODEL),
            mac: normalize_mac(&mac).unwrap_or_default(),
            lan_ip: if lan_ip.parse::<IpAddr>().is_ok() {
                lan_ip
            } else {
                String::new()
            },
            firmware: meraki_text(device.get("firmware"), limits::FIRMWARE),
            product_type: if NETWORK_CONTROLLER_PRODUCT_TYPES.contains(&product_type.as_str()) {
                product_type
            } else {
                String::new()
            },
            network_name: network_names.get(&network_id).cloned().unwrap_or_default(),
            controller_network_id: network_id,
            address: meraki_text(device.get("address"), limits::ADDRESS),
        });
    }
    devices
}

/// `readNetworks`, as far as a device list needs it: each network's id and name, once.
fn read_network_names(values: &[Value]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for network in values.iter().filter_map(Value::as_object) {
        let id = meraki_text(network.get("id"), limits::NETWORK_ID);
        if id.is_empty() || names.contains_key(&id) {
            continue;
        }
        names.insert(id, meraki_text(network.get("name"), limits::NETWORK_NAME));
    }
    names
}

/// Where a connection's requests go: its region's dashboard API, or a test's own server.
#[derive(Debug, Clone)]
pub struct MerakiEndpoint {
    base_url: String,
    api_host: String,
    domain: String,
    fixed_origin: Option<String>,
}

impl MerakiEndpoint {
    /// The region's dashboard API (`getMerakiApiBaseUrl`); an unknown region is the global one
    /// (`readNetworkControllerConfig`).
    pub fn of_region(region: &str) -> Self {
        let spec = meraki_region_spec(region)
            .or_else(|| meraki_region_spec("global"))
            .unwrap_or(MerakiRegionSpec {
                key: "global",
                api_base_url: "https://api.meraki.com/api/v1",
                allowed_domain: "meraki.com",
            });
        let api_host = Url::parse(spec.api_base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        Self {
            base_url: spec.api_base_url.to_string(),
            api_host,
            domain: spec.allowed_domain.to_string(),
            fixed_origin: None,
        }
    }

    /// Every request to `origin` (`http://127.0.0.1:PORT`), under `/api/v1`: a test's fake
    /// Meraki.
    pub fn fixed(origin: &str) -> Self {
        let origin = origin.trim_end_matches('/').to_string();
        let api_host = Url::parse(&origin)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        Self {
            base_url: format!("{origin}{MERAKI_API_BASE_PATH}"),
            api_host,
            domain: String::new(),
            fixed_origin: Some(origin),
        }
    }

    /// `isAllowedUrl`: an address of the dashboard API, and nothing else.
    fn is_allowed(&self, value: &str) -> bool {
        let Ok(url) = Url::parse(value) else {
            return false;
        };
        if !url.username().is_empty() || url.password().is_some() {
            return false;
        }
        if !url.path().starts_with(&format!("{MERAKI_API_BASE_PATH}/")) {
            return false;
        }
        if let Some(origin) = &self.fixed_origin {
            return url.origin().ascii_serialization() == *origin;
        }
        let host = url.host_str().unwrap_or("").trim().to_ascii_lowercase();
        if url.scheme() != "https" || !matches!(url.port(), None | Some(443)) {
            return false;
        }
        if host.is_empty() || host.ends_with('.') {
            return false;
        }
        if host == self.api_host {
            return true;
        }
        let suffix = format!(".{}", self.domain);
        host.len() > suffix.len() && host.ends_with(&suffix)
    }
}

/// Why a listing stopped (`LlmProviderError`, `MerakiBudgetSpent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// Meraki, or the way to it, answered so: the sentence, no secret in it.
    Provider(String),
    /// The listing reached its limit of requests or time (`MerakiBudgetSpent`).
    BudgetSpent,
}

fn redact(text: &str, api_key: &str) -> String {
    if api_key.chars().count() < 4 {
        return text.to_string();
    }
    text.replace(api_key, REDACTED)
}

/// `readMerakiErrors`: Meraki's `errors`, or the body.
fn read_meraki_errors(body_json: Option<&Value>, body_text: &str) -> String {
    if let Some(errors) = body_json
        .and_then(Value::as_object)
        .and_then(|body| body.get("errors"))
        .and_then(Value::as_array)
    {
        let messages: Vec<&str> = errors
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|error| !error.is_empty())
            .collect();
        if !messages.is_empty() {
            return substring_utf16(&messages.join(" "), MAX_ERROR_BODY_LENGTH).to_string();
        }
    }
    substring_utf16(body_text.trim(), MAX_ERROR_BODY_LENGTH).to_string()
}

/// `RetryAfter.parseSeconds`: seconds, or a date.
fn read_retry_after_seconds(value: Option<&str>, now: DateTime<Utc>) -> Option<u64> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(seconds) = text.parse::<f64>() {
        return (seconds.is_finite() && seconds >= 0.0).then(|| seconds.ceil() as u64);
    }
    let at = DateTime::parse_from_rfc2822(text).ok()?.with_timezone(&Utc);
    Some(((at - now).num_milliseconds().max(0) as u64).div_ceil(1000))
}

/// `parseMerakiLinkHeader`: the `next` page of a `Link` header.
fn next_link(header: Option<&str>) -> Option<String> {
    header?.split(',').find_map(|part| {
        let mut pieces = part.split(';').map(str::trim);
        let target = pieces.next()?;
        let is_next = pieces.any(|piece| {
            let piece = piece.to_ascii_lowercase().replace(' ', "");
            piece == "rel=\"next\"" || piece == "rel=next"
        });
        let target = target.strip_prefix('<')?.strip_suffix('>')?;
        (is_next && !target.is_empty()).then(|| target.to_string())
    })
}

struct MerakiPage {
    status: u16,
    body: Option<Value>,
    next_url: Option<String>,
}

/// `MerakiApiClient`, as a device list uses it.
struct MerakiClient {
    http: reqwest::Client,
    endpoint: MerakiEndpoint,
    api_key: String,
    max_requests: usize,
    deadline: Instant,
    requests_per_second: f64,
    last_request_started_at: Option<Instant>,
    used: usize,
}

impl MerakiClient {
    fn new(endpoint: MerakiEndpoint, api_key: &str) -> Result<Self, ListError> {
        let http = reqwest::Client::builder()
            .timeout(MERAKI_REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| ListError::Provider(format!("Meraki could not be reached: {err}")))?;
        Ok(Self {
            http,
            endpoint,
            api_key: api_key.to_string(),
            max_requests: DEVICE_ADD_LIST_MAX_REQUESTS,
            deadline: Instant::now() + DEVICE_ADD_LIST_MAX_DURATION,
            requests_per_second: MERAKI_REQUESTS_PER_SECOND,
            last_request_started_at: None,
            used: 0,
        })
    }

    fn redact(&self, text: &str) -> String {
        redact(text, &self.api_key)
    }

    /// `takeTurn`: within the budget, and spaced as the rate allows.
    async fn take_turn(&mut self) -> Result<(), ListError> {
        let now = Instant::now();
        if self.used >= self.max_requests || now >= self.deadline {
            return Err(ListError::BudgetSpent);
        }
        let spacing = StdDuration::from_secs_f64(1.0 / self.requests_per_second);
        if let Some(last) = self.last_request_started_at {
            let next = last + spacing;
            if next > now {
                tokio::time::sleep(next - now).await;
            }
        }
        let started = Instant::now();
        self.last_request_started_at = Some(match self.last_request_started_at {
            Some(last) => started.max(last + spacing),
            None => started,
        });
        self.used += 1;
        Ok(())
    }

    /// `send`: a GET, tried again once when it could not be made.
    async fn send(
        &mut self,
        url: &str,
        step: &str,
    ) -> Result<(u16, reqwest::header::HeaderMap, String), ListError> {
        let mut attempts = 0;
        loop {
            self.take_turn().await?;
            attempts += 1;
            let sent = self
                .http
                .get(url)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Accept", "application/json")
                .send()
                .await;
            match sent {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let headers = response.headers().clone();
                    let text = response.text().await.unwrap_or_default();
                    return Ok((status, headers, text));
                }
                Err(_) if attempts <= 1 => {
                    tokio::time::sleep(StdDuration::from_secs(1)).await;
                }
                Err(err) => {
                    return Err(ListError::Provider(
                        self.redact(&format!("Meraki {step} did not complete: {err}")),
                    ));
                }
            }
        }
    }

    /// `getUrl`: one page, following redirects within the API, waiting out rate limits and
    /// trying a server error again.
    async fn get_url(&mut self, first_url: &str, step: &str) -> Result<MerakiPage, ListError> {
        let mut url = first_url.to_string();
        let (mut redirects, mut rate_limit_retries, mut server_error_retries) = (0, 0, 0);
        loop {
            if !self.endpoint.is_allowed(&url) {
                return Err(ListError::Provider(format!(
                    "Meraki's {step} pointed OneUptime to an address outside the Meraki dashboard API ({}); nothing was sent there.",
                    self.endpoint.api_host
                )));
            }
            let (status, headers, text) = self.send(&url, step).await?;
            let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
            let body_json: Option<Value> = serde_json::from_str(&text).ok();
            if (200..300).contains(&status) {
                let next_url = match next_link(header("link")) {
                    Some(next) => {
                        let next = resolve(&next, &url);
                        if !self.endpoint.is_allowed(&next) {
                            return Err(ListError::Provider(format!(
                                "Meraki's {step} gave a next page outside the Meraki dashboard API ({}); it was not read.",
                                self.endpoint.api_host
                            )));
                        }
                        Some(next)
                    }
                    None => None,
                };
                return Ok(MerakiPage {
                    status,
                    body: body_json,
                    next_url,
                });
            }
            if (300..400).contains(&status) {
                match header("location") {
                    Some(location) if redirects < MAX_REDIRECTS => {
                        redirects += 1;
                        url = resolve(location, &url);
                        continue;
                    }
                    _ => {
                        return Err(ListError::Provider(format!(
                            "Meraki answered the {step} with a redirect OneUptime could not follow (HTTP {status})."
                        )));
                    }
                }
            }
            if status == 429 {
                self.requests_per_second =
                    (self.requests_per_second / 2.0).max(MERAKI_MIN_REQUESTS_PER_SECOND);
                let retry_after = read_retry_after_seconds(header("retry-after"), Utc::now());
                if rate_limit_retries >= MAX_RATE_LIMIT_RETRIES
                    || retry_after.is_some_and(|seconds| seconds > MAX_RETRY_AFTER_SECONDS)
                {
                    return Err(ListError::Provider(self.redact(
                        format!(
                            "Meraki asked OneUptime to slow down (HTTP 429) on the {step}: the organization's API budget is in use by other applications too. {}",
                            read_meraki_errors(body_json.as_ref(), &text)
                        )
                        .trim(),
                    )));
                }
                rate_limit_retries += 1;
                let wait = retry_after.unwrap_or(2u64.pow(rate_limit_retries));
                tokio::time::sleep(StdDuration::from_secs(wait)).await;
                continue;
            }
            if status >= 500 && server_error_retries < MAX_SERVER_ERROR_RETRIES {
                server_error_retries += 1;
                tokio::time::sleep(StdDuration::from_secs(u64::from(server_error_retries))).await;
                continue;
            }
            let errors = read_meraki_errors(body_json.as_ref(), &text);
            return Err(ListError::Provider(self.redact(&format!(
                "Meraki answered the {step} with HTTP {status}: {}",
                if errors.is_empty() {
                    "no reason given"
                } else {
                    errors.as_str()
                }
            ))));
        }
    }

    async fn get(&mut self, path: &str, step: &str) -> Result<MerakiPage, ListError> {
        let url = format!("{}{path}", self.endpoint.base_url);
        self.get_url(&url, step).await
    }

    /// `getAll`: a list and its following pages, at most `max_pages` of them; whether it was
    /// cut short.
    async fn get_all(
        &mut self,
        path: &str,
        step: &str,
        max_pages: usize,
    ) -> Result<(Vec<Value>, bool), ListError> {
        let mut items = Vec::new();
        let mut url = Some(format!("{}{path}", self.endpoint.base_url));
        let mut pages = 0;
        while let Some(next) = url {
            if pages >= max_pages {
                return Ok((items, true));
            }
            let page = self.get_url(&next, step).await?;
            pages += 1;
            match page.body {
                Some(Value::Array(values)) => items.extend(values),
                _ => {
                    return Err(ListError::Provider(self.redact(&format!(
                        "Meraki answered the {step} with something that is not a list (HTTP {}).",
                        page.status
                    ))));
                }
            }
            url = page.next_url;
        }
        Ok((items, false))
    }
}

fn resolve(location: &str, base: &str) -> String {
    Url::parse(base)
        .and_then(|base| base.join(location))
        .map(|url| url.to_string())
        .unwrap_or_default()
}

/// The organization's name and devices (`NetworkControllerDeviceListing`).
#[derive(Debug, Clone, Default)]
pub struct DeviceListing {
    /// The organization's name.
    pub organization_name: String,
    /// Its devices.
    pub devices: Vec<ControllerDevice>,
}

/// `MerakiTrafficReader.listDevices` / `readOrganizationDevices`: the organization, its
/// networks and its devices.
pub async fn list_meraki_devices(
    endpoint: MerakiEndpoint,
    settings: &MerakiSettings,
) -> Result<DeviceListing, ListError> {
    if settings.organization_id.is_empty() {
        return Err(ListError::Provider(
            "The connection names no Meraki organization. Edit it and pick one.".to_string(),
        ));
    }
    let mut client = MerakiClient::new(endpoint, &settings.api_key)?;
    let org_path = format!(
        "/organizations/{}",
        percent_encoding::utf8_percent_encode(
            &settings.organization_id,
            percent_encoding::NON_ALPHANUMERIC
        )
    );
    let organization = client.get(&org_path, "organization").await?;
    let organization_name = meraki_text(
        organization
            .body
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|org| org.get("name")),
        limits::NETWORK_NAME,
    );
    let query = format!("?perPage={LIST_PAGE_SIZE}");
    let (networks, _) = client
        .get_all(
            &format!("{org_path}/networks{query}"),
            "list of networks",
            MAX_LIST_PAGES,
        )
        .await?;
    let network_names = read_network_names(&networks);
    let (devices, _) = client
        .get_all(
            &format!("{org_path}/devices{query}"),
            "list of devices",
            MAX_LIST_PAGES,
        )
        .await?;
    Ok(DeviceListing {
        organization_name,
        devices: read_meraki_devices(&devices, &network_names),
    })
}

/// A connection's settings (`NetworkControllerSettings`): its key read and checked.
#[derive(Debug, Clone)]
pub struct MerakiSettings {
    /// The dashboard region.
    pub region: String,
    /// The organization, or empty.
    pub organization_id: String,
    /// The organization's name the connection keeps.
    pub organization_name: String,
    /// The API key.
    pub api_key: String,
}

/// `readMerakiOrganizationId`, as `readNetworkControllerConfig` reads it: letters, digits, `_`
/// and `-`, else none.
fn read_organization_id(value: Option<&Value>) -> String {
    let id = match value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return String::new(),
    };
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return String::new();
    }
    id
}

/// `readMerakiApiKey`.
fn read_api_key(value: Option<&Value>) -> Result<String, String> {
    let key = value.and_then(Value::as_str).map(str::trim).unwrap_or("");
    if key.is_empty() {
        return Err("Enter the Meraki dashboard API key. Make one in the Meraki dashboard under Organization > API & Webhooks.".to_string());
    }
    if key.len() < 20 || key.len() > 256 || !key.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Err("This is not a Meraki dashboard API key: a key is 40 letters and digits, with no spaces. Copy it again from the Meraki dashboard.".to_string());
    }
    Ok(key.to_string())
}

/// `getControllerSettings`: the connection's config read without trusting it, its key
/// decrypted and checked. `Err` is a sentence for the person.
pub fn read_meraki_settings(
    config: Option<&Value>,
    secrets_text: Option<&str>,
    env: &EnvSource,
) -> Result<MerakiSettings, String> {
    let empty = Map::new();
    let config = config.and_then(Value::as_object).unwrap_or(&empty);
    let secret = env
        .encryption_secret()
        .unwrap_or_else(|| "secret".to_string());
    let previous = env.previous_encryption_secret();
    let secrets = match secrets_text {
        Some(raw) => decrypt_secrets_text(raw, Some(&secret), previous.as_deref())
            .map_err(|_| "The connection's credentials could not be read.".to_string())?,
        None => Map::new(),
    };
    Ok(MerakiSettings {
        region: read_text(config.get("region")),
        organization_id: read_organization_id(config.get("organizationId")),
        organization_name: meraki_text(config.get("organizationName"), 100),
        api_key: read_api_key(secrets.get("apiKey"))?,
    })
}

// ---------------------------------------------------------------------------------------------
// Which are devices here already (`NetworkControllerInventory`, `NetworkControllerDeviceAdd`).
// ---------------------------------------------------------------------------------------------

/// Candidates read, at most (`MAX_INVENTORY_CANDIDATES`).
const MAX_INVENTORY_CANDIDATES: i64 = 50_000;
/// The MACs a box's block holds (`MAC_BLOCK_SIZE`).
const MAC_BLOCK_SIZE: u64 = 64;

/// A network device here a controller's device may be (`ControllerInventoryCandidate`).
#[derive(Debug, Clone, Default)]
pub struct InventoryCandidate {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its address.
    pub hostname: Option<String>,
    /// Its serial number.
    pub serial_number: Option<String>,
    /// Its MAC.
    pub mac_address: Option<String>,
    /// Its system name.
    pub sys_name: Option<String>,
    /// Whether it is archived.
    pub is_archived: bool,
    /// What discovery read about it.
    pub discovered_details: Option<Value>,
}

/// The discovered value of `field` (`readNetworkDeviceDiscoveredDetails`).
fn discovered_value(details: Option<&Value>, field: &str) -> Option<String> {
    let value = details?.get(field)?.get("value")?.as_str()?;
    clean_discovered_text(Some(value), 255)
}

fn discovered_mac(details: Option<&Value>, field: &str) -> String {
    discovered_value(details, field)
        .and_then(|mac| normalize_mac(&mac))
        .unwrap_or_default()
}

/// `normalizeSystemName` (`DeviceNameRule`): a name, not padding, a placeholder or an address.
fn normalize_system_name(value: Option<&str>) -> Option<String> {
    let candidate = value?
        .trim_end_matches(|ch: char| ch == '\0' || ch.is_whitespace())
        .trim();
    if candidate.is_empty()
        || candidate
            .chars()
            .any(|ch| (ch as u32) < 0x20 || (0x7f..=0x9f).contains(&(ch as u32)))
    {
        return None;
    }
    const PLACEHOLDERS: [&str; 16] = [
        "localhost",
        "localhost.localdomain",
        "localhost4",
        "localhost4.localdomain4",
        "localhost6",
        "localhost6.localdomain6",
        "ip6-localhost",
        "ip6-loopback",
        "(none)",
        "none",
        "(unknown)",
        "unknown",
        "(null)",
        "null",
        "n/a",
        "-",
    ];
    if PLACEHOLDERS.contains(&candidate.to_lowercase().as_str()) || is_address_literal(candidate) {
        return None;
    }
    Some(candidate.to_string())
}

/// `isAddressLiteral`: an IPv4 address, or something spelled as an IPv6 one.
fn is_address_literal(value: &str) -> bool {
    if value.len() > 45 {
        return false;
    }
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() == 4
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    if !value
        .chars()
        .all(|ch| ch.is_ascii_hexdigit() || ch == ':' || ch == '.')
    {
        return false;
    }
    value.matches(':').count() >= 2
}

struct CandidateIdentity {
    serial: String,
    macs: Vec<String>,
    own_mac: String,
    names: HashSet<String>,
    address: String,
}

/// `identityOf`.
fn identity_of(candidate: &InventoryCandidate) -> CandidateIdentity {
    let details = candidate.discovered_details.as_ref();
    let mut macs = Vec::new();
    for mac in [
        candidate
            .mac_address
            .as_deref()
            .and_then(normalize_mac)
            .unwrap_or_default(),
        discovered_mac(details, "macAddress"),
    ] {
        if !mac.is_empty() && !macs.contains(&mac) {
            macs.push(mac);
        }
    }
    let mut names = HashSet::new();
    for name in [
        candidate.name.clone().unwrap_or_default(),
        normalize_system_name(candidate.sys_name.as_deref()).unwrap_or_default(),
        discovered_value(details, "sysName").unwrap_or_default(),
    ] {
        let key = to_name_key(&name);
        if !key.is_empty() {
            names.insert(key);
        }
    }
    let address = candidate
        .hostname
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    let own_mac = Some(discovered_mac(details, "ownMacAddress"))
        .filter(|mac| !mac.is_empty())
        .unwrap_or_else(|| discovered_mac(details, "scannedMacAddress"));
    CandidateIdentity {
        serial: to_serial_key(candidate.serial_number.as_deref().unwrap_or("")),
        macs,
        own_mac,
        names,
        address: if address.parse::<IpAddr>().is_ok() {
            address
        } else {
            String::new()
        },
    }
}

fn mac_number(mac: &str) -> Option<u64> {
    u64::from_str_radix(&mac.replace(':', ""), 16).ok()
}

/// `isInMacBlock`: `mac` is one of the box's block that starts at `base`.
fn is_in_mac_block(base: &str, mac: &str) -> bool {
    match (mac_number(base), mac_number(mac)) {
        (Some(base), Some(mac)) => mac >= base && mac - base < MAC_BLOCK_SIZE,
        _ => false,
    }
}

fn is_mac_of_box(device: &ControllerDevice, mac: &str) -> bool {
    !device.mac.is_empty() && is_in_mac_block(&device.mac, mac)
}

/// `isContradicted`: the device here has another serial, or MACs none of which are the box's.
fn is_contradicted(identity: &CandidateIdentity, device: &ControllerDevice) -> bool {
    if !identity.serial.is_empty()
        && !device.serial.is_empty()
        && identity.serial != to_serial_key(&device.serial)
    {
        return true;
    }
    !device.mac.is_empty()
        && !identity.macs.is_empty()
        && !identity.macs.iter().any(|mac| is_mac_of_box(device, mac))
}

fn count_by<'a>(keys: impl Iterator<Item = &'a str>) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::new();
    for key in keys.filter(|key| !key.is_empty()) {
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// `matchControllerDevices`: the controller's device each device here is, by id - by serial,
/// by MAC, by an address and name both unique, or by a unique name and a MAC of the box.
pub fn match_controller_devices<'a>(
    devices: &'a [ControllerDevice],
    candidates: &[InventoryCandidate],
) -> HashMap<String, &'a ControllerDevice> {
    let mut by_serial: HashMap<String, &ControllerDevice> = HashMap::new();
    let mut by_mac: HashMap<String, &ControllerDevice> = HashMap::new();
    let mut by_address: HashMap<String, &ControllerDevice> = HashMap::new();
    let mut by_name: HashMap<String, &ControllerDevice> = HashMap::new();
    for device in devices {
        let serial = to_serial_key(&device.serial);
        if !serial.is_empty() {
            by_serial.entry(serial).or_insert(device);
        }
        if !device.mac.is_empty() {
            by_mac.entry(device.mac.clone()).or_insert(device);
        }
        if !device.lan_ip.is_empty() {
            by_address.entry(device.lan_ip.clone()).or_insert(device);
        }
        let name = to_name_key(&device.name);
        if !name.is_empty() {
            by_name.entry(name).or_insert(device);
        }
    }
    let controller_names: Vec<String> = devices.iter().map(|d| to_name_key(&d.name)).collect();
    let controller_address_counts = count_by(devices.iter().map(|d| d.lan_ip.as_str()));
    let controller_name_counts = count_by(controller_names.iter().map(String::as_str));
    let mut seen = HashSet::new();
    let live: Vec<(&InventoryCandidate, CandidateIdentity)> = candidates
        .iter()
        .filter(|c| !c.id.trim().is_empty() && !c.is_archived && seen.insert(c.id.trim()))
        .map(|candidate| (candidate, identity_of(candidate)))
        .collect();
    let device_address_counts = count_by(live.iter().map(|(_, id)| id.address.as_str()));
    let device_name_counts = count_by(
        live.iter()
            .flat_map(|(_, id)| id.names.iter().map(String::as_str)),
    );
    let mut matches = HashMap::new();
    for (candidate, identity) in &live {
        let id = candidate.id.trim().to_string();
        if !identity.serial.is_empty() {
            if let Some(device) = by_serial.get(&identity.serial) {
                matches.insert(id, *device);
                continue;
            }
        }
        let by_mac_address = identity
            .macs
            .iter()
            .chain(std::iter::once(&identity.own_mac))
            .find_map(|mac| by_mac.get(mac));
        if let Some(device) = by_mac_address {
            if !is_contradicted(identity, device) {
                matches.insert(id, *device);
            }
            continue;
        }
        if !identity.address.is_empty() {
            if let Some(device) = by_address.get(&identity.address) {
                if controller_address_counts.get(identity.address.as_str()) == Some(&1)
                    && device_address_counts.get(identity.address.as_str()) == Some(&1)
                    && !device.name.is_empty()
                    && identity.names.contains(&to_name_key(&device.name))
                    && !is_contradicted(identity, device)
                {
                    matches.insert(id, *device);
                    continue;
                }
            }
        }
        let macs: Vec<&String> = identity
            .macs
            .iter()
            .chain(std::iter::once(&identity.own_mac))
            .filter(|mac| !mac.is_empty())
            .collect();
        let by_name_and_block = identity.names.iter().find_map(|name| {
            let device = by_name.get(name)?;
            (controller_name_counts.get(name.as_str()) == Some(&1)
                && device_name_counts.get(name.as_str()) == Some(&1)
                && macs.iter().any(|mac| is_mac_of_box(device, mac))
                && !is_contradicted(identity, device))
            .then_some(*device)
        });
        if let Some(device) = by_name_and_block {
            matches.insert(id, device);
        }
    }
    matches
}

/// What a project's device holds that a controller's device could be (`ControllerIdentityHolder`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IdentityHolder {
    /// Its serial number.
    pub serial_number: Option<String>,
    /// Its MAC.
    pub mac_address: Option<String>,
    /// The MAC discovery learned.
    pub learned_mac_address: Option<String>,
    /// Its address.
    pub hostname: Option<String>,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// How a controller's device can be added (`ControllerDeviceAddVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceAddVerdict {
    /// Not a kind an ask may add.
    NotOffered,
    /// A device here is it.
    AlreadyHere,
    /// An archived device here holds its serial or MAC.
    Archived,
    /// It has no LAN address to be polled at.
    WithoutAddress,
    /// A device here holds its serial, its MAC or its address, or one added before it does.
    Taken,
    /// It can be added.
    Addable,
}

#[derive(Default)]
struct Held {
    serials: HashSet<String>,
    macs: HashSet<String>,
    addresses: HashSet<String>,
}

impl Held {
    /// `holdInto`.
    fn hold(&mut self, holder: &IdentityHolder) {
        let serial = to_serial_key(holder.serial_number.as_deref().unwrap_or(""));
        if !serial.is_empty() {
            self.serials.insert(serial);
        }
        for mac in [&holder.mac_address, &holder.learned_mac_address] {
            if let Some(mac) = mac.as_deref().and_then(normalize_mac) {
                self.macs.insert(mac);
            }
        }
        let address = holder.hostname.as_deref().unwrap_or("").trim();
        if !address.is_empty() {
            self.addresses.insert(address.to_string());
        }
    }
}

fn is_addable_product_type(product_type: &str) -> bool {
    ADDABLE_CONTROLLER_PRODUCT_TYPES.contains(&product_type)
}

/// `judgeControllerDevices`: each device's verdict, by serial.
pub fn judge_controller_devices(
    devices: &[ControllerDevice],
    matched_serials: &HashSet<String>,
    holders: &[IdentityHolder],
) -> HashMap<String, DeviceAddVerdict> {
    let (mut live, mut archived) = (Held::default(), Held::default());
    for holder in holders {
        if holder.is_archived {
            archived.hold(holder);
        } else {
            live.hold(holder);
        }
    }
    let mut claimed: HashSet<String> = HashSet::new();
    let mut verdicts = HashMap::new();
    for device in devices {
        let serial = to_serial_key(&device.serial);
        if serial.is_empty() || verdicts.contains_key(&device.serial) {
            continue;
        }
        let holds_mac = |held: &Held| !device.mac.is_empty() && held.macs.contains(&device.mac);
        let verdict = if !is_addable_product_type(&device.product_type) {
            DeviceAddVerdict::NotOffered
        } else if matched_serials.contains(&serial) {
            DeviceAddVerdict::AlreadyHere
        } else if archived.serials.contains(&serial) || holds_mac(&archived) {
            DeviceAddVerdict::Archived
        } else if device.lan_ip.is_empty() {
            DeviceAddVerdict::WithoutAddress
        } else if live.serials.contains(&serial)
            || holds_mac(&live)
            || live.addresses.contains(&device.lan_ip)
            || archived.addresses.contains(&device.lan_ip)
            || claimed.contains(&device.lan_ip)
        {
            DeviceAddVerdict::Taken
        } else {
            DeviceAddVerdict::Addable
        };
        if verdict == DeviceAddVerdict::Addable {
            claimed.insert(device.lan_ip.clone());
        }
        verdicts.insert(device.serial.clone(), verdict);
    }
    verdicts
}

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

/// `buildReadingOf` / `buildControllerReading`: what Meraki says the box is, as discovered
/// details keep it under `controller`.
pub fn controller_reading(
    device: &ControllerDevice,
    connection_id: Uuid,
    connection_name: &str,
    read_at: DateTime<Utc>,
) -> Option<Value> {
    let mut values = Map::new();
    for (field, value, max) in [
        ("name", &device.name, 100),
        ("model", &device.model, 100),
        ("serialNumber", &device.serial, 100),
        ("macAddress", &device.mac, 17),
        ("ipAddress", &device.lan_ip, 45),
        ("firmwareVersion", &device.firmware, 100),
        ("productType", &device.product_type, 32),
        ("networkName", &device.network_name, 100),
        ("address", &device.address, 255),
    ] {
        let kept = match field {
            "macAddress" => normalize_mac(substring_utf16(value, 1024)),
            "ipAddress" => clean_discovered_text(Some(value.as_str()), max)
                .filter(|text| text.parse::<IpAddr>().is_ok()),
            "productType" => clean_discovered_text(Some(value.as_str()), max)
                .filter(|text| NETWORK_CONTROLLER_PRODUCT_TYPES.contains(&text.as_str())),
            _ => clean_discovered_text(Some(value.as_str()), max),
        };
        if let Some(kept) = kept {
            values.insert(field.to_string(), json!(kept));
        }
    }
    if values.is_empty() {
        return None;
    }
    let mut read_by = json!({ "type": "networkController", "id": connection_id.to_string() });
    if let Some(name) = clean_discovered_text(Some(connection_name), 100) {
        read_by["name"] = json!(name);
    }
    Some(json!({
        "provider": "meraki",
        "readBy": read_by,
        "readAt": iso(read_at),
        "values": values,
    }))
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
            ListError::Provider(message) => Self::Provider(message),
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
            if let Err(err) = enqueue_read(self.pool, connection_id, now).await {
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
        let candidates = self
            .find_candidates(project_id, connection_id, devices)
            .await?;
        let matched: HashSet<String> = match_controller_devices(devices, &candidates)
            .values()
            .map(|device| to_serial_key(&device.serial))
            .filter(|serial| !serial.is_empty())
            .collect();
        let holders = self.find_holders(project_id, devices).await?;
        let verdicts = judge_controller_devices(devices, &matched, &holders);
        Ok(plan_device_add(
            devices,
            &verdicts,
            &request.product_types,
            MAX_DEVICES_PER_CONTROLLER_DEVICE_ADD,
        ))
    }

    /// `NetworkDeviceService.findControllerMatchCandidates`.
    async fn find_candidates(
        &self,
        project_id: Uuid,
        connection_id: Uuid,
        devices: &[ControllerDevice],
    ) -> Result<Vec<InventoryCandidate>, sqlx::Error> {
        let mut serials: Vec<String> = Vec::new();
        let mut macs: Vec<String> = Vec::new();
        let mut addresses: Vec<String> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for device in devices {
            let serial = to_serial_key(&device.serial);
            if !serial.is_empty() && !serials.contains(&serial) {
                serials.push(serial);
            }
            if !device.mac.is_empty() && !macs.contains(&device.mac) {
                macs.push(device.mac.clone());
            }
            if !device.lan_ip.is_empty() && !addresses.contains(&device.lan_ip) {
                addresses.push(device.lan_ip.clone());
            }
            let name = to_name_key(&device.name);
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        let rows = sqlx::query(
            r#"SELECT nd."_id"::text AS "id", nd."name", nd."hostname", nd."serialNumber",
                 nd."macAddress", nd."sysName", COALESCE(nd."isArchived", false) AS "isArchived",
                 nd."discoveredDetails"
               FROM "NetworkDevice" AS nd
               WHERE nd."projectId" = $1 AND nd."deletedAt" IS NULL AND nd."isArchived" = false
                 AND (
                   upper(btrim(nd."serialNumber")) = ANY($2::text[])
                   OR lower(nd."macAddress") = ANY($3::text[])
                   OR nd."hostname" = ANY($4::text[])
                   OR (nd."discoveredDetails" -> 'macAddress' ->> 'value') = ANY($3::text[])
                   OR (nd."discoveredDetails" -> 'ownMacAddress' ->> 'value') = ANY($3::text[])
                   OR (nd."discoveredDetails" -> 'scannedMacAddress' ->> 'value') = ANY($3::text[])
                   OR (nd."discoveredDetails" -> 'controller' -> 'readBy' ->> 'id') = $5
                   OR (nd."discoveredDetails" -> 'controllerLinks' -> 'readBy' ->> 'id') = $5
                   OR lower(btrim(nd."name")) = ANY($7::text[])
                   OR lower(btrim(nd."sysName")) = ANY($7::text[])
                   OR lower(btrim(nd."discoveredDetails" -> 'sysName' ->> 'value')) = ANY($7::text[])
                 )
               LIMIT $6"#,
        )
        .bind(project_id)
        .bind(&serials)
        .bind(&macs)
        .bind(&addresses)
        .bind(connection_id.to_string())
        .bind(MAX_INVENTORY_CANDIDATES)
        .bind(&names)
        .fetch_all(self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(InventoryCandidate {
                    id: row.try_get("id")?,
                    name: row.try_get("name")?,
                    hostname: row.try_get("hostname")?,
                    serial_number: row.try_get("serialNumber")?,
                    mac_address: row.try_get("macAddress")?,
                    sys_name: row.try_get("sysName")?,
                    is_archived: row.try_get("isArchived")?,
                    discovered_details: row.try_get("discoveredDetails")?,
                })
            })
            .collect()
    }

    /// `findHolders` (`NetworkDeviceService.findControllerIdentityHolders`): the project's
    /// devices, archived ones included, holding an addable device's serial, MAC or address.
    async fn find_holders(
        &self,
        project_id: Uuid,
        devices: &[ControllerDevice],
    ) -> Result<Vec<IdentityHolder>, sqlx::Error> {
        let mut serials: Vec<String> = Vec::new();
        let mut macs: Vec<String> = Vec::new();
        let mut addresses: Vec<String> = Vec::new();
        for device in devices
            .iter()
            .filter(|device| is_addable_product_type(&device.product_type))
        {
            let serial = to_serial_key(&device.serial);
            if !serial.is_empty() && !serials.contains(&serial) {
                serials.push(serial);
            }
            if !device.mac.is_empty() && !macs.contains(&device.mac) {
                macs.push(device.mac.clone());
            }
            if !device.lan_ip.is_empty() && !addresses.contains(&device.lan_ip) {
                addresses.push(device.lan_ip.clone());
            }
        }
        if serials.is_empty() && macs.is_empty() && addresses.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT nd."serialNumber", nd."macAddress",
                 (nd."discoveredDetails" -> 'macAddress' ->> 'value') AS "learnedMacAddress",
                 nd."hostname", COALESCE(nd."isArchived", false) AS "isArchived"
               FROM "NetworkDevice" AS nd
               WHERE nd."projectId" = $1 AND nd."deletedAt" IS NULL
                 AND (
                   upper(btrim(nd."serialNumber")) = ANY($2::text[])
                   OR lower(nd."macAddress") = ANY($3::text[])
                   OR (nd."discoveredDetails" -> 'macAddress' ->> 'value') = ANY($3::text[])
                   OR nd."hostname" = ANY($4::text[])
                 )
               LIMIT $5"#,
        )
        .bind(project_id)
        .bind(&serials)
        .bind(&macs)
        .bind(&addresses)
        .bind(MAX_INVENTORY_CANDIDATES)
        .fetch_all(self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(IdentityHolder {
                    serial_number: row.try_get("serialNumber")?,
                    mac_address: row.try_get("macAddress")?,
                    learned_mac_address: row.try_get("learnedMacAddress")?,
                    hostname: row.try_get("hostname")?,
                    is_archived: row.try_get("isArchived")?,
                })
            })
            .collect()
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
async fn enqueue_read(
    pool: &PgPool,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    let mut job = EnqueueJob::new(
        "Worker",
        json!({
            "jobName": NETWORK_CONTROLLER_READ_JOB,
            "data": { "connectionId": connection_id.to_string() },
        }),
    );
    job.max_attempts = 1;
    job.idempotency_key = Some(format!(
        "network-controller-read-{connection_id}-{}",
        now.timestamp_millis() / 60_000
    ));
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
    fn devices_are_judged_by_what_the_project_holds() {
        let devices = vec![
            device("Q1", "switch", "10.0.0.1", "aa:bb:cc:00:00:01", "HQ"),
            device("Q2", "switch", "10.0.0.2", "", "HQ"),
            device("Q3", "switch", "", "", "HQ"),
            device("Q4", "switch", "10.0.0.4", "", "HQ"),
            device("Q5", "switch", "10.0.0.4", "", "HQ"),
            device("Q6", "sensor", "10.0.0.6", "", "HQ"),
            device("Q7", "switch", "10.0.0.7", "aa:bb:cc:00:00:07", "HQ"),
            device("Q8", "switch", "10.0.0.8", "", "HQ"),
        ];
        let matched: HashSet<String> = ["Q1".to_string()].into_iter().collect();
        let holders = vec![
            IdentityHolder {
                hostname: Some("10.0.0.2".to_string()),
                ..IdentityHolder::default()
            },
            IdentityHolder {
                learned_mac_address: Some("AA-BB-CC-00-00-07".to_string()),
                is_archived: true,
                ..IdentityHolder::default()
            },
            IdentityHolder {
                serial_number: Some(" q8 ".to_string()),
                ..IdentityHolder::default()
            },
        ];
        let verdicts = judge_controller_devices(&devices, &matched, &holders);
        assert_eq!(verdicts.get("Q1"), Some(&DeviceAddVerdict::AlreadyHere));
        assert_eq!(verdicts.get("Q2"), Some(&DeviceAddVerdict::Taken));
        assert_eq!(verdicts.get("Q3"), Some(&DeviceAddVerdict::WithoutAddress));
        assert_eq!(verdicts.get("Q4"), Some(&DeviceAddVerdict::Addable));
        assert_eq!(
            verdicts.get("Q5"),
            Some(&DeviceAddVerdict::Taken),
            "Q4 took it"
        );
        assert_eq!(verdicts.get("Q6"), Some(&DeviceAddVerdict::NotOffered));
        assert_eq!(verdicts.get("Q7"), Some(&DeviceAddVerdict::Archived));
        assert_eq!(
            verdicts.get("Q8"),
            Some(&DeviceAddVerdict::Taken),
            "a live holder"
        );
        let plan = plan_device_add(&devices, &verdicts, &["switch".to_string()], 5000);
        assert_eq!(plan.to_add.len(), 1);
        assert_eq!((plan.without_address, plan.taken, plan.archived), (1, 3, 1));
    }

    #[test]
    fn a_device_here_is_matched_by_serial_mac_or_address_and_name() {
        let devices = vec![
            device("Q1", "switch", "10.0.0.1", "aa:bb:cc:00:00:00", "HQ"),
            device("Q2", "switch", "10.0.0.2", "aa:bb:cc:00:01:00", "HQ"),
            device("Q3", "switch", "10.0.0.3", "", "HQ"),
        ];
        let candidates = vec![
            InventoryCandidate {
                id: "a".to_string(),
                serial_number: Some("q1".to_string()),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: "b".to_string(),
                discovered_details: Some(json!({"ownMacAddress": {"value": "aa:bb:cc:00:01:00"}})),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: "c".to_string(),
                name: Some("DEV-Q3".to_string()),
                hostname: Some("10.0.0.3".to_string()),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: "d".to_string(),
                hostname: Some("10.0.0.1".to_string()),
                name: Some("another".to_string()),
                ..InventoryCandidate::default()
            },
        ];
        let matches = match_controller_devices(&devices, &candidates);
        assert_eq!(matches.get("a").map(|d| d.serial.as_str()), Some("Q1"));
        assert_eq!(matches.get("b").map(|d| d.serial.as_str()), Some("Q2"));
        assert_eq!(matches.get("c").map(|d| d.serial.as_str()), Some("Q3"));
        assert!(
            !matches.contains_key("d"),
            "an address with another name is no match"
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
    fn a_state_reads_back_what_it_wrote_and_a_former_list_is_counted() -> Result<(), &'static str> {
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
        let read = DeviceAddState::read(Some(&state.to_json())).ok_or("it reads back")?;
        assert_eq!(read.failure_reasons[0].count, 2);
        assert!(read.is_under_way(Utc::now()));
        let mut former = state.to_json();
        former["failureReasons"] = Value::Null;
        former["failures"] = json!([{"name": "a", "reason": "x"}, {"name": "b", "reason": "x"}]);
        let read = DeviceAddState::read(Some(&former)).ok_or("it reads back")?;
        assert_eq!(read.failure_reasons[0].names, vec!["a", "b"]);
        assert_eq!(
            normalize_mac("0xAABB.CCDD.EEFF").as_deref(),
            Some("aa:bb:cc:dd:ee:ff")
        );
        Ok(())
    }

    #[test]
    fn meraki_text_and_links_are_read_as_node_reads_them() {
        assert_eq!(meraki_text(Some(&json!("  a\u{7}\n b  ")), 10), "a b");
        assert_eq!(meraki_text(Some(&json!(12)), 10), "12");
        assert_eq!(
            next_link(Some(
                r#"<https://api.meraki.com/api/v1/x?startingAfter=1>; rel="next""#
            ))
            .as_deref(),
            Some("https://api.meraki.com/api/v1/x?startingAfter=1")
        );
        let global = MerakiEndpoint::of_region("global");
        assert!(global.is_allowed("https://n123.meraki.com/api/v1/organizations"));
        assert!(!global.is_allowed("https://evil.example/api/v1/organizations"));
        assert!(!global.is_allowed("http://api.meraki.com/api/v1/organizations"));
        assert_eq!(role_key_of("wireless"), Some("wirelessAccessPoint"));
    }
}
