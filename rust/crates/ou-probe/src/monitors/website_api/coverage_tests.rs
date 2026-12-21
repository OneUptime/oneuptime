use super::*;
use crate::monitors::network::HostResolver;
use crate::test_support::self_signed_localhost_leaf;
use aes::cipher::BlockEncrypt;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn aes_cbc_encrypt_test(key: &[u8], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let pad = 16 - (plaintext.len() % 16);
    let mut padded = plaintext.to_vec();
    padded.resize(plaintext.len() + pad, pad as u8);
    let mut out = Vec::with_capacity(padded.len());
    let mut prev = *iv;
    for chunk in padded.as_chunks::<16>().0 {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let blk = aes::Block::from_mut_slice(&mut block);
        match key.len() {
            16 => Aes128::new_from_slice(key)
                .map(|c| c.encrypt_block(blk))
                .unwrap_or(()),
            24 => Aes192::new_from_slice(key)
                .map(|c| c.encrypt_block(blk))
                .unwrap_or(()),
            32 => Aes256::new_from_slice(key)
                .map(|c| c.encrypt_block(blk))
                .unwrap_or(()),
            _ => {}
        }
        prev = block;
        out.extend_from_slice(&block);
    }
    out
}

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    if body.len() < 0x80 {
        out.push(body.len() as u8);
    } else if body.len() <= 0xFF {
        out.push(0x81);
        out.push(body.len() as u8);
    } else {
        out.push(0x82);
        out.push((body.len() >> 8) as u8);
        out.push((body.len() & 0xFF) as u8);
    }
    out.extend_from_slice(body);
    out
}

// ---------------------------------------------------------------------------
// 1. JSON5 parser (all syntax features, escapes, numbers, errors)
// ---------------------------------------------------------------------------

#[test]
fn json5_parser_covers_all_syntax_escapes_numbers_and_errors() -> TestResult {
    let doc = "\u{FEFF}// line comment\n/* block comment */\n{\n  unquoted_key: 'single\\x41\\u0042\\uD83D\\uDE00\\b\\f\\n\\r\\t\\v\\0\\\\\\\"\\'\\/\\z\\\ncont\\\r\n2',\n  $dollar: [ +42, -42, 0xFF, -0x10, .5, 5., 1e+3, 1E-2, true, false, null, ],\n  \"nested\": {},\n  'arr': [],\n}";
    let parsed = parse_json5_to_value(doc).map_err(|e| format!("parse failed: {e}"))?;
    assert_eq!(parsed["$dollar"][0], Value::Number(Number::from(42)));
    assert_eq!(parsed["$dollar"][2], Value::Number(Number::from(255)));
    assert_eq!(parsed["$dollar"][3], Value::Number(Number::from(-16)));
    assert_eq!(parsed["$dollar"][8], Value::Bool(true));
    assert_eq!(parsed["$dollar"][9], Value::Bool(false));
    assert_eq!(parsed["$dollar"][10], Value::Null);
    assert!(parsed["unquoted_key"]
        .as_str()
        .is_some_and(|s| s.contains("AB") && s.contains("cont2")));

    // Large unsigned and huge negative hex
    assert!(parse_json5_to_value("18446744073709551615").is_ok());
    assert!(parse_json5_to_value("-0xFFFFFFFFFFFFFFFF").is_ok());

    // Error paths
    for bad in [
        "/* unterminated",
        "{a: 1} trailing",
        "{1bad: 1}",
        "{a 1}",
        "{a: 1 b: 2}",
        "[1 2]",
        "'unterminated",
        "'raw\nnewline'",
        "'\\'",
        "'\\x1'",
        "'\\xZZ'",
        "'\\uD83D\\u0041'",
        "0x",
        "0xFFFFFFFFFFFFFFFFF",
        ".",
        "1e",
        "@",
    ] {
        assert!(
            parse_json5_to_value(bad).is_err(),
            "expected error for {bad}"
        );
    }
    // Exceed MAX_JSON5_DEPTH
    let deep = format!(
        "{}{}",
        "[".repeat(MAX_JSON5_DEPTH + 2),
        "]".repeat(MAX_JSON5_DEPTH + 2)
    );
    assert!(parse_json5_to_value(&deep).is_err());
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. Encrypted PEM keys (traditional AES-128/192/256 + PKCS#8 PBES2/PBKDF2)
// ---------------------------------------------------------------------------

#[test]
fn encrypted_pem_decryption_covers_traditional_pkcs8_and_all_errors() -> TestResult {
    let raw_key_payload = b"mock-der-key-bytes-1234567890";
    let iv: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let pass = "s3cr3t-pass";

    // Traditional encrypted PEM: AES-128-CBC (RSA), AES-192-CBC (EC), AES-256-CBC (RSA)
    for (cipher_name, key_len, header) in [
        ("AES-128-CBC", 16usize, "RSA PRIVATE KEY"),
        ("AES-192-CBC", 24usize, "EC PRIVATE KEY"),
        ("AES-256-CBC", 32usize, "RSA PRIVATE KEY"),
    ] {
        let key = evp_bytes_to_key_md5(pass.as_bytes(), &iv[..8], key_len);
        let ct = aes_cbc_encrypt_test(&key, &iv, raw_key_payload);
        let pem = format!(
            "-----BEGIN {header}-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: {cipher_name},{}\n\n{}\n-----END {header}-----\n",
            hex::encode(iv),
            STANDARD.encode(&ct)
        );
        let parsed = parse_client_private_key_pem(&pem, Some(pass))?;
        assert!(!parsed.secret_der().is_empty());
        // Missing passphrase error
        assert!(parse_client_private_key_pem(&pem, None).is_err());
        // Wrong passphrase -> bad padding error
        assert!(parse_client_private_key_pem(&pem, Some("wrong-pass")).is_err());
    }

    // Traditional PEM error cases
    assert!(decrypt_traditional_encrypted_pem(
        "-----BEGIN RSA PRIVATE KEY-----\n-----END RSA PRIVATE KEY-----",
        pass
    )
    .is_err());
    assert!(decrypt_traditional_encrypted_pem(
        "-----BEGIN RSA PRIVATE KEY-----\nDEK-Info: BADHEADER\n-----END RSA PRIVATE KEY-----",
        pass
    )
    .is_err());
    assert!(decrypt_traditional_encrypted_pem("-----BEGIN RSA PRIVATE KEY-----\nDEK-Info: DES-EDE3-CBC,0011\n-----END RSA PRIVATE KEY-----", pass).is_err());
    assert!(decrypt_traditional_encrypted_pem("-----BEGIN RSA PRIVATE KEY-----\nDEK-Info: AES-128-CBC,ZZZZ\n-----END RSA PRIVATE KEY-----", pass).is_err());
    assert!(decrypt_traditional_encrypted_pem("-----BEGIN RSA PRIVATE KEY-----\nDEK-Info: AES-128-CBC,00112233\n-----END RSA PRIVATE KEY-----", pass).is_err());
    assert!(decrypt_traditional_encrypted_pem(&format!("-----BEGIN RSA PRIVATE KEY-----\nDEK-Info: AES-128-CBC,{}\n!!!not-b64!!!\n-----END RSA PRIVATE KEY-----", hex::encode(iv)), pass).is_err());
    assert!(aes_cbc_decrypt(&[0u8; 16], &[0u8; 8], &[0u8; 16]).is_err());
    assert!(aes_cbc_decrypt(&[0u8; 12], &iv, &[0u8; 16]).is_err());

    // PKCS#8 PBES2 + PBKDF2 (SHA1 / SHA256 / SHA512) + AES-128/192/256-CBC!
    const OID_PBES2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0d];
    const OID_PBKDF2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x05, 0x0c];
    const OID_HMAC_SHA1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x07];
    const OID_HMAC_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x09];
    const OID_HMAC_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x0b];
    const OID_AES128_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x02];
    const OID_AES192_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x16];
    const OID_AES256_CBC: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2a];

    let salt = b"12345678";
    for (prf, prf_oid, enc_oid, key_len) in [
        (Pbkdf2Prf::Sha1, OID_HMAC_SHA1, OID_AES128_CBC, 16usize),
        (Pbkdf2Prf::Sha256, OID_HMAC_SHA256, OID_AES192_CBC, 24usize),
        (Pbkdf2Prf::Sha512, OID_HMAC_SHA512, OID_AES256_CBC, 32usize),
    ] {
        let dk = pbkdf2_hmac(prf, pass.as_bytes(), salt, 2, key_len);
        let ct = aes_cbc_encrypt_test(&dk, &iv, raw_key_payload);

        let mut pbkdf2_inner = Vec::new();
        pbkdf2_inner.extend_from_slice(&der_tlv(0x04, salt));
        pbkdf2_inner.extend_from_slice(&der_tlv(0x02, &[2])); // iterations = 2
        pbkdf2_inner.extend_from_slice(&der_tlv(0x02, &[key_len as u8])); // explicit key len
        pbkdf2_inner.extend_from_slice(&der_tlv(0x30, &der_tlv(0x06, prf_oid)));

        let mut kdf_seq = der_tlv(0x06, OID_PBKDF2);
        kdf_seq.extend_from_slice(&der_tlv(0x30, &pbkdf2_inner));

        let mut enc_seq = der_tlv(0x06, enc_oid);
        enc_seq.extend_from_slice(&der_tlv(0x04, &iv));

        let mut pbes2_params = der_tlv(0x30, &kdf_seq);
        pbes2_params.extend_from_slice(&der_tlv(0x30, &enc_seq));

        let mut alg_id = der_tlv(0x06, OID_PBES2);
        alg_id.extend_from_slice(&der_tlv(0x30, &pbes2_params));

        let mut top = der_tlv(0x30, &alg_id);
        top.extend_from_slice(&der_tlv(0x04, &ct));
        let der = der_tlv(0x30, &top);

        let pem = format!(
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\n{}\n-----END ENCRYPTED PRIVATE KEY-----\n",
            STANDARD.encode(&der)
        );
        let parsed = parse_client_private_key_pem(&pem, Some(pass))?;
        assert_eq!(parsed.secret_der(), raw_key_payload);
        assert!(parse_client_private_key_pem(&pem, None).is_err());
    }

    // DER & PKCS#8 error branches
    assert!(read_der_tlv(&[]).is_err());
    assert!(read_der_tlv(&[0x30]).is_err());
    assert!(read_der_tlv(&[0x30, 0x80]).is_err());
    assert!(read_der_tlv(&[0x30, 0x05, 0x01]).is_err());
    assert!(der_uint(&[]).is_err());
    assert_eq!(der_uint(&[0x00, 0x80]), Ok(0x80));
    assert!(decrypt_pkcs8_encrypted_pem(
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\n!!!\n-----END ENCRYPTED PRIVATE KEY-----",
        pass
    )
    .is_err());
    assert!(decrypt_pkcs8_encrypted_pem(
        &format!(
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\n{}\n-----END ENCRYPTED PRIVATE KEY-----",
            STANDARD.encode(der_tlv(0x04, b"x"))
        ),
        pass
    )
    .is_err());

    // load_client_identity (empty, bad cert PEM, no cert found, valid cert + key)
    assert!(load_client_identity(None, None, None)?.is_none());
    assert!(load_client_identity(Some("not-a-cert"), Some("k"), None).is_err());
    let (cert_der, key_der) = self_signed_localhost_leaf()?;
    let cert_pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        STANDARD.encode(&cert_der)
    );
    let key_pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(key_der.secret_der())
    );
    assert!(load_client_identity(Some(&cert_pem), Some(&key_pem), None)?.is_some());
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. SSRF IPv4/IPv6 verdict, validate_target_host, proxy/IO/TLS error classification
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct StaticResolver {
    result: Result<Vec<SocketAddr>, String>,
    delay_ms: u64,
}

#[async_trait]
impl HostResolver for StaticResolver {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<SocketAddr>, std::io::Error> {
        if self.delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
        }
        self.result
            .clone()
            .map_err(|m| std::io::Error::new(ErrorKind::NotFound, m))
    }
}

#[tokio::test]
async fn ssrf_and_error_classification_cover_all_ipv4_ipv6_proxy_io_and_tls_branches() -> TestResult
{
    // 1. All IPv4 refusal verdicts (forbidden + private)
    for (ip, allow_priv, expected_sub) in [
        ("255.255.255.255", true, "broadcast"),
        ("127.0.0.1", true, "loopback"),
        ("169.254.169.254", true, "link-local"),
        ("100.100.100.200", true, "cloud metadata"),
        ("192.0.0.192", true, "cloud metadata"),
        ("168.63.129.16", true, "cloud platform metadata"),
        ("0.0.0.0", true, "unspecified"),
        ("224.0.0.1", true, "multicast"),
        ("240.0.0.1", true, "reserved"),
        ("10.0.0.1", false, "private network"),
        ("172.16.0.1", false, "private network"),
        ("192.168.1.1", false, "private network"),
        ("100.64.0.1", false, "carrier-grade NAT"),
        ("192.0.0.1", false, "IETF protocol"),
        ("198.18.0.1", false, "benchmarking"),
        ("192.0.2.1", false, "documentation"),
        ("198.51.100.1", false, "documentation"),
        ("203.0.113.1", false, "documentation"),
    ] {
        let addr: Ipv4Addr = ip.parse()?;
        let msg = format_literal_ip_refusal(
            "Monitor target",
            IpAddr::V4(addr),
            allow_priv,
            Some(" HINT"),
        )
        .ok_or_else(|| format!("expected refusal for {ip}"))?;
        assert!(msg.contains(expected_sub), "ip={ip} msg={msg}");
    }
    assert!(ipv4_refusal_verdict(Ipv4Addr::new(8, 8, 8, 8), false).is_none());
    assert!(ipv4_refusal_verdict(Ipv4Addr::new(10, 0, 0, 1), true).is_none());

    // 2. All IPv6 refusal verdicts (mapped, NAT64, unspecified, loopback, metadata, translation, compat, 6to4, Teredo, link-local, multicast, ULA, docs)
    for (ip, allow_priv, expected_sub) in [
        ("::ffff:127.0.0.1", true, "loopback"),
        ("64:ff9b::169.254.169.254", true, "link-local"),
        ("::", true, "unspecified"),
        ("::1", true, "loopback"),
        ("fd00:ec2::254", true, "cloud metadata"),
        ("fd20:ce::254", true, "cloud metadata"),
        ("64:ff9b:1::1", true, "IPv4 translation"),
        ("::ffff:0:1.2.3.4", true, "IPv4 translation"),
        ("::127.0.0.1", true, "loopback"),
        ("2002:7f00:0001::1", true, "loopback"),
        ("2001:0000:7f00:0001:0000:0000:f5ff:fffe", true, "loopback"),
        ("2001:0000:0808:0808:0000:0000:80ff:fffe", true, "loopback"),
        ("fe80::1", true, "link-local"),
        ("ff02::1", true, "multicast"),
        ("fc00::1", false, "private network"),
        ("2001:db8::1", false, "documentation"),
    ] {
        let addr: Ipv6Addr = ip.parse()?;
        let msg = format_literal_ip_refusal(
            "Monitor target",
            IpAddr::V6(addr),
            allow_priv,
            Some(" HINT"),
        )
        .ok_or_else(|| format!("expected refusal for {ip}"))?;
        assert!(msg.contains(expected_sub), "ip={ip} msg={msg}");
    }
    assert!(ipv6_refusal_verdict("2606:4700:4700::1111".parse()?, false).is_none());
    assert!(is_ipv6_destination("2606:4700::1", &[]));
    assert!(is_ipv6_destination(
        "example.com",
        &[IpAddr::V6(Ipv6Addr::LOCALHOST)]
    ));

    // 3. validate_target_host & resolve_and_validate_ssrf
    let policy = SsrfPolicy::default();
    let ok_res = StaticResolver {
        result: Ok(vec![SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            443,
        )]),
        delay_ms: 0,
    };
    let priv_res = StaticResolver {
        result: Ok(vec![SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            443,
        )]),
        delay_ms: 0,
    };
    let err_res = StaticResolver {
        result: Err("nx".into()),
        delay_ms: 0,
    };
    let slow_res = StaticResolver {
        result: Ok(vec![]),
        delay_ms: 200,
    };

    assert_eq!(
        validate_target_host(
            "",
            80,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &ok_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Unresolved { timed_out: false }
    );
    assert!(matches!(
        validate_target_host(
            "93.184.216.34",
            80,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &ok_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Allowed(_)
    ));
    assert!(
        matches!(validate_target_host("10.0.0.1", 80, &policy, Some(" HINT"), MONITOR_TARGET_LABEL, &ok_res, Duration::from_secs(1)).await, TargetHostCheck::Refused(m) if m.contains("HINT"))
    );
    assert!(
        matches!(validate_target_host("app.cluster.local", 80, &policy, Some(" HINT"), MONITOR_TARGET_LABEL, &ok_res, Duration::from_secs(1)).await, TargetHostCheck::Refused(m) if m.contains("HINT"))
    );
    assert!(matches!(
        validate_target_host(
            "example.com",
            443,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &ok_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Allowed(_)
    ));
    assert!(
        matches!(validate_target_host("internal.example.com", 443, &policy, Some(" HINT"), MONITOR_TARGET_LABEL, &priv_res, Duration::from_secs(1)).await, TargetHostCheck::Refused(m) if m.contains("HINT"))
    );
    assert_eq!(
        validate_target_host(
            "bad.example.com",
            443,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &err_res,
            Duration::from_secs(1)
        )
        .await,
        TargetHostCheck::Unresolved { timed_out: false }
    );
    assert_eq!(
        validate_target_host(
            "slow.example.com",
            443,
            &policy,
            None,
            MONITOR_TARGET_LABEL,
            &slow_res,
            Duration::from_millis(20)
        )
        .await,
        TargetHostCheck::Unresolved { timed_out: true }
    );

    assert!(
        resolve_and_validate_ssrf("not a url", &policy, None, MONITOR_TARGET_LABEL)
            .await
            .is_err()
    );
    assert!(
        resolve_and_validate_ssrf("http://127.0.0.1:80/", &policy, None, MONITOR_TARGET_LABEL)
            .await
            .is_err()
    );
    assert!(resolve_and_validate_ssrf(
        "http://10.0.0.1:80/",
        &policy,
        Some(" HINT"),
        MONITOR_TARGET_LABEL
    )
    .await
    .is_err());

    // 4. read_bounded_bytes over local HTTP server (ok + content-length exceeded + chunked exceeded)
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        for i in 0..3 {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut b = [0u8; 512];
                let _ = s.read(&mut b).await;
                let resp = match i {
                    0 => "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_string(),
                    1 => "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n".to_string(),
                    _ => "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n14\r\n12345678901234567890\r\n0\r\n\r\n".to_string(),
                };
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        }
    });
    let http_client = reqwest::Client::new();
    let r0 = http_client
        .get(format!("http://127.0.0.1:{port}/0"))
        .send()
        .await?;
    assert_eq!(
        read_bounded_bytes(r0, 10).await.ok().map(|b| b.len()),
        Some(5)
    );
    let r1 = http_client
        .get(format!("http://127.0.0.1:{port}/1"))
        .send()
        .await?;
    assert_eq!(
        read_bounded_bytes(r1, 10)
            .await
            .err()
            .and_then(|e| e.error_code),
        Some(RESPONSE_TOO_LARGE.to_string())
    );
    let r2 = http_client
        .get(format!("http://127.0.0.1:{port}/2"))
        .send()
        .await?;
    assert_eq!(
        read_bounded_bytes(r2, 10)
            .await
            .err()
            .and_then(|e| e.error_code),
        Some(RESPONSE_TOO_LARGE.to_string())
    );
    let _ = srv.await;

    // 5. Proxy tunnel refusals, probe network failures, IO errors, TLS failures, error text!
    assert!(
        format_proxy_tunnel_refusal("h:443", Some("HTTP/1.1 407"), Some(407)).contains("user name")
    );
    assert!(format_proxy_tunnel_refusal("h:443", Some("HTTP/1.1 403"), Some(403)).contains("403"));
    assert!(format_proxy_tunnel_refusal("h:443", None, None).contains("h:443"));

    for kind in [
        ProbeNetworkFailureKind::NoSourceAddress,
        ProbeNetworkFailureKind::AddressFamilyNotSupported,
        ProbeNetworkFailureKind::NetworkUnreachable,
    ] {
        for ipv6 in [false, true] {
            let (cause, det) = classify_probe_network_failure(kind, "h", ipv6, "connect err.");
            assert!(!cause.is_empty());
            assert!(det.error_code.is_some());
        }
    }
    for io_err in [
        std::io::Error::from(ErrorKind::AddrNotAvailable),
        std::io::Error::from(ErrorKind::NetworkUnreachable),
        std::io::Error::from_raw_os_error(97),
        std::io::Error::other("cannot assign requested address"),
        std::io::Error::other("address family not supported"),
        std::io::Error::other("network is unreachable"),
        std::io::Error::from(ErrorKind::ConnectionRefused),
        std::io::Error::from(ErrorKind::ConnectionReset),
        std::io::Error::from(ErrorKind::ConnectionAborted),
        std::io::Error::from(ErrorKind::HostUnreachable),
        std::io::Error::from(ErrorKind::TimedOut),
        std::io::Error::from(ErrorKind::UnexpectedEof),
    ] {
        let f = classify_io_error(&io_err, "example.com", true, Some(443));
        assert!(!f.failure_cause.is_empty());
    }
    for tls in [
        TlsVerifyFailure::Expired,
        TlsVerifyFailure::SelfSigned,
        TlsVerifyFailure::UnknownAuthority,
        TlsVerifyFailure::Revoked,
        TlsVerifyFailure::Handshake("bad protocol".into()),
    ] {
        let f = classify_tls_failure(tls);
        assert!(f.error_code.is_some());
    }
    for text in [
        "network error",
        "timeout exceeded",
        "request aborted",
        "canceled",
        "connection refused",
        "connection reset",
        "connection closed",
        "connection failed",
        "getaddrinfo ENOTFOUND x",
        "ECONNABORTED",
        "certificate has been revoked",
        "certificate has expired",
        "self-signed certificate",
        "certificate signed by unknown authority",
        "tls handshake corruptmessage",
        "host unreachable",
        "network unreachable",
        "something completely novel",
    ] {
        let f = classify_error_text(text, false);
        assert!(!f.failure_cause.is_empty());
    }

    // 6. ClassifyingTlsVerifier over real self-signed TLS listener (SelfSigned + allow_self_signed)
    let (cert_der, key_der) = self_signed_localhost_leaf()?;
    let srv_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)?,
    );
    let acceptor = TlsAcceptor::from(srv_cfg);
    let tls_l = TcpListener::bind("127.0.0.1:0").await?;
    let tls_p = tls_l.local_addr()?.port();
    let tls_srv = tokio::spawn(async move {
        for _ in 0..2 {
            if let Ok((st, _)) = tls_l.accept().await {
                let acc = acceptor.clone();
                tokio::spawn(async move {
                    if let Ok(mut t) = acc.accept(st).await {
                        let mut b = [0u8; 256];
                        let _ = t.read(&mut b).await;
                        let _ = t.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                        let _ = t.shutdown().await;
                    }
                });
            }
        }
    });
    let fail_slot = Arc::new(Mutex::new(None));
    let cfg_strict = build_classifying_tls_config(
        &TrustedCas::default(),
        Arc::clone(&fail_slot),
        false,
        None,
        None,
    )?;
    let strict_client = reqwest::Client::builder()
        .use_preconfigured_tls(cfg_strict)
        .build()?;
    let err = strict_client
        .get(format!("https://localhost:{tls_p}/"))
        .send()
        .await
        .err()
        .ok_or("expected self-signed err")?;
    let classified = classify_reqwest_error(
        err,
        "localhost",
        false,
        Duration::from_secs(5),
        fail_slot.lock().clone(),
    );
    assert_eq!(classified.error_code.as_deref(), Some("SELF_SIGNED_CERT"));

    let allow_slot = Arc::new(Mutex::new(None));
    let cfg_allow =
        build_classifying_tls_config(&TrustedCas::default(), allow_slot, true, None, None)?;
    let allow_client = reqwest::Client::builder()
        .use_preconfigured_tls(cfg_allow)
        .build()?;
    let ok_resp = allow_client
        .get(format!("https://localhost:{tls_p}/"))
        .send()
        .await?;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let _ = tls_srv.await;
    Ok(())
}
