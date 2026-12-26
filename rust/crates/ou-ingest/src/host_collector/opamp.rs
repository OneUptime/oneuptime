//! OpAMP (the OpenTelemetry Agent Management Protocol) as OneUptime reads and writes it over
//! HTTP, and what OneUptime makes of one `AgentToServer` without a database (Node's
//! `OpAmpCodec` and `OpAmpExchange`).
//!
//! The field numbers are `opamp.proto`'s (github.com/open-telemetry/opamp-spec, the revision
//! opamp-go v0.23.0 builds on); `tests/fixtures/opamp/opamp.proto` is that file, and the
//! tests decode every answer with it. Only the fields OneUptime reads are decoded; the
//! effective config a collector may report (field 6, with its `${env:...}` values filled in)
//! is skipped unread.
//!
//! The rules a host's config follows:
//!
//! - A host is sent the config it should run (the desired config) whenever it does not have
//!   it yet: neither runs it nor is applying it.
//! - A config that failed on a host is not sent to it again: the supervisor rolled the host
//!   back to the last config that worked there. A change to the config (a new hash) is sent.
//! - A supervisor that starts with no config of its own (a new install) gets one whatever
//!   failed on that host before.

use super::defaults::HostFeatures;
use super::{
    host_collector_config_hash, host_collector_config_hash_from_bytes,
    truncate_host_collector_text, HostCollectorConfigStatus, HostCollectorOsType,
    HOST_COLLECTOR_LABEL_ATTRIBUTE_PREFIX,
};
use crate::wire::{ProtoReader, ProtoWriter, WireCodecError};
use ou_config::each_once;
use ou_telemetry::service_resolution::MAX_LABELS_OF_A_RESOURCE;
use ou_telemetry::HOST_IDENTIFIER_ATTRIBUTE;
use sha2::{Digest, Sha256};

/// `AgentCapabilities_ReportsHeartbeat`.
pub const AGENT_REPORTS_HEARTBEAT: u64 = 0x0000_2000;
/// `AgentCapabilities_AcceptsOpAMPConnectionSettings`.
pub const AGENT_ACCEPTS_OPAMP_CONNECTION_SETTINGS: u64 = 0x0000_0100;
/// What OneUptime does: `AcceptsStatus | OffersRemoteConfig | OffersConnectionSettings`.
/// Not the effective config: a host's version and hash say which config it runs.
pub const ONEUPTIME_OPAMP_SERVER_CAPABILITIES: u64 = 0x23;
/// `ServerToAgentFlags_ReportFullState`.
pub const SERVER_FLAG_REPORT_FULL_STATE: u64 = 0x1;
/// `ServerErrorResponseType_BadRequest`.
pub const SERVER_ERROR_BAD_REQUEST: u64 = 1;

/// `RemoteConfigStatuses`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteConfigStatusCode {
    /// `UNSET` (0), or a value this release does not know.
    Unset,
    /// `APPLIED` (1).
    Applied,
    /// `APPLYING` (2).
    Applying,
    /// `FAILED` (3).
    Failed,
}

impl RemoteConfigStatusCode {
    fn from_wire(value: u64) -> Self {
        match value {
            1 => Self::Applied,
            2 => Self::Applying,
            3 => Self::Failed,
            _ => Self::Unset,
        }
    }

    /// The value on the wire.
    pub fn to_wire(self) -> u64 {
        match self {
            Self::Unset => 0,
            Self::Applied => 1,
            Self::Applying => 2,
            Self::Failed => 3,
        }
    }
}

/// An attribute of the agent's description: its key and, when it is one, its string value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentAttribute {
    /// `KeyValue.key`.
    pub key: String,
    /// `KeyValue.value.string_value`, when the value is a string.
    pub string_value: Option<String>,
}

/// `AgentDescription`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentDescription {
    /// `identifying_attributes` (1).
    pub identifying: Vec<AgentAttribute>,
    /// `non_identifying_attributes` (2).
    pub non_identifying: Vec<AgentAttribute>,
}

/// `ComponentHealth`, as far as OneUptime reads it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComponentHealth {
    /// `healthy` (1).
    pub healthy: bool,
    /// `last_error` (3).
    pub last_error: Option<String>,
}

/// `RemoteConfigStatus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteConfigStatus {
    /// `last_remote_config_hash` (1).
    pub last_remote_config_hash: Vec<u8>,
    /// `status` (2).
    pub status: RemoteConfigStatusCode,
    /// `error_message` (3).
    pub error_message: Option<String>,
}

/// `AgentToServer`, as far as OneUptime reads it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentToServer {
    /// `instance_uid` (1).
    pub instance_uid: Vec<u8>,
    /// `sequence_num` (2).
    pub sequence_num: u64,
    /// `agent_description` (3).
    pub agent_description: Option<AgentDescription>,
    /// `capabilities` (4).
    pub capabilities: u64,
    /// `health` (5).
    pub health: Option<ComponentHealth>,
    /// `remote_config_status` (7).
    pub remote_config_status: Option<RemoteConfigStatus>,
    /// `agent_disconnect` (9): the supervisor is stopping.
    pub agent_disconnect: bool,
}

impl AgentToServer {
    /// Whether the supervisor says it has a capability.
    pub fn has_capability(&self, capability: u64) -> bool {
        self.capabilities & capability != 0
    }
}

/// `ServerErrorResponse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerErrorResponse {
    /// `type` (1).
    pub error_type: u64,
    /// `error_message` (2).
    pub error_message: String,
}

/// `AgentRemoteConfig`: the files of the config, and the hash it is sent with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRemoteConfig {
    /// `config.config_map`, in the order the files are written: name, body, content type.
    pub files: Vec<(String, String, String)>,
    /// `config_hash` (2): 32 raw bytes.
    pub config_hash: Vec<u8>,
}

/// `ConnectionSettingsOffers`: only how often a supervisor asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSettingsOffers {
    /// `hash` (1).
    pub hash: Vec<u8>,
    /// `opamp.heartbeat_interval_seconds` (2.4).
    pub heartbeat_interval_seconds: u64,
}

/// `ServerToAgent`, as OneUptime writes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerToAgent {
    /// `instance_uid` (1).
    pub instance_uid: Vec<u8>,
    /// `error_response` (2).
    pub error_response: Option<ServerErrorResponse>,
    /// `remote_config` (3).
    pub remote_config: Option<AgentRemoteConfig>,
    /// `connection_settings` (4).
    pub connection_settings: Option<ConnectionSettingsOffers>,
    /// `flags` (6).
    pub flags: Option<u64>,
    /// `capabilities` (7).
    pub capabilities: Option<u64>,
}

fn wrong_type(field: &str) -> WireCodecError {
    WireCodecError::InvalidProtobuf(format!("{field} has the wrong wire type"))
}

fn lossy_string(reader: &mut ProtoReader<'_>) -> Result<String, WireCodecError> {
    Ok(String::from_utf8_lossy(reader.read_bytes()?).into_owned())
}

/// Reads one field of a message: `on_field` reads the fields it knows and returns `false`
/// for the rest, which are skipped.
fn read_message<'a>(
    mut reader: ProtoReader<'a>,
    mut on_field: impl FnMut(u32, u8, &mut ProtoReader<'a>) -> Result<bool, WireCodecError>,
) -> Result<(), WireCodecError> {
    while reader.has_remaining() {
        let (field, wire_type) = reader.read_tag()?;
        if !on_field(field, wire_type, &mut reader)? {
            reader.skip_field(wire_type)?;
        }
    }
    Ok(())
}

fn decode_any_value_string(reader: ProtoReader<'_>) -> Result<Option<String>, WireCodecError> {
    let mut value = None;
    read_message(reader, |field, wire_type, r| {
        if field == 1 {
            if wire_type != 2 {
                return Err(wrong_type("AnyValue.string_value"));
            }
            value = Some(lossy_string(r)?);
            return Ok(true);
        }
        // Another kind of value: the attribute's value is not a string.
        if (2..=7).contains(&field) {
            value = None;
        }
        Ok(false)
    })?;
    Ok(value)
}

fn decode_key_value(reader: ProtoReader<'_>) -> Result<AgentAttribute, WireCodecError> {
    let mut attribute = AgentAttribute::default();
    read_message(reader, |field, wire_type, r| match (field, wire_type) {
        (1, 2) => {
            attribute.key = lossy_string(r)?;
            Ok(true)
        }
        (2, 2) => {
            attribute.string_value = decode_any_value_string(r.read_submessage()?)?;
            Ok(true)
        }
        (1 | 2, _) => Err(wrong_type("KeyValue")),
        _ => Ok(false),
    })?;
    Ok(attribute)
}

fn decode_description(reader: ProtoReader<'_>) -> Result<AgentDescription, WireCodecError> {
    let mut description = AgentDescription::default();
    read_message(reader, |field, wire_type, r| match (field, wire_type) {
        (1, 2) => {
            description
                .identifying
                .push(decode_key_value(r.read_submessage()?)?);
            Ok(true)
        }
        (2, 2) => {
            description
                .non_identifying
                .push(decode_key_value(r.read_submessage()?)?);
            Ok(true)
        }
        (1 | 2, _) => Err(wrong_type("AgentDescription")),
        _ => Ok(false),
    })?;
    Ok(description)
}

fn decode_health(reader: ProtoReader<'_>) -> Result<ComponentHealth, WireCodecError> {
    let mut health = ComponentHealth::default();
    read_message(reader, |field, wire_type, r| match (field, wire_type) {
        (1, 0) => {
            health.healthy = r.read_varint()? != 0;
            Ok(true)
        }
        (3, 2) => {
            health.last_error = Some(lossy_string(r)?);
            Ok(true)
        }
        (1 | 3, _) => Err(wrong_type("ComponentHealth")),
        _ => Ok(false),
    })?;
    Ok(health)
}

fn decode_remote_config_status(
    reader: ProtoReader<'_>,
) -> Result<RemoteConfigStatus, WireCodecError> {
    let mut status = RemoteConfigStatus {
        last_remote_config_hash: Vec::new(),
        status: RemoteConfigStatusCode::Unset,
        error_message: None,
    };
    read_message(reader, |field, wire_type, r| match (field, wire_type) {
        (1, 2) => {
            status.last_remote_config_hash = r.read_bytes()?.to_vec();
            Ok(true)
        }
        (2, 0) => {
            status.status = RemoteConfigStatusCode::from_wire(r.read_varint()?);
            Ok(true)
        }
        (3, 2) => {
            status.error_message = Some(lossy_string(r)?);
            Ok(true)
        }
        (1..=3, _) => Err(wrong_type("RemoteConfigStatus")),
        _ => Ok(false),
    })?;
    Ok(status)
}

/// An `AgentToServer` from the bytes a supervisor posted, or why they are not one.
pub fn decode_agent_to_server(bytes: &[u8]) -> Result<AgentToServer, WireCodecError> {
    let mut message = AgentToServer::default();
    read_message(ProtoReader::new(bytes), |field, wire_type, r| {
        match (field, wire_type) {
            (1, 2) => message.instance_uid = r.read_bytes()?.to_vec(),
            (2, 0) => message.sequence_num = r.read_varint()?,
            (3, 2) => message.agent_description = Some(decode_description(r.read_submessage()?)?),
            (4, 0) => message.capabilities = r.read_varint()?,
            (5, 2) => message.health = Some(decode_health(r.read_submessage()?)?),
            (7, 2) => {
                message.remote_config_status =
                    Some(decode_remote_config_status(r.read_submessage()?)?)
            }
            (9, 2) => {
                // AgentDisconnect has no fields: its presence says the supervisor stops.
                r.read_bytes()?;
                message.agent_disconnect = true;
            }
            (1 | 2 | 3 | 4 | 5 | 7 | 9, _) => return Err(wrong_type("AgentToServer")),
            // The effective config (6) and everything else OneUptime does not read.
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(message)
}

fn write_message_field(writer: &mut ProtoWriter, field: u32, message: ProtoWriter) {
    writer.write_bytes_field(field, &message.into_bytes());
}

/// The bytes of a `ServerToAgent`, in field order as protobufjs writes them.
pub fn encode_server_to_agent(message: &ServerToAgent) -> Vec<u8> {
    let mut writer = ProtoWriter::new();
    writer.write_bytes_field(1, &message.instance_uid);
    if let Some(error) = &message.error_response {
        let mut inner = ProtoWriter::new();
        inner.write_varint_field(1, error.error_type);
        inner.write_string_field(2, &error.error_message);
        write_message_field(&mut writer, 2, inner);
    }
    if let Some(remote) = &message.remote_config {
        let mut config_map = ProtoWriter::new();
        for (name, body, content_type) in &remote.files {
            let mut file = ProtoWriter::new();
            file.write_bytes_field(1, body.as_bytes());
            file.write_string_field(2, content_type);
            let mut entry = ProtoWriter::new();
            entry.write_bytes_field(1, name.as_bytes());
            write_message_field(&mut entry, 2, file);
            write_message_field(&mut config_map, 1, entry);
        }
        let mut inner = ProtoWriter::new();
        write_message_field(&mut inner, 1, config_map);
        inner.write_bytes_field(2, &remote.config_hash);
        write_message_field(&mut writer, 3, inner);
    }
    if let Some(settings) = &message.connection_settings {
        let mut opamp = ProtoWriter::new();
        opamp.write_varint_field(4, settings.heartbeat_interval_seconds);
        let mut inner = ProtoWriter::new();
        inner.write_bytes_field(1, &settings.hash);
        write_message_field(&mut inner, 2, opamp);
        write_message_field(&mut writer, 4, inner);
    }
    if let Some(flags) = message.flags {
        writer.write_varint_field(6, flags);
    }
    if let Some(capabilities) = message.capabilities {
        writer.write_varint_field(7, capabilities);
    }
    writer.into_bytes()
}

/// Where a host stands with its config and its health, as OneUptime keeps it on the host.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostCollectorAgentState {
    /// The hash of the config the host runs, or is applying.
    pub config_hash: Option<String>,
    /// Where the host stands with it.
    pub config_status: Option<HostCollectorConfigStatus>,
    /// A config that did not start on this host, which it is not sent again.
    pub failed_config_hash: Option<String>,
    /// Why it did not start.
    pub config_error: Option<String>,
    /// Whether the collector says it is healthy.
    pub is_healthy: Option<bool>,
    /// What it says is wrong when it is not.
    pub health_error: Option<String>,
}

/// The config a host should run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesiredConfig {
    /// Its YAML.
    pub config_yaml: String,
    /// Its own hash ([`host_collector_config_hash`] of the YAML, which its versions keep).
    pub config_hash: String,
}

impl DesiredConfig {
    /// The config `yaml`, with its own hash.
    pub fn of_yaml(yaml: &str) -> Self {
        Self {
            config_yaml: yaml.to_string(),
            config_hash: host_collector_config_hash(yaml),
        }
    }
}

/// What the supervisor reports about where it runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentDescriptionSummary {
    /// The name OneUptime files the host under: the one its collector was installed for
    /// (`oneuptime.host.identifier`), else `host.name`, which is what the machine calls itself.
    pub host_name: Option<String>,
    /// `os.type`, when it is a system the installers support.
    pub os_type: Option<HostCollectorOsType>,
    /// `host.arch`.
    pub host_arch: Option<String>,
    /// `os.description`.
    pub os_description: Option<String>,
    /// `service.version`: the collector's release, which is the host's agent version.
    pub collector_version: Option<String>,
    /// `env:production` for `oneuptime.label.env=production`.
    pub label_names: Vec<String>,
    /// What OneUptime's installer found on the host, or `None` when the supervisor did not
    /// say.
    pub host_features: Option<HostFeatures>,
}

/// The attribute the installer reports whether the host has a journal in.
pub const HOST_FEATURE_JOURNALD_ATTRIBUTE: &str = "oneuptime.host.journald";
/// The attribute the installer reports whether the host has the system bus in.
pub const HOST_FEATURE_SYSTEMD_ATTRIBUTE: &str = "oneuptime.host.systemd";
/// Label names are cut to this many UTF-16 units (`OneuptimeLabel`).
const MAX_LABEL_NAME_LENGTH: usize = 100;

fn read_attribute(attributes: &[AgentAttribute], key: &str) -> Option<String> {
    let value = attributes
        .iter()
        .find(|a| a.key == key)?
        .string_value
        .as_deref()?;
    let trimmed = ou_config::js::trim(value);
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn cut_utf16(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_string();
    }
    let units: Vec<u16> = text.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

/// `oneuptime.label.<dimension>` attributes as `<dimension>:<value>` label names, each once,
/// in the order met, the first [`MAX_LABELS_OF_A_RESOURCE`] of them (`extractOneuptimeLabelNames`).
fn label_names(attributes: &[AgentAttribute]) -> Vec<String> {
    let name_of = |attribute: &AgentAttribute| {
        let rest = attribute
            .key
            .strip_prefix(HOST_COLLECTOR_LABEL_ATTRIBUTE_PREFIX)?;
        let dimension = ou_config::js::trim(rest);
        let value = ou_config::js::trim(attribute.string_value.as_deref()?);
        let is_label = !dimension.is_empty() && !value.is_empty();
        is_label.then(|| cut_utf16(&format!("{dimension}:{value}"), MAX_LABEL_NAME_LENGTH))
    };
    let mut names = each_once(attributes.iter().filter_map(name_of));
    names.truncate(MAX_LABELS_OF_A_RESOURCE);
    names
}

/// What the supervisor reports about where it runs (`describeHostCollectorAgent`), or `None`
/// when the message has no description.
pub fn describe_agent(message: &AgentToServer) -> Option<AgentDescriptionSummary> {
    let description = message.agent_description.as_ref()?;
    let ni = &description.non_identifying;
    Some(AgentDescriptionSummary {
        host_name: read_attribute(ni, HOST_IDENTIFIER_ATTRIBUTE)
            .or_else(|| read_attribute(ni, "host.name")),
        os_type: read_attribute(ni, "os.type")
            .as_deref()
            .and_then(HostCollectorOsType::from_reported),
        host_arch: read_attribute(ni, "host.arch"),
        os_description: read_attribute(ni, "os.description"),
        collector_version: read_attribute(&description.identifying, "service.version"),
        label_names: label_names(ni),
        host_features: HostFeatures::read(
            read_attribute(ni, HOST_FEATURE_JOURNALD_ATTRIBUTE).as_deref(),
            read_attribute(ni, HOST_FEATURE_SYSTEMD_ATTRIBUTE).as_deref(),
        ),
    })
}

/// Whether the supervisor says it has no config at all: a remote config status with no
/// status and no hash, or none.
pub fn has_no_host_collector_config(message: &AgentToServer) -> bool {
    match &message.remote_config_status {
        None => true,
        Some(status) => {
            status.last_remote_config_hash.is_empty()
                && status.status == RemoteConfigStatusCode::Unset
        }
    }
}

/// Whether this is the first message of a supervisor run that has no config of its own: a
/// new install, or one whose storage was wiped.
pub fn is_new_host_collector_run(message: &AgentToServer) -> bool {
    message.sequence_num == 0 && has_no_host_collector_config(message)
}

/// The host's state once this message's reports are taken in (`applyHostCollectorReport`).
pub fn apply_host_collector_report(
    state: &HostCollectorAgentState,
    message: &AgentToServer,
    desired_config_hash: Option<&str>,
) -> HostCollectorAgentState {
    let mut state = state.clone();

    // A run with no config of its own is new, or its storage was wiped: what failed on this
    // host before does not hold against it, and it has no config yet.
    if is_new_host_collector_run(message) {
        state.config_hash = None;
        state.failed_config_hash = None;
        state.config_error = None;
        state.config_status = Some(HostCollectorConfigStatus::Waiting);
    }

    if let Some(status) = &message.remote_config_status {
        // An empty status, whenever it comes, says the supervisor holds no config from
        // OneUptime: it is sent the one it should run.
        if has_no_host_collector_config(message) {
            state.config_hash = None;
        }
        let reported = host_collector_config_hash_from_bytes(&status.last_remote_config_hash);
        match status.status {
            RemoteConfigStatusCode::Applied => {
                state.config_hash = reported.clone();
                if let Some(reported) = reported.as_deref() {
                    if state.failed_config_hash.as_deref() == Some(reported)
                        || desired_config_hash == Some(reported)
                    {
                        state.failed_config_hash = None;
                        state.config_error = None;
                    }
                }
                state.config_status = Some(if state.failed_config_hash.is_some() {
                    HostCollectorConfigStatus::Failed
                } else {
                    HostCollectorConfigStatus::Applied
                });
            }
            RemoteConfigStatusCode::Applying => {
                state.config_hash = reported;
                state.config_status = Some(HostCollectorConfigStatus::Applying);
            }
            RemoteConfigStatusCode::Failed => {
                state.failed_config_hash = reported;
                state.config_error = Some(
                    truncate_host_collector_text(status.error_message.as_deref()).unwrap_or_else(
                        || "The collector did not start with this config.".to_string(),
                    ),
                );
                state.config_status = Some(HostCollectorConfigStatus::Failed);
            }
            RemoteConfigStatusCode::Unset => {}
        }
    }

    if let Some(health) = &message.health {
        state.is_healthy = Some(health.healthy);
        state.health_error = if health.healthy {
            None
        } else {
            truncate_host_collector_text(health.last_error.as_deref())
        };
    }

    if message.agent_disconnect {
        state.is_healthy = Some(false);
        state.health_error = Some("The collector service stopped.".to_string());
    }

    state
}

/// The file OneUptime adds beside every config it sends: it turns off the collector's report
/// of the config it runs, which a supervisor forwards with every `${env:...}` filled in. Any
/// change to this text changes the hash every config is sent with, so every host is sent its
/// config again on its next poll.
pub const HOST_COLLECTOR_OPAMP_SETTINGS_FILE: &str = "oneuptime-opamp.yaml";

/// The text of [`HOST_COLLECTOR_OPAMP_SETTINGS_FILE`].
pub const HOST_COLLECTOR_OPAMP_SETTINGS_YAML: &str = "# Added by OneUptime to every config it sends: the collector does not\n# report the config it runs back to OneUptime, with its values filled in.\nextensions:\n  opamp:\n    capabilities:\n      reports_effective_config: false\n";

/// The hash OneUptime sends a config with, which the host reports back once it runs it: of
/// the config's own hash and the settings file sent beside it
/// (`getHostCollectorSentConfigHash`).
pub fn host_collector_sent_config_hash(config_hash: &str) -> String {
    host_collector_config_hash(&format!(
        "{HOST_COLLECTOR_OPAMP_SETTINGS_YAML}\n{config_hash}"
    ))
}

/// Whether this answer sends the desired config: the host neither runs nor is applying it as
/// OneUptime sends it now, and it is not a config that failed on this host.
pub fn should_send_host_collector_config(
    state: &HostCollectorAgentState,
    desired: &DesiredConfig,
) -> bool {
    let sent = host_collector_sent_config_hash(&desired.config_hash);
    state.config_hash.as_deref() != Some(sent.as_str())
        && state.failed_config_hash.as_deref() != Some(sent.as_str())
        // A config that failed before the settings file came with it failed by itself.
        && state.failed_config_hash.as_deref() != Some(desired.config_hash.as_str())
}

/// The remote config of an answer that sends `desired`.
pub fn opamp_remote_config(desired: &DesiredConfig) -> AgentRemoteConfig {
    let sent = host_collector_sent_config_hash(&desired.config_hash);
    AgentRemoteConfig {
        files: vec![
            (
                HOST_COLLECTOR_OPAMP_SETTINGS_FILE.to_string(),
                HOST_COLLECTOR_OPAMP_SETTINGS_YAML.to_string(),
                "text/yaml".to_string(),
            ),
            (
                String::new(),
                desired.config_yaml.clone(),
                "text/yaml".to_string(),
            ),
        ],
        config_hash: hex::decode(&sent).unwrap_or_default(),
    }
}

/// How often a supervisor asks for its config, in seconds, once OneUptime tells it: every 2
/// minutes, not the 30 seconds it asks at by default.
pub const HOST_COLLECTOR_POLL_INTERVAL_SECONDS: u64 = 120;

/// The connection settings OneUptime offers a supervisor: only the interval it asks at. The
/// hash is of the interval: a supervisor acts on an offer once, and again when it changes.
pub fn opamp_connection_settings(poll_interval_seconds: u64) -> ConnectionSettingsOffers {
    ConnectionSettingsOffers {
        hash: Sha256::digest(
            format!("opamp.heartbeat_interval_seconds={poll_interval_seconds}").as_bytes(),
        )
        .to_vec(),
        heartbeat_interval_seconds: poll_interval_seconds,
    }
}

/// Whether a supervisor is told how often to ask: it reports heartbeats, and does not accept
/// OpAMP connection settings (one that does would take the offer as a new connection, with no
/// endpoint and without the header it authenticates with).
pub fn should_offer_poll_interval(message: &AgentToServer) -> bool {
    message.has_capability(AGENT_REPORTS_HEARTBEAT)
        && !message.has_capability(AGENT_ACCEPTS_OPAMP_CONNECTION_SETTINGS)
}

/// One exchange: the host's new state and the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpAmpExchange {
    /// The host's state once the message is taken in.
    pub state: HostCollectorAgentState,
    /// What to answer.
    pub response: ServerToAgent,
    /// The hash of the config the answer sends, or `None` when it sends none.
    pub sent_config_hash: Option<String>,
}

/// One exchange with a host's supervisor (`exchangeWithHostCollector`): the host's new state
/// and the answer, with the desired config when the host needs it, and how often to ask.
pub fn exchange_with_host_collector(
    state: &HostCollectorAgentState,
    message: &AgentToServer,
    desired: &DesiredConfig,
) -> OpAmpExchange {
    let sent = host_collector_sent_config_hash(&desired.config_hash);
    let state = apply_host_collector_report(state, message, Some(&sent));
    let mut response = ServerToAgent {
        instance_uid: message.instance_uid.clone(),
        capabilities: Some(ONEUPTIME_OPAMP_SERVER_CAPABILITIES),
        ..ServerToAgent::default()
    };

    // A supervisor that is stopping is not sent anything new.
    if message.agent_disconnect {
        return OpAmpExchange {
            state,
            response,
            sent_config_hash: None,
        };
    }

    // In every answer: a supervisor that restarts forgets the interval.
    if should_offer_poll_interval(message) {
        response.connection_settings = Some(opamp_connection_settings(
            HOST_COLLECTOR_POLL_INTERVAL_SECONDS,
        ));
    }

    if should_send_host_collector_config(&state, desired) {
        response.remote_config = Some(opamp_remote_config(desired));
        return OpAmpExchange {
            state,
            response,
            sent_config_hash: Some(sent),
        };
    }

    OpAmpExchange {
        state,
        response,
        sent_config_hash: None,
    }
}

/// The answer to a supervisor OneUptime cannot place yet: send everything.
pub fn report_full_state_response(instance_uid: &[u8]) -> ServerToAgent {
    ServerToAgent {
        instance_uid: instance_uid.to_vec(),
        capabilities: Some(ONEUPTIME_OPAMP_SERVER_CAPABILITIES),
        flags: Some(SERVER_FLAG_REPORT_FULL_STATE),
        ..ServerToAgent::default()
    }
}

/// An answer that refuses the message.
pub fn opamp_error_response(instance_uid: &[u8], message: &str) -> ServerToAgent {
    ServerToAgent {
        instance_uid: instance_uid.to_vec(),
        error_response: Some(ServerErrorResponse {
            error_type: SERVER_ERROR_BAD_REQUEST,
            error_message: message.to_string(),
        }),
        ..ServerToAgent::default()
    }
}

/// The instance as text (a UUID), or `None` when it is not 16 bytes.
pub fn opamp_instance_uid_text(instance_uid: &[u8]) -> Option<String> {
    let bytes: [u8; 16] = instance_uid.try_into().ok()?;
    Some(uuid::Uuid::from_bytes(bytes).hyphenated().to_string())
}

/// What a message that is not an `AgentToServer` is answered with (HTTP 400).
pub const NOT_AN_AGENT_TO_SERVER_MESSAGE: &str =
    "The request is not an OpAMP AgentToServer message.";
/// What a message without a 16-byte instance is answered with.
pub const INSTANCE_UID_MESSAGE: &str = "instance_uid must be 16 bytes.";
/// What a description without `host.name` is answered with.
pub const NO_HOST_NAME_MESSAGE: &str =
    "The collector did not report host.name, which OneUptime files the host under.";

#[cfg(test)]
mod tests {
    use super::*;

    fn status(
        hash: &[u8],
        code: RemoteConfigStatusCode,
        error: Option<&str>,
    ) -> RemoteConfigStatus {
        RemoteConfigStatus {
            last_remote_config_hash: hash.to_vec(),
            status: code,
            error_message: error.map(str::to_string),
        }
    }

    fn desired() -> DesiredConfig {
        DesiredConfig::of_yaml("receivers: {}\n")
    }

    fn sent_bytes(desired: &DesiredConfig) -> Vec<u8> {
        hex::decode(host_collector_sent_config_hash(&desired.config_hash)).unwrap_or_default()
    }

    #[test]
    fn a_host_gives_a_limited_number_of_labels() {
        let label = |n: usize| AgentAttribute {
            key: format!("{HOST_COLLECTOR_LABEL_ATTRIBUTE_PREFIX}key-{n}"),
            string_value: Some("a".to_string()),
        };
        let attributes: Vec<AgentAttribute> = (0..300).map(label).collect();
        let first: Vec<String> = (0..100).map(|n| format!("key-{n}:a")).collect();
        assert_eq!(label_names(&attributes), first);
    }

    #[test]
    fn a_new_install_is_sent_its_config_and_the_poll_interval() {
        let message = AgentToServer {
            instance_uid: vec![7; 16],
            capabilities: AGENT_REPORTS_HEARTBEAT | 0x3,
            ..AgentToServer::default()
        };
        let exchange =
            exchange_with_host_collector(&HostCollectorAgentState::default(), &message, &desired());
        assert_eq!(
            exchange.state.config_status,
            Some(HostCollectorConfigStatus::Waiting)
        );
        let remote = exchange
            .response
            .remote_config
            .clone()
            .unwrap_or(AgentRemoteConfig {
                files: vec![],
                config_hash: vec![],
            });
        assert_eq!(remote.config_hash.len(), 32);
        assert_eq!(remote.config_hash, sent_bytes(&desired()));
        assert_eq!(remote.files[0].0, HOST_COLLECTOR_OPAMP_SETTINGS_FILE);
        assert_eq!(
            remote.files[1],
            (
                String::new(),
                "receivers: {}\n".to_string(),
                "text/yaml".to_string()
            )
        );
        assert_eq!(
            exchange
                .response
                .connection_settings
                .as_ref()
                .map(|c| c.heartbeat_interval_seconds),
            Some(120)
        );
        assert_eq!(exchange.response.capabilities, Some(0x23));
    }

    #[test]
    fn a_host_that_runs_its_config_is_not_sent_it_again() {
        let message = AgentToServer {
            instance_uid: vec![7; 16],
            sequence_num: 4,
            remote_config_status: Some(status(
                &sent_bytes(&desired()),
                RemoteConfigStatusCode::Applied,
                None,
            )),
            ..AgentToServer::default()
        };
        let exchange =
            exchange_with_host_collector(&HostCollectorAgentState::default(), &message, &desired());
        assert_eq!(exchange.response.remote_config, None);
        assert_eq!(exchange.sent_config_hash, None);
        assert_eq!(
            exchange.state.config_status,
            Some(HostCollectorConfigStatus::Applied)
        );
        // A supervisor without heartbeats is not told an interval.
        assert_eq!(exchange.response.connection_settings, None);
    }

    #[test]
    fn a_config_that_failed_is_not_sent_again_until_it_changes() {
        let failed = status(
            &sent_bytes(&desired()),
            RemoteConfigStatusCode::Failed,
            Some("bad receiver"),
        );
        let message = AgentToServer {
            instance_uid: vec![7; 16],
            sequence_num: 2,
            remote_config_status: Some(failed),
            ..AgentToServer::default()
        };
        let exchange =
            exchange_with_host_collector(&HostCollectorAgentState::default(), &message, &desired());
        assert_eq!(
            exchange.state.config_status,
            Some(HostCollectorConfigStatus::Failed)
        );
        assert_eq!(exchange.state.config_error.as_deref(), Some("bad receiver"));
        assert_eq!(exchange.response.remote_config, None);

        let changed = DesiredConfig::of_yaml("receivers: {}\nprocessors: {}\n");
        let again = exchange_with_host_collector(&exchange.state, &message, &changed);
        assert!(again.response.remote_config.is_some());
    }

    #[test]
    fn a_new_run_forgets_what_failed_before() {
        let state = HostCollectorAgentState {
            failed_config_hash: Some(host_collector_sent_config_hash(&desired().config_hash)),
            config_error: Some("old".to_string()),
            config_status: Some(HostCollectorConfigStatus::Failed),
            ..HostCollectorAgentState::default()
        };
        let message = AgentToServer {
            instance_uid: vec![7; 16],
            remote_config_status: Some(status(&[], RemoteConfigStatusCode::Unset, None)),
            ..AgentToServer::default()
        };
        let exchange = exchange_with_host_collector(&state, &message, &desired());
        assert_eq!(exchange.state.failed_config_hash, None);
        assert_eq!(exchange.state.config_error, None);
        assert!(exchange.response.remote_config.is_some());
    }

    #[test]
    fn health_and_disconnects_are_recorded() {
        let unhealthy = AgentToServer {
            instance_uid: vec![7; 16],
            sequence_num: 3,
            health: Some(ComponentHealth {
                healthy: false,
                last_error: Some("exporter failing".to_string()),
            }),
            ..AgentToServer::default()
        };
        let exchange = exchange_with_host_collector(
            &HostCollectorAgentState::default(),
            &unhealthy,
            &desired(),
        );
        assert_eq!(exchange.state.is_healthy, Some(false));
        assert_eq!(
            exchange.state.health_error.as_deref(),
            Some("exporter failing")
        );

        let stopping = AgentToServer {
            instance_uid: vec![7; 16],
            sequence_num: 9,
            agent_disconnect: true,
            capabilities: AGENT_REPORTS_HEARTBEAT,
            ..AgentToServer::default()
        };
        let exchange = exchange_with_host_collector(
            &HostCollectorAgentState::default(),
            &stopping,
            &desired(),
        );
        assert_eq!(
            exchange.state.health_error.as_deref(),
            Some("The collector service stopped.")
        );
        assert_eq!(exchange.response.remote_config, None);
        assert_eq!(exchange.response.connection_settings, None);
    }

    #[test]
    fn a_description_is_read_as_node_reads_it() {
        let attr = |key: &str, value: &str| AgentAttribute {
            key: key.to_string(),
            string_value: Some(value.to_string()),
        };
        let message = AgentToServer {
            agent_description: Some(AgentDescription {
                identifying: vec![attr("service.version", "0.166.0")],
                non_identifying: vec![
                    attr("host.name", "  web-01 "),
                    attr("os.type", "linux"),
                    attr("host.arch", "amd64"),
                    attr("oneuptime.label.env", "production"),
                    attr("oneuptime.label.env", "production"),
                    attr("oneuptime.label.team", " "),
                    attr("oneuptime.host.journald", "true"),
                    attr("oneuptime.host.systemd", "false"),
                ],
            }),
            ..AgentToServer::default()
        };
        let described = describe_agent(&message).unwrap_or_default();
        assert_eq!(described.host_name.as_deref(), Some("web-01"));
        assert_eq!(described.os_type, Some(HostCollectorOsType::Linux));
        assert_eq!(described.collector_version.as_deref(), Some("0.166.0"));
        assert_eq!(described.label_names, vec!["env:production".to_string()]);
        assert_eq!(
            described.host_features,
            Some(HostFeatures {
                journald: true,
                systemd: false
            })
        );
        assert_eq!(describe_agent(&AgentToServer::default()), None);
    }

    #[test]
    fn a_collector_is_of_the_host_it_was_installed_for() {
        let host_name_of = |attributes: &[(&str, &str)]| {
            let non_identifying = attributes
                .iter()
                .map(|(key, value)| AgentAttribute {
                    key: (*key).to_string(),
                    string_value: Some((*value).to_string()),
                })
                .collect();
            let message = AgentToServer {
                agent_description: Some(AgentDescription {
                    identifying: Vec::new(),
                    non_identifying,
                }),
                ..AgentToServer::default()
            };
            describe_agent(&message).and_then(|described| described.host_name)
        };
        let its_own = ("host.name", "web-prod-01");
        assert_eq!(
            host_name_of(&[
                its_own,
                (HOST_IDENTIFIER_ATTRIBUTE, "web-prod-01.example.com")
            ])
            .as_deref(),
            Some("web-prod-01.example.com")
        );
        assert_eq!(
            host_name_of(&[(HOST_IDENTIFIER_ATTRIBUTE, "  "), its_own]).as_deref(),
            Some("web-prod-01")
        );
    }

    #[test]
    fn an_instance_is_a_uuid_of_16_bytes() {
        assert_eq!(
            opamp_instance_uid_text(&[0x01; 16]).as_deref(),
            Some("01010101-0101-0101-0101-010101010101")
        );
        assert_eq!(opamp_instance_uid_text(b"host-uid-001"), None);
        assert_eq!(opamp_instance_uid_text(&[]), None);
    }

    #[test]
    fn a_field_of_the_wrong_type_is_not_an_agent_to_server() {
        // instance_uid (1) as a varint.
        assert!(decode_agent_to_server(&[0x08, 0x01]).is_err());
        // A truncated message.
        assert!(decode_agent_to_server(&[0x0a, 0x05, 0x01]).is_err());
        // Unknown fields and the effective config are skipped.
        let skipped = decode_agent_to_server(&[0x32, 0x02, 0x0a, 0x00, 0x58, 0x01]);
        assert_eq!(skipped.map(|m| m.instance_uid.len()).ok(), Some(0));
    }
}
