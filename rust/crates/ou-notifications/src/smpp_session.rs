//! SMPP sessions that stay bound, one per SMPP account, and the delivery
//! receipts they carry (#15387): the Node release's `SmppConnectionPool` and
//! `SmppDlrParser`.
//!
//! An SMS sent over SMPP asks the SMSC for a delivery receipt
//! (`registered_delivery = 1`), which the SMSC sends later as a `deliver_sm` on
//! a bound session. So a session is kept bound per SMPP account - its server,
//! credentials, bind mode and TLS settings - as a transceiver (or a transmitter,
//! which asks for no receipt, when the account says so: `bindMode`), kept alive
//! with `enquire_link` every `enquireLinkIntervalMs`, and every message of the
//! account goes out on it:
//!
//! - each `deliver_sm` is answered with `deliver_sm_resp` at once, so the SMSC
//!   does not send it again, and a delivery receipt in it - the SMPP v3.4
//!   Appendix B body (`id:... stat:DELIVRD err:000`) or the
//!   `receipted_message_id` / `message_state` TLVs - is handed to the session's
//!   [`SmppReceipts`], on the account the session belongs to;
//! - the SMSC's `enquire_link` is answered, its `unbind` too (the session then
//!   closes), and any other request it sends is refused with `generic_nack`;
//! - a `submit_sm` the SMSC throttles is sent again, twice at most.
//!
//! A session that breaks is bound again by the next message. At most
//! [`MAX_POOLED_SESSIONS`] are kept; the least used goes first. As the server
//! stops, every session unbinds ([`close_all`], Node's `SmppConnectionPool.closeAll`).
//!
//! Over TLS, the SMSC's certificate must chain to the account's own CA
//! (`customCaPem`) when it names one, else to this process's roots, and is not
//! checked when the account says so (`rejectUnauthorized: false`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ou_delivery_ledger::DeliveryConfig;
use ou_http_kit::{connect_to_one_of, SsrfPolicy};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::smpp_snpp::{
    encode_pdu_frame, encode_smpp_bind_pdu, encode_smpp_enquire_link_pdu,
    encode_smpp_submit_sm_pdu, encode_smpp_unbind_pdu, read_smpp_pdu, resolve_validated_tcp_target,
    wrap_tls_trusting, SmppBindParams, SmppCommandId, SmppRawPdu, SmppSubmitSmParams,
    SMPP_INTERFACE_VERSION_34, SMPP_STATUS_ROK,
};
use crate::voice_sms::TelephonyError;

/// How often a bound session asks the SMSC whether it is there (`DEFAULT_ENQUIRE_LINK_INTERVAL_MS`).
pub const ENQUIRE_LINK_INTERVAL: Duration = Duration::from_secs(30);

/// How long a request waits for the SMSC's answer (`DEFAULT_RESPONSE_TIMEOUT_MS`).
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);

/// How long closing waits for the SMSC to answer `unbind` (`UNBIND_TIMEOUT_MS`).
const UNBIND_TIMEOUT: Duration = Duration::from_secs(2);

/// How many times a `submit_sm` is sent when the SMSC says to try again (`MAX_SUBMIT_ATTEMPTS`).
const MAX_SUBMIT_ATTEMPTS: u32 = 3;

/// How many sessions are kept bound at once (`MAX_POOLED_SESSIONS`).
pub const MAX_POOLED_SESSIONS: usize = 50;

/// `esm_class` of a delivery receipt (`SMPP_ESM_CLASS_DELIVERY_RECEIPT`).
pub const SMPP_ESM_CLASS_DELIVERY_RECEIPT: u8 = 0x04;

/// TLV `receipted_message_id`.
pub const SMPP_TLV_RECEIPTED_MESSAGE_ID: u16 = 0x001e;

/// TLV `message_payload`.
pub const SMPP_TLV_MESSAGE_PAYLOAD: u16 = 0x0424;

/// TLV `message_state`.
pub const SMPP_TLV_MESSAGE_STATE: u16 = 0x0427;

/// `ESME_RINVCMDID`: the command is not one this side takes.
const ESME_RINVCMDID: u32 = 0x0000_0003;

/// The statuses after which a `submit_sm` is sent again (`isRetryableSmppStatus`):
/// `ESME_RMSGQFUL`, `ESME_RSYSERR`, `ESME_RSUBMITFAIL`, `ESME_RTHROTTLED`.
const RETRYABLE_STATUSES: [u32; 4] = [0x0000_0014, 0x0000_0008, 0x0000_0045, 0x0000_0058];

/// `ESME_RALYBND`: the account has as many sessions as it may.
const ESME_RALYBND: u32 = 0x0000_0005;

/// The HTTP status that says the same as an SMSC's refusal: that it cannot now, or `refused`.
fn status_of_refusal(command_status: u32, refused: u16) -> u16 {
    if command_status == ESME_RALYBND || RETRYABLE_STATUSES.contains(&command_status) {
        503
    } else {
        refused
    }
}

/// A `deliver_sm` the SMSC sent (`SmppDeliverSm`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmppDeliverSm {
    pub service_type: String,
    pub source_addr: String,
    pub dest_addr: String,
    pub esm_class: u8,
    pub data_coding: u8,
    pub short_message: Vec<u8>,
    pub tlvs: HashMap<u16, Vec<u8>>,
}

/// A C-octet string from `offset`, and where the next field starts (`readCString`).
fn read_c_string(body: &[u8], offset: usize) -> (String, usize) {
    let rest = body.get(offset..).unwrap_or_default();
    match rest.iter().position(|&b| b == 0) {
        Some(end) => (
            rest.get(..end)
                .map(|text| text.iter().map(|&b| char::from(b)).collect())
                .unwrap_or_default(),
            offset + end + 1,
        ),
        None => (rest.iter().map(|&b| char::from(b)).collect(), body.len()),
    }
}

/// A `deliver_sm` body, read as SMPP v3.4 lays it out (`decodeDeliverSm`): what
/// runs short reads as empty.
pub fn decode_deliver_sm(body: &[u8]) -> SmppDeliverSm {
    let byte = |offset: &mut usize| -> u8 {
        let value = body.get(*offset).copied().unwrap_or(0);
        if *offset < body.len() {
            *offset += 1;
        }
        value
    };
    let (service_type, mut offset) = read_c_string(body, 0);
    let _source_ton = byte(&mut offset);
    let _source_npi = byte(&mut offset);
    let (source_addr, next) = read_c_string(body, offset);
    offset = next;
    let _dest_ton = byte(&mut offset);
    let _dest_npi = byte(&mut offset);
    let (dest_addr, next) = read_c_string(body, offset);
    offset = next;
    let esm_class = byte(&mut offset);
    let _protocol_id = byte(&mut offset);
    let _priority_flag = byte(&mut offset);
    let (_schedule, next) = read_c_string(body, offset);
    offset = next;
    let (_validity, next) = read_c_string(body, offset);
    offset = next;
    let _registered_delivery = byte(&mut offset);
    let _replace_if_present = byte(&mut offset);
    let data_coding = byte(&mut offset);
    let _sm_default_msg_id = byte(&mut offset);
    let sm_length = usize::from(byte(&mut offset));
    let end = (offset + sm_length).min(body.len());
    let short_message = body.get(offset..end).unwrap_or_default().to_vec();
    let tlvs = crate::smpp_snpp::decode_smpp_tlvs(body.get(end..).unwrap_or_default());
    SmppDeliverSm {
        service_type,
        source_addr,
        dest_addr,
        esm_class,
        data_coding,
        short_message,
        tlvs,
    }
}

/// A delivery receipt, read (`ParsedSmppDlr`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmppDeliveryReceipt {
    /// The message id the SMSC gave the message in its `submit_sm_resp`.
    pub message_id: String,
    /// What the SMSC says of it: `DELIVRD`, `UNDELIV`, `EXPIRED`...
    pub stat: String,
    /// The SMSC's error code, when it gave one.
    pub err: Option<String>,
    /// The SMS log's status it means: `Delivered`, `Undelivered`, `Failed`, or `Sent` while it
    /// is on its way.
    pub status: &'static str,
    /// Whether it says how the message ended.
    pub is_final: bool,
    pub raw_text: String,
}

/// The SMS log's status an SMPP `stat` means, and whether it is how the message
/// ended (`mapSmppStatToSmsStatus`).
pub fn sms_status_of_smpp_stat(stat: &str) -> (&'static str, bool) {
    match stat.trim().to_uppercase().as_str() {
        "DELIVRD" | "DELIVERED" => ("Delivered", true),
        "EXPIRED" | "UNDELIV" | "UNDELIVERABLE" | "REJECTD" | "REJECTED" => ("Undelivered", true),
        "DELETED" | "UNKNOWN" | "FAILED" => ("Failed", true),
        _ => ("Sent", false),
    }
}

/// The `stat` a `message_state` TLV names (`mapMessageStateTlv`).
fn stat_of_message_state(state: u8) -> &'static str {
    match state {
        1 => "ENROUTE",
        2 => "DELIVRD",
        3 => "EXPIRED",
        4 => "DELETED",
        5 => "UNDELIV",
        6 => "ACCEPTD",
        8 => "REJECTD",
        _ => "UNKNOWN",
    }
}

/// The value of `name:` in the receipt's text: the first word that starts with
/// it, whatever its case (`(?:^|\s)name:([^\s]+)`).
fn receipt_field(text: &str, name: &str) -> Option<String> {
    text.split_whitespace().find_map(|word| {
        let head = word.get(..name.len())?;
        head.eq_ignore_ascii_case(name)
            .then(|| {
                word.get(name.len()..)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .filter(|value| !value.is_empty())
    })
}

/// A `deliver_sm`'s delivery receipt, when it is one (`parseSmppDeliveryReceipt`):
/// by its `esm_class`, its `receipted_message_id` TLV, or an Appendix B body
/// that names both the message and its state.
pub fn parse_smpp_delivery_receipt(deliver_sm: &SmppDeliverSm) -> Option<SmppDeliveryReceipt> {
    let is_receipt_by_esm = deliver_sm.esm_class & SMPP_ESM_CLASS_DELIVERY_RECEIPT != 0;
    let payload: &[u8] = if deliver_sm.short_message.is_empty() {
        deliver_sm
            .tlvs
            .get(&SMPP_TLV_MESSAGE_PAYLOAD)
            .map_or(&[][..], Vec::as_slice)
    } else {
        &deliver_sm.short_message
    };
    let raw_text: String = if deliver_sm.data_coding == 0x08 {
        let units: Vec<u16> = payload
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        payload.iter().map(|&b| char::from(b)).collect()
    };
    let id_field = receipt_field(&raw_text, "id:");
    let stat_field = receipt_field(&raw_text, "stat:");
    let err_field = receipt_field(&raw_text, "err:");
    let tlv_message_id: String = deliver_sm
        .tlvs
        .get(&SMPP_TLV_RECEIPTED_MESSAGE_ID)
        .map(|value| {
            value
                .iter()
                .map(|&b| char::from(b))
                .collect::<String>()
                .trim_end_matches('\0')
                .trim()
                .to_string()
        })
        .unwrap_or_default();
    let tlv_stat = deliver_sm
        .tlvs
        .get(&SMPP_TLV_MESSAGE_STATE)
        .and_then(|value| value.first())
        .map(|state| stat_of_message_state(*state));
    if !is_receipt_by_esm
        && tlv_message_id.is_empty()
        && (id_field.is_none() || stat_field.is_none())
    {
        return None;
    }
    let message_id = if tlv_message_id.is_empty() {
        id_field.unwrap_or_default()
    } else {
        tlv_message_id
    };
    let stat = stat_field
        .or_else(|| tlv_stat.map(str::to_string))
        .unwrap_or_default();
    if message_id.is_empty() || stat.is_empty() {
        return None;
    }
    let (status, is_final) = sms_status_of_smpp_stat(&stat);
    Some(SmppDeliveryReceipt {
        message_id,
        stat: stat.to_uppercase(),
        err: err_field,
        status,
        is_final,
        raw_text,
    })
}

/// What a session does with each delivery receipt the SMSC sends it
/// (`handleSmppDeliveryReceipt`): moves the message's SMS log, tells its on-call
/// page, and counts how it ended for OneUptime Health > Delivery, on `account`,
/// whose session it came on.
#[async_trait]
pub trait SmppReceipts: Send + Sync + std::fmt::Debug {
    async fn receipt(&self, receipt: SmppDeliveryReceipt, account: DeliveryConfig);
}

/// How a session binds to its SMSC (`SmppBindMode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SmppBindMode {
    /// `bind_transceiver`: it sends, and takes the SMSC's delivery receipts.
    #[default]
    Transceiver,
    /// `bind_transmitter`: it sends only, and asks for no receipt.
    Transmitter,
}

impl SmppBindMode {
    /// The mode an account's `bindMode` names: `transceiver` when it names none, `None` for
    /// one that is neither (`VALID_SMPP_BIND_MODES`).
    pub fn parse(written: Option<&str>) -> Option<Self> {
        match written.map(str::trim).filter(|mode| !mode.is_empty()) {
            None | Some("transceiver") => Some(Self::Transceiver),
            Some("transmitter") => Some(Self::Transmitter),
            Some(_) => None,
        }
    }

    /// As an account's `bindMode` writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transceiver => "transceiver",
            Self::Transmitter => "transmitter",
        }
    }

    /// The bind it sends, and the answer it waits for.
    fn commands(self) -> (SmppCommandId, SmppCommandId) {
        match self {
            Self::Transceiver => (
                SmppCommandId::BindTransceiver,
                SmppCommandId::BindTransceiverResp,
            ),
            Self::Transmitter => (
                SmppCommandId::BindTransmitter,
                SmppCommandId::BindTransmitterResp,
            ),
        }
    }

    /// Whether the SMSC sends its delivery receipts on the session.
    pub fn takes_receipts(self) -> bool {
        self == Self::Transceiver
    }
}

/// An SMPP account's session, as it is opened (`SmppSessionConfig`).
#[derive(Clone)]
pub struct SmppAccount {
    pub host: String,
    pub port: u16,
    pub use_tls: bool,
    pub system_id: String,
    pub password: String,
    pub system_type: String,
    /// How the session binds (`bindMode`).
    pub bind_mode: SmppBindMode,
    /// The CA (PEM) the SMSC's TLS certificate must chain to, in place of this process's
    /// roots (`customCaPem`).
    pub custom_ca_pem: Option<String>,
    /// Whether the SMSC's TLS certificate is checked (`rejectUnauthorized`, true unless the
    /// account says otherwise).
    pub reject_unauthorized: bool,
    /// Whose account it is: a project's own, or the server's.
    pub config: DeliveryConfig,
    pub response_timeout: Duration,
    pub enquire_link_interval: Duration,
}

impl std::fmt::Debug for SmppAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmppAccount")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("use_tls", &self.use_tls)
            .field("system_id", &self.system_id)
            .field("password", &"[REDACTED]")
            .field("bind_mode", &self.bind_mode)
            .field("has_custom_ca_pem", &self.custom_ca_pem.is_some())
            .field("reject_unauthorized", &self.reject_unauthorized)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SmppAccount {
    /// The key its session is kept under: its server, credentials, bind mode and TLS
    /// settings, the password only as a hash (`buildPoolKey`).
    pub fn key(&self) -> String {
        let password = hex::encode(Sha256::digest(self.password.as_bytes()));
        let described = serde_json::json!({
            "host": self.host,
            "port": self.port,
            "useTls": self.use_tls,
            "systemId": self.system_id,
            "passwordHash": password,
            "systemType": self.system_type,
            "bindMode": self.bind_mode.as_str(),
            "customCaPem": self.custom_ca_pem.as_deref().unwrap_or_default(),
            "rejectUnauthorized": self.reject_unauthorized,
        });
        hex::encode(Sha256::digest(described.to_string().as_bytes()))
    }
}

/// A connection a session speaks on: TCP, or TLS on it.
trait SmppStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> SmppStream for T {}

type Writer = WriteHalf<Box<dyn SmppStream>>;

/// A request waiting for the SMSC's answer.
struct Pending {
    reply: oneshot::Sender<SmppRawPdu>,
}

/// What a session's tasks share.
struct Shared {
    writer: tokio::sync::Mutex<Option<Writer>>,
    pending: Mutex<HashMap<u32, Pending>>,
    sequence: AtomicU32,
    alive: AtomicBool,
    last_used: Mutex<Instant>,
    receipts: Option<Arc<dyn SmppReceipts>>,
    config: DeliveryConfig,
    response_timeout: Duration,
}

impl Shared {
    /// The next sequence number: 1 to 0x7ffffffe, then 1 again (`nextSequence`).
    fn next_sequence(&self) -> u32 {
        let mut previous = self.sequence.load(Ordering::SeqCst);
        loop {
            let next = (previous % 0x7fff_fffe) + 1;
            match self
                .sequence
                .compare_exchange(previous, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return next,
                Err(actual) => previous = actual,
            }
        }
    }

    /// Writes `pdu` to the SMSC.
    async fn write(&self, pdu: &[u8]) -> Result<(), TelephonyError> {
        let mut writer = self.writer.lock().await;
        let Some(stream) = writer.as_mut() else {
            return Err(TelephonyError::NotReached(
                "SMPP socket is not connected.".to_owned(),
            ));
        };
        stream.write_all(pdu).await.map_err(|err| {
            TelephonyError::NotReached(format!(
                "OneUptime could not write to its connection to the SMPP server ({err}). Check that the SMPP server is reachable and accepts connections."
            ))
        })
    }

    /// The session is over: what waits for an answer gets none (`destroySocket`).
    fn end(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.pending.lock().clear();
    }
}

/// A bound transceiver session to one SMPP account (`SmppSession`).
pub struct SmppSession {
    shared: Arc<Shared>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl std::fmt::Debug for SmppSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmppSession")
            .field("alive", &self.is_alive())
            .field("config", &self.shared.config)
            .finish_non_exhaustive()
    }
}

impl Drop for SmppSession {
    fn drop(&mut self) {
        for task in self.tasks.lock().drain(..) {
            task.abort();
        }
    }
}

impl SmppSession {
    /// Opens a connection to `account`'s SMSC - its address checked against
    /// `policy` - and binds it as the account says (a transceiver, or a
    /// transmitter), its receipts handed to `receipts` (`connectAndBind`).
    pub async fn bind(
        account: &SmppAccount,
        policy: &SsrfPolicy,
        receipts: Option<Arc<dyn SmppReceipts>>,
    ) -> Result<Arc<Self>, TelephonyError> {
        let timeout = account.response_timeout;
        let addresses =
            resolve_validated_tcp_target(policy, &account.host, account.port, "SMPP").await?;
        let tcp = tokio::time::timeout(timeout, connect_to_one_of(&addresses))
            .await
            .map_err(|_| {
                TelephonyError::NotReached(format!(
                    "SMPP connection to {}:{} failed (Connection timed out after {}ms).",
                    account.host,
                    account.port,
                    timeout.as_millis()
                ))
            })?
            .map_err(|err| {
                TelephonyError::NotReached(format!(
                    "SMPP connection to {}:{} failed ({err}).",
                    account.host, account.port
                ))
            })?;
        let stream: Box<dyn SmppStream> = if account.use_tls {
            Box::new(
                wrap_tls_trusting(
                    tcp,
                    &account.host,
                    timeout,
                    "SMPP",
                    account.custom_ca_pem.as_deref(),
                    account.reject_unauthorized,
                )
                .await?,
            )
        } else {
            Box::new(tcp)
        };
        let (reader, writer) = tokio::io::split(stream);
        let shared = Arc::new(Shared {
            writer: tokio::sync::Mutex::new(Some(writer)),
            pending: Mutex::new(HashMap::new()),
            sequence: AtomicU32::new(0),
            alive: AtomicBool::new(true),
            last_used: Mutex::new(Instant::now()),
            receipts,
            config: account.config,
            response_timeout: timeout,
        });
        let session = Arc::new(Self {
            shared: Arc::clone(&shared),
            tasks: Mutex::new(Vec::new()),
        });
        session
            .tasks
            .lock()
            .push(tokio::spawn(read_frames(reader, Arc::clone(&shared))));

        let sequence = shared.next_sequence();
        let (bind_command, bind_answer) = account.bind_mode.commands();
        let bind = encode_smpp_bind_pdu(&SmppBindParams {
            command_id: bind_command,
            sequence_number: sequence,
            system_id: account.system_id.clone(),
            password: account.password.clone(),
            system_type: account.system_type.clone(),
            interface_version: SMPP_INTERFACE_VERSION_34,
            addr_ton: 0,
            addr_npi: 0,
            address_range: String::new(),
        });
        let answer = match session.request(sequence, &bind).await {
            Ok(answer) => answer,
            // Whatever became of the sign-in, no message went out.
            Err(TelephonyError::Transport(why)) => {
                session.shared.end();
                return Err(TelephonyError::NotReached(why));
            }
            Err(err) => {
                session.shared.end();
                return Err(err);
            }
        };
        if answer.command_id != bind_answer as u32 || answer.command_status != SMPP_STATUS_ROK {
            session.shared.end();
            return Err(TelephonyError::Provider {
                provider: "Smpp".to_owned(),
                status_code: status_of_refusal(answer.command_status, 401),
                message: format!(
                    "SMPP bind failed: {}.",
                    describe_smpp_status(answer.command_status)
                ),
            });
        }
        session.tasks.lock().push(tokio::spawn(keep_alive(
            Arc::downgrade(&session),
            account.enquire_link_interval.max(Duration::from_secs(1)),
        )));
        Ok(session)
    }

    /// Bound, and its connection open (`isAlive`).
    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }

    /// When a message last went out on it.
    fn last_used(&self) -> Instant {
        *self.shared.last_used.lock()
    }

    /// Sends `pdu`, numbered `sequence`, and waits for the SMSC's answer to it
    /// (`sendAndAwait`).
    async fn request(&self, sequence: u32, pdu: &[u8]) -> Result<SmppRawPdu, TelephonyError> {
        let (reply, answer) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .insert(sequence, Pending { reply });
        // A connection that ended before the request was waited for answers nothing.
        if !self.is_alive() {
            self.shared.pending.lock().remove(&sequence);
            return Err(TelephonyError::NotReached(
                "SMPP TCP connection closed.".to_owned(),
            ));
        }
        if let Err(err) = self.shared.write(pdu).await {
            self.shared.pending.lock().remove(&sequence);
            return Err(err);
        }
        let timeout = self.shared.response_timeout;
        match tokio::time::timeout(timeout, answer).await {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(_)) => Err(TelephonyError::Transport(
                "SMPP TCP connection closed.".to_owned(),
            )),
            Err(_) => {
                self.shared.pending.lock().remove(&sequence);
                Err(TelephonyError::Transport(format!(
                    "SMPP request timed out after {}ms (seq {sequence}).",
                    timeout.as_millis()
                )))
            }
        }
    }

    /// Asks the SMSC whether it is there (`sendEnquireLink`).
    pub async fn enquire_link(&self) -> Result<(), TelephonyError> {
        let sequence = self.shared.next_sequence();
        self.request(sequence, &encode_smpp_enquire_link_pdu(sequence))
            .await
            .map(|_| ())
    }

    /// Sends one `submit_sm`, again when the SMSC says to try again, twice at
    /// most; the message id the SMSC gave it (`submitSm`).
    pub async fn submit_sm(
        &self,
        params: &SmppSubmitSmParams,
    ) -> Result<Option<String>, TelephonyError> {
        let mut attempt: u32 = 1;
        loop {
            if !self.is_alive() {
                return Err(TelephonyError::NotReached(
                    "SMPP session is not bound.".to_owned(),
                ));
            }
            let sequence = self.shared.next_sequence();
            let pdu = encode_smpp_submit_sm_pdu(&SmppSubmitSmParams {
                sequence_number: sequence,
                ..params.clone()
            });
            let answer = self.request(sequence, &pdu).await?;
            *self.shared.last_used.lock() = Instant::now();
            if answer.command_id == SmppCommandId::SubmitSmResp as u32
                && answer.command_status == SMPP_STATUS_ROK
            {
                return Ok(crate::smpp_snpp::decode_submit_sm_resp_message_id(
                    &answer.body,
                ));
            }
            let rejected = TelephonyError::Provider {
                provider: "Smpp".to_owned(),
                status_code: status_of_refusal(answer.command_status, 400),
                message: format!(
                    "SMPP submit_sm rejected: {}.",
                    describe_smpp_status(answer.command_status)
                ),
            };
            if RETRYABLE_STATUSES.contains(&answer.command_status) && attempt < MAX_SUBMIT_ATTEMPTS
            {
                let wait = Duration::from_millis((200u64 << (attempt - 1)).min(2_000));
                tokio::time::sleep(wait).await;
                attempt += 1;
                continue;
            }
            return Err(rejected);
        }
    }

    /// Unbinds, waiting a moment for the SMSC's answer, and closes (`close`).
    pub async fn close(&self) {
        if self.is_alive() {
            let sequence = self.shared.next_sequence();
            let _ = tokio::time::timeout(
                UNBIND_TIMEOUT,
                self.request(sequence, &encode_smpp_unbind_pdu(sequence)),
            )
            .await;
        }
        self.shared.end();
        if let Some(mut writer) = self.shared.writer.lock().await.take() {
            let _ = writer.shutdown().await;
        }
        for task in self.tasks.lock().drain(..) {
            task.abort();
        }
    }
}

/// What a status code means, as Node's `describeSmppStatus` says it.
pub fn describe_smpp_status(status: u32) -> String {
    let named = match status {
        0x0000_0000 => "ESME_ROK (No Error)",
        0x0000_0001 => "ESME_RINVMSGLEN (Message Length is invalid)",
        0x0000_0002 => "ESME_RINVCMDLEN (Command Length is invalid)",
        0x0000_0003 => "ESME_RINVCMDID (Invalid Command ID)",
        0x0000_0004 => "ESME_RINVBNDSTS (Incorrect BIND Status for given command)",
        0x0000_0005 => "ESME_RALYBND (ESME Already in Bound State)",
        0x0000_0008 => "ESME_RSYSERR (SMSC System Error)",
        0x0000_000a => "ESME_RINVSRCADR (Invalid Source Address)",
        0x0000_000b => "ESME_RINVDSTADR (Invalid Destination Address)",
        0x0000_000d => "ESME_RBINDFAIL (Bind Failed)",
        0x0000_000e => "ESME_RINVPASWD (Invalid Password)",
        0x0000_000f => "ESME_RINVSYSID (Invalid System ID)",
        0x0000_0014 => "ESME_RMSGQFUL (Message Queue Full)",
        0x0000_0045 => "ESME_RSUBMITFAIL (submit_sm or submit_multi failed)",
        0x0000_0058 => "ESME_RTHROTTLED (Throttling Error — Rate Limit Exceeded)",
        _ => "",
    };
    if named.is_empty() {
        format!("SMPP error 0x{status:08x}")
    } else {
        named.to_string()
    }
}

/// Reads what the SMSC sends, frame by frame, until the connection ends
/// (`handleIncomingData`, `dispatchFrame`).
async fn read_frames(mut reader: ReadHalf<Box<dyn SmppStream>>, shared: Arc<Shared>) {
    loop {
        let Ok(frame) = read_smpp_pdu(&mut reader).await else {
            break;
        };
        let command_id = frame.command_id;
        if command_id == SmppCommandId::EnquireLink as u32 {
            let _ = shared
                .write(&encode_pdu_frame(
                    SmppCommandId::EnquireLinkResp as u32,
                    SMPP_STATUS_ROK,
                    frame.sequence_number,
                    &[],
                ))
                .await;
            continue;
        }
        if command_id == SmppCommandId::DeliverSm as u32 {
            // Answered at once, as SMPP v3.4 asks, so the SMSC does not send it again.
            let _ = shared
                .write(&encode_pdu_frame(
                    SmppCommandId::DeliverSmResp as u32,
                    SMPP_STATUS_ROK,
                    frame.sequence_number,
                    &[0x00],
                ))
                .await;
            if let (Some(receipts), Some(receipt)) = (
                shared.receipts.clone(),
                parse_smpp_delivery_receipt(&decode_deliver_sm(&frame.body)),
            ) {
                let config = shared.config;
                tokio::spawn(async move {
                    receipts.receipt(receipt, config).await;
                });
            }
            continue;
        }
        if command_id == SmppCommandId::Unbind as u32 {
            let _ = shared
                .write(&encode_pdu_frame(
                    SmppCommandId::UnbindResp as u32,
                    SMPP_STATUS_ROK,
                    frame.sequence_number,
                    &[],
                ))
                .await;
            break;
        }
        // An answer to what this side asked.
        let waiting = shared.pending.lock().remove(&frame.sequence_number);
        if let Some(waiting) = waiting {
            let _ = waiting.reply.send(frame);
            continue;
        }
        // A request of the SMSC's this side does not take.
        if command_id & 0x8000_0000 == 0 {
            let _ = shared
                .write(&encode_pdu_frame(
                    SmppCommandId::GenericNack as u32,
                    ESME_RINVCMDID,
                    frame.sequence_number,
                    &[],
                ))
                .await;
        }
    }
    shared.end();
}

/// Asks the SMSC every `interval` whether it is there, and ends the session
/// when it does not answer (`startEnquireLinkLoop`).
async fn keep_alive(session: std::sync::Weak<SmppSession>, interval: Duration) {
    loop {
        tokio::time::sleep(interval).await;
        let Some(session) = session.upgrade() else {
            return;
        };
        if !session.is_alive() {
            return;
        }
        if session.enquire_link().await.is_err() {
            session.shared.end();
            return;
        }
    }
}

/// One slot of the pool: the session of one account, bound once at a time.
type Slot = Arc<tokio::sync::Mutex<Option<Arc<SmppSession>>>>;

/// The sessions kept bound, by account (`SmppConnectionPool.sessions`).
fn pool() -> &'static Mutex<HashMap<String, Slot>> {
    static POOL: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The bound session of `account`: the one kept, while it is alive, else a new
/// one; the least used is let go when [`MAX_POOLED_SESSIONS`] are kept
/// (`SmppConnectionPool.acquire`).
pub async fn acquire(
    account: &SmppAccount,
    policy: &SsrfPolicy,
    receipts: Option<Arc<dyn SmppReceipts>>,
) -> Result<Arc<SmppSession>, TelephonyError> {
    let key = account.key();
    let (slot, evicted) = {
        let mut sessions = pool().lock();
        let mut evicted: Option<Slot> = None;
        if !sessions.contains_key(&key) && sessions.len() >= MAX_POOLED_SESSIONS {
            let oldest = sessions
                .iter()
                .filter_map(|(key, slot)| {
                    let session = slot.try_lock().ok()?.clone()?;
                    Some((key.clone(), session.last_used()))
                })
                .min_by_key(|(_, last_used)| *last_used)
                .map(|(key, _)| key);
            if let Some(oldest) = oldest {
                evicted = sessions.remove(&oldest);
            }
        }
        let slot = Arc::clone(sessions.entry(key).or_default());
        (slot, evicted)
    };
    if let Some(evicted) = evicted {
        if let Some(session) = evicted.lock().await.take() {
            session.close().await;
        }
    }
    let mut kept = slot.lock().await;
    if let Some(session) = kept.as_ref().filter(|session| session.is_alive()) {
        *session.shared.last_used.lock() = Instant::now();
        return Ok(Arc::clone(session));
    }
    if let Some(stale) = kept.take() {
        stale.close().await;
    }
    let session = SmppSession::bind(account, policy, receipts).await?;
    *kept = Some(Arc::clone(&session));
    Ok(session)
}

/// How many sessions are kept bound (`getActiveSessionCount`).
#[cfg(any(test, feature = "testkit"))]
pub fn active_session_count() -> usize {
    pool()
        .lock()
        .values()
        .filter(|slot| {
            slot.try_lock()
                .ok()
                .is_some_and(|session| session.as_ref().is_some_and(|s| s.is_alive()))
        })
        .count()
}

/// Unbinds and lets go of every session kept (`closeAll`).
pub async fn close_all() {
    let slots: Vec<Slot> = pool().lock().drain().map(|(_, slot)| slot).collect();
    for slot in slots {
        if let Some(session) = slot.lock().await.take() {
            session.close().await;
        }
    }
}

#[cfg(test)]
mod tests;
