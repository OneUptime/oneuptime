use super::*;
use crate::config::ProbeConfig;
use crate::monitors::snmp::{
    decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
};
use ou_config::EnvSource;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn test_probe_config(
    base_url: &str,
) -> Result<ProbeConfig, Box<dyn std::error::Error + Send + Sync>> {
    let mut map = BTreeMap::new();
    map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    map.insert("ONEUPTIME_URL".to_string(), base_url.to_string());
    Ok(ProbeConfig::from_env(&EnvSource::from_pairs(map), None)?)
}

#[tokio::test]
async fn network_device_covers_poll_modes_diagnostics_and_batcher_fallbacks() -> TestResult {
    // 1. DevicePollBatch::from_json & resolve_poll_mode & poll_network_device
    let batch = DevicePollBatch::from_json(
        &json!({"devices": [{"networkDeviceId": "d1", "hostname": "127.0.0.1", "pollMode": "ping"}]}),
        1,
    );
    assert_eq!(batch.devices.len(), 1);
    assert!(batch.is_full_batch);

    let cfg = test_probe_config("http://127.0.0.1:9")?;
    let executor = MonitorExecutor::from_config(&cfg)
        .with_ssrf_policy(crate::test_support::loopback_ssrf_policy());

    // Empty networkDeviceId -> None
    assert!(poll_network_device(
        &executor,
        &DevicePollConfig {
            network_device_id: " ".into(),
            project_id: None,
            hostname: Some("127.0.0.1".into()),
            poll_mode: Some("ping".into()),
            collect_endpoints: false,
            collect_transceivers: false,
            snmp_monitor: None,
        }
    )
    .await
    .is_none());
    // poll_mode = "snmp" WITHOUT snmp_monitor falls back to "ping"
    let fallback_rep = poll_network_device(
        &executor,
        &DevicePollConfig {
            network_device_id: "d-fb".into(),
            project_id: None,
            hostname: Some("127.0.0.1".into()),
            poll_mode: Some("snmp".into()),
            collect_endpoints: false,
            collect_transceivers: false,
            snmp_monitor: None,
        },
    )
    .await
    .ok_or("expected poll report")?;
    assert_eq!(fallback_rep.poll_mode, "ping");

    // 2. run_network_device_diagnostic: missing host, Ping (forbidden + valid), Traceroute, SNMP Walk (missing creds, invalid req, live UDP!), unknown type
    assert!(run_network_device_diagnostic(&executor, &json!({}))
        .await
        .is_none());
    let no_host = run_network_device_diagnostic(
        &executor,
        &json!({"id": "diag-0", "diagnosticType": "Ping", "hostname": ""}),
    )
    .await
    .ok_or("expected failed diagnostic")?;
    assert_eq!(no_host["status"], "Failed");

    let bad_ping = run_network_device_diagnostic(
        &executor,
        &json!({"id": "diag-1", "diagnosticType": "Ping", "hostname": "bad host;rm -rf /"}),
    )
    .await
    .ok_or("expected failed ping")?;
    assert_eq!(bad_ping["status"], "Failed");

    let ok_ping = run_network_device_diagnostic(
        &executor,
        &json!({"id": "diag-2", "diagnosticType": "Ping", "hostname": "127.0.0.1", "timeoutInMs": 500}),
    )
    .await
    .ok_or("expected completed ping")?;
    assert_eq!(ok_ping["status"], "Completed");

    let trace = run_network_device_diagnostic(
        &executor,
        &json!({"id": "diag-3", "diagnosticType": "Traceroute", "hostname": "127.0.0.1", "timeoutInMs": 500}),
    )
    .await
    .ok_or("expected completed traceroute")?;
    assert_eq!(trace["status"], "Completed");

    let no_creds = run_network_device_diagnostic(
        &executor,
        &json!({"id": "diag-4", "diagnosticType": "SNMP Walk", "hostname": "127.0.0.1"}),
    )
    .await
    .ok_or("expected failed snmp walk")?;
    assert_eq!(no_creds["status"], "Failed");

    let bad_walk_req = run_network_device_diagnostic(
        &executor,
        &json!({"id": "diag-5", "diagnosticType": "SNMP Walk", "hostname": "127.0.0.1", "snmpMonitor": {}, "snmpWalk": "bad"}),
    )
    .await
    .ok_or("expected failed walk req")?;
    assert_eq!(bad_walk_req["status"], "Failed");

    // Live UDP SNMP walk diagnostic
    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let sport = sock.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let st_c = Arc::clone(&stop);
    let snmp_srv = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while !st_c.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(50), sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            let Ok(req) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            let vb = SnmpVarbind {
                oid: "1.3.6.1.99.0".to_string(),
                value: SnmpValue::EndOfMibView,
            };
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                req.version,
                req.community.as_deref().unwrap_or("public"),
                PDU_GET_RESPONSE,
                req.request_id,
                0,
                0,
                &[vb],
            ) {
                let _ = sock.send_to(&reply, peer).await;
            }
        }
    });
    let live_walk = run_network_device_diagnostic(
        &executor,
        &json!({
            "id": "diag-6",
            "diagnosticType": "SNMP Walk",
            "hostname": "127.0.0.1",
            "snmpMonitor": {"version": "2c", "community": "public", "port": sport},
            "snmpWalk": {"rootOid": "1.3.6.1.2.1.1", "maxOids": 5, "timeBudgetInMs": 1000, "requestTimeoutInMs": 500}
        }),
    )
    .await
    .ok_or("expected walk result")?;
    assert_eq!(live_walk["status"], "Completed");
    stop.store(true, Ordering::SeqCst);
    let _ = snmp_srv.await;

    let unknown_diag = run_network_device_diagnostic(
        &executor,
        &json!({"id": "diag-7", "diagnosticType": "Magic", "hostname": "127.0.0.1"}),
    )
    .await
    .ok_or("expected unknown diag")?;
    assert_eq!(unknown_diag["status"], "Failed");

    // 3. NetworkDeviceResponseBatcher: 413 split -> single delivery retry -> drop counter!
    let http_l = TcpListener::bind("127.0.0.1:0").await?;
    let http_p = http_l.local_addr()?.port();
    let single_hits = Arc::new(AtomicUsize::new(0));
    let sh_c = Arc::clone(&single_hits);
    let batch_srv = tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut s, _)) = http_l.accept().await else {
                break;
            };
            let mut buf = [0u8; 8192];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let resp = if first.contains("ingest-batch") {
                "HTTP/1.1 413 Payload Too Large\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
            } else {
                let hit = sh_c.fetch_add(1, Ordering::SeqCst);
                if hit == 0 {
                    "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                } else if hit == 1 {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                } else {
                    "HTTP/1.1 400 Bad Request\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                }
            };
            let _ = s.write_all(resp.as_bytes()).await;
            let _ = s.shutdown().await;
        }
    });

    let bcfg = test_probe_config(&format!("http://127.0.0.1:{http_p}"))?;
    let client = ProbeApiClient::new(&bcfg)?;
    let batcher = NetworkDeviceResponseBatcher::new(
        client,
        NetworkDeviceBatcherConfig {
            batch_size: 2,
            flush_interval: Duration::from_millis(20),
            max_batch_bytes: DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES,
            max_retries: 1,
            base_retry_delay: Duration::from_millis(1),
            max_retry_delay: Duration::from_millis(5),
            batch_fallback_ttl: Duration::from_secs(60),
            fallback_concurrency: 1,
            max_queue_size: 16,
            max_concurrent_flushes: 1,
        },
    );
    let mk_rep = |id: &str| NetworkDevicePollReport {
        network_device_id: id.into(),
        is_online: true,
        poll_mode: "ping".into(),
        ping_response: DeviceReachabilityCheck {
            is_online: true,
            avg_rtt_ms: Some(1.0),
            packet_loss_percent: Some(0.0),
            failure_cause: None,
            resolved_host: None,
            resolved_address: None,
            packets_sent: Some(1),
            packets_received: Some(1),
            ping_fallback: None,
        },
        snmp_response: None,
        monitored_at: Utc::now().to_rfc3339(),
    };
    let (r1, r2) = tokio::join!(batcher.enqueue(mk_rep("d1")), batcher.enqueue(mk_rep("d2")));
    batcher.flush().await;
    assert!(r1.is_ok() || r2.is_ok());
    assert!(batcher.dropped_count() >= 1);
    batch_srv.abort();

    // 4. NetworkDeviceResponseBatcher retry-then-drop path (503 Retry-After -> 503 exhausted -> delivery_failed drop!)
    let retry_l = TcpListener::bind("127.0.0.1:0").await?;
    let retry_p = retry_l.local_addr()?.port();
    let retry_srv = tokio::spawn(async move {
        for _ in 0..4 {
            if let Ok((mut s, _)) = retry_l.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await;
                let _ = s.shutdown().await;
            }
        }
    });
    let rcfg = test_probe_config(&format!("http://127.0.0.1:{retry_p}"))?;
    let rclient = ProbeApiClient::new(&rcfg)?;
    let rbatcher = NetworkDeviceResponseBatcher::new(
        rclient,
        NetworkDeviceBatcherConfig {
            batch_size: 1,
            flush_interval: Duration::ZERO,
            max_batch_bytes: DEFAULT_MAX_NETWORK_DEVICE_BATCH_BYTES,
            max_retries: 1,
            base_retry_delay: Duration::from_millis(1),
            max_retry_delay: Duration::from_millis(5),
            batch_fallback_ttl: Duration::from_secs(60),
            fallback_concurrency: 1,
            max_queue_size: 8,
            max_concurrent_flushes: 1,
        },
    );
    assert!(format!("{rbatcher:?}").contains("NetworkDeviceResponseBatcher"));
    let err = rbatcher
        .enqueue(mk_rep("d-fail"))
        .await
        .err()
        .ok_or("expected failure")?;
    assert!(err.contains("d-fail"));
    assert_eq!(rbatcher.dropped_count(), 1);
    retry_srv.abort();
    Ok(())
}
