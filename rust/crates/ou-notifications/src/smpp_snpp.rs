//! Pure-Rust SMPP v3.4 (binary PDU) and RFC 1861 SNPP (text paging protocol)
//! transports matching Node's `Providers/Smpp/*` and `Providers/Snpp/*`.
//!
//! Both protocols validate target host and resolved IPs against an [`SsrfPolicy`]
//! before opening any TCP/TLS connection, never echo raw internal banners in
//! error messages, and support TLS via `tokio-rustls`.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use ou_http_kit::{is_forbidden_hostname, SsrfPolicy, TrustRoots};
use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::voice_sms::TelephonyError;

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
#[derive(Debug, Clone)]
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

fn encode_pdu_frame(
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

/// Encodes an SMS payload using default SMSC alphabet (`data_coding = 0x00`) for
/// printable ASCII or UTF-16BE UCS-2 (`data_coding = 0x08`) when Unicode characters
/// are present.
pub fn encode_smpp_message_body(message: &str) -> (u8, Vec<u8>) {
    if message.is_ascii() {
        (0x00, message.as_bytes().to_vec())
    } else {
        let mut ucs2 = Vec::with_capacity(message.len() * 2);
        for unit in message.encode_utf16() {
            ucs2.extend_from_slice(&unit.to_be_bytes());
        }
        (0x08, ucs2)
    }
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

/// Parameters for sending an SMS over SMPP v3.4.
#[derive(Clone)]
pub struct SmppSendRequest {
    pub host: String,
    pub port: u16,
    pub use_tls: bool,
    pub system_id: String,
    pub password: String,
    pub system_type: String,
    pub source_addr: String,
    pub dest_addr: String,
    pub message: String,
    pub timeout: Duration,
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
            .finish()
    }
}

async fn read_smpp_pdu<S: AsyncRead + Unpin>(stream: &mut S) -> Result<SmppRawPdu, TelephonyError> {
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

fn smpp_ton_and_addr(raw: &str) -> (u8, u8, String) {
    let trimmed = raw.trim();
    if let Some(digits) = trimmed.strip_prefix('+') {
        (0x01, 0x01, digits.to_owned()) // International TON, E.164 NPI
    } else if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        (0x00, 0x01, trimmed.to_owned())
    } else {
        (0x05, 0x00, trimmed.to_owned()) // Alphanumeric sender ID
    }
}

async fn run_smpp_exchange<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    req: &SmppSendRequest,
) -> Result<Option<String>, TelephonyError> {
    let bind_pdu = encode_smpp_bind_pdu(&SmppBindParams {
        command_id: SmppCommandId::BindTransceiver,
        sequence_number: 1,
        system_id: req.system_id.clone(),
        password: req.password.clone(),
        system_type: req.system_type.clone(),
        interface_version: SMPP_INTERFACE_VERSION_34,
        addr_ton: 0,
        addr_npi: 0,
        address_range: String::new(),
    });
    stream
        .write_all(&bind_pdu)
        .await
        .map_err(|e| TelephonyError::Transport(format!("SMPP bind write failed: {e}")))?;
    let bind_resp = read_smpp_pdu(stream).await?;
    if bind_resp.command_id != SmppCommandId::BindTransceiverResp as u32
        && bind_resp.command_id != SmppCommandId::BindTransmitterResp as u32
    {
        return Err(TelephonyError::Provider {
            provider: "Smpp".to_owned(),
            status_code: 502,
            message: format!(
                "SMPP unexpected bind response 0x{:08x}",
                bind_resp.command_id
            ),
        });
    }
    if bind_resp.command_status != SMPP_STATUS_ROK {
        return Err(TelephonyError::Provider {
            provider: "Smpp".to_owned(),
            status_code: 401,
            message: format!(
                "SMPP bind rejected (status 0x{:08x})",
                bind_resp.command_status
            ),
        });
    }

    let (src_ton, src_npi, src_addr) = smpp_ton_and_addr(&req.source_addr);
    let (dst_ton, dst_npi, dst_addr) = smpp_ton_and_addr(&req.dest_addr);
    let (data_coding, short_message) = encode_smpp_message_body(&req.message);
    let submit_pdu = encode_smpp_submit_sm_pdu(&SmppSubmitSmParams {
        sequence_number: 2,
        service_type: String::new(),
        source_addr_ton: src_ton,
        source_addr_npi: src_npi,
        source_addr: src_addr,
        dest_addr_ton: dst_ton,
        dest_addr_npi: dst_npi,
        dest_addr: dst_addr,
        esm_class: 0,
        protocol_id: 0,
        priority_flag: 0,
        registered_delivery: 1,
        data_coding,
        short_message,
        tlvs: Vec::new(),
    });
    stream
        .write_all(&submit_pdu)
        .await
        .map_err(|e| TelephonyError::Transport(format!("SMPP submit_sm write failed: {e}")))?;
    let submit_resp = read_smpp_pdu(stream).await?;
    if submit_resp.command_id != SmppCommandId::SubmitSmResp as u32 {
        return Err(TelephonyError::Provider {
            provider: "Smpp".to_owned(),
            status_code: 502,
            message: format!(
                "SMPP unexpected submit_sm response 0x{:08x}",
                submit_resp.command_id
            ),
        });
    }
    if submit_resp.command_status != SMPP_STATUS_ROK {
        return Err(TelephonyError::Provider {
            provider: "Smpp".to_owned(),
            status_code: 400,
            message: format!(
                "SMPP submit_sm rejected (status 0x{:08x})",
                submit_resp.command_status
            ),
        });
    }
    let message_id = decode_submit_sm_resp_message_id(&submit_resp.body);

    // Best-effort graceful unbind.
    let _ = stream.write_all(&encode_smpp_unbind_pdu(3)).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), read_smpp_pdu(stream)).await;
    Ok(message_id)
}

/// Sends a single SMS over SMPP v3.4 (`bind_transceiver` -> `submit_sm` -> `unbind`).
pub async fn send_smpp_sms(
    policy: &SsrfPolicy,
    req: &SmppSendRequest,
) -> Result<Option<String>, TelephonyError> {
    if req.system_id.trim().is_empty() || req.password.is_empty() {
        return Err(TelephonyError::Validation(
            "SMPP requires System ID and Password.".to_owned(),
        ));
    }
    let addr =
        resolve_validated_tcp_target(policy, &req.host, req.port, req.use_tls, "SMPP").await?;
    let tcp = tokio::time::timeout(req.timeout, TcpStream::connect(addr))
        .await
        .map_err(|_| TelephonyError::Transport("SMPP connection timed out".to_owned()))?
        .map_err(|e| TelephonyError::Transport(format!("SMPP connect failed: {e}")))?;

    if req.use_tls {
        let mut tls_stream = wrap_tls(tcp, &req.host, req.timeout, "SMPP").await?;
        tokio::time::timeout(req.timeout, run_smpp_exchange(&mut tls_stream, req))
            .await
            .map_err(|_| TelephonyError::Transport("SMPP exchange timed out".to_owned()))?
    } else {
        let mut tcp = tcp;
        tokio::time::timeout(req.timeout, run_smpp_exchange(&mut tcp, req))
            .await
            .map_err(|_| TelephonyError::Transport("SMPP exchange timed out".to_owned()))?
    }
}

// ============================================================================
// 2. SNPP (RFC 1861) Text Paging Client (`Providers/Snpp/SnppClient.ts`)
// ============================================================================

/// Default RFC 1861 SNPP port (`444`).
pub const DEFAULT_SNPP_PORT: u16 = 444;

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
    let cleaned = message.replace('\0', "");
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
    pub timeout: Duration,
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
            .finish()
    }
}

async fn read_snpp_reply<S: AsyncRead + Unpin>(
    reader: &mut BufReader<S>,
) -> Result<SnppResponse, TelephonyError> {
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .await
        .map_err(|e| TelephonyError::Transport(format!("SNPP read failed: {e}")))?;
    if n == 0 {
        return Err(TelephonyError::Transport(
            "SNPP: Server closed connection unexpectedly.".to_owned(),
        ));
    }
    parse_snpp_response_line(&line)
}

async fn run_snpp_dialogue<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    req: &SnppSendRequest,
) -> Result<SnppResponse, TelephonyError> {
    let mut reader = BufReader::new(stream);
    let greeting = read_snpp_reply(&mut reader).await?;
    if greeting.code != 220 {
        return Err(TelephonyError::Provider {
            provider: "Snpp".to_owned(),
            status_code: greeting.code,
            message: format!("SNPP gateway rejected connection ({})", greeting.code),
        });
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
        let resp = read_snpp_reply(&mut reader).await?;
        if resp.code != 250 {
            return Err(TelephonyError::Provider {
                provider: "Snpp".to_owned(),
                status_code: resp.code,
                message: format!("SNPP login failed ({})", resp.code),
            });
        }
    }

    let pager = sanitize_snpp_single_line(&req.pager_id);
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
    let page_resp = read_snpp_reply(&mut reader).await?;
    if page_resp.code != 250 {
        return Err(TelephonyError::Provider {
            provider: "Snpp".to_owned(),
            status_code: page_resp.code,
            message: format!("SNPP PAGE rejected ({})", page_resp.code),
        });
    }

    if req.use_multi_line_data || req.message.contains('\n') || req.message.contains('\r') {
        reader
            .get_mut()
            .write_all(b"DATA\r\n")
            .await
            .map_err(|e| TelephonyError::Transport(format!("SNPP DATA failed: {e}")))?;
        let data_start = read_snpp_reply(&mut reader).await?;
        if data_start.code != 354 {
            return Err(TelephonyError::Provider {
                provider: "Snpp".to_owned(),
                status_code: data_start.code,
                message: format!("SNPP DATA rejected ({})", data_start.code),
            });
        }
        let block = encode_snpp_data_block(&req.message);
        reader
            .get_mut()
            .write_all(block.as_bytes())
            .await
            .map_err(|e| TelephonyError::Transport(format!("SNPP DATA body failed: {e}")))?;
    } else {
        let single = sanitize_snpp_single_line(&req.message);
        reader
            .get_mut()
            .write_all(format!("MESS {single}\r\n").as_bytes())
            .await
            .map_err(|e| TelephonyError::Transport(format!("SNPP MESS failed: {e}")))?;
    }
    let msg_resp = read_snpp_reply(&mut reader).await?;
    if msg_resp.code != 250 {
        return Err(TelephonyError::Provider {
            provider: "Snpp".to_owned(),
            status_code: msg_resp.code,
            message: format!("SNPP message rejected ({})", msg_resp.code),
        });
    }

    reader
        .get_mut()
        .write_all(b"SEND\r\n")
        .await
        .map_err(|e| TelephonyError::Transport(format!("SNPP SEND failed: {e}")))?;
    let send_resp = read_snpp_reply(&mut reader).await?;
    if send_resp.code != 250 {
        return Err(TelephonyError::Provider {
            provider: "Snpp".to_owned(),
            status_code: send_resp.code,
            message: format!("SNPP SEND rejected ({})", send_resp.code),
        });
    }

    let _ = reader.get_mut().write_all(b"QUIT\r\n").await;
    let _ = tokio::time::timeout(Duration::from_secs(2), read_snpp_reply(&mut reader)).await;
    Ok(send_resp)
}

/// Sends a page via RFC 1861 SNPP over SSRF-validated TCP or TLS.
pub async fn send_snpp_page(
    policy: &SsrfPolicy,
    req: &SnppSendRequest,
) -> Result<SnppResponse, TelephonyError> {
    let addr =
        resolve_validated_tcp_target(policy, &req.host, req.port, req.use_tls, "SNPP").await?;
    let tcp = tokio::time::timeout(req.timeout, TcpStream::connect(addr))
        .await
        .map_err(|_| TelephonyError::Transport("SNPP connection timed out".to_owned()))?
        .map_err(|e| TelephonyError::Transport(format!("SNPP connect failed: {e}")))?;

    if req.use_tls {
        let tls_stream = wrap_tls(tcp, &req.host, req.timeout, "SNPP").await?;
        tokio::time::timeout(req.timeout, run_snpp_dialogue(tls_stream, req))
            .await
            .map_err(|_| TelephonyError::Transport("SNPP dialogue timed out".to_owned()))?
    } else {
        tokio::time::timeout(req.timeout, run_snpp_dialogue(tcp, req))
            .await
            .map_err(|_| TelephonyError::Transport("SNPP dialogue timed out".to_owned()))?
    }
}

// ============================================================================
// Shared SSRF-Validated TCP/TLS Helpers
// ============================================================================

async fn resolve_validated_tcp_target(
    policy: &SsrfPolicy,
    host: &str,
    port: u16,
    use_tls: bool,
    label: &str,
) -> Result<SocketAddr, TelephonyError> {
    let bare = host
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host.trim());
    if bare.is_empty() {
        return Err(TelephonyError::Validation(format!(
            "{label}: host is required."
        )));
    }
    let host_allowlisted = policy.allowlist.iter().any(|e| e.matches_host(bare));
    if is_forbidden_hostname(bare) && !host_allowlisted {
        return Err(TelephonyError::Validation(format!(
            "{label} host blocked by SSRF policy: forbidden host '{bare}'"
        )));
    }
    let resolved_ips: Vec<IpAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        vec![ip]
    } else {
        let mut ips = Vec::new();
        let addrs = tokio::net::lookup_host((bare, port)).await.map_err(|e| {
            TelephonyError::Validation(format!("{label}: failed to resolve host '{bare}': {e}"))
        })?;
        for addr in addrs {
            if !ips.contains(&addr.ip()) {
                ips.push(addr.ip());
            }
        }
        ips
    };
    let scheme = if use_tls { "https" } else { "http" };
    let synthetic_url = if bare.contains(':') {
        format!("{scheme}://[{bare}]:{port}/")
    } else {
        format!("{scheme}://{bare}:{port}/")
    };
    policy
        .validate_url_and_ips(&synthetic_url, &resolved_ips)
        .map_err(|e| {
            TelephonyError::Validation(format!("{label} target blocked by SSRF policy: {e}"))
        })?;
    let first_ip = resolved_ips.first().copied().ok_or_else(|| {
        TelephonyError::Validation(format!("{label}: no IP addresses resolved for '{bare}'"))
    })?;
    Ok(SocketAddr::new(first_ip, port))
}

async fn wrap_tls(
    tcp: TcpStream,
    host: &str,
    timeout: Duration,
    label: &str,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, TelephonyError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| TelephonyError::Transport(format!("{label}: TLS config failed: {e}")))?
        .with_root_certificates(TrustRoots::of_process().store())
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let server_name = ServerName::try_from(host.to_owned()).map_err(|e| {
        TelephonyError::Validation(format!("{label}: invalid TLS server name '{host}': {e}"))
    })?;
    tokio::time::timeout(timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| TelephonyError::Transport(format!("{label}: TLS handshake timed out")))?
        .map_err(|e| TelephonyError::Transport(format!("{label}: TLS handshake failed: {e}")))
}
