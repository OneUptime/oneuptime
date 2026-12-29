//! Pure-Rust SMPP v3.4 (binary PDU) and RFC 1861 SNPP (text paging protocol)
//! transports matching Node's `Providers/Smpp/*` and `Providers/Snpp/*`.
//!
//! Both protocols validate target host and resolved IPs against an [`SsrfPolicy`]
//! before opening any TCP/TLS connection, never echo raw internal banners in
//! error messages, and support TLS.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ou_http_kit::SsrfPolicy;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use url::Url;

use crate::smpp_encoding::{segment_sms_message, SmppEncodedMessage};
use crate::smpp_session::{
    acquire, SmppAccount, SmppBindMode, SmppReceipts, ENQUIRE_LINK_INTERVAL, RESPONSE_TIMEOUT,
};
use crate::tries::{Failure, NotDone, WayOut};
use crate::voice_sms::{allowed_target, target_error, TelephonyError};
use ou_delivery_ledger::DeliveryConfig;
use ou_http_kit::{connect_to_one_of, node_tls_config, node_tls_config_trusting, CertificateCheck};

// ============================================================================
// 1. SMPP v3.4 Binary PDU Encoder & Decoder (`Providers/Smpp/SmppPdu.ts`)
// ============================================================================

/// Length of an SMPP v3.4 PDU header in bytes.
pub const SMPP_HEADER_LENGTH: usize = 16;

/// SMPP interface version 3.4 (`0x34`).
pub const SMPP_INTERFACE_VERSION_34: u8 = 0x34;

/// Maximum SMPP PDU size accepted from a remote SMSC (`64 KiB`).
pub const SMPP_MAX_PDU_LENGTH: usize = 65_536;

/// Standard SMPP v3.4 command IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SmppCommandId {
    GenericNack = 0x8000_0000,
    BindReceiver = 0x0000_0001,
    BindReceiverResp = 0x8000_0001,
    BindTransmitter = 0x0000_0002,
    BindTransmitterResp = 0x8000_0002,
    SubmitSm = 0x0000_0004,
    SubmitSmResp = 0x8000_0004,
    DeliverSm = 0x0000_0005,
    DeliverSmResp = 0x8000_0005,
    Unbind = 0x0000_0006,
    UnbindResp = 0x8000_0006,
    BindTransceiver = 0x0000_0009,
    BindTransceiverResp = 0x8000_0009,
    EnquireLink = 0x0000_0015,
    EnquireLinkResp = 0x8000_0015,
}

/// SMPP `ESME_ROK` success status code.
pub const SMPP_STATUS_ROK: u32 = 0x0000_0000;

/// SMPP TLV tag `message_payload` (`0x0424`) for messages longer than 254 bytes.
pub const SMPP_TLV_MESSAGE_PAYLOAD: u16 = 0x0424;

/// SMPP optional TLV parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmppTlv {
    pub tag: u16,
    pub value: Vec<u8>,
}

/// Decoded raw SMPP v3.4 PDU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmppRawPdu {
    pub command_length: u32,
    pub command_id: u32,
    pub command_status: u32,
    pub sequence_number: u32,
    pub body: Vec<u8>,
}

/// Parameters for an SMPP `bind_transceiver` / `bind_transmitter` / `bind_receiver` PDU.
#[derive(Clone)]
pub struct SmppBindParams {
    pub command_id: SmppCommandId,
    pub sequence_number: u32,
    pub system_id: String,
    pub password: String,
    pub system_type: String,
    pub interface_version: u8,
    pub addr_ton: u8,
    pub addr_npi: u8,
    pub address_range: String,
}

impl fmt::Debug for SmppBindParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmppBindParams")
            .field("command_id", &self.command_id)
            .field("sequence_number", &self.sequence_number)
            .field("system_id", &self.system_id)
            .field("password", &"[REDACTED]")
            .field("system_type", &self.system_type)
            .field("interface_version", &self.interface_version)
            .field("addr_ton", &self.addr_ton)
            .field("addr_npi", &self.addr_npi)
            .field("address_range", &self.address_range)
            .finish()
    }
}

/// Parameters for an SMPP `submit_sm` PDU.
#[derive(Debug, Clone)]
pub struct SmppSubmitSmParams {
    pub sequence_number: u32,
    pub service_type: String,
    pub source_addr_ton: u8,
    pub source_addr_npi: u8,
    pub source_addr: String,
    pub dest_addr_ton: u8,
    pub dest_addr_npi: u8,
    pub dest_addr: String,
    pub esm_class: u8,
    pub protocol_id: u8,
    pub priority_flag: u8,
    pub registered_delivery: u8,
    pub data_coding: u8,
    pub short_message: Vec<u8>,
    pub tlvs: Vec<SmppTlv>,
}

fn push_c_octet_string(buf: &mut Vec<u8>, text: &str) {
    for &b in text.as_bytes() {
        if b != 0 {
            buf.push(b);
        }
    }
    buf.push(0);
}

pub(crate) fn encode_pdu_frame(
    command_id: u32,
    command_status: u32,
    sequence_number: u32,
    body: &[u8],
) -> Vec<u8> {
    let total_len = (SMPP_HEADER_LENGTH + body.len()) as u32;
    let mut out = Vec::with_capacity(total_len as usize);
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(&command_id.to_be_bytes());
    out.extend_from_slice(&command_status.to_be_bytes());
    out.extend_from_slice(&sequence_number.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Encodes an SMPP v3.4 bind PDU (`bind_transceiver`, `bind_transmitter`, or `bind_receiver`).
pub fn encode_smpp_bind_pdu(params: &SmppBindParams) -> Vec<u8> {
    let mut body = Vec::new();
    push_c_octet_string(&mut body, &params.system_id);
    push_c_octet_string(&mut body, &params.password);
    push_c_octet_string(&mut body, &params.system_type);
    body.push(params.interface_version);
    body.push(params.addr_ton);
    body.push(params.addr_npi);
    push_c_octet_string(&mut body, &params.address_range);
    encode_pdu_frame(
        params.command_id as u32,
        SMPP_STATUS_ROK,
        params.sequence_number,
        &body,
    )
}

/// Encodes an SMPP v3.4 `submit_sm` PDU.
pub fn encode_smpp_submit_sm_pdu(params: &SmppSubmitSmParams) -> Vec<u8> {
    let mut body = Vec::new();
    push_c_octet_string(&mut body, &params.service_type);
    body.push(params.source_addr_ton);
    body.push(params.source_addr_npi);
    push_c_octet_string(&mut body, &params.source_addr);
    body.push(params.dest_addr_ton);
    body.push(params.dest_addr_npi);
    push_c_octet_string(&mut body, &params.dest_addr);
    body.push(params.esm_class);
    body.push(params.protocol_id);
    body.push(params.priority_flag);
    body.push(0); // schedule_delivery_time (empty C-octet)
    body.push(0); // validity_period (empty C-octet)
    body.push(params.registered_delivery);
    body.push(0); // replace_if_present_flag
    body.push(params.data_coding);
    body.push(0); // sm_default_msg_id

    let mut extra_tlvs = params.tlvs.clone();
    if params.short_message.len() <= 254 {
        body.push(params.short_message.len() as u8);
        body.extend_from_slice(&params.short_message);
    } else {
        // Long messages use sm_length = 0 + message_payload TLV (0x0424).
        body.push(0);
        extra_tlvs.push(SmppTlv {
            tag: SMPP_TLV_MESSAGE_PAYLOAD,
            value: params.short_message.clone(),
        });
    }
    for tlv in extra_tlvs {
        body.extend_from_slice(&tlv.tag.to_be_bytes());
        body.extend_from_slice(&(tlv.value.len() as u16).to_be_bytes());
        body.extend_from_slice(&tlv.value);
    }
    encode_pdu_frame(
        SmppCommandId::SubmitSm as u32,
        SMPP_STATUS_ROK,
        params.sequence_number,
        &body,
    )
}

/// Encodes an SMPP v3.4 `unbind` PDU.
pub fn encode_smpp_unbind_pdu(sequence_number: u32) -> Vec<u8> {
    encode_pdu_frame(
        SmppCommandId::Unbind as u32,
        SMPP_STATUS_ROK,
        sequence_number,
        &[],
    )
}

/// Encodes an SMPP v3.4 `enquire_link` PDU.
pub fn encode_smpp_enquire_link_pdu(sequence_number: u32) -> Vec<u8> {
    encode_pdu_frame(
        SmppCommandId::EnquireLink as u32,
        SMPP_STATUS_ROK,
        sequence_number,
        &[],
    )
}

/// Decodes a single raw SMPP v3.4 PDU from `bytes`.
pub fn decode_smpp_pdu(bytes: &[u8]) -> Result<SmppRawPdu, TelephonyError> {
    if bytes.len() < SMPP_HEADER_LENGTH {
        return Err(TelephonyError::Provider {
            provider: "Smpp".to_owned(),
            status_code: 502,
            message: "SMPP PDU shorter than 16-byte header".to_owned(),
        });
    }
    let command_length = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let command_id = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let command_status = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let sequence_number = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let len = command_length as usize;
    if !(SMPP_HEADER_LENGTH..=SMPP_MAX_PDU_LENGTH).contains(&len) || bytes.len() < len {
        return Err(TelephonyError::Provider {
            provider: "Smpp".to_owned(),
            status_code: 502,
            message: format!("invalid SMPP PDU length {command_length}"),
        });
    }
    Ok(SmppRawPdu {
        command_length,
        command_id,
        command_status,
        sequence_number,
        body: bytes[SMPP_HEADER_LENGTH..len].to_vec(),
    })
}

/// Extracts the null-terminated `message_id` from a `submit_sm_resp` PDU body.
pub fn decode_submit_sm_resp_message_id(body: &[u8]) -> Option<String> {
    let end = body.iter().position(|&b| b == 0).unwrap_or(body.len());
    let id = String::from_utf8_lossy(&body[..end]).trim().to_owned();
    (!id.is_empty()).then_some(id)
}

/// Parses SMPP TLVs from a PDU tail buffer.
pub fn decode_smpp_tlvs(tail: &[u8]) -> HashMap<u16, Vec<u8>> {
    let mut out = HashMap::new();
    let mut offset = 0usize;
    while offset + 4 <= tail.len() {
        let tag = u16::from_be_bytes([tail[offset], tail[offset + 1]]);
        let len = u16::from_be_bytes([tail[offset + 2], tail[offset + 3]]) as usize;
        offset += 4;
        if offset + len > tail.len() {
            break;
        }
        out.insert(tag, tail[offset..offset + len].to_vec());
        offset += len;
    }
    out
}

/// What an SMPP account is configured with beyond its server, its credentials, its sender
/// and its TLS trust (Node's `SmppProviderConfig`, as `SmppSmsProvider.sendSms` read it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmppSettings {
    /// `systemType`, which the bind names.
    pub system_type: String,
    /// `bindMode`, as written: `transceiver` when it names none.
    pub bind_mode: Option<String>,
    /// `enquireLinkIntervalMs`: how often the session asks the SMSC whether it is there
    /// (30 seconds when unset, a second at least).
    pub enquire_link_interval_ms: Option<u64>,
    /// `responseTimeoutMs`: how long a request waits for the SMSC's answer (15 seconds when
    /// unset).
    pub response_timeout_ms: Option<u64>,
    /// `sourceAddrTon` and `sourceAddrNpi`, in place of what the sender's number implies.
    pub source_addr_ton: Option<u8>,
    pub source_addr_npi: Option<u8>,
    /// `destAddrTon` and `destAddrNpi`, in place of what the recipient's number implies.
    pub dest_addr_ton: Option<u8>,
    pub dest_addr_npi: Option<u8>,
}

/// Default SMPP port (`2775`).
pub(crate) const DEFAULT_SMPP_PORT: u16 = 2775;

/// Parameters for sending an SMS over SMPP v3.4.
#[derive(Clone)]
pub struct SmppSendRequest {
    pub host: String,
    pub port: u16,
    pub use_tls: bool,
    pub system_id: String,
    pub password: String,
    pub source_addr: String,
    pub dest_addr: String,
    pub message: String,
    /// The account's settings beyond its server and credentials.
    pub settings: SmppSettings,
    /// The CA (PEM) the SMSC's TLS certificate must chain to (`customCaPem`).
    pub custom_ca_pem: Option<String>,
    /// Whether the SMSC's TLS certificate is checked (`rejectUnauthorized`).
    pub reject_unauthorized: bool,
}

impl std::fmt::Debug for SmppSendRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmppSendRequest")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("use_tls", &self.use_tls)
            .field("system_id", &self.system_id)
            .field("password", &"[REDACTED]")
            .field("source_addr", &self.source_addr)
            .field("dest_addr", &self.dest_addr)
            .field("settings", &self.settings)
            .field("has_custom_ca_pem", &self.custom_ca_pem.is_some())
            .field("reject_unauthorized", &self.reject_unauthorized)
            .finish()
    }
}

pub(crate) async fn read_smpp_pdu<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<SmppRawPdu, TelephonyError> {
    let mut header = [0u8; SMPP_HEADER_LENGTH];
    stream
        .read_exact(&mut header)
        .await
        .map_err(|e| TelephonyError::Transport(format!("SMPP read header failed: {e}")))?;
    let command_length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if !(SMPP_HEADER_LENGTH..=SMPP_MAX_PDU_LENGTH).contains(&command_length) {
        return Err(TelephonyError::Provider {
            provider: "Smpp".to_owned(),
            status_code: 502,
            message: format!("SMPP invalid response PDU length {command_length}"),
        });
    }
    let mut full = Vec::with_capacity(command_length);
    full.extend_from_slice(&header);
    if command_length > SMPP_HEADER_LENGTH {
        let mut body = vec![0u8; command_length - SMPP_HEADER_LENGTH];
        stream
            .read_exact(&mut body)
            .await
            .map_err(|e| TelephonyError::Transport(format!("SMPP read body failed: {e}")))?;
        full.extend_from_slice(&body);
    }
    decode_smpp_pdu(&full)
}

/// An address as `submit_sm` names it, and its type of number and numbering plan
/// (`inferAddressTonNpi`): a number's digits, international (TON 1) unless it is a short code
/// (six digits or fewer, written without `+`: TON 0), in the E.164 plan (NPI 1); else an
/// alphanumeric sender ID of 11 characters at most (TON 5, NPI 0). The account's own TON and
/// NPI, when it sets them, win.
pub fn infer_address_ton_npi(
    raw: &str,
    explicit_ton: Option<u8>,
    explicit_npi: Option<u8>,
) -> (String, u8, u8) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (
            String::new(),
            explicit_ton.unwrap_or(0),
            explicit_npi.unwrap_or(0),
        );
    }
    let stripped = trimmed.strip_prefix('+').unwrap_or(trimmed);
    if !stripped.is_empty() && stripped.bytes().all(|b| b.is_ascii_digit()) {
        let is_short_code = !trimmed.starts_with('+') && stripped.len() <= 6;
        return (
            stripped.to_owned(),
            explicit_ton.unwrap_or(if is_short_code { 0 } else { 1 }),
            explicit_npi.unwrap_or(1),
        );
    }
    (
        trimmed.chars().take(11).collect(),
        explicit_ton.unwrap_or(5),
        explicit_npi.unwrap_or(0),
    )
}

/// Sends one SMS over SMPP v3.4 on the account's bound session
/// (`SmppSmsProvider.sendSms`): the session kept for the account, bound first
/// when there is none or it broke, as a transceiver or a transmitter as the
/// account says. The text goes out in GSM-7, or UCS-2 when it holds a character
/// GSM-7 has not, in one `submit_sm` - or, longer than one SMS, in concatenated
/// parts (`segmentSmsMessage`), the delivery receipt asked for on the first
/// (`registered_delivery = 1`, on a transceiver only). The receipt comes later on
/// the session, which hands it to `receipts` on `config`, whose account it is.
/// The message id the SMSC gave the first part.
pub async fn send_smpp_sms(
    policy: &SsrfPolicy,
    req: &SmppSendRequest,
    receipts: Option<Arc<dyn SmppReceipts>>,
    config: DeliveryConfig,
) -> Result<Option<String>, TelephonyError> {
    // What the account must name, in Node's words.
    if req.host.trim().is_empty() {
        return Err(TelephonyError::Validation(
            "SMPP: Host is required.".to_owned(),
        ));
    }
    if has_unsafe_tcp_host_char(req.host.trim()) {
        return Err(TelephonyError::Validation(
            "Server host is not valid.".to_owned(),
        ));
    }
    if req.port == 0 {
        return Err(TelephonyError::Validation(
            "SMPP: Port must be an integer between 1 and 65535.".to_owned(),
        ));
    }
    if req.system_id.trim().is_empty() {
        return Err(TelephonyError::Validation(
            "SMPP: System ID is required.".to_owned(),
        ));
    }
    if req.password.is_empty() {
        return Err(TelephonyError::Validation(
            "SMPP: Password is required.".to_owned(),
        ));
    }
    let Some(bind_mode) = SmppBindMode::parse(req.settings.bind_mode.as_deref()) else {
        return Err(TelephonyError::Validation(
            "SMPP: Bind Mode must be \"transceiver\" or \"transmitter\".".to_owned(),
        ));
    };
    let account = SmppAccount {
        host: req.host.clone(),
        port: req.port,
        use_tls: req.use_tls,
        system_id: req.system_id.clone(),
        password: req.password.clone(),
        system_type: req.settings.system_type.clone(),
        bind_mode,
        custom_ca_pem: req
            .custom_ca_pem
            .clone()
            .filter(|pem| !pem.trim().is_empty()),
        reject_unauthorized: req.reject_unauthorized,
        config,
        response_timeout: req
            .settings
            .response_timeout_ms
            .map_or(RESPONSE_TIMEOUT, Duration::from_millis),
        enquire_link_interval: req
            .settings
            .enquire_link_interval_ms
            .map_or(ENQUIRE_LINK_INTERVAL, Duration::from_millis)
            .max(Duration::from_secs(1)),
    };
    let (source_addr, source_addr_ton, source_addr_npi) = infer_address_ton_npi(
        &req.source_addr,
        req.settings.source_addr_ton,
        req.settings.source_addr_npi,
    );
    let (dest_addr, dest_addr_ton, dest_addr_npi) = infer_address_ton_npi(
        &req.dest_addr,
        req.settings.dest_addr_ton,
        req.settings.dest_addr_npi,
    );
    let encoded: SmppEncodedMessage = segment_sms_message(&req.message, rand::random::<u8>());
    let mut first_id: Option<String> = None;
    for (index, segment) in encoded.segments.into_iter().enumerate() {
        // The account's session, bound again when it broke since the last part, as Node's
        // `submitSm` bound its session again when it was no longer alive.
        let session = WayOut::Pager
            .tries()
            .run(|| async {
                acquire(&account, policy, receipts.clone())
                    .await
                    .map_err(not_done)
            })
            .await
            .map_err(|not_done| not_done.error)?;
        let id = session
            .submit_sm(&SmppSubmitSmParams {
                sequence_number: 0,
                service_type: String::new(),
                source_addr_ton,
                source_addr_npi,
                source_addr: source_addr.clone(),
                dest_addr_ton,
                dest_addr_npi,
                dest_addr: dest_addr.clone(),
                esm_class: encoded.esm_class,
                protocol_id: 0,
                priority_flag: 0,
                registered_delivery: u8::from(bind_mode.takes_receipts() && index == 0),
                data_coding: encoded.data_coding,
                short_message: segment,
                tlvs: Vec::new(),
            })
            .await?;
        if first_id.is_none() {
            first_id = id;
        }
    }
    Ok(first_id)
}

// ============================================================================
// 2. SNPP (RFC 1861) Text Paging Client (`Providers/Snpp/SnppClient.ts`)
// ============================================================================

/// Default RFC 1861 SNPP port (`444`).
pub const DEFAULT_SNPP_PORT: u16 = 444;

/// How long each step of an SNPP dialogue waits for the server, when the account does not say
/// (`DEFAULT_SNPP_TIMEOUT_MS`).
pub const DEFAULT_SNPP_TIMEOUT: Duration = Duration::from_secs(15);

/// What an SNPP account is configured with beyond its server, its credentials and its TLS trust
/// (Node's `SnppProviderConfig`, as `SnppSmsProvider.sendSms` read it).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnppSettings {
    /// `useMultiLineData`: the page goes out with `DATA`, even a page of one line.
    pub use_multi_line_data: bool,
    /// `timeoutMs`: how long the connection, and each answer of the server, is waited for
    /// ([`DEFAULT_SNPP_TIMEOUT`] when unset).
    pub timeout_ms: Option<u64>,
}

/// Parsed SNPP 3-digit status response line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnppResponse {
    pub code: u16,
    pub text: String,
}

/// Strips CR, LF, and NUL characters for single-line SNPP commands (`LOGI`, `PAGE`, `MESS`).
pub fn sanitize_snpp_single_line(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\0') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Dot-stuffs a multi-line message for SNPP `DATA` (`RFC 1861` / `RFC 5321`).
pub fn encode_snpp_data_block(message: &str) -> String {
    let cleaned = ou_wire::strip_nul(message);
    let lines: Vec<String> = cleaned
        .split("\r\n")
        .flat_map(|chunk| chunk.split(['\r', '\n']))
        .map(|line| {
            if line.starts_with('.') {
                format!(".{line}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    format!("{}\r\n.\r\n", lines.join("\r\n"))
}

/// Parses an RFC 1861 SNPP status response line (`NNN [text]`).
pub fn parse_snpp_response_line(line: &str) -> Result<SnppResponse, TelephonyError> {
    let trimmed = line.trim_end_matches(['\r', '\n']).trim();
    if trimmed.len() < 3 || !trimmed.as_bytes()[..3].iter().all(u8::is_ascii_digit) {
        return Err(TelephonyError::Provider {
            provider: "Snpp".to_owned(),
            status_code: 502,
            message: "SNPP: Malformed server response.".to_owned(),
        });
    }
    let code: u16 = trimmed[..3].parse().map_err(|_| TelephonyError::Provider {
        provider: "Snpp".to_owned(),
        status_code: 502,
        message: "SNPP: Malformed server response.".to_owned(),
    })?;
    let rest = &trimmed[3..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return Err(TelephonyError::Provider {
            provider: "Snpp".to_owned(),
            status_code: 502,
            message: "SNPP: Malformed server response.".to_owned(),
        });
    }
    Ok(SnppResponse {
        code,
        text: rest.trim().to_owned(),
    })
}

/// Parameters for sending a page over RFC 1861 SNPP.
#[derive(Clone)]
pub struct SnppSendRequest {
    pub host: String,
    pub port: u16,
    pub use_tls: bool,
    pub login_id: Option<String>,
    pub password: Option<String>,
    pub pager_id: String,
    pub message: String,
    pub use_multi_line_data: bool,
    /// How long the connection, and each answer of the server, is waited for (`timeoutMs`).
    pub timeout: Duration,
    /// The CA (PEM) the server's TLS certificate must chain to (`customCaPem`).
    pub custom_ca_pem: Option<String>,
    /// Whether the server's TLS certificate is checked (`rejectUnauthorized`).
    pub reject_unauthorized: bool,
}

impl std::fmt::Debug for SnppSendRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnppSendRequest")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("use_tls", &self.use_tls)
            .field("login_id", &self.login_id)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("pager_id", &self.pager_id)
            .field("use_multi_line_data", &self.use_multi_line_data)
            .field("timeout", &self.timeout)
            .field("has_custom_ca_pem", &self.custom_ca_pem.is_some())
            .field("reject_unauthorized", &self.reject_unauthorized)
            .finish()
    }
}

/// How long an SNPP server's answer may be, in KB: a code and a short sentence on one line.
const MAX_SNPP_REPLY_KB: u64 = 4;

/// The server's next answer, waited for `timeout` at most (`readLine`).
async fn read_snpp_reply<S: AsyncRead + Unpin>(
    reader: &mut BufReader<S>,
    timeout: Duration,
) -> Result<SnppResponse, TelephonyError> {
    let mut line = String::new();
    let mut reply = reader.take(MAX_SNPP_REPLY_KB * 1024);
    let read = tokio::time::timeout(timeout, reply.read_line(&mut line))
        .await
        .map_err(|_| {
            TelephonyError::Transport(format!(
                "SNPP: Timed out after {}ms waiting for server response.",
                timeout.as_millis()
            ))
        })?;
    if reply.limit() == 0 && !line.ends_with('\n') {
        return Err(TelephonyError::Transport(format!(
            "SNPP: The server's answer was longer than {MAX_SNPP_REPLY_KB}\u{a0}KB, so it was not read."
        )));
    }
    let n = read.map_err(|e| TelephonyError::Transport(format!("SNPP read failed: {e}")))?;
    if n == 0 {
        return Err(TelephonyError::Transport(
            "SNPP: Server closed connection unexpectedly.".to_owned(),
        ));
    }
    parse_snpp_response_line(&line)
}

/// Formats an SNPP pager ID, stripping a leading `+` (most SNPP gateways expect
/// digits only, matching Node's `SnppSmsProvider.formatSnppPagerId`) and CR/LF/NUL.
pub fn format_snpp_pager_id(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_plus = trimmed.strip_prefix('+').unwrap_or(trimmed);
    sanitize_snpp_single_line(without_plus)
}

fn snpp_is_ok(code: u16) -> bool {
    (200..=299).contains(&code)
}

fn snpp_rejected(prefix: &str, resp: &SnppResponse) -> TelephonyError {
    let detail = resp.text.trim();
    let message = if detail.is_empty() {
        format!("{prefix}: {}", resp.code)
    } else {
        format!("{prefix}: {} {detail}", resp.code)
    };
    TelephonyError::Provider {
        provider: "Snpp".to_owned(),
        status_code: resp.code,
        message,
    }
}

async fn run_snpp_dialogue<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    req: &SnppSendRequest,
) -> Result<SnppResponse, TelephonyError> {
    let mut reader = BufReader::new(stream);
    let greeting = read_snpp_reply(&mut reader, req.timeout).await?;
    if !snpp_is_ok(greeting.code) {
        return Err(snpp_rejected("SNPP gateway rejected connection", &greeting));
    }

    if let Some(login_id) = req
        .login_id
        .as_deref()
        .map(sanitize_snpp_single_line)
        .filter(|s| !s.is_empty())
    {
        let cmd = match req
            .password
            .as_deref()
            .map(sanitize_snpp_single_line)
            .filter(|s| !s.is_empty())
        {
            Some(pw) => format!("LOGI {login_id} {pw}\r\n"),
            None => format!("LOGI {login_id}\r\n"),
        };
        reader
            .get_mut()
            .write_all(cmd.as_bytes())
            .await
            .map_err(|e| TelephonyError::Transport(format!("SNPP LOGI failed: {e}")))?;
        let resp = read_snpp_reply(&mut reader, req.timeout).await?;
        if !snpp_is_ok(resp.code) {
            return Err(snpp_rejected("SNPP login failed", &resp));
        }
    }

    let pager = format_snpp_pager_id(&req.pager_id);
    if pager.is_empty() {
        return Err(TelephonyError::Validation(
            "SNPP requires a pager ID / destination.".to_owned(),
        ));
    }
    reader
        .get_mut()
        .write_all(format!("PAGE {pager}\r\n").as_bytes())
        .await
        .map_err(|e| TelephonyError::Transport(format!("SNPP PAGE failed: {e}")))?;
    let page_resp = read_snpp_reply(&mut reader, req.timeout).await?;
    if !snpp_is_ok(page_resp.code) {
        return Err(snpp_rejected("SNPP PAGE rejected", &page_resp));
    }

    if req.use_multi_line_data || req.message.contains('\n') || req.message.contains('\r') {
        reader
            .get_mut()
            .write_all(b"DATA\r\n")
            .await
            .map_err(|e| TelephonyError::Transport(format!("SNPP DATA failed: {e}")))?;
        let data_start = read_snpp_reply(&mut reader, req.timeout).await?;
        if data_start.code == 354 {
            let block = encode_snpp_data_block(&req.message);
            reader
                .get_mut()
                .write_all(block.as_bytes())
                .await
                .map_err(|e| TelephonyError::Transport(format!("SNPP DATA body failed: {e}")))?;
        } else if data_start.code == 500 && !req.use_multi_line_data {
            // A level-1 server without DATA: the page on one line, as Node fell back to it.
            let single = sanitize_snpp_single_line(&req.message);
            reader
                .get_mut()
                .write_all(format!("MESS {single}\r\n").as_bytes())
                .await
                .map_err(|e| TelephonyError::Transport(format!("SNPP MESS failed: {e}")))?;
        } else {
            return Err(snpp_rejected("SNPP DATA rejected", &data_start));
        }
    } else {
        let single = sanitize_snpp_single_line(&req.message);
        reader
            .get_mut()
            .write_all(format!("MESS {single}\r\n").as_bytes())
            .await
            .map_err(|e| TelephonyError::Transport(format!("SNPP MESS failed: {e}")))?;
    }
    let msg_resp = read_snpp_reply(&mut reader, req.timeout).await?;
    if !snpp_is_ok(msg_resp.code) {
        return Err(snpp_rejected("SNPP message rejected", &msg_resp));
    }

    reader
        .get_mut()
        .write_all(b"SEND\r\n")
        .await
        .map_err(|e| TelephonyError::Transport(format!("SNPP SEND failed: {e}")))?;
    let send_resp = read_snpp_reply(&mut reader, req.timeout).await?;
    if !snpp_is_ok(send_resp.code) {
        return Err(snpp_rejected("SNPP SEND rejected", &send_resp));
    }

    let _ = reader.get_mut().write_all(b"QUIT\r\n").await;
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        read_snpp_reply(&mut reader, req.timeout),
    )
    .await;
    Ok(send_resp)
}

/// What is known for another try when a server did not take what was sent for `error`:
/// unreachable gateways and transient SNPP `4xx` responses are retried at once.
fn not_done(error: TelephonyError) -> NotDone<TelephonyError> {
    let retryable = match &error {
        TelephonyError::NotReached(_) => true,
        TelephonyError::Provider { status_code, .. } => (400..=499).contains(status_code),
        _ => false,
    };
    NotDone::after(retryable.then_some(Failure::NotTaken), error)
}

/// Sends a page via RFC 1861 SNPP over SSRF-validated TCP or TLS, again while the server is not
/// reached.
pub async fn send_snpp_page(
    policy: &SsrfPolicy,
    req: &SnppSendRequest,
) -> Result<SnppResponse, TelephonyError> {
    let send = || async { send_snpp_page_once(policy, req).await.map_err(not_done) };
    let sent = WayOut::Pager.tries().run(send).await;
    sent.map_err(|not_done| not_done.error)
}

async fn send_snpp_page_once(
    policy: &SsrfPolicy,
    req: &SnppSendRequest,
) -> Result<SnppResponse, TelephonyError> {
    let addresses = resolve_validated_tcp_target(policy, &req.host, req.port, "SNPP").await?;
    let tcp = tokio::time::timeout(req.timeout, connect_to_one_of(&addresses))
        .await
        .map_err(|_| {
            TelephonyError::NotReached(format!(
                "SNPP connection to {}:{} failed (Connection timed out after {}ms).",
                req.host,
                req.port,
                req.timeout.as_millis()
            ))
        })?
        .map_err(|e| TelephonyError::NotReached(format!("SNPP connect failed: {e}")))?;

    // Each answer of the server is waited for the account's timeout, as Node's `readLine`.
    if req.use_tls {
        let tls_stream = wrap_tls_trusting(
            tcp,
            &req.host,
            req.timeout,
            "SNPP",
            req.custom_ca_pem.as_deref(),
            req.reject_unauthorized,
        )
        .await?;
        run_snpp_dialogue(tls_stream, req).await
    } else {
        run_snpp_dialogue(tcp, req).await
    }
}

// ============================================================================
// Shared SSRF-Validated TCP/TLS Helpers
// ============================================================================

/// Whether `host` holds a character that URL parsing could turn into userinfo, a path, a query,
/// a fragment, or a separator (`SSRFProtection.ts`'s `UNSAFE_TCP_HOST_PATTERN`).
pub(crate) fn has_unsafe_tcp_host_char(host: &str) -> bool {
    host.chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\'))
}

/// Where the server `host` is, when `policy` allows every address it has: the connection goes
/// there, without looking the host up again.
pub(crate) async fn resolve_validated_tcp_target(
    policy: &SsrfPolicy,
    host: &str,
    port: u16,
    label: &str,
) -> Result<Vec<SocketAddr>, TelephonyError> {
    let host = host.trim();
    if host.is_empty() {
        return Err(TelephonyError::Validation(format!(
            "{label}: host is required."
        )));
    }
    if has_unsafe_tcp_host_char(host) {
        return Err(TelephonyError::Validation(
            "Server host is not valid.".to_owned(),
        ));
    }
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if bare.is_empty() {
        return Err(TelephonyError::Validation(
            "Server host is not valid.".to_owned(),
        ));
    }
    let url = if bare.contains(':') {
        format!("https://[{bare}]:{port}")
    } else {
        format!("https://{bare}:{port}")
    };
    let parsed = Url::parse(&url)
        .map_err(|_| TelephonyError::Validation("Server host is not valid.".to_owned()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.host_str().is_none() {
        return Err(TelephonyError::Validation(
            "Server host is not valid.".to_owned(),
        ));
    }
    let called = format!("{label} server");
    let (_, addresses) = allowed_target(policy, &called, &url)
        .await
        .map_err(|refusal| target_error(&refusal, refusal.words.clone()))?;
    if addresses.is_empty() {
        let refused = format!("{called} could not be resolved safely.");
        return Err(TelephonyError::Validation(refused));
    }
    let with_port = |address| SocketAddr::new(address, port);
    Ok(addresses.into_iter().map(with_port).collect())
}

/// TLS on `tcp` to `host` as an SMPP account asks for it (Node's `tls.connect` with `ca` and
/// `rejectUnauthorized`): the certificate chained to `custom_ca_pem` when there is one, in
/// place of this process's roots, and not checked at all unless `check_certificate`; no ALPN,
/// as Node offers none.
pub(crate) async fn wrap_tls_trusting(
    tcp: TcpStream,
    host: &str,
    timeout: Duration,
    label: &str,
    custom_ca_pem: Option<&str>,
    check_certificate: bool,
) -> Result<ou_http_kit::TlsStream<TcpStream>, TelephonyError> {
    let check = if check_certificate {
        CertificateCheck::Required
    } else {
        CertificateCheck::Skipped
    };
    let tls = match custom_ca_pem.map(str::trim).filter(|pem| !pem.is_empty()) {
        Some(pem) => node_tls_config_trusting(check, pem),
        None => node_tls_config(check),
    }
    .and_then(|tls| tls.offering(&[]))
    .map_err(|e| TelephonyError::NotReached(format!("{label}: TLS config failed: {e}")))?;
    tokio::time::timeout(timeout, tls.connect(host.trim(), tcp))
        .await
        .map_err(|_| TelephonyError::NotReached(format!("{label}: TLS handshake timed out")))?
        .map_err(|e| TelephonyError::NotReached(format!("{label}: TLS handshake failed: {e}")))
}

#[cfg(test)]
mod smpp_snpp_unit_tests {
    use super::*;
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn local_policy() -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .chain(AllowlistEntry::parse("localhost"))
                .collect(),
            ..SsrfPolicy::default()
        }
    }

    #[tokio::test]
    async fn smpp_snpp_error_paths_ssrf_malformed_pdu_and_tls_validation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. resolve_validated_tcp_target validation: empty host, refused address, localhost DNS, unresolvable host
        let refusal = async |policy: &SsrfPolicy, host: &str| {
            let resolved = resolve_validated_tcp_target(policy, host, 444, "SNPP").await;
            resolved.err().map(|refused| refused.to_string())
        };
        assert_eq!(
            refusal(&local_policy(), "").await.as_deref(),
            Some("SNPP: host is required.")
        );
        assert_eq!(
            refusal(&SsrfPolicy::default(), "127.0.0.1").await.as_deref(),
            Some("SNPP server points to a private, loopback, or link-local address and is not allowed.")
        );
        let resolved =
            resolve_validated_tcp_target(&local_policy(), "localhost", 444, "SNPP").await?;
        assert!(resolved.iter().all(|address| address.port() == 444));
        assert_eq!(
            refusal(&local_policy(), "nonexistent.invalid")
                .await
                .as_deref(),
            Some("SNPP server hostname could not be resolved via DNS.")
        );
        for unsafe_host in [
            "127.0.0.1@localhost",
            "localhost#x",
            "localhost/path",
            "localhost?q=1",
            "localhost\\x",
            "local host",
            "local\thost",
            "local\nhost",
            "[]",
            "[::1",
            "127.0.0.1:444",
        ] {
            assert_eq!(
                refusal(&local_policy(), unsafe_host).await.as_deref(),
                Some("Server host is not valid."),
                "{unsafe_host:?}"
            );
            let bad_smpp = SmppSendRequest {
                host: unsafe_host.to_owned(),
                port: 2775,
                use_tls: false,
                system_id: "esme".to_owned(),
                password: "secret".to_owned(),
                source_addr: "OneUptime".to_owned(),
                dest_addr: "+15551234567".to_owned(),
                message: "hi".to_owned(),
                settings: SmppSettings::default(),
                custom_ca_pem: None,
                reject_unauthorized: true,
            };
            assert_eq!(
                send_smpp_sms(&local_policy(), &bad_smpp, None, DeliveryConfig::Project)
                    .await
                    .err()
                    .map(|e| e.to_string())
                    .as_deref(),
                Some("Server host is not valid."),
                "SMPP {unsafe_host:?}"
            );
            let bad_snpp = SnppSendRequest {
                host: unsafe_host.to_owned(),
                port: 444,
                use_tls: false,
                login_id: None,
                password: None,
                pager_id: "12345".to_owned(),
                message: "hi".to_owned(),
                use_multi_line_data: false,
                timeout: Duration::from_secs(2),
                custom_ca_pem: None,
                reject_unauthorized: true,
            };
            assert_eq!(
                send_snpp_page(&local_policy(), &bad_snpp)
                    .await
                    .err()
                    .map(|e| e.to_string())
                    .as_deref(),
                Some("Server host is not valid."),
                "SNPP {unsafe_host:?}"
            );
        }

        // 2. read_smpp_pdu invalid command_length (< 16) and truncated body
        let (mut s1, mut c1) = tokio::io::duplex(64);
        s1.write_all(&8u32.to_be_bytes()).await?;
        s1.write_all(&[0u8; 12]).await?;
        drop(s1);
        assert!(read_smpp_pdu(&mut c1)
            .await
            .is_err_and(|e| e.to_string().contains("invalid response PDU length")));

        let (mut s2, mut c2) = tokio::io::duplex(64);
        s2.write_all(&32u32.to_be_bytes()).await?;
        s2.write_all(&[0u8; 12]).await?;
        drop(s2);
        assert!(read_smpp_pdu(&mut c2)
            .await
            .is_err_and(|e| e.to_string().contains("read body failed")));

        // 3. SNPP validation: empty pager destination against a ready SNPP banner
        let empty_to_listener = TcpListener::bind("127.0.0.1:0").await?;
        let empty_to_port = empty_to_listener.local_addr()?.port();
        let empty_to_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = empty_to_listener.accept().await {
                let _ = stream.write_all(b"220 SNPP Ready\r\n").await;
            }
        });
        let empty_to = SnppSendRequest {
            host: "127.0.0.1".to_owned(),
            port: empty_to_port,
            use_tls: false,
            login_id: None,
            password: None,
            pager_id: "   ".to_owned(),
            message: "hi".to_owned(),
            use_multi_line_data: false,
            timeout: Duration::from_secs(2),
            custom_ca_pem: None,
            reject_unauthorized: true,
        };
        assert!(send_snpp_page(&local_policy(), &empty_to)
            .await
            .is_err_and(|e| e.to_string().contains("pager ID")));
        empty_to_srv.abort();

        // 4. Mock SNPP servers: malformed banner, short banner, message rejected, closed port
        let malformed_listener = TcpListener::bind("127.0.0.1:0").await?;
        let malformed_port = malformed_listener.local_addr()?.port();
        let malformed_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = malformed_listener.accept().await {
                let _ = stream.write_all(b"XYZ bad banner\r\n").await;
            }
        });
        let req_malformed = SnppSendRequest {
            host: "127.0.0.1".to_owned(),
            port: malformed_port,
            use_tls: false,
            login_id: None,
            password: None,
            pager_id: "12345".to_owned(),
            message: "alert".to_owned(),
            use_multi_line_data: false,
            timeout: Duration::from_secs(2),
            custom_ca_pem: None,
            reject_unauthorized: true,
        };
        assert!(send_snpp_page(&local_policy(), &req_malformed)
            .await
            .is_err_and(|e| e.to_string().contains("Malformed")));
        malformed_srv.abort();

        let short_listener = TcpListener::bind("127.0.0.1:0").await?;
        let short_port = short_listener.local_addr()?.port();
        let short_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = short_listener.accept().await {
                let _ = stream.write_all(b"2\r\n").await;
            }
        });
        let req_short = SnppSendRequest {
            port: short_port,
            ..req_malformed.clone()
        };
        assert!(send_snpp_page(&local_policy(), &req_short)
            .await
            .is_err_and(|e| e.to_string().contains("Malformed")));
        short_srv.abort();

        let rej_listener = TcpListener::bind("127.0.0.1:0").await?;
        let rej_port = rej_listener.local_addr()?.port();
        let rej_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = rej_listener.accept().await {
                let _ = stream.write_all(b"220 SNPP Ready\r\n").await;
                let mut buf = [0u8; 256];
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(b"250 Pager ID Accepted\r\n").await;
                let _ = stream.read(&mut buf).await;
                let _ = stream.write_all(b"550 Message rejected\r\n").await;
            }
        });
        let req_rej = SnppSendRequest {
            port: rej_port,
            ..req_malformed.clone()
        };
        assert!(send_snpp_page(&local_policy(), &req_rej)
            .await
            .is_err_and(|e| e.to_string().contains("rejected")));
        rej_srv.abort();

        let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
        let closed_port = closed_listener.local_addr()?.port();
        drop(closed_listener);
        let req_closed = SnppSendRequest {
            port: closed_port,
            ..req_malformed
        };
        assert!(send_snpp_page(&local_policy(), &req_closed).await.is_err());

        // A name no certificate can have, and a server that says nothing.
        let tls_listener = TcpListener::bind("127.0.0.1:0").await?;
        let tls_addr = tls_listener.local_addr()?;
        let tls_srv = tokio::spawn(async move {
            let _accepted = tls_listener.accept().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let tcp1 = TcpStream::connect(tls_addr).await?;
        assert!(wrap_tls_trusting(
            tcp1,
            "not a valid host!!",
            Duration::from_millis(200),
            "SMPP",
            None,
            true,
        )
        .await
        .is_err_and(|e| e.to_string().contains("no certificate can name")));

        let tcp2 = TcpStream::connect(tls_addr).await?;
        assert!(wrap_tls_trusting(
            tcp2,
            "[::1]",
            Duration::from_millis(50),
            "SMPP",
            Some("-----BEGIN CERTIFICATE-----\nINVALID\n-----END CERTIFICATE-----"),
            true,
        )
        .await
        .is_err());
        tls_srv.abort();

        // Malformed non-numeric banner, and EOF on read
        let nonnum_l = TcpListener::bind("127.0.0.1:0").await?;
        let nonnum_p = nonnum_l.local_addr()?.port();
        let nonnum_srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = nonnum_l.accept().await {
                let _ = s.write_all(b"ABC Malformed\r\n").await;
            }
        });
        let req_nonnum = SnppSendRequest {
            host: "127.0.0.1".to_owned(),
            port: nonnum_p,
            pager_id: "123".to_owned(),
            message: "hi".to_owned(),
            login_id: None,
            password: None,
            use_tls: false,
            use_multi_line_data: false,
            custom_ca_pem: None,
            reject_unauthorized: true,
            timeout: Duration::from_secs(2),
        };
        assert!(send_snpp_page(&local_policy(), &req_nonnum)
            .await
            .is_err_and(|e| e.to_string().contains("Malformed")));
        nonnum_srv.abort();

        let eof_l = TcpListener::bind("127.0.0.1:0").await?;
        let eof_p = eof_l.local_addr()?.port();
        let eof_srv = tokio::spawn(async move {
            if let Ok((s, _)) = eof_l.accept().await {
                drop(s);
            }
        });
        let req_eof = SnppSendRequest {
            port: eof_p,
            ..req_nonnum
        };
        assert!(send_snpp_page(&local_policy(), &req_eof).await.is_err());
        eof_srv.abort();

        Ok(())
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::{SmppBindParams, SmppCommandId};

    #[test]
    fn smpp_bind_params_redacts_password_in_debug() {
        let params = SmppBindParams {
            command_id: SmppCommandId::BindTransceiver,
            sequence_number: 1,
            system_id: "oneuptime".to_owned(),
            password: "smpp-secret-pass-21433".to_owned(),
            system_type: String::new(),
            interface_version: 0x34,
            addr_ton: 0,
            addr_npi: 0,
            address_range: String::new(),
        };
        let rendered = format!("{params:?}");
        assert!(rendered.contains("password: \"[REDACTED]\""));
        assert!(!rendered.contains("smpp-secret-pass-21433"));
    }
}
