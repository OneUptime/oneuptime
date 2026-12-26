//! What a request may say of its own TLS (`https.Agent` of a script, the fields of a workflow's
//! step): what makes a client, what is refused and in which words, and that none of it is ever
//! printed.

use std::net::Ipv4Addr;
use std::sync::{mpsc, Arc};

use http::{HeaderMap, Method};
use ou_http_kit::testing::{TestCa, TestError};
use ou_http_kit::tls::is_certificate_pem;
use ou_http_kit::{
    node_tls_config_with_options, CertificateCheck, PinnedRequest, TlsOptions, TrustRoots,
};
use rcgen::{CertificateParams, KeyPair};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

/// Why no client is made of `options`; nothing if one is.
fn refusal(options: &TlsOptions) -> String {
    let roots = TrustRoots::web_pki();
    let made = node_tls_config_with_options(CertificateCheck::Required, &roots, options);
    made.err().unwrap_or_default()
}

fn ciphers(ciphers: &str) -> TlsOptions {
    TlsOptions {
        ciphers: Some(ciphers.to_string()),
        ..TlsOptions::default()
    }
}

fn versions(min: &str, max: &str) -> TlsOptions {
    TlsOptions {
        min_version: Some(min.to_string()),
        max_version: Some(max.to_string()),
        ..TlsOptions::default()
    }
}

#[test]
fn what_cannot_be_used_is_said_when_the_client_is_made() {
    let method = |method: &str| TlsOptions {
        secure_protocol: Some(method.to_string()),
        ..TlsOptions::default()
    };
    let twice = TlsOptions {
        min_version: Some("TLSv1.2".to_string()),
        ..method("TLSv1_2_method")
    };
    let bundle = TlsOptions {
        pfx: Some(vec![0x30, 0x82]),
        ..TlsOptions::default()
    };
    for (options, words) in [
        (TlsOptions::default(), ""),
        (versions("TLSv1.3", "TLSv1.3"), ""),
        (versions("SSLv3", "TLSv1.3"), ""),
        (
            versions("TLSv1.3", "TLSv1.2"),
            "minVersion cannot be greater than maxVersion",
        ),
        (versions("TLSv9", "TLSv1.3"), "Invalid TLS version 'TLSv9'"),
        (method("TLS_method"), ""),
        (method("TLSv1_3_method"), ""),
        (method("TLSv1_2_method"), ""),
        (
            method("TLSv1_method"),
            "Unsupported TLS protocol 'TLSv1_method'",
        ),
        (
            method("BOGUS_method"),
            "Unknown secureProtocol 'BOGUS_method'",
        ),
        (
            twice,
            "Cannot set secureProtocol together with minVersion or maxVersion",
        ),
        (ciphers("TLS_AES_256_GCM_SHA384"), ""),
        (ciphers("ECDHE-RSA-AES128-GCM-SHA256"), ""),
        (
            ciphers("ALL:TLS13:TLS12:ECDHE:RSA:ECDSA:AES:AES256:SHA256"),
            "",
        ),
        (ciphers("NOT_A_REAL_CIPHER"), "no cipher match"),
        (ciphers("  : , "), "no cipher match"),
        (
            bundle,
            "PKCS#12 (pfx) client bundles are not supported; supply PEM cert and key instead",
        ),
    ] {
        let said = refusal(&options);
        match words {
            "" => assert_eq!(said, "", "{options:?}"),
            words => assert!(said.contains(words), "{options:?}: {said}"),
        }
    }
    // Ciphers of TLS 1.3 alone, and no TLS 1.3 to use them with.
    let none_left = TlsOptions {
        max_version: Some("TLSv1.2".to_string()),
        ..ciphers("TLS_AES_256_GCM_SHA384")
    };
    assert_ne!(refusal(&none_left), "");
}

/// What rustls has no use for, where the agent and the CLI make the connection.
#[cfg(not(feature = "openssl"))]
#[test]
fn what_rustls_does_without_is_refused_as_well() {
    let no_name = TlsOptions {
        servername: Some("bad host name!".to_string()),
        ..TlsOptions::default()
    };
    for (options, words) in [
        (
            versions("TLSv1", "TLSv1.1"),
            "No supported TLS protocol versions match minVersion/maxVersion",
        ),
        (no_name, "Invalid TLS servername 'bad host name!'"),
    ] {
        let said = refusal(&options);
        assert!(said.contains(words), "{options:?}: {said}");
    }
    assert_eq!(refusal(&ciphers("!AES128:-CHACHA20:+SHA384")), "");
}

#[test]
fn a_client_s_own_certificate_comes_with_its_key() -> Result<(), TestError> {
    const LOCKED: &str =
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAA\n-----END ENCRYPTED PRIVATE KEY-----";
    let key = KeyPair::generate()?;
    let certificate = CertificateParams::new(vec!["client.test".to_string()])?.self_signed(&key)?;
    let (certificate, key) = (certificate.pem(), key.serialize_pem());
    assert!(is_certificate_pem(&certificate));
    assert!(!is_certificate_pem("not a pem"));
    assert!(!is_certificate_pem(&key));

    let shown = |certificate: &str, key: &str| TlsOptions {
        cert_pems: vec![certificate.to_string()],
        key_pems: vec![key.to_string()],
        ..TlsOptions::default()
    };
    assert_eq!(refusal(&shown(&certificate, &key)), "");
    for (certificate, key) in [
        ("not a cert", "not a key"),
        (certificate.as_str(), LOCKED),
        (certificate.as_str(), "no pem items here"),
    ] {
        assert_ne!(refusal(&shown(certificate, key)), "", "{key}");
    }
    let without_a_key = TlsOptions {
        key_pems: Vec::new(),
        ..shown(&certificate, &key)
    };
    assert_eq!(
        refusal(&without_a_key),
        "TLS client certificate requires both cert and key"
    );

    // A CA that holds no certificate makes a client too, which trusts nothing.
    for ca in [certificate.as_str(), "not a cert"] {
        let trusting = TlsOptions {
            ca_pems: Some(vec![ca.to_string()]),
            ..TlsOptions::default()
        };
        assert_eq!(refusal(&trusting), "", "{ca}");
    }
    Ok(())
}

/// A server's certificate, and the name each client asked for.
#[derive(Debug)]
struct Asked {
    certificate: Arc<dyn ResolvesServerCert>,
    names: mpsc::Sender<Option<String>>,
}

impl ResolvesServerCert for Asked {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let name = hello.server_name().map(str::to_string);
        self.names.send(name).ok()?;
        self.certificate.resolve(hello)
    }
}

/// The server is asked for the host by its name, not when the request gives it an empty one, and
/// never by an address (RFC 6066). The certificate is checked all the same.
#[tokio::test]
async fn a_server_is_asked_for_by_the_name_the_request_gives_it() -> Result<(), TestError> {
    let ca = TestCa::new("Lab Root")?;
    let mut config = ca.server_config(&["localhost", "127.0.0.1"])?;
    config.alpn_protocols = vec![b"custom/1".to_vec(), b"http/1.1".to_vec()];
    let (names, asked) = mpsc::channel();
    config.cert_resolver = Arc::new(Asked {
        certificate: Arc::clone(&config.cert_resolver),
        names,
    });
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = server.local_addr()?.port();
    drop(tokio::spawn(async move {
        while let Ok((socket, _)) = server.accept().await {
            let _ = acceptor.accept(socket).await;
        }
    }));

    let roots = TrustRoots::of_pem(ca.pem().as_bytes());
    for (servername, offered, name, chosen) in [
        (None, vec![], Some("localhost"), "http/1.1"),
        (Some(""), vec!["custom/1", "http/1.1"], None, "custom/1"),
        (Some("127.0.0.1"), vec!["http/1.1"], None, "http/1.1"),
    ] {
        let options = TlsOptions {
            servername: servername.map(str::to_string),
            alpn_protocols: offered
                .iter()
                .map(|name| name.as_bytes().to_vec())
                .collect(),
            ..TlsOptions::default()
        };
        let tls = node_tls_config_with_options(CertificateCheck::Required, &roots, &options)?;
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
        let stream = tls.connect("localhost", stream).await?;
        assert_eq!(stream.alpn(), Some(chosen.as_bytes()), "{servername:?}");
        assert_eq!(asked.recv()?.as_deref(), name, "{servername:?}");
    }
    Ok(())
}

#[test]
fn debug_never_prints_a_key_a_bundle_or_a_passphrase() {
    let key =
        "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\n-----END PRIVATE KEY-----";
    let certificate =
        "-----BEGIN CERTIFICATE-----\nMIIDazCCAlOgAwIBAgIUCERTCERT\n-----END CERTIFICATE-----";
    let options = TlsOptions {
        ca_pems: Some(vec![certificate.to_string(), certificate.to_string()]),
        cert_pems: vec![certificate.to_string()],
        key_pems: vec![key.to_string()],
        pfx: Some(b"PFXBUNDLEBYTES".to_vec()),
        passphrase: Some("correct-horse-battery".to_string()),
        ciphers: Some("TLS_AES_128_GCM_SHA256".to_string()),
        min_version: Some("TLSv1.2".to_string()),
        alpn_protocols: vec![b"h2".to_vec()],
        servername: Some("api.example.com".to_string()),
        ..TlsOptions::default()
    };
    let request = PinnedRequest {
        method: Method::GET,
        url: "https://api.example.com/",
        resolved_ips: Vec::new(),
        headers: HeaderMap::new(),
        body: None,
        certificate_check: CertificateCheck::default(),
        tls_options: options.clone(),
    };
    let compact = [format!("{options:?}"), format!("{request:?}")];
    let pretty = format!("{options:#?}");
    for printed in compact.iter().chain([&pretty]) {
        for secret in [
            "PRIVATE KEY",
            "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC",
            "MIIDazCCAlOgAwIBAgIUCERTCERT",
            "PFXBUNDLEBYTES",
            "80, 70, 88",
            "correct-horse-battery",
        ] {
            assert!(!printed.contains(secret), "{secret} in {printed}");
        }
    }
    for printed in &compact {
        for said in [
            "ca_pems: Some(2)",
            "cert_pems: 1",
            "key_pems: 1",
            "pfx: true",
            "passphrase: true",
            "ciphers: Some(\"TLS_AES_128_GCM_SHA256\")",
            "min_version: Some(\"TLSv1.2\")",
            "alpn_protocols: [\"h2\"]",
            "servername: Some(\"api.example.com\")",
        ] {
            assert!(printed.contains(said), "{said} not in {printed}");
        }
    }
    let none = format!("{:?}", TlsOptions::default());
    assert!(
        none.contains("ca_pems: None") && none.contains("pfx: false"),
        "{none}"
    );
}
