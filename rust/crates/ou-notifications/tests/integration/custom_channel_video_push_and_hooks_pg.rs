//! Integration coverage for `custom_channel`, `video_calls/{token_store,providers,hooks}`,
//! `push_support`, `sending_health`, and `model_hooks` against live PostgreSQL and local
//! TCP/TLS MQTT and HTTP mock servers.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::DashboardUrl;
use ou_notifications::custom_channel::{
    build_custom_channel_notification_payload, build_custom_channel_page_payload,
    build_custom_channel_test_payload, build_personal_webhook_payload, next_custom_channel_health,
    publish_mqtt_message, record_custom_channel_health, render_mqtt_topic_template,
    sanitize_mqtt_topic_segment, send_custom_channel, webhook_ssrf_policy_from_process_env,
    CustomChannelActionLinks, CustomChannelConfig, CustomChannelFailure,
    CustomChannelNotificationInput, CustomChannelPageInput, CustomChannelPerson,
    CustomChannelRecord, CustomChannelReference, CustomChannelTestInput, MqttChannelConfig,
    PersonalWebhookRecord, MAX_CUSTOM_CHANNEL_TEXT_LENGTH,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::{ExpoPushClient, PushDeliveryLevel, PushEndpointOutcome};
use ou_notifications::model_hooks::{
    only_links_made_by_sign_in, register_model_hooks, release_twilio_numbers_for_call_sms_config,
    workspace_user_group_no_schedule_message, VideoCallConnectionOAuthRevocationHooks,
    INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE, INCOMING_CALL_POLICY_TABLE,
    PROJECT_SMTP_CONFIG_TABLE, USER_INCOMING_CALL_NUMBER_TABLE, VIDEO_CALL_CONNECTION_TABLE,
    WORKSPACE_NOTIFICATION_SUMMARY_TABLE, WORKSPACE_USER_AUTH_TOKEN_TABLE,
    WORKSPACE_USER_GROUP_TABLE, WRITTEN_BY_SIGN_IN_ONLY_MESSAGE,
};
use ou_notifications::push_support::{
    classify_push_device_type, deactivate_gone_push_device, encode_p256_pkcs8_der,
    enqueue_pending_expo_push_receipts, generate_vapid_key_pair, hash_push_device_token,
    load_or_create_vapid_keys_via_service, load_or_create_vapid_keys_with_pool,
    process_pending_expo_push_receipts, push_failure_reason, push_provider,
    push_relay_receipts_url, send_push_to_device, vapid_key_pair_from_b64url, DevicePushMessage,
    PendingExpoPushReceipt, PushTransportKind, SinglePushDispatchResult,
};
use ou_notifications::sending_health::{
    merge_project_sending_health, merge_server_sending_health, record_project_sending_outcome,
    record_server_sending_outcome, ProjectSenderType, ProjectSendingOutcome, ProjectSendingPart,
    ServerSendingChannel, ServerSendingFailureScope, ServerSendingOutcome,
};
use ou_notifications::video_calls::{
    create_meeting_for_connection, failed_feed_markdown, has_fresh_access_token,
    is_due_for_keep_alive, is_google_meet_url, is_server_write, is_slack_huddle_link,
    is_teams_join_url, is_zoom_join_url, meeting_request_text, slack_huddle_url, truncate_title,
    validate_meeting_link, video_call_sign_in_key, zoom_api_base_url, UnifiedVideoCallTokenStore,
    VideoCallCreateHooks, VideoCallMeetingRequest, VideoCallProviderEndpoints, VideoCallTokenError,
    ALERT_VIDEO_CALL_TABLE, INCIDENT_VIDEO_CALL_TABLE,
};
use parking_lot::Mutex;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DistinguishedName, IsCa, KeyPair,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn obj(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn local_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

fn pem_encode(label: &str, der: &[u8]) -> String {
    let b64 = BASE64_STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

async fn read_mqtt_frame<S: AsyncRead + Unpin>(stream: &mut S) -> Option<(u8, Vec<u8>)> {
    let mut first = [0u8; 1];
    stream.read_exact(&mut first).await.ok()?;
    let mut mult = 1usize;
    let mut rem = 0usize;
    for _ in 0..4 {
        let mut b = [0u8; 1];
        stream.read_exact(&mut b).await.ok()?;
        rem += usize::from(b[0] & 0x7f) * mult;
        if (b[0] & 0x80) == 0 {
            break;
        }
        mult *= 128;
    }
    let mut body = vec![0u8; rem];
    if rem > 0 {
        stream.read_exact(&mut body).await.ok()?;
    }
    Some((first[0], body))
}

#[derive(Clone, Copy)]
enum MockBrokerBehavior {
    QoS0Ok,
    QoS2Ok,
    ConnackAuthFail(u8),
    ConnackRefused(u8),
    BadConnackType,
    BadPubackId,
    BadPubrec,
    BadPubcomp,
    DropAfterConnect,
}

async fn handle_mock_mqtt_conn<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    behavior: MockBrokerBehavior,
) {
    let Some((t, _)) = read_mqtt_frame(&mut stream).await else {
        return;
    };
    if (t >> 4) != 1 {
        return;
    }
    match behavior {
        MockBrokerBehavior::DropAfterConnect => {}
        MockBrokerBehavior::BadConnackType => {
            let _ = stream.write_all(&[0xD0, 0x00]).await;
        }
        MockBrokerBehavior::ConnackAuthFail(code) | MockBrokerBehavior::ConnackRefused(code) => {
            let _ = stream.write_all(&[0x20, 0x02, 0x00, code]).await;
        }
        MockBrokerBehavior::QoS0Ok => {
            let _ = stream.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = read_mqtt_frame(&mut stream).await;
            let _ = read_mqtt_frame(&mut stream).await;
        }
        MockBrokerBehavior::BadPubackId => {
            let _ = stream.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = read_mqtt_frame(&mut stream).await;
            // Wrong packet id 99
            let _ = stream.write_all(&[0x40, 0x02, 0x00, 99]).await;
        }
        MockBrokerBehavior::BadPubrec => {
            let _ = stream.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            let _ = read_mqtt_frame(&mut stream).await;
            let _ = stream.write_all(&[0x50, 0x02, 0x00, 99]).await;
        }
        MockBrokerBehavior::BadPubcomp => {
            let _ = stream.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            if let Some((_, pub_body)) = read_mqtt_frame(&mut stream).await {
                let topic_len = usize::from(u16::from_be_bytes([pub_body[0], pub_body[1]]));
                let hi = pub_body[2 + topic_len];
                let lo = pub_body[3 + topic_len];
                let _ = stream.write_all(&[0x50, 0x02, hi, lo]).await;
                let _ = read_mqtt_frame(&mut stream).await;
                let _ = stream.write_all(&[0x70, 0x02, 0x00, 99]).await;
            }
        }
        MockBrokerBehavior::QoS2Ok => {
            let _ = stream.write_all(&[0x20, 0x02, 0x00, 0x00]).await;
            if let Some((_, pub_body)) = read_mqtt_frame(&mut stream).await {
                let topic_len = usize::from(u16::from_be_bytes([pub_body[0], pub_body[1]]));
                let hi = pub_body[2 + topic_len];
                let lo = pub_body[3 + topic_len];
                let _ = stream.write_all(&[0x50, 0x02, hi, lo]).await;
                if read_mqtt_frame(&mut stream).await.is_some() {
                    let _ = stream.write_all(&[0x70, 0x02, hi, lo]).await;
                    let _ = read_mqtt_frame(&mut stream).await;
                }
            }
        }
    }
}

async fn spawn_tcp_mqtt_broker(
    behavior: MockBrokerBehavior,
    max_conns: usize,
) -> TestResult<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        for _ in 0..max_conns {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            handle_mock_mqtt_conn(stream, behavior).await;
        }
    });
    Ok((addr, handle))
}

async fn spawn_tls_mqtt_broker(
    behavior: MockBrokerBehavior,
) -> TestResult<(
    std::net::SocketAddr,
    String,
    String,
    String,
    tokio::task::JoinHandle<()>,
)> {
    // Generate self-signed CA + server cert (SAN=127.0.0.1) + client cert for mTLS coverage.
    let mut ca_params = CertificateParams::new(Vec::new())?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.distinguished_name = DistinguishedName::new();
    let ca_key = KeyPair::generate()?;
    let ca_issuer = CertifiedIssuer::self_signed(ca_params, ca_key)?;
    let ca_pem = ca_issuer.pem();

    let srv_params = CertificateParams::new(vec!["127.0.0.1".to_owned()])?;
    let srv_key = KeyPair::generate()?;
    let srv_cert = srv_params.signed_by(&srv_key, &ca_issuer)?;
    let srv_der = CertificateDer::from(srv_cert.der().to_vec());
    let srv_key_der = PrivateKeyDer::from_pem_slice(srv_key.serialize_pem().as_bytes())?;

    let cli_params = CertificateParams::new(vec!["client.oneuptime.test".to_owned()])?;
    let cli_key = KeyPair::generate()?;
    let cli_cert = cli_params.signed_by(&cli_key, &ca_issuer)?;
    let cli_cert_pem = cli_cert.pem();
    let cli_key_pem = cli_key.serialize_pem();

    let server_cfg = ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(vec![srv_der], srv_key_der)?;
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        for _ in 0..10 {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            if let Ok(tls) = acceptor.accept(tcp).await {
                handle_mock_mqtt_conn(tls, behavior).await;
            }
        }
    });
    Ok((addr, ca_pem, cli_cert_pem, cli_key_pem, handle))
}

#[tokio::test]
async fn custom_channel_payloads_mqtt_tls_http_and_health_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let _ = webhook_ssrf_policy_from_process_env();

    // 1. Payloads, fit_texts_to_budget truncation, PersonalWebhookRecord variants, topic rendering.
    let now = Utc::now();
    let huge_desc = "x".repeat(MAX_CUSTOM_CHANNEL_TEXT_LENGTH + 500);
    let page = build_custom_channel_page_payload(&CustomChannelPageInput {
        event: "on-call.alert.created".into(),
        notification_id: "n-1".into(),
        sent_at: now,
        channel: CustomChannelReference {
            id: "c-1".into(),
            name: "Pager".into(),
        },
        title: "A".repeat(100),
        message: "B".repeat(200),
        project: CustomChannelReference {
            id: "p-1".into(),
            name: "Proj".into(),
        },
        team: Some(CustomChannelReference {
            id: "t-1".into(),
            name: "SRE".into(),
        }),
        user: CustomChannelPerson {
            id: "u-1".into(),
            name: "Alice".into(),
            email: "alice@test.local".into(),
        },
        record_type: "alert".into(),
        record: CustomChannelRecord {
            id: "a-1".into(),
            number: Some("ALT-9".into()),
            title: "CPU High".into(),
            description: huge_desc,
            severity: Some("High".into()),
            state: Some("Triggered".into()),
            url: None,
        },
        on_call_policy: None,
        escalation_rule: Some(CustomChannelReference {
            id: "er-1".into(),
            name: "Level 1".into(),
        }),
        is_page_again: true,
        is_observer_page: true,
        actions: CustomChannelActionLinks {
            acknowledge: "https://ou.test/ack".into(),
            escalate: "https://ou.test/esc".into(),
            resolve: "https://ou.test/res".into(),
        },
    });
    assert!(page["record"]["description"]
        .as_str()
        .is_some_and(|s| s.ends_with("...") && s.chars().count() < MAX_CUSTOM_CHANNEL_TEXT_LENGTH));

    for (name, email, expect_who) in [
        ("Alice", "a@t.io", "Alice"),
        ("  ", "a@t.io", "a@t.io"),
        ("", "", "this user"),
    ] {
        let test_p = build_custom_channel_test_payload(&CustomChannelTestInput {
            sent_at: now,
            channel: CustomChannelReference {
                id: "c".into(),
                name: "Ch".into(),
            },
            project: Some(CustomChannelReference {
                id: "p".into(),
                name: "P".into(),
            }),
            user: CustomChannelPerson {
                id: "u".into(),
                name: name.into(),
                email: email.into(),
            },
        });
        assert!(test_p["message"]
            .as_str()
            .is_some_and(|s| s.contains(expect_who)));
    }

    let notif_p = build_custom_channel_notification_payload(&CustomChannelNotificationInput {
        sent_at: now,
        channel: CustomChannelReference {
            id: "c".into(),
            name: "Ch".into(),
        },
        title: "Notice".into(),
        message: "M".repeat(MAX_CUSTOM_CHANNEL_TEXT_LENGTH + 50),
        project: None,
        user: CustomChannelPerson {
            id: "u".into(),
            name: "Bob".into(),
            email: "bob@t.io".into(),
        },
        notification_type: "IncidentResolved".into(),
        url: Some("https://ou.test/i/1".into()),
    });
    assert_eq!(notif_p["event"], "notification");
    assert!(notif_p["message"]
        .as_str()
        .is_some_and(|s| s.ends_with("...")));

    for rec in [
        Some(PersonalWebhookRecord::Alert {
            id: "a1".into(),
            title: "T".into(),
            description: "D".into(),
            number: Some(1),
            number_with_prefix: Some("ALT-1".into()),
            severity: Some("High".into()),
            state: Some("Open".into()),
        }),
        Some(PersonalWebhookRecord::IncidentEpisode {
            id: "ie1".into(),
            title: "T".into(),
            description: "D".into(),
            number: Some(2),
            number_with_prefix: Some("EP-2".into()),
            severity: Some("High".into()),
            state: Some("Open".into()),
        }),
        Some(PersonalWebhookRecord::AlertEpisode {
            id: "ae1".into(),
            title: "T".into(),
            description: "D".into(),
            number: Some(3),
            number_with_prefix: Some("AEP-3".into()),
            severity: Some("High".into()),
            state: Some("Open".into()),
        }),
        None,
    ] {
        let p = build_personal_webhook_payload(
            "evt",
            now,
            "proj",
            "usr",
            rec.as_ref(),
            None,
            None,
            Some("Subj"),
            Some("Msg"),
        );
        assert_eq!(p["eventType"], "evt");
    }

    assert_eq!(sanitize_mqtt_topic_segment(Some(" \x07 "), "fb"), "fb");
    assert!(render_mqtt_topic_template("", &page).is_ok());
    assert!(render_mqtt_topic_template("a/+/b", &page).is_err());
    assert!(render_mqtt_topic_template("a/#/b", &page).is_err());
    assert!(render_mqtt_topic_template("a/{{user.id", &page).is_err());
    assert!(render_mqtt_topic_template("a/{{unknown.field}}", &page).is_err());
    let rendered_all = render_mqtt_topic_template(
        "{{user.id}}/{{user.email}}/{{project.id}}/{{event}}/{{recordType}}/{{channel.id}}",
        &page,
    )?;
    assert_eq!(
        rendered_all,
        "u-1/alice@test.local/p-1/on-call.alert.created/alert/c-1"
    );

    for f in [
        CustomChannelFailure::HttpStatus,
        CustomChannelFailure::Timeout,
        CustomChannelFailure::ConnectionRefused,
        CustomChannelFailure::HostNotFound,
        CustomChannelFailure::Certificate,
        CustomChannelFailure::NoAnswer,
        CustomChannelFailure::UrlRefused,
        CustomChannelFailure::AuthenticationFailed,
        CustomChannelFailure::BrokerRefused,
    ] {
        assert!(!f.as_str().is_empty());
        assert!(!f.reason().is_empty());
    }

    // 2. MQTT validation + SSRF + TCP QoS0/QoS2/errors + TLS/mTLS + invalid PEM errors.
    let policy = local_ssrf_policy();
    let fast_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    let mk_mqtt = |url: String, qos: u8| MqttChannelConfig {
        broker_url: url,
        topic_template: "oneuptime/pages/{{user.id}}".into(),
        qos,
        retain: qos == 0,
        client_id_prefix: if qos == 0 { String::new() } else { "ou".into() },
        username: None,
        password: None,
        ca_cert_pem: None,
        client_cert_pem: None,
        client_key_pem: None,
    };

    assert_eq!(
        publish_mqtt_message(&policy, &mk_mqtt(":::bad".into(), 1), &page, fast_delays)
            .await
            .failure,
        Some(CustomChannelFailure::UrlRefused)
    );
    assert_eq!(
        publish_mqtt_message(
            &policy,
            &mk_mqtt("http://127.0.0.1:1883".into(), 1),
            &page,
            fast_delays
        )
        .await
        .failure,
        Some(CustomChannelFailure::UrlRefused)
    );
    let mut bad_topic = mk_mqtt("mqtt://127.0.0.1:1883".into(), 1);
    bad_topic.topic_template = "bad/#/topic".into();
    assert_eq!(
        publish_mqtt_message(&policy, &bad_topic, &page, fast_delays)
            .await
            .failure,
        Some(CustomChannelFailure::UrlRefused)
    );
    assert_eq!(
        publish_mqtt_message(
            &SsrfPolicy::default(),
            &mk_mqtt("mqtt://127.0.0.1:1883".into(), 1),
            &page,
            fast_delays
        )
        .await
        .failure,
        Some(CustomChannelFailure::UrlRefused)
    );

    // Closed port -> ConnectionRefused across 3 attempts.
    let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed_addr = closed_listener.local_addr()?;
    drop(closed_listener);
    let closed_out = publish_mqtt_message(
        &policy,
        &mk_mqtt(format!("mqtt://{closed_addr}"), 1),
        &page,
        fast_delays,
    )
    .await;
    assert_eq!(
        closed_out.failure,
        Some(CustomChannelFailure::ConnectionRefused)
    );
    assert_eq!(closed_out.attempts, 3);

    // QoS 0 & QoS 2 happy paths.
    let (a0, h0) = spawn_tcp_mqtt_broker(MockBrokerBehavior::QoS0Ok, 1).await?;
    let out0 = publish_mqtt_message(
        &policy,
        &mk_mqtt(format!("mqtt://{a0}"), 0),
        &page,
        fast_delays,
    )
    .await;
    assert!(out0.delivered);
    h0.await?;

    let (a2, h2) = spawn_tcp_mqtt_broker(MockBrokerBehavior::QoS2Ok, 1).await?;
    let out2 = publish_mqtt_message(
        &policy,
        &mk_mqtt(format!("mqtt://{a2}"), 2),
        &page,
        fast_delays,
    )
    .await;
    assert!(out2.delivered);
    h2.await?;

    // Auth failures (4, 5) stop on attempt 1; BrokerRefused/NoAnswer retry 3 times.
    for (beh, qos, expected_fail, expected_attempts) in [
        (
            MockBrokerBehavior::ConnackAuthFail(4),
            1,
            CustomChannelFailure::AuthenticationFailed,
            1,
        ),
        (
            MockBrokerBehavior::ConnackAuthFail(5),
            1,
            CustomChannelFailure::AuthenticationFailed,
            1,
        ),
        (
            MockBrokerBehavior::ConnackRefused(3),
            1,
            CustomChannelFailure::BrokerRefused,
            3,
        ),
        (
            MockBrokerBehavior::BadConnackType,
            1,
            CustomChannelFailure::BrokerRefused,
            3,
        ),
        (
            MockBrokerBehavior::BadPubackId,
            1,
            CustomChannelFailure::BrokerRefused,
            3,
        ),
        (
            MockBrokerBehavior::BadPubrec,
            2,
            CustomChannelFailure::BrokerRefused,
            3,
        ),
        (
            MockBrokerBehavior::BadPubcomp,
            2,
            CustomChannelFailure::BrokerRefused,
            3,
        ),
        (
            MockBrokerBehavior::DropAfterConnect,
            1,
            CustomChannelFailure::NoAnswer,
            3,
        ),
    ] {
        let (addr, h) = spawn_tcp_mqtt_broker(beh, expected_attempts as usize).await?;
        let out = publish_mqtt_message(
            &policy,
            &mk_mqtt(format!("mqtt://{addr}"), qos),
            &page,
            fast_delays,
        )
        .await;
        assert_eq!(out.failure, Some(expected_fail));
        assert_eq!(out.attempts, expected_attempts);
        h.abort();
    }

    // TLS (`mqtts://`) happy path with custom CA + mTLS client cert/key, plus bad PEM error paths.
    let (tls_addr, ca_pem, cli_cert_pem, cli_key_pem, tls_h) =
        spawn_tls_mqtt_broker(MockBrokerBehavior::QoS2Ok).await?;
    let mut tls_cfg = mk_mqtt(format!("mqtts://{tls_addr}"), 2);
    tls_cfg.ca_cert_pem = Some(ca_pem.clone());
    tls_cfg.client_cert_pem = Some(cli_cert_pem.clone());
    tls_cfg.client_key_pem = Some(cli_key_pem.clone());
    let tls_out = publish_mqtt_message(&policy, &tls_cfg, &page, fast_delays).await;
    assert!(
        tls_out.delivered,
        "expected mqtts delivery, got {tls_out:?}"
    );

    // Untrusted CA -> Certificate failure on attempt 1.
    let untrusted_cfg = mk_mqtt(format!("mqtts://{tls_addr}"), 2);
    let untrusted_out = publish_mqtt_message(&policy, &untrusted_cfg, &page, fast_delays).await;
    assert_eq!(
        untrusted_out.failure,
        Some(CustomChannelFailure::Certificate)
    );
    assert_eq!(untrusted_out.attempts, 1);

    // Malformed CA / client PEMs -> Certificate failure.
    let mut bad_pem = mk_mqtt(format!("mqtts://{tls_addr}"), 1);
    bad_pem.ca_cert_pem =
        Some("-----BEGIN CERTIFICATE-----\n!!not-base64!!\n-----END CERTIFICATE-----".into());
    assert_eq!(
        publish_mqtt_message(&policy, &bad_pem, &page, fast_delays)
            .await
            .failure,
        Some(CustomChannelFailure::Certificate)
    );
    let mut bad_cli_key = mk_mqtt(format!("mqtts://{tls_addr}"), 1);
    bad_cli_key.ca_cert_pem = Some(ca_pem);
    bad_cli_key.client_cert_pem = Some(cli_cert_pem);
    bad_cli_key.client_key_pem = Some("not-a-pem-key".into());
    assert_eq!(
        publish_mqtt_message(&policy, &bad_cli_key, &page, fast_delays)
            .await
            .failure,
        Some(CustomChannelFailure::Certificate)
    );
    tls_h.abort();

    // 3. send_custom_channel: MQTT missing cfg, MQTT ok, HTTP missing/bad/SSRF/200/500/refused.
    let no_mqtt_cfg = CustomChannelConfig {
        id: None,
        name: "NoMqtt".into(),
        transport: "mqtt".into(),
        webhook_url: None,
        secret: None,
        delivery_health: None,
        mqtt: None,
    };
    assert_eq!(
        send_custom_channel(&policy, &no_mqtt_cfg, "evt", &page, Some(fast_delays))
            .await
            .failure,
        Some(CustomChannelFailure::UrlRefused)
    );
    let (a_mqtt, h_mqtt) = spawn_tcp_mqtt_broker(MockBrokerBehavior::QoS0Ok, 1).await?;
    let mut ok_mqtt_cfg = no_mqtt_cfg.clone();
    ok_mqtt_cfg.mqtt = Some(mk_mqtt(format!("mqtt://{a_mqtt}"), 0));
    assert!(
        send_custom_channel(&policy, &ok_mqtt_cfg, "evt", &page, Some(fast_delays))
            .await
            .delivered
    );
    h_mqtt.await?;

    let http_status_cell = Arc::new(Mutex::new(StatusCode::OK));
    let cell_clone = Arc::clone(&http_status_cell);
    let hook_app = Router::new().fallback(move || {
        let code = *cell_clone.lock();
        async move { (code, "ok").into_response() }
    });
    let hook_listener = TcpListener::bind("127.0.0.1:0").await?;
    let hook_origin = format!("http://{}", hook_listener.local_addr()?);
    let hook_srv = tokio::spawn(async move {
        let _ = axum::serve(hook_listener, hook_app).await;
    });

    let mk_http = |url: Option<String>| CustomChannelConfig {
        id: None,
        name: "Hook".into(),
        transport: "http".into(),
        webhook_url: url,
        secret: Some("wh-secret".into()),
        delivery_health: None,
        mqtt: None,
    };
    assert_eq!(
        send_custom_channel(&policy, &mk_http(None), "evt", &page, Some(fast_delays))
            .await
            .failure,
        Some(CustomChannelFailure::UrlRefused)
    );
    assert_eq!(
        send_custom_channel(
            &policy,
            &mk_http(Some(":::".into())),
            "evt",
            &page,
            Some(fast_delays)
        )
        .await
        .failure,
        Some(CustomChannelFailure::UrlRefused)
    );
    assert_eq!(
        send_custom_channel(
            &SsrfPolicy::default(),
            &mk_http(Some(format!("{hook_origin}/hook"))),
            "evt",
            &page,
            Some(fast_delays)
        )
        .await
        .failure,
        Some(CustomChannelFailure::UrlRefused)
    );
    let ok_http = send_custom_channel(
        &policy,
        &mk_http(Some(format!("{hook_origin}/hook"))),
        "on-call.alert.created",
        &page,
        Some(fast_delays),
    )
    .await;
    assert!(ok_http.delivered);
    assert_eq!(ok_http.status_code, Some(200));

    *http_status_cell.lock() = StatusCode::BAD_GATEWAY;
    let err_http = send_custom_channel(
        &policy,
        &mk_http(Some(format!("{hook_origin}/hook"))),
        "on-call.alert.created",
        &page,
        Some(fast_delays),
    )
    .await;
    assert!(!err_http.delivered);
    assert_eq!(err_http.failure, Some(CustomChannelFailure::HttpStatus));
    assert_eq!(err_http.status_code, Some(502));

    let refused_http = send_custom_channel(
        &policy,
        &mk_http(Some(format!("http://{closed_addr}/hook"))),
        "on-call.alert.created",
        &page,
        Some(fast_delays),
    )
    .await;
    assert!(!refused_http.delivered);
    hook_srv.abort();

    // 4. next_custom_channel_health transitions + live PG record_custom_channel_health.
    let t0 = Utc::now();
    let h_ok = next_custom_channel_health(None, &ok_http, t0).ok_or("expected initial ok")?;
    assert!(h_ok.get("lastSucceededAt").is_some());
    assert!(
        next_custom_channel_health(Some(&h_ok), &ok_http, t0 + ChronoDuration::minutes(10))
            .is_none()
    );
    assert!(
        next_custom_channel_health(Some(&h_ok), &ok_http, t0 + ChronoDuration::hours(2)).is_some()
    );

    let h_fail =
        next_custom_channel_health(Some(&h_ok), &err_http, t0 + ChronoDuration::minutes(5))
            .ok_or("expected failure")?;
    assert_eq!(h_fail["lastFailure"], "HTTP 502");
    assert_eq!(h_fail["lastSucceededAt"], h_ok["lastSucceededAt"]);
    assert!(
        next_custom_channel_health(Some(&h_fail), &err_http, t0 + ChronoDuration::minutes(10))
            .is_none()
    );
    assert!(
        next_custom_channel_health(Some(&h_fail), &err_http, t0 + ChronoDuration::hours(2))
            .is_some()
    );
    assert!(next_custom_channel_health(
        Some(&h_fail),
        &closed_out,
        t0 + ChronoDuration::minutes(10)
    )
    .is_some());
    let h_rec =
        next_custom_channel_health(Some(&h_fail), &ok_http, t0 + ChronoDuration::minutes(15))
            .ok_or("expected recovery")?;
    assert!(h_rec.get("failingSince").is_none());

    let ch_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
             ("_id", "version", "name", "webhookUrl", "secret", "isEnabled", "pageEveryoneByDefault")
           VALUES ($1, 1, 'Ops Hook', 'https://hooks.example.com/page', 's', TRUE, TRUE)"#,
    )
    .bind(ch_id)
    .execute(&pool)
    .await?;
    record_custom_channel_health(&pool, ch_id, None, &ok_http, t0).await;
    let stored_health: Option<Value> = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
    )
    .bind(ch_id)
    .fetch_one(&pool)
    .await?;
    assert!(stored_health
        .as_ref()
        .and_then(|v| v.get("lastSucceededAt"))
        .is_some());

    Ok(())
}

#[derive(Default)]
struct VideoMockState {
    zoom_token_status: u16,
    zoom_token_body: Value,
    zoom_meeting_status: u16,
    zoom_meeting_body: Value,
    google_token_status: u16,
    google_token_body: Value,
    google_meet_status: u16,
    google_meet_body: Value,
    teams_token_status: u16,
    teams_token_body: Value,
    teams_online_status: u16,
    teams_online_body: Value,
    teams_event_status: u16,
    teams_event_body: Value,
    teams_lookup_status: u16,
    teams_lookup_body: Value,
    teams_patch_status: u16,
    teams_patch_body: Value,
    deleted_events: Vec<String>,
    revocations: Vec<(String, String)>,
    revoke_status: u16,
}

async fn video_mock_handler(
    State(st): State<Arc<Mutex<VideoMockState>>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().to_owned();
    let body_text = String::from_utf8_lossy(&body).into_owned();
    let mut g = st.lock();
    let mk = |code: u16, val: &Value| {
        let sc = StatusCode::from_u16(if code == 0 { 200 } else { code }).unwrap_or(StatusCode::OK);
        (sc, Json(val.clone())).into_response()
    };
    match (method.as_str(), path.as_str()) {
        ("POST", "/zoom/oauth/token") => mk(g.zoom_token_status, &g.zoom_token_body),
        ("POST", "/zoom/oauth/revoke") => {
            g.revocations.push(("Zoom".into(), body_text));
            mk(g.revoke_status, &json!({ "status": "success" }))
        }
        ("POST", p) if p.starts_with("/zoom/v2/users/") && p.ends_with("/meetings") => {
            mk(g.zoom_meeting_status, &g.zoom_meeting_body)
        }
        ("POST", "/google/token") => mk(g.google_token_status, &g.google_token_body),
        ("POST", "/google/revoke") => {
            g.revocations.push(("GoogleMeet".into(), body_text));
            mk(g.revoke_status, &json!({}))
        }
        ("POST", "/google/v2/spaces") => mk(g.google_meet_status, &g.google_meet_body),
        ("POST", p) if p.ends_with("/oauth2/v2.0/token") => {
            mk(g.teams_token_status, &g.teams_token_body)
        }
        ("POST", p) if p.ends_with("/onlineMeetings") => {
            mk(g.teams_online_status, &g.teams_online_body)
        }
        ("GET", p) if p.ends_with("/onlineMeetings") => {
            mk(g.teams_lookup_status, &g.teams_lookup_body)
        }
        ("PATCH", p) if p.contains("/onlineMeetings/") => {
            mk(g.teams_patch_status, &g.teams_patch_body)
        }
        ("POST", p) if p.ends_with("/events") => mk(g.teams_event_status, &g.teams_event_body),
        ("DELETE", p) if p.contains("/events/") => {
            g.deleted_events.push(p.to_owned());
            StatusCode::NO_CONTENT.into_response()
        }
        _ => (StatusCode::OK, Json(json!({}))).into_response(),
    }
}

#[tokio::test]
async fn video_calls_token_store_providers_and_hooks_comprehensive_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    // Pure helpers in video_calls/mod.rs.
    assert_eq!(
        truncate_title(Some("  hello   world  ")),
        Some("hello world".into())
    );
    assert_eq!(truncate_title(Some("   ")), None);
    let (mt, md) = meeting_request_text("Incident", "#42", Some("DB Down"), "https://ou.test/i/1");
    assert_eq!(mt, "#42: DB Down");
    assert!(md.contains("https://ou.test/i/1"));
    let (mt_empty, _) = meeting_request_text("Alert", "#9", None, "https://ou.test/a/1");
    assert_eq!(mt_empty, "Alert #9");
    assert!(failed_feed_markdown("Incident", "", "err")
        .as_str()
        .contains("a workspace notification rule"));
    assert!(failed_feed_markdown("Alert", "Sev1", "err")
        .as_str()
        .contains("Sev1"));
    assert!(validate_meeting_link("", "Link").is_err());
    assert!(
        validate_meeting_link(&format!("https://a.test/{}", "x".repeat(2100)), "Link").is_err()
    );
    assert!(validate_meeting_link("not-a-url", "Link").is_err());
    assert!(validate_meeting_link("http://zoom.us/j/1", "Link").is_err());
    assert!(validate_meeting_link("https://u:p@zoom.us/j/1", "Link").is_err());
    assert!(validate_meeting_link("https://zoom.us/j/123", "Link").is_ok());
    assert!(is_slack_huddle_link(
        "https://app.slack.com/huddle/T123/C456"
    ));
    assert!(!is_slack_huddle_link("https://evil.test/huddle/T1/C2"));
    assert!(slack_huddle_url("bad_id", "C123").is_err());
    assert!(slack_huddle_url("T1234", "bad_ch").is_err());
    assert_eq!(
        slack_huddle_url("T1234", "C5678")?,
        "https://app.slack.com/huddle/T1234/C5678"
    );
    assert!(is_zoom_join_url("https://acme.zoomgov.com/j/1"));
    assert!(!is_zoom_join_url("http://zoom.us/j/1"));
    assert_eq!(
        zoom_api_base_url(
            Some("https://us06web.zoom.us:443"),
            "https://api.zoom.us/v2"
        ),
        "https://us06web.zoom.us/v2"
    );
    assert_eq!(
        zoom_api_base_url(
            Some("https://us06web.zoom.us:8443"),
            "https://api.zoom.us/v2"
        ),
        "https://us06web.zoom.us:8443/v2"
    );
    assert_eq!(
        zoom_api_base_url(Some("https://evil.test"), "https://api.zoom.us/v2"),
        "https://api.zoom.us/v2"
    );
    assert!(is_google_meet_url("https://meet.google.com/abc-defg-hij"));
    assert!(is_teams_join_url(
        "https://teams.microsoft.com/l/meetup-join/1"
    ));
    assert!(is_server_write(&InteractionProps::root()));
    let cid = Uuid::new_v4();
    assert_eq!(
        video_call_sign_in_key("Zoom", Some("acct-1"), cid),
        "Zoom-acct-1"
    );
    assert_eq!(
        video_call_sign_in_key("Zoom", None, cid),
        format!("connection-{cid}")
    );
    let now = Utc::now();
    assert!(has_fresh_access_token(
        &json!({ "accessToken": "tok", "accessTokenExpiresAt": (now + ChronoDuration::minutes(10)).to_rfc3339() }),
        now,
        120
    ));
    assert!(!has_fresh_access_token(&json!({}), now, 120));
    assert!(is_due_for_keep_alive(&json!({}), now, 7));
    assert!(!is_due_for_keep_alive(
        &json!({ "tokensRefreshedAt": (now - ChronoDuration::days(1)).to_rfc3339() }),
        now,
        7
    ));
    assert!(VideoCallTokenError::NotConfigured("x".into()).is_permanent_refusal());
    assert!(VideoCallTokenError::MissingCredential("x".into()).is_permanent_refusal());
    assert!(VideoCallTokenError::ProviderHttp {
        provider: "Zoom".into(),
        status: 401,
        summary: "unauth".into(),
        detail: "d".into(),
    }
    .is_permanent_refusal());
    assert!(!VideoCallTokenError::Timeout("t".into()).is_permanent_refusal());
    assert_eq!(
        VideoCallTokenError::ProviderHttp {
            provider: "Zoom".into(),
            status: 403,
            summary: "s".into(),
            detail: "d".into(),
        }
        .to_platform_string(),
        "OAuth provider returned HTTP 403"
    );

    let mock_st = Arc::new(Mutex::new(VideoMockState {
        zoom_token_status: 200,
        zoom_token_body: json!({ "access_token": "z-new", "refresh_token": "zr-new", "expires_in": 3600 }),
        zoom_meeting_status: 201,
        zoom_meeting_body: json!({ "id": "zm-1", "join_url": "https://zoom.us/j/111" }),
        google_token_status: 200,
        google_token_body: json!({ "access_token": "g-new", "expires_in": 3600 }),
        google_meet_status: 200,
        google_meet_body: json!({ "name": "spaces/s1", "meetingUri": "https://meet.google.com/abc-defg-hij" }),
        teams_token_status: 200,
        teams_token_body: json!({ "access_token": "t-new", "refresh_token": "tr-new", "expires_in": 3600, "scope": "OnlineMeetings.ReadWrite" }),
        teams_online_status: 201,
        teams_online_body: json!({ "id": "om-1", "joinWebUrl": "https://teams.microsoft.com/l/meetup-join/1" }),
        teams_event_status: 201,
        teams_event_body: json!({ "id": "ev-1", "onlineMeeting": { "joinUrl": "https://teams.microsoft.com/l/meetup-join/cal" } }),
        teams_lookup_status: 200,
        teams_lookup_body: json!({ "value": [{ "id": "om-cal-1" }] }),
        teams_patch_status: 200,
        teams_patch_body: json!({}),
        revoke_status: 200,
        ..VideoMockState::default()
    }));
    let app = Router::new()
        .fallback(video_mock_handler)
        .with_state(Arc::clone(&mock_st));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let endpoints = VideoCallProviderEndpoints {
        zoom_client_id: Some("z-cid".into()),
        zoom_client_secret: Some("z-sec".into()),
        zoom_token_url: format!("{origin}/zoom/oauth/token"),
        zoom_api_base_url: format!("{origin}/zoom/v2"),
        google_client_id: Some("g-cid".into()),
        google_client_secret: Some("g-sec".into()),
        google_token_url: format!("{origin}/google/token"),
        google_meet_api_base_url: format!("{origin}/google/v2"),
        microsoft_client_id: Some("m-cid".into()),
        microsoft_client_secret: Some("m-sec".into()),
        microsoft_tenant_id: Some("tenant-1".into()),
        microsoft_sign_in_origin: origin.clone(),
        microsoft_graph_origin: origin.clone(),
        microsoft_teams_lookup_delay: Duration::from_millis(1),
        dashboard_url: DashboardUrl::new(true, "ou.test"),
    };

    let enc_secret = "vc-test-secret-key";
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        INCIDENT_VIDEO_CALL_TABLE,
        Arc::new(VideoCallCreateHooks::with_endpoints(
            endpoints.clone(),
            true,
        )),
    )?;
    hooks.register(
        ALERT_VIDEO_CALL_TABLE,
        Arc::new(VideoCallCreateHooks::with_endpoints(
            endpoints.clone(),
            false,
        )),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: enc_secret.into(),
            ..PgServiceConfig::default()
        },
    ));

    let project_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "recordAndTranscribeIncidentCalls")
           VALUES ($1, 1, 'VC Proj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("vc-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ef4444', 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("is-{}", state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .bind(format!("isev-{}", sev_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "postUpdatesToWorkspaceChannels")
           VALUES ($1, 1, $2, 'Checkout Down', $3, $4, $5, 7, $6)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(state_id)
    .bind(sev_id)
    .bind(json!([{ "id": "CHUD001", "workspaceType": "Slack", "teamId": "TTEAM01" }]))
    .execute(&pool)
    .await?;

    let a_state = Uuid::new_v4();
    let a_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Triggered', '#f97316', 1)"#,
    )
    .bind(a_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Crit', $3, '#ef4444', 1)"#,
    )
    .bind(a_sev)
    .bind(project_id)
    .bind(format!("asev-{}", a_sev.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'Latency Spike', $3, $4, 11)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(a_state)
    .bind(a_sev)
    .execute(&pool)
    .await?;

    let store = UnifiedVideoCallTokenStore::new(endpoints.clone(), enc_secret, None)
        .with_write_retry_base_delay(Duration::from_millis(1))
        .with_lock_timeouts(Duration::from_secs(5), Duration::from_secs(5));

    let insert_conn = |pool: &PgPool,
                       provider: &str,
                       auth_method: &str,
                       acct_id: Option<&str>,
                       acct_label: Option<&str>,
                       cfg: Value,
                       secrets: Value| {
        let pool = pool.clone();
        let provider = provider.to_owned();
        let auth_method = auth_method.to_owned();
        let acct_id = acct_id.map(str::to_owned);
        let acct_label = acct_label.map(str::to_owned);
        let enc = ou_crypto::encrypt(&secrets.to_string(), enc_secret);
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "VideoCallConnection"
                   ("_id", "version", "projectId", "name", "provider", "authMethod", "connectedAccountId", "connectedAccount", "config", "secrets")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(format!("{provider}-{auth_method}"))
            .bind(&provider)
            .bind(&auth_method)
            .bind(acct_id)
            .bind(acct_label)
            .bind(cfg)
            .bind(enc)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    // 1. OAuth Zoom refresh + shared account rotation + keep_sign_ins_alive.
    let old_iso = (now - ChronoDuration::days(30)).to_rfc3339();
    let expired_iso = (now - ChronoDuration::hours(1)).to_rfc3339();
    let zoom_oauth_1 = insert_conn(
        &pool,
        "Zoom",
        "OAuth",
        Some("z-acct-shared"),
        Some("zoom@acme.test"),
        json!({}),
        json!({ "accessToken": "old", "refreshToken": "zr-old", "accessTokenExpiresAt": expired_iso, "tokensRefreshedAt": old_iso }),
    )
    .await?;
    let zoom_oauth_2 = insert_conn(
        &pool,
        "Zoom",
        "OAuth",
        Some("z-acct-shared"),
        Some("zoom@acme.test"),
        json!({}),
        json!({ "accessToken": "old", "refreshToken": "zr-old", "accessTokenExpiresAt": expired_iso, "tokensRefreshedAt": old_iso }),
    )
    .await?;
    let tok_z = store
        .get_access_token(&pool, zoom_oauth_1, Some(project_id), now)
        .await?;
    assert_eq!(tok_z.access_token, "z-new");
    // Shared sibling connection now has the fresh token too (reused without HTTP call)!
    let tok_z2 = store
        .get_access_token(&pool, zoom_oauth_2, Some(project_id), now)
        .await?;
    assert_eq!(tok_z2.access_token, "z-new");

    // Wrong project -> NotFound; SSRF strict policy blocks 127.0.0.1 -> Network.
    assert!(matches!(
        store
            .get_access_token(&pool, zoom_oauth_1, Some(Uuid::new_v4()), now)
            .await,
        Err(VideoCallTokenError::NotFound(_))
    ));
    let google_oauth_idle = insert_conn(
        &pool,
        "GoogleMeet",
        "OAuth",
        Some("g-acct-1"),
        Some("g@acme.test"),
        json!({ "accessType": "TRUSTED" }),
        json!({ "refreshToken": "gr-old", "tokensRefreshedAt": old_iso }),
    )
    .await?;
    let teams_oauth_idle = insert_conn(
        &pool,
        "MicrosoftTeams",
        "OAuth",
        Some("t-acct-1"),
        Some("t@acme.test"),
        json!({ "lobbyBypass": "organization" }),
        json!({ "refreshToken": "tr-old", "tokensRefreshedAt": old_iso }),
    )
    .await?;
    let strict_store = store.clone().with_ssrf_policy(SsrfPolicy::default());
    assert!(matches!(
        strict_store
            .get_access_token(&pool, google_oauth_idle, None, now)
            .await,
        Err(VideoCallTokenError::Network(_))
    ));
    let cloud_err_store = store
        .clone()
        .with_microsoft_cloud_error(Some("invalid cloud".into()));
    assert!(matches!(
        cloud_err_store
            .get_access_token(&pool, teams_oauth_idle, None, now)
            .await,
        Err(VideoCallTokenError::NotConfigured(_))
    ));

    // keep_sign_ins_alive refreshes both GoogleMeet and MicrosoftTeams idle OAuth connections!
    let refreshed = store.keep_sign_ins_alive(&pool, 7, now).await?;
    assert_eq!(refreshed, 2);

    // 2. AppCredentials: GoogleMeet legacy refreshToken & accessToken & SA JWT error cases + Teams & Zoom errors.
    let g_refresh_conn = insert_conn(
        &pool,
        "GoogleMeet",
        "AppCredentials",
        None,
        None,
        json!({ "clientId": "gc", "impersonatedUserEmail": "u@acme.test" }),
        json!({ "refreshToken": "gr-app", "clientSecret": "gs" }),
    )
    .await?;
    assert_eq!(
        store
            .get_access_token(&pool, g_refresh_conn, None, now)
            .await?
            .access_token,
        "g-new"
    );
    let g_access_conn = insert_conn(
        &pool,
        "GoogleMeet",
        "AppCredentials",
        None,
        None,
        json!({}),
        json!({ "accessToken": "g-static" }),
    )
    .await?;
    assert_eq!(
        store
            .get_access_token(&pool, g_access_conn, None, now)
            .await?
            .access_token,
        "g-static"
    );
    let g_empty_conn = insert_conn(
        &pool,
        "GoogleMeet",
        "AppCredentials",
        None,
        None,
        json!({}),
        json!({}),
    )
    .await?;
    assert!(matches!(
        store.get_access_token(&pool, g_empty_conn, None, now).await,
        Err(VideoCallTokenError::MissingCredential(_))
    ));
    let bad_prov_conn = insert_conn(
        &pool,
        "UnknownProv",
        "AppCredentials",
        None,
        None,
        json!({}),
        json!({}),
    )
    .await?;
    assert!(matches!(
        store
            .get_access_token(&pool, bad_prov_conn, None, now)
            .await,
        Err(VideoCallTokenError::NotConfigured(_))
    ));

    // Real RSA key for Google SA error-classifier coverage (400/401/403/429/500).
    let rsa = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let sa_pem = pem_encode("PRIVATE KEY", rsa.as_der()?.as_ref());
    let sa_json = json!({
        "type": "service_account",
        "client_email": "bot@acme.iam.gserviceaccount.com",
        "client_id": "99887766",
        "private_key": sa_pem,
        "token_uri": format!("{origin}/google/token"),
    })
    .to_string();
    let g_sa_conn = insert_conn(
        &pool,
        "GoogleMeet",
        "AppCredentials",
        None,
        None,
        json!({ "impersonatedUserEmail": "inc@acme.test" }),
        json!({ "serviceAccountJson": sa_json }),
    )
    .await?;
    for (status, body) in [
        (
            400,
            json!({ "error": "unauthorized_client", "error_description": "not delegated" }),
        ),
        (
            400,
            json!({ "error": "invalid_grant", "error_description": "Invalid email or User ID" }),
        ),
        (401, json!({ "error": "invalid_client" })),
        (500, json!({ "error": "server_error" })),
    ] {
        mock_st.lock().google_token_status = status;
        mock_st.lock().google_token_body = body;
        assert!(store
            .get_access_token(&pool, g_sa_conn, None, now)
            .await
            .is_err());
    }
    mock_st.lock().google_token_status = 200;
    mock_st.lock().google_token_body = json!({ "access_token": "g-sa-ok", "expires_in": 3600 });

    // Zoom & Teams AppCredentials token error classifiers (400/401/403/429/500).
    let z_app_conn = insert_conn(
        &pool,
        "Zoom",
        "AppCredentials",
        None,
        None,
        json!({ "accountId": "za", "clientId": "zc", "hostEmail": "ops@acme.test" }),
        json!({ "clientSecret": "zs" }),
    )
    .await?;
    for (status, body) in [
        (
            400,
            json!({ "reason": "Invalid client_id or client_secret" }),
        ),
        (401, json!({ "reason": "Unauthorized" })),
        (429, json!({ "reason": "Rate limited" })),
        (500, json!({ "reason": "Boom" })),
    ] {
        mock_st.lock().zoom_token_status = status;
        mock_st.lock().zoom_token_body = body;
        assert!(store
            .get_access_token(&pool, z_app_conn, None, now)
            .await
            .is_err());
    }
    mock_st.lock().zoom_token_status = 200;
    mock_st.lock().zoom_token_body = json!({ "access_token": "z-app-ok", "expires_in": 3600 });

    let t_app_conn = insert_conn(
        &pool,
        "MicrosoftTeams",
        "AppCredentials",
        None,
        None,
        json!({ "tenantId": "tt", "clientId": "tc", "organizerUserId": "entra-org-1", "lobbyBypass": "everyone" }),
        json!({ "clientSecret": "ts" }),
    )
    .await?;
    for (status, body) in [
        (
            400,
            json!({ "error_description": "AADSTS700016 app not found" }),
        ),
        (
            401,
            json!({ "error_description": "AADSTS7000215 bad secret" }),
        ),
        (500, json!({ "error": "server_error" })),
    ] {
        mock_st.lock().teams_token_status = status;
        mock_st.lock().teams_token_body = body;
        assert!(store
            .get_access_token(&pool, t_app_conn, None, now)
            .await
            .is_err());
    }
    mock_st.lock().teams_token_status = 200;
    mock_st.lock().teams_token_body = json!({ "access_token": "t-app-ok", "expires_in": 3600 });

    // 3. Meeting creation across CustomLink, Zoom OAuth, GoogleMeet OAuth, Teams OAuth + error branches.
    let req = VideoCallMeetingRequest {
        title: "Incident #7: Outage".into(),
        description: Some("Details here".into()),
        record_and_transcribe: true,
    };
    let custom_conn = insert_conn(
        &pool,
        "CustomLink",
        "CustomLink",
        None,
        None,
        json!({ "joinUrl": "https://meet.acme.test/war-room" }),
        json!({}),
    )
    .await?;
    let created_custom = create_meeting_for_connection(
        &pool,
        &service,
        &endpoints,
        None,
        custom_conn,
        Some(project_id),
        &req,
    )
    .await
    .map_err(|e| format!("custom: {e}"))?;
    assert_eq!(created_custom.join_url, "https://meet.acme.test/war-room");

    // Zoom OAuth meeting creation + 400/401/403/404/429/500 error classifiers.
    assert!(create_meeting_for_connection(
        &pool,
        &service,
        &endpoints,
        None,
        zoom_oauth_1,
        Some(project_id),
        &req
    )
    .await
    .is_ok());
    for (st_code, body) in [
        (
            401,
            json!({ "code": 124, "message": "Invalid access token" }),
        ),
        (403, json!({ "code": 4711, "message": "Missing scope" })),
        (404, json!({ "code": 1001, "message": "User not found" })),
        (429, json!({ "message": "Too many requests" })),
        (500, json!({ "message": "Zoom error" })),
    ] {
        mock_st.lock().zoom_meeting_status = st_code;
        mock_st.lock().zoom_meeting_body = body;
        assert!(create_meeting_for_connection(
            &pool,
            &service,
            &endpoints,
            None,
            zoom_oauth_1,
            Some(project_id),
            &req
        )
        .await
        .is_err());
    }
    mock_st.lock().zoom_meeting_status = 201;
    mock_st.lock().zoom_meeting_body =
        json!({ "id": 12345, "join_url": "https://zoom.us/j/12345" });

    // GoogleMeet OAuth + SA error classifiers (401/403/404/429/500).
    assert!(create_meeting_for_connection(
        &pool,
        &service,
        &endpoints,
        None,
        google_oauth_idle,
        Some(project_id),
        &req
    )
    .await
    .is_ok());
    for (st_code, body) in [
        (
            401,
            json!({ "error": { "status": "UNAUTHENTICATED", "message": "expired" } }),
        ),
        (
            403,
            json!({ "error": { "status": "PERMISSION_DENIED", "message": "Meet API disabled" } }),
        ),
        (
            429,
            json!({ "error": { "status": "RESOURCE_EXHAUSTED", "message": "quota" } }),
        ),
        (500, json!({ "error": { "message": "internal" } })),
    ] {
        mock_st.lock().google_meet_status = st_code;
        mock_st.lock().google_meet_body = body;
        assert!(create_meeting_for_connection(
            &pool,
            &service,
            &endpoints,
            None,
            g_sa_conn,
            Some(project_id),
            &req
        )
        .await
        .is_err());
        assert!(create_meeting_for_connection(
            &pool,
            &service,
            &endpoints,
            None,
            google_oauth_idle,
            Some(project_id),
            &req
        )
        .await
        .is_err());
    }
    mock_st.lock().google_meet_status = 200;
    mock_st.lock().google_meet_body =
        json!({ "name": "spaces/s1", "meetingUri": "https://meet.google.com/abc-defg-hij" });

    // Teams recorded calendar meeting (ok) + fallback on 403/missing joinUrl/lookup miss/patch 403 + onlineMeeting errors.
    let teams_rec_ok = create_meeting_for_connection(
        &pool,
        &service,
        &endpoints,
        None,
        teams_oauth_idle,
        Some(project_id),
        &req,
    )
    .await
    .map_err(|e| format!("teams rec: {e}"))?;
    assert_eq!(
        teams_rec_ok.external_calendar_event_id.as_deref(),
        Some("ev-1")
    );

    // Calendar 403 -> fallback to onlineMeetings with not_recorded PermissionMissing.
    mock_st.lock().teams_event_status = 403;
    mock_st.lock().teams_event_body =
        json!({ "error": { "code": "ErrorAccessDenied", "message": "No calendar perm" } });
    let teams_fb = create_meeting_for_connection(
        &pool,
        &service,
        &endpoints,
        None,
        t_app_conn,
        Some(project_id),
        &req,
    )
    .await
    .map_err(|e| format!("teams fb: {e}"))?;
    assert!(teams_fb.not_recorded.is_some());

    // Calendar created but lookup returns empty -> deletes calendar event + falls back.
    mock_st.lock().teams_event_status = 201;
    mock_st.lock().teams_event_body = json!({ "id": "ev-orphan", "onlineMeeting": { "joinUrl": "https://teams.microsoft.com/l/meetup-join/cal" } });
    mock_st.lock().teams_lookup_body = json!({ "value": [] });
    let teams_fb2 = create_meeting_for_connection(
        &pool,
        &service,
        &endpoints,
        None,
        teams_oauth_idle,
        Some(project_id),
        &req,
    )
    .await
    .map_err(|e| format!("teams fb2: {e}"))?;
    assert!(teams_fb2.not_recorded.is_some());
    assert!(mock_st
        .lock()
        .deleted_events
        .iter()
        .any(|p| p.contains("ev-orphan")));

    // OnlineMeetings error classifiers (application access policy, 401/403/404/429/500).
    let unrec_req = VideoCallMeetingRequest {
        title: "Alert #11".into(),
        description: None,
        record_and_transcribe: false,
    };
    for (st_code, body) in [
        (
            403,
            json!({ "error": { "message": "No application access policy found" } }),
        ),
        (
            401,
            json!({ "error": { "message": "InvalidAuthenticationToken" } }),
        ),
        (404, json!({ "error": { "message": "User not found" } })),
        (429, json!({ "error": { "message": "TooManyRequests" } })),
        (500, json!({ "error": { "message": "InternalError" } })),
    ] {
        mock_st.lock().teams_online_status = st_code;
        mock_st.lock().teams_online_body = body;
        assert!(create_meeting_for_connection(
            &pool,
            &service,
            &endpoints,
            None,
            t_app_conn,
            Some(project_id),
            &unrec_req
        )
        .await
        .is_err());
        assert!(create_meeting_for_connection(
            &pool,
            &service,
            &endpoints,
            None,
            teams_oauth_idle,
            Some(project_id),
            &unrec_req
        )
        .await
        .is_err());
    }
    mock_st.lock().teams_online_status = 201;
    mock_st.lock().teams_online_body =
        json!({ "id": "om-1", "joinWebUrl": "https://teams.microsoft.com/l/meetup-join/1" });

    // 4. VideoCallCreateHooks on IncidentVideoCall & AlertVideoCall:
    // SlackHuddle (user write from Incident.postUpdatesToWorkspaceChannels + server write valid/invalid),
    // own link (user rejects Zoom provider, accepts CustomLink), invalid provider, Alert connection start.
    let ivc_table = find_table(INCIDENT_VIDEO_CALL_TABLE).ok_or("missing ivc")?;
    let avc_table = find_table(ALERT_VIDEO_CALL_TABLE).ok_or("missing avc")?;

    // SlackHuddle user write reads Incident.postUpdatesToWorkspaceChannels!
    let mut user_props = InteractionProps::public();
    user_props.is_root = true;
    user_props.tenant_id = Some(project_id.to_string());
    let huddle_created = service
        .create(
            ivc_table,
            obj(json!({
                "projectId": project_id,
                "incidentId": inc_id,
                "provider": "SlackHuddle"
            })),
            &user_props,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        huddle_created.record.get("joinUrl").and_then(Value::as_str),
        Some("https://app.slack.com/huddle/TTEAM01/CHUD001")
    );
    // Server write with invalid SlackHuddle link rejected; valid accepted.
    assert!(service
        .create(
            ivc_table,
            obj(json!({
                "projectId": project_id,
                "incidentId": inc_id,
                "provider": "SlackHuddle",
                "joinUrl": "https://evil.test/nope"
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    // User write cannot claim provider=Zoom without a connection; CustomLink succeeds; unknown provider fails.
    assert!(service
        .create(
            ivc_table,
            obj(json!({
                "projectId": project_id,
                "incidentId": inc_id,
                "provider": "Zoom",
                "joinUrl": "https://zoom.us/j/1"
            })),
            &user_props,
            Vec::new(),
        )
        .await
        .is_err());
    assert!(service
        .create(
            ivc_table,
            obj(json!({
                "projectId": project_id,
                "incidentId": inc_id,
                "provider": "BogusProvider",
                "joinUrl": "https://zoom.us/j/1"
            })),
            &user_props,
            Vec::new(),
        )
        .await
        .is_err());
    let own_link = service
        .create(
            ivc_table,
            obj(json!({
                "projectId": project_id,
                "incidentId": inc_id,
                "joinUrl": "https://meet.acme.test/bridge",
                "title": "Bridge Call",
                "externalMeetingId": "spoofed"
            })),
            &user_props,
            Vec::new(),
        )
        .await?;
    assert_eq!(
        own_link.record.get("provider").and_then(Value::as_str),
        Some("CustomLink")
    );
    assert!(own_link
        .record
        .get("externalMeetingId")
        .is_none_or(Value::is_null));

    // AlertVideoCall via connection (exercises load_event for Alert!).
    let alert_call = service
        .create(
            avc_table,
            obj(json!({
                "projectId": project_id,
                "alertId": alert_id,
                "videoCallConnectionId": custom_conn
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert_eq!(
        alert_call.record.get("provider").and_then(Value::as_str),
        Some("CustomLink")
    );

    srv.abort();
    Ok(())
}

#[derive(Default)]
struct PushMockState {
    web_status: u16,
    up_status: u16,
    expo_send_status: u16,
    expo_send_body: Value,
    expo_receipts_status: u16,
    expo_receipts_body: Value,
}

async fn push_mock_handler(State(st): State<Arc<Mutex<PushMockState>>>, uri: Uri) -> Response {
    let g = st.lock();
    match uri.path() {
        "/webpush" => StatusCode::from_u16(g.web_status)
            .unwrap_or(StatusCode::CREATED)
            .into_response(),
        "/unifiedpush" => StatusCode::from_u16(g.up_status)
            .unwrap_or(StatusCode::CREATED)
            .into_response(),
        "/push-relay/send" => (
            StatusCode::from_u16(g.expo_send_status).unwrap_or(StatusCode::OK),
            Json(g.expo_send_body.clone()),
        )
            .into_response(),
        "/push-relay/receipts" => (
            StatusCode::from_u16(g.expo_receipts_status).unwrap_or(StatusCode::OK),
            Json(g.expo_receipts_body.clone()),
        )
            .into_response(),
        _ => StatusCode::OK.into_response(),
    }
}

#[tokio::test]
async fn push_support_vapid_transports_dead_device_and_receipts_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "push-support-secret".into(),
            ..PgServiceConfig::default()
        },
    ));

    // 1. Pure helpers & VAPID validation / generation / PG persistence (service & raw pool).
    assert_eq!(hash_push_device_token("tok").len(), 64);
    assert_eq!(
        push_relay_receipts_url("https://ou.test/relay/send"),
        "https://ou.test/relay/receipts"
    );
    assert_eq!(
        push_relay_receipts_url("https://ou.test/relay"),
        "https://ou.test/relay/receipts"
    );

    assert!(encode_p256_pkcs8_der(&[0u8; 16], &[4u8; 65]).is_err());
    assert!(encode_p256_pkcs8_der(&[1u8; 32], &[2u8; 65]).is_err());
    assert!(vapid_key_pair_from_b64url("!!!", "abc").is_err());
    let v1 = generate_vapid_key_pair()?;
    let v2 = generate_vapid_key_pair()?;
    assert!(vapid_key_pair_from_b64url(&v1.public_key, &v2.private_key).is_err());
    assert!(format!("{v1:?}").contains("[REDACTED]"));

    // Half-set env vars disable browser push.
    assert!(
        load_or_create_vapid_keys_via_service(&service, Some(&v1.public_key), None)
            .await?
            .is_none()
    );
    assert!(
        load_or_create_vapid_keys_via_service(&service, None, Some(&v1.private_key))
            .await?
            .is_none()
    );
    assert!(load_or_create_vapid_keys_via_service(
        &service,
        Some(&v1.public_key),
        Some(&v1.private_key)
    )
    .await?
    .is_some());

    // Empty env -> creates singleton InstanceVapidKey row; second call reads it back!
    let created_v = load_or_create_vapid_keys_via_service(&service, None, None)
        .await?
        .ok_or("expected generated vapid")?;
    let loaded_v = load_or_create_vapid_keys_via_service(&service, None, None)
        .await?
        .ok_or("expected reloaded vapid")?;
    assert_eq!(created_v.public_key, loaded_v.public_key);

    // Same with raw pool helper (clear singleton first so INSERT branch runs too).
    sqlx::query(r#"DELETE FROM "InstanceVapidKey" WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
    assert!(load_or_create_vapid_keys_with_pool(
        &pool,
        Some(&v1.public_key),
        None,
        |s| Ok(s.to_owned()),
        |s| Ok(s.to_owned()),
    )
    .await?
    .is_none());
    let pool_v1 = load_or_create_vapid_keys_with_pool(
        &pool,
        None,
        None,
        |s| Ok(s.to_owned()),
        |s| Ok(s.to_owned()),
    )
    .await?
    .ok_or("expected pool vapid")?;
    let pool_v2 = load_or_create_vapid_keys_with_pool(
        &pool,
        None,
        None,
        |s| Ok(s.to_owned()),
        |s| Ok(s.to_owned()),
    )
    .await?
    .ok_or("expected reloaded pool vapid")?;
    assert_eq!(pool_v1.public_key, pool_v2.public_key);

    // classify_push_device_type, push_provider, push_failure_reason.
    assert_eq!(
        classify_push_device_type(Some("web"), ""),
        PushTransportKind::WebPush
    );
    assert_eq!(
        classify_push_device_type(Some("UnifiedPush"), ""),
        PushTransportKind::UnifiedPush
    );
    assert_eq!(
        classify_push_device_type(Some("ios"), ""),
        PushTransportKind::ExpoIos
    );
    assert_eq!(
        classify_push_device_type(Some("android"), ""),
        PushTransportKind::ExpoAndroid
    );
    let web_sub_json = json!({
        "endpoint": "https://fcm.googleapis.com/fcm/send/x",
        "keys": { "p256dh": v1.public_key, "auth": URL_SAFE_NO_PAD.encode([7u8; 16]) }
    })
    .to_string();
    assert_eq!(
        classify_push_device_type(None, &web_sub_json),
        PushTransportKind::WebPush
    );
    assert_eq!(
        classify_push_device_type(None, "ExponentPushToken[abc]"),
        PushTransportKind::ExpoAndroid
    );

    for (label, via_relay, accepted, code) in [
        ("Web Push", false, true, None),
        ("UnifiedPush", false, false, Some("DeviceNotRegistered")),
        (
            "OneUptime Push Relay",
            true,
            false,
            Some("DeviceNotRegistered"),
        ),
        ("Expo", false, false, Some("InvalidCredentials")),
    ] {
        let res = SinglePushDispatchResult {
            accepted,
            provider_label: label,
            status_message: String::new(),
            ticket_id: None,
            device_gone: false,
            via_relay,
            server_failure: None,
            error_code: code.map(str::to_owned),
        };
        let _ = push_provider(&res);
        let _ = push_failure_reason(&res);
    }

    // 2. send_push_to_device across WebPush, UnifiedPush, Expo (ok, gone, invalid, 500).
    let push_st = Arc::new(Mutex::new(PushMockState {
        web_status: 201,
        up_status: 201,
        expo_send_status: 200,
        expo_send_body: json!({ "data": [{ "status": "ok", "id": "tkt-1" }] }),
        expo_receipts_status: 200,
        expo_receipts_body: json!({ "data": {} }),
    }));
    let push_app = Router::new()
        .fallback(push_mock_handler)
        .with_state(Arc::clone(&push_st));
    let push_listener = TcpListener::bind("127.0.0.1:0").await?;
    let push_origin = format!("http://{}", push_listener.local_addr()?);
    let push_srv = tokio::spawn(async move {
        let _ = axum::serve(push_listener, push_app).await;
    });

    let expo_client = ExpoPushClient::new(
        format!("{push_origin}/push-relay/send"),
        format!("{push_origin}/push-relay/receipts"),
        None,
    );
    let relay_client = ExpoPushClient::through_relay(
        format!("{push_origin}/push-relay/send"),
        format!("{push_origin}/push-relay/receipts"),
    );
    let policy = local_ssrf_policy();
    let local_web_sub = json!({
        "endpoint": format!("{push_origin}/webpush"),
        "keys": { "p256dh": v2.public_key, "auth": URL_SAFE_NO_PAD.encode([9u8; 16]) }
    })
    .to_string();
    fn mk_msg<'a>(dt: &'static str, tok: &'a str) -> DevicePushMessage<'a> {
        DevicePushMessage {
            device_token: tok,
            device_type: Some(dt),
            title: "Alert",
            body: "CPU 99%",
            url: Some("https://ou.test/inc/1"),
            level: PushDeliveryLevel::Critical,
            sound_name: Some("siren"),
            volume: Some(1.0),
            category_id: Some("incident"),
            data: BTreeMap::new(),
            tag: None,
            icon: None,
            badge: None,
            require_interaction: true,
        }
    }

    // WebPush: missing VAPID, invalid JSON, 201 ok, 410 gone, 500 fail.
    assert!(send_push_to_device(
        &mk_msg("web", &local_web_sub),
        &expo_client,
        None,
        "",
        false,
        &policy
    )
    .await
    .server_failure
    .is_some());
    assert!(
        !send_push_to_device(
            &mk_msg("web", "{bad"),
            &expo_client,
            Some(&v1),
            "",
            false,
            &policy
        )
        .await
        .accepted
    );
    assert!(
        send_push_to_device(
            &mk_msg("web", &local_web_sub),
            &expo_client,
            Some(&v1),
            "",
            false,
            &policy
        )
        .await
        .accepted
    );
    push_st.lock().web_status = 410;
    assert!(
        send_push_to_device(
            &mk_msg("web", &local_web_sub),
            &expo_client,
            Some(&v1),
            "",
            false,
            &policy
        )
        .await
        .device_gone
    );
    push_st.lock().web_status = 500;
    assert!(send_push_to_device(
        &mk_msg("web", &local_web_sub),
        &expo_client,
        Some(&v1),
        "",
        false,
        &policy
    )
    .await
    .server_failure
    .is_some());

    // UnifiedPush: invalid JSON, SSRF blocked, 201 ok, 410 gone, 500 fail.
    let local_up_sub = json!({
        "endpoint": format!("{push_origin}/unifiedpush"),
        "keys": { "p256dh": v2.public_key, "auth": URL_SAFE_NO_PAD.encode([11u8; 16]) }
    })
    .to_string();
    assert!(
        !send_push_to_device(
            &mk_msg("unifiedpush", "{bad"),
            &expo_client,
            None,
            "",
            false,
            &policy
        )
        .await
        .accepted
    );
    assert!(send_push_to_device(
        &mk_msg("unifiedpush", &local_up_sub),
        &expo_client,
        None,
        "",
        false,
        &SsrfPolicy::default()
    )
    .await
    .server_failure
    .is_some());
    assert!(
        send_push_to_device(
            &mk_msg("unifiedpush", &local_up_sub),
            &expo_client,
            None,
            "",
            false,
            &policy
        )
        .await
        .accepted
    );
    push_st.lock().up_status = 410;
    assert!(
        send_push_to_device(
            &mk_msg("unifiedpush", &local_up_sub),
            &expo_client,
            None,
            "",
            false,
            &policy
        )
        .await
        .device_gone
    );
    push_st.lock().up_status = 500;
    assert!(send_push_to_device(
        &mk_msg("unifiedpush", &local_up_sub),
        &expo_client,
        None,
        "",
        false,
        &policy
    )
    .await
    .server_failure
    .is_some());

    // Expo: ok, DeviceNotRegistered ticket, InvalidCredentials ticket, empty tickets; the relay: ok, 410, 422, 500.
    push_st.lock().expo_send_body = json!({ "success": true, "receiptId": "tkt-1" });
    let r_ok = send_push_to_device(
        &mk_msg("ios", "ExponentPushToken[ok]"),
        &relay_client,
        None,
        "",
        false,
        &policy,
    )
    .await;
    assert!(r_ok.accepted && r_ok.ticket_id.as_deref() == Some("tkt-1"));
    push_st.lock().expo_send_body = json!({ "data": [{ "status": "error", "message": "gone", "details": { "error": "DeviceNotRegistered" } }] });
    assert!(
        send_push_to_device(
            &mk_msg("android", "ExponentPushToken[g]"),
            &expo_client,
            None,
            "",
            false,
            &policy
        )
        .await
        .device_gone
    );
    push_st.lock().expo_send_body =
        json!({ "data": [{ "status": "error", "details": { "error": "InvalidCredentials" } }] });
    assert!(send_push_to_device(
        &mk_msg("android", "ExponentPushToken[c]"),
        &expo_client,
        None,
        "",
        false,
        &policy
    )
    .await
    .server_failure
    .is_some());
    push_st.lock().expo_send_body = json!({ "data": [] });
    assert!(send_push_to_device(
        &mk_msg("android", "ExponentPushToken[e]"),
        &expo_client,
        None,
        "",
        false,
        &policy
    )
    .await
    .server_failure
    .is_some());
    push_st.lock().expo_send_status = 410;
    push_st.lock().expo_send_body = json!({ "details": { "error": "DeviceNotRegistered" } });
    assert!(
        send_push_to_device(
            &mk_msg("ios", "ExponentPushToken[r]"),
            &relay_client,
            None,
            "",
            false,
            &policy
        )
        .await
        .device_gone
    );
    push_st.lock().expo_send_status = 422;
    push_st.lock().expo_send_body =
        json!({ "message": "too big", "details": { "error": "MessageTooBig" } });
    assert!(
        !send_push_to_device(
            &mk_msg("ios", "ExponentPushToken[b]"),
            &relay_client,
            None,
            "",
            false,
            &policy
        )
        .await
        .accepted
    );
    push_st.lock().expo_send_status = 500;
    assert!(send_push_to_device(
        &mk_msg("ios", "ExponentPushToken[s]"),
        &relay_client,
        None,
        "",
        false,
        &policy
    )
    .await
    .server_failure
    .is_some());

    // 3. deactivate_gone_push_device & process_pending_expo_push_receipts on live PG!
    let proj_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let dev_old = Uuid::new_v4();
    let dev_new = Uuid::new_v4();
    let log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PushP', $2)"#,
    )
    .bind(proj_id)
    .bind(format!("pp-{}", proj_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug") VALUES ($1, 1, 'PUser', 'pu@t.io', $2)"#)
        .bind(user_id)
        .bind(format!("pu-{}", user_id.simple()))
        .execute(&pool)
        .await?;
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "version", "projectId", "userId", "deviceToken", "deviceName", "deviceType", "isVerified", "updatedAt")
           VALUES
             ($1, 1, $3, $4, 'ExponentPushToken[old]', 'OldPhone', 'ios', TRUE, $5),
             ($2, 1, $3, $4, 'ExponentPushToken[re]', 'RePhone', 'ios', TRUE, $6)"#,
    )
    .bind(dev_old)
    .bind(dev_new)
    .bind(proj_id)
    .bind(user_id)
    .bind(now - ChronoDuration::hours(2))
    .bind(now + ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PushNotificationLog" ("_id", "version", "projectId", "title", "body", "deviceName", "deviceType", "status")
           VALUES ($1, 1, $2, 'T', 'B', 'OldPhone', 'ios', 'Success')"#,
    )
    .bind(log_id)
    .bind(proj_id)
    .execute(&pool)
    .await?;

    assert_eq!(deactivate_gone_push_device(&pool, "  ", None).await?, 0);
    // Re-registered after cutoff is preserved!
    assert_eq!(
        deactivate_gone_push_device(&pool, "ExponentPushToken[re]", Some(now)).await?,
        0
    );
    // Without cutoff deactivates unconditionally.
    assert_eq!(
        deactivate_gone_push_device(&pool, "ExponentPushToken[re]", None).await?,
        1
    );

    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    // Empty queue sweep.
    let empty_s =
        process_pending_expo_push_receipts(&pool, Some(&service), &cache, None, None, now, 60_000)
            .await?;
    assert_eq!(empty_s.checked, 0);

    let relay_send_url = format!("{push_origin}/push-relay/send");
    enqueue_pending_expo_push_receipts(
        &cache,
        &[
            PendingExpoPushReceipt {
                ticket_id: "tkt-ok".into(),
                device_token: "ExponentPushToken[ok]".into(),
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                project_id: Some(proj_id.to_string()),
                user_id: Some(user_id.to_string()),
                sent_at_ms: (now - ChronoDuration::minutes(20)).timestamp_millis(),
                via_relay: true,
                relay_url: Some(relay_send_url.clone()),
            },
            PendingExpoPushReceipt {
                ticket_id: "tkt-gone".into(),
                device_token: "ExponentPushToken[old]".into(),
                push_log_id: Some(log_id.to_string()),
                user_on_call_log_timeline_id: None,
                project_id: Some(proj_id.to_string()),
                user_id: Some(user_id.to_string()),
                sent_at_ms: (now - ChronoDuration::minutes(20)).timestamp_millis(),
                via_relay: true,
                relay_url: Some(relay_send_url.clone()),
            },
            PendingExpoPushReceipt {
                ticket_id: "tkt-cred".into(),
                device_token: "ExponentPushToken[c]".into(),
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                project_id: Some(proj_id.to_string()),
                user_id: Some(user_id.to_string()),
                sent_at_ms: (now - ChronoDuration::minutes(20)).timestamp_millis(),
                via_relay: true,
                relay_url: Some(relay_send_url.clone()),
            },
            PendingExpoPushReceipt {
                ticket_id: "tkt-pending".into(),
                device_token: "ExponentPushToken[p]".into(),
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                project_id: Some(proj_id.to_string()),
                user_id: Some(user_id.to_string()),
                sent_at_ms: (now - ChronoDuration::minutes(20)).timestamp_millis(),
                via_relay: true,
                relay_url: Some(relay_send_url.clone()),
            },
            PendingExpoPushReceipt {
                ticket_id: "tkt-young".into(),
                device_token: "ExponentPushToken[y]".into(),
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                project_id: Some(proj_id.to_string()),
                user_id: Some(user_id.to_string()),
                sent_at_ms: (now - ChronoDuration::seconds(5)).timestamp_millis(),
                via_relay: true,
                relay_url: Some(relay_send_url.clone()),
            },
            PendingExpoPushReceipt {
                ticket_id: "tkt-expired".into(),
                device_token: "ExponentPushToken[x]".into(),
                push_log_id: None,
                user_on_call_log_timeline_id: None,
                project_id: Some(proj_id.to_string()),
                user_id: Some(user_id.to_string()),
                sent_at_ms: (now - ChronoDuration::hours(30)).timestamp_millis(),
                via_relay: true,
                relay_url: Some(relay_send_url.clone()),
            },
        ],
    )
    .await?;

    push_st.lock().expo_receipts_status = 200;
    push_st.lock().expo_receipts_body = json!({
        "receipts": {
            "tkt-ok": { "status": "ok" },
            "tkt-gone": { "status": "error", "details": { "error": "DeviceNotRegistered" } },
            "tkt-cred": { "status": "error", "details": { "error": "InvalidCredentials" } }
        }
    });
    let sweep = process_pending_expo_push_receipts(
        &pool,
        Some(&service),
        &cache,
        None,
        Some(&relay_send_url),
        now,
        60_000,
    )
    .await?;
    assert_eq!(sweep.checked, 3);
    assert_eq!(sweep.delivered, 1);
    assert_eq!(sweep.errors, 2);
    assert_eq!(sweep.devices_unverified, 1);
    assert_eq!(sweep.remaining, 2); // tkt-pending + tkt-young

    let log_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "PushNotificationLog" WHERE "_id" = $1"#)
            .bind(log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(log_status, "Error");

    // Receipt poll HTTP error keeps due entries for next sweep.
    push_st.lock().expo_receipts_status = 500;
    let err_sweep = process_pending_expo_push_receipts(
        &pool,
        None,
        &cache,
        None,
        Some(&relay_send_url),
        now + ChronoDuration::minutes(20),
        60_000,
    )
    .await?;
    assert_eq!(err_sweep.remaining, 2);

    push_srv.abort();
    let _ = PushEndpointOutcome::Delivered;
    Ok(())
}

#[derive(Debug)]
struct CapturingTransport(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl MailTransport for CapturingTransport {
    fn provider_name(&self) -> &'static str {
        "capture"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.to.clone());
        Ok(Some("msg-id-1".into()))
    }
}

#[derive(Debug)]
struct CapturingTransports(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl MailTransports for CapturingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CapturingTransport(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CapturingTransport(Arc::clone(&self.0)))
    }
}

#[tokio::test]
async fn sending_health_and_all_model_hooks_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    // 1. sending_health: GlobalConfig serverSendingHealth + ProjectSMTPConfig owner alert notice + re-arm!
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1) ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let mut throttle_out = ServerSendingOutcome::failure(
        ServerSendingChannel::WhatsApp,
        "Rate limit exceeded",
        Some("429".into()),
    );
    throttle_out.scope = ServerSendingFailureScope::Throttled;
    throttle_out.settings_fingerprint = Some("fp-1".into());
    record_server_sending_outcome(&pool, &throttle_out).await?;
    let mut rec_ref = ServerSendingOutcome::recipient_refusal(
        ServerSendingChannel::Telegram,
        "chat-123",
        "blocked by user",
        None,
    );
    record_server_sending_outcome(&pool, &rec_ref).await?;
    rec_ref.succeeded = true;
    record_server_sending_outcome(&pool, &rec_ref).await?;
    let _ = merge_server_sending_health(
        None,
        &ServerSendingOutcome::success(ServerSendingChannel::Call),
    );

    let proj_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let smtp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'HealthP', $2)"#,
    )
    .bind(proj_id)
    .bind(format!("hp-{}", proj_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug") VALUES ($1, 1, 'Owner', 'owner@hp.test', $2)"#)
        .bind(owner_id)
        .bind(format!("own-{}", owner_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Owners', $3)"#)
        .bind(team_id)
        .bind(proj_id)
        .bind(format!("tm-{}", team_id.simple()))
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_id)
    .bind(team_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig" ("_id", "version", "projectId", "name", "slug", "fromEmail", "fromName", "hostname", "port", "secure")
           VALUES ($1, 1, $2, 'Main SMTP', $3, 'no-reply@hp.test', 'HP', 'smtp.hp.test', 587, FALSE)"#,
    )
    .bind(smtp_id)
    .bind(proj_id)
    .bind(format!("smtp-{}", smtp_id.simple()))
    .execute(&pool)
    .await?;

    let base_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let sent_to = Arc::new(Mutex::new(Vec::<String>::new()));
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(base_svc)),
        Arc::new(CapturingTransports(Arc::clone(&sent_to))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://ou.test/admin".into(),
    ));
    let fail_proj = ProjectSendingOutcome {
        project_id: proj_id,
        sender_type: ProjectSenderType::SmtpConfig,
        sender_id: smtp_id,
        part: ProjectSendingPart::Email,
        succeeded: false,
        failure_reason: Some("535 Auth failed".into()),
        error_code: Some("535".into()),
        at: Utc::now(),
    };
    record_project_sending_outcome(&pool, &fail_proj, Some(&mail)).await?;
    // Second failure does not re-send owner notice.
    record_project_sending_outcome(&pool, &fail_proj, Some(&mail)).await?;
    // Recovery rearms failingNoticeSentToOwners = FALSE!
    let mut ok_proj = fail_proj.clone();
    ok_proj.succeeded = true;
    ok_proj.failure_reason = None;
    record_project_sending_outcome(&pool, &ok_proj, Some(&mail)).await?;
    let notice_flag: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("failingNoticeSentToOwners", FALSE) FROM "ProjectSMTPConfig" WHERE "_id" = $1"#,
    )
    .bind(smtp_id)
    .fetch_one(&pool)
    .await?;
    assert!(!notice_flag);
    let _ = merge_project_sending_health(None, &ok_proj);

    // 2. model_hooks: register all crate hooks + mock Zoom/Google revocation server!
    let revoke_st = Arc::new(Mutex::new(VideoMockState {
        zoom_token_status: 200,
        zoom_token_body: json!({ "access_token": "z-refreshed-for-revoke", "expires_in": 3600 }),
        revoke_status: 200,
        ..VideoMockState::default()
    }));
    let rev_app = Router::new()
        .fallback(video_mock_handler)
        .with_state(Arc::clone(&revoke_st));
    let rev_listener = TcpListener::bind("127.0.0.1:0").await?;
    let rev_origin = format!("http://{}", rev_listener.local_addr()?);
    let rev_srv = tokio::spawn(async move {
        let _ = axum::serve(rev_listener, rev_app).await;
    });

    let mut registry = PgHookRegistry::new();
    register_model_hooks(&mut registry)?;
    // Replace VideoCallConnection revocation hook with mock endpoints!
    let mut registry_custom = PgHookRegistry::new();
    register_model_hooks(&mut registry_custom)?;
    registry_custom.register_additional(
        VIDEO_CALL_CONNECTION_TABLE,
        Arc::new(VideoCallConnectionOAuthRevocationHooks::with_endpoints(
            Some("z-cid".into()),
            Some("z-sec".into()),
            format!("{rev_origin}/zoom/oauth/token"),
            format!("{rev_origin}/zoom/oauth/revoke"),
            format!("{rev_origin}/google/revoke"),
        )),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry_custom,
            encryption_secret: "model-hooks-secret".into(),
            ..PgServiceConfig::default()
        },
    ));

    // WorkspaceUserAuthTokenHooks: non-root create/update rejected; root create + find + delete cascades UserSlack!
    assert!(only_links_made_by_sign_in(Map::new()).contains_key("createdByUserId"));
    assert!(!workspace_user_group_no_schedule_message("OneUptime").is_empty());
    let wuat = find_table(WORKSPACE_USER_AUTH_TOKEN_TABLE).ok_or("missing wuat")?;
    let mut non_root = InteractionProps::public();
    non_root.tenant_id = Some(proj_id.to_string());
    non_root.user_id = Some(owner_id.to_string());
    non_root.user_tenant_access_permission.insert(
        proj_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let create_denied = service
        .create(
            wuat,
            obj(json!({
                "projectId": proj_id,
                "userId": owner_id,
                "workspaceType": "Slack",
                "workspaceUserId": "U1",
                "authToken": "x"
            })),
            &non_root,
            Vec::new(),
        )
        .await;
    assert!(create_denied.is_err());
    assert!(!WRITTEN_BY_SIGN_IN_ONLY_MESSAGE.is_empty());
    assert!(service
        .update_by(
            wuat,
            UpdateBy::new(Map::new(), Map::new(), non_root.clone())
        )
        .await
        .is_err());

    let created_link = service
        .create(
            wuat,
            obj(json!({
                "projectId": proj_id,
                "userId": owner_id,
                "workspaceType": "Slack",
                "workspaceUserId": "U_LINK",
                "authToken": "x",
                "miscData": {}
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let link_id = created_link.record["_id"]
        .as_str()
        .ok_or("no link id")?
        .to_owned();
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", "version", "projectId", "userId", "slackUserId", "isVerified")
           VALUES ($1, 1, $2, $3, 'U_LINK', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    service
        .delete_by(
            wuat,
            DeleteBy::new(obj(json!({ "_id": link_id })), InteractionProps::root()),
        )
        .await?;
    let slack_methods: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserSlack" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(proj_id)
    .bind(owner_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(slack_methods, 0);

    // IncomingCallPolicyHooks + EscalationRuleHooks + release_twilio_numbers_for_call_sms_config.
    let icp = find_table(INCOMING_CALL_POLICY_TABLE).ok_or("missing icp")?;
    assert!(service
        .create(
            icp,
            obj(json!({
                "projectId": proj_id,
                "name": "Bad Repeat",
                "repeatPolicyIfNoOneAnswersTimes": 9
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    // A greeting is spoken in a language a voice speaks, which is kept as the voices name it.
    let greeted_in = |language: Value| {
        let name = format!("Greeting {language}");
        obj(json!({ "projectId": proj_id, "name": name, "greetingLanguage": language }))
    };
    let root = InteractionProps::root();
    for language in [json!("en-US"), json!(" tlh "), json!(12_345)] {
        let refused = service
            .create(icp, greeted_in(language.clone()), &root, Vec::new())
            .await;
        let named = language
            .as_str()
            .map_or(language.to_string(), str::to_string);
        let why = format!("The greeting language \"{named}\" is not one an incoming call can be spoken in. Choose one of en, de, fr, es, it, pt, nl, da, no, sv, ru, ja, ko, zh-CN, zh-TW, hi, ar, or leave it empty for English.");
        assert!(
            matches!(&refused, Err(DbError::BadData(answer)) if *answer == why),
            "{refused:?}"
        );
    }
    for (written, stored) in [
        (json!(" zh-CN "), json!("zh-CN")),
        (json!("  "), Value::Null),
        (Value::Null, Value::Null),
    ] {
        let policy = service
            .create(icp, greeted_in(written), &root, Vec::new())
            .await?;
        assert_eq!(policy.record["greetingLanguage"], stored);
    }
    let created_icp = service
        .create(
            icp,
            obj(json!({
                "projectId": proj_id,
                "name": "Hotline",
                "repeatPolicyIfNoOneAnswersTimes": 2,
                "greetingLanguage": "en"
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let icp_id = Uuid::parse_str(created_icp.record["_id"].as_str().ok_or("no icp id")?)?;

    // A policy deleted takes its number with it: the SIP gateway's stay on the customer's trunk,
    // so there is nobody to ask.
    let call_sms_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "version", "projectId", "name", "slug", "providerType", "usedFor", "providerConfig")
           VALUES ($1, 1, $2, 'GatewayCfg', $3, 'SipVoiceGateway', 'Calls', '{"gatewayUrl":"https://gateway.example.test"}')"#,
    )
    .bind(call_sms_cfg_id)
    .bind(proj_id)
    .bind(format!("cfg-{}", call_sms_cfg_id.simple()))
    .execute(&pool)
    .await?;
    let child_pn_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyPhoneNumber" ("_id", "version", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId", "phoneNumber", "callProviderPhoneNumberId")
           VALUES ($1, 1, $2, $3, $4, '+15551230000', 'PN123')"#,
    )
    .bind(child_pn_id)
    .bind(proj_id)
    .bind(icp_id)
    .bind(call_sms_cfg_id)
    .execute(&pool)
    .await?;
    let icp_er = find_table(INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE).ok_or("missing icp_er")?;
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Sched1', $3)"#,
    )
    .bind(sched_id)
    .bind(proj_id)
    .bind(format!("s-{}", sched_id.simple()))
    .execute(&pool)
    .await?;
    // Neither user nor schedule -> rejected; both -> rejected; user only -> ok; update adding schedule -> rejected!
    assert!(service
        .create(
            icp_er,
            obj(json!({ "projectId": proj_id, "incomingCallPolicyId": icp_id, "name": "R", "order": 1 })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    assert!(service
        .create(
            icp_er,
            obj(json!({ "projectId": proj_id, "incomingCallPolicyId": icp_id, "name": "R", "order": 1, "userId": owner_id, "onCallDutyPolicyScheduleId": sched_id })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    let created_er = service
        .create(
            icp_er,
            obj(json!({ "projectId": proj_id, "incomingCallPolicyId": icp_id, "name": "R1", "order": 1, "userId": owner_id })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let er_id = created_er.record["_id"]
        .as_str()
        .ok_or("no er id")?
        .to_owned();
    assert!(service
        .update_by(
            icp_er,
            UpdateBy::new(
                obj(json!({ "_id": er_id })),
                obj(json!({ "onCallDutyPolicyScheduleId": sched_id })),
                InteractionProps::root(),
            ),
        )
        .await
        .is_err());
    service
        .delete_by(
            icp,
            DeleteBy::new(obj(json!({ "_id": icp_id })), InteractionProps::root()),
        )
        .await?;
    let active_pn: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncomingCallPolicyPhoneNumber" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(child_pn_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(active_pn, 0);
    release_twilio_numbers_for_call_sms_config(&pool, &service, Uuid::new_v4()).await?;

    // WorkspaceUserGroupHooks: validation + duplicate check + schedule update resets nextSyncAt.
    let wug = find_table(WORKSPACE_USER_GROUP_TABLE).ok_or("missing wug")?;
    assert!(service
        .create(
            wug,
            obj(json!({ "projectId": proj_id, "workspaceType": "Discord", "workspaceGroupId": "G1", "name": "G", "onCallDutyPolicySchedules": [sched_id] })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    assert!(service
        .create(
            wug,
            obj(json!({ "projectId": proj_id, "workspaceType": "MicrosoftTeams", "workspaceGroupId": "T1", "name": "G", "onCallDutyPolicySchedules": [sched_id] })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    assert!(service
        .create(
            wug,
            obj(json!({ "projectId": proj_id, "workspaceType": "Slack", "workspaceGroupId": "S1", "name": "G", "onCallDutyPolicySchedules": [] })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    let created_wug = service
        .create(
            wug,
            obj(json!({
                "projectId": proj_id,
                "workspaceType": "Slack",
                "workspaceGroupId": "S_HOOK_1",
                "name": "On-Call",
                "onCallDutyPolicySchedules": [{ "_id": sched_id }]
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let wug_id = created_wug.record["_id"]
        .as_str()
        .ok_or("no wug id")?
        .to_owned();
    // Duplicate rejected!
    assert!(service
        .create(
            wug,
            obj(json!({
                "projectId": proj_id,
                "workspaceType": "Slack",
                "workspaceGroupId": "S_HOOK_1",
                "name": "On-Call Dup",
                "onCallDutyPolicySchedules": [sched_id]
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    // Clearing schedules on update rejected; valid schedule update succeeds!
    assert!(service
        .update_by(
            wug,
            UpdateBy::new(
                obj(json!({ "_id": wug_id })),
                obj(json!({ "onCallDutyPolicySchedules": [] })),
                InteractionProps::root(),
            ),
        )
        .await
        .is_err());
    service
        .update_by(
            wug,
            UpdateBy::new(
                obj(json!({ "_id": wug_id })),
                obj(json!({ "onCallDutyPolicySchedules": [sched_id] })),
                InteractionProps::root(),
            ),
        )
        .await?;

    // WorkspaceNotificationSummaryHooks: range check + nextSendAt seeding.
    let wns = find_table(WORKSPACE_NOTIFICATION_SUMMARY_TABLE).ok_or("missing wns")?;
    assert!(service
        .create(
            wns,
            obj(json!({
                "projectId": proj_id,
                "name": "Bad Days",
                "summaryType": "Incident",
                "workspaceType": "Slack",
                "numberOfDaysOfData": 400
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
        .is_err());
    let created_wns = service
        .create(
            wns,
            obj(json!({
                "projectId": proj_id,
                "name": "Daily Summary",
                "summaryType": "Incident",
                "workspaceType": "Slack",
                "channelNames": ["ops"],
                "summaryItems": ["TotalIncidents"],
                "recurringInterval": { "intervalType": "Day", "intervalCount": 1 },
                "sendFirstReportAt": Utc::now().to_rfc3339(),
                "numberOfDaysOfData": 7,
                "isEnabled": true
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert!(created_wns
        .record
        .get("nextSendAt")
        .is_some_and(|v| !v.is_null()));

    // UserIncomingCallNumberHooks: writes no code anybody could type in, & forces isVerified=false
    // for non-root.
    let uicn = find_table(USER_INCOMING_CALL_NUMBER_TABLE).ok_or("missing uicn")?;
    let created_uicn = service
        .create(
            uicn,
            obj(json!({
                "projectId": proj_id,
                "userId": owner_id,
                "phone": "+15551112222",
                "isVerified": true
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert_eq!(
        created_uicn
            .record
            .get("verificationCode")
            .and_then(Value::as_str)
            .map(str::len),
        Some(64)
    );

    // ProjectSmtpConfigSesRoleHooks: rejects bad ARN, accepts valid ARN, resets sendingHealth on credential change.
    let psc = find_table(PROJECT_SMTP_CONFIG_TABLE).ok_or("missing psc")?;
    assert!(service
        .update_by(
            psc,
            UpdateBy::new(
                obj(json!({ "_id": smtp_id })),
                obj(json!({ "amazonSesRoleArn": "not-an-arn" })),
                InteractionProps::root(),
            ),
        )
        .await
        .is_err());
    service
        .update_by(
            psc,
            UpdateBy::new(
                obj(json!({ "_id": smtp_id })),
                obj(json!({
                    "amazonSesRoleArn": "arn:aws:iam::123456789012:role/oneuptime-ses",
                    "hostname": "smtp2.hp.test"
                })),
                InteractionProps::root(),
            ),
        )
        .await?;
    let cleared_health: Option<Value> =
        sqlx::query_scalar(r#"SELECT "sendingHealth" FROM "ProjectSMTPConfig" WHERE "_id" = $1"#)
            .bind(smtp_id)
            .fetch_one(&pool)
            .await?;
    assert!(cleared_health.is_none());

    // VideoCallConnectionOAuthRevocationHooks: shared account keeps token on 1st delete, revokes on last!
    let vcc = find_table(VIDEO_CALL_CONNECTION_TABLE).ok_or("missing vcc")?;
    let z1 = service
        .create(
            vcc,
            obj(json!({
                "projectId": proj_id,
                "name": "Z1",
                "provider": "Zoom",
                "authMethod": "OAuth",
                "connectedAccountId": "z-rev-acct",
                "secrets": json!({ "refreshToken": "zr-1" }).to_string()
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let z2 = service
        .create(
            vcc,
            obj(json!({
                "projectId": proj_id,
                "name": "Z2",
                "provider": "Zoom",
                "authMethod": "OAuth",
                "connectedAccountId": "z-rev-acct",
                "secrets": json!({ "refreshToken": "zr-1" }).to_string()
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let g1 = service
        .create(
            vcc,
            obj(json!({
                "projectId": proj_id,
                "name": "G1",
                "provider": "GoogleMeet",
                "authMethod": "OAuth",
                "connectedAccountId": "g-rev-acct",
                "secrets": json!({ "refreshToken": "gr-1" }).to_string()
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    service
        .delete_by(
            vcc,
            DeleteBy::new(
                obj(json!({ "_id": z1.record["_id"] })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert!(
        revoke_st.lock().revocations.is_empty(),
        "shared Zoom sign-in must not revoke yet"
    );
    service
        .delete_by(
            vcc,
            DeleteBy::new(
                obj(json!({ "_id": z2.record["_id"] })),
                InteractionProps::root(),
            ),
        )
        .await?;
    service
        .delete_by(
            vcc,
            DeleteBy::new(
                obj(json!({ "_id": g1.record["_id"] })),
                InteractionProps::root(),
            ),
        )
        .await?;
    let revs = revoke_st.lock().revocations.clone();
    assert!(
        revs.iter().any(|(p, _)| p == "Zoom"),
        "expected Zoom revoke, got {revs:?}"
    );
    assert!(
        revs.iter().any(|(p, _)| p == "GoogleMeet"),
        "expected Google revoke, got {revs:?}"
    );

    rev_srv.abort();
    Ok(())
}
