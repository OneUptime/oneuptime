//! The app and the SIP voice gateway the image runs (`ou-sip-gateway`, #15276)
//! still speak one contract: a call the app places through a project's SIP
//! Voice Gateway settings, with the app's own client, reaches the PBX through
//! the gateway (with the project's PBX, credentials and caller ID), and the
//! outcome the gateway signs comes back to the app's own status callback
//! route, which marks the call a success and takes the keypad's 1 as the
//! acknowledgement of the on-call page. The gateway's OPTIONS check answers
//! the app's test, and a request signed with another secret is refused. And
//! a call the gateway answers runs the app's Incoming Call Policy, in the
//! gateway's steps.
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::router_support::{keyed_router, RecordedAnswers, TestResult};
use crate::telephony_support::{call_status, page_status, seed_page};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::on_call_answers::{OnCallKeypadAnswers, OnCallKeypadAnswersRelay};
use ou_notifications::router::alt_callbacks::project_call_sms_config_to_alternative_config;
use ou_notifications::router::{
    AltProviderCallbackSecrets, NewCallLog, NotificationDataStore, NotificationRouterState,
    PgNotificationDataStore, ProjectCallSmsConfigRecord,
};
use ou_notifications::voice_sms::OutgoingMessage;
use ou_notifications::{AlternativeTelephonyDispatcher, TelephonyError, TelephonyProviderKind};
use ou_sip_gateway::inbound::{SipInboundServer, SipInboundServerConfig, SipInboundTransportMode};
use ou_sip_gateway::rtp::{encode_rfc4733_event_packet, Rfc4733Event};
use ou_sip_gateway::sdp::parse_sdp_answer;
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sign_gateway_body;
use ou_sip_gateway::sip_message::{
    parse_sip_message, serialize_sip_request, serialize_sip_response, SipMessage,
};
use ou_sip_gateway::transport::SipEndpointConfig;
use ou_sip_gateway::tts::{TtsBackendKind, TtsEngine, TtsEngineConfig, TtsPreference};
use ou_sip_gateway::webhook::Patience;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::net::{TcpListener, UdpSocket};
use uuid::Uuid;

const SECRET: &str = "sip-contract-gateway-secret";
const TOKEN: &str = "sip-contract-callback-token";
const REALM: &str = "pbx.contract.local";
const NONCE: &str = "contract-nonce";

fn reply(
    msg: &SipMessage,
    code: u16,
    reason: &str,
    to: &str,
    extra: &[(&str, &str)],
    body: Option<&str>,
) -> Vec<u8> {
    let mut headers: Vec<(&str, &str)> = vec![
        ("Via", msg.header("via").unwrap_or_default()),
        ("From", msg.header("from").unwrap_or_default()),
        ("To", to),
        ("Call-ID", msg.header("call-id").unwrap_or_default()),
        ("CSeq", msg.header("cseq").unwrap_or_default()),
    ];
    headers.extend_from_slice(extra);
    serialize_sip_response(code, reason, &headers, body)
}

/// What the PBX saw of the call.
#[derive(Debug, Default, Clone)]
struct PbxLog {
    invites: Vec<(String, String, bool)>,
    options: usize,
    bye: bool,
}

/// A PBX on loopback that challenges the INVITE, answers it, and presses 1
/// (RFC 4733) once the alert is heard.
async fn pbx() -> Result<(u16, Arc<Mutex<PbxLog>>), Box<dyn std::error::Error>> {
    let sip = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    let rtp = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    let port = sip.local_addr()?.port();
    let rtp_port = rtp.local_addr()?.port();
    let log = Arc::new(Mutex::new(PbxLog::default()));
    let gateway_rtp: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));

    let rtp_gateway = Arc::clone(&gateway_rtp);
    tokio::spawn(async move {
        let mut buf = vec![0_u8; 2048];
        let mut heard = 0;
        while let Ok(Ok(_)) =
            tokio::time::timeout(Duration::from_secs(60), rtp.recv_from(&mut buf)).await
        {
            heard += 1;
            let target = rtp_gateway.lock().ok().and_then(|addr| *addr);
            if let (3, Some(target)) = (heard, target) {
                if let Ok(press) = encode_rfc4733_event_packet(&Rfc4733Event {
                    payload_type: 101,
                    digit: "1",
                    end_of_event: true,
                    volume: None,
                    duration: None,
                    sequence_number: 1,
                    timestamp: 8000,
                    ssrc: 0x0bad_cafe,
                }) {
                    let _ = rtp.send_to(&press, target).await;
                }
            }
        }
    });

    let sip_log = Arc::clone(&log);
    tokio::spawn(async move {
        let mut buf = vec![0_u8; 65_536];
        while let Ok(Ok((len, from))) =
            tokio::time::timeout(Duration::from_secs(60), sip.recv_from(&mut buf)).await
        {
            let Ok(msg) = parse_sip_message(&buf[..len]) else {
                continue;
            };
            let to = msg.header("to").unwrap_or_default().to_string();
            let answer = match msg.method.as_deref() {
                Some("OPTIONS") => {
                    if let Ok(mut log) = sip_log.lock() {
                        log.options += 1;
                    }
                    reply(&msg, 200, "OK", &format!("{to};tag=opt"), &[], None)
                }
                Some("INVITE") => {
                    let auth = msg.header("authorization").map(str::to_string);
                    let authorized = auth.as_deref().is_some_and(|auth| {
                        auth.contains("username=\"trunk\"")
                            && auth.contains(&format!("realm=\"{REALM}\""))
                    });
                    if let Ok(mut log) = sip_log.lock() {
                        log.invites.push((
                            msg.request_uri.clone().unwrap_or_default(),
                            msg.header("from").unwrap_or_default().to_string(),
                            authorized,
                        ));
                    }
                    if auth.is_none() {
                        let challenge =
                            format!("Digest realm=\"{REALM}\", nonce=\"{NONCE}\", qop=\"auth\"");
                        reply(
                            &msg,
                            401,
                            "Unauthorized",
                            &format!("{to};tag=chal"),
                            &[("WWW-Authenticate", &challenge)],
                            None,
                        )
                    } else {
                        if let Ok(offer) = parse_sdp_answer(&msg.body) {
                            if let Ok(mut target) = gateway_rtp.lock() {
                                *target = format!("{}:{}", offer.remote_ip, offer.remote_rtp_port)
                                    .parse()
                                    .ok();
                            }
                        }
                        let sdp = format!(
                            "v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio {rtp_port} RTP/AVP 0 101\r\na=rtpmap:101 telephone-event/8000\r\n"
                        );
                        reply(
                            &msg,
                            200,
                            "OK",
                            &format!("{to};tag=answered"),
                            &[("Content-Type", "application/sdp")],
                            Some(&sdp),
                        )
                    }
                }
                Some("BYE") => {
                    if let Ok(mut log) = sip_log.lock() {
                        log.bye = true;
                    }
                    reply(&msg, 200, "OK", &to, &[], None)
                }
                _ => continue,
            };
            let _ = sip.send_to(&answer, from).await;
        }
    });
    Ok((port, log))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_pg_a_call_through_the_rust_gateway_is_answered_and_its_keypad_1_acknowledges_the_page(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "sip-contract-enc-key-0123456789ab".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let (project, user, timeline) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    seed_page(&pool, project, user, timeline).await?;

    // The app's notification routes, served as the gateway reaches them. The incidents domain
    // answers the keys of a page.
    let domain = Arc::new(RecordedAnswers {
        acknowledges: true,
        ..RecordedAnswers::default()
    });
    let keypad_answers = OnCallKeypadAnswersRelay::default();
    assert!(keypad_answers.fill(Arc::clone(&domain) as Arc<dyn OnCallKeypadAnswers>));
    let state = Arc::new(
        NotificationRouterState {
            keypad_answers,
            alt_callback_secrets: AltProviderCallbackSecrets {
                sip_gateway_secrets: vec![SECRET.to_owned()],
                ..AltProviderCallbackSecrets::default()
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );
    let domain = RecordedAnswers::acknowledging(&state.keypad_answers);
    let app = Router::new().nest("/notification", keyed_router(Arc::clone(&state)));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let app_url = format!("http://{}", listener.local_addr()?);
    let app_task = tokio::spawn(axum::serve(listener, app).into_future());

    let store = PgNotificationDataStore::new(pool.clone(), Arc::clone(&service));
    let call_log = store
        .create_call_log(&NewCallLog {
            project_id: Some(project.to_string()),
            to_number: "+15551112222".to_owned(),
            call_data: json!({ "message": "Disk full on db-1" }),
            status: "Calling".to_owned(),
            status_callback_token: Some(TOKEN.to_owned()),
            user_on_call_log_timeline_id: Some(timeline.to_string()),
            ..NewCallLog::default()
        })
        .await?;
    let call_log_id = Uuid::try_parse(&call_log)?;

    // The gateway, as the image runs it, and the PBX it calls through.
    let (pbx_port, pbx_log) = pbx().await?;
    let gateway = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some(SECRET.to_string()),
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..GatewayServerConfig::default()
    });
    let gateway_url = format!("http://127.0.0.1:{}", gateway.start().await?);

    // The project's SIP Voice Gateway settings, read as the worker reads them.
    let record = ProjectCallSmsConfigRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project.to_string(),
        provider_type: Some("SipVoiceGateway".to_owned()),
        provider_config: Some(json!({
            "gatewayUrl": gateway_url,
            "fromNumber": "+15550000000",
            "sipPbxHost": "127.0.0.1",
            "sipPbxPort": pbx_port,
            "sipTransport": "udp",
            "sipDomain": REALM,
            "sipUsername": "trunk",
        })),
        provider_secrets: Some(
            json!({ "gatewaySecret": SECRET, "sipPassword": "trunk-pass" }).to_string(),
        ),
        ..ProjectCallSmsConfigRecord::default()
    };
    let cfg = project_call_sms_config_to_alternative_config(&record)
        .ok_or("no provider config")?
        .for_message(OutgoingMessage {
            is_call: true,
            public_url: &app_url,
            log: Some((call_log.clone(), TOKEN)),
            ..OutgoingMessage::default()
        });
    assert_eq!(cfg.kind, TelephonyProviderKind::SipVoiceGateway);

    let mut policy = SsrfPolicy::default();
    policy.allowlist.extend(AllowlistEntry::parse("127.0.0.1"));
    let dispatcher = AlternativeTelephonyDispatcher::new().with_ssrf_policy(policy);

    let placed = dispatcher
        .dispatch(
            &cfg,
            "+15551112222",
            "Disk full on db-1. Press 1 to acknowledge.",
            true,
        )
        .await?;
    assert_eq!(placed.provider, TelephonyProviderKind::SipVoiceGateway);
    assert_eq!(placed.status_code, 202);
    assert_eq!(placed.external_id.as_deref(), Some(call_log.as_str()));

    // The outcome reaches the app: the call is a success, and 1 acknowledged the page.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let message = loop {
        let (call, message) = call_status(&pool, call_log_id).await?;
        let asked = domain.asked.lock().clone();
        if call.as_deref() == Some("Success") && asked == [("acknowledge", timeline)] {
            break message.unwrap_or_default();
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the outcome never reached the app: call {call:?}, page {asked:?}"
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(message.contains("DTMF 1"), "{message}");
    assert_eq!(*domain.asked.lock(), [("acknowledge", timeline)]);

    let seen = pbx_log
        .lock()
        .map(|log| log.clone())
        .map_err(|_| "poisoned")?;
    assert_eq!(seen.invites.len(), 2, "{seen:?}");
    for (uri, from, _) in &seen.invites {
        assert_eq!(uri, &format!("sip:+15551112222@{REALM}"));
        assert!(
            from.starts_with(&format!("<sip:+15550000000@{REALM}>;tag=")),
            "{from}"
        );
    }
    assert!(!seen.invites[0].2);
    assert!(
        seen.invites[1].2,
        "the project's SIP credentials did not reach the PBX"
    );
    assert!(seen.bye);

    // The app's test of the gateway is its OPTIONS check of the PBX.
    let tested: Value = dispatcher.test_sip_voice_gateway(&cfg).await?;
    assert_eq!(tested["ok"], true, "{tested}");
    assert_eq!(tested["statusCode"], 200);
    assert_eq!(tested["message"], "SIP OPTIONS 200 OK");
    assert_eq!(tested["sipRegistration"]["state"], "disabled");

    // Another secret is refused, by the gateway and by the app alike.
    let forged = ou_notifications::AlternativeProviderConfig {
        api_key: "another-secret".to_owned(),
        ..cfg.clone()
    };
    match dispatcher
        .dispatch(&forged, "+15551112222", "hi", true)
        .await
    {
        Err(TelephonyError::Provider { status_code, .. }) => assert_eq!(status_code, 403),
        other => return Err(format!("a forged request was not refused: {other:?}").into()),
    }

    gateway.stop().await;
    app_task.abort();
    Ok(())
}

/// A call the app places through the gateway whose PBX refuses the
/// connection is reported failed to the app's own status callback route: the
/// call is an error, with the gateway's words for why, and the on-call page
/// is told it failed - not left calling.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_pg_a_call_whose_pbx_cannot_be_reached_is_reported_failed_to_the_app() -> TestResult {
    // Nothing listens on the PBX's port.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let speaks = GatewayServerConfig {
        tts_engine: TtsPreference::Only(TtsBackendKind::Synthetic),
        ..GatewayServerConfig::default()
    };
    let Some(message) = why_a_page_failed(speaks, ("tcp", closed)).await? else {
        return Ok(());
    };
    assert_eq!(
        message,
        format!("connect ECONNREFUSED 127.0.0.1:{closed} (SIP 0)")
    );
    Ok(())
}

/// Nobody is paged by a gateway that has no voice, and the page's log says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_pg_a_page_no_voice_can_speak_is_in_its_log_as_failed() -> TestResult {
    let pbx = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let nothing = Some("/nonexistent-voice".to_owned());
    let silent = GatewayServerConfig {
        piper_binary: nothing.clone(),
        piper_voices_dir: nothing.clone(),
        espeak_binary: nothing,
        ..GatewayServerConfig::default()
    };
    let Some(message) = why_a_page_failed(silent, ("udp", pbx.local_addr()?.port())).await? else {
        return Ok(());
    };
    assert_eq!(message, "The gateway has no voice: there is none of Piper's in /nonexistent-voice, and no eSpeak-NG. Every call fails until there is one. (SIP 500)");
    let mut called = [0; 64];
    assert!(pbx.try_recv(&mut called).is_err(), "somebody was called");
    Ok(())
}

/// What a page's log says of a call that `gateway` places through a PBX at a port, once the call
/// and the page are both in it as failed. Nothing without a database.
async fn why_a_page_failed(
    gateway: GatewayServerConfig,
    (transport, pbx_port): (&str, u16),
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "sip-contract-enc-key-0123456789ab".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let (project, user, timeline) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    seed_page(&pool, project, user, timeline).await?;

    let state = Arc::new(
        NotificationRouterState {
            alt_callback_secrets: AltProviderCallbackSecrets {
                sip_gateway_secrets: vec![SECRET.to_owned()],
                ..AltProviderCallbackSecrets::default()
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );
    let app = Router::new().nest("/notification", keyed_router(Arc::clone(&state)));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let app_url = format!("http://{}", listener.local_addr()?);
    let app_task = tokio::spawn(axum::serve(listener, app).into_future());

    let store = PgNotificationDataStore::new(pool.clone(), Arc::clone(&service));
    let call_log = store
        .create_call_log(&NewCallLog {
            project_id: Some(project.to_string()),
            to_number: "+15551113333".to_owned(),
            call_data: json!({ "message": "Disk full on db-2" }),
            status: "Calling".to_owned(),
            status_callback_token: Some(TOKEN.to_owned()),
            user_on_call_log_timeline_id: Some(timeline.to_string()),
            ..NewCallLog::default()
        })
        .await?;
    let call_log_id = Uuid::try_parse(&call_log)?;

    let gateway = SipVoiceGatewayServer::new(GatewayServerConfig {
        port: 0,
        host: Some("127.0.0.1".to_string()),
        gateway_secret: Some(SECRET.to_string()),
        ..gateway
    });
    let gateway_url = format!("http://127.0.0.1:{}", gateway.start().await?);

    let record = ProjectCallSmsConfigRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project.to_string(),
        provider_type: Some("SipVoiceGateway".to_owned()),
        provider_config: Some(json!({
            "gatewayUrl": gateway_url,
            "fromNumber": "+15550000000",
            "sipPbxHost": "127.0.0.1",
            "sipPbxPort": pbx_port,
            "sipTransport": transport,
            "sipDomain": REALM,
        })),
        provider_secrets: Some(json!({ "gatewaySecret": SECRET }).to_string()),
        ..ProjectCallSmsConfigRecord::default()
    };
    let cfg = project_call_sms_config_to_alternative_config(&record)
        .ok_or("no provider config")?
        .for_message(OutgoingMessage {
            is_call: true,
            public_url: &app_url,
            log: Some((call_log.clone(), TOKEN)),
            ..OutgoingMessage::default()
        });
    let mut policy = SsrfPolicy::default();
    policy.allowlist.extend(AllowlistEntry::parse("127.0.0.1"));
    let dispatcher = AlternativeTelephonyDispatcher::new().with_ssrf_policy(policy);

    // The gateway takes the call: what became of it comes later.
    let placed = dispatcher
        .dispatch(&cfg, "+15551113333", "Disk full on db-2.", true)
        .await?;
    assert_eq!(placed.status_code, 202);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let message = loop {
        let (call, message) = call_status(&pool, call_log_id).await?;
        let page = page_status(&pool, timeline).await?;
        if call.as_deref() == Some("Error") && page.as_deref() == Some("Error") {
            break message.unwrap_or_default();
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(
                format!("the failure never reached the app: call {call:?}, page {page:?}").into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    gateway.stop().await;
    app_task.abort();
    Ok(Some(message))
}

/// An Incoming Call Policy of two rules, on the project's SIP Voice Gateway
/// settings: the first responder by their incoming-call number, the second by
/// their call number. Its phone number.
async fn seed_incoming_call_policy(
    pool: &PgPool,
    project: Uuid,
    responders: [(Uuid, &str); 2],
) -> Result<String, sqlx::Error> {
    let (config, policy, team) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let digits: String = project
        .simple()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_digit() { c } else { '7' })
        .take(7)
        .collect();
    let policy_phone = format!("+1415{digits}");
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'SIP Gateway Hotline', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("sip-hotline-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'SRE', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("team-{}", team.simple()))
    .execute(pool)
    .await?;
    for (user, _) in responders {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, true, NOW(), NOW(), 1)"#,
        )
        .bind(user)
        .bind(format!("responder-{}@example.com", user.simple()))
        .bind(format!("user-{}", user.simple()))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(user)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "UserIncomingCallNumber" ("_id", "projectId", "userId", "phone", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, '123456', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(responders[0].0)
    .bind(responders[0].1)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, '654321', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(responders[1].0)
    .bind(responders[1].1)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType", "usedFor",
               "providerConfig", "providerSecrets", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'On-prem PBX', $3, 'SipVoiceGateway', 'Calls and SMS', $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(config)
    .bind(project)
    .bind(format!("cfg-{}", config.simple()))
    .bind(json!({ "gatewayUrl": "http://127.0.0.1:9", "fromNumber": policy_phone }))
    .bind(json!({ "gatewaySecret": SECRET }).to_string())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "isEnabled", "projectCallSMSConfigId",
               "greetingMessage", "noAnswerMessage", "repeatPolicyIfNoOneAnswers",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Hotline', $3, TRUE, $4, 'Connecting you to SRE.', 'All engineers busy.', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(policy)
    .bind(project)
    .bind(format!("icp-{}", policy.simple()))
    .bind(config)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyPhoneNumber" (
               "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
               "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(policy)
    .bind(config)
    .bind(&policy_phone)
    .bind(format!("sip:{policy_phone}"))
    .execute(pool)
    .await?;
    for (order, (user, _)) in (1..).zip(responders) {
        sqlx::query(
            r#"INSERT INTO "IncomingCallPolicyEscalationRule" (
                   "_id", "projectId", "incomingCallPolicyId", "order", "escalateAfterSeconds", "userId",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, 10, $5, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(policy)
        .bind(order)
        .bind(user)
        .execute(pool)
        .await?;
    }
    Ok(policy_phone)
}

/// The PBX the gateway dials the responders through: the first is busy, the
/// second answers and hangs up a second later. The numbers it was asked for.
async fn responders_pbx(
    busy: &'static str,
) -> Result<(u16, Arc<Mutex<Vec<String>>>), Box<dyn std::error::Error>> {
    let sip = Arc::new(UdpSocket::bind("127.0.0.1:0").await?);
    let rtp = UdpSocket::bind("127.0.0.1:0").await?;
    let (port, rtp_port) = (sip.local_addr()?.port(), rtp.local_addr()?.port());
    let dialed = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&dialed);
    tokio::spawn(async move {
        let _rtp = rtp;
        let mut buf = vec![0_u8; 65_536];
        while let Ok(Ok((len, from))) =
            tokio::time::timeout(Duration::from_secs(60), sip.recv_from(&mut buf)).await
        {
            let Ok(msg) = parse_sip_message(&buf[..len]) else {
                continue;
            };
            if msg.method.as_deref() != Some("INVITE") {
                continue;
            }
            let uri = msg.request_uri.clone().unwrap_or_default();
            if let Ok(mut seen) = seen.lock() {
                seen.push(uri.clone());
            }
            let to = msg.header("to").unwrap_or_default().to_string();
            if uri.contains(busy) {
                let answer = reply(&msg, 486, "Busy Here", &format!("{to};tag=busy"), &[], None);
                let _ = sip.send_to(&answer, from).await;
                continue;
            }
            let tagged = format!("{to};tag=answered");
            let sdp = format!(
                "v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio {rtp_port} RTP/AVP 0 101\r\na=rtpmap:101 telephone-event/8000\r\n"
            );
            let answer = reply(
                &msg,
                200,
                "OK",
                &tagged,
                &[("Content-Type", "application/sdp")],
                Some(&sdp),
            );
            let _ = sip.send_to(&answer, from).await;
            let socket = Arc::clone(&sip);
            let gateway = msg.header("from").unwrap_or_default().to_string();
            let call_id = msg.header("call-id").unwrap_or_default().to_string();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1_200)).await;
                let bye = serialize_sip_request(
                    "BYE",
                    &format!("sip:oneuptime@{from}"),
                    &[
                        ("Via", "SIP/2.0/UDP 127.0.0.1:1;branch=z9hG4bKresponderbye"),
                        ("From", &tagged),
                        ("To", &gateway),
                        ("Call-ID", &call_id),
                        ("CSeq", "1 BYE"),
                    ],
                    None,
                );
                let _ = socket.send_to(&bye, from).await;
            });
        }
    });
    Ok((port, dialed))
}

/// The app's notification routes, whose answers name `app_url`.
fn incoming_call_app(pool: &PgPool, app_url: &str) -> Router {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let state = NotificationRouterState {
        twilio_public_base_url: app_url.to_owned(),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), service, None);
    Router::new().nest("/notification", keyed_router(Arc::new(state)))
}

/// The settings of a gateway that asks the app at `app_url` about its inbound calls, and dials the
/// responders through the PBX on `pbx_port`.
fn inbound_config(app_url: &str, pbx_port: u16) -> SipInboundServerConfig {
    SipInboundServerConfig {
        listen_host: Some("127.0.0.1".to_string()),
        listen_port: 0,
        transport: SipInboundTransportMode::Udp,
        local_ip: Some("127.0.0.1".to_string()),
        allowed_ips: vec!["127.0.0.1".to_string()],
        incoming_call_webhook_url: format!("{app_url}/notification/incoming-call/voice"),
        gateway_secret: Some(SECRET.to_string()),
        outbound_sip: Some(SipEndpointConfig {
            pbx_host: "127.0.0.1".to_string(),
            pbx_port: f64::from(pbx_port),
            ..SipEndpointConfig::default()
        }),
        rtp_port_min: None,
        rtp_port_max: None,
        srtp_mode: None,
        frame_interval_ms: Some(5.0),
        tts: Arc::new(TtsEngine::new(TtsEngineConfig {
            engine_preference: TtsPreference::Only(TtsBackendKind::Synthetic),
            ..TtsEngineConfig::default()
        })),
    }
}

/// Somebody's PBX calls `policy_phone` through the gateway on `inbound_port`, and they stay on the
/// line until the gateway hangs up.
async fn call_until_hung_up_on(inbound_port: u16, policy_phone: &str) -> TestResult {
    let caller = UdpSocket::bind("127.0.0.1:0").await?;
    let caller_port = caller.local_addr()?.port();
    let caller_rtp = UdpSocket::bind("127.0.0.1:0").await?;
    let offer = format!(
        "v=0\r\nc=IN IP4 127.0.0.1\r\nm=audio {} RTP/AVP 0 101\r\na=rtpmap:101 telephone-event/8000\r\n",
        caller_rtp.local_addr()?.port()
    );
    let from = "<sip:+19998887777@pbx.example>;tag=caller";
    let invite = serialize_sip_request(
        "INVITE",
        &format!("sip:{policy_phone}@127.0.0.1:{inbound_port}"),
        &[
            (
                "Via",
                &format!("SIP/2.0/UDP 127.0.0.1:{caller_port};branch=z9hG4bKcaller"),
            ),
            ("From", from),
            ("To", &format!("<sip:{policy_phone}@127.0.0.1>")),
            ("Call-ID", "hotline-call@pbx.example"),
            ("CSeq", "1 INVITE"),
            (
                "Contact",
                &format!("<sip:+19998887777@127.0.0.1:{caller_port}>"),
            ),
            ("Content-Type", "application/sdp"),
        ],
        Some(&offer),
    );
    caller.send_to(&invite, ("127.0.0.1", inbound_port)).await?;

    let mut buf = vec![0_u8; 65_536];
    let mut hung_up = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !hung_up && tokio::time::Instant::now() < deadline {
        let Ok(Ok((len, gateway))) =
            tokio::time::timeout(Duration::from_secs(30), caller.recv_from(&mut buf)).await
        else {
            break;
        };
        let msg = parse_sip_message(&buf[..len])?;
        if msg.is_response && msg.code() == 200 {
            let ack = serialize_sip_request(
                "ACK",
                &format!("sip:{policy_phone}@127.0.0.1:{inbound_port}"),
                &[
                    (
                        "Via",
                        &format!("SIP/2.0/UDP 127.0.0.1:{caller_port};branch=z9hG4bKack"),
                    ),
                    ("From", from),
                    ("To", msg.header("to").unwrap_or_default()),
                    ("Call-ID", "hotline-call@pbx.example"),
                    ("CSeq", "1 ACK"),
                ],
                None,
            );
            caller.send_to(&ack, gateway).await?;
        } else if msg.method.as_deref() == Some("BYE") {
            let to = msg.header("to").unwrap_or_default().to_string();
            caller
                .send_to(&reply(&msg, 200, "OK", &to, &[], None), gateway)
                .await?;
            hung_up = true;
        }
    }
    assert!(hung_up, "the gateway never hung up on the caller");
    Ok(())
}

/// The gateway's inbound calls run the app's Incoming Call Policies (#15581):
/// a call the gateway answers asks the app's own `/incoming-call/voice` route,
/// which answers in the gateway's steps (not TwiML); the gateway greets the
/// caller and dials the first responder, who is busy; the app's dial-status
/// route answers with the next responder, who answers and is bridged until
/// they hang up; the app records the call as answered by them, and the
/// gateway hangs up on the caller.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_pg_an_inbound_call_through_the_rust_gateway_runs_the_incoming_call_policy(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project, first, second) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let policy_phone = seed_incoming_call_policy(
        &pool,
        project,
        [(first, "+14155550101"), (second, "+14155550102")],
    )
    .await?;

    // The app's notification routes, at the URL its answers name.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let app_url = format!("http://{}", listener.local_addr()?);
    let app = incoming_call_app(&pool, &app_url);
    let app_task = tokio::spawn(axum::serve(listener, app).into_future());

    // The gateway's inbound side, dialing the responders through their PBX.
    let (pbx_port, dialed) = responders_pbx("+14155550101").await?;
    let inbound = SipInboundServer::new(inbound_config(&app_url, pbx_port));
    let (inbound_port, _) = inbound.start().await?;

    // The caller's PBX calls the policy's number.
    call_until_hung_up_on(inbound_port, &policy_phone).await?;

    // The responders were dialed in the policy's order.
    let asked = dialed.lock().map(|d| d.clone()).map_err(|_| "poisoned")?;
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].starts_with("sip:+14155550101@"), "{asked:?}");
    assert!(asked[1].starts_with("sip:+14155550102@"), "{asked:?}");

    // The app recorded the call, answered by the second responder.
    let log = sqlx::query(
        r#"SELECT "_id", "status", "answeredByUserId", "callerPhoneNumber", "callProviderCallId"
           FROM "IncomingCallLog" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(log.get::<String, _>("status"), "Completed");
    assert_eq!(log.get::<Option<Uuid>, _>("answeredByUserId"), Some(second));
    assert_eq!(log.get::<String, _>("callerPhoneNumber"), "+19998887777");
    assert!(log
        .get::<Option<String>, _>("callProviderCallId")
        .is_some_and(|id| !id.is_empty()));
    let items: Vec<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "IncomingCallLogItem" WHERE "incomingCallLogId" = $1 ORDER BY "createdAt""#,
    )
    .bind(log.get::<Uuid, _>("_id"))
    .fetch_all(&pool)
    .await?;
    assert_eq!(items, vec!["Busy".to_owned(), "Connected".to_owned()]);

    // The route answers the gateway's own steps, and refuses another secret.
    let raw = json!({"callId": "direct", "from": "+19998887777", "to": policy_phone}).to_string();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let answered = client
        .post(format!("{app_url}/notification/incoming-call/voice"))
        .header("content-type", "application/json")
        .header("x-oneuptime-signature", sign_gateway_body(&raw, SECRET))
        .body(raw.clone())
        .send()
        .await?;
    assert_eq!(answered.status().as_u16(), 200);
    assert_eq!(
        answered
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/json")
    );
    let steps: Value = answered.json().await?;
    assert_eq!(steps[0]["action"], "say", "{steps}");
    assert_eq!(steps[0]["text"], "Connecting you to SRE.", "{steps}");
    assert_eq!(steps[1]["action"], "dial", "{steps}");
    assert_eq!(steps[1]["to"], "+14155550101", "{steps}");
    assert_eq!(steps[1]["timeoutSeconds"], 10, "{steps}");
    let forged = client
        .post(format!("{app_url}/notification/incoming-call/voice"))
        .header("content-type", "application/json")
        .header(
            "x-oneuptime-signature",
            sign_gateway_body(&raw, "another-secret"),
        )
        .body(raw)
        .send()
        .await?;
    assert_eq!(forged.status().as_u16(), 403);

    inbound.stop().await;
    app_task.abort();
    Ok(())
}

/// A call that comes in while the app is away ends without anybody being rung. Once the app is
/// back the gateway tells it, and the call is in its log, with the time it came in (#17767).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_pg_a_call_the_app_was_away_for_is_in_its_log_once_it_is_back() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    let responders = [
        (Uuid::new_v4(), "+14155550101"),
        (Uuid::new_v4(), "+14155550102"),
    ];
    let policy_phone = seed_incoming_call_policy(&pool, project, responders).await?;
    // Nobody listens there until the app starts.
    let address = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let app_url = format!("http://{address}");
    let (pbx_port, dialed) = responders_pbx("+14155550101").await?;
    let patience = Patience {
        asks_for: Duration::from_secs(1),
        pause: Duration::from_millis(100),
        reports_every: Duration::from_millis(100),
        ..Patience::default()
    };
    let inbound = SipInboundServer::with_patience(inbound_config(&app_url, pbx_port), patience);
    let (inbound_port, _) = inbound.start().await?;
    let came_in = Utc::now();
    call_until_hung_up_on(inbound_port, &policy_phone).await?;

    let hung_up = Utc::now();
    let listener = TcpListener::bind(address).await?;
    let app = incoming_call_app(&pool, &app_url);
    let app_task = tokio::spawn(axum::serve(listener, app).into_future());
    let is_told = async {
        loop {
            let ended: Option<(String, Option<String>, String, DateTime<Utc>)> = sqlx::query_as(
                r#"SELECT "status", "statusMessage", "callerPhoneNumber", "startedAt"
                   FROM "IncomingCallLog" WHERE "projectId" = $1 AND "endedAt" IS NOT NULL"#,
            )
            .bind(project)
            .fetch_optional(&pool)
            .await?;
            if let Some(ended) = ended {
                return Ok::<_, sqlx::Error>(ended);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let (status, message, caller, started_at) =
        tokio::time::timeout(Duration::from_secs(20), is_told).await??;
    assert_eq!(status, "Failed");
    let why = "OneUptime could not be reached when the call came in.";
    assert_eq!(message.as_deref(), Some(why));
    assert_eq!(caller, "+19998887777");
    // The gateway names the time to the millisecond.
    let earliest = came_in - TimeDelta::milliseconds(1);
    assert!(
        earliest <= started_at && started_at < hung_up,
        "{started_at}"
    );
    let asked = dialed.lock().map(|d| d.clone()).map_err(|_| "poisoned")?;
    assert!(asked.is_empty(), "{asked:?}");

    inbound.stop().await;
    app_task.abort();
    Ok(())
}
