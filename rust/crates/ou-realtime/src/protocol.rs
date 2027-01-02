//! Wire-compatible Engine.IO v4 and Socket.IO v4 packet codecs (including
//! HTTP long-polling `\x1e` batch framing and WebSocket text frames).

use ou_security::http_guards::{count_json_values, RequestBodyLimit};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Engine.IO v4 HTTP long-polling packet separator (ASCII Record Separator).
pub const ENGINE_IO_POLLING_SEPARATOR: char = '\x1e';

/// Supported Engine.IO protocol version (`EIO=4`).
pub const ENGINE_IO_VERSION: u8 = 4;

/// Default Engine.IO heartbeat ping interval (`25_000 ms`).
pub const DEFAULT_PING_INTERVAL_MS: u64 = 25_000;

/// Default Engine.IO heartbeat ping timeout (`20_000 ms`).
pub const DEFAULT_PING_TIMEOUT_MS: u64 = 20_000;

/// Default Engine.IO max single packet payload (`6 MiB`): accommodates a
/// maximum-size collaborative postmortem Yjs update (`4 MiB` raw, ~`5.33 MiB`
/// base64 plus JSON framing) over both HTTP long-polling and WebSocket while
/// bounding WebSocket frames well below tungstenite's 64 MiB default.
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 6 * 1024 * 1024;

/// The most JSON values one packet may hold. A value takes a hundred times and more the memory of
/// its two or three characters, so the bytes alone bound nothing: one packet of 6 MiB, from somebody
/// who is not signed in, took hundreds of megabytes to read. What OneUptime's pages send holds a few
/// dozen, a document's edit being one string.
pub const MAX_PACKET_JSON_VALUES: usize = 10_000;

/// The longest namespace read, in bytes. OneUptime has no other than `/`, and whoever asks for
/// another is answered with its name.
pub const MAX_NAMESPACE_BYTES: usize = 128;

/// Errors returned while decoding Engine.IO v4 or Socket.IO v4 wire frames.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    /// Frame was empty.
    #[error("empty packet")]
    EmptyPacket,
    /// Unrecognized Engine.IO packet type prefix.
    #[error("unknown Engine.IO packet type: '{0}'")]
    UnknownEnginePacket(char),
    /// Unrecognized Socket.IO packet type prefix.
    #[error("unknown Socket.IO packet type: '{0}'")]
    UnknownSocketPacket(char),
    /// Malformed JSON payload inside a packet.
    #[error("invalid JSON payload: {0}")]
    InvalidJson(String),
    /// JSON of more values than [`MAX_PACKET_JSON_VALUES`], refused before it is read.
    #[error("a packet's JSON holds at most {MAX_PACKET_JSON_VALUES} values")]
    TooManyJsonValues,
    /// Malformed or missing ack ID / event array structure.
    #[error("malformed Socket.IO packet: {0}")]
    MalformedSocketPacket(&'static str),
}

/// Engine.IO v4 `0` OPEN handshake metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineOpenPayload {
    /// Engine.IO session ID (`sid`).
    pub sid: String,
    /// Available transport upgrades (e.g. `["websocket"]` on polling, `[]` on websocket).
    pub upgrades: Vec<String>,
    /// Server ping interval in milliseconds.
    pub ping_interval: u64,
    /// Server ping timeout in milliseconds.
    pub ping_timeout: u64,
    /// Maximum payload size in bytes.
    pub max_payload: usize,
}

/// Engine.IO v4 packet types (`0`..=`6`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnginePacket {
    /// `0<json>` — session open handshake.
    Open(EngineOpenPayload),
    /// `1` — close transport/session.
    Close,
    /// `2[data]` — ping (e.g. `2` or `2probe`).
    Ping(Option<String>),
    /// `3[data]` — pong (e.g. `3` or `3probe`).
    Pong(Option<String>),
    /// `4<payload>` — application message (carries a Socket.IO v4 packet).
    Message(String),
    /// `5` — finalize transport upgrade from polling to WebSocket.
    Upgrade,
    /// `6` — noop (releases a pending HTTP long-poll request).
    Noop,
}

impl EnginePacket {
    /// Encodes this Engine.IO v4 packet into its exact wire string. Every packet has one:
    /// what it carries is JSON already, or text.
    pub fn encode(&self) -> String {
        match self {
            // In engine.io's own key order.
            Self::Open(open) => format!(
                "0{{\"sid\":{},\"upgrades\":{},\"pingInterval\":{},\"pingTimeout\":{},\"maxPayload\":{}}}",
                Value::from(open.sid.as_str()),
                Value::from(open.upgrades.clone()),
                open.ping_interval,
                open.ping_timeout,
                open.max_payload
            ),
            Self::Close => "1".to_string(),
            Self::Ping(Some(data)) => format!("2{data}"),
            Self::Ping(None) => "2".to_string(),
            Self::Pong(Some(data)) => format!("3{data}"),
            Self::Pong(None) => "3".to_string(),
            Self::Message(payload) => format!("4{payload}"),
            Self::Upgrade => "5".to_string(),
            Self::Noop => "6".to_string(),
        }
    }

    /// Decodes a single Engine.IO v4 wire string.
    pub fn decode(raw: &str) -> Result<Self, ProtocolError> {
        let mut chars = raw.chars();
        let Some(kind) = chars.next() else {
            return Err(ProtocolError::EmptyPacket);
        };
        let rest = chars.as_str();
        match kind {
            '0' => Ok(Self::Open(read_json(rest)?)),
            '1' => Ok(Self::Close),
            '2' => Ok(Self::Ping((!rest.is_empty()).then(|| rest.to_string()))),
            '3' => Ok(Self::Pong((!rest.is_empty()).then(|| rest.to_string()))),
            '4' => Ok(Self::Message(rest.to_string())),
            '5' => Ok(Self::Upgrade),
            '6' => Ok(Self::Noop),
            other => Err(ProtocolError::UnknownEnginePacket(other)),
        }
    }

    /// Encodes a batch of Engine.IO v4 packets for an HTTP long-polling body (`\x1e`-delimited).
    pub fn encode_polling_batch(packets: &[Self]) -> String {
        let encoded: Vec<String> = packets.iter().map(Self::encode).collect();
        encoded.join(&ENGINE_IO_POLLING_SEPARATOR.to_string())
    }

    /// Decodes a `\x1e`-delimited Engine.IO v4 HTTP long-polling batch payload.
    #[cfg(any(test, feature = "testkit"))]
    pub fn decode_polling_batch(raw: &str) -> Result<Vec<Self>, ProtocolError> {
        if raw.is_empty() {
            return Err(ProtocolError::EmptyPacket);
        }
        raw.split(ENGINE_IO_POLLING_SEPARATOR)
            .map(Self::decode)
            .collect()
    }
}

/// Socket.IO v4 packet types (`0` CONNECT .. `4` CONNECT_ERROR).
#[derive(Debug, Clone, PartialEq)]
pub enum SocketPacket {
    /// `0[nsp,][data]` — namespace connect (`auth` from client or `{"sid":"..."}` from server).
    Connect {
        /// Namespace (default `"/"`).
        namespace: String,
        /// Optional JSON object payload.
        data: Option<Value>,
    },
    /// `1[nsp,]` — namespace disconnect.
    Disconnect {
        /// Namespace (default `"/"`).
        namespace: String,
    },
    /// `2[nsp,][ackId]["event", ...args]` — named Socket.IO event.
    Event {
        /// Namespace (default `"/"`).
        namespace: String,
        /// Optional acknowledgement ID requested by the sender.
        ack_id: Option<u64>,
        /// Event name.
        event: String,
        /// Event arguments following the event name.
        args: Vec<Value>,
    },
    /// `3[nsp,][ackId][...args]` — acknowledgement response matching an event's `ack_id`.
    Ack {
        /// Namespace (default `"/"`).
        namespace: String,
        /// Acknowledgement ID from the original event. socket.io-parser reads an ACK without
        /// one, which answers nothing.
        ack_id: Option<u64>,
        /// Acknowledgement arguments array.
        args: Vec<Value>,
    },
    /// `4[nsp,]<data>` — connection refused error payload.
    ConnectError {
        /// Namespace (default `"/"`).
        namespace: String,
        /// Error JSON payload (e.g. `{"message":"Authentication failed"}`).
        data: Value,
    },
}

impl SocketPacket {
    /// Convenience constructor for a default-namespace (`"/"`) event without ack ID.
    pub fn event(event: impl Into<String>, payload: Value) -> Self {
        Self::Event {
            namespace: "/".to_string(),
            ack_id: None,
            event: event.into(),
            args: vec![payload],
        }
    }

    /// Convenience constructor for a default-namespace (`"/"`) acknowledgement with one argument.
    pub fn ack(ack_id: u64, reply: Value) -> Self {
        Self::Ack {
            namespace: "/".to_string(),
            ack_id: Some(ack_id),
            args: vec![reply],
        }
    }

    /// Encodes this Socket.IO v4 packet into its wire payload (without the leading Engine.IO `'4'`).
    /// Every packet has one: what it carries is JSON already.
    pub fn encode(&self) -> String {
        let mut out = String::new();
        match self {
            Self::Connect { namespace, data } => {
                out.push('0');
                append_namespace(&mut out, namespace, data.is_some());
                if let Some(d) = data {
                    out.push_str(&d.to_string());
                }
            }
            Self::Disconnect { namespace } => {
                out.push('1');
                append_namespace(&mut out, namespace, false);
            }
            Self::Event {
                namespace,
                ack_id,
                event,
                args,
            } => {
                out.push('2');
                append_namespace(&mut out, namespace, true);
                if let Some(id) = ack_id {
                    out.push_str(&id.to_string());
                }
                let mut arr = Vec::with_capacity(args.len() + 1);
                arr.push(Value::String(event.clone()));
                arr.extend(args.iter().cloned());
                out.push_str(&Value::Array(arr).to_string());
            }
            Self::Ack {
                namespace,
                ack_id,
                args,
            } => {
                out.push('3');
                append_namespace(&mut out, namespace, true);
                if let Some(id) = ack_id {
                    out.push_str(&id.to_string());
                }
                out.push_str(&Value::Array(args.clone()).to_string());
            }
            Self::ConnectError { namespace, data } => {
                out.push('4');
                append_namespace(&mut out, namespace, true);
                out.push_str(&data.to_string());
            }
        }
        out
    }

    /// Wraps this encoded Socket.IO packet inside an Engine.IO `'4'` `Message` frame.
    #[cfg(any(test, feature = "testkit"))]
    pub fn encode_engine_frame(&self) -> String {
        EnginePacket::Message(self.encode()).encode()
    }

    /// Decodes a Socket.IO v4 wire payload (after stripping the Engine.IO `'4'` prefix).
    pub fn decode(raw: &str) -> Result<Self, ProtocolError> {
        let mut chars = raw.chars();
        let Some(kind) = chars.next() else {
            return Err(ProtocolError::EmptyPacket);
        };
        // CONNECT to CONNECT_ERROR. Binary packets (BINARY_EVENT, BINARY_ACK) are not ported:
        // OneUptime's pages send none.
        if !('0'..='4').contains(&kind) {
            return Err(ProtocolError::UnknownSocketPacket(kind));
        }
        let mut rest = chars.as_str();

        // Optional custom namespace `/foo,`
        let namespace = if rest.starts_with('/') {
            if let Some((nsp, after)) = rest.split_once(',') {
                rest = after;
                nsp.to_string()
            } else {
                let nsp = rest.to_string();
                rest = "";
                nsp
            }
        } else {
            "/".to_string()
        };
        if namespace.len() > MAX_NAMESPACE_BYTES {
            return Err(ProtocolError::MalformedSocketPacket(
                "namespace longer than any there is",
            ));
        }

        // Optional numeric ack ID (digits before JSON body). One past u64 is refused, where
        // socket.io would take it as a float: socket.io-client numbers acks from 0 up by one.
        let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        let ack_id = if digit_len > 0 {
            let id = rest[..digit_len]
                .parse::<u64>()
                .map_err(|_| ProtocolError::MalformedSocketPacket("invalid ack id"))?;
            rest = &rest[digit_len..];
            Some(id)
        } else {
            None
        };

        // What the packet carries, read as socket.io-parser reads it: JSON that suits its type
        // (`isPayloadValid`), or nothing. socket.io-client writes every EVENT and ACK with its
        // array; one without, which socket.io dispatches to nothing, is refused here.
        let data = if rest.is_empty() {
            None
        } else {
            Some(read_json::<Value>(rest)?)
        };
        match (kind, data) {
            ('0', data @ (None | Some(Value::Object(_)))) => Ok(Self::Connect { namespace, data }),
            ('1', None) => Ok(Self::Disconnect { namespace }),
            ('2', Some(Value::Array(mut args))) if !args.is_empty() => {
                let event =
                    match args.remove(0) {
                        Value::String(name) if !RESERVED_EVENTS.contains(&name.as_str()) => name,
                        // socket.io takes a number as the event of its string.
                        Value::Number(number) => number.to_string(),
                        _ => return Err(ProtocolError::MalformedSocketPacket(
                            "EVENT name must be a number or a string socket.io does not reserve",
                        )),
                    };
                Ok(Self::Event {
                    namespace,
                    ack_id,
                    event,
                    args,
                })
            }
            ('3', Some(Value::Array(args))) => Ok(Self::Ack {
                namespace,
                ack_id,
                args,
            }),
            ('4', Some(data @ (Value::String(_) | Value::Object(_)))) => {
                Ok(Self::ConnectError { namespace, data })
            }
            _ => Err(ProtocolError::MalformedSocketPacket(
                "payload does not suit the packet's type",
            )),
        }
    }
}

/// The JSON a packet carries, unless it holds more values than a packet may.
fn read_json<T: DeserializeOwned>(json: &str) -> Result<T, ProtocolError> {
    let limit = RequestBodyLimit {
        bytes: DEFAULT_MAX_PAYLOAD_BYTES,
        values: MAX_PACKET_JSON_VALUES,
        objects_arrays_and_strings: MAX_PACKET_JSON_VALUES,
    };
    count_json_values(json.as_bytes(), limit).map_err(|_| ProtocolError::TooManyJsonValues)?;
    serde_json::from_str(json).map_err(|error| ProtocolError::InvalidJson(error.to_string()))
}

/// Event names socket.io keeps for itself, which socket.io-parser refuses in an EVENT
/// (`RESERVED_EVENTS`).
const RESERVED_EVENTS: [&str; 6] = [
    "connect",
    "connect_error",
    "disconnect",
    "disconnecting",
    "newListener",
    "removeListener",
];

fn append_namespace(out: &mut String, namespace: &str, has_following_content: bool) {
    if !namespace.is_empty() && namespace != "/" {
        out.push_str(namespace);
        if has_following_content {
            out.push(',');
        }
    }
}
