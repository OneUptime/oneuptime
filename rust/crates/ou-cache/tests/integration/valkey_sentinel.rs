//! End-to-end Valkey Sentinel tests for `CacheMode::from_env` +
//! `ValkeyCacheBackend::connect_with_tls` using in-process RESP mock Sentinel
//! and Primary servers (both plaintext TCP and mutual TLS).

use ou_cache::{CacheBackend, CacheError, CacheMode, ValkeyCacheBackend};
use ou_config::EnvSource;
use parking_lot::Mutex;
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, CertifiedIssuer, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

/// Reads one RESP array command (`*N\r\n$len\r\narg\r\n...`), returning `None` on EOF.
async fn read_resp_command<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> std::io::Result<Option<Vec<String>>> {
    let mut line = String::new();
    let n = reader.read_line(&mut line).await?;
    if n == 0 {
        return Ok(None);
    }
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let Some(count_str) = trimmed.strip_prefix('*') else {
        // Inline command fallback (e.g. PING).
        return Ok(Some(
            trimmed.split_whitespace().map(str::to_string).collect(),
        ));
    };
    let count: usize = count_str.parse().map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("bad RESP count: {trimmed}"),
        )
    })?;
    let mut parts = Vec::with_capacity(count);
    for _ in 0..count {
        let mut header = String::new();
        if reader.read_line(&mut header).await? == 0 {
            return Ok(None);
        }
        let len_str = header
            .trim_end_matches(['\r', '\n'])
            .strip_prefix('$')
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("expected bulk header, got {header:?}"),
                )
            })?;
        let len: usize = len_str.parse().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("bad bulk length: {len_str}"),
            )
        })?;
        let mut buf = vec![0_u8; len + 2];
        reader.read_exact(&mut buf).await?;
        buf.truncate(len);
        parts.push(String::from_utf8_lossy(&buf).into_owned());
    }
    Ok(Some(parts))
}

fn bulk_string(value: &str) -> String {
    format!("${}\r\n{value}\r\n", value.len())
}

#[derive(Debug, Default)]
struct RecordedState {
    sentinel_auths: Vec<Vec<String>>,
    primary_auths: Vec<Vec<String>>,
    selected_dbs: Vec<String>,
    kv: HashMap<String, String>,
    /// Whether the primary has become a replica of another: it goes on, and changes nothing.
    is_replica: bool,
    /// The port the Sentinel names, once it is another than the first.
    new_primary: Option<u16>,
}

async fn serve_sentinel_stream<S>(
    stream: S,
    expected_service_name: String,
    expected_auth: Option<(Option<String>, String)>,
    primary_host: String,
    primary_port: u16,
    state: Arc<Mutex<RecordedState>>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let mut authed = expected_auth.is_none();

    while let Ok(Some(cmd)) = read_resp_command(&mut reader).await {
        let Some(verb) = cmd.first().map(|s| s.to_ascii_uppercase()) else {
            break;
        };
        let reply = match verb.as_str() {
            "AUTH" => {
                state.lock().sentinel_auths.push(cmd[1..].to_vec());
                let ok = match (&expected_auth, cmd.as_slice()) {
                    (Some((Some(u), p)), [_, got_u, got_p]) => u == got_u && p == got_p,
                    (Some((None, p)), [_, got_p]) => p == got_p,
                    (None, _) => false,
                    _ => false,
                };
                if ok {
                    authed = true;
                    "+OK\r\n".to_string()
                } else {
                    "-WRONGPASS invalid sentinel credentials\r\n".to_string()
                }
            }
            "PING" => "+PONG\r\n".to_string(),
            "QUIT" => {
                let _ = write_half.write_all(b"+OK\r\n").await;
                break;
            }
            "SENTINEL" => {
                if !authed {
                    "-NOAUTH Authentication required.\r\n".to_string()
                } else {
                    let sub = cmd
                        .get(1)
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    let name = cmd.get(2).map(String::as_str).unwrap_or_default();
                    match sub.as_str() {
                        "get-master-addr-by-name" if name == expected_service_name => {
                            let port = state.lock().new_primary.unwrap_or(primary_port);
                            let port_str = port.to_string();
                            format!(
                                "*2\r\n{}{}",
                                bulk_string(&primary_host),
                                bulk_string(&port_str)
                            )
                        }
                        "get-master-addr-by-name" => "$-1\r\n".to_string(),
                        "sentinels" => "*0\r\n".to_string(),
                        _ => "-ERR unsupported sentinel subcommand\r\n".to_string(),
                    }
                }
            }
            _ => "-ERR unsupported command on sentinel\r\n".to_string(),
        };
        if write_half.write_all(reply.as_bytes()).await.is_err() {
            break;
        }
    }
}

async fn serve_primary_stream<S>(
    stream: S,
    expected_auth: Option<(Option<String>, String)>,
    state: Arc<Mutex<RecordedState>>,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let mut authed = expected_auth.is_none();

    while let Ok(Some(cmd)) = read_resp_command(&mut reader).await {
        let Some(verb) = cmd.first().map(|s| s.to_ascii_uppercase()) else {
            break;
        };
        let is_replica = state.lock().is_replica;
        let reply = match verb.as_str() {
            "SET" | "DEL" if is_replica => {
                "-READONLY You can't write against a read only replica.\r\n".to_string()
            }
            "AUTH" => {
                state.lock().primary_auths.push(cmd[1..].to_vec());
                let ok = match (&expected_auth, cmd.as_slice()) {
                    (Some((Some(u), p)), [_, got_u, got_p]) => u == got_u && p == got_p,
                    (Some((None, p)), [_, got_p]) => p == got_p,
                    (None, _) => false,
                    _ => false,
                };
                if ok {
                    authed = true;
                    "+OK\r\n".to_string()
                } else {
                    "-WRONGPASS invalid primary credentials\r\n".to_string()
                }
            }
            "CLIENT" => "+OK\r\n".to_string(),
            "PING" => "+PONG\r\n".to_string(),
            "QUIT" => {
                let _ = write_half.write_all(b"+OK\r\n").await;
                break;
            }
            "SELECT" => {
                if !authed {
                    "-NOAUTH Authentication required.\r\n".to_string()
                } else {
                    if let Some(db) = cmd.get(1) {
                        state.lock().selected_dbs.push(db.clone());
                    }
                    "+OK\r\n".to_string()
                }
            }
            "INFO" => {
                if !authed {
                    "-NOAUTH Authentication required.\r\n".to_string()
                } else {
                    bulk_string("# Server\r\nredis_version:7.2.4\r\n")
                }
            }
            "ROLE" => {
                if !authed {
                    "-NOAUTH Authentication required.\r\n".to_string()
                } else {
                    "*3\r\n$6\r\nmaster\r\n:0\r\n*0\r\n".to_string()
                }
            }
            "SET" => {
                if !authed {
                    "-NOAUTH Authentication required.\r\n".to_string()
                } else if let (Some(k), Some(v)) = (cmd.get(1), cmd.get(2)) {
                    state.lock().kv.insert(k.clone(), v.clone());
                    "+OK\r\n".to_string()
                } else {
                    "-ERR wrong number of arguments\r\n".to_string()
                }
            }
            "GET" => {
                if !authed {
                    "-NOAUTH Authentication required.\r\n".to_string()
                } else if let Some(k) = cmd.get(1) {
                    match state.lock().kv.get(k) {
                        Some(v) => bulk_string(v),
                        None => "$-1\r\n".to_string(),
                    }
                } else {
                    "-ERR wrong number of arguments\r\n".to_string()
                }
            }
            "DEL" => {
                if !authed {
                    "-NOAUTH Authentication required.\r\n".to_string()
                } else if let Some(k) = cmd.get(1) {
                    let removed = i64::from(state.lock().kv.remove(k).is_some());
                    format!(":{removed}\r\n")
                } else {
                    "-ERR wrong number of arguments\r\n".to_string()
                }
            }
            _ => "-ERR unsupported command on primary\r\n".to_string(),
        };
        if write_half.write_all(reply.as_bytes()).await.is_err() {
            break;
        }
    }
}

async fn start_mock_primary(
    expected_auth: Option<(Option<String>, String)>,
    tls: Option<rustls::ServerConfig>,
    state: Arc<Mutex<RecordedState>>,
) -> Result<u16, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let acceptor = tls.map(|cfg| TlsAcceptor::from(Arc::new(cfg)));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let expected_auth = expected_auth.clone();
            let acceptor = acceptor.clone();
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                match acceptor {
                    Some(acceptor) => {
                        if let Ok(tls_stream) = acceptor.accept(stream).await {
                            serve_primary_stream(tls_stream, expected_auth, state).await;
                        }
                    }
                    None => serve_primary_stream(stream, expected_auth, state).await,
                }
            });
        }
    });
    Ok(port)
}

async fn start_mock_sentinel(
    service_name: &str,
    expected_auth: Option<(Option<String>, String)>,
    primary_host: &str,
    primary_port: u16,
    tls: Option<rustls::ServerConfig>,
    state: Arc<Mutex<RecordedState>>,
) -> Result<u16, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let acceptor = tls.map(|cfg| TlsAcceptor::from(Arc::new(cfg)));
    let service_name = service_name.to_string();
    let primary_host = primary_host.to_string();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let service_name = service_name.clone();
            let expected_auth = expected_auth.clone();
            let primary_host = primary_host.clone();
            let acceptor = acceptor.clone();
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                match acceptor {
                    Some(acceptor) => {
                        if let Ok(tls_stream) = acceptor.accept(stream).await {
                            serve_sentinel_stream(
                                tls_stream,
                                service_name,
                                expected_auth,
                                primary_host,
                                primary_port,
                                state,
                            )
                            .await;
                        }
                    }
                    None => {
                        serve_sentinel_stream(
                            stream,
                            service_name,
                            expected_auth,
                            primary_host,
                            primary_port,
                            state,
                        )
                        .await;
                    }
                }
            });
        }
    });
    Ok(port)
}

struct TestCa(CertifiedIssuer<'static, KeyPair>);

impl TestCa {
    fn new(name: &str) -> Result<Self, rcgen::Error> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        Ok(Self(CertifiedIssuer::self_signed(
            params,
            KeyPair::generate()?,
        )?))
    }

    fn pem(&self) -> String {
        self.0.pem()
    }

    fn der(&self) -> CertificateDer<'static> {
        self.0.der().clone()
    }

    fn issue(
        &self,
        names: &[&str],
        purpose: ExtendedKeyUsagePurpose,
    ) -> Result<(Certificate, KeyPair), rcgen::Error> {
        let key = KeyPair::generate()?;
        let mut params =
            CertificateParams::new(names.iter().map(ToString::to_string).collect::<Vec<_>>())?;
        params
            .distinguished_name
            .push(DnType::CommonName, names.join(" "));
        params.extended_key_usages = vec![purpose];
        let cert = params.signed_by(&key, &self.0)?;
        Ok((cert, key))
    }
}

fn server_tls_config(
    cert: &Certificate,
    key: &KeyPair,
    client_ca: Option<&TestCa>,
) -> Result<rustls::ServerConfig, TestError> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?;
    let builder = match client_ca {
        Some(ca) => {
            let mut roots = rustls::RootCertStore::empty();
            roots.add(ca.der())?;
            builder.with_client_cert_verifier(
                WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).build()?,
            )
        }
        None => builder.with_no_client_auth(),
    };
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    Ok(builder.with_single_cert(vec![cert.der().clone()], key)?)
}

#[tokio::test]
async fn connects_through_sentinel_with_separate_auth_db_and_failover() -> TestResult {
    let state = Arc::new(Mutex::new(RecordedState::default()));
    let primary_port = start_mock_primary(
        Some((Some("app-user".to_string()), "primary-pass".to_string())),
        None,
        Arc::clone(&state),
    )
    .await?;

    // Allocate an unreachable port for sentinel-0 so failover to sentinel-1 is exercised.
    let dead_listener = TcpListener::bind("127.0.0.1:0").await?;
    let dead_port = dead_listener.local_addr()?.port();
    drop(dead_listener);

    let sentinel_port = start_mock_sentinel(
        "mymaster",
        Some((Some("sent-user".to_string()), "sent-pass".to_string())),
        "127.0.0.1",
        primary_port,
        None,
        Arc::clone(&state),
    )
    .await?;

    let env = EnvSource::from_pairs([
        (
            "VALKEY_SENTINELS",
            format!("127.0.0.1:{dead_port},127.0.0.1:{sentinel_port}"),
        ),
        ("VALKEY_SENTINEL_NAME", "mymaster".to_string()),
        ("VALKEY_SENTINEL_USERNAME", "sent-user".to_string()),
        ("VALKEY_SENTINEL_PASSWORD", "sent-pass".to_string()),
        ("VALKEY_USERNAME", "app-user".to_string()),
        ("VALKEY_PASSWORD", "primary-pass".to_string()),
        ("VALKEY_DB", "3".to_string()),
    ]);
    let CacheMode::Valkey { url, tls } = CacheMode::from_env(&env)? else {
        return Err("expected Valkey mode for Sentinel settings".into());
    };

    let backend = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect_with_tls(&url, &tls),
    )
    .await??;

    backend
        .set(
            "sentinel-key",
            "hello-ha".to_string(),
            Duration::from_secs(30),
        )
        .await?;
    assert_eq!(
        backend.get("sentinel-key").await?.as_deref(),
        Some("hello-ha")
    );
    backend.delete("sentinel-key").await?;
    assert_eq!(backend.get("sentinel-key").await?, None);

    let recorded = state.lock();
    assert!(!recorded.sentinel_auths.is_empty());
    assert!(recorded
        .sentinel_auths
        .iter()
        .all(|args| args == &["sent-user", "sent-pass"]));
    assert!(!recorded.primary_auths.is_empty());
    assert!(recorded
        .primary_auths
        .iter()
        .all(|args| args == &["app-user", "primary-pass"]));
    assert!(recorded.selected_dbs.iter().all(|db| db == "3"));
    assert!(!recorded.selected_dbs.is_empty());
    Ok(())
}

/// A primary that another replaces while both run closes no connection: it answers that it is
/// a replica now, to every change, for as long as the server stays with it.
#[tokio::test]
async fn the_new_primary_is_found_when_the_old_one_becomes_a_replica() -> TestResult {
    let old = Arc::new(Mutex::new(RecordedState::default()));
    let new = Arc::new(Mutex::new(RecordedState::default()));
    let old_port = start_mock_primary(None, None, Arc::clone(&old)).await?;
    let new_port = start_mock_primary(None, None, Arc::clone(&new)).await?;
    let sentinel_port = start_mock_sentinel(
        "mymaster",
        None,
        "127.0.0.1",
        old_port,
        None,
        Arc::clone(&old),
    )
    .await?;
    let env = EnvSource::from_pairs([
        ("VALKEY_SENTINELS", format!("127.0.0.1:{sentinel_port}")),
        ("VALKEY_SENTINEL_NAME", "mymaster".to_string()),
    ]);
    let CacheMode::Valkey { url, tls } = CacheMode::from_env(&env)? else {
        return Err("expected Valkey mode for Sentinel settings".into());
    };
    let backend = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect_with_tls(&url, &tls),
    )
    .await??;
    let ttl = Duration::from_secs(30);
    backend.set("key", "before".to_string(), ttl).await?;

    {
        let mut old = old.lock();
        old.is_replica = true;
        old.new_primary = Some(new_port);
    }
    let error = backend.set("key", "refused".to_string(), ttl).await.err();
    assert!(error.is_some_and(|error| error.is_away()));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while let Err(error) = backend.set("key", "after".to_string(), ttl).await {
        assert!(error.is_away(), "{error}");
        assert!(tokio::time::Instant::now() < deadline, "{error}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let written = new.lock().kv.get("key").cloned();
    assert_eq!(written.as_deref(), Some("after"));
    Ok(())
}

#[tokio::test]
async fn connects_through_tls_sentinel_with_custom_ca_and_mtls() -> TestResult {
    let server_ca = TestCa::new("sentinel-server-ca")?;
    let client_ca = TestCa::new("sentinel-client-ca")?;
    let (server_cert, server_key) =
        server_ca.issue(&["127.0.0.1"], ExtendedKeyUsagePurpose::ServerAuth)?;
    let (client_cert, client_key) = client_ca.issue(
        &["ou-cache-sentinel-client"],
        ExtendedKeyUsagePurpose::ClientAuth,
    )?;

    let state = Arc::new(Mutex::new(RecordedState::default()));
    let primary_port = start_mock_primary(
        Some((None, "primary-secret".to_string())),
        Some(server_tls_config(
            &server_cert,
            &server_key,
            Some(&client_ca),
        )?),
        Arc::clone(&state),
    )
    .await?;
    let sentinel_port = start_mock_sentinel(
        "tls-master",
        Some((None, "sentinel-secret".to_string())),
        "127.0.0.1",
        primary_port,
        Some(server_tls_config(
            &server_cert,
            &server_key,
            Some(&client_ca),
        )?),
        Arc::clone(&state),
    )
    .await?;

    let env = EnvSource::from_pairs([
        ("VALKEY_SENTINELS", format!("127.0.0.1:{sentinel_port}")),
        ("VALKEY_SENTINEL_NAME", "tls-master".to_string()),
        ("VALKEY_SENTINEL_PASSWORD", "sentinel-secret".to_string()),
        ("VALKEY_PASSWORD", "primary-secret".to_string()),
        ("VALKEY_TLS_ENABLED", "true".to_string()),
        ("VALKEY_TLS_SENTINEL_MODE", "true".to_string()),
        ("VALKEY_TLS_CA", server_ca.pem()),
        ("VALKEY_TLS_CERT", client_cert.pem()),
        ("VALKEY_TLS_KEY", client_key.serialize_pem()),
    ]);
    let CacheMode::Valkey { url, tls } = CacheMode::from_env(&env)? else {
        return Err("expected Valkey mode for TLS Sentinel settings".into());
    };

    let backend = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect_with_tls(&url, &tls),
    )
    .await??;
    backend
        .set("tls-key", "over-mtls".to_string(), Duration::from_secs(30))
        .await?;
    assert_eq!(backend.get("tls-key").await?.as_deref(), Some("over-mtls"));

    // Untrusted CA must fail TLS handshake cleanly.
    let other_ca = TestCa::new("wrong-ca")?;
    let bad_env = EnvSource::from_pairs([
        ("VALKEY_SENTINELS", format!("127.0.0.1:{sentinel_port}")),
        ("VALKEY_SENTINEL_NAME", "tls-master".to_string()),
        ("VALKEY_TLS_SENTINEL_MODE", "true".to_string()),
        ("VALKEY_TLS_CA", other_ca.pem()),
    ]);
    let CacheMode::Valkey {
        url: bad_url,
        tls: bad_tls,
    } = CacheMode::from_env(&bad_env)?
    else {
        return Err("expected Valkey mode".into());
    };
    let refused = timeout(
        Duration::from_secs(10),
        ValkeyCacheBackend::connect_with_tls(&bad_url, &bad_tls),
    )
    .await?;
    assert!(
        matches!(refused, Err(CacheError::Backend(_))),
        "{refused:?}"
    );
    Ok(())
}
