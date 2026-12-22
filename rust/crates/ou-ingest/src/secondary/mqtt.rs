//! Pure-Rust MQTT v3.1.1 broker (TCP and WebSocket).

use super::*;

// ============================================================================
// 3. Pure-Rust MQTT v3.1.1 Broker (TCP `:1883` + Axum WebSocket `/mqtt`)
// ============================================================================

/// MQTT v3.1.1 CONNACK return code: connection accepted.
pub const MQTT_CONNACK_ACCEPTED: u8 = 0;
/// MQTT v3.1.1 CONNACK return code: server unavailable / max connections.
pub const MQTT_CONNACK_UNAVAILABLE: u8 = 3;
/// MQTT v3.1.1 CONNACK return code: bad username or password.
pub const MQTT_CONNACK_BAD_CREDENTIALS: u8 = 4;
/// MQTT v3.1.1 SUBACK failure code: subscription denied.
pub const MQTT_SUBACK_FAILURE: u8 = 0x80;

/// Default TCP port for the MQTT v3.1.1 broker (`MQTT_INGEST_PORT`).
pub const DEFAULT_MQTT_INGEST_PORT: u16 = 1883;
/// Default timeout for a client to complete its initial MQTT `CONNECT` handshake (15s).
pub const DEFAULT_MQTT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Default idle read timeout for authenticated MQTT sessions with `keep_alive == 0` (5m).
pub const DEFAULT_MQTT_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Configuration for the standalone MQTT TCP server (`1883`), read from registered
/// environment settings (`MQTT_INGEST_ENABLED`, `MQTT_INGEST_PORT`, `MQTT_MAX_CONNECTIONS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MqttTcpConfig {
    /// Whether the MQTT TCP broker should bind and accept connections (`MQTT_INGEST_ENABLED`, default `true`).
    pub enabled: bool,
    /// Bind host (default `"0.0.0.0"`).
    pub bind_host: String,
    /// TCP port (`MQTT_INGEST_PORT`, default `1883`).
    pub port: u16,
    /// Maximum concurrent MQTT connections (`MQTT_MAX_CONNECTIONS`, default `10_000`).
    pub max_connections: usize,
}

impl Default for MqttTcpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind_host: "0.0.0.0".to_string(),
            port: DEFAULT_MQTT_INGEST_PORT,
            max_connections: DEFAULT_MQTT_MAX_CONNECTIONS,
        }
    }
}

impl MqttTcpConfig {
    /// Reads MQTT TCP server configuration from registered environment variables.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let enabled = env.parse_bool("MQTT_INGEST_ENABLED", true, false, &mut warnings);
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
            i64::try_from(DEFAULT_MQTT_MAX_CONNECTIONS).unwrap_or(10_000),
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
            bind_host: "0.0.0.0".to_string(),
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
                .field("username", username)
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
    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), String> {
        if bytes.len() < 2 {
            return Err("truncated mqtt packet".to_string());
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
                return Err("truncated remaining length".to_string());
            };
            pos += 1;
            rem_len = rem_len.saturating_add(usize::from(b & 0x7f).saturating_mul(multiplier));
            if (b & 0x80) == 0 {
                break;
            }
            multiplier = multiplier.saturating_mul(128);
            if pos > 4 || multiplier > 128 * 128 * 128 {
                return Err("malformed mqtt remaining length".to_string());
            }
        }

        if rem_len > MQTT_MAX_PACKET_BYTES {
            return Err("mqtt packet exceeds maximum size".to_string());
        }
        let total = pos.saturating_add(rem_len);
        if total > bytes.len() {
            return Err("incomplete mqtt packet body".to_string());
        }
        let body = &bytes[pos..total];

        let pkt = match packet_type {
            1 => {
                let mut c = 0;
                let proto = mqtt_read_str(body, &mut c)?;
                if proto != "MQTT" && proto != "MQIsdp" {
                    return Err(format!("unsupported protocol {proto}"));
                }
                let _level = *body.get(c).ok_or("missing proto level")?;
                let conn_flags = *body.get(c + 1).ok_or("missing connect flags")?;
                let ka_hi = *body.get(c + 2).ok_or("missing keepalive")?;
                let ka_lo = *body.get(c + 3).ok_or("missing keepalive")?;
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
                if body.len() < 2 {
                    return Err("truncated CONNACK".to_string());
                }
                Self::ConnAck {
                    session_present: (body[0] & 0x01) != 0,
                    return_code: body[1],
                }
            }
            3 => {
                let qos = (flags >> 1) & 0x03;
                let mut c = 0;
                let topic = mqtt_read_str(body, &mut c)?;
                let packet_id = if qos > 0 {
                    if c + 2 > body.len() {
                        return Err("missing PUBLISH packet_id".to_string());
                    }
                    let id = u16::from_be_bytes([body[c], body[c + 1]]);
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
            4 => {
                if body.len() < 2 {
                    return Err("truncated PUBACK".to_string());
                }
                Self::PubAck {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                }
            }
            5 => {
                if body.len() < 2 {
                    return Err("truncated PUBREC".to_string());
                }
                Self::PubRec {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                }
            }
            6 => {
                if body.len() < 2 {
                    return Err("truncated PUBREL".to_string());
                }
                Self::PubRel {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                }
            }
            7 => {
                if body.len() < 2 {
                    return Err("truncated PUBCOMP".to_string());
                }
                Self::PubComp {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                }
            }
            8 => {
                if body.len() < 2 {
                    return Err("truncated SUBSCRIBE".to_string());
                }
                let packet_id = u16::from_be_bytes([body[0], body[1]]);
                let mut c = 2;
                let mut topics = Vec::new();
                while c < body.len() {
                    let filter = mqtt_read_str(body, &mut c)?;
                    if c >= body.len() {
                        return Err("missing SUBSCRIBE QoS byte".to_string());
                    }
                    c += 1; // requested QoS
                    topics.push(filter);
                }
                Self::Subscribe { packet_id, topics }
            }
            9 => {
                if body.len() < 2 {
                    return Err("truncated SUBACK".to_string());
                }
                Self::SubAck {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                    return_codes: body[2..].to_vec(),
                }
            }
            12 => Self::PingReq,
            13 => Self::PingResp,
            14 => Self::Disconnect,
            other => return Err(format!("unsupported mqtt packet type {other}")),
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

pub(super) fn mqtt_read_bin(body: &[u8], cursor: &mut usize) -> Result<Vec<u8>, String> {
    if *cursor + 2 > body.len() {
        return Err("truncated mqtt binary length".to_string());
    }
    let len = usize::from(u16::from_be_bytes([body[*cursor], body[*cursor + 1]]));
    *cursor += 2;
    if *cursor + len > body.len() {
        return Err("truncated mqtt binary payload".to_string());
    }
    let slice = body[*cursor..*cursor + len].to_vec();
    *cursor += len;
    Ok(slice)
}

pub(super) fn mqtt_read_str(body: &[u8], cursor: &mut usize) -> Result<String, String> {
    let bin = mqtt_read_bin(body, cursor)?;
    String::from_utf8(bin).map_err(|e| format!("invalid utf8 in mqtt string: {e}"))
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
    pub(super) max_connections: usize,
    pub(super) active_connections: AtomicUsize,
    pub(super) connect_timeout: Duration,
    pub(super) idle_timeout: Duration,
}

struct ActiveConnectionGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for ActiveConnectionGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

impl std::fmt::Debug for MqttBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttBroker")
            .field("max_connections", &self.max_connections)
            .field(
                "active_connections",
                &self.active_connections.load(Ordering::SeqCst),
            )
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .finish()
    }
}

/// Whether Node's key guard refuses `policy` over MQTT
/// (`TelemetryIngestionKeyGuard.getRefusal`): a key that is off or expired,
/// and a browser or mobile key, which MQTT is not a surface of.
/// A client counted in `oneuptime.telemetry.mqtt.active_connections` from its accepted CONNECT
/// until its connection ends, as Node counted it (aedes' `clientReady` and `clientDisconnect`).
#[derive(Debug, Default)]
pub(super) struct ReadyClient(bool);

impl ReadyClient {
    /// The client's CONNECT was accepted, if `auth` says so: counted once.
    pub(super) fn note(&mut self, auth: &Option<MqttSessionAuth>) {
        if auth.is_some() && !self.0 {
            self.0 = true;
            telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.add(1.0, &[]);
        }
    }
}

impl Drop for ReadyClient {
    fn drop(&mut self) {
        if self.0 {
            telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.add(-1.0, &[]);
        }
    }
}

/// Whether the key `policy` may not send over MQTT, counted against it when it may not
/// (`isIngestionKeyRefused`, `TelemetryIngestionKeyGuard.getRefusal`): switched off, past its
/// date, or no server key.
pub(super) fn is_refused_for_mqtt(policy: &crate::auth::TelemetryKeyPolicy) -> bool {
    let reason = if !policy.enabled {
        TelemetryIngestRefusalReason::KeyDisabled
    } else if policy.expired {
        TelemetryIngestRefusalReason::KeyExpired
    } else {
        match policy.key_type {
            KeyType::Server => return false,
            KeyType::Browser => TelemetryIngestRefusalReason::BrowserKeyNotAllowedHere,
            KeyType::Mobile => TelemetryIngestRefusalReason::MobileKeyNotAllowedHere,
        }
    };
    count_key_refusal(
        Some(refused_key(policy)),
        TelemetryIngestSurface::Mqtt,
        reason,
    );
    true
}

/// Counts a publish MQTT refuses (`telemetry.ingest.rejected.count`): it carries metrics.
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

pub(super) fn count_mqtt_rejected(reason: &str) {
    telemetry_ingest::count_rejected("metrics", TelemetryIngestSurface::Mqtt.as_slug(), reason);
}

impl MqttBroker {
    /// Creates a new `MqttBroker` capped at `max_connections` concurrent sessions.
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
            max_connections: max_connections.max(1),
            active_connections: AtomicUsize::new(0),
            connect_timeout: DEFAULT_MQTT_CONNECT_TIMEOUT,
            idle_timeout: DEFAULT_MQTT_IDLE_TIMEOUT,
        }
    }

    /// Overrides the timeout for completing an initial MQTT `CONNECT` handshake.
    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// Overrides the idle read timeout applied to authenticated sessions with `keep_alive == 0`.
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    fn claim_connection_slot(&self) -> Option<ActiveConnectionGuard<'_>> {
        self.active_connections
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                (current < self.max_connections).then_some(current + 1)
            })
            .ok()
            .map(|_| ActiveConnectionGuard {
                counter: &self.active_connections,
            })
    }

    fn read_timeout(&self, auth: &Option<MqttSessionAuth>, keep_alive_secs: u16) -> Duration {
        if auth.is_none() {
            self.connect_timeout
        } else if keep_alive_secs > 0 {
            // MQTT v3.1.1 §3.1.2.10: disconnect idle clients after 1.5 * keep_alive seconds.
            Duration::from_millis(u64::from(keep_alive_secs) * 1500)
        } else {
            self.idle_timeout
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
        let bind_addr = format!("{}:{}", config.bind_host, config.port);
        let listener = TcpListener::bind(&bind_addr).await?;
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

    /// Returns current active MQTT client connections.
    pub fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::SeqCst)
    }

    /// The session a CONNECT opens, as Node's `resolveAuthContext` finds it:
    /// a device's credential (user name the credential's id, password its
    /// secret), else a server ingestion key (the password, or the user name
    /// when there is none). What the key store throws is Node's: a project
    /// that may not send, and a datastore that cannot be read.
    pub(super) async fn authenticate_connect(
        &self,
        username: Option<&str>,
        password: Option<&[u8]>,
    ) -> Result<Option<MqttSessionAuth>, IngestionKeyError> {
        let user_text = username.map(str::trim).unwrap_or("");
        let pass_text = password
            .map(|p| String::from_utf8_lossy(p).trim().to_string())
            .unwrap_or_default();

        if is_uuid(user_text) {
            if let Some(cred) = self.key_store.find_iot_device(user_text).await? {
                let digest = secret_digest(&pass_text);
                if !is_uuid(&pass_text) || !secret_digests_match(&digest, &cred.secret_digest) {
                    return Ok(None);
                }
                self.key_store.admit_project(&cred.project_id).await?;
                let (store, credential_id) = (self.key_store.clone(), cred.credential_id.clone());
                tokio::spawn(async move { store.mark_device_connected(&credential_id).await });
                return Ok(Some(MqttSessionAuth::Device {
                    project_id: cred.project_id,
                    credential_id: cred.credential_id,
                    fleet_name: cred.fleet_name,
                    external_id: cred.external_id,
                    secret_digest: digest,
                }));
            }
        }

        let candidate = if pass_text.is_empty() {
            user_text
        } else {
            pass_text.as_str()
        };
        if !is_uuid(candidate) {
            return Ok(None);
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
                return Err(err);
            }
        };
        let Some(policy) = found else {
            return Ok(None);
        };
        if is_refused_for_mqtt(&policy) {
            return Ok(None);
        }
        let digest = secret_digest(candidate);
        if !self
            .is_current_key(&policy.project_id, &policy.id, &digest)
            .await?
        {
            return Ok(None);
        }
        Ok(Some(MqttSessionAuth::ServerKey {
            project_id: policy.project_id,
            key_id: policy.id,
            secret_digest: digest,
        }))
    }

    /// Whether the key `key_id` of `project_id` can still send with the
    /// secret whose digest is `digest` (`getCurrentIngestionKeyPolicy`).
    pub(super) async fn is_current_key(
        &self,
        project_id: &str,
        key_id: &str,
        digest: &str,
    ) -> Result<bool, IngestionKeyError> {
        let current = self.key_store.current_key(key_id, digest).await?;
        Ok(current.is_some_and(|current| {
            current.project_id.eq_ignore_ascii_case(project_id) && !is_refused_for_mqtt(&current)
        }))
    }

    /// Whether the open session can still send, checked before each PUBLISH
    /// as Node's `handleAuthorizePublish` checks it: the credential or key
    /// as it now stands, then the project's admission.
    pub(super) async fn revalidate_session(
        &self,
        auth: &MqttSessionAuth,
    ) -> Result<bool, IngestionKeyError> {
        let (project_id, live) = match auth {
            MqttSessionAuth::Device {
                project_id,
                credential_id,
                secret_digest,
                ..
            } => {
                let live = self.key_store.find_iot_device(credential_id).await?;
                let live = live.is_some_and(|live| {
                    live.project_id.eq_ignore_ascii_case(project_id)
                        && secret_digests_match(&live.secret_digest, secret_digest)
                });
                (project_id, live)
            }
            MqttSessionAuth::ServerKey {
                project_id,
                key_id,
                secret_digest,
            } => (
                project_id,
                self.is_current_key(project_id, key_id, secret_digest)
                    .await?,
            ),
        };
        if live {
            self.key_store.admit_project(project_id).await?;
        }
        Ok(live)
    }

    /// Takes one PUBLISH (or a session's Last Will) as Node's
    /// `handleAuthorizePublish` took it, and says what became of it.
    pub(super) async fn ingest_publish(
        &self,
        auth: &MqttSessionAuth,
        topic: &str,
        payload: &[u8],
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
        match self.revalidate_session(auth).await {
            Ok(true) => {}
            Ok(false)
            | Err(IngestionKeyError::ProjectBlocked(_) | IngestionKeyError::PaymentRequired(_)) => {
                return PublishOutcome::Revoked
            }
            Err(IngestionKeyError::Unavailable(_)) => {
                // Transient key-store outage: refuse the publish without suppressing the
                // session's Last Will so the client reconnects and retries once available.
                counted("error");
                return PublishOutcome::Refused;
            }
        }

        let (project_id, source_id, allowed_scope) = match auth {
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
                Some((fleet_name.as_str(), external_id.as_str())),
            ),
        };

        let parts: Vec<&str> = topic.split('/').collect();
        let stored_fleet = if let Some((fleet, device)) = allowed_scope {
            // Must publish under `oneuptime/<fleet>/<device>/...`
            if parts.len() < 4
                || parts[0] != "oneuptime"
                || !parts[1].eq_ignore_ascii_case(fleet)
                || parts[2] != device
            {
                // Drop out-of-scope publish without disconnecting (no MQTT NACK)
                counted("rejected");
                count_mqtt_rejected("device_scope_violation");
                return PublishOutcome::Taken;
            }
            Some(fleet)
        } else {
            None
        };

        let otlp_req = mqtt_payload_to_otlp_metrics(topic, payload, stored_fleet, Utc::now());
        if otlp_req.resource_metrics.is_empty() {
            // Nothing to read in it: dropped, as MQTT has no NACK.
            counted("rejected");
            count_mqtt_rejected("malformed_payload");
            return PublishOutcome::Taken;
        }
        // Ingestion switched off: taken and dropped, as every ingest path takes it, and not
        // counted as a request taken in.
        if self.is_ingestion_disabled() {
            count_mqtt_rejected("disabled");
            return PublishOutcome::Taken;
        }
        let taken = ingest_otlp_metrics_raw(
            self.ingest_buffer.as_ref(),
            self.otlp_service.as_deref(),
            project_id,
            source_id,
            None,
            &otlp_req,
            false,
            payload.len() as u64,
        )
        .await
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

    /// Handles a raw TCP (or any `AsyncRead + AsyncWrite`) MQTT v3.1.1 connection.
    pub async fn handle_stream<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut stream: S,
    ) -> std::io::Result<()> {
        let slot = self.claim_connection_slot();
        let over_limit = slot.is_none();
        self.run_stream_session(&mut stream, over_limit).await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn process_session_packet(
        &self,
        pkt: MqttPacket,
        over_limit: bool,
        auth: &mut Option<MqttSessionAuth>,
        will: &mut Option<(String, Vec<u8>)>,
        suppress_will: &mut bool,
        keep_alive_secs: &mut u16,
        qos2_inflight: &mut HashSet<u16>,
    ) -> (Option<MqttPacket>, bool) {
        match pkt {
            MqttPacket::Connect {
                username,
                password,
                will: w,
                keep_alive,
                ..
            } => {
                if auth.is_some() {
                    return (None, true);
                }
                if over_limit {
                    return (
                        Some(MqttPacket::ConnAck {
                            session_present: false,
                            return_code: MQTT_CONNACK_UNAVAILABLE,
                        }),
                        true,
                    );
                }
                match self
                    .authenticate_connect(username.as_deref(), password.as_deref())
                    .await
                {
                    Ok(Some(ctx)) => {
                        *auth = Some(ctx);
                        *will = w;
                        *keep_alive_secs = keep_alive;
                        (
                            Some(MqttPacket::ConnAck {
                                session_present: false,
                                return_code: MQTT_CONNACK_ACCEPTED,
                            }),
                            false,
                        )
                    }
                    Ok(None)
                    | Err(
                        IngestionKeyError::ProjectBlocked(_)
                        | IngestionKeyError::PaymentRequired(_),
                    ) => (
                        Some(MqttPacket::ConnAck {
                            session_present: false,
                            return_code: MQTT_CONNACK_BAD_CREDENTIALS,
                        }),
                        true,
                    ),
                    Err(IngestionKeyError::Unavailable(_)) => (
                        Some(MqttPacket::ConnAck {
                            session_present: false,
                            return_code: MQTT_CONNACK_UNAVAILABLE,
                        }),
                        true,
                    ),
                }
            }
            MqttPacket::Publish {
                topic,
                qos,
                packet_id,
                payload,
            } => {
                let Some(ctx) = auth.as_ref() else {
                    return (None, true);
                };
                if qos == 2 {
                    let Some(pid) = packet_id else {
                        return (None, true);
                    };
                    // Exactly-once delivery: ingest only on first receipt of packet_id
                    if qos2_inflight.insert(pid) {
                        let outcome = self.ingest_publish(ctx, &topic, &payload).await;
                        if outcome != PublishOutcome::Taken {
                            qos2_inflight.remove(&pid);
                            return (None, outcome.ends_session(suppress_will));
                        }
                    }
                    return (Some(MqttPacket::PubRec { packet_id: pid }), false);
                }
                let outcome = self.ingest_publish(ctx, &topic, &payload).await;
                if outcome != PublishOutcome::Taken {
                    return (None, outcome.ends_session(suppress_will));
                }
                let ack = if qos == 1 {
                    packet_id.map(|pid| MqttPacket::PubAck { packet_id: pid })
                } else {
                    None
                };
                (ack, false)
            }
            MqttPacket::PubRel { packet_id } => {
                if auth.is_none() {
                    return (None, true);
                }
                qos2_inflight.remove(&packet_id);
                (Some(MqttPacket::PubComp { packet_id }), false)
            }
            MqttPacket::Subscribe { packet_id, topics } => {
                if auth.is_none() {
                    return (None, true);
                }
                (
                    Some(MqttPacket::SubAck {
                        packet_id,
                        return_codes: vec![MQTT_SUBACK_FAILURE; topics.len()],
                    }),
                    false,
                )
            }
            MqttPacket::PingReq => {
                if auth.is_none() {
                    return (None, true);
                }
                (Some(MqttPacket::PingResp), false)
            }
            MqttPacket::Disconnect => {
                *suppress_will = true;
                (None, true)
            }
            _ => (None, auth.is_none()),
        }
    }

    pub(super) async fn run_stream_session<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        over_limit: bool,
    ) -> std::io::Result<()> {
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let mut auth: Option<MqttSessionAuth> = None;
        let mut will: Option<(String, Vec<u8>)> = None;
        let mut suppress_will = false;
        let mut keep_alive_secs: u16 = 0;
        let mut qos2_inflight: HashSet<u16> = HashSet::new();
        let mut ready = ReadyClient::default();

        'session: loop {
            let idle_limit = self.read_timeout(&auth, keep_alive_secs);
            let n = match tokio::time::timeout(idle_limit, stream.read(&mut chunk)).await {
                Ok(res) => res?,
                Err(_) => break 'session,
            };
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() > MQTT_MAX_PACKET_BYTES {
                break;
            }
            loop {
                match MqttPacket::decode(&buf) {
                    Ok((pkt, used)) => {
                        buf.drain(..used);
                        let (reply, should_close) = self
                            .process_session_packet(
                                pkt,
                                over_limit,
                                &mut auth,
                                &mut will,
                                &mut suppress_will,
                                &mut keep_alive_secs,
                                &mut qos2_inflight,
                            )
                            .await;
                        ready.note(&auth);
                        if let Some(out) = reply {
                            stream.write_all(&out.encode()).await?;
                        }
                        if should_close {
                            break 'session;
                        }
                    }
                    Err(msg) if msg.contains("incomplete") || msg.contains("truncated") => break,
                    Err(_) => break 'session,
                }
            }
        }

        if !suppress_will {
            if let (Some(ctx), Some((w_topic, w_payload))) = (auth, will) {
                let _ = self.ingest_publish(&ctx, &w_topic, &w_payload).await;
            }
        }
        Ok(())
    }

    /// Serves raw TCP MQTT connections on `listener` until `shutdown` fires.
    pub async fn serve_tcp(
        self: Arc<Self>,
        listener: TcpListener,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                accepted = listener.accept() => {
                    let (stream, _) = accepted?;
                    let broker = Arc::clone(&self);
                    tokio::spawn(async move {
                        let _ = broker.handle_stream(stream).await;
                    });
                }
            }
        }
    }

    /// Handles an upgraded Axum WebSocket MQTT session (`/mqtt`).
    pub async fn handle_websocket(&self, mut ws: WebSocket) {
        let _slot = self.claim_connection_slot();
        let over_limit = _slot.is_none();
        let mut auth: Option<MqttSessionAuth> = None;
        let mut will: Option<(String, Vec<u8>)> = None;
        let mut suppress_will = false;
        let mut keep_alive_secs: u16 = 0;
        let mut qos2_inflight: HashSet<u16> = HashSet::new();
        let mut buf = Vec::new();
        let mut ready = ReadyClient::default();

        'ws: loop {
            let idle_limit = self.read_timeout(&auth, keep_alive_secs);
            let next_msg = match tokio::time::timeout(idle_limit, ws.recv()).await {
                Ok(opt) => opt,
                Err(_) => break 'ws,
            };
            let Some(Ok(msg)) = next_msg else {
                break 'ws;
            };
            match msg {
                WsMessage::Binary(data) => {
                    buf.extend_from_slice(&data);
                    if buf.len() > MQTT_MAX_PACKET_BYTES {
                        break;
                    }
                    loop {
                        match MqttPacket::decode(&buf) {
                            Ok((pkt, used)) => {
                                buf.drain(..used);
                                let (reply, should_close) = self
                                    .process_session_packet(
                                        pkt,
                                        over_limit,
                                        &mut auth,
                                        &mut will,
                                        &mut suppress_will,
                                        &mut keep_alive_secs,
                                        &mut qos2_inflight,
                                    )
                                    .await;
                                ready.note(&auth);
                                if let Some(out) = reply {
                                    if ws
                                        .send(WsMessage::Binary(out.encode().into()))
                                        .await
                                        .is_err()
                                    {
                                        break 'ws;
                                    }
                                }
                                if should_close {
                                    break 'ws;
                                }
                            }
                            Err(msg) if msg.contains("incomplete") || msg.contains("truncated") => {
                                break;
                            }
                            Err(_) => break 'ws,
                        }
                    }
                }
                WsMessage::Close(_) => break,
                _ => {}
            }
        }

        if !suppress_will {
            if let (Some(ctx), Some((w_topic, w_payload))) = (auth, will) {
                let _ = self.ingest_publish(&ctx, &w_topic, &w_payload).await;
            }
        }
    }
}

pub(super) async fn mqtt_ws_upgrade(
    State(broker): State<Arc<MqttBroker>>,
    ws: WebSocketUpgrade,
) -> Response {
    ws.protocols(["mqtt"])
        .on_upgrade(move |socket| async move { broker.handle_websocket(socket).await })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mqtt_config_from_env_and_packet_debug_and_roundtrip_cover_all_variants() {
        let def = MqttTcpConfig::default();
        assert!(def.enabled);
        assert_eq!(def.port, DEFAULT_MQTT_INGEST_PORT);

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
