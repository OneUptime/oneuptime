//! Which servers are reached (#17371), and what is said of one that is not.

use crate::{client, reach, serving, taking_any, trusting, TestResult};
use ou_tls::testing::{Certificate, Server, Speaks, TestError, Wanted, HOST, RSA_KEY_EXCHANGE};
use ou_tls::{Check, Options, Version};
use std::sync::mpsc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TLS13: &str = "TLS_AES_256_GCM_SHA384";
const NO_CIPHER: &str = "ERR_SSL_SSL/TLS_ALERT_HANDSHAKE_FAILURE: no common cipher, or no site \
    under this name: the server refused every TLS cipher offered (alert 40, handshake failure)";
const NO_VERSION: &str = "ERR_SSL_TLSV1_ALERT_PROTOCOL_VERSION: no common TLS version: the server \
    speaks none that this connection allows (TLS 1.2 and 1.3 unless set otherwise)";
const WEAK_KEY: &str = "ERR_SSL_DH_KEY_TOO_SMALL: the server's Diffie-Hellman key is too short: \
    at least 2048 bits are needed";
const NOT_TLS: &str = "ERR_SSL_WRONG_VERSION_NUMBER: the server does not speak TLS on this port";
const CLOSED: &str =
    "ECONNRESET: the server closed the connection before the TLS handshake was done";

/// An authority, and a server's certificate it signed.
fn certificates() -> Result<(Certificate, Certificate), TestError> {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let server = root.sign(Wanted::default())?;
    Ok((root, server))
}

/// What comes of a client that checks the certificate, and of one that does not, with each
/// server, compared with what came of Node's.
async fn compare(rows: &[(Speaks, &str)]) -> TestResult {
    let (root, certificate) = certificates()?;
    let clients = [trusting(&root)?, taking_any(&root)?];
    let mut wrong = Vec::new();
    for (speaks, expected) in rows {
        let server = serving(*speaks, &certificate).await?;
        for client in &clients {
            let came = reach(&server, client, HOST).await?;
            if came != *expected {
                wrong.push(format!("{speaks:?}: {came}, not {expected}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The five kinds of site of the issue, with the cipher in OpenSSL's words.
#[tokio::test]
async fn the_five_kinds_of_site_are_reached() -> TestResult {
    compare(&Speaks::SITES).await
}

#[tokio::test]
async fn a_server_with_one_cipher_is_reached_as_node_reached_it() -> TestResult {
    let taken = [
        "ECDHE-RSA-AES256-GCM-SHA384",
        "ECDHE-RSA-CHACHA20-POLY1305",
        "ECDHE-RSA-AES128-SHA256",
        "ECDHE-RSA-AES256-SHA",
        "ECDHE-RSA-AES128-SHA",
        "AES128-GCM-SHA256",
        "AES256-SHA256",
        "AES128-SHA256",
        "AES256-SHA",
        "AES128-SHA",
        "AES256-CCM",
        "ARIA256-GCM-SHA384",
        "DHE-RSA-AES128-GCM-SHA256",
        "DHE-RSA-CHACHA20-POLY1305",
        "DHE-RSA-AES256-CCM",
        "DHE-RSA-AES256-SHA256",
        "DHE-RSA-AES256-SHA",
    ];
    let mut rows: Vec<(Speaks, &str)> = taken
        .iter()
        .map(|cipher| (Speaks::Tls12(cipher), *cipher))
        .collect();
    // Without encryption, without a certificate, or with a tag too short: never.
    for cipher in [
        "NULL-SHA256",
        "ADH-AES256-GCM-SHA384",
        "AECDH-AES256-SHA",
        "AES256-CCM8",
    ] {
        rows.push((Speaks::Tls12(cipher), NO_CIPHER));
    }
    compare(&rows).await
}

#[tokio::test]
async fn a_server_with_one_key_exchange_is_reached_as_node_reached_it() -> TestResult {
    let tls12 = "ECDHE-RSA-AES128-GCM-SHA256";
    let mut rows = vec![
        (Speaks::Group13("X25519MLKEM768"), TLS13),
        (Speaks::Group12("brainpoolP256r1"), NO_CIPHER),
        (Speaks::Signature("RSA+SHA1"), NO_CIPHER),
        (Speaks::Signature("RSA+SHA256"), tls12),
        (Speaks::Signature("rsa_pss_rsae_sha256"), tls12),
    ];
    for group in ["X25519", "prime256v1", "secp384r1", "secp521r1", "X448"] {
        rows.push((Speaks::Group12(group), tls12));
        rows.push((Speaks::Group13(group), TLS13));
    }
    compare(&rows).await
}

/// A server with a Diffie-Hellman group of its own is reached if that has 2048 bits. OpenSSL 4,
/// which the servers here are, takes one of RFC 7919 where a client offers it: this one does not.
#[tokio::test]
async fn a_server_with_a_group_of_its_own_is_reached_from_2048_bits_on() -> TestResult {
    let (root, certificate) = certificates()?;
    for (bits, expected) in [
        (1024, WEAK_KEY),
        (1536, WEAK_KEY),
        (2048, "DHE-RSA-AES256-GCM-SHA384"),
    ] {
        let server = serving(Speaks::Dhe(bits), &certificate).await?;
        for check in [Check::Required, Check::Skipped] {
            let options = Options {
                check,
                groups: Some("X25519".to_string()),
                ..Options::default()
            };
            let came = reach(&server, &client(&root, options)?, HOST).await?;
            assert_eq!(came, expected, "{bits} bits, {check:?}");
        }
    }
    Ok(())
}

/// What the probe asks of a site: whether it takes a key exchange that holds against a quantum
/// computer, and which.
#[tokio::test]
async fn a_post_quantum_key_exchange_is_told_from_the_others() -> TestResult {
    let (root, certificate) = certificates()?;
    let hybrids = "X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024";
    let asking = |groups: &str| {
        let options = Options {
            groups: Some(groups.to_string()),
            ..Options::default()
        };
        client(&root, options)
    };
    for (group, is_hybrid) in [
        ("X25519MLKEM768", true),
        ("SecP256r1MLKEM768", true),
        ("SecP384r1MLKEM1024", true),
        ("X25519", false),
        ("prime256v1", false),
        ("ffdhe2048", false),
    ] {
        let server = serving(Speaks::Group13(group), &certificate).await?;
        // Asked for by its name, any group is reached.
        let stream = TcpStream::connect(server.address).await?;
        let stream = asking(group)?.connect(HOST, stream).await?;
        assert_eq!(stream.session().is_post_quantum(), is_hybrid, "{group}");
        let expected = if is_hybrid { TLS13 } else { NO_CIPHER };
        let came = reach(&server, &asking(hybrids)?, HOST).await?;
        assert_eq!(came, expected, "{group}");
    }
    let server = serving(RSA_KEY_EXCHANGE, &certificate).await?;
    let stream = TcpStream::connect(server.address).await?;
    let stream = trusting(&root)?.connect(HOST, stream).await?;
    assert!(!stream.session().is_post_quantum(), "TLS 1.2 has none");
    // `auto` is Node's word for all it offers by default.
    let server = serving(Speaks::Group13("X448"), &certificate).await?;
    assert_eq!(reach(&server, &asking("auto")?, HOST).await?, TLS13);
    for groups in ["NoSuchGroup", "X25519\0", "X\u{fc}"] {
        let refused = asking(groups).err().ok_or("it was taken")?.to_string();
        assert!(refused.contains("no such key exchange"), "{refused}");
    }
    Ok(())
}

/// TLS 1.0 and 1.1 are refused, also when the lowest version is set to them, unless the client
/// lowers the security level as well, which a workflow's code can.
#[tokio::test]
async fn tls_1_0_and_1_1_are_refused() -> TestResult {
    let (root, certificate) = certificates()?;
    for (speaks, version) in [
        (Speaks::Tls10, Version::Tls10),
        (Speaks::Tls11, Version::Tls11),
    ] {
        let server = serving(speaks, &certificate).await?;
        for client in [trusting(&root)?, taking_any(&root)?] {
            assert_eq!(reach(&server, &client, HOST).await?, NO_VERSION);
        }
        let lowest = Options {
            min_version: Some(version),
            ..Options::default()
        };
        let at_level_0 = Options {
            ciphers: Some("DEFAULT:@SECLEVEL=0".to_string()),
            ..lowest.clone()
        };
        let came = reach(&server, &client(&root, lowest)?, HOST).await?;
        assert_eq!(came, NO_VERSION, "{version:?}");
        let came = reach(&server, &client(&root, at_level_0)?, HOST).await?;
        assert_eq!(came, "ECDHE-RSA-AES256-SHA", "{version:?}");
    }
    Ok(())
}

/// Node's `ciphers`, `minVersion` and `maxVersion`.
#[tokio::test]
async fn a_client_can_name_its_ciphers_and_versions() -> TestResult {
    let (root, certificate) = certificates()?;
    let server = serving(Speaks::Anything, &certificate).await?;
    let ciphers = |ciphers: &str| Options {
        ciphers: Some(ciphers.to_string()),
        ..Options::default()
    };
    let (tls12, tls13) = (Some(Version::Tls12), Some(Version::Tls13));
    let up_to_tls12 = |named: &str| Options {
        max_version: tls12,
        ..ciphers(named)
    };
    let from_tls13 = |named: &str| Options {
        min_version: tls13,
        ..ciphers(named)
    };
    for (options, expected) in [
        // Ciphers of TLS 1.2 leave TLS 1.3 its own.
        (ciphers("AES128-SHA"), TLS13),
        (ciphers("ALL"), TLS13),
        (from_tls13("AES128-SHA"), TLS13),
        (from_tls13(""), TLS13),
        (up_to_tls12("AES128-SHA"), "AES128-SHA"),
        (up_to_tls12("DHE-RSA-AES256-SHA"), "DHE-RSA-AES256-SHA"),
        (
            ciphers("TLS_CHACHA20_POLY1305_SHA256"),
            "TLS_CHACHA20_POLY1305_SHA256",
        ),
        (
            ciphers("AES128-SHA:TLS_AES_128_GCM_SHA256"),
            "TLS_AES_128_GCM_SHA256",
        ),
        // The standard name of one of TLS 1.2, also one that is left out.
        (
            up_to_tls12("TLS_RSA_WITH_AES_256_GCM_SHA384"),
            "AES256-GCM-SHA384",
        ),
        (
            up_to_tls12("AES128-SHA:AES256-SHA:!TLS_RSA_WITH_AES_128_CBC_SHA"),
            "AES256-SHA",
        ),
        // Names nobody knows are passed over where others are left.
        (
            up_to_tls12("NO-SUCH:TLS_NO_WITH_SUCH:AES128-SHA"),
            "AES128-SHA",
        ),
        (
            ciphers("TLS_NO_SUCH:TLS_AES_128_GCM_SHA256"),
            "TLS_AES_128_GCM_SHA256",
        ),
    ] {
        let words = format!("{options:?}");
        let came = reach(&server, &client(&root, options)?, HOST).await?;
        assert_eq!(came, expected, "{words}");
    }
    // Ciphers of TLS 1.3 alone leave TLS 1.2 out, and never the other way around.
    for (speaks, named, expected) in [
        (
            Speaks::Tls12("AES128-SHA"),
            "TLS_AES_128_GCM_SHA256",
            NO_VERSION,
        ),
        (Speaks::Tls13, "AES128-SHA", TLS13),
    ] {
        let server = serving(speaks, &certificate).await?;
        let came = reach(&server, &client(&root, ciphers(named))?, HOST).await?;
        assert_eq!(came, expected, "{named}");
    }
    // What cannot be used is said when the client is made.
    for (options, expected) in [
        (ciphers("NO-SUCH-CIPHER"), "no cipher match"),
        (ciphers("TLS_NO_WITH_SUCH"), "no cipher match"),
        (ciphers("TLS_NO_SUCH:AES128-SHA"), "no cipher match"),
        (ciphers(":"), "no cipher match"),
        (ciphers("AES128-SHA\0"), "NUL"),
        (
            Options {
                min_version: tls13,
                max_version: tls12,
                ..Options::default()
            },
            "no TLS version is left",
        ),
    ] {
        let refused = client(&root, options).err().map(|error| error.to_string());
        let refused = refused.unwrap_or_default();
        assert!(refused.contains(expected), "{refused}");
    }
    Ok(())
}

/// A port that answers without TLS, and one that closes the connection.
#[tokio::test]
async fn what_is_no_tls_server_is_told_apart() -> TestResult {
    let (root, _) = certificates()?;
    let client = trusting(&root)?;
    let plain = Server::start(|mut stream| async move {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        let _ = stream.read(&mut [0; 4096]).await;
    })
    .await?;
    let came = reach(&plain, &client, HOST).await?;
    assert_eq!(came, NOT_TLS);
    let closes = Server::start(|mut stream| async move {
        let _ = stream.read(&mut [0; 4096]).await;
        let _ = stream.shutdown().await;
    })
    .await?;
    assert_eq!(reach(&closes, &client, HOST).await?, CLOSED);
    Ok(())
}

/// A server that answers the client's first message with `answer`, whatever it was.
async fn answering_with(answer: Vec<u8>) -> Result<Server, TestError> {
    Server::start(move |mut stream| {
        let answer = answer.clone();
        async move {
            let _ = stream.read(&mut [0; 8192]).await;
            let _ = stream.write_all(&answer).await;
            let _ = stream.read(&mut [0; 8192]).await;
        }
    })
    .await
}

/// What a server ends a handshake with (an alert), by number: Node's code for it and its name.
const ALERTS: [(u8, &str, &str); 34] = [
    (10, "SSL/TLS_ALERT_UNEXPECTED_MESSAGE", "unexpected message"),
    (20, "SSL/TLS_ALERT_BAD_RECORD_MAC", "bad record mac"),
    (21, "TLSV1_ALERT_DECRYPTION_FAILED", "decryption failed"),
    (22, "TLSV1_ALERT_RECORD_OVERFLOW", "record overflow"),
    (
        30,
        "SSL/TLS_ALERT_DECOMPRESSION_FAILURE",
        "decompression failure",
    ),
    (40, "SSL/TLS_ALERT_HANDSHAKE_FAILURE", "handshake failure"),
    (41, "SSL/TLS_ALERT_NO_CERTIFICATE", "no certificate"),
    (42, "SSL/TLS_ALERT_BAD_CERTIFICATE", "bad certificate"),
    (
        43,
        "SSL/TLS_ALERT_UNSUPPORTED_CERTIFICATE",
        "unsupported certificate",
    ),
    (
        44,
        "SSL/TLS_ALERT_CERTIFICATE_REVOKED",
        "certificate revoked",
    ),
    (
        45,
        "SSL/TLS_ALERT_CERTIFICATE_EXPIRED",
        "certificate expired",
    ),
    (
        46,
        "SSL/TLS_ALERT_CERTIFICATE_UNKNOWN",
        "certificate unknown",
    ),
    (47, "SSL/TLS_ALERT_ILLEGAL_PARAMETER", "illegal parameter"),
    (48, "TLSV1_ALERT_UNKNOWN_CA", "unknown ca"),
    (49, "TLSV1_ALERT_ACCESS_DENIED", "access denied"),
    (50, "TLSV1_ALERT_DECODE_ERROR", "decode error"),
    (51, "TLSV1_ALERT_DECRYPT_ERROR", "decrypt error"),
    (60, "TLSV1_ALERT_EXPORT_RESTRICTION", "export restriction"),
    (
        71,
        "TLSV1_ALERT_INSUFFICIENT_SECURITY",
        "insufficient security",
    ),
    (80, "TLSV1_ALERT_INTERNAL_ERROR", "internal error"),
    (
        86,
        "TLSV1_ALERT_INAPPROPRIATE_FALLBACK",
        "inappropriate fallback",
    ),
    (90, "TLSV1_ALERT_USER_CANCELLED", "user cancelled"),
    (100, "TLSV1_ALERT_NO_RENEGOTIATION", "no renegotiation"),
    (109, "TLSV13_ALERT_MISSING_EXTENSION", "missing extension"),
    (110, "TLSV1_UNSUPPORTED_EXTENSION", "unsupported extension"),
    (
        111,
        "TLSV1_CERTIFICATE_UNOBTAINABLE",
        "certificate unobtainable",
    ),
    (112, "TLSV1_UNRECOGNIZED_NAME", "unrecognized name"),
    (
        113,
        "TLSV1_BAD_CERTIFICATE_STATUS_RESPONSE",
        "bad certificate status response",
    ),
    (
        114,
        "TLSV1_BAD_CERTIFICATE_HASH_VALUE",
        "bad certificate hash value",
    ),
    (
        115,
        "TLSV1_ALERT_UNKNOWN_PSK_IDENTITY",
        "unknown psk identity",
    ),
    (
        116,
        "TLSV13_ALERT_CERTIFICATE_REQUIRED",
        "certificate required",
    ),
    (
        120,
        "TLSV1_ALERT_NO_APPLICATION_PROTOCOL",
        "no application protocol",
    ),
    // Node had no code of TLS for one nobody has a name for, but that of a closed connection.
    (99, "", ""),
    (200, "", ""),
];

#[tokio::test]
async fn an_alert_is_told_by_name_with_the_code_node_had() -> TestResult {
    let (root, _) = certificates()?;
    let client = trusting(&root)?;
    let mut wrong = Vec::new();
    for (number, code, name) in ALERTS {
        let server = answering_with(vec![21, 3, 3, 0, 2, 2, number]).await?;
        let came = reach(&server, &client, HOST).await?;
        let (code, told) = match name {
            "" => ("ECONNRESET: ".to_string(), format!("(alert {number})")),
            _ => (
                format!("ERR_SSL_{code}: "),
                format!("(alert {number}, {name})"),
            ),
        };
        let means = match number {
            40 | 71 => "no common cipher",
            _ => "the server ended the TLS connection",
        };
        if !(came.starts_with(&format!("{code}{means}")) && came.ends_with(&told)) {
            wrong.push(came);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// An old server need not say that it knows no newer version: it answers in its own.
#[tokio::test]
async fn an_answer_in_an_old_version_is_told_as_one() -> TestResult {
    let (root, _) = certificates()?;
    let client = trusting(&root)?;
    for version in [0, 1, 2] {
        let hello = [&[3, version][..], &[7; 32], &[0, 0x00, 0x2f, 0]].concat();
        let server = answering_with(in_one_record(version, &[message(2, &hello)])).await?;
        let expected = NO_VERSION.replace("TLSV1_ALERT_PROTOCOL_VERSION", "UNSUPPORTED_PROTOCOL");
        assert_eq!(
            reach(&server, &client, HOST).await?,
            expected,
            "3.{version}"
        );
    }
    Ok(())
}

/// Node handed on whatever a server sends as its OCSP response. OpenSSL 4 ends the handshake
/// over one it cannot read, so that has a reason of its own: whoever asked can go without.
#[tokio::test]
async fn an_ocsp_response_that_is_none_is_told() -> TestResult {
    let (root, certificate) = certificates()?;
    let answer = first_answer(&certificate.der()?, Some(b"no OCSP response"));
    let server = answering_with(answer).await?;
    let options = Options {
        ocsp: true,
        ..Options::default()
    };
    let came = reach(&server, &client(&root, options)?, HOST).await?;
    let expected = "the server sent an OCSP response that cannot be read";
    assert_eq!(came, expected);
    Ok(())
}

/// A server that knows nothing of RFC 5746 (secure renegotiation) is reached, where Node refused
/// it: the server before this one, on rustls, reached it.
#[tokio::test]
async fn a_server_without_secure_renegotiation_is_reached() -> TestResult {
    let (root, certificate) = certificates()?;
    let hello = first_answer(&certificate.der()?, None);
    let (say, heard) = mpsc::channel();
    let server = Server::start(move |mut stream| {
        let (hello, say) = (hello.clone(), say.clone());
        async move {
            let mut read = vec![0; 8192];
            let _ = stream.read(&mut read).await;
            let _ = stream.write_all(&hello).await;
            let answered = stream.read(&mut read).await.unwrap_or_default();
            let _ = say.send(read.get(..answered.min(6)).unwrap_or_default().to_vec());
        }
    })
    .await?;
    let came = reach(&server, &trusting(&root)?, HOST).await?;
    assert_eq!(came, CLOSED, "the server above goes no further");
    // A handshake record that holds a ClientKeyExchange: the client went on.
    let answer = heard.recv_timeout(Duration::from_secs(5))?;
    assert_eq!((answer.first(), answer.get(5)), (Some(&22), Some(&16)));
    Ok(())
}

/// What a server with the RSA key exchange answers first in TLS 1.2: a ServerHello
/// (`AES256-GCM-SHA384`), `certificate`, `ocsp` and a ServerHelloDone. Its hello has no
/// extension but the one that announces `ocsp`.
fn first_answer(certificate: &[u8], ocsp: Option<&[u8]>) -> Vec<u8> {
    const STATUS_REQUEST: [u8; 6] = [0, 4, 0, 5, 0, 0];
    let announced = ocsp.map_or(&[][..], |_| &STATUS_REQUEST);
    let hello = [&[3, 3][..], &[7; 32], &[0, 0x00, 0x9d, 0], announced].concat();
    let ocsp = ocsp.map(|response| message(22, &[&[1][..], &sized(response)].concat()));
    let messages = [
        message(2, &hello),
        message(11, &sized(&sized(certificate))),
        ocsp.unwrap_or_default(),
        message(14, &[]),
    ];
    in_one_record(3, &messages)
}

/// `content` after its length in three bytes.
fn sized(content: &[u8]) -> Vec<u8> {
    let length = u32::try_from(content.len()).unwrap_or_default();
    [&length.to_be_bytes()[1..], content].concat()
}

fn message(kind: u8, content: &[u8]) -> Vec<u8> {
    [&[kind][..], &sized(content)].concat()
}

/// One record of TLS with `messages`. `version` is 3 for TLS 1.2, 0 for SSL 3.
fn in_one_record(version: u8, messages: &[Vec<u8>]) -> Vec<u8> {
    let messages = messages.concat();
    let length = u16::try_from(messages.len()).unwrap_or_default();
    [&[22, 3, version][..], &length.to_be_bytes(), &messages].concat()
}
