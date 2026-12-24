//! SMPP sessions and their delivery receipts, as Node's tests held them
//! (`SmppConnectionPool.test.ts`, `SmppDlrParser.test.ts`): a fake SMSC on
//! 127.0.0.1 binds a transceiver, takes messages, throttles one, sends
//! delivery receipts and requests of its own, and each test looks at what the
//! SMSC was sent and what the session's receipts were handed.

use super::*;
use crate::smpp_snpp::{decode_smpp_pdu, SMPP_HEADER_LENGTH};
use ou_http_kit::AllowlistEntry;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// A `deliver_sm` body: an Appendix B receipt in its short message, and `tlvs`.
fn deliver_sm_body(esm_class: u8, data_coding: u8, text: &[u8], tlvs: &[(u16, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(0); // service_type
    body.extend_from_slice(&[1, 1]);
    body.extend_from_slice(b"15552223333\0");
    body.extend_from_slice(&[5, 0]);
    body.extend_from_slice(b"OneUptime\0");
    body.push(esm_class);
    body.push(0); // protocol_id
    body.push(0); // priority_flag
    body.push(0); // schedule_delivery_time
    body.push(0); // validity_period
    body.push(0); // registered_delivery
    body.push(0); // replace_if_present_flag
    body.push(data_coding);
    body.push(0); // sm_default_msg_id
    body.push(u8::try_from(text.len()).unwrap_or(0));
    body.extend_from_slice(text);
    for (tag, value) in tlvs {
        body.extend_from_slice(&tag.to_be_bytes());
        body.extend_from_slice(&u16::try_from(value.len()).unwrap_or(0).to_be_bytes());
        body.extend_from_slice(value);
    }
    body
}

#[test]
fn an_appendix_b_receipt_is_read_with_its_message_state_and_error() {
    let body = deliver_sm_body(
        SMPP_ESM_CLASS_DELIVERY_RECEIPT,
        0,
        b"id:MSG-1 sub:001 dlvrd:001 submit date:2612181010 done date:2612181011 stat:DELIVRD err:000 text:Alert",
        &[],
    );
    let deliver_sm = decode_deliver_sm(&body);
    assert_eq!(deliver_sm.source_addr, "15552223333");
    assert_eq!(deliver_sm.dest_addr, "OneUptime");
    let receipt = parse_smpp_delivery_receipt(&deliver_sm);
    assert_eq!(
        receipt.as_ref().map(|r| (
            r.message_id.as_str(),
            r.stat.as_str(),
            r.err.as_deref(),
            r.status,
            r.is_final
        )),
        Some(("MSG-1", "DELIVRD", Some("000"), "Delivered", true))
    );
    let undelivered = parse_smpp_delivery_receipt(&decode_deliver_sm(&deliver_sm_body(
        SMPP_ESM_CLASS_DELIVERY_RECEIPT,
        0,
        b"ID:MSG-2 STAT:undeliv ERR:005",
        &[],
    )));
    assert_eq!(
        undelivered.map(|r| (r.message_id, r.stat, r.err, r.status)),
        Some((
            "MSG-2".to_string(),
            "UNDELIV".to_string(),
            Some("005".to_string()),
            "Undelivered"
        ))
    );
}

#[test]
fn a_receipt_in_tlvs_alone_is_read_too() {
    let receipt = parse_smpp_delivery_receipt(&decode_deliver_sm(&deliver_sm_body(
        0,
        0,
        b"",
        &[
            (SMPP_TLV_RECEIPTED_MESSAGE_ID, b"MSG-3\0"),
            (SMPP_TLV_MESSAGE_STATE, &[8]),
        ],
    )));
    assert_eq!(
        receipt.map(|r| (r.message_id, r.stat, r.status, r.is_final)),
        Some((
            "MSG-3".to_string(),
            "REJECTD".to_string(),
            "Undelivered",
            true
        ))
    );
    // On its way: the log stays Sent.
    let on_its_way = parse_smpp_delivery_receipt(&decode_deliver_sm(&deliver_sm_body(
        0,
        0,
        b"",
        &[
            (SMPP_TLV_RECEIPTED_MESSAGE_ID, b"MSG-4"),
            (SMPP_TLV_MESSAGE_STATE, &[1]),
        ],
    )));
    assert_eq!(
        on_its_way.map(|r| (r.status, r.is_final)),
        Some(("Sent", false))
    );
}

#[test]
fn a_ucs2_receipt_and_one_in_message_payload_are_read() {
    let text: Vec<u8> = "id:MSG-5 stat:EXPIRED"
        .encode_utf16()
        .flat_map(u16::to_be_bytes)
        .collect();
    let receipt = parse_smpp_delivery_receipt(&decode_deliver_sm(&deliver_sm_body(
        SMPP_ESM_CLASS_DELIVERY_RECEIPT,
        0x08,
        &text,
        &[],
    )));
    assert_eq!(
        receipt.map(|r| (r.message_id, r.status)),
        Some(("MSG-5".to_string(), "Undelivered"))
    );
    let in_payload = parse_smpp_delivery_receipt(&decode_deliver_sm(&deliver_sm_body(
        SMPP_ESM_CLASS_DELIVERY_RECEIPT,
        0,
        b"",
        &[(SMPP_TLV_MESSAGE_PAYLOAD, b"id:MSG-6 stat:DELETED")],
    )));
    assert_eq!(
        in_payload.map(|r| (r.message_id, r.status)),
        Some(("MSG-6".to_string(), "Failed"))
    );
}

#[test]
fn a_message_from_a_phone_is_no_receipt() {
    assert_eq!(
        parse_smpp_delivery_receipt(&decode_deliver_sm(&deliver_sm_body(
            0,
            0,
            b"Thanks, on my way",
            &[],
        ))),
        None
    );
    // A receipt by its esm_class that names no message says nothing.
    assert_eq!(
        parse_smpp_delivery_receipt(&decode_deliver_sm(&deliver_sm_body(
            SMPP_ESM_CLASS_DELIVERY_RECEIPT,
            0,
            b"stat:DELIVRD",
            &[],
        ))),
        None
    );
    // A body cut short reads as empty, never panics.
    assert_eq!(decode_deliver_sm(&[0, 1]).short_message, Vec::<u8>::new());
}

#[test]
fn each_smpp_state_is_the_sms_log_s_status() {
    for (stat, status, is_final) in [
        ("DELIVRD", "Delivered", true),
        ("delivered", "Delivered", true),
        ("EXPIRED", "Undelivered", true),
        ("UNDELIV", "Undelivered", true),
        ("REJECTD", "Undelivered", true),
        ("DELETED", "Failed", true),
        ("UNKNOWN", "Failed", true),
        ("ACCEPTD", "Sent", false),
        ("ENROUTE", "Sent", false),
        ("whatever", "Sent", false),
    ] {
        assert_eq!(sms_status_of_smpp_stat(stat), (status, is_final), "{stat}");
    }
}

// ---------------------------------------------------------------------------
// A session against a fake SMSC
// ---------------------------------------------------------------------------

/// What the fake SMSC was sent.
#[derive(Debug, Default)]
struct SmscLog {
    binds: usize,
    /// (command id, sequence, status) of each PDU it read.
    read: Vec<(u32, u32, u32)>,
}

fn pdu(command_id: u32, status: u32, sequence: u32, body: &[u8]) -> Vec<u8> {
    crate::smpp_snpp::encode_pdu_frame(command_id, status, sequence, body)
}

async fn read_pdu(stream: &mut TcpStream) -> Option<SmppRawPdu> {
    let mut header = [0u8; SMPP_HEADER_LENGTH];
    stream.read_exact(&mut header).await.ok()?;
    let length = usize::try_from(u32::from_be_bytes([
        header[0], header[1], header[2], header[3],
    ]))
    .ok()?;
    let mut full = header.to_vec();
    if length > SMPP_HEADER_LENGTH {
        let mut body = vec![0u8; length - SMPP_HEADER_LENGTH];
        stream.read_exact(&mut body).await.ok()?;
        full.extend_from_slice(&body);
    }
    decode_smpp_pdu(&full).ok()
}

/// A fake SMSC: binds every transceiver, throttles the first `submit_sm` it is
/// sent, takes the others as `MSG-<n>`, and after each it takes sends a
/// delivery receipt for it, an `enquire_link` and a request it makes up; an
/// `unbind` it answers. Its port, and what it was sent.
async fn fake_smsc() -> Result<(u16, Arc<Mutex<SmscLog>>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let log: Arc<Mutex<SmscLog>> = Arc::new(Mutex::new(SmscLog::default()));
    let kept = Arc::clone(&log);
    tokio::spawn(async move {
        let mut taken: u32 = 0;
        let mut throttled = false;
        while let Ok((mut stream, _)) = listener.accept().await {
            let log = Arc::clone(&kept);
            while let Some(frame) = read_pdu(&mut stream).await {
                log.lock().read.push((
                    frame.command_id,
                    frame.sequence_number,
                    frame.command_status,
                ));
                let answer = if frame.command_id == SmppCommandId::BindTransceiver as u32 {
                    log.lock().binds += 1;
                    pdu(
                        SmppCommandId::BindTransceiverResp as u32,
                        0,
                        frame.sequence_number,
                        b"fake-smsc\0",
                    )
                } else if frame.command_id == SmppCommandId::SubmitSm as u32 {
                    if !throttled {
                        throttled = true;
                        pdu(
                            SmppCommandId::SubmitSmResp as u32,
                            0x58,
                            frame.sequence_number,
                            b"\0",
                        )
                    } else {
                        taken += 1;
                        let id = format!("MSG-{taken}");
                        let _ = stream
                            .write_all(&pdu(
                                SmppCommandId::SubmitSmResp as u32,
                                0,
                                frame.sequence_number,
                                format!("{id}\0").as_bytes(),
                            ))
                            .await;
                        let text = format!("id:{id} sub:001 dlvrd:001 stat:DELIVRD err:000 text:x");
                        let receipt = deliver_sm_body(
                            SMPP_ESM_CLASS_DELIVERY_RECEIPT,
                            0,
                            text.as_bytes(),
                            &[],
                        );
                        let mut more =
                            pdu(SmppCommandId::DeliverSm as u32, 0, 9_000 + taken, &receipt);
                        more.extend(pdu(
                            SmppCommandId::EnquireLink as u32,
                            0,
                            9_100 + taken,
                            &[],
                        ));
                        // A request no SMSC sends: a query_sm.
                        more.extend(pdu(0x0000_0003, 0, 9_200 + taken, &[]));
                        more
                    }
                } else if frame.command_id == SmppCommandId::EnquireLink as u32 {
                    pdu(
                        SmppCommandId::EnquireLinkResp as u32,
                        0,
                        frame.sequence_number,
                        &[],
                    )
                } else if frame.command_id == SmppCommandId::Unbind as u32 {
                    let _ = stream
                        .write_all(&pdu(
                            SmppCommandId::UnbindResp as u32,
                            0,
                            frame.sequence_number,
                            &[],
                        ))
                        .await;
                    break;
                } else {
                    continue;
                };
                if stream.write_all(&answer).await.is_err() {
                    break;
                }
            }
        }
    });
    Ok((port, log))
}

/// The receipts a session was handed, and on whose account.
#[derive(Debug, Default)]
struct Kept(Mutex<Vec<(SmppDeliveryReceipt, DeliveryConfig)>>);

#[async_trait]
impl SmppReceipts for Kept {
    async fn receipt(&self, receipt: SmppDeliveryReceipt, account: DeliveryConfig) {
        self.0.lock().push((receipt, account));
    }
}

fn account(port: u16, system_id: &str) -> SmppAccount {
    SmppAccount {
        host: "127.0.0.1".to_string(),
        port,
        use_tls: false,
        system_id: system_id.to_string(),
        password: "secret".to_string(),
        system_type: String::new(),
        bind_mode: SmppBindMode::Transceiver,
        custom_ca_pem: None,
        reject_unauthorized: true,
        config: DeliveryConfig::Project,
        response_timeout: Duration::from_secs(5),
        enquire_link_interval: Duration::from_secs(30),
    }
}

fn loopback() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

fn message() -> SmppSubmitSmParams {
    SmppSubmitSmParams {
        sequence_number: 0,
        service_type: String::new(),
        source_addr_ton: 5,
        source_addr_npi: 0,
        source_addr: "OneUptime".to_string(),
        dest_addr_ton: 1,
        dest_addr_npi: 1,
        dest_addr: "15552223333".to_string(),
        esm_class: 0,
        protocol_id: 0,
        priority_flag: 0,
        registered_delivery: 1,
        data_coding: 0,
        short_message: b"Incident #12 declared".to_vec(),
        tlvs: Vec::new(),
    }
}

async fn until(what: impl Fn() -> bool) -> TestResult {
    for _ in 0..100 {
        if what() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err("it never happened".into())
}

/// One session per account, bound once: a throttled message is sent again, each message
/// the SMSC takes gets its id, each receipt is answered at once and handed to the
/// session's receipts on the account's owner, and the SMSC's own requests are answered -
/// `enquire_link` with its answer, one this side does not take with `generic_nack`.
#[tokio::test]
async fn a_session_stays_bound_and_hands_on_each_receipt_it_is_sent() -> TestResult {
    let (port, smsc) = fake_smsc().await?;
    let receipts = Arc::new(Kept::default());
    let account = account(port, "esme-receipts");

    let first = acquire(
        &account,
        &loopback(),
        Some(Arc::clone(&receipts) as Arc<dyn SmppReceipts>),
    )
    .await?;
    let id = first.submit_sm(&message()).await?;
    assert_eq!(id.as_deref(), Some("MSG-1"));
    // The same session for the next message: one bind.
    let second = acquire(
        &account,
        &loopback(),
        Some(Arc::clone(&receipts) as Arc<dyn SmppReceipts>),
    )
    .await?;
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(
        second.submit_sm(&message()).await?.as_deref(),
        Some("MSG-2")
    );

    until(|| receipts.0.lock().len() == 2).await?;
    let handed: Vec<(String, &'static str, DeliveryConfig)> = receipts
        .0
        .lock()
        .iter()
        .map(|(receipt, config)| (receipt.message_id.clone(), receipt.status, *config))
        .collect();
    assert_eq!(
        handed,
        vec![
            ("MSG-1".to_string(), "Delivered", DeliveryConfig::Project),
            ("MSG-2".to_string(), "Delivered", DeliveryConfig::Project),
        ]
    );
    until(|| {
        smsc.lock()
            .read
            .iter()
            .filter(|(command, _, _)| *command == SmppCommandId::GenericNack as u32)
            .count()
            == 2
    })
    .await?;
    let read = smsc.lock().read.clone();
    assert_eq!(smsc.lock().binds, 1);
    // Throttled once, then taken: three submit_sm for two messages.
    let submits = read
        .iter()
        .filter(|(command, _, _)| *command == SmppCommandId::SubmitSm as u32)
        .count();
    assert_eq!(submits, 3);
    for sequence in [9_001, 9_002] {
        assert!(
            read.contains(&(SmppCommandId::DeliverSmResp as u32, sequence, 0)),
            "{read:?}"
        );
    }
    for sequence in [9_101, 9_102] {
        assert!(
            read.contains(&(SmppCommandId::EnquireLinkResp as u32, sequence, 0)),
            "{read:?}"
        );
    }
    assert!(read.contains(&(SmppCommandId::GenericNack as u32, 9_201, ESME_RINVCMDID)));

    // Closed with an unbind; the next message binds again.
    close_all().await;
    assert!(!first.is_alive());
    assert!(read
        .iter()
        .all(|(command, _, _)| *command != SmppCommandId::Unbind as u32));
    until(|| {
        smsc.lock()
            .read
            .iter()
            .any(|(command, _, _)| *command == SmppCommandId::Unbind as u32)
    })
    .await?;
    let again = acquire(
        &account,
        &loopback(),
        Some(receipts as Arc<dyn SmppReceipts>),
    )
    .await?;
    assert!(again.is_alive());
    until(|| smsc.lock().binds == 2).await?;
    again.close().await;
    Ok(())
}

/// An SMSC that refuses the bind: the account's message fails with what it said, and no
/// session is kept.
#[tokio::test]
async fn a_refused_bind_says_why() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            if let Some(frame) = read_pdu(&mut stream).await {
                let _ = stream
                    .write_all(&pdu(
                        SmppCommandId::BindTransceiverResp as u32,
                        0x0e,
                        frame.sequence_number,
                        b"\0",
                    ))
                    .await;
            }
        }
    });
    let refused = acquire(&account(port, "esme-refused"), &loopback(), None).await;
    let message = refused.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(
        message.contains("SMPP bind failed: ESME_RINVPASWD (Invalid Password)."),
        "{message}"
    );
    Ok(())
}

#[test]
fn an_account_s_key_is_its_server_and_credentials() {
    let one = account(2775, "esme");
    let mut other = account(2775, "esme");
    assert_eq!(one.key(), other.key());
    other.password = "another".to_string();
    assert_ne!(one.key(), other.key());
    // The password is never in the key.
    assert!(!one.key().contains("secret"));
    // Whose account it is does not make another session.
    other.password = "secret".to_string();
    other.config = DeliveryConfig::Server;
    assert_eq!(one.key(), other.key());
    // Nor do its timings, which Node's `buildPoolKey` left out.
    other.response_timeout = Duration::from_secs(1);
    other.enquire_link_interval = Duration::from_secs(5);
    assert_eq!(one.key(), other.key());
    // Its system type, bind mode and TLS trust each make a session of its own.
    let differing = [
        SmppAccount {
            system_type: "OU".to_string(),
            ..account(2775, "esme")
        },
        SmppAccount {
            bind_mode: SmppBindMode::Transmitter,
            ..account(2775, "esme")
        },
        SmppAccount {
            custom_ca_pem: Some("-----BEGIN CERTIFICATE-----".to_string()),
            ..account(2775, "esme")
        },
        SmppAccount {
            reject_unauthorized: false,
            ..account(2775, "esme")
        },
    ];
    for differs in differing {
        assert_ne!(one.key(), differs.key(), "{differs:?}");
    }
}

// ---------------------------------------------------------------------------
// Bind mode, TLS and an account's own timings (#15515)
// ---------------------------------------------------------------------------

/// A fake SMSC that binds whatever bind it is sent, answers it with its answer,
/// takes every `submit_sm` as `MSG-<n>`, answers `enquire_link` and `unbind`, and
/// keeps what it read. On `stream`, whatever its transport.
async fn serve_smsc<S>(mut stream: S, log: Arc<Mutex<SmscLog>>, taken: Arc<AtomicU32>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    while let Some(frame) = read_any_pdu(&mut stream).await {
        log.lock().read.push((
            frame.command_id,
            frame.sequence_number,
            frame.command_status,
        ));
        let answer = match frame.command_id {
            id if id == SmppCommandId::BindTransmitter as u32
                || id == SmppCommandId::BindTransceiver as u32 =>
            {
                log.lock().binds += 1;
                pdu(id | 0x8000_0000, 0, frame.sequence_number, b"fake-smsc\0")
            }
            id if id == SmppCommandId::SubmitSm as u32 => {
                let n = taken.fetch_add(1, Ordering::SeqCst) + 1;
                pdu(
                    SmppCommandId::SubmitSmResp as u32,
                    0,
                    frame.sequence_number,
                    format!("MSG-{n}\0").as_bytes(),
                )
            }
            id if id == SmppCommandId::EnquireLink as u32 => pdu(
                SmppCommandId::EnquireLinkResp as u32,
                0,
                frame.sequence_number,
                &[],
            ),
            id if id == SmppCommandId::Unbind as u32 => {
                let _ = stream
                    .write_all(&pdu(
                        SmppCommandId::UnbindResp as u32,
                        0,
                        frame.sequence_number,
                        &[],
                    ))
                    .await;
                break;
            }
            _ => continue,
        };
        if stream.write_all(&answer).await.is_err() {
            break;
        }
    }
}

async fn read_any_pdu<S: tokio::io::AsyncRead + Unpin>(stream: &mut S) -> Option<SmppRawPdu> {
    let mut header = [0u8; SMPP_HEADER_LENGTH];
    stream.read_exact(&mut header).await.ok()?;
    let length = usize::try_from(u32::from_be_bytes([
        header[0], header[1], header[2], header[3],
    ]))
    .ok()?;
    let mut full = header.to_vec();
    if length > SMPP_HEADER_LENGTH {
        let mut body = vec![0u8; length - SMPP_HEADER_LENGTH];
        stream.read_exact(&mut body).await.ok()?;
        full.extend_from_slice(&body);
    }
    decode_smpp_pdu(&full).ok()
}

/// A fake SMSC on TCP, or on TLS with `tls`: its port, and what it read.
async fn any_smsc(
    tls: Option<Arc<rustls::ServerConfig>>,
) -> Result<(u16, Arc<Mutex<SmscLog>>), std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let log: Arc<Mutex<SmscLog>> = Arc::new(Mutex::new(SmscLog::default()));
    let kept = Arc::clone(&log);
    let taken = Arc::new(AtomicU32::new(0));
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (log, taken) = (Arc::clone(&kept), Arc::clone(&taken));
            match &tls {
                Some(config) => {
                    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::clone(config));
                    tokio::spawn(async move {
                        if let Ok(stream) = acceptor.accept(tcp).await {
                            serve_smsc(stream, log, taken).await;
                        }
                    });
                }
                None => {
                    tokio::spawn(serve_smsc(tcp, log, taken));
                }
            }
        }
    });
    Ok((port, log))
}

fn commands_read(log: &Arc<Mutex<SmscLog>>) -> Vec<u32> {
    log.lock()
        .read
        .iter()
        .map(|(command, _, _)| *command)
        .collect()
}

/// A transmitter account binds with `bind_transmitter` and is kept apart from a transceiver
/// session of the same credentials: its own key.
#[tokio::test]
async fn a_transmitter_account_binds_as_a_transmitter() -> TestResult {
    let (port, smsc) = any_smsc(None).await?;
    let transmitter = SmppAccount {
        bind_mode: SmppBindMode::Transmitter,
        ..account(port, "esme-transmitter")
    };
    assert_ne!(
        transmitter.key(),
        account(port, "esme-transmitter").key(),
        "a bind mode of its own is a session of its own"
    );
    let session = acquire(&transmitter, &loopback(), None).await?;
    assert_eq!(
        session.submit_sm(&message()).await?.as_deref(),
        Some("MSG-1")
    );
    assert_eq!(
        commands_read(&smsc)[..2],
        [
            SmppCommandId::BindTransmitter as u32,
            SmppCommandId::SubmitSm as u32
        ]
    );
    session.close().await;
    assert_eq!(SmppBindMode::parse(None), Some(SmppBindMode::Transceiver));
    assert_eq!(
        SmppBindMode::parse(Some(" transmitter ")),
        Some(SmppBindMode::Transmitter)
    );
    assert_eq!(SmppBindMode::parse(Some("receiver")), None);
    Ok(())
}

/// Over TLS, an SMSC whose certificate a private CA signed is reached when the account trusts
/// that CA (`customCaPem`), refused when it does not, and reached unchecked when the account
/// says not to check (`rejectUnauthorized: false`).
#[tokio::test]
async fn an_smsc_over_tls_is_trusted_by_the_accounts_own_ca() -> TestResult {
    let ca = ou_http_kit::testing::TestCa::new("SMSC private CA")?;
    let (port, smsc) = any_smsc(Some(Arc::new(ca.server_config(&["127.0.0.1"])?))).await?;
    let over_tls = |system_id: &str| SmppAccount {
        use_tls: true,
        ..account(port, system_id)
    };

    let untrusted = acquire(&over_tls("esme-untrusted"), &loopback(), None).await;
    let refusal = untrusted
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(refusal.contains("TLS handshake failed"), "{refusal}");

    let trusting = SmppAccount {
        custom_ca_pem: Some(ca.pem()),
        ..over_tls("esme-trusting")
    };
    let session = acquire(&trusting, &loopback(), None).await?;
    assert_eq!(
        session.submit_sm(&message()).await?.as_deref(),
        Some("MSG-1")
    );
    session.close().await;

    let unchecked = SmppAccount {
        reject_unauthorized: false,
        ..over_tls("esme-unchecked")
    };
    assert_ne!(unchecked.key(), over_tls("esme-unchecked").key());
    let session = acquire(&unchecked, &loopback(), None).await?;
    assert!(session.is_alive());
    session.close().await;
    until(|| smsc.lock().binds == 2).await?;
    Ok(())
}

/// The account's own timings: it asks the SMSC whether it is there as often as it says, and
/// gives up on an SMSC that does not answer after its response timeout.
#[tokio::test]
async fn an_account_s_own_enquire_link_interval_and_response_timeout_are_kept() -> TestResult {
    let (port, smsc) = any_smsc(None).await?;
    let quick = SmppAccount {
        enquire_link_interval: Duration::from_secs(1),
        ..account(port, "esme-quick")
    };
    let session = acquire(&quick, &loopback(), None).await?;
    until(|| commands_read(&smsc).contains(&(SmppCommandId::EnquireLink as u32)))
        .await
        .map_err(|_| "no enquire_link within the account's interval")?;
    session.close().await;

    // An SMSC that takes the connection and never answers the bind.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let silent_port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let impatient = SmppAccount {
        response_timeout: Duration::from_millis(300),
        ..account(silent_port, "esme-impatient")
    };
    let started = Instant::now();
    let refused = acquire(&impatient, &loopback(), None).await;
    let said = refused.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(said.contains("timed out after 300ms"), "{said}");
    assert!(started.elapsed() < Duration::from_secs(5));
    Ok(())
}

/// An SMSC on a private network is reached as Node's `SmppConnectionPool` reached it
/// (`allowPrivateNetworkTargets: true`): only where the instance allows private webhook targets
/// (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`, `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`), which the SMPP
/// sender's policy is built from; loopback and the cloud metadata address stay refused, unless
/// the allowlist names them exactly.
#[tokio::test]
async fn a_private_smsc_is_reached_where_the_instance_allows_private_targets() -> TestResult {
    use crate::custom_channel::webhook_ssrf_policy;
    use crate::smpp_snpp::resolve_validated_tcp_target;

    let installation = |pairs: &[(&str, &str)]| {
        webhook_ssrf_policy(&ou_config::EnvSource::from_pairs(pairs.iter().copied()))
    };
    let strict = installation(&[]);
    let private = installation(&[("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true")]);
    let listed = installation(&[("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "10.20.30.40")]);

    let refused = resolve_validated_tcp_target(&strict, "10.20.30.40", 2775, "SMPP").await;
    let said = refused.err().map(|err| err.to_string()).unwrap_or_default();
    assert_eq!(
        said,
        "SMPP server points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST."
    );
    for allowing in [&private, &listed] {
        let reached = resolve_validated_tcp_target(allowing, "10.20.30.40", 2775, "SMPP").await?;
        assert_eq!(reached, ["10.20.30.40:2775".parse()?]);
    }
    let unique_local = resolve_validated_tcp_target(&private, "[fd00::7]", 2775, "SMPP").await?;
    assert_eq!(unique_local, ["[fd00::7]:2775".parse()?]);
    for forbidden in ["127.0.0.1", "169.254.169.254", "[::1]", "0.0.0.0"] {
        let refused = resolve_validated_tcp_target(&private, forbidden, 2775, "SMPP").await;
        assert!(refused.is_err(), "{forbidden} was reached");
    }
    Ok(())
}

#[tokio::test]
async fn smpp_session_debug_status_names_receipt_states_and_closed_errors() -> TestResult {
    for code in [
        0x0000_0000_u32,
        0x0000_0001,
        0x0000_0002,
        0x0000_0003,
        0x0000_0004,
        0x0000_0005,
        0x0000_0008,
        0x0000_000a,
        0x0000_000b,
        0x0000_000d,
        0x0000_000e,
        0x0000_000f,
        0x0000_0014,
        0x0000_0045,
        0x0000_0058,
        0x0000_00ff,
    ] {
        assert!(!describe_smpp_status(code).is_empty());
    }

    for state_byte in [2_u8, 3, 4, 5, 6, 8, 99] {
        let name = stat_of_message_state(state_byte);
        assert!(!name.is_empty());
    }

    // SmppAccount Debug redacts password
    let acc = account(2775, "esme-debug");
    let dbg = format!("{acc:?}");
    assert!(dbg.contains("SmppAccount"));
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("secret-pass"));

    // Connect refused against closed loopback port
    let dead = TcpListener::bind("127.0.0.1:0").await?;
    let dead_port = dead.local_addr()?.port();
    drop(dead);
    let dead_acc = account(dead_port, "esme-dead");
    let err = acquire(&dead_acc, &loopback(), None).await;
    assert!(err.is_err());

    // Bind against a real mock SMSC, exercise SmppSession::fmt, last_used, close, and post-close send error!
    let (port, _log) = fake_smsc().await?;
    let live_acc = account(port, "esme-close-test");
    let session = SmppSession::bind(&live_acc, &loopback(), None).await?;
    let sdbg = format!("{session:?}");
    assert!(sdbg.contains("SmppSession"));
    let _ = session.last_used();
    session.close().await;
    let after_close = session
        .submit_sm(&SmppSubmitSmParams {
            sequence_number: 1,
            service_type: String::new(),
            source_addr: "OneUptime".to_owned(),
            dest_addr: "+15551234567".to_owned(),
            source_addr_ton: 0,
            source_addr_npi: 0,
            dest_addr_ton: 1,
            dest_addr_npi: 1,
            protocol_id: 0,
            priority_flag: 0,
            registered_delivery: 0,
            data_coding: 0,
            esm_class: 0,
            short_message: b"after close".to_vec(),
            tlvs: Vec::new(),
        })
        .await;
    assert!(after_close.is_err());

    // Server-initiated Unbind frame triggers UnbindResp and cleanly terminates reader loop
    let unbind_listener = TcpListener::bind("127.0.0.1:0").await?;
    let unbind_port = unbind_listener.local_addr()?.port();
    let got_unbind_resp = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let got_c = Arc::clone(&got_unbind_resp);
    let unbind_srv = tokio::spawn(async move {
        if let Ok((mut stream, _)) = unbind_listener.accept().await {
            if let Some(frame) = read_pdu(&mut stream).await {
                let _ = stream
                    .write_all(&encode_pdu_frame(
                        SmppCommandId::BindTransceiverResp as u32,
                        SMPP_STATUS_ROK,
                        frame.sequence_number,
                        b"fake-smsc\0",
                    ))
                    .await;
                // Now send a server-initiated Unbind
                let _ = stream
                    .write_all(&encode_pdu_frame(
                        SmppCommandId::Unbind as u32,
                        SMPP_STATUS_ROK,
                        77,
                        &[],
                    ))
                    .await;
                if let Some(resp) = read_pdu(&mut stream).await {
                    if resp.command_id == SmppCommandId::UnbindResp as u32
                        && resp.sequence_number == 77
                    {
                        got_c.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
        }
    });
    let unbind_acc = account(unbind_port, "esme-server-unbind");
    let unbind_session = SmppSession::bind(&unbind_acc, &loopback(), None).await?;
    for _ in 0..40 {
        if !unbind_session.is_alive() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let _ = unbind_srv.await;
    assert!(got_unbind_resp.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!unbind_session.is_alive());

    // Pool eviction when exceeding MAX_POOLED_SESSIONS + stale replacement (multi-client fake SMSC)
    let multi_listener = TcpListener::bind("127.0.0.1:0").await?;
    let multi_port = multi_listener.local_addr()?.port();
    let multi_srv = tokio::spawn(async move {
        while let Ok((mut stream, _)) = multi_listener.accept().await {
            tokio::spawn(async move {
                while let Some(frame) = read_pdu(&mut stream).await {
                    let resp_cmd = if frame.command_id == SmppCommandId::BindTransceiver as u32 {
                        SmppCommandId::BindTransceiverResp as u32
                    } else if frame.command_id == SmppCommandId::Unbind as u32 {
                        let _ = stream
                            .write_all(&encode_pdu_frame(
                                SmppCommandId::UnbindResp as u32,
                                SMPP_STATUS_ROK,
                                frame.sequence_number,
                                &[],
                            ))
                            .await;
                        break;
                    } else {
                        SmppCommandId::EnquireLinkResp as u32
                    };
                    let body: &[u8] = if resp_cmd == SmppCommandId::BindTransceiverResp as u32 {
                        b"multi-smsc\0"
                    } else {
                        &[]
                    };
                    let _ = stream
                        .write_all(&encode_pdu_frame(
                            resp_cmd,
                            SMPP_STATUS_ROK,
                            frame.sequence_number,
                            body,
                        ))
                        .await;
                }
            });
        }
    });
    close_all().await;
    let mut keep_sessions = Vec::new();
    for i in 0..=MAX_POOLED_SESSIONS {
        let acc_i = account(multi_port, &format!("esme-pool-evict-{i}"));
        let s = acquire(&acc_i, &loopback(), None).await?;
        keep_sessions.push((acc_i, s));
    }
    assert!(active_session_count() <= MAX_POOLED_SESSIONS);
    // Mark last session dead so acquire replaces stale slot
    if let Some((last_acc, last_s)) = keep_sessions.last() {
        last_s.shared.end();
        let fresh = acquire(last_acc, &loopback(), None).await?;
        assert!(fresh.is_alive());
    }
    close_all().await;
    multi_srv.abort();

    Ok(())
}
