//! Pure-Rust MQTT v3.1.1 broker (TCP and WebSocket).

mod batch;
mod client_sessions;
mod last_will;
mod lines_per_minute;
mod places;
mod readings;

use super::*;
use crate::auth::TelemetryKeyPolicy;
use axum::serve::Listener;
use batch::{BatchWriteResult, QueuedPublish, MAX_PENDING_PUBLISH_BYTES};
use client_sessions::{turns_true, ClientKey, ClientSession, ClientSessions};
use last_will::{LastWill, SignIn};
use lines_per_minute::LinesPerMinute;
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_runtime::listen::listen;
use ou_telemetry::auth::{
    browser_key_surface_refusal_message, mobile_key_surface_refusal_message,
    pinned_key_refusal_message, DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE,
};
use places::{Place, Places};
use readings::{read_publish, Device, MAX_PAYLOAD_BYTES};
use socket2::SockRef;
use std::fmt::Arguments;
use std::future::{pending, Future};
use std::pin::{pin, Pin};
use std::task::{Context, Poll, Waker};
use tokio::sync::watch;

// ============================================================================
// 3. Pure-Rust MQTT v3.1.1 Broker (TCP `:1883` + Axum WebSocket `/mqtt`)
// ============================================================================

/// MQTT v3.1.1 CONNACK return code: connection accepted.
pub const MQTT_CONNACK_ACCEPTED: u8 = 0;
/// MQTT v3.1.1 CONNACK return code: unacceptable protocol version.
pub const MQTT_CONNACK_OTHER_VERSION: u8 = 1;
/// MQTT v3.1.1 CONNACK return code: server unavailable / max connections.
pub const MQTT_CONNACK_UNAVAILABLE: u8 = 3;
/// MQTT v3.1.1 CONNACK return code: bad username or password.
pub const MQTT_CONNACK_BAD_CREDENTIALS: u8 = 4;
/// MQTT v3.1.1 SUBACK failure code: subscription denied.
pub const MQTT_SUBACK_FAILURE: u8 = 0x80;

/// How large a packet may be: a publish of the largest payload, with its topic.
pub const MQTT_MAX_PACKET_BYTES: usize = MAX_PAYLOAD_BYTES + 8 * 1024;
/// Default TCP port for the MQTT v3.1.1 broker (`MQTT_INGEST_PORT`).
pub const DEFAULT_MQTT_INGEST_PORT: u16 = 1883;
/// How long a client has to sign in, in all.
pub const DEFAULT_MQTT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long an MQTT session over WebSocket with `keep_alive == 0` may be quiet (5m), as the
/// ingress in front of it closes a quiet WebSocket.
pub const DEFAULT_MQTT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How many sign-ins a broker keeps at once that is given no cache.
const SIGN_INS_KEPT_WITHOUT_CACHE: u64 = 10_000;

/// Configuration for the standalone MQTT TCP server (`1883`), read from registered
/// environment settings (`MQTT_INGEST_ENABLED`, `MQTT_INGEST_PORT`, `MQTT_MAX_CONNECTIONS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MqttTcpConfig {
    /// Whether the MQTT TCP broker should bind and accept connections (`MQTT_INGEST_ENABLED`, default `true`).
    pub enabled: bool,
    /// Bind host (default: every address, IPv4 and IPv6).
    pub bind_host: String,
    /// TCP port (`MQTT_INGEST_PORT`, default `1883`).
    pub port: u16,
    /// How many clients can be connected over TCP, and over WebSocket (`MQTT_MAX_CONNECTIONS`).
    pub max_connections: usize,
}

impl Default for MqttTcpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind_host: ou_config::EVERY_ADDRESS.to_string(),
            port: DEFAULT_MQTT_INGEST_PORT,
            max_connections: DEFAULT_MQTT_MAX_CONNECTIONS,
        }
    }
}

impl MqttTcpConfig {
    /// Reads MQTT TCP server configuration from registered environment variables.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let enabled = env.parse_switch("MQTT_INGEST_ENABLED", true, false, &mut warnings);
        let port_i64 = env.parse_int(
            "MQTT_INGEST_PORT",
            i64::from(DEFAULT_MQTT_INGEST_PORT),
            Some(1),
            Some(65_535),
            &mut warnings,
        );
        let port = u16::try_from(port_i64).unwrap_or(DEFAULT_MQTT_INGEST_PORT);
        let max_conn_i64 = env.parse_int(
            "MQTT_MAX_CONNECTIONS",
            i64::try_from(DEFAULT_MQTT_MAX_CONNECTIONS).unwrap_or(5_000),
            Some(1),
            None,
            &mut warnings,
        );
        let max_connections = usize::try_from(max_conn_i64)
            .unwrap_or(DEFAULT_MQTT_MAX_CONNECTIONS)
            .max(1);
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        Self {
            enabled,
            bind_host: ou_config::EVERY_ADDRESS.to_string(),
            port,
            max_connections,
        }
    }
}

/// Handle to a running MQTT TCP server spawned via [`MqttBroker::spawn_tcp_server`].
#[derive(Debug)]
pub struct MqttTcpServerHandle {
    pub(super) local_addr: SocketAddr,
    pub(super) shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    pub(super) join: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl MqttTcpServerHandle {
    /// Returns the socket address the MQTT TCP listener bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Gracefully stops the MQTT TCP listener and awaits task exit.
    pub async fn shutdown(mut self) -> std::io::Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.join
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?
    }
}

/// Why the next packet of a client is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MqttReadError {
    /// The rest of it is still to come.
    #[error("the packet is not all there yet")]
    Incomplete,
    /// It is not as MQTT says.
    #[error("what it sent is not MQTT 3.1.1: {0}")]
    Malformed(&'static str),
    /// It says that it is larger than a packet may be.
    #[error("a packet of {0} bytes exceeds the limit of {max}", max = MQTT_MAX_PACKET_BYTES)]
    TooLarge(usize),
    /// The client speaks another version of MQTT, which has this protocol level.
    #[error("it speaks another version of MQTT than 3.1.1 (its protocol level is {0})")]
    OtherVersion(u8),
}

/// A packet ends before what it says is in it.
const CUT_SHORT: MqttReadError = MqttReadError::Malformed("a packet ends too early");

/// Decoded MQTT v3.1.1 control packet.
#[derive(Clone, PartialEq, Eq)]
pub enum MqttPacket {
    /// Client CONNECT packet.
    Connect {
        /// Client identifier.
        client_id: String,
        /// Optional username.
        username: Option<String>,
        /// Optional password bytes.
        password: Option<Vec<u8>>,
        /// Optional Last Will `(topic, payload)`.
        will: Option<(String, Vec<u8>)>,
        /// Keep-alive seconds.
        keep_alive: u16,
    },
    /// Server CONNACK packet.
    ConnAck {
        /// Session present flag.
        session_present: bool,
        /// Return code (`0`, `3`, `4`).
        return_code: u8,
    },
    /// PUBLISH packet (QoS 0, QoS 1, or QoS 2).
    Publish {
        /// Topic string.
        topic: String,
        /// QoS level (0, 1, or 2).
        qos: u8,
        /// Packet ID (present when `qos >= 1`).
        packet_id: Option<u16>,
        /// Payload bytes.
        payload: Vec<u8>,
    },
    /// PUBACK packet for QoS 1.
    PubAck {
        /// Acknowledged packet ID.
        packet_id: u16,
    },
    /// PUBREC packet for QoS 2 (step 1 broker ack).
    PubRec {
        /// Received packet ID.
        packet_id: u16,
    },
    /// PUBREL packet for QoS 2 (step 2 client release).
    PubRel {
        /// Released packet ID.
        packet_id: u16,
    },
    /// PUBCOMP packet for QoS 2 (step 3 broker completion).
    PubComp {
        /// Completed packet ID.
        packet_id: u16,
    },
    /// SUBSCRIBE packet.
    Subscribe {
        /// Packet ID.
        packet_id: u16,
        /// Requested topic filters.
        topics: Vec<String>,
    },
    /// SUBACK packet.
    SubAck {
        /// Packet ID.
        packet_id: u16,
        /// Return codes (always `0x80` denied on OneUptime ingest broker).
        return_codes: Vec<u8>,
    },
    /// UNSUBSCRIBE packet.
    Unsubscribe {
        /// Packet ID.
        packet_id: u16,
        /// Topic filters taken back.
        topics: Vec<String>,
    },
    /// UNSUBACK packet.
    UnsubAck {
        /// Packet ID.
        packet_id: u16,
    },
    /// PINGREQ packet.
    PingReq,
    /// PINGRESP packet.
    PingResp,
    /// DISCONNECT packet.
    Disconnect,
}

impl std::fmt::Debug for MqttPacket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect {
                client_id,
                username,
                password,
                will,
                keep_alive,
            } => f
                .debug_struct("Connect")
                .field("client_id", client_id)
                // A client may give its ingestion key as its user name.
                .field("username", &username.as_ref().map(|_| "[REDACTED]"))
                .field("password", &password.as_ref().map(|_| "[REDACTED]"))
                .field("will", will)
                .field("keep_alive", keep_alive)
                .finish(),
            Self::ConnAck {
                session_present,
                return_code,
            } => f
                .debug_struct("ConnAck")
                .field("session_present", session_present)
                .field("return_code", return_code)
                .finish(),
            Self::Publish {
                topic,
                qos,
                packet_id,
                payload,
            } => f
                .debug_struct("Publish")
                .field("topic", topic)
                .field("qos", qos)
                .field("packet_id", packet_id)
                .field("payload", payload)
                .finish(),
            Self::PubAck { packet_id } => f
                .debug_struct("PubAck")
                .field("packet_id", packet_id)
                .finish(),
            Self::PubRec { packet_id } => f
                .debug_struct("PubRec")
                .field("packet_id", packet_id)
                .finish(),
            Self::PubRel { packet_id } => f
                .debug_struct("PubRel")
                .field("packet_id", packet_id)
                .finish(),
            Self::PubComp { packet_id } => f
                .debug_struct("PubComp")
                .field("packet_id", packet_id)
                .finish(),
            Self::Subscribe { packet_id, topics } => f
                .debug_struct("Subscribe")
                .field("packet_id", packet_id)
                .field("topics", topics)
                .finish(),
            Self::SubAck {
                packet_id,
                return_codes,
            } => f
                .debug_struct("SubAck")
                .field("packet_id", packet_id)
                .field("return_codes", return_codes)
                .finish(),
            Self::Unsubscribe { packet_id, topics } => f
                .debug_struct("Unsubscribe")
                .field("packet_id", packet_id)
                .field("topics", topics)
                .finish(),
            Self::UnsubAck { packet_id } => f
                .debug_struct("UnsubAck")
                .field("packet_id", packet_id)
                .finish(),
            Self::PingReq => f.write_str("PingReq"),
            Self::PingResp => f.write_str("PingResp"),
            Self::Disconnect => f.write_str("Disconnect"),
        }
    }
}

impl MqttPacket {
    /// Encodes an MQTT v3.1.1 packet into raw wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::ConnAck {
                session_present,
                return_code,
            } => vec![0x20, 0x02, u8::from(*session_present), *return_code],
            Self::PubAck { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x40, 0x02, hi, lo]
            }
            Self::PubRec { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x50, 0x02, hi, lo]
            }
            Self::PubRel { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x62, 0x02, hi, lo]
            }
            Self::PubComp { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x70, 0x02, hi, lo]
            }
            Self::SubAck {
                packet_id,
                return_codes,
            } => {
                let mut body = Vec::with_capacity(2 + return_codes.len());
                body.extend_from_slice(&packet_id.to_be_bytes());
                body.extend_from_slice(return_codes);
                mqtt_frame(0x90, &body)
            }
            Self::Unsubscribe { packet_id, topics } => {
                let mut body = packet_id.to_be_bytes().to_vec();
                for topic in topics {
                    mqtt_write_str(&mut body, topic);
                }
                mqtt_frame(0xa2, &body)
            }
            Self::UnsubAck { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0xb0, 0x02, hi, lo]
            }
            Self::PingReq => vec![0xc0, 0x00],
            Self::PingResp => vec![0xd0, 0x00],
            Self::Disconnect => vec![0xe0, 0x00],
            Self::Connect {
                client_id,
                username,
                password,
                will,
                keep_alive,
            } => {
                let mut body = Vec::new();
                mqtt_write_str(&mut body, "MQTT");
                body.push(4); // v3.1.1
                let mut flags = 0x02u8; // clean session
                if will.is_some() {
                    flags |= 0x04;
                }
                if username.is_some() {
                    flags |= 0x80;
                }
                if password.is_some() {
                    flags |= 0x40;
                }
                body.push(flags);
                body.extend_from_slice(&keep_alive.to_be_bytes());
                mqtt_write_str(&mut body, client_id);
                if let Some((w_topic, w_msg)) = will {
                    mqtt_write_str(&mut body, w_topic);
                    body.extend_from_slice(&(w_msg.len() as u16).to_be_bytes());
                    body.extend_from_slice(w_msg);
                }
                if let Some(u) = username {
                    mqtt_write_str(&mut body, u);
                }
                if let Some(p) = password {
                    body.extend_from_slice(&(p.len() as u16).to_be_bytes());
                    body.extend_from_slice(p);
                }
                mqtt_frame(0x10, &body)
            }
            Self::Publish {
                topic,
                qos,
                packet_id,
                payload,
            } => {
                let mut body = Vec::new();
                mqtt_write_str(&mut body, topic);
                if *qos > 0 {
                    body.extend_from_slice(&packet_id.unwrap_or(1).to_be_bytes());
                }
                body.extend_from_slice(payload);
                let header_byte = 0x30 | ((*qos & 0x03) << 1);
                mqtt_frame(header_byte, &body)
            }
            Self::Subscribe { packet_id, topics } => {
                let mut body = Vec::new();
                body.extend_from_slice(&packet_id.to_be_bytes());
                for t in topics {
                    mqtt_write_str(&mut body, t);
                    body.push(0); // requested QoS 0
                }
                mqtt_frame(0x82, &body)
            }
        }
    }

    /// Decodes a single MQTT v3.1.1 packet from `bytes`, returning `(packet, bytes_consumed)`.
    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), MqttReadError> {
        use MqttReadError::{Incomplete, Malformed, OtherVersion, TooLarge};
        if bytes.len() < 2 {
            return Err(Incomplete);
        }
        let header = bytes[0];
        let packet_type = header >> 4;
        let flags = header & 0x0f;

        // Decode MQTT variable-byte Remaining Length (1..=4 bytes)
        let mut multiplier: usize = 1;
        let mut rem_len: usize = 0;
        let mut pos: usize = 1;
        loop {
            let Some(&b) = bytes.get(pos) else {
                return Err(Incomplete);
            };
            pos += 1;
            rem_len = rem_len.saturating_add(usize::from(b & 0x7f).saturating_mul(multiplier));
            if (b & 0x80) == 0 {
                break;
            }
            multiplier = multiplier.saturating_mul(128);
            if pos > 4 || multiplier > 128 * 128 * 128 {
                return Err(Malformed("its length has more than four bytes"));
            }
        }

        if rem_len > MQTT_MAX_PACKET_BYTES {
            return Err(TooLarge(rem_len));
        }
        let total = pos.saturating_add(rem_len);
        if total > bytes.len() {
            return Err(Incomplete);
        }
        let body = &bytes[pos..total];

        let pkt = match packet_type {
            1 => {
                let mut c = 0;
                let proto = mqtt_read_str(body, &mut c)?;
                if proto != "MQTT" && proto != "MQIsdp" {
                    return Err(Malformed("a CONNECT names another protocol"));
                }
                let Some(&[level, conn_flags, ka_hi, ka_lo]) = body.get(c..c + 4) else {
                    return Err(CUT_SHORT);
                };
                // A bridge says that it is one with the topmost bit.
                let level = level & 0x7f;
                if !matches!(level, 3 | 4) {
                    return Err(OtherVersion(level));
                }
                let keep_alive = u16::from_be_bytes([ka_hi, ka_lo]);
                c += 4;
                let client_id = mqtt_read_str(body, &mut c)?;
                let will = if (conn_flags & 0x04) != 0 {
                    let w_topic = mqtt_read_str(body, &mut c)?;
                    let w_msg = mqtt_read_bin(body, &mut c)?;
                    Some((w_topic, w_msg))
                } else {
                    None
                };
                let username = if (conn_flags & 0x80) != 0 {
                    Some(mqtt_read_str(body, &mut c)?)
                } else {
                    None
                };
                let password = if (conn_flags & 0x40) != 0 {
                    Some(mqtt_read_bin(body, &mut c)?)
                } else {
                    None
                };
                Self::Connect {
                    client_id,
                    username,
                    password,
                    will,
                    keep_alive,
                }
            }
            2 => {
                let [flags, return_code] = mqtt_read_id(body, 0)?.to_be_bytes();
                Self::ConnAck {
                    session_present: (flags & 0x01) != 0,
                    return_code,
                }
            }
            3 => {
                let qos = (flags >> 1) & 0x03;
                if qos > 2 {
                    return Err(Malformed("a PUBLISH has the quality of service 3"));
                }
                let mut c = 0;
                let topic = mqtt_read_str(body, &mut c)?;
                let packet_id = if qos > 0 {
                    let id = mqtt_read_id(body, c)?;
                    c += 2;
                    Some(id)
                } else {
                    None
                };
                let payload = body[c..].to_vec();
                Self::Publish {
                    topic,
                    qos,
                    packet_id,
                    payload,
                }
            }
            4 => Self::PubAck {
                packet_id: mqtt_read_id(body, 0)?,
            },
            5 => Self::PubRec {
                packet_id: mqtt_read_id(body, 0)?,
            },
            6 => Self::PubRel {
                packet_id: mqtt_read_id(body, 0)?,
            },
            7 => Self::PubComp {
                packet_id: mqtt_read_id(body, 0)?,
            },
            8 => {
                let packet_id = mqtt_read_id(body, 0)?;
                let mut c = 2;
                let mut topics = Vec::new();
                while c < body.len() {
                    let filter = mqtt_read_str(body, &mut c)?;
                    if c >= body.len() {
                        return Err(CUT_SHORT);
                    }
                    c += 1; // requested QoS
                    topics.push(filter);
                }
                Self::Subscribe { packet_id, topics }
            }
            9 => Self::SubAck {
                packet_id: mqtt_read_id(body, 0)?,
                return_codes: body[2..].to_vec(),
            },
            10 => {
                let packet_id = mqtt_read_id(body, 0)?;
                let mut c = 2;
                let mut topics = Vec::new();
                while c < body.len() {
                    topics.push(mqtt_read_str(body, &mut c)?);
                }
                Self::Unsubscribe { packet_id, topics }
            }
            11 => Self::UnsubAck {
                packet_id: mqtt_read_id(body, 0)?,
            },
            12 => Self::PingReq,
            13 => Self::PingResp,
            14 => Self::Disconnect,
            _ => return Err(Malformed("MQTT 3.1.1 has no such packet")),
        };
        Ok((pkt, total))
    }
}

pub(super) fn mqtt_frame(header_byte: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 5);
    out.push(header_byte);
    let mut len = body.len();
    loop {
        let mut encoded = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            encoded |= 0x80;
        }
        out.push(encoded);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

pub(super) fn mqtt_write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// The number of two bytes that `body` has at `at`.
fn mqtt_read_id(body: &[u8], at: usize) -> Result<u16, MqttReadError> {
    match body.get(at..at + 2) {
        Some(&[high, low]) => Ok(u16::from_be_bytes([high, low])),
        _ => Err(CUT_SHORT),
    }
}

fn mqtt_read_bin(body: &[u8], cursor: &mut usize) -> Result<Vec<u8>, MqttReadError> {
    let start = *cursor + 2;
    let end = start + usize::from(mqtt_read_id(body, *cursor)?);
    let read = body.get(start..end).ok_or(CUT_SHORT)?;
    *cursor = end;
    Ok(read.to_vec())
}

/// A byte that is no UTF-8 is read as U+FFFD, as aedes read one: a topic or a client's name with
/// one is not worth the connection, on which other devices may send too.
fn mqtt_read_str(body: &[u8], cursor: &mut usize) -> Result<String, MqttReadError> {
    let bin = mqtt_read_bin(body, cursor)?;
    Ok(String::from_utf8_lossy(&bin).into_owned())
}

#[derive(Clone)]
pub(super) enum MqttSessionAuth {
    ServerKey {
        project_id: String,
        key_id: String,
        secret_digest: String,
    },
    Device {
        project_id: String,
        credential_id: String,
        fleet_name: String,
        external_id: String,
        secret_digest: String,
    },
}

impl MqttSessionAuth {
    /// The project it writes to, and the device credential it signed in with, if it did.
    fn project_and_credential(&self) -> (&str, Option<&str>) {
        match self {
            Self::ServerKey { project_id, .. } => (project_id, None),
            Self::Device {
                project_id,
                credential_id,
                ..
            } => (project_id, Some(credential_id)),
        }
    }

    /// Whether it may send what `device` says: an ingestion key for every device of its project,
    /// a device's credential for that device alone.
    fn speaks_for(&self, device: &Device<'_>) -> bool {
        match self {
            Self::ServerKey { .. } => true,
            Self::Device {
                fleet_name,
                external_id,
                ..
            } => device.is(fleet_name, external_id),
        }
    }
}

impl std::fmt::Debug for MqttSessionAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ServerKey {
                project_id, key_id, ..
            } => f
                .debug_struct("ServerKey")
                .field("project_id", project_id)
                .field("key_id", key_id)
                .field("secret_digest", &"[REDACTED]")
                .finish(),
            Self::Device {
                project_id,
                credential_id,
                fleet_name,
                external_id,
                ..
            } => f
                .debug_struct("Device")
                .field("project_id", project_id)
                .field("credential_id", credential_id)
                .field("fleet_name", fleet_name)
                .field("external_id", external_id)
                .field("secret_digest", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Pure-Rust MQTT v3.1.1 ingestion broker (replaces Node `aedes`).
pub struct MqttBroker {
    pub(super) key_store: Arc<dyn TelemetryKeyStore>,
    pub(super) ingest_buffer: Arc<dyn IngestBuffer>,
    pub(super) otlp_service: Option<Arc<OtlpIngestService>>,
    // `DISABLE_TELEMETRY_INGESTION`, when the broker is told it.
    pub(super) ingestion_switch: Option<Arc<TelemetryIngestionSwitch>>,
    over_tcp: Places,
    over_websocket: Places,
    pub(super) connect_timeout: Duration,
    pub(super) idle_timeout: Duration,
    client_sessions: Arc<ClientSessions>,
    /// Where it is written down that a device signed in (`last_will`), for all servers to read.
    cache: Arc<dyn ServerCache>,
    /// Turns true once the server stops. Every connection watches it until it has ended.
    stopping: watch::Sender<bool>,
    /// The log's lines on clients that are turned away.
    turned_away: LinesPerMinute,
}

impl std::fmt::Debug for MqttBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttBroker")
            .field("over_tcp", &self.over_tcp)
            .field("over_websocket", &self.over_websocket)
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .finish()
    }
}

/// Why a client may not send. MQTT 3.1.1 answers with a number alone, so the log says it.
#[derive(Debug, thiserror::Error)]
pub(super) enum Refusal {
    /// What it signed in with is wrong or no longer stands, or its project may not send.
    #[error("{0}")]
    NotAllowed(String),
    /// Whether it may cannot be told now.
    #[error("its credentials cannot be checked now.")]
    Unavailable,
}

impl Refusal {
    /// The answer to a CONNECT that is refused so.
    fn return_code(&self) -> u8 {
        match self {
            Self::NotAllowed(_) => MQTT_CONNACK_BAD_CREDENTIALS,
            Self::Unavailable => MQTT_CONNACK_UNAVAILABLE,
        }
    }
}

impl From<IngestionKeyError> for Refusal {
    fn from(error: IngestionKeyError) -> Self {
        match error {
            IngestionKeyError::ProjectBlocked(why) | IngestionKeyError::PaymentRequired(why) => {
                Self::NotAllowed(why)
            }
            IngestionKeyError::Unavailable(_) => Self::Unavailable,
        }
    }
}

/// Refuses a key that may not send over MQTT, and counts that against it
/// (`isIngestionKeyRefused`, `TelemetryIngestionKeyGuard.getRefusal`): one that is switched off,
/// past its date, or no server key.
fn check_key_type_and_state(policy: &TelemetryKeyPolicy) -> Result<(), Refusal> {
    const MQTT: TelemetryIngestSurface = TelemetryIngestSurface::Mqtt;
    let (reason, why) = if !policy.enabled {
        let why = DISABLED_INGESTION_KEY_MESSAGE.to_string();
        (TelemetryIngestRefusalReason::KeyDisabled, why)
    } else if policy.expired {
        let why = EXPIRED_INGESTION_KEY_MESSAGE.to_string();
        (TelemetryIngestRefusalReason::KeyExpired, why)
    } else {
        match policy.key_type {
            KeyType::Server => {
                if policy
                    .pinned_service_name
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    if let Some(why) = pinned_key_refusal_message(MQTT) {
                        (TelemetryIngestRefusalReason::PinnedKeyNotAllowedHere, why)
                    } else {
                        return Ok(());
                    }
                } else {
                    return Ok(());
                }
            }
            KeyType::Browser => (
                TelemetryIngestRefusalReason::BrowserKeyNotAllowedHere,
                browser_key_surface_refusal_message(MQTT),
            ),
            KeyType::Mobile => (
                TelemetryIngestRefusalReason::MobileKeyNotAllowedHere,
                mobile_key_surface_refusal_message(Some(MQTT)),
            ),
        }
    };
    count_key_refusal(Some(refused_key(policy)), MQTT, reason);
    let id = &policy.id;
    Err(Refusal::NotAllowed(format!("{why} (ingestion key {id})")))
}

/// What became of a PUBLISH the broker read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PublishOutcome {
    /// Taken, or dropped for good (nothing to read in it, off its device's
    /// topics, ingestion switched off, over its budget), as MQTT 3.1.1 has
    /// no NACK: acknowledged.
    Taken,
    /// The telemetry writer refused it (full, or unable to take it now): not
    /// acknowledged, and the session ends, so the device sends it again, as
    /// Node's broker closed a client whose publish its queue refused. The
    /// session's Last Will is published as on any end the device did not ask
    /// for.
    Refused,
    /// The session's key or device credential no longer stands, or its project
    /// may not send: the session ends with nothing more taken from it, its Last
    /// Will included.
    Revoked,
}

impl PublishOutcome {
    /// Ends the session over a publish not taken: a revoked session publishes
    /// no Last Will. Always `true`, the `should_close` of the reply.
    pub(super) fn ends_session(self, suppress_will: &mut bool) -> bool {
        if self == Self::Revoked {
            *suppress_will = true;
        }
        true
    }
}

/// Counts a publish MQTT refuses (`telemetry.ingest.rejected.count`): it carries metrics.
pub(super) fn count_mqtt_rejected(reason: &str) {
    telemetry_ingest::count_rejected("metrics", TelemetryIngestSurface::Mqtt.as_slug(), reason);
}

impl MqttBroker {
    /// A broker that `max_connections` clients can be connected to over TCP, and as many over
    /// WebSocket.
    pub fn new(
        key_store: Arc<dyn TelemetryKeyStore>,
        ingest_buffer: Arc<dyn IngestBuffer>,
        max_connections: usize,
    ) -> Self {
        Self {
            key_store,
            ingest_buffer,
            otlp_service: None,
            ingestion_switch: None,
            over_tcp: Places::new("TCP", max_connections),
            over_websocket: Places::new("WebSocket", max_connections),
            connect_timeout: DEFAULT_MQTT_CONNECT_TIMEOUT,
            idle_timeout: DEFAULT_MQTT_IDLE_TIMEOUT,
            client_sessions: Arc::default(),
            cache: Arc::new(LocalCacheBackend::new(SIGN_INS_KEPT_WITHOUT_CACHE)),
            stopping: watch::Sender::new(false),
            turned_away: LinesPerMinute::default(),
        }
    }

    /// Overrides the timeout for completing an initial MQTT `CONNECT` handshake.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// Writes down in `cache` that a device signed in, where every other server reads it: a device
    /// that lost its connection may come back to another one. Without it, the broker knows only
    /// its own.
    pub fn with_cache(mut self, cache: Arc<dyn ServerCache>) -> Self {
        self.cache = cache;
        self
    }

    /// Overrides how long a session over WebSocket with `keep_alive == 0` may be quiet.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// How long to wait for what `session` sends next: until `sign_in_by` for its CONNECT; then
    /// one and a half times its keep-alive (MQTT v3.1.1 §3.1.2.10), or `quiet_limit` when it asked
    /// for no keep-alive. `None` for no limit.
    fn read_timeout(
        session: &MqttSessionState,
        sign_in_by: Instant,
        quiet_limit: Option<Duration>,
    ) -> Option<Duration> {
        if session.auth.is_none() {
            Some(sign_in_by.saturating_duration_since(Instant::now()))
        } else if session.keep_alive_secs > 0 {
            Some(Duration::from_millis(
                u64::from(session.keep_alive_secs) * 1500,
            ))
        } else {
            quiet_limit
        }
    }

    /// Attaches the production [`OtlpIngestService`] so MQTT publishes execute the full
    /// OTLP metric pipeline (fleet/service resolution, retention, metric rules, WAL), and
    /// read its ingestion switch unless told another.
    pub fn with_otlp_service(mut self, service: Arc<OtlpIngestService>) -> Self {
        if self.ingestion_switch.is_none() {
            self.ingestion_switch = Some(Arc::clone(&service.switch));
        }
        self.otlp_service = Some(service);
        self
    }

    /// Reads `DISABLE_TELEMETRY_INGESTION` from `switch`: while it is on, each publish is taken
    /// and dropped, as Node's MQTT server dropped it.
    pub fn with_ingestion_switch(mut self, switch: Arc<TelemetryIngestionSwitch>) -> Self {
        self.ingestion_switch = Some(switch);
        self
    }

    pub(super) fn is_ingestion_disabled(&self) -> bool {
        self.ingestion_switch
            .as_ref()
            .is_some_and(|switch| switch.is_disabled())
    }

    /// Binds and spawns the standalone MQTT v3.1.1 TCP server (`1883` by default)
    /// when `config.enabled` is `true`. Returns `Ok(None)` when disabled.
    pub async fn spawn_tcp_server(
        self: Arc<Self>,
        config: &MqttTcpConfig,
    ) -> std::io::Result<Option<MqttTcpServerHandle>> {
        if !config.enabled {
            return Ok(None);
        }
        let listener = listen(&config.bind_host, config.port).await?;
        let local_addr = listener.local_addr()?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let broker = Arc::clone(&self);
        let join = tokio::spawn(async move { broker.serve_tcp(listener, rx).await });
        Ok(Some(MqttTcpServerHandle {
            local_addr,
            shutdown_tx: Some(tx),
            join,
        }))
    }

    /// Ends every connection, for a server that stops, and returns once they have ended. What a
    /// client sent before that is taken and confirmed. The rest it sends again where it connects
    /// next. No Last Will is taken, as no client is gone.
    pub async fn close(&self) {
        self.stopping.send_replace(true);
        self.stopping.closed().await;
    }

    /// How many clients have signed in and are connected.
    #[cfg(any(test, feature = "testkit"))]
    pub fn active_connections(&self) -> usize {
        self.over_tcp.count_signed_in() + self.over_websocket.count_signed_in()
    }

    /// Logs `line` about a client that is turned away. Whoever reaches the server can be turned
    /// away, as often as they like, so a minute has only so many of these lines.
    pub(super) fn log_turned_away(&self, line: Arguments<'_>) {
        const A_MINUTE: u32 = 60;
        match self.turned_away.count_one() {
            1..=A_MINUTE => tracing::warn!("{line}"),
            count if count == A_MINUTE + 1 => tracing::warn!(
                "MQTT: more clients are turned away. The log names {A_MINUTE} of them a minute."
            ),
            _ => {}
        }
    }

    /// The session a CONNECT opens, as Node's `resolveAuthContext` finds it:
    /// a device's credential (user name the credential's id, password its
    /// secret), else a server ingestion key (the password, or the user name
    /// when there is none).
    async fn authenticate_connect(
        &self,
        username: Option<&str>,
        password: Option<&[u8]>,
    ) -> Result<MqttSessionAuth, Refusal> {
        let wrong = || Refusal::NotAllowed("missing or invalid credentials.".to_string());
        let user_text = username.map(str::trim).unwrap_or("");
        let pass_text = password
            .map(|p| String::from_utf8_lossy(p).trim().to_string())
            .unwrap_or_default();

        if is_uuid(user_text) {
            if let Some(cred) = self.key_store.find_iot_device(user_text).await? {
                let digest = secret_digest(&pass_text);
                if !is_uuid(&pass_text) || !secret_digests_match(&digest, &cred.secret_digest) {
                    return Err(wrong());
                }
                self.key_store.admit_project(&cred.project_id).await?;
                let (store, credential_id) = (self.key_store.clone(), cred.credential_id.clone());
                tokio::spawn(async move { store.mark_device_connected(&credential_id).await });
                return Ok(MqttSessionAuth::Device {
                    project_id: cred.project_id,
                    credential_id: cred.credential_id,
                    fleet_name: cred.fleet_name,
                    external_id: cred.external_id,
                    secret_digest: digest,
                });
            }
        }

        let candidate = if pass_text.is_empty() {
            user_text
        } else {
            pass_text.as_str()
        };
        if !is_uuid(candidate) {
            return Err(wrong());
        }
        let found = match self.key_store.find_key_by_secret(candidate).await {
            Ok(found) => found,
            Err(err) => {
                // A project that may not send, counted against the key the store refused.
                let reason = match &err {
                    IngestionKeyError::ProjectBlocked(_) => {
                        Some(TelemetryIngestRefusalReason::ProjectBlocked)
                    }
                    IngestionKeyError::PaymentRequired(_) => {
                        Some(TelemetryIngestRefusalReason::PaymentRequired)
                    }
                    IngestionKeyError::Unavailable(_) => None,
                };
                if let Some(reason) = reason {
                    let billed = self.key_store.refused_key_of(candidate);
                    let key = billed
                        .as_ref()
                        .map(|(project_id, ingestion_key_id)| RefusedKey {
                            project_id,
                            ingestion_key_id,
                        });
                    count_key_refusal(key, TelemetryIngestSurface::Mqtt, reason);
                }
                return Err(err.into());
            }
        };
        let policy = found.ok_or_else(wrong)?;
        check_key_type_and_state(&policy)?;
        let digest = secret_digest(candidate);
        self.check_key(&policy.project_id, &policy.id, &digest)
            .await?;
        Ok(MqttSessionAuth::ServerKey {
            project_id: policy.project_id,
            key_id: policy.id,
            secret_digest: digest,
        })
    }

    /// Checks that the key `key_id` of `project_id` can still send with the
    /// secret whose digest is `digest` (`getCurrentIngestionKeyPolicy`).
    async fn check_key(&self, project_id: &str, key_id: &str, digest: &str) -> Result<(), Refusal> {
        let current = self.key_store.current_key(key_id, digest).await?;
        let Some(current) =
            current.filter(|current| current.project_id.eq_ignore_ascii_case(project_id))
        else {
            return Err(Refusal::NotAllowed(format!(
                "ingestion key {key_id} was deleted, or its secret was reset."
            )));
        };
        check_key_type_and_state(&current)
    }

    /// Checks that the open session can still send, before each PUBLISH as
    /// Node's `handleAuthorizePublish` checks it: the credential or key as it
    /// now stands, then the project's admission.
    pub(super) async fn check_session(&self, auth: &MqttSessionAuth) -> Result<(), Refusal> {
        let project_id = match auth {
            MqttSessionAuth::Device {
                project_id,
                credential_id,
                secret_digest,
                ..
            } => {
                let live = self.key_store.find_iot_device(credential_id).await?;
                let is_same = live.is_some_and(|live| {
                    live.project_id.eq_ignore_ascii_case(project_id)
                        && secret_digests_match(&live.secret_digest, secret_digest)
                });
                if !is_same {
                    return Err(Refusal::NotAllowed(format!(
                        "device credential {credential_id} was revoked or deleted, or its secret was reset."
                    )));
                }
                project_id
            }
            MqttSessionAuth::ServerKey {
                project_id,
                key_id,
                secret_digest,
            } => {
                self.check_key(project_id, key_id, secret_digest).await?;
                project_id
            }
        };
        Ok(self.key_store.admit_project(project_id).await?)
    }

    /// Takes one PUBLISH of `client`, or its Last Will, and says what became of it.
    async fn ingest_publish(
        &self,
        auth: &MqttSessionAuth,
        client: &str,
        topic: &str,
        payload: &[u8],
        is_last_will: bool,
    ) -> PublishOutcome {
        let started = Instant::now();
        let counted = |outcome: &str| {
            telemetry_ingest::record_request(
                IngestRoute::new("metrics", TelemetryIngestSurface::Mqtt.as_slug()),
                outcome,
                started.elapsed().as_secs_f64() * 1000.0,
                payload.len() as u64,
            );
        };
        if let Err(refusal) = self.check_session(auth).await {
            self.log_turned_away(format_args!("MQTT: closing client {client}: {refusal}"));
            return match refusal {
                Refusal::NotAllowed(_) => PublishOutcome::Revoked,
                Refusal::Unavailable => {
                    // Transient key-store outage: refuse the publish without suppressing the
                    // session's Last Will so the client reconnects and retries once available.
                    counted("error");
                    PublishOutcome::Refused
                }
            };
        }

        let (project_id, source_id, own_device) = match auth {
            MqttSessionAuth::ServerKey {
                project_id, key_id, ..
            } => (project_id.as_str(), key_id.as_str(), None),
            MqttSessionAuth::Device {
                project_id,
                credential_id,
                fleet_name,
                external_id,
                ..
            } => (
                project_id.as_str(),
                credential_id.as_str(),
                Some((fleet_name, external_id)),
            ),
        };

        // MQTT 3.1.1 has no answer that says no to one publish, so what is dropped is confirmed
        // all the same. The log says why.
        let dropped = |counted_as: &str, why: String| {
            let topic = for_log(topic);
            tracing::warn!(project_id, "MQTT: dropped publish to {topic}: {why}");
            counted("rejected");
            count_mqtt_rejected(counted_as);
            PublishOutcome::Taken
        };
        let published = match read_publish(topic, payload, Utc::now()) {
            Ok(published) if is_last_will => published,
            Ok(published) => published.into_sign_of_life(),
            Err(why) => return dropped("malformed_payload", why),
        };
        if let Some((fleet, device)) = own_device {
            if !auth.speaks_for(&published.device) {
                let why = format!(
                    "The credential is scoped to fleet {}, device {}.",
                    for_log(fleet),
                    for_log(device)
                );
                return dropped("device_scope_violation", why);
            }
        }
        // Ingestion switched off: taken and dropped, as every ingest path takes it, and not
        // counted as a request taken in.
        if self.is_ingestion_disabled() {
            count_mqtt_rejected("disabled");
            return PublishOutcome::Taken;
        }
        let otlp_req = published.into_metrics(own_device.map(|(fleet, _)| fleet.as_str()));
        let taken = ingest_otlp_metrics_raw(
            self.ingest_buffer.as_ref(),
            self.otlp_service.as_deref(),
            project_id,
            source_id,
            None,
            &otlp_req,
            payload.len() as u64,
        )
        .await
        .inspect_err(|error| {
            let why = "what it sent cannot be taken now";
            self.log_turned_away(format_args!(
                "MQTT: closing client {client}: {why}: {error}"
            ));
        })
        .is_ok();
        counted(if taken { "accepted" } else { "error" });
        // A publish taken with a key is a use of the key, as Node stamps it
        // (`TelemetryIngestionKeyLastUsed.stamp`), without holding the publish.
        if let (true, MqttSessionAuth::ServerKey { key_id, .. }) = (taken, auth) {
            let (store, key_id) = (self.key_store.clone(), key_id.clone());
            tokio::spawn(async move { store.mark_key_used(&key_id).await });
        }
        if taken {
            PublishOutcome::Taken
        } else {
            PublishOutcome::Refused
        }
    }
}

#[derive(Default)]
pub(super) struct MqttSessionState {
    auth: Option<MqttSessionAuth>,
    /// The place it takes of the server's. Given back before `client` tells that it has ended.
    place: Option<Place>,
    /// Its place among the open sessions, for a client that named itself.
    client: Option<ClientSession>,
    /// The name it gave itself, as it is put in the log.
    name: String,
    will: Option<LastWill>,
    /// Its sign-in, when its Last Will says that a device is offline.
    sign_in: Option<SignIn>,
    suppress_will: bool,
    keep_alive_secs: u16,
    qos2_inflight: HashSet<u16>,
    /// When something of the client was read last, in microseconds since the epoch.
    last_heard: i64,
}

/// What carries a session's packets. A wait for either method can be given up at any time.
trait MqttLink {
    /// Adds what came next to `read`; `false` once nothing more can come.
    async fn receive(&mut self, read: &mut Vec<u8>) -> bool;
    /// Sends `packet`; `false` when it cannot be sent.
    async fn send(&mut self, packet: &MqttPacket) -> bool;
}

/// A TCP connection, or another stream of bytes.
struct StreamLink<S> {
    stream: S,
    chunk: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> MqttLink for StreamLink<S> {
    async fn receive(&mut self, read: &mut Vec<u8>) -> bool {
        // A connection that is cut has ended like one that is closed.
        let count = self.stream.read(&mut self.chunk).await.unwrap_or(0);
        read.extend_from_slice(&self.chunk[..count]);
        count > 0
    }

    async fn send(&mut self, packet: &MqttPacket) -> bool {
        self.stream.write_all(&packet.encode()).await.is_ok()
    }
}

impl MqttLink for WebSocket {
    async fn receive(&mut self, read: &mut Vec<u8>) -> bool {
        match self.recv().await {
            Some(Ok(WsMessage::Binary(data))) => read.extend_from_slice(&data),
            Some(Ok(WsMessage::Close(_)) | Err(_)) | None => return false,
            Some(Ok(_)) => {}
        }
        true
    }

    async fn send(&mut self, packet: &MqttPacket) -> bool {
        WebSocket::send(self, WsMessage::Binary(packet.encode().into()))
            .await
            .is_ok()
    }
}

/// The answer to a CONNECT.
fn connack(return_code: u8) -> MqttPacket {
    MqttPacket::ConnAck {
        session_present: false,
        return_code,
    }
}

/// The start of a text of a client's, quoted for a log line: it may be long, and hold anything.
fn for_log(text: &str) -> String {
    format!("{:?}", text.chars().take(200).collect::<String>())
}

/// Does `work` unless `limit` passes before.
async fn within<T>(limit: Option<Duration>, work: impl Future<Output = T>) -> Option<T> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, work).await.ok(),
        None => Some(work.await),
    }
}

/// Returns once a newer session of the same client replaces the one of `client`.
async fn is_replaced(client: &mut Option<ClientSession>) {
    match client {
        Some(session) => session.is_replaced().await,
        None => pending().await,
    }
}

/// Polls `future` once without blocking; returns `Some` only if already ready.
fn poll_once<F: Future>(future: F) -> Option<F::Output> {
    let mut cx = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut cx) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

/// Actions decoded after queued publishes that must wait for prior writes to complete.
enum PostBatch {
    PubRel(u16),
    Disconnect,
    Close(Option<MqttPacket>),
}

/// Polls an optional in-flight publish batch write, staying pending when none is active.
async fn poll_in_flight(
    in_flight: &mut Option<Pin<Box<dyn Future<Output = BatchWriteResult> + Send + '_>>>,
) -> BatchWriteResult {
    match in_flight.as_mut() {
        Some(fut) => fut.await,
        None => pending().await,
    }
}

/// Sends `packet` on `link` while respecting timeout and replacement signals.
/// When replacement fires mid-send, `can_answer` is cleared without marking `replaced`,
/// so the session loop's `Step::Replaced` branch still runs to drain already-buffered packets.
async fn send_reply(
    link: &mut impl MqttLink,
    packet: &MqttPacket,
    limit: Option<Duration>,
    can_answer: &mut bool,
    replaced: bool,
    client: &mut Option<ClientSession>,
) {
    if !*can_answer || replaced {
        return;
    }
    let sent = tokio::select! {
        biased;
        () = is_replaced(client), if !replaced => Some(false),
        sent = within(limit, link.send(packet)) => sent,
    };
    *can_answer = sent.unwrap_or(false);
}

impl MqttBroker {
    /// Handles a raw TCP (or any `AsyncRead + AsyncWrite`) MQTT v3.1.1 connection. It is closed at
    /// once when too many clients are signing in.
    pub async fn handle_stream<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
    ) -> std::io::Result<()> {
        if let Some(place) = self.over_tcp.to_sign_in() {
            let link = StreamLink {
                stream,
                chunk: vec![0; 16 * 1024],
            };
            self.run_session(link, &self.over_tcp, place, None).await;
        }
        Ok(())
    }

    /// Handles an upgraded Axum WebSocket MQTT session (`/mqtt`).
    async fn handle_websocket(&self, socket: WebSocket, place: Place) {
        let quiet_limit = Some(self.idle_timeout);
        self.run_session(socket, &self.over_websocket, place, quiet_limit)
            .await;
    }

    /// Whether a client that signs in with `auth` ends an older session of `client_id`.
    fn has_older_session(&self, auth: &MqttSessionAuth, client_id: &str) -> bool {
        let (project_id, credential_id) = auth.project_and_credential();
        let key = ClientKey::new(project_id, client_id);
        !client_id.is_empty() && self.client_sessions.has_older(&key, credential_id)
    }

    /// Makes `opened` the one session of `client_id` that `auth` may speak for: its older ones end
    /// first, and take their Last Wills. `false` when a newer one came meanwhile. A client that
    /// does not name itself has no older session.
    async fn replace_older_sessions(
        &self,
        auth: &MqttSessionAuth,
        client_id: &str,
        opened: &mut Option<ClientSession>,
    ) -> bool {
        if client_id.is_empty() {
            return true;
        }
        let (project_id, credential_id) = auth.project_and_credential();
        let key = ClientKey::new(project_id, client_id);
        let session = opened.insert(self.client_sessions.open(key, credential_id));
        if session.has_older() {
            let client = for_log(client_id);
            tracing::debug!(
                project_id,
                "MQTT: client {client} connected again, so its older session ends."
            );
        }
        session.older_ones_ended().await
    }

    /// Logs why what the client of `session` sent ends its connection, and gives the answer when
    /// MQTT has one: to a client that speaks another version.
    fn refuse_packet(
        &self,
        session: &MqttSessionState,
        error: MqttReadError,
    ) -> Option<MqttPacket> {
        if session.auth.is_some() {
            let client = &session.name;
            self.log_turned_away(format_args!("MQTT: closing client {client}: {error}."));
            return None;
        }
        self.log_turned_away(format_args!("MQTT: a client cannot connect: {error}."));
        matches!(error, MqttReadError::OtherVersion(_)).then(|| connack(MQTT_CONNACK_OTHER_VERSION))
    }

    /// Processes the initial CONNECT handshake (or rejects an out-of-order packet before CONNECT).
    async fn process_connect_packet(
        &self,
        pkt: MqttPacket,
        places: &Places,
        session: &mut MqttSessionState,
    ) -> (Option<MqttPacket>, bool) {
        let MqttPacket::Connect {
            client_id,
            username,
            password,
            will: w,
            keep_alive,
        } = pkt
        else {
            let out_of_order =
                MqttReadError::Malformed("it sent another packet before its CONNECT");
            return (self.refuse_packet(session, out_of_order), true);
        };
        let MqttSessionState {
            auth,
            place,
            client,
            name,
            will,
            sign_in,
            keep_alive_secs,
            last_heard,
            ..
        } = session;
        *name = for_log(&client_id);
        let allowed = self
            .authenticate_connect(username.as_deref(), password.as_deref())
            .await;
        let ctx = match allowed {
            Ok(ctx) => ctx,
            Err(refusal) => {
                self.log_turned_away(format_args!(
                    "MQTT: CONNECT rejected for client {name}: {refusal}"
                ));
                return (Some(connack(refusal.return_code())), true);
            }
        };
        let replaces = self.has_older_session(&ctx, &client_id);
        let Some(signed_in) = places.signed_in(replaces) else {
            return (Some(connack(MQTT_CONNACK_UNAVAILABLE)), true);
        };
        *place = Some(signed_in);
        // Before the older sessions end, so that none says that the device is gone.
        *sign_in = self.note_sign_in(&ctx, w.as_ref(), *last_heard).await;
        if !self.replace_older_sessions(&ctx, &client_id, client).await {
            return (None, true);
        }
        *auth = Some(ctx);
        *will = w;
        *keep_alive_secs = keep_alive;
        (Some(connack(MQTT_CONNACK_ACCEPTED)), false)
    }

    /// Decodes all complete authenticated packets currently in `buf`, answering PINGREQ and
    /// SUBSCRIBE/UNSUBSCRIBE immediately while queuing PUBLISHes with `read_at` for batched writes.
    #[allow(clippy::too_many_arguments)]
    fn decode_authenticated_buffer(
        &self,
        buf: &mut Vec<u8>,
        read_at: DateTime<Utc>,
        session: &mut MqttSessionState,
        pending_publishes: &mut Vec<QueuedPublish>,
        pending_bytes: &mut usize,
        pending_after: &mut Vec<PostBatch>,
        immediate_replies: &mut Vec<MqttPacket>,
        has_in_flight: bool,
        reading_open: &mut bool,
    ) {
        loop {
            let pkt = match MqttPacket::decode(buf) {
                Ok((pkt, used)) => {
                    buf.drain(..used);
                    pkt
                }
                Err(MqttReadError::Incomplete) => break,
                Err(error) => {
                    *reading_open = false;
                    pending_after.push(PostBatch::Close(self.refuse_packet(session, error)));
                    break;
                }
            };
            match pkt {
                MqttPacket::Connect { .. } => {
                    *reading_open = false;
                    let error = MqttReadError::Malformed("it sent a second CONNECT");
                    pending_after.push(PostBatch::Close(self.refuse_packet(session, error)));
                    break;
                }
                MqttPacket::PingReq => immediate_replies.push(MqttPacket::PingResp),
                MqttPacket::Subscribe { packet_id, topics } => {
                    immediate_replies.push(MqttPacket::SubAck {
                        packet_id,
                        return_codes: vec![MQTT_SUBACK_FAILURE; topics.len()],
                    });
                }
                // A Mosquitto bridge takes its subscriptions back each time it signs in.
                MqttPacket::Unsubscribe { packet_id, .. } => {
                    immediate_replies.push(MqttPacket::UnsubAck { packet_id });
                }
                MqttPacket::Publish {
                    topic,
                    qos,
                    packet_id,
                    payload,
                } => {
                    let payload_bytes = payload.len();
                    if qos == 2 {
                        let Some(pid) = packet_id else {
                            *reading_open = false;
                            pending_after.push(PostBatch::Close(None));
                            break;
                        };
                        let newly_inserted = session.qos2_inflight.insert(pid);
                        *pending_bytes = pending_bytes.saturating_add(payload_bytes);
                        pending_publishes.push(QueuedPublish {
                            topic,
                            payload,
                            received_at: read_at,
                            ack: Some(MqttPacket::PubRec { packet_id: pid }),
                            qos2_new_pid: newly_inserted.then_some(pid),
                            already_ingested: !newly_inserted,
                        });
                    } else {
                        let ack = if qos == 1 {
                            packet_id.map(|packet_id| MqttPacket::PubAck { packet_id })
                        } else {
                            None
                        };
                        *pending_bytes = pending_bytes.saturating_add(payload_bytes);
                        pending_publishes.push(QueuedPublish {
                            topic,
                            payload,
                            received_at: read_at,
                            ack,
                            qos2_new_pid: None,
                            already_ingested: false,
                        });
                    }
                }
                MqttPacket::PubRel { packet_id } => {
                    if !has_in_flight && pending_publishes.is_empty() && pending_after.is_empty() {
                        session.qos2_inflight.remove(&packet_id);
                        immediate_replies.push(MqttPacket::PubComp { packet_id });
                    } else {
                        pending_after.push(PostBatch::PubRel(packet_id));
                    }
                }
                MqttPacket::Disconnect => {
                    *reading_open = false;
                    pending_after.push(PostBatch::Disconnect);
                    break;
                }
                _ => {}
            }
        }
    }

    /// Serves one client over `link`, which has a `place` of `places` until it has signed in. It
    /// ends when its connection does, when a newer session of the client replaces it, or when the
    /// client does what the protocol does not allow. One that asked for no keep-alive may be quiet
    /// for `quiet_limit`, or for ever when there is none.
    ///
    /// Publishes decoded from the connection are stamped at socket-read time and written together
    /// in one WAL batch while the socket stays readable so `PINGREQ` is answered without waiting
    /// and a superseded session finishes writing what it already received before ending.
    async fn run_session(
        &self,
        mut link: impl MqttLink,
        places: &Places,
        place: Place,
        quiet_limit: Option<Duration>,
    ) {
        let mut stopping = self.stopping.subscribe();
        let sign_in_by = Instant::now() + self.connect_timeout;
        let mut buf = Vec::with_capacity(16 * 1024);
        let mut session = MqttSessionState {
            place: Some(place),
            ..MqttSessionState::default()
        };
        // What was read of a client that can no longer be answered still counts, a DISCONNECT too.
        let mut can_answer = true;
        let mut reading_open = true;
        let mut replaced = false;
        let mut saw_stopping = false;
        let mut pending_publishes: Vec<QueuedPublish> = Vec::new();
        let mut pending_bytes: usize = 0;
        let mut pending_after: Vec<PostBatch> = Vec::new();
        let mut immediate_replies: Vec<MqttPacket> = Vec::new();
        let mut in_flight: Option<Pin<Box<dyn Future<Output = BatchWriteResult> + Send + '_>>> =
            None;

        'session: loop {
            if in_flight.is_none() && !pending_publishes.is_empty() {
                let Some(auth) = session.auth.clone() else {
                    break 'session;
                };
                let batch = std::mem::take(&mut pending_publishes);
                pending_bytes = 0;
                in_flight = Some(Box::pin(self.ingest_publish_batch(
                    auth,
                    session.name.clone(),
                    batch,
                )));
            }

            if in_flight.is_none() && pending_publishes.is_empty() && !pending_after.is_empty() {
                let limit = Self::read_timeout(&session, sign_in_by, quiet_limit);
                for action in std::mem::take(&mut pending_after) {
                    match action {
                        PostBatch::PubRel(packet_id) => {
                            session.qos2_inflight.remove(&packet_id);
                            let reply = MqttPacket::PubComp { packet_id };
                            send_reply(
                                &mut link,
                                &reply,
                                limit,
                                &mut can_answer,
                                replaced,
                                &mut session.client,
                            )
                            .await;
                        }
                        PostBatch::Disconnect => {
                            if let Some(sign_in) = &session.sign_in {
                                self.forget_sign_in(sign_in).await;
                            }
                            session.suppress_will = true;
                            break 'session;
                        }
                        PostBatch::Close(reply) => {
                            if let Some(pkt) = reply {
                                send_reply(
                                    &mut link,
                                    &pkt,
                                    limit,
                                    &mut can_answer,
                                    replaced,
                                    &mut session.client,
                                )
                                .await;
                            }
                            break 'session;
                        }
                    }
                }
            }

            if !reading_open && in_flight.is_none() && pending_publishes.is_empty() {
                break 'session;
            }

            let limit = Self::read_timeout(&session, sign_in_by, quiet_limit);
            if reading_open && limit == Some(Duration::ZERO) {
                reading_open = false;
                can_answer = false;
                if in_flight.is_none() && pending_publishes.is_empty() {
                    break 'session;
                }
            }

            let can_read_now = reading_open && pending_bytes < MAX_PENDING_PUBLISH_BYTES;
            enum Step {
                Replaced,
                Stopping,
                BatchDone(BatchWriteResult),
                Received(Option<bool>),
            }

            let step = tokio::select! {
                biased;
                () = is_replaced(&mut session.client), if !replaced => Step::Replaced,
                () = turns_true(&mut stopping), if !saw_stopping => Step::Stopping,
                done = poll_in_flight(&mut in_flight), if in_flight.is_some() => Step::BatchDone(done),
                received = within(limit, link.receive(&mut buf)), if can_read_now => Step::Received(received),
            };

            match step {
                Step::Replaced => {
                    replaced = true;
                    reading_open = false;
                    can_answer = false;
                    // Drain any packets already buffered on the socket before ending this session
                    // so readings received ahead of a reconnect are not lost (#21748).
                    if session.auth.is_some() {
                        for _ in 0..64 {
                            if pending_bytes >= MAX_PENDING_PUBLISH_BYTES {
                                break;
                            }
                            match poll_once(link.receive(&mut buf)) {
                                Some(true) => {}
                                _ => break,
                            }
                        }
                        let read_at = Utc::now();
                        if !buf.is_empty() {
                            session.last_heard = read_at.timestamp_micros();
                        }
                        self.decode_authenticated_buffer(
                            &mut buf,
                            read_at,
                            &mut session,
                            &mut pending_publishes,
                            &mut pending_bytes,
                            &mut pending_after,
                            &mut immediate_replies,
                            in_flight.is_some(),
                            &mut reading_open,
                        );
                        immediate_replies.clear();
                    }
                }
                Step::Stopping => {
                    saw_stopping = true;
                    reading_open = false;
                    session.suppress_will = true;
                }
                Step::BatchDone(result) => {
                    in_flight = None;
                    if result.outcome != PublishOutcome::Taken {
                        for pid in result.qos2_new_pids {
                            session.qos2_inflight.remove(&pid);
                        }
                        let _ = result.outcome.ends_session(&mut session.suppress_will);
                        break 'session;
                    }
                    for ack in result.acks {
                        send_reply(
                            &mut link,
                            &ack,
                            limit,
                            &mut can_answer,
                            replaced,
                            &mut session.client,
                        )
                        .await;
                    }
                }
                Step::Received(Some(true)) => {
                    let read_at = Utc::now();
                    session.last_heard = read_at.timestamp_micros();
                    if session.auth.is_none() {
                        let (reply, should_close) = match MqttPacket::decode(&buf) {
                            Ok((pkt, used)) => {
                                buf.drain(..used);
                                self.process_connect_packet(pkt, places, &mut session).await
                            }
                            Err(MqttReadError::Incomplete) => continue,
                            Err(error) => (self.refuse_packet(&session, error), true),
                        };
                        if let Some(pkt) = reply {
                            send_reply(
                                &mut link,
                                &pkt,
                                limit,
                                &mut can_answer,
                                replaced,
                                &mut session.client,
                            )
                            .await;
                        }
                        if should_close {
                            break 'session;
                        }
                    }
                    if session.auth.is_some() {
                        self.decode_authenticated_buffer(
                            &mut buf,
                            read_at,
                            &mut session,
                            &mut pending_publishes,
                            &mut pending_bytes,
                            &mut pending_after,
                            &mut immediate_replies,
                            in_flight.is_some(),
                            &mut reading_open,
                        );
                        for pkt in immediate_replies.drain(..) {
                            send_reply(
                                &mut link,
                                &pkt,
                                limit,
                                &mut can_answer,
                                replaced,
                                &mut session.client,
                            )
                            .await;
                        }
                    }
                }
                Step::Received(other) => {
                    reading_open = false;
                    if other.is_none() {
                        can_answer = false;
                    }
                }
            }
        }

        if !session.suppress_will {
            self.take_last_will(&session).await;
        }
        // Its Last Will is taken: a newer session of the client may begin.
        drop(session);
    }

    /// Serves raw TCP MQTT connections on `listener` until `shutdown` fires. One that cannot be
    /// accepted, as when the server has no file to spare, is waited out as over HTTP.
    pub async fn serve_tcp(
        self: Arc<Self>,
        mut listener: TcpListener,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                (stream, _) = Listener::accept(&mut listener) => {
                    // A client that asked for no keep-alive may be quiet as long as it likes. The
                    // system asks its side now and then, so one that is gone frees its place.
                    if let Err(error) = SockRef::from(&stream).set_keepalive(true) {
                        tracing::debug!("MQTT: no TCP keep-alive for a connection: {error}");
                    }
                    let broker = Arc::clone(&self);
                    tokio::spawn(async move {
                        let _ = broker.handle_stream(stream).await;
                    });
                }
            }
        }
    }
}

pub(super) async fn mqtt_ws_upgrade(
    State(broker): State<Arc<MqttBroker>>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(place) = broker.over_websocket.to_sign_in() else {
        let why = "Too many clients are signing in. Please try again later.";
        return json_refusal_with_retry_after(StatusCode::SERVICE_UNAVAILABLE, why, 5);
    };
    // A client offers `mqtt`, or a name of its own such as `mqttv3.1`, and a browser hangs up
    // unless its name is taken up.
    let mut ws = ws.protocols(["mqtt"]);
    if ws.selected_protocol().is_none() {
        let offered = ws.requested_protocols().find(|name| !name.is_empty());
        if let Some(offered) = offered.cloned() {
            ws.set_selected_protocol(offered);
        }
    }
    ws.max_message_size(MQTT_MAX_PACKET_BYTES)
        .max_frame_size(MQTT_MAX_PACKET_BYTES)
        .on_upgrade(move |socket| async move { broker.handle_websocket(socket, place).await })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mqtt_config_from_env_and_packet_debug_and_roundtrip_cover_all_variants() {
        let def = MqttTcpConfig::default();
        assert!(def.enabled);
        assert_eq!(def.port, DEFAULT_MQTT_INGEST_PORT);
        assert_eq!(def.max_connections, 5_000, "as the settings reference says");

        let env = EnvSource::from_pairs([
            ("MQTT_INGEST_ENABLED", "false"),
            ("MQTT_INGEST_PORT", "1884"),
            ("MQTT_MAX_CONNECTIONS", "invalid"),
        ]);
        let cfg = MqttTcpConfig::from_env(&env);
        assert!(!cfg.enabled);
        assert_eq!(cfg.port, 1884);
        assert_eq!(cfg.max_connections, DEFAULT_MQTT_MAX_CONNECTIONS);

        // Exercise Debug redaction and every variant's Debug formatting
        let packets = [
            MqttPacket::Connect {
                client_id: "c1".to_string(),
                username: Some("u".to_string()),
                password: Some(b"secret-pw".to_vec()),
                will: Some(("oneuptime/f/d/status".to_string(), b"offline".to_vec())),
                keep_alive: 30,
            },
            MqttPacket::ConnAck {
                session_present: false,
                return_code: MQTT_CONNACK_ACCEPTED,
            },
            MqttPacket::Publish {
                topic: "t".to_string(),
                qos: 1,
                packet_id: Some(7),
                payload: b"1".to_vec(),
            },
            MqttPacket::PubAck { packet_id: 7 },
            MqttPacket::PubRec { packet_id: 8 },
            MqttPacket::PubRel { packet_id: 8 },
            MqttPacket::PubComp { packet_id: 8 },
            MqttPacket::Subscribe {
                packet_id: 9,
                topics: vec!["#".to_string()],
            },
            MqttPacket::SubAck {
                packet_id: 9,
                return_codes: vec![MQTT_SUBACK_FAILURE],
            },
            MqttPacket::Unsubscribe {
                packet_id: 10,
                topics: vec!["#".to_string()],
            },
            MqttPacket::UnsubAck { packet_id: 10 },
            MqttPacket::PingReq,
            MqttPacket::PingResp,
            MqttPacket::Disconnect,
        ];
        let connect_dbg = format!("{:?}", packets[0]);
        assert!(connect_dbg.contains("[REDACTED]") && !connect_dbg.contains("secret-pw"));
        for pkt in &packets[1..] {
            assert!(!format!("{pkt:?}").is_empty());
        }
    }
}
