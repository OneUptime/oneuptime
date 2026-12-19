//! SMPP sessions and their delivery receipts, as Node's tests held them
//! (`SmppConnectionPool.test.ts`, `SmppDlrParser.test.ts`): a fake SMSC on
//! 127.0.0.1 binds a transceiver, takes messages, throttles one, sends
//! delivery receipts and requests of its own, and each test looks at what the
//! SMSC was sent and what the session's receipts were handed.

use super::*;
use crate::smpp_snpp::{decode_smpp_pdu, SMPP_HEADER_LENGTH};
use ou_http_kit::AllowlistEntry;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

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
}
