//! Coverage tests for `xcp_ng_ai` (transport HTTPS/TLS/truncation/timeout, executor HTTP/TLS/connect
//! failure wording, task polling, pool resolution, posture probing, and JSON parsing edge cases).

use super::super::executor::{
    describe_ca_problem, describe_side_failure, describe_side_transport_failure, read_ca,
};
use super::super::json::parse_xo_json;
use super::super::transport::{
    send as xo_send, XoHttpRequest, XoHttpResponse, XoTransportError, XoTransportFailureKind,
    CERTIFICATE_NAMES_NO_ADDRESS,
};
use super::super::*;
use super::*;
use serde_json::json;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn xcp_ng_failure_wording_ca_errors_http_errors_pool_resolution_and_posture() -> TestResult {
    let dir = tempfile::tempdir()?;
    let bad_pem = dir.path().join("no-cert.pem");
    std::fs::write(&bad_pem, "not a certificate")?;

    let ca = ca_file()?;
    let env = env_for("cov-errs", &ca, &[(XO_ADDRESS_ENV, "127.0.0.1:8443")]);
    let conn = resolve_xen_orchestra_connection(&env)?;

    // 1. read_ca error variants: ENOENT, EISDIR, no-certificate
    let mut c_miss = conn.clone();
    c_miss.ca_file = dir.path().join("missing.pem").display().to_string();
    assert_eq!(read_ca(&c_miss).err().as_deref(), Some("ENOENT"));
    let mut c_dir = conn.clone();
    c_dir.ca_file = dir.path().display().to_string();
    assert_eq!(read_ca(&c_dir).err().as_deref(), Some("EISDIR"));
    let mut c_bad = conn.clone();
    c_bad.ca_file = bad_pem.display().to_string();
    assert!(read_ca(&c_bad)
        .err()
        .unwrap_or_default()
        .contains("no certificate"));
    assert!(describe_ca_problem(&c_bad, "ENOENT").contains("xo-ca.pem"));

    // 2. describe_side_transport_failure across all failure kinds & TLS/connect codes
    for (kind, msg, code, expected) in [
        (
            XoTransportFailureKind::Tls,
            CERTIFICATE_NAMES_NO_ADDRESS,
            Some("ERR_TLS_CERT_ALTNAME_INVALID"),
            CERTIFICATE_NAMES_NO_ADDRESS,
        ),
        (
            XoTransportFailureKind::Tls,
            "altname",
            Some("ERR_TLS_CERT_ALTNAME_INVALID"),
            "does not list",
        ),
        (
            XoTransportFailureKind::Tls,
            "unknown issuer",
            Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE"),
            "does not chain",
        ),
        (
            XoTransportFailureKind::Connect,
            "refused",
            Some("ECONNREFUSED"),
            "connection refused",
        ),
        (
            XoTransportFailureKind::Connect,
            "dns",
            Some("ENOTFOUND"),
            "does not resolve",
        ),
        (
            XoTransportFailureKind::Connect,
            "route",
            Some("EHOSTUNREACH"),
            "no route",
        ),
        (XoTransportFailureKind::Connect, "other", None, "other"),
        (
            XoTransportFailureKind::Timeout,
            "slow",
            None,
            "did not answer in time",
        ),
        (
            XoTransportFailureKind::Reset,
            "eof",
            Some("ECONNRESET"),
            "connection closed",
        ),
    ] {
        let err = XoTransportError::new(kind, msg, code);
        let text = describe_side_transport_failure(&conn, &err);
        assert!(text.contains(expected), "{expected} not in {text}");
    }
    // Also configured tls_server_name branch
    let mut conn_sni = conn.clone();
    conn_sni.tls_server_name_configured = true;
    assert!(describe_side_transport_failure(
        &conn_sni,
        &XoTransportError::new(
            XoTransportFailureKind::Tls,
            "alt",
            Some("HOSTNAME_MISMATCH")
        )
    )
    .contains("subjectAltName"));

    // 3. describe_side_failure for 401, 302, 404 (empty body), 500 (with error json)
    let mk_sent = |status_code: u16, body: &str| XoSent {
        response: XoHttpResponse {
            status_code,
            location: None,
            content_type: Some("application/json".to_string()),
            body: body.to_string(),
            truncated: false,
        },
        json: parse_xo_json(body),
    };
    assert!(
        describe_side_failure(&conn, &mk_sent(401, "{}"), "read", true)
            .contains(XO_WRITE_TOKEN_ENV)
    );
    assert!(describe_side_failure(&conn, &mk_sent(302, ""), "read", false).contains("redirect"));
    assert!(
        describe_side_failure(&conn, &mk_sent(404, ""), "read", false).contains("6.9 or later")
    );
    assert!(describe_side_failure(
        &conn,
        &mk_sent(500, r#"{"error":"boom","data":{"code":"E1"}}"#),
        "read",
        false
    )
    .contains("boom"));

    // 4. execute_with HTTP failure codes (302, 401, 403 w/ privileges, 403 w/o privileges, 404, 409, 422, 500) & transport failures on GET and POST
    let env_ok = env_for("cov-http", &ca, &[]);
    let cfg = config_of(&env_ok);
    for (resp_res, expected) in [
        (
            Ok(XoHttpResponse {
                status_code: 302,
                location: Some("https://login".to_string()),
                ..XoHttpResponse::default()
            }),
            "redirect",
        ),
        (
            status(401, json!({"message": "unauthorized"})),
            "did not accept",
        ),
        (
            status(
                403,
                json!({"error": "forbidden", "data": {"missingPrivileges": [{"resource": "vm", "action": "read"}]}}),
            ),
            "vm:read",
        ),
        (
            status(403, json!({"message": "forbidden"})),
            "Read only role",
        ),
        (status(404, json!({"message": "missing"})), "nothing at"),
        (status(409, json!({"message": "conflict"})), "allows it now"),
        (status(422, json!({"message": "bad param"})), "parameters"),
        (
            status(500, json!({"message": "oops"})),
            "failed while answering",
        ),
        (
            Err(XoTransportError::new(
                XoTransportFailureKind::Tls,
                "bad cert",
                Some("CERT_HAS_EXPIRED"),
            )),
            "does not chain",
        ),
        (
            Err(XoTransportError::new(
                XoTransportFailureKind::Connect,
                "refused",
                Some("ECONNREFUSED"),
            )),
            "connection refused",
        ),
        (
            Err(XoTransportError::new(
                XoTransportFailureKind::Timeout,
                "slow",
                None,
            )),
            "Killed (timeout",
        ),
        (
            Err(XoTransportError::new(
                XoTransportFailureKind::Reset,
                "eof",
                Some("ECONNRESET"),
            )),
            "closed before it answered",
        ),
    ] {
        let xo = fake_xo(move |req| read_only_user(req).unwrap_or_else(|| resp_res.clone()));
        let out = execute_with(&cfg, &env_ok, &guarded("xo-cli rest get vms")?, &xo.runtime).await;
        assert!(!out.success, "{expected}: {out:?}");
        assert!(
            out.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} not in {:?}",
            out.error
        );
    }

    // Write change 403 & 500 & transport reset ("may still have been carried out")
    for (post_res, expected) in [
        (status(403, json!({"message": "denied"})), "lacks"),
        (
            status(500, json!({"message": "failed"})),
            "while carrying it out",
        ),
        (
            Err(XoTransportError::new(
                XoTransportFailureKind::Reset,
                "drop",
                Some("ECONNRESET"),
            )),
            "may still have been carried out",
        ),
    ] {
        let xo = fake_xo(move |req| {
            if let Some(u) = read_only_user(req) {
                return u;
            }
            if req.method == XenOrchestraApiMethod::Get {
                return ok(vm("Running", POOL, HOST));
            }
            post_res.clone()
        });
        let out = execute_with(
            &cfg,
            &env_ok,
            &guarded(&format!("xo-cli rest post vms/{VM}/actions/clean_reboot"))?,
            &xo.runtime,
        )
        .await;
        assert!(!out.success);
        assert!(
            out.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} not in {:?}",
            out.error
        );
    }

    // 5. resolve_pool_id_with: single pool ok, multiple pools ambiguous, zero pools, HTTP 500
    for (pools_resp, expect_ok, expected) in [
        (
            ok(json!([{"uuid": POOL, "name_label": "Prod"}])),
            true,
            POOL,
        ),
        (
            ok(json!([{"uuid": POOL, "name_label": "Prod"}, {"uuid": OTHER_POOL}])),
            false,
            "manages 2 pools",
        ),
        (ok(json!([])), false, "no pool"),
        (status(500, json!({"error": "err"})), false, "HTTP 500"),
    ] {
        let env_nopool = env_for("cov-pool", &ca, &[(XCP_NG_POOL_ID_ENV, "")]);
        let xo = fake_xo(move |_| pools_resp.clone());
        let res = resolve_pool_id_with(&env_nopool, &xo.runtime).await;
        assert_eq!(res.is_ok(), expect_ok, "{expected}: {res:?}");
        let msg = res.unwrap_or_else(|e| e);
        assert!(msg.contains(expected), "{expected} not in {msg}");
    }

    // 6. probe_posture_with: healthy pool + write token verified, and error path (missing CA)
    let xo_posture = fake_xo(|req| {
        if let Some(u) = read_only_user(req) {
            return u;
        }
        if req.path.starts_with("/rest/v0/pools") {
            return ok(json!([{"uuid": POOL, "name_label": "Prod Pool"}]));
        }
        if req.path.contains("/users/me") {
            return ok(json!({"id": "w1", "name": "writer", "permission": "write"}));
        }
        ok(json!([]))
    });
    let probe = probe_posture_with(&cfg, &env_ok, &xo_posture.runtime).await;
    assert!(probe.reachable, "{probe:?}");

    let env_bad_ca = env_for(
        "cov-bad-ca",
        &ca,
        &[(AI_XO_CA_FILE_ENV, "/nonexistent/ca.pem")],
    );
    let bad_probe = probe_posture_with(&cfg, &env_bad_ca, &xo_posture.runtime).await;
    assert!(!bad_probe.reachable);

    // 7. Helper & JSON edge cases: parse_xo_address, format_xcp_ng_output, parse_xo_json, real_runtime
    assert!(parse_xo_address("xo.local:443").is_ok());
    assert!(parse_xo_address("[::1]:8443").is_ok());
    assert!(parse_xo_address("").is_err());
    assert!(parse_xo_address("xo.local:99999").is_err());
    let formatted = format_xcp_ng_output(&ResourceCommandExecutionResult {
        success: false,
        exit_code: 1,
        stdout: "out".to_string(),
        stderr: "err".to_string(),
        truncated: false,
        error: None,
    });
    assert!(formatted.contains("[stdout]\nout") && formatted.contains("[stderr]\nerr"));
    let _ = real_runtime(&cfg);
    assert!(parse_xo_json("{\"a\":[1,true,false,null,\"s\\n\\t\\\"\\\\\"]}").is_some());
    assert!(parse_xo_json("{bad").is_none());
    Ok(())
}

#[tokio::test]
async fn xcp_ng_real_tls_transport_sends_truncates_timeouts_and_rejects_bad_certs() -> TestResult {
    let cert =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string(), "localhost".to_string()])?;
    let pem = cert.cert.pem();
    let other_cert = rcgen::generate_simple_self_signed(vec!["other.local".to_string()])?;
    let other_pem = other_cert.cert.pem();
    let cert_der = rustls_pki_types::CertificateDer::from(cert.cert.der().to_vec());
    let key_der = rustls_pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der())
        .map_err(|e| format!("{e:?}"))?;
    let server_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)?,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);
    let server = tokio::spawn(async move {
        for _ in 0..5 {
            let Ok((sock, _)) = listener.accept().await else {
                break;
            };
            let acc = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(mut tls) = acc.accept(sock).await {
                    let mut buf = [0u8; 4096];
                    let n = tls.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("POST /slow") {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        let _ = tls
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                            .await;
                    } else {
                        let body = "a".repeat(256);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = tls.write_all(resp.as_bytes()).await;
                    }
                }
            });
        }
    });

    // 1. Happy HTTPS GET with body truncation
    let r = xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port,
        tls_server_name: "127.0.0.1".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/rest/v0/vms".to_string(),
        headers: vec![("Cookie".to_string(), "authenticationToken=t".to_string())],
        body: None,
        ca: pem.clone(),
        timeout_in_ms: 5_000,
        max_response_bytes: 32,
    })
    .await
    .map_err(|e| e.message)?;
    assert_eq!(r.status_code, 200);
    assert!(r.truncated);
    assert_eq!(r.body.len(), 32);

    // 2. Post-handshake timeout -> XoTransportFailureKind::Timeout
    let err = xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port,
        tls_server_name: "127.0.0.1".to_string(),
        method: XenOrchestraApiMethod::Post,
        path: "/slow".to_string(),
        headers: vec![],
        body: Some("{}".to_string()),
        ca: pem.clone(),
        timeout_in_ms: 80,
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected timeout")?;
    assert_eq!(err.kind, XoTransportFailureKind::Timeout);

    // 3. Wrong CA -> Tls failure (UnknownIssuer)
    let err = xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port,
        tls_server_name: "127.0.0.1".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/".to_string(),
        headers: vec![],
        body: None,
        ca: other_pem,
        timeout_in_ms: 5_000,
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected tls error")?;
    assert_eq!(err.kind, XoTransportFailureKind::Tls);

    // 4. Hostname mismatch -> ERR_TLS_CERT_ALTNAME_INVALID
    let err = xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port,
        tls_server_name: "wrong.example.com".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/".to_string(),
        headers: vec![],
        body: None,
        ca: pem.clone(),
        timeout_in_ms: 5_000,
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected altname error")?;
    assert_eq!(err.code.as_deref(), Some("ERR_TLS_CERT_ALTNAME_INVALID"));

    // 5. Invalid server name, empty CA, and connection refused
    assert!(xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port,
        tls_server_name: "not valid name!!!".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/".to_string(),
        headers: vec![],
        body: None,
        ca: pem.clone(),
        timeout_in_ms: 5_000,
        max_response_bytes: 1024,
    })
    .await
    .is_err());
    assert!(xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port,
        tls_server_name: "127.0.0.1".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/".to_string(),
        headers: vec![],
        body: None,
        ca: "no certs".to_string(),
        timeout_in_ms: 5_000,
        max_response_bytes: 1024,
    })
    .await
    .is_err());
    let refused = xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port: 1,
        tls_server_name: "127.0.0.1".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/".to_string(),
        headers: vec![],
        body: None,
        ca: pem,
        timeout_in_ms: 2_000,
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected refused")?;
    assert_eq!(refused.kind, XoTransportFailureKind::Connect);

    server.abort();
    Ok(())
}

#[tokio::test]
async fn xcp_ng_posture_write_token_roles_task_polling_and_await_pool_id() -> TestResult {
    // 1. `await_pool_id` stops cleanly on shutdown when XO is unreachable
    let cfg = ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::XcpNgPool));
    let (tx, mut rx) = tokio::sync::watch::channel(false);
    let env_unreach = EnvSource::from_pairs([
        (XO_ADDRESS_ENV, "127.0.0.1:1"),
        (XO_READ_TOKEN_ENV, "read-token-1234567890"),
    ]);
    let tx_clone = tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx_clone.send(true);
    });
    let health = HealthState::new("test");
    let pool = await_pool_id(&cfg, &env_unreach, &health, &mut rx).await;
    assert_eq!(pool, None);
    assert_eq!(health.snapshot().phase, "misconfigured");

    // 2. `probe_posture_with`: pool master version + write token roles (same-as-read, admin, read-only, 401, redirect invalid, missing user id, acl-privileges 404)
    let tmp = tempfile::tempdir()?;
    let ca_file = tmp.path().join("ca.pem");
    let cert = rcgen::generate_simple_self_signed(vec!["xo.local".to_string()])?;
    std::fs::write(&ca_file, cert.cert.pem())?;
    let ca_str = ca_file.display().to_string();

    for (write_tok, me_resp, acl_resp, expect_detail_key) in [
        (
            "read-token-1234567890",
            (
                200,
                None,
                r#"{"id":"u1","name":"reader","permission":"none"}"#,
            ),
            (200, "[]"),
            "writeTokenRole",
        ),
        (
            "wtok-admin-1234567890",
            (
                200,
                None,
                r#"{"id":"u2","name":"boss","permission":"admin"}"#,
            ),
            (200, "[]"),
            "writeTokenUser",
        ),
        (
            "wtok-ro-123456789012",
            (
                200,
                None,
                r#"{"id":"u3","email":"ro@x","permission":"none"}"#,
            ),
            (200, "[]"),
            "writeCredentialProblem",
        ),
        (
            "wtok-401-12345678901",
            (401, None, r#"{"error":"unauthorized"}"#),
            (200, "[]"),
            "writeCredentialProblem",
        ),
        (
            "wtok-redir-123456789",
            (302, Some("https://evil.example/"), ""),
            (200, "[]"),
            "writeCredentialProblem",
        ),
        (
            "wtok-noid-1234567890",
            (200, None, r#"{"name":"noname","permission":"none"}"#),
            (200, "[]"),
            "writeCredentialProblem",
        ),
        (
            "wtok-noacl-123456789",
            (
                200,
                None,
                r#"{"id":"u4","username":"u4","permission":"none"}"#,
            ),
            (404, "{}"),
            "writeCredentialProblem",
        ),
    ] {
        let env = EnvSource::from_pairs([
            (XO_ADDRESS_ENV, "xo.local:443"),
            (XO_READ_TOKEN_ENV, "read-token-1234567890"),
            (XO_WRITE_TOKEN_ENV, write_tok),
            (AI_XO_CA_FILE_ENV, ca_str.as_str()),
            (XCP_NG_POOL_ID_ENV, "pool-1"),
        ]);
        let mut c = cfg.clone();
        c.resource_identifier = "pool-1".to_string();
        let me_status = me_resp.0;
        let me_loc = me_resp.1.map(str::to_string);
        let me_body = me_resp.2.to_string();
        let acl_status = acl_resp.0;
        let acl_body = acl_resp.1.to_string();
        let rt = XoRuntime {
            transport: Arc::new(move |req: XoHttpRequest| {
                let me_loc = me_loc.clone();
                let me_body = me_body.clone();
                let acl_body = acl_body.clone();
                Box::pin(async move {
                    let is_write = req
                        .headers
                        .iter()
                        .any(|(k, v)| k == "Cookie" && v.contains("wtok"));
                    if req.path.contains("/rest/v0/pools/pool-1") {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"uuid":"pool-1","name_label":"Prod Pool","master":"host-1"}"#
                                .to_string(),
                            truncated: false,
                        });
                    }
                    if req.path.contains("/rest/v0/hosts/host-1") {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"uuid":"host-1","name_label":"xcp-01","version":"8.3.0","productBrand":"XCP-ng"}"#.to_string(),
                            truncated: false,
                        });
                    }
                    if req.path.contains("/rest/v0/users/me") {
                        if !is_write {
                            return Ok(XoHttpResponse {
                                status_code: 200,
                                content_type: Some("application/json".to_string()),
                                location: None,
                                body: r#"{"id":"ur","name":"reader","permission":"none"}"#
                                    .to_string(),
                                truncated: false,
                            });
                        }
                        return Ok(XoHttpResponse {
                            status_code: me_status,
                            content_type: Some("application/json".to_string()),
                            location: me_loc,
                            body: me_body,
                            truncated: false,
                        });
                    }
                    if req.path.contains("/acl-privileges") {
                        if !is_write {
                            return Ok(XoHttpResponse {
                                status_code: 200,
                                content_type: Some("application/json".to_string()),
                                location: None,
                                body: "[]".to_string(),
                                truncated: false,
                            });
                        }
                        return Ok(XoHttpResponse {
                            status_code: acl_status,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: acl_body,
                            truncated: false,
                        });
                    }
                    Ok(XoHttpResponse {
                        status_code: 200,
                        content_type: Some("application/json".to_string()),
                        location: None,
                        body: r#"[{"uuid":"pool-1"}]"#.to_string(),
                        truncated: false,
                    })
                })
            }),
            now_ms: Arc::new(|| 1_700_000_000_000),
            sleep: Arc::new(|_| Box::pin(async {})),
            poll_interval_ms: 1,
            user_agent: "ou-agent-test".to_string(),
        };
        let probe = probe_posture_with(&c, &env, &rt).await;
        assert!(probe.reachable, "{write_tok}: {probe:?}");
        assert!(
            probe.details.iter().any(|(k, _)| k == expect_detail_key),
            "{write_tok}: missing {expect_detail_key} in {:?}",
            probe.details
        );
    }

    // 3. Task polling in `XcpNgExecutor::execute`: pending -> failure, interrupted, HTTP 500, and transport error
    for (task_mode, expect_substr) in [
        ("failure", "task task00001 failed"),
        ("interrupted", "task task00001 was interrupted"),
        ("http500", "could not follow"),
        ("transport", "could not follow"),
    ] {
        let env = EnvSource::from_pairs([
            (XO_ADDRESS_ENV, "xo.local:443"),
            (XO_READ_TOKEN_ENV, "read-token-1234567890"),
            (XO_WRITE_TOKEN_ENV, "write-token-1234567890"),
            (AI_XO_CA_FILE_ENV, ca_str.as_str()),
            (XCP_NG_POOL_ID_ENV, "pool-1"),
        ]);
        let mut c = cfg.clone();
        c.resource_identifier = "pool-1".to_string();
        c.allow_writes = true;
        c.write_targets = vec!["*".to_string()];
        let polls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pc = Arc::clone(&polls);
        let mode = task_mode.to_string();
        let rt = XoRuntime {
            transport: Arc::new(move |req: XoHttpRequest| {
                let pc = Arc::clone(&pc);
                let mode = mode.clone();
                Box::pin(async move {
                    if req.path.contains("/users/me") {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"id":"u1","name":"r","permission":"none"}"#.to_string(),
                            truncated: false,
                        });
                    }
                    if req.path.contains("/acl-privileges") {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: "[]".to_string(),
                            truncated: false,
                        });
                    }
                    if req.method == XenOrchestraApiMethod::Get
                        && req.path.contains("/vms/11111111")
                    {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"uuid":"11111111-1111-4111-8111-111111111111","$poolId":"pool-1","name_label":"vm-1"}"#.to_string(),
                            truncated: false,
                        });
                    }
                    if req.method == XenOrchestraApiMethod::Post
                        && req.path.contains("/actions/clean_reboot")
                    {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"taskId":"task00001"}"#.to_string(),
                            truncated: false,
                        });
                    }
                    if req.path.contains("/tasks/task00001") {
                        let n = pc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if n == 0 {
                            return Ok(XoHttpResponse {
                                status_code: 200,
                                content_type: Some("application/json".to_string()),
                                location: None,
                                body: r#"{"status":"pending"}"#.to_string(),
                                truncated: false,
                            });
                        }
                        return match mode.as_str() {
                            "failure" => Ok(XoHttpResponse {
                                status_code: 200,
                                content_type: Some("application/json".to_string()),
                                location: None,
                                body: r#"{"status":"failure","result":{"message":"disk full","code":"SR_FULL"}}"#.to_string(),
                                truncated: false,
                            }),
                            "interrupted" => Ok(XoHttpResponse {
                                status_code: 200,
                                content_type: Some("application/json".to_string()),
                                location: None,
                                body: r#"{"status":"interrupted"}"#.to_string(),
                                truncated: false,
                            }),
                            "http500" => Ok(XoHttpResponse {
                                status_code: 500,
                                content_type: Some("application/json".to_string()),
                                location: None,
                                body: r#"{"error":"boom"}"#.to_string(),
                                truncated: false,
                            }),
                            _ => Err(XoTransportError::new(
                                XoTransportFailureKind::Reset,
                                "socket closed",
                                None,
                            )),
                        };
                    }
                    Ok(XoHttpResponse {
                        status_code: 200,
                        content_type: Some("application/json".to_string()),
                        location: None,
                        body: "{}".to_string(),
                        truncated: false,
                    })
                })
            }),
            now_ms: Arc::new(|| 1_700_000_000_000),
            sleep: Arc::new(|_| Box::pin(async {})),
            poll_interval_ms: 1,
            user_agent: "ou-agent-test".to_string(),
        };
        let argv = vec![
            "xo-cli".to_string(),
            "rest".to_string(),
            "post".to_string(),
            "vms/11111111-1111-4111-8111-111111111111/actions/clean_reboot".to_string(),
        ];
        let policy = crate::resource_ai::evaluate_resource_argv(AiResourceType::XcpNgPool, &argv);
        let guarded = GuardedCommand {
            display_command:
                "xo-cli rest post vms/11111111-1111-4111-8111-111111111111/actions/clean_reboot"
                    .to_string(),
            program: "xo-cli".to_string(),
            args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
            argv,
            tier: policy.tier,
            policy,
            timeout_in_ms: 10_000,
            resource_type: AiResourceType::XcpNgPool,
        };
        let res = execute_with(&c, &env, &guarded, &rt).await;
        let combined = format!(
            "{}\n{}",
            res.stdout,
            res.error.as_deref().unwrap_or_default()
        );
        assert!(
            combined.contains(expect_substr),
            "{task_mode}: expected '{expect_substr}' in '{combined}'"
        );
    }

    // 4. `run_read` truncated / non-JSON / wrong-pool, `read_object` transport/404/500, and `run_change` 302 redirect
    let env_std = EnvSource::from_pairs([
        (XO_ADDRESS_ENV, "xo.local:443"),
        (XO_READ_TOKEN_ENV, "read-token-1234567890"),
        (XO_WRITE_TOKEN_ENV, "write-token-1234567890"),
        (AI_XO_CA_FILE_ENV, ca_str.as_str()),
        (XCP_NG_POOL_ID_ENV, "pool-1"),
    ]);
    let mut cfg_w = cfg.clone();
    cfg_w.resource_identifier = "pool-1".to_string();
    cfg_w.allow_writes = true;
    for (cmd_str, resp_mode, expect_substr) in [
        ("xo-cli rest get vms", "trunc", "larger than"),
        ("xo-cli rest get vms", "html", "not JSON"),
        (
            "xo-cli rest get vms/11111111-1111-4111-8111-111111111111",
            "other_pool",
            "other-pool",
        ),
        (
            "xo-cli rest post vms/11111111-1111-4111-8111-111111111111/actions/clean_reboot",
            "read_404",
            "has no VM",
        ),
        (
            "xo-cli rest post vms/11111111-1111-4111-8111-111111111111/actions/clean_reboot",
            "read_500",
            "HTTP 500",
        ),
        (
            "xo-cli rest post vms/11111111-1111-4111-8111-111111111111/actions/clean_reboot",
            "read_err",
            "while reading VM",
        ),
        (
            "xo-cli rest post vms/11111111-1111-4111-8111-111111111111/actions/clean_reboot",
            "post_302",
            "redirect",
        ),
    ] {
        let mode = resp_mode.to_string();
        let rt = XoRuntime {
            transport: Arc::new(move |req: XoHttpRequest| {
                let mode = mode.clone();
                Box::pin(async move {
                    if req.path.contains("/users/me") {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"id":"u1","name":"r","permission":"none"}"#.to_string(),
                            truncated: false,
                        });
                    }
                    if req.path.contains("/acl-privileges") {
                        return Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: "[]".to_string(),
                            truncated: false,
                        });
                    }
                    match mode.as_str() {
                        "trunc" => Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: "[]".to_string(),
                            truncated: true,
                        }),
                        "html" => Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("text/html".to_string()),
                            location: None,
                            body: "<html>login</html>".to_string(),
                            truncated: false,
                        }),
                        "other_pool" => Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"uuid":"11111111-1111-4111-8111-111111111111","$poolId":"other-pool"}"#.to_string(),
                            truncated: false,
                        }),
                        "read_404" => Ok(XoHttpResponse {
                            status_code: 404,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"error":"not found"}"#.to_string(),
                            truncated: false,
                        }),
                        "read_500" => Ok(XoHttpResponse {
                            status_code: 500,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"error":"boom"}"#.to_string(),
                            truncated: false,
                        }),
                        "read_err" => Err(XoTransportError::new(
                            XoTransportFailureKind::Reset,
                            "eof",
                            Some("ECONNRESET"),
                        )),
                        _ if req.method == XenOrchestraApiMethod::Post => Ok(XoHttpResponse {
                            status_code: 302,
                            content_type: None,
                            location: Some("https://xo.local/login".to_string()),
                            body: String::new(),
                            truncated: false,
                        }),
                        _ => Ok(XoHttpResponse {
                            status_code: 200,
                            content_type: Some("application/json".to_string()),
                            location: None,
                            body: r#"{"uuid":"11111111-1111-4111-8111-111111111111","$poolId":"pool-1"}"#.to_string(),
                            truncated: false,
                        }),
                    }
                })
            }),
            now_ms: Arc::new(|| 1_700_000_000_000),
            sleep: Arc::new(|_| Box::pin(async {})),
            poll_interval_ms: 1,
            user_agent: "ou-agent-test".to_string(),
        };
        let argv: Vec<String> = cmd_str.split_whitespace().map(str::to_string).collect();
        let policy = crate::resource_ai::evaluate_resource_argv(AiResourceType::XcpNgPool, &argv);
        let guarded = GuardedCommand {
            display_command: cmd_str.to_string(),
            program: "xo-cli".to_string(),
            args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
            argv,
            tier: policy.tier,
            policy,
            timeout_in_ms: 10_000,
            resource_type: AiResourceType::XcpNgPool,
        };
        let res = execute_with(&cfg_w, &env_std, &guarded, &rt).await;
        let combined = format!(
            "{}\n{}\n{}",
            res.stdout,
            res.stderr,
            res.error.as_deref().unwrap_or_default()
        );
        assert!(
            combined
                .to_lowercase()
                .contains(&expect_substr.to_lowercase()),
            "{resp_mode}: expected '{expect_substr}' in '{combined}'"
        );
    }

    // 5. `transport.rs` edge cases: TCP drop during TLS handshake (ECONNRESET), invalid header, connect timeout
    let drop_listener = TcpListener::bind("127.0.0.1:0").await?;
    let drop_port = drop_listener.local_addr()?.port();
    let drop_srv = tokio::spawn(async move {
        if let Ok((sock, _)) = drop_listener.accept().await {
            drop(sock);
        }
    });
    let pem_self = cert.cert.pem();
    let e_drop = xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port: drop_port,
        tls_server_name: "xo.local".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/".to_string(),
        headers: vec![],
        body: None,
        ca: pem_self.clone(),
        timeout_in_ms: 3_000,
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected tls drop")?;
    assert_eq!(e_drop.kind, XoTransportFailureKind::Tls);
    drop_srv.abort();

    // Pre-TLS hang timeout -> Connect timeout
    let hang_listener = TcpListener::bind("127.0.0.1:0").await?;
    let hang_port = hang_listener.local_addr()?.port();
    let hang_srv = tokio::spawn(async move {
        if let Ok((_sock, _)) = hang_listener.accept().await {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    let e_hang = xo_send(XoHttpRequest {
        hostname: "127.0.0.1".to_string(),
        port: hang_port,
        tls_server_name: "xo.local".to_string(),
        method: XenOrchestraApiMethod::Get,
        path: "/".to_string(),
        headers: vec![],
        body: None,
        ca: pem_self,
        timeout_in_ms: 40,
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected connect timeout")?;
    assert_eq!(e_hang.kind, XoTransportFailureKind::Connect);
    hang_srv.abort();

    Ok(())
}
