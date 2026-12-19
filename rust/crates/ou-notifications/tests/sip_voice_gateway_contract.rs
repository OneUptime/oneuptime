//! The app and the SIP voice gateway the image runs (`ou-sip-gateway`, #15276)
//! still speak one contract: a call the app places through a project's SIP
//! Voice Gateway settings, with the app's own client, reaches the PBX through
//! the gateway (with the project's PBX, credentials and caller ID), and the
//! outcome the gateway signs comes back to the app's own status callback
//! route, which marks the call a success and takes the keypad's 1 as the
//! acknowledgement of the on-call page. The gateway's OPTIONS check answers
//! the app's test, and a request signed with another secret is refused.

mod router_support;

use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::delivery_reports::with_provider_config;
use ou_notifications::router::alt_callbacks::{
    alt_provider_status_callback_url, project_call_sms_config_to_alternative_config,
};
use ou_notifications::router::{
    AltProviderCallbackSecrets, NewCallLog, NotificationDataStore, NotificationRouterState,
    PgNotificationDataStore, ProjectCallSmsConfigRecord,
};
use ou_notifications::{AlternativeTelephonyDispatcher, TelephonyError, TelephonyProviderKind};
use ou_sip_gateway::rtp::{encode_rfc4733_event_packet, Rfc4733Event};
use ou_sip_gateway::sdp::parse_sdp_answer;
use ou_sip_gateway::server::{GatewayServerConfig, SipVoiceGatewayServer};
use ou_sip_gateway::sip_message::{parse_sip_message, serialize_sip_response, SipMessage};
use ou_sip_gateway::tts::{TtsBackendKind, TtsPreference};
use router_support::{keyed_router, TestResult};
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

async fn seed(pool: &PgPool, project: Uuid, user: Uuid, timeline: Uuid) -> Result<(), sqlx::Error> {
    let policy = Uuid::new_v4();
    let execution = Uuid::new_v4();
    let execution_timeline = Uuid::new_v4();
    let user_log = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'SIP Gateway Contract', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("sip-contract-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, true, NOW(), NOW(), 1)"#,
    )
    .bind(user)
    .bind(format!("oncall-{}@example.com", user.simple()))
    .bind(format!("user-{}", user.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary On-Call', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy)
    .bind(project)
    .bind(format!("ocp-{}", policy.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(execution)
    .bind(project)
    .bind(policy)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "projectId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(execution_timeline)
    .bind(project)
    .bind(execution)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(user_log)
    .bind(project)
    .bind(user)
    .bind(execution)
    .bind(execution_timeline)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" (
               "_id", "projectId", "userId", "userNotificationLogId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "status", "statusMessage", "userNotificationEventType",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $6, 'Sent', 'Call placed', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(timeline)
    .bind(project)
    .bind(user)
    .bind(user_log)
    .bind(execution)
    .bind(execution_timeline)
    .execute(pool)
    .await?;
    Ok(())
}

/// The call's status and status message.
async fn call_status(
    pool: &PgPool,
    id: Uuid,
) -> Result<(Option<String>, Option<String>), sqlx::Error> {
    let row = sqlx::query(r#"SELECT "status", "statusMessage" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((row.try_get("status")?, row.try_get("statusMessage")?))
}

/// The on-call page's status.
async fn page_status(pool: &PgPool, id: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?
        .try_get("status")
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
    seed(&pool, project, user, timeline).await?;

    // The app's notification routes, served as the gateway reaches them.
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
        twilio_account_sid: None,
        twilio_auth_token: None,
        twilio_primary_phone_number: None,
        twilio_call_voice: None,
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
    };
    let mut cfg =
        project_call_sms_config_to_alternative_config(&record, true).ok_or("no provider config")?;
    assert_eq!(cfg.kind, TelephonyProviderKind::SipVoiceGateway);
    cfg.status_callback_url =
        alt_provider_status_callback_url(&app_url, cfg.kind, &call_log, TOKEN, true)
            .map(|url| with_provider_config(&url, true));
    cfg.call_id = Some(call_log.clone());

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
        let page = page_status(&pool, timeline).await?;
        if call.as_deref() == Some("Success") && page.as_deref() == Some("Acknowledged") {
            break message.unwrap_or_default();
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(
                format!("the outcome never reached the app: call {call:?}, page {page:?}").into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(message.contains("DTMF 1"), "{message}");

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
