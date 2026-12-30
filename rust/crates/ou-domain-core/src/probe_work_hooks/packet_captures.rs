//! A probe's packet captures (`PacketCapture`), as Node's `PacketCaptureService` starts them:
//! everything a capture is started with is checked against what its probe last reported, so a
//! capture the probe could not run is refused while the person is still on the form rather than
//! failed a minute later - captures turned on and tcpdump installed, an interface the probe
//! offers, a filter BPF can be, limits inside the probe's maximums, and a capture slot free. The
//! capture is saved Pending under a name that says what it captures, without any result, and its
//! probe hears of it within seconds. A deleted capture's file goes with it.
//!
//! That the probe is the project's own (never a global one) and the device the project's is the
//! check every write of a capture gets (`ou_model_hooks::service_references`).

use crate::probe_pending_work::{self, feature};
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, PgRow,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// `GLOBAL_PROBE_MESSAGE`.
pub const GLOBAL_PROBE_MESSAGE: &str = "Packet captures run only on your project's own probes. A global probe carries other projects' traffic, so it never captures.";
/// `PROBE_NOT_FOUND_MESSAGE`.
pub const PROBE_NOT_FOUND_MESSAGE: &str = "Probe not found.";
/// `CAPABILITY_NOT_REPORTED_MESSAGE`.
pub const CAPABILITY_NOT_REPORTED_MESSAGE: &str = "This probe has not said whether it can capture packets. Update it to the latest version, then turn packet capture on with PROBE_PACKET_CAPTURE_ENABLED=true.";
/// `CAPTURE_TURNED_OFF_MESSAGE`.
pub const CAPTURE_TURNED_OFF_MESSAGE: &str = "Packet capture is turned off on this probe. Whoever runs the probe can turn it on with PROBE_PACKET_CAPTURE_ENABLED=true.";
/// `TOOL_MISSING_MESSAGE`.
pub const TOOL_MISSING_MESSAGE: &str = "tcpdump is not installed on this probe. Run the official probe image, or install tcpdump where the probe runs.";
/// `NO_INTERFACES_MESSAGE`.
pub const NO_INTERFACES_MESSAGE: &str =
    "This probe reported no network interfaces it can capture on.";

/// `PACKET_CAPTURE_MAX_ACTIVE_PER_PROBE`: captures a probe runs at once.
pub const PACKET_CAPTURE_MAX_ACTIVE_PER_PROBE: u64 = 2;
/// `PACKET_CAPTURE_MAX_FILTER_LENGTH`.
pub const PACKET_CAPTURE_MAX_FILTER_LENGTH: usize = 500;
/// `MAX_REPORTED_INTERFACES`.
const MAX_REPORTED_INTERFACES: usize = 128;
/// `ColumnLength.ShortText`: the most a capture's name holds.
const SHORT_TEXT: usize = 100;

const MIN_DURATION_IN_SECONDS: i64 = 5;
const DEFAULT_DURATION_IN_SECONDS: i64 = 60;
const MAX_DURATION_IN_SECONDS: i64 = 30 * 60;
const MIN_PACKETS: i64 = 1;
const DEFAULT_MAX_PACKETS: i64 = 100_000;
const MAX_PACKETS: i64 = 1_000_000;
const MIN_FILE_SIZE_IN_MB: i64 = 1;
const DEFAULT_FILE_SIZE_IN_MB: i64 = 10;
const MAX_FILE_SIZE_IN_MB: i64 = 25;

/// `PacketCaptureStatus.Pending`.
pub const PENDING: &str = "Pending";
/// `PacketCaptureStatus.Running`.
pub const RUNNING: &str = "Running";

/// What the probe and the server write once the capture runs: a capture never starts with them.
const RUN_COLUMNS: &[&str] = &[
    "statusMessage",
    "endReason",
    "startedAt",
    "completedAt",
    "stopRequestedAt",
    "packetCount",
    "fileSizeInBytes",
];

const PROBE_KEYS: &[&str] = &["probeId", "probe"];
const DEVICE_KEYS: &[&str] = &["networkDeviceId", "networkDevice"];
const PROJECT_KEYS: &[&str] = &["projectId", "project"];
const FILE_KEYS: &[&str] = &["fileId", "file"];

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn id_of(row: &PgRow, key: &str) -> Option<String> {
    row.get(key).and_then(relation_id::read)
}

/// The most a capture may ask for, as the probe allows it (`PacketCaptureLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureLimits {
    pub max_duration_in_seconds: i64,
    pub max_packets: i64,
    pub max_file_size_in_mb: i64,
}

/// `lowerTo`: what the probe reported, when it is a whole number at least the minimum, never
/// above the hard maximum.
fn lower_to(hard_maximum: i64, minimum: i64, reported: Option<&Value>) -> i64 {
    match reported.and_then(Value::as_f64) {
        Some(value) if value.fract() == 0.0 && value >= minimum as f64 => {
            (value as i64).min(hard_maximum)
        }
        _ => hard_maximum,
    }
}

/// `PacketCaptureLimitsUtil.getMaximums`.
fn maximums(reported: Option<&Map<String, Value>>) -> CaptureLimits {
    let get = |key: &str| reported.and_then(|limits| limits.get(key));
    CaptureLimits {
        max_duration_in_seconds: lower_to(
            MAX_DURATION_IN_SECONDS,
            MIN_DURATION_IN_SECONDS,
            get("maxDurationInSeconds"),
        ),
        max_packets: lower_to(MAX_PACKETS, MIN_PACKETS, get("maxPackets")),
        max_file_size_in_mb: lower_to(
            MAX_FILE_SIZE_IN_MB,
            MIN_FILE_SIZE_IN_MB,
            get("maxFileSizeInMB"),
        ),
    }
}

/// What a probe reported about packet capture, as far as starting one reads it
/// (`PacketCaptureCapabilityUtil.sanitize`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    pub is_enabled: bool,
    pub is_tool_available: bool,
    /// The interfaces it offers, by name, each once.
    pub interfaces: Vec<String>,
    pub limits: CaptureLimits,
}

/// `PacketCaptureCapabilityUtil.isInterfaceName`: `^[A-Za-z0-9][A-Za-z0-9._:@+-]{0,63}$`.
fn is_interface_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || "._:@+-".contains(c))
}

/// `PacketCaptureCapabilityUtil.parse`: the report, or `None` when it is no report at all.
pub fn parse_capability(value: Option<&Value>) -> Option<Capability> {
    let report = value?.as_object()?;
    let is_enabled = report.get("isEnabled")?.as_bool()?;
    if !is_enabled {
        return Some(Capability {
            is_enabled: false,
            is_tool_available: false,
            interfaces: Vec::new(),
            limits: maximums(None),
        });
    }
    let mut interfaces: Vec<String> = Vec::new();
    for reported in report
        .get("interfaces")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        if interfaces.len() >= MAX_REPORTED_INTERFACES {
            break;
        }
        let Some(name) = reported
            .as_object()
            .and_then(|interface| interface.get("name"))
            .and_then(Value::as_str)
            .filter(|name| is_interface_name(name))
        else {
            continue;
        };
        if !interfaces.iter().any(|seen| seen == name) {
            interfaces.push(name.to_string());
        }
    }
    Some(Capability {
        is_enabled: true,
        is_tool_available: report.get("isToolAvailable") == Some(&Value::Bool(true)),
        interfaces,
        limits: maximums(report.get("limits").and_then(Value::as_object)),
    })
}

/// `PacketCaptureService.assertCanCapture`: the probe's report, or the refusal that says what
/// is missing, in the order someone would fix it.
pub fn assert_can_capture(capability: Option<&Value>) -> Result<Capability, DbError> {
    let refuse = |message: &str| DbError::BadData(message.to_string());
    let capability =
        parse_capability(capability).ok_or_else(|| refuse(CAPABILITY_NOT_REPORTED_MESSAGE))?;
    if !capability.is_enabled {
        return Err(refuse(CAPTURE_TURNED_OFF_MESSAGE));
    }
    if !capability.is_tool_available {
        return Err(refuse(TOOL_MISSING_MESSAGE));
    }
    if capability.interfaces.is_empty() {
        return Err(refuse(NO_INTERFACES_MESSAGE));
    }
    Ok(capability)
}

/// `PacketCaptureFilterUtil.normalize`: trimmed, runs of spaces made one.
pub fn normalize_filter(expression: &str) -> String {
    let trimmed = js::trim(expression);
    let mut normalized = String::with_capacity(trimmed.len());
    let mut last_was_space = false;
    for c in trimmed.chars() {
        if c == ' ' {
            if !last_was_space {
                normalized.push(' ');
            }
            last_was_space = true;
        } else {
            normalized.push(c);
            last_was_space = false;
        }
    }
    normalized
}

/// Every character a BPF filter is written with.
fn is_filter_character(c: char) -> bool {
    c.is_ascii_alphanumeric() || " .:/()[]!&|<>=+*%^_-".contains(c)
}

/// `findBracketError`: the first bracket that is not closed, closed twice or out of turn.
fn bracket_error(filter: &str) -> Option<String> {
    let mut open: Vec<char> = Vec::new();
    for (at, c) in filter.char_indices() {
        match c {
            '(' | '[' => open.push(c),
            ')' | ']' => {
                let expected = if c == ')' { '(' } else { '[' };
                if open.last() != Some(&expected) {
                    return Some(format!(
                        "The filter closes a \"{c}\" that was never opened."
                    ));
                }
                open.pop();
                if c == ')' && filter[..at].trim_end().ends_with('(') {
                    return Some("The filter has an empty \"()\".".to_string());
                }
            }
            _ => {}
        }
    }
    open.last()
        .map(|c| format!("The filter has a \"{c}\" that is never closed."))
}

/// `PacketCaptureFilterUtil.validate`: what is wrong with a BPF expression, in words, or `None`
/// when nothing this side of tcpdump can tell. No filter keeps every packet.
pub fn filter_error(expression: Option<&Value>) -> Option<String> {
    let expression = match expression {
        None | Some(Value::Null) => return None,
        Some(Value::String(expression)) => expression,
        Some(_) => return Some("The filter must be text.".to_string()),
    };
    if expression
        .chars()
        .any(|c| (c as u32) < 32 || c as u32 == 127)
    {
        return Some("Write the filter on one line.".to_string());
    }
    let filter = normalize_filter(expression);
    if filter.is_empty() {
        return None;
    }
    if js::length(&filter) > PACKET_CAPTURE_MAX_FILTER_LENGTH {
        return Some(format!(
            "The filter is longer than {PACKET_CAPTURE_MAX_FILTER_LENGTH} characters."
        ));
    }
    if let Some(c) = filter.chars().find(|c| !is_filter_character(*c)) {
        return Some(format!(
            "The filter can't contain \"{c}\". A BPF filter is written with letters, numbers, spaces and . : / ( ) [ ] ! & | < > = + - * % ^ _"
        ));
    }
    if filter.starts_with('-') {
        return Some("The filter can't start with \"-\".".to_string());
    }
    if let Some(error) = bracket_error(&filter) {
        return Some(error);
    }
    let words: Vec<&str> = filter
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|word| !word.is_empty())
        .collect();
    let joining = ["and", "or", "&&", "||"];
    if let Some(first) = words
        .first()
        .filter(|w| joining.contains(&w.to_lowercase().as_str()))
    {
        return Some(format!("The filter can't start with \"{first}\"."));
    }
    if let Some(last) = words.last().filter(|w| {
        joining.contains(&w.to_lowercase().as_str())
            || ["not", "!"].contains(&w.to_lowercase().as_str())
    }) {
        return Some(format!(
            "The filter ends with \"{last}\": add what should follow it."
        ));
    }
    None
}

/// `PacketCaptureLimitsUtil.describeDuration`: "30 minutes", "1 minute 5 seconds".
fn describe_duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (minutes, remainder) = (seconds / 60, seconds % 60);
    let minute_text = if minutes == 1 {
        "1 minute".to_string()
    } else {
        format!("{minutes} minutes")
    };
    let second_text = if remainder == 1 {
        "1 second".to_string()
    } else {
        format!("{remainder} seconds")
    };
    match (minutes, remainder) {
        (0, _) => second_text,
        (_, 0) => minute_text,
        _ => format!("{minute_text} {second_text}"),
    }
}

/// `toLocaleString("en-US")` of a whole number: thousands separated by commas.
fn with_commas(value: i64) -> String {
    let digits = value.abs().to_string();
    let mut out = String::new();
    for (at, c) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if value < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// One limit as `readWholeNumber` reads it: its default when left out, or the refusal.
struct LimitRule<'a> {
    value: Option<&'a Value>,
    default_value: i64,
    min: i64,
    max: i64,
    too_low: String,
    too_high: String,
    not_a_number: &'static str,
}

fn read_whole_number(rule: LimitRule<'_>) -> Result<i64, String> {
    let value = match rule.value {
        None | Some(Value::Null) => return Ok(rule.default_value),
        Some(Value::String(text)) if text.is_empty() => return Ok(rule.default_value),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if !js::trim(text).is_empty() => {
            js::string_to_number(js::trim(text))
        }
        Some(_) => f64::NAN,
    };
    if !value.is_finite() || value.fract() != 0.0 {
        return Err(rule.not_a_number.to_string());
    }
    if value < rule.min as f64 {
        return Err(rule.too_low);
    }
    if value > rule.max as f64 {
        return Err(rule.too_high);
    }
    Ok(value as i64)
}

/// `PacketCaptureLimitsUtil.check`: the limits asked for, each its default when left out, held
/// to the probe's maximums, or the first that is not acceptable, in words.
pub fn check_limits(data: &PgRow, probe_maximums: CaptureLimits) -> Result<CaptureLimits, String> {
    let maximums = probe_maximums;
    let duration = read_whole_number(LimitRule {
        value: data.get("maxDurationInSeconds"),
        default_value: DEFAULT_DURATION_IN_SECONDS.min(maximums.max_duration_in_seconds),
        min: MIN_DURATION_IN_SECONDS,
        max: maximums.max_duration_in_seconds,
        too_low: format!("A capture runs for at least {MIN_DURATION_IN_SECONDS} seconds."),
        too_high: if maximums.max_duration_in_seconds < MAX_DURATION_IN_SECONDS {
            format!(
                "This probe allows captures of at most {}.",
                describe_duration(maximums.max_duration_in_seconds)
            )
        } else {
            format!(
                "A capture runs for at most {}.",
                describe_duration(MAX_DURATION_IN_SECONDS)
            )
        },
        not_a_number: "The duration must be a whole number of seconds.",
    })?;
    let packets = read_whole_number(LimitRule {
        value: data.get("maxPackets"),
        default_value: DEFAULT_MAX_PACKETS.min(maximums.max_packets),
        min: MIN_PACKETS,
        max: maximums.max_packets,
        too_low: format!("A capture stops after at least {MIN_PACKETS} packet."),
        too_high: format!(
            "A capture stops after at most {} packets.",
            with_commas(maximums.max_packets)
        ),
        not_a_number: "The packet limit must be a whole number.",
    })?;
    let file_size = read_whole_number(LimitRule {
        value: data.get("maxFileSizeInMB"),
        default_value: DEFAULT_FILE_SIZE_IN_MB.min(maximums.max_file_size_in_mb),
        min: MIN_FILE_SIZE_IN_MB,
        max: maximums.max_file_size_in_mb,
        too_low: format!("A capture file is at least {MIN_FILE_SIZE_IN_MB}\u{a0}MB."),
        too_high: if maximums.max_file_size_in_mb < MAX_FILE_SIZE_IN_MB {
            format!(
                "This probe allows capture files of at most {}\u{a0}MB.",
                maximums.max_file_size_in_mb
            )
        } else {
            format!("A capture file is at most {MAX_FILE_SIZE_IN_MB}\u{a0}MB.")
        },
        not_a_number: "The file size limit must be a whole number of megabytes.",
    })?;
    Ok(CaptureLimits {
        max_duration_in_seconds: duration,
        max_packets: packets,
        max_file_size_in_mb: file_size,
    })
}

/// `getPacketCaptureName`: "eth0: host 10.0.0.5", cut to fit its column.
pub fn capture_name(interface_name: &str, bpf_filter: &str) -> String {
    let filter = if bpf_filter.is_empty() {
        "all traffic"
    } else {
        bpf_filter
    };
    let name = format!("{interface_name}: {filter}");
    if js::length(&name) > SHORT_TEXT {
        format!("{}…", js::slice(&name, SHORT_TEXT - 1))
    } else {
        name
    }
}

async fn find_one(
    ctx: HookContext<'_>,
    table_name: &str,
    query: Value,
    columns: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table metadata missing.")))?;
    let query = query.as_object().cloned().unwrap_or_default();
    let select: Map<String, Value> = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// The files of the captures a delete removes, by capture.
struct CaptureFiles(Vec<(Uuid, String)>);

/// The hooks of `PacketCapture`.
#[derive(Clone, Default)]
pub struct PacketCaptureHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for PacketCaptureHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PacketCaptureHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl PacketCaptureHooks {
    /// The hooks, waking probes through `cache` when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for PacketCaptureHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let refuse = |message: String| DbError::BadData(message);
        let data = &mut create_by.data;
        let probe_id = relation_id::read_consistent(data, PROBE_KEYS, "Probe")?
            .ok_or_else(|| refuse("Pick the probe to capture on.".to_string()))?;
        let project = relation_id::read_consistent(data, PROJECT_KEYS, "Project")?
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| refuse(PROBE_NOT_FOUND_MESSAGE.to_string()))?;
        let probe = find_one(
            ctx,
            "Probe",
            json!({ "_id": probe_id }),
            &[
                "_id",
                "projectId",
                "isGlobalProbe",
                "packetCaptureCapability",
            ],
        )
        .await?
        .ok_or_else(|| refuse(PROBE_NOT_FOUND_MESSAGE.to_string()))?;
        let probe_project = id_of(&probe, "projectId");
        if probe.get("isGlobalProbe") == Some(&Value::Bool(true)) || probe_project.is_none() {
            return Err(refuse(GLOBAL_PROBE_MESSAGE.to_string()));
        }
        // A probe of another project answers exactly as one that does not exist.
        if !probe_project.is_some_and(|owner| owner.eq_ignore_ascii_case(&project)) {
            return Err(refuse(PROBE_NOT_FOUND_MESSAGE.to_string()));
        }
        let capability = assert_can_capture(probe.get("packetCaptureCapability"))?;
        let interface_name = data
            .get("interfaceName")
            .and_then(Value::as_str)
            .map(|name| js::trim(name).to_string())
            .unwrap_or_default();
        if interface_name.is_empty() {
            return Err(refuse(
                "Pick the network interface to capture on.".to_string(),
            ));
        }
        if !capability.interfaces.contains(&interface_name) {
            return Err(refuse(format!(
                "This probe has no network interface named \"{interface_name}\". Pick one of the interfaces it reported."
            )));
        }
        if let Some(error) = filter_error(data.get("bpfFilter")) {
            return Err(refuse(error));
        }
        let bpf_filter = normalize_filter(
            data.get("bpfFilter")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let limits = check_limits(data, capability.limits).map_err(refuse)?;
        let device = relation_id::read_consistent(data, DEVICE_KEYS, "Network Device")?;
        if let Some(device) = &device {
            let found = find_one(
                ctx,
                "NetworkDevice",
                json!({ "_id": device }),
                &["_id", "projectId"],
            )
            .await?;
            let same_project = found
                .and_then(|found| id_of(&found, "projectId"))
                .is_some_and(|owner| owner.eq_ignore_ascii_case(&project));
            if !same_project {
                return Err(refuse("Network Device not found.".to_string()));
            }
        }
        // Last, after every cheaper refusal: the one check that counts rows. Two people taking
        // the last free slot at the same moment can both get it; the probe then runs them one
        // after the other.
        let active = ctx
            .service
            .count_by(
                ctx.table,
                json!({ "probeId": probe_id, "status": { "_type": "Includes", "value": [PENDING, RUNNING] } })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                Some(PACKET_CAPTURE_MAX_ACTIVE_PER_PROBE),
                &root_no_hooks(),
                false,
            )
            .await?;
        if active.count >= PACKET_CAPTURE_MAX_ACTIVE_PER_PROBE {
            return Err(refuse(format!(
                "This probe is already running {PACKET_CAPTURE_MAX_ACTIVE_PER_PROBE} packet captures. Wait for one to finish, or stop one, and try again."
            )));
        }
        if !data.contains_key("projectId") {
            data.insert("projectId".to_string(), Value::String(project));
        }
        data.remove("project");
        relation_id::stamp(data, PROBE_KEYS, Some(probe_id.as_str()));
        relation_id::stamp(data, DEVICE_KEYS, device.as_deref());
        // A capture starts with no file: the probe's upload writes it. Left out of the write,
        // never stamped null, which nobody may create.
        for key in FILE_KEYS {
            data.remove(*key);
        }
        data.insert(
            "name".to_string(),
            Value::String(capture_name(&interface_name, &bpf_filter)),
        );
        data.insert("interfaceName".to_string(), Value::String(interface_name));
        data.insert("bpfFilter".to_string(), Value::String(bpf_filter));
        data.insert(
            "maxDurationInSeconds".to_string(),
            json!(limits.max_duration_in_seconds),
        );
        data.insert("maxPackets".to_string(), json!(limits.max_packets));
        data.insert(
            "maxFileSizeInMB".to_string(),
            json!(limits.max_file_size_in_mb),
        );
        data.insert("status".to_string(), Value::String(PENDING.to_string()));
        for column in RUN_COLUMNS {
            data.remove(*column);
        }
        Ok(OnCreate::new(create_by))
    }

    /// The probe hears of the capture within seconds: its pending-work hint says there is work.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(cache), Some(probe)) = (&self.cache, id_of(&created, "probeId")) {
            probe_pending_work::mark_pending(cache.as_ref(), &probe, feature::PACKET_CAPTURES)
                .await;
        }
        Ok(created)
    }

    /// What the delete is about to remove, with their files, and the delete held to them.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("fileId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let files = rows
            .iter()
            .filter_map(|row| {
                let capture = id_of(row, "_id").and_then(|id| Uuid::parse_str(&id).ok())?;
                Some((capture, id_of(row, "fileId")?))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(CaptureFiles(files)),
        ))
    }

    /// A deleted capture's file goes with it, at once: it holds the traffic, and nothing else
    /// points at it.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(CaptureFiles(files)) = on_delete.carry_forward.take::<CaptureFiles>() else {
            return Ok(());
        };
        let file_ids: Vec<Value> = files
            .into_iter()
            .filter(|(capture, _)| deleted_ids.contains(capture))
            .map(|(_, file)| Value::String(file))
            .collect();
        if file_ids.is_empty() {
            return Ok(());
        }
        let file_table = find_table("File")
            .ok_or_else(|| DbError::Database("File table metadata missing.".to_string()))?;
        let query = json!({ "_id": { "_type": "Includes", "value": file_ids } });
        ctx.service
            .hard_delete_by(
                file_table,
                DeleteBy::new(
                    query.as_object().cloned().unwrap_or_default(),
                    InteractionProps::root(),
                ),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    #[test]
    fn packet_captures_capability_filter_and_limits_coverage_push() {
        // 1. parse_capability & assert_can_capture
        assert!(parse_capability(None).is_none());
        assert!(assert_can_capture(None).is_err());
        let disabled = json!({"isEnabled": false});
        assert!(assert_can_capture(Some(&disabled)).is_err());
        let no_tool = json!({"isEnabled": true, "isToolAvailable": false});
        assert!(assert_can_capture(Some(&no_tool)).is_err());
        let no_if =
            json!({"isEnabled": true, "isToolAvailable": true, "interfaces": [{"name": "-bad"}]});
        assert!(assert_can_capture(Some(&no_if)).is_err());
        let ok_cap = json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "interfaces": [{"name": "eth0"}, {"name": "eth0"}, {"name": "lo:0"}, {"name": ""}],
            "limits": {"maxDurationInSeconds": 300, "maxPackets": 5000, "maxFileSizeInMB": 20}
        });
        let cap = assert_can_capture(Some(&ok_cap));
        assert!(cap.is_ok_and(|c| c.interfaces == vec!["eth0", "lo:0"]));

        // 2. filter_error & bracket_error & normalize_filter
        assert_eq!(filter_error(None), None);
        assert_eq!(filter_error(Some(&Value::Null)), None);
        assert!(filter_error(Some(&json!(42))).is_some());
        assert!(filter_error(Some(&json!("tcp\nport 80"))).is_some());
        assert_eq!(filter_error(Some(&json!("   "))), None);
        assert!(filter_error(Some(&json!(
            "a".repeat(PACKET_CAPTURE_MAX_FILTER_LENGTH + 1)
        )))
        .is_some());
        assert!(filter_error(Some(&json!("tcp; rm -rf /"))).is_some());
        assert!(filter_error(Some(&json!("-r foo"))).is_some());
        assert!(filter_error(Some(&json!("port 80)"))).is_some());
        assert!(filter_error(Some(&json!("tcp[0]]"))).is_some());
        assert!(filter_error(Some(&json!("()"))).is_some());
        assert!(filter_error(Some(&json!("(port 80"))).is_some());
        assert!(filter_error(Some(&json!("and port 80"))).is_some());
        assert!(filter_error(Some(&json!("port 80 or"))).is_some());
        assert!(filter_error(Some(&json!("port 80 not"))).is_some());
        assert_eq!(
            filter_error(Some(&json!(
                "tcp   and  (port 80 or port 443) and tcp[13] == 2"
            ))),
            None
        );

        // 3. describe_duration, with_commas, check_limits
        assert_eq!(describe_duration(1), "1 second");
        assert_eq!(describe_duration(60), "1 minute");
        assert_eq!(describe_duration(125), "2 minutes 5 seconds");
        assert_eq!(with_commas(-1234567), "-1,234,567");

        let probe_caps = CaptureLimits {
            max_duration_in_seconds: 120,
            max_packets: 1000,
            max_file_size_in_mb: 10,
        };
        let defaults = check_limits(&PgRow::new(), probe_caps);
        assert!(defaults.is_ok());

        let str_ok = PgRow::from_iter([
            ("maxDurationInSeconds".into(), json!("60")),
            ("maxPackets".into(), json!("500")),
            ("maxFileSizeInMB".into(), json!("5")),
        ]);
        assert!(check_limits(&str_ok, probe_caps).is_ok());
        assert!(check_limits(
            &PgRow::from_iter([("maxDurationInSeconds".into(), json!(""))]),
            probe_caps
        )
        .is_ok());
        assert!(check_limits(
            &PgRow::from_iter([("maxDurationInSeconds".into(), json!(true))]),
            probe_caps
        )
        .is_err());
        assert!(check_limits(
            &PgRow::from_iter([("maxDurationInSeconds".into(), json!(1.5))]),
            probe_caps
        )
        .is_err());
        assert!(check_limits(
            &PgRow::from_iter([("maxDurationInSeconds".into(), json!(0))]),
            probe_caps
        )
        .is_err());
        assert!(check_limits(
            &PgRow::from_iter([("maxDurationInSeconds".into(), json!(999))]),
            probe_caps
        )
        .is_err());
        let big_caps = CaptureLimits {
            max_duration_in_seconds: MAX_DURATION_IN_SECONDS,
            max_packets: 1_000_000,
            max_file_size_in_mb: 100,
        };
        assert!(check_limits(
            &PgRow::from_iter([(
                "maxDurationInSeconds".into(),
                json!(MAX_DURATION_IN_SECONDS + 1)
            )]),
            big_caps
        )
        .is_err());
        assert!(check_limits(
            &PgRow::from_iter([("maxPackets".into(), json!(0))]),
            probe_caps
        )
        .is_err());
        assert!(check_limits(
            &PgRow::from_iter([("maxPackets".into(), json!(5000))]),
            probe_caps
        )
        .is_err());
        assert!(check_limits(
            &PgRow::from_iter([("maxFileSizeInMB".into(), json!(0))]),
            probe_caps
        )
        .is_err());
        assert!(check_limits(
            &PgRow::from_iter([("maxFileSizeInMB".into(), json!(50))]),
            probe_caps
        )
        .is_err());
    }
}
