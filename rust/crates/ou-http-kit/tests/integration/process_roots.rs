//! The certificates the app's own HTTPS clients trust (#14233), as Node's app
//! image trusted them: Node ran there without `--use-openssl-ca`, so with the
//! roots it was built with (the web PKI's) and the certificates of the file
//! `NODE_EXTRA_CA_CERTS` names; and whether they check a certificate at all, which
//! `NODE_TLS_REJECT_UNAUTHORIZED=0` switches off (#17957). A process reads both
//! once, so each case runs in a child process of its own, the variables set as the
//! case says.

use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use http::{HeaderMap, Method};
use ou_http_kit::testing::{run_again, TestCa, TestError};
use ou_http_kit::{
    node_tls_config, send_pinned_request, send_pinned_request_direct, trusting_only,
    trusting_process_roots, warn_if_nothing_is_checked, AllowlistEntry, CertificateCheck,
    PinnedRequest, RetryConfig, SsrfPolicy, TlsOptions, TrustRoots, CHECKS_NOTHING,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

type TestResult = Result<(), TestError>;
/// How each of the server's handshakes ended, as they end (see [`serve`]).
type Handshakes = mpsc::UnboundedReceiver<String>;

/// Set in the child: the port of the server the test's CA signed for.
const CHILD_PORT: &str = "OU_HTTP_KIT_PROCESS_ROOTS_CHILD_PORT";
/// Set in the child: the CA's certificate, as PEM.
const CHILD_CA: &str = "OU_HTTP_KIT_PROCESS_ROOTS_CHILD_CA";
/// The variables that would send a request through a proxy.
const PROXY_VARIABLES: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// What Node said of a server whose certificate no root it trusts signed.
const UNTRUSTED: &str = "unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca";
/// A handshake the client went on with.
const ACCEPTED: &str = "accepted";
/// A handshake a client of reqwest's own verifier ended because no root it
/// trusts signed the server's certificate: the `unknown_ca` alert it sent, in
/// rustls's words.
const UNKNOWN_CA: &str = "received fatal alert: UnknownCA";
/// The same over rustls, from a client of the kit's verifier, which keeps
/// Node's words for the refusal: the `certificate_unknown` alert.
const CERTIFICATE_UNKNOWN: &str = "received fatal alert: CertificateUnknown";
/// How many clients [`every_default_client`] tries.
const DEFAULT_CLIENTS: usize = 6;
/// Those of them that ask for the check themselves.
const ASK_FOR_THE_CHECK: [&str; 3] = [
    "PinnedRequest::send_direct",
    "TrustRoots::of_process",
    "node_tls_config",
];
/// The setting that switches the check off.
const REJECT_UNAUTHORIZED: &str = "NODE_TLS_REJECT_UNAUTHORIZED";

/// A server on 127.0.0.1 presenting a certificate `ca` signed for
/// `localhost`, answering each connection with "tls ok"; its port, and how
/// each handshake ended: [`ACCEPTED`], or what failed it. A client's error
/// need not say why it refused the server, the kit's
/// [`ou_http_kit::HttpClientError`] keeping only reqwest's words; the
/// server hears it.
async fn serve(ca: &TestCa) -> Result<(u16, Handshakes), TestError> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&["localhost"])?));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let (tell, handshakes) = mpsc::unbounded_channel();
    drop(tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let tell = tell.clone();
            drop(tokio::spawn(async move {
                let accepted = acceptor.accept(socket).await;
                let _ = tell.send(
                    accepted
                        .as_ref()
                        .map_or_else(ToString::to_string, |_| ACCEPTED.to_string()),
                );
                let Ok(mut stream) = accepted else {
                    return;
                };
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\ntls ok")
                    .await;
                let _ = stream.shutdown().await;
            }));
        }
    }));
    Ok((port, handshakes))
}

/// How the server's next `count` handshakes ended, sorted; each must end
/// within ten seconds.
async fn ended(handshakes: &mut Handshakes, count: usize) -> Result<Vec<String>, TestError> {
    let mut ended = Vec::with_capacity(count);
    for _ in 0..count {
        let next = tokio::time::timeout(Duration::from_secs(10), handshakes.recv()).await?;
        ended.push(next.ok_or("the server stopped")?);
    }
    ended.sort();
    Ok(ended)
}

fn policy() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("localhost".to_string())],
        ..SsrfPolicy::default()
    }
}

fn retry() -> RetryConfig {
    RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(20),
        ..RetryConfig::default()
    }
}

/// What each client that trusts this process's roots got from the server on
/// `port`: its body, or what it failed with.
async fn every_default_client(
    port: u16,
) -> [(&'static str, Result<String, String>); DEFAULT_CLIENTS] {
    let url = format!("https://localhost:{port}/");
    let localhost = || vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let body = |body: &[u8]| String::from_utf8_lossy(body).into_owned();
    let pinned = send_pinned_request(
        &policy(),
        &retry(),
        Method::GET,
        &url,
        localhost(),
        HeaderMap::new(),
        None,
    )
    .await
    .map(|answer| body(&answer.body))
    .map_err(|error| error.to_string());
    let pinned_direct = send_pinned_request_direct(
        &policy(),
        &retry(),
        Method::GET,
        &url,
        localhost(),
        HeaderMap::new(),
        None,
    )
    .await
    .map(|answer| body(&answer.body))
    .map_err(|error| error.to_string());
    let request = || PinnedRequest {
        method: Method::GET,
        url: &url,
        resolved_ips: localhost(),
        headers: HeaderMap::new(),
        body: None,
        certificate_check: CertificateCheck::Required,
        tls_options: TlsOptions::default(),
    };
    let checked = request()
        .send_direct(&policy(), &retry())
        .await
        .map(|answer| body(&answer.body))
        .map_err(|error| error.to_string());
    let process = request()
        .send_direct_trusting(&policy(), &retry(), &TrustRoots::of_process(), None)
        .await
        .map(|answer| body(&answer.body))
        .map_err(|error| error.to_string());
    let own = |builder: reqwest::ClientBuilder| {
        let url = url.clone();
        async move {
            let client = builder
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|error| error.to_string())?;
            let answer = client
                .get(url)
                .send()
                .await
                .map_err(|error| format!("{error:?}"))?;
            answer.text().await.map_err(|error| error.to_string())
        }
    };
    let reqwest_builder = own(trusting_process_roots(reqwest::Client::builder())).await;
    let node_config = match node_tls_config(CertificateCheck::Required) {
        Ok(tls) => own(tls.onto(reqwest::Client::builder())).await,
        Err(error) => Err(error),
    };
    [
        ("send_pinned_request", pinned),
        ("send_pinned_request_direct", pinned_direct),
        ("PinnedRequest::send_direct", checked),
        ("TrustRoots::of_process", process),
        ("trusting_process_roots", reqwest_builder),
        ("node_tls_config", node_config),
    ]
}

/// How the server's handshakes with [`every_default_client`] end, sorted, when
/// each refuses its certificate: with OpenSSL all alike; with rustls three
/// verify it as the kit does, three as reqwest does.
fn every_default_client_refused() -> Vec<&'static str> {
    match cfg!(feature = "openssl") {
        true => vec![UNKNOWN_CA; DEFAULT_CLIENTS],
        false => [[CERTIFICATE_UNKNOWN; 3], [UNKNOWN_CA; 3]].concat(),
    }
}

/// The child's settings: the server's port and the CA's PEM.
fn child_settings() -> Result<Option<(u16, String)>, TestError> {
    let Some(port) = std::env::var_os(CHILD_PORT) else {
        return Ok(None);
    };
    let port = port.into_string().map_err(|_| "not text")?.parse()?;
    let ca = std::env::var_os(CHILD_CA)
        .ok_or("no CA")?
        .into_string()
        .map_err(|_| "not text")?;
    Ok(Some((port, ca)))
}

/// Runs `test` again with the server's port, the CA, `set`, and no proxy.
async fn in_a_child(
    test: &str,
    ca: &TestCa,
    port: u16,
    set: &[(&str, OsString)],
    removed: &[&str],
) -> Result<String, TestError> {
    let mut settings = vec![
        (CHILD_PORT, OsString::from(port.to_string())),
        (CHILD_CA, OsString::from(ca.pem())),
    ];
    settings.extend(set.iter().cloned());
    let mut unset = PROXY_VARIABLES.to_vec();
    unset.extend_from_slice(removed);
    let full_test = format!("process_roots::{test}");
    run_again(&full_test, &settings, &unset).await
}

#[tokio::test]
async fn every_default_client_trusts_the_certificates_node_extra_ca_certs_names() -> TestResult {
    if let Some((port, _)) = child_settings()? {
        for (client, got) in every_default_client(port).await {
            assert_eq!(got, Ok("tls ok".to_string()), "{client}");
        }
        // The web PKI's roots are all still there, beside the CA.
        let roots = TrustRoots::of_process();
        assert_eq!(roots.len(), webpki_roots::TLS_SERVER_ROOTS.len() + 1);
        return Ok(());
    }
    let ca = TestCa::new("Internal Root")?;
    let file = ca.pem_file()?;
    let (port, _) = serve(&ca).await?;
    in_a_child(
        "every_default_client_trusts_the_certificates_node_extra_ca_certs_names",
        &ca,
        port,
        &[("NODE_EXTRA_CA_CERTS", file.path().into())],
        &[],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn without_node_extra_ca_certs_every_default_client_trusts_the_web_pki_alone() -> TestResult {
    if let Some((port, _)) = child_settings()? {
        // Each refuses the server, as the server hears.
        for (client, got) in every_default_client(port).await {
            got.err().ok_or(client)?;
        }
        let roots = TrustRoots::of_process();
        assert_eq!(roots.len(), webpki_roots::TLS_SERVER_ROOTS.len());
        return Ok(());
    }
    let ca = TestCa::new("Internal Root")?;
    let (port, mut handshakes) = serve(&ca).await?;
    let test = "without_node_extra_ca_certs_every_default_client_trusts_the_web_pki_alone";
    in_a_child(test, &ca, port, &[], &["NODE_EXTRA_CA_CERTS"]).await?;
    assert_eq!(
        ended(&mut handshakes, DEFAULT_CLIENTS).await?,
        every_default_client_refused()
    );
    // Set but empty, as config.example.env ships it, it names no file.
    in_a_child(
        test,
        &ca,
        port,
        &[("NODE_EXTRA_CA_CERTS", OsString::new())],
        &[],
    )
    .await?;
    assert_eq!(
        ended(&mut handshakes, DEFAULT_CLIENTS).await?,
        every_default_client_refused()
    );
    Ok(())
}

/// A client given a bundle of its own, in a process whose roots trust the
/// server, trusts the bundle's certificates alone, read up to the first that
/// cannot be, as a client of Node's given it as its `ca` does.
#[tokio::test]
async fn a_client_given_a_bundle_trusts_its_certificates_alone() -> TestResult {
    if let Some((port, ca)) = child_settings()? {
        let get = |bundle: String| async move {
            let client = trusting_only(reqwest::Client::builder(), bundle.as_bytes())
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()?;
            let answer = client.get(format!("https://localhost:{port}/")).send();
            answer.await?.text().await
        };
        let other = TestCa::new("Other Root")?.pem();
        let unreadable = "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n";
        assert_eq!(get(ca.clone()).await?, "tls ok");
        assert_eq!(get(format!("{other}{ca}")).await?, "tls ok");
        assert_eq!(get(format!("{ca}{unreadable}")).await?, "tls ok");
        let untrusting = [
            other.clone(),
            String::new(),
            "not a certificate".to_string(),
            format!("{other}{unreadable}{ca}"),
        ];
        for bundle in untrusting {
            assert!(get(bundle.clone()).await.is_err(), "{bundle}");
        }
        return Ok(());
    }
    let ca = TestCa::new("Internal Root")?;
    let file = ca.pem_file()?;
    let (port, mut handshakes) = serve(&ca).await?;
    in_a_child(
        "a_client_given_a_bundle_trusts_its_certificates_alone",
        &ca,
        port,
        &[("NODE_EXTRA_CA_CERTS", file.path().into())],
        &[],
    )
    .await?;
    // Those it refused, it refused for the server's certificate.
    assert_eq!(
        ended(&mut handshakes, 7).await?,
        [[ACCEPTED; 3].as_slice(), &[UNKNOWN_CA; 4]].concat()
    );
    Ok(())
}

/// Prints what this process logs.
fn print_the_log() -> TestResult {
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_writer(std::io::stdout)
            .without_time()
            .with_ansi(false)
            .finish(),
    )?;
    Ok(())
}

/// A client that says nothing of the check takes any certificate, whether it has authorities of
/// its own or not. One that asks for the check has it.
#[tokio::test]
async fn an_installation_that_checks_nothing_takes_any_certificate() -> TestResult {
    if let Some((port, _)) = child_settings()? {
        print_the_log()?;
        for (client, got) in every_default_client(port).await {
            assert_eq!(
                got.is_err(),
                ASK_FOR_THE_CHECK.contains(&client),
                "{client}: {got:?}"
            );
        }
        let other = TestCa::new("Other Root")?.pem();
        let clients = [
            trusting_only(reqwest::Client::builder(), other.as_bytes()),
            node_tls_config(CertificateCheck::of_process())?.onto(reqwest::Client::builder()),
        ];
        for client in clients {
            let client = client.no_proxy().build()?;
            let answer = client.get(format!("https://localhost:{port}/")).send();
            assert_eq!(answer.await?.text().await?, "tls ok");
        }
        warn_if_nothing_is_checked();
        return Ok(());
    }
    let ca = TestCa::new("Internal Root")?;
    let (port, _) = serve(&ca).await?;
    let printed = in_a_child(
        "an_installation_that_checks_nothing_takes_any_certificate",
        &ca,
        port,
        &[(REJECT_UNAUTHORIZED, "0".into())],
        &["NODE_EXTRA_CA_CERTS"],
    )
    .await?;
    let warning = format!(" WARN ou_http_kit::tls: {CHECKS_NOTHING}");
    assert_eq!(printed.matches(&warning).count(), 1, "{printed}");
    Ok(())
}

#[tokio::test]
async fn anything_but_a_0_leaves_the_check_on() -> TestResult {
    if let Some((port, _)) = child_settings()? {
        print_the_log()?;
        assert_eq!(CertificateCheck::of_process(), CertificateCheck::Required);
        for (client, got) in every_default_client(port).await {
            assert!(got.is_err(), "{client}");
        }
        warn_if_nothing_is_checked();
        return Ok(());
    }
    let ca = TestCa::new("Internal Root")?;
    let (port, _) = serve(&ca).await?;
    for set in ["", "1", "00", " 0", "false"] {
        let printed = in_a_child(
            "anything_but_a_0_leaves_the_check_on",
            &ca,
            port,
            &[(REJECT_UNAUTHORIZED, set.into())],
            &["NODE_EXTRA_CA_CERTS"],
        )
        .await?;
        assert!(!printed.contains(REJECT_UNAUTHORIZED), "{set:?}: {printed}");
    }
    Ok(())
}

#[tokio::test]
async fn a_file_that_cannot_be_read_is_warned_of_once_and_the_web_pki_kept() -> TestResult {
    if let Some((port, _)) = child_settings()? {
        print_the_log()?;
        for (client, got) in every_default_client(port).await {
            assert!(got.is_err(), "{client}");
        }
        let roots = TrustRoots::of_process();
        assert_eq!(roots.len(), webpki_roots::TLS_SERVER_ROOTS.len());
        return Ok(());
    }
    let ca = TestCa::new("Internal Root")?;
    let (port, mut handshakes) = serve(&ca).await?;
    let gone = tempfile::tempdir()?;
    let missing = gone.path().join("ca.pem");
    let printed = in_a_child(
        "a_file_that_cannot_be_read_is_warned_of_once_and_the_web_pki_kept",
        &ca,
        port,
        &[("NODE_EXTRA_CA_CERTS", missing.clone().into())],
        &[],
    )
    .await?;
    let warning = format!(
        "Warning: Ignoring extra certs from `{}`, load failed: error:80000002:system library::No such file or directory",
        missing.display()
    );
    assert_eq!(printed.matches(&warning).count(), 1, "{printed}");
    assert_eq!(
        ended(&mut handshakes, DEFAULT_CLIENTS).await?,
        every_default_client_refused()
    );
    Ok(())
}

#[tokio::test]
async fn the_web_pki_and_a_file_of_extra_certificates_are_trusted_as_nodes_app_trusted_them(
) -> TestResult {
    let ca = TestCa::new("Internal Root")?;
    let (port, _) = serve(&ca).await?;
    let get = |roots: TrustRoots| async move {
        PinnedRequest {
            method: Method::GET,
            url: &format!("https://localhost:{port}/"),
            resolved_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            headers: HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::Required,
            tls_options: TlsOptions::default(),
        }
        .send_direct_trusting(&policy(), &retry(), &roots, None)
        .await
        .map(|answer| String::from_utf8_lossy(&answer.body).into_owned())
        .map_err(|error| error.to_string())
    };

    let file = ca.pem_file()?;
    let (roots, warning) = TrustRoots::web_pki_and(Some(file.path()));
    assert_eq!(warning, None);
    assert_eq!(roots.len(), webpki_roots::TLS_SERVER_ROOTS.len() + 1);
    assert_eq!(get(roots).await, Ok("tls ok".to_string()));

    let (roots, warning) = TrustRoots::web_pki_and(None);
    assert_eq!(warning, None);
    assert_eq!(get(roots).await, Err(UNTRUSTED.to_string()));

    // The certificates before the first that cannot be read are trusted.
    let partial = tempfile::NamedTempFile::new()?;
    std::fs::write(
        partial.path(),
        format!(
            "{}-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n",
            ca.pem()
        ),
    )?;
    let (roots, warning) = TrustRoots::web_pki_and(Some(partial.path()));
    assert_eq!(
        warning,
        Some(format!(
            "Warning: Ignoring extra certs from `{}`, load failed: error:04800064:PEM routines::bad base64 decode",
            partial.path().display()
        ))
    );
    assert_eq!(get(roots).await, Ok("tls ok".to_string()));
    Ok(())
}
