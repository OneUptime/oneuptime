#[cfg(unix)]
use super::twilio_client::node_fs_error;
use super::twilio_client::twilio_http_client;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use super::twilio_client::NODE_ERRNO_WORDS;
use super::*;
use crate::tries::Tries;
use ou_http_kit::testing::{run_again, TestCa, TestError};
use parking_lot::Mutex;
#[cfg(unix)]
use rustix::io::Errno;
use std::ffi::OsString;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

/// Set in the child: the base URL of the Twilio stand-in, and whether its
/// SMS must reach it.
const CHILD_BASE_URL: &str = "OU_NOTIFICATIONS_TWILIO_CA_CHILD_BASE_URL";
const CHILD_REACHES: &str = "OU_NOTIFICATIONS_TWILIO_CA_CHILD_REACHES";

/// What every child is run without, unless it sets it: a proxy, and roots.
const UNSET: [&str; 11] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
    "REQUEST_METHOD",
    "NODE_EXTRA_CA_CERTS",
    TWILIO_CA_BUNDLE,
];

/// What `stream` sends up to the end of its head: a request's line and
/// headers.
async fn head_of(stream: &mut (impl AsyncRead + Unpin)) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).await.is_ok_and(|read| read == 1) {
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// A server's task, which ends once the connections it waits for have come.
type Served = tokio::task::JoinHandle<std::io::Result<()>>;

/// A Twilio on 127.0.0.1 that `ca` signed for, as `127.0.0.1` and as
/// `api.twilio.com`, taking each message it is sent as `SM1`, on each of
/// the next `connections` connections in turn; its port, how many
/// requests reached it, and its task.
async fn twilio_stand_in(
    ca: &TestCa,
    connections: usize,
) -> Result<(u16, Arc<AtomicUsize>, Served), TestError> {
    let names = ["127.0.0.1", "api.twilio.com"];
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&names)?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let reached = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&reached);
    let served = tokio::spawn(async move {
        for _ in 0..connections {
            let (tcp, _) = listener.accept().await?;
            // A client that refuses the certificate sends nothing.
            if let Ok(mut tls) = acceptor.accept(tcp).await {
                let head = head_of(&mut tls).await;
                let length = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|n| n.trim().parse().unwrap_or(0))
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; length];
                tls.read_exact(&mut body).await?;
                counted.fetch_add(1, Ordering::SeqCst);
                let answer = "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: 13\r\nconnection: close\r\n\r\n{\"sid\":\"SM1\"}";
                // The client may hang up as soon as it has its answer.
                let _ = tls.write_all(answer.as_bytes()).await;
                let _ = tls.shutdown().await;
            }
        }
        Ok(())
    });
    Ok((port, reached, served))
}

/// An http:// proxy on 127.0.0.1 that tunnels the `CONNECT` of each of the
/// next `connections` connections in turn to the port `to` on 127.0.0.1;
/// its port, the authorities it was asked for, and its task.
async fn tunnelling_proxy(
    to: u16,
    connections: usize,
) -> Result<(u16, Arc<Mutex<Vec<String>>>, Served), TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&asked);
    let served = tokio::spawn(async move {
        for _ in 0..connections {
            let (mut client, _) = listener.accept().await?;
            let head = head_of(&mut client).await;
            let authority = head.split_whitespace().nth(1).unwrap_or_default();
            heard.lock().push(authority.to_string());
            let mut upstream = TcpStream::connect(("127.0.0.1", to)).await?;
            client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
            // Either end may hang up abruptly once it is done.
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        }
        Ok(())
    });
    Ok((port, asked, served))
}

/// A client of the stand-in at `base_url`, as the server makes one from its
/// environment, never sending a request again.
fn twilio_at(base_url: String) -> TwilioClient {
    let mut twilio = TwilioClient::new(
        concat!("AC", "test"),
        concat!("auth-", "token"),
        "+15550000000",
        Some(base_url),
    );
    twilio.retry.tries = Tries::ONE;
    twilio
}

/// A connection to Twilio trusts the certificates of the file
/// `TWILIO_CA_BUNDLE` names alone, directly and inside a proxy's tunnel,
/// in place of this process's roots, as Node's TwilioHttpClient hands them
/// to it as its `ca`; without the variable, this process's roots. A
/// process reads `NODE_EXTRA_CA_CERTS` once, so each case is a child's.
#[tokio::test]
async fn twilio_trusts_its_ca_bundle_alone_directly_and_inside_a_proxys_tunnel(
) -> Result<(), TestError> {
    if let Some(base_url) = std::env::var_os(CHILD_BASE_URL) {
        let base_url = base_url.into_string().map_err(|_| "not text")?;
        let sent = twilio_at(base_url)
            .send_sms("+15551230000", "hello", None)
            .await;
        if std::env::var_os(CHILD_REACHES).is_some() {
            assert_eq!(sent?, "SM1");
        } else {
            assert!(
                matches!(sent, Err(TelephonyError::NotReached(_))),
                "{sent:?}"
            );
        }
        return Ok(());
    }
    let test =
        "voice_sms::tests::twilio_trusts_its_ca_bundle_alone_directly_and_inside_a_proxys_tunnel";
    let (twilio, other) = (TestCa::new("Twilio's Root")?, TestCa::new("Other Root")?);
    let (twilio_file, other_file) = (twilio.pem_file()?, other.pem_file()?);
    // Five connections reach Twilio, two of them through the proxy.
    let (port, reached, twilio_served) = twilio_stand_in(&twilio, 5).await?;
    let (proxy_port, asked, proxy_served) = tunnelling_proxy(port, 2).await?;
    let direct = (
        CHILD_BASE_URL,
        OsString::from(format!("https://127.0.0.1:{port}")),
    );
    let tunnelled = (
        CHILD_BASE_URL,
        OsString::from(format!("https://api.twilio.com:{port}")),
    );
    let proxy = (
        "HTTPS_PROXY",
        OsString::from(format!("http://127.0.0.1:{proxy_port}")),
    );
    let bundle = |file: &tempfile::NamedTempFile| (TWILIO_CA_BUNDLE, OsString::from(file.path()));
    let extra = ("NODE_EXTRA_CA_CERTS", OsString::from(twilio_file.path()));
    let reaches = (CHILD_REACHES, OsString::from("1"));

    // The bundle vouches for Twilio: the SMS goes, directly and through
    // the tunnel the proxy opens to api.twilio.com.
    run_again(
        test,
        &[direct.clone(), bundle(&twilio_file), reaches.clone()],
        &UNSET,
    )
    .await?;
    let through = [
        tunnelled.clone(),
        proxy.clone(),
        bundle(&twilio_file),
        reaches.clone(),
    ];
    run_again(test, &through, &UNSET).await?;
    assert_eq!(reached.load(Ordering::SeqCst), 2);
    assert_eq!(*asked.lock(), [format!("api.twilio.com:{port}")]);

    // A bundle that does not is trusted in place of this process's roots,
    // which do: nothing reaches Twilio, directly or through the tunnel.
    run_again(
        test,
        &[direct.clone(), bundle(&other_file), extra.clone()],
        &UNSET,
    )
    .await?;
    run_again(
        test,
        &[tunnelled, proxy, bundle(&other_file), extra.clone()],
        &UNSET,
    )
    .await?;
    assert_eq!(reached.load(Ordering::SeqCst), 2);
    assert_eq!(asked.lock().len(), 2);

    // Without the variable, this process's roots.
    run_again(test, &[direct, extra, reaches], &UNSET).await?;
    assert_eq!(reached.load(Ordering::SeqCst), 3);
    proxy_served.await??;
    twilio_served.await??;
    Ok(())
}

/// A file Node's TwilioHttpClient cannot read fails every send with Node's
/// words, its `fs.readFileSync`'s, and sends nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_ca_bundle_that_cannot_be_read_fails_every_send_with_nodes_words() -> Result<(), TestError>
{
    let dir = tempfile::tempdir()?;
    let at = |name: &str| dir.path().join(name);
    let shown = |name: &str| at(name).display().to_string();
    std::fs::write(at("ca.pem"), "not a certificate\n")?;
    std::os::unix::fs::symlink(at("b"), at("a"))?;
    std::os::unix::fs::symlink(at("a"), at("b"))?;
    let long = "x".repeat(300);
    let mut cases = vec![
        (
            OsString::new(),
            "ENOENT: no such file or directory, open ''".to_string(),
        ),
        (
            at("gone.pem").into(),
            format!(
                "ENOENT: no such file or directory, open '{}'",
                shown("gone.pem")
            ),
        ),
        (
            dir.path().into(),
            "EISDIR: illegal operation on a directory, read".to_string(),
        ),
        (
            at("ca.pem").join("ca.pem").into(),
            format!(
                "ENOTDIR: not a directory, open '{}/ca.pem'",
                shown("ca.pem")
            ),
        ),
        (
            at("a").into(),
            format!(
                "ELOOP: too many symbolic links encountered, open '{}'",
                shown("a")
            ),
        ),
        (
            at(&long).into(),
            format!("ENAMETOOLONG: name too long, open '{}'", shown(&long)),
        ),
    ];
    // Linux opens no socket (ENXIO); other systems refuse it otherwise.
    #[cfg(target_os = "linux")]
    let _listening = {
        let listening = std::os::unix::net::UnixListener::bind(at("socket"))?;
        cases.push((
            at("socket").into(),
            format!(
                "ENXIO: no such device or address, open '{}'",
                shown("socket")
            ),
        ));
        listening
    };
    // A file this user may not read, unless the user may read any.
    std::fs::write(at("locked.pem"), "x")?;
    std::fs::set_permissions(
        at("locked.pem"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )?;
    if std::fs::read(at("locked.pem")).is_err() {
        cases.push((
            at("locked.pem").into(),
            format!("EACCES: permission denied, open '{}'", shown("locked.pem")),
        ));
    }
    let (port, reached, _) = twilio_stand_in(&TestCa::new("Twilio's Root")?, 0).await?;
    for (ca_bundle, node_says) in cases {
        let twilio = TwilioClient {
            client: twilio_http_client(Some(&ca_bundle)),
            ..twilio_at(format!("https://127.0.0.1:{port}"))
        };
        let sent = twilio.send_sms("+15551230000", "hello", None).await;
        assert!(
            matches!(&sent, Err(TelephonyError::Validation(why)) if *why == node_says),
            "{sent:?}"
        );
    }
    assert_eq!(reached.load(Ordering::SeqCst), 0);
    Ok(())
}

/// What Node's fs says of an error: its code and libuv's words for it, or,
/// for one it has no name for, its number, as Node said of EBADFD (77 on
/// Linux) reading /dev/net/tun.
#[cfg(unix)]
#[test]
fn an_error_is_said_as_nodes_fs_says_it() {
    assert_eq!(
        node_fs_error(&io::Error::from_raw_os_error(77), "read", None),
        "Unknown system error -77: Unknown system error -77, read"
    );
    let busy = io::Error::from_raw_os_error(Errno::BUSY.raw_os_error());
    assert_eq!(
        node_fs_error(&busy, "open", Some(Path::new("/ca.pem"))),
        "EBUSY: resource busy or locked, open '/ca.pem'"
    );
}

/// On Linux every error Node names on Linux is named, those only Linux
/// has among them (#14564), by their numbers on x86-64 and Arm.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn linux_names_every_error_node_names_on_linux() {
    assert_eq!(NODE_ERRNO_WORDS.len(), 67);
    for (number, said) in [
        (49, "EUNATCH: protocol driver not attached"),
        (61, "ENODATA: no data available"),
        (64, "ENONET: machine is not on the network"),
        (121, "EREMOTEIO: remote I/O error"),
    ] {
        assert_eq!(
            node_fs_error(&io::Error::from_raw_os_error(number), "read", None),
            format!("{said}, read")
        );
    }
}

/// The file is read once per path, as Node keeps what it read: a client is
/// made from the path when the file is gone. One that could not be read is
/// read again when the next client is made.
#[test]
fn a_ca_bundle_is_read_once_per_path() -> Result<(), TestError> {
    let dir = tempfile::tempdir()?;
    let read = dir.path().join("ca.pem");
    std::fs::write(&read, "x")?;
    assert!(twilio_http_client(Some(read.as_os_str())).is_ok());
    std::fs::remove_file(&read)?;
    assert!(twilio_http_client(Some(read.as_os_str())).is_ok());
    let later = dir.path().join("later.pem");
    assert!(twilio_http_client(Some(later.as_os_str())).is_err());
    std::fs::write(&later, "x")?;
    assert!(twilio_http_client(Some(later.as_os_str())).is_ok());
    Ok(())
}

#[test]
fn telephony_configs_redact_secrets_in_debug() {
    let gw = CallAndSmsGatewayClient::new("https://gw.example", "gateway-hmac-secret-999");
    let gw_dbg = format!("{gw:?}");
    assert!(gw_dbg.contains("[REDACTED]"));
    assert!(!gw_dbg.contains("gateway-hmac-secret-999"));

    let alt = AlternativeProviderConfig {
        kind: TelephonyProviderKind::Telnyx,
        base_url: "https://api.telnyx.com".into(),
        api_key: "telnyx-key-secret".into(),
        api_secret: Some("telnyx-secondary-secret".into()),
        from: "+15550000000".into(),
        ..AlternativeProviderConfig::default()
    };
    let alt_dbg = format!("{alt:?}");
    assert!(alt_dbg.contains("[REDACTED]"));
    assert!(!alt_dbg.contains("telnyx-key-secret"));
    assert!(!alt_dbg.contains("telnyx-secondary-secret"));

    let twilio = TwilioClient::new("AC123456", "twilio-auth-secret-777", "+15550001111", None);
    let twilio_dbg = format!("{twilio:?}");
    assert!(twilio_dbg.contains("[REDACTED]"));
    assert!(!twilio_dbg.contains("twilio-auth-secret-777"));
}

mod behind_a_proxy {
    use super::*;
    use crate::credentials_checks::{check_twilio, CredentialsCheckTargets, NETWORK_CHECK_HINT};
    use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy_set_as, THE_PROXY};

    /// Whatever OneUptime asks of Twilio goes through the proxy `HTTP_PROXY` names where no other
    /// setting names one: a text, a call, the check of the account and the search for phone numbers.
    /// The proxy counts who asked it.
    #[tokio::test]
    async fn whatever_is_asked_of_twilio_takes_http_proxy() -> Result<(), TestError> {
        if is_behind_a_proxy() {
            let base_url = std::env::var(CHILD_BASE_URL)?;
            let twilio = twilio_at(base_url.clone());
            let text = twilio.send_sms("+15551230000", "hello", None).await;
            let steps = [TwimlStep::Say {
                message: "hello".to_owned(),
            }];
            let call = twilio.make_call("+15551230000", &steps, "en-US", None, None, None);
            let call = call.await;
            let search = AvailableNumberSearch {
                country_code: "US",
                area_code: None,
                contains: None,
                limit: 1,
            };
            let numbers = twilio.search_available_numbers(&search).await;
            let errors = [text.err(), call.err(), numbers.err()];
            let targets = CredentialsCheckTargets {
                twilio: base_url.clone(),
                ..CredentialsCheckTargets::default()
            };
            let checked = check_twilio(&targets, concat!("AC", "test"), "token").await;
            if base_url == TWILIO {
                // The log of a text or a call has these words. The test's proxy opens no connection.
                let refused = "the outbound proxy answered 502 Bad Gateway and did not open a connection to it";
                for error in errors {
                    let said = error.map(|error| error.to_string());
                    assert_eq!(said, Some(format!("Twilio: request failed ({refused}).")));
                }
                let said = format!("Twilio could not be reached: {refused}. {NETWORK_CHECK_HINT}");
                assert_eq!(checked.reason, Some(said));
            }
            return Ok(());
        }
        const TWILIO: &str = "https://api.twilio.com";
        // Nobody listens there, so no request leaves this machine where the proxy is passed by.
        const NEARBY: &str = "https://127.0.0.1:9";
        const NOBODY: &str = "http://127.0.0.1:9";
        let test = "voice_sms::tests::behind_a_proxy::whatever_is_asked_of_twilio_takes_http_proxy";
        for (base_url, settings, asked) in [
            (
                TWILIO,
                &[("HTTP_PROXY", THE_PROXY)][..],
                Some("CONNECT api.twilio.com:443"),
            ),
            (
                TWILIO,
                &[("HTTP_PROXY", NOBODY), ("HTTPS_PROXY", THE_PROXY)],
                Some("CONNECT api.twilio.com:443"),
            ),
            (
                TWILIO,
                &[("HTTP_PROXY", NOBODY), ("ALL_PROXY", THE_PROXY)],
                Some("CONNECT api.twilio.com:443"),
            ),
            // The proxy runs on this machine, so it is asked for what is here too.
            (
                NEARBY,
                &[("HTTP_PROXY", THE_PROXY)],
                Some("CONNECT 127.0.0.1:9"),
            ),
            (
                NEARBY,
                &[("HTTP_PROXY", THE_PROXY), ("NO_PROXY", "127.0.0.1")],
                None,
            ),
            // Twilio's own client never read the small spelling.
            (NEARBY, &[("http_proxy", THE_PROXY)], None),
        ] {
            let settings = [&[(CHILD_BASE_URL, base_url)], settings].concat();
            let (heard, _) = run_behind_a_proxy_set_as(test, &settings).await?;
            let expected: Vec<&str> = asked.into_iter().flat_map(|asked| [asked; 4]).collect();
            assert_eq!(heard, expected, "{settings:?}");
        }
        Ok(())
    }
}
