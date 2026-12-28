//! The PostgreSQL driver and a server, with the relay between them.

use ou_http_kit::testing::{SilentAddress, TestCa};
use ou_postgres_relay::testing::serve;
use ou_postgres_relay::{clean_options, connect, connect_at, connect_without_env};
use ou_testkit::{block_on_a_server_thread, or_skip, CancelledOrders};
#[cfg(feature = "openssl")]
use ou_testkit::{DatabaseProtocol, TlsDatabase};
use ou_tls::testing::{
    cases, postgres_over_tls, Certificate, Speaks, TestError, Wanted, NO_USER_IS_LET_IN,
    RSA_KEY_EXCHANGE,
};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::RootCertStore;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgSslMode, PgTypeInfo, PgTypeKind};
use sqlx::types::chrono::{DateTime, Utc};
use sqlx::{Column, ConnectOptions as _, Connection, Executor, SqlSafeStr, Statement, TypeInfo};
use std::io::Error;
use std::net::{IpAddr, Ipv4Addr};
use std::str::FromStr;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How to connect to the server at `port` of this machine, which goes by a name of its own.
fn options(port: u16) -> PgConnectOptions {
    PgConnectOptions::new_without_pgpass()
        .host("db.example.com")
        .hostaddr(Ipv4Addr::LOCALHOST)
        .port(port)
        .username("shop")
        .password("secret")
        .ssl_mode(PgSslMode::Disable)
}

/// The type the driver knows another to be made of.
fn made_of(kind: &PgTypeInfo) -> Option<&PgTypeInfo> {
    match kind.kind() {
        PgTypeKind::Domain(part) | PgTypeKind::Array(part) | PgTypeKind::Range(part) => Some(part),
        PgTypeKind::Composite(fields) => fields.first().map(|(_, part)| part),
        _ => None,
    }
}

/// Asks a server whose types are `levels` deep what a statement answers and ends the connection,
/// on a server's thread: the name of the answer's type and how deep the driver knows it to be, or
/// what a person reads instead.
fn ask(levels: usize) -> std::io::Result<Result<(String, usize), String>> {
    block_on_a_server_thread(move || async move {
        let port = serve(levels, None).await?;
        let connected = connect(&options(port)).await;
        let mut connection = connected.map_err(Error::other)?;
        let prepared = connection.prepare("SELECT price".into_sql_str()).await;
        let answer = match &prepared {
            Ok(statement) => {
                let kind = statement.column(0).type_info();
                let (mut levels, mut inside) = (0, kind);
                while let Some(next) = made_of(inside) {
                    levels += 1;
                    inside = next;
                }
                Ok((kind.name().to_string(), levels))
            }
            Err(error) => Err(error.to_string()),
        };
        let _ = connection.close().await;
        Ok(answer)
    })?
}

/// Each type is let go of from within the one before: this many overflow a server's stack.
#[test]
fn types_made_of_types_without_end_do_not_reach_the_driver() -> TestResult {
    let refused = ask(100_000)?.err().ok_or("the driver has them")?;
    let expected = "The database describes types made of other types, more than 100 levels deep.";
    assert!(refused.contains(expected), "{refused}");
    Ok(())
}

#[test]
fn types_as_deep_as_any_databases_are_the_drivers() -> TestResult {
    assert_eq!(ask(1)??, ("price".to_string(), 1));
    assert_eq!(ask(100)??, ("price".to_string(), 100));
    Ok(())
}

/// How connecting went, as a person reads it, without the line of its source the driver ends some
/// errors with.
fn outcome(connected: Result<PgConnection, sqlx::Error>) -> Result<(), String> {
    connected.map(drop).map_err(|error| {
        let error = error.to_string();
        error
            .split(" (sqlx_postgres::")
            .next()
            .unwrap_or_default()
            .to_string()
    })
}

/// Connects as `options` say, through the relay and with the driver alone, and answers how it
/// went, which has to be the same.
async fn both_ways(options: &PgConnectOptions) -> Result<(), String> {
    let relayed = outcome(connect(options).await);
    // In a program with two of rustls' libraries for cryptography the driver alone panics when it
    // is to check a certificate and nobody chose one. The relay names its own.
    let _ = aws_lc_rs::default_provider().install_default();
    let alone = outcome(PgConnection::connect_with(options).await);
    assert_eq!(relayed, alone);
    relayed
}

#[tokio::test]
async fn a_certificate_is_checked_as_the_options_ask() -> TestResult {
    let error = |error: ou_http_kit::testing::TestError| error.to_string();
    let authority = TestCa::new("A certificate authority").map_err(error)?;
    let file = authority.pem_file().map_err(error)?;
    let config = authority
        .server_config(&["db.example.com"])
        .map_err(error)?;
    let port = serve(1, Some(TlsAcceptor::from(Arc::new(config)))).await?;
    let asking_for = |mode| options(port).ssl_mode(mode);

    for unchecked in [PgSslMode::Disable, PgSslMode::Prefer, PgSslMode::Require] {
        both_ways(&asking_for(unchecked)).await?;
    }
    for checked in [PgSslMode::VerifyCa, PgSslMode::VerifyFull] {
        let refused = both_ways(&asking_for(checked)).await.err();
        let refused = refused.ok_or("nobody trusts the authority")?;
        assert!(refused.contains("certificate"), "{refused}");
        let by_text = asking_for(checked).ssl_root_cert_from_pem(authority.pem().into_bytes());
        both_ways(&by_text).await?;
        both_ways(&asking_for(checked).ssl_root_cert(file.path())).await?;
    }

    let elsewhere = |mode| {
        let options = asking_for(mode).ssl_root_cert(file.path());
        options.host("other.example.com")
    };
    both_ways(&elsewhere(PgSslMode::VerifyCa)).await?;
    let refused = both_ways(&elsewhere(PgSslMode::VerifyFull)).await.err();
    let refused = refused.ok_or("the certificate is for another")?;
    assert!(refused.contains("other.example.com"), "{refused}");

    let missing = asking_for(PgSslMode::VerifyFull).ssl_root_cert("/no/such/authority.pem");
    let refused = both_ways(&missing).await.err();
    refused.ok_or("there is no such file")?;
    Ok(())
}

/// Some servers know a client by its certificate.
#[tokio::test]
async fn a_clients_own_certificate_is_shown() -> TestResult {
    let mut authority = CertificateParams::new(Vec::<String>::new())?;
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority = CertifiedIssuer::self_signed(authority, KeyPair::generate()?)?;
    let (server_key, client_key) = (KeyPair::generate()?, KeyPair::generate()?);
    let server = CertificateParams::new(vec!["db.example.com".to_string()])?
        .signed_by(&server_key, &authority)?;
    let client =
        CertificateParams::new(vec!["shop".to_string()])?.signed_by(&client_key, &authority)?;

    let mut clients = RootCertStore::empty();
    clients.add(authority.der().clone())?;
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(Arc::new(clients), provider).build()?,
        )
        .with_single_cert(
            vec![server.der().clone()],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
        )?;
    let port = serve(1, Some(TlsAcceptor::from(Arc::new(config)))).await?;

    let options = options(port).ssl_mode(PgSslMode::Require);
    let with_certificate = options.clone().ssl_client_cert_from_pem(client.pem());
    let with_both = with_certificate
        .clone()
        .ssl_client_key_from_pem(client_key.serialize_pem());
    both_ways(&with_both).await?;
    // On OpenSSL the driver alone goes on without the certificate, and says nothing of it.
    let refused = outcome(connect(&with_certificate).await).err();
    let refused = refused.ok_or("it has no key")?;
    assert!(refused.contains("given together"), "{refused}");
    let refused = connect(&options).await.err();
    let refused = refused.ok_or("the server knows nobody without a certificate")?;
    assert!(matches!(refused, sqlx::Error::Tls(_)), "{refused:?}");
    let refused = refused.to_string();
    let expected = "alert 116, certificate required";
    assert!(refused.contains(expected), "{refused}");
    Ok(())
}

/// The certificates people make themselves are taken (#17370, #18645), and, with OpenSSL, a server
/// that knows only the RSA key exchange is reached (#17371), as with Node.
#[tokio::test]
async fn a_certificate_is_taken_or_refused_as_node_did() -> Result<(), TestError> {
    let reached: &[Speaks] = match cfg!(feature = "openssl") {
        true => &[Speaks::Tls13, RSA_KEY_EXCHANGE],
        false => &[Speaks::Tls13],
    };
    for case in cases()? {
        for speaks in reached.iter().copied() {
            let server = postgres_over_tls(speaks, &case.certificate, None).await?;
            let options = options(server.port())
                .host("localhost")
                .ssl_root_cert_from_pem(case.ca.pem()?.into_bytes());
            for (mode, expected) in [
                (PgSslMode::VerifyFull, case.refused),
                (PgSslMode::Require, None),
            ] {
                let expected = expected.unwrap_or(NO_USER_IS_LET_IN);
                let came = both_ways(&options.clone().ssl_mode(mode)).await.err();
                let came = came.ok_or("a user was let in")?;
                assert!(came.contains(expected), "{}, {speaks:?}: {came}", case.kind);
            }
        }
    }
    Ok(())
}

/// A CA that cannot be read is told of, and does not leave the public ones trusted in its place.
#[tokio::test]
async fn a_ca_without_a_certificate_is_told_of() -> Result<(), TestError> {
    let certificate = Certificate::self_signed(Wanted::default())?;
    let server = postgres_over_tls(Speaks::Tls13, &certificate, None).await?;
    let options = options(server.port())
        .ssl_mode(PgSslMode::VerifyFull)
        .ssl_root_cert_from_pem(b"no certificate".to_vec());
    let refused = both_ways(&options).await.err();
    let refused = refused.ok_or("nobody vouches for the server")?;
    let expected = "the CA given holds no certificate that can be read";
    assert!(refused.contains(expected), "{refused}");
    Ok(())
}

/// Listens on this machine and does with each connection what `answer` says: the port.
async fn listen<F>(answer: impl Fn(TcpStream) -> F + Send + 'static) -> std::io::Result<u16>
where
    F: std::future::Future<Output = std::io::Result<()>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            tokio::spawn(answer(connection));
        }
    });
    Ok(port)
}

#[tokio::test]
async fn a_server_that_cannot_be_used_is_told_of_in_the_drivers_words() -> TestResult {
    let without_tls = serve(1, None).await?;
    both_ways(&options(without_tls).ssl_mode(PgSslMode::Prefer)).await?;
    let refused = both_ways(&options(without_tls).ssl_mode(PgSslMode::Require)).await;
    let refused = refused.err().ok_or("it has no TLS")?;
    assert!(refused.contains("server does not support TLS"), "{refused}");

    // Whatever is said to it, it is no PostgreSQL server.
    let another = listen(|mut connection| async move {
        connection.read_u32().await?;
        connection
            .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
            .await
    });
    let another = another.await?;
    let refused = both_ways(&options(another).ssl_mode(PgSslMode::Require)).await;
    refused.err().ok_or("it is another kind of server")?;
    let refused = outcome(connect(&options(another)).await).err();
    let refused = refused.ok_or("it is another kind of server")?;
    let expected = "The database sent an answer that cannot be read.";
    assert!(refused.contains(expected), "{refused}");

    let hangs_up = listen(|mut connection| async move {
        let length = connection.read_u32().await?.saturating_sub(4);
        let mut rest = Vec::new();
        (&mut connection)
            .take(length.into())
            .read_to_end(&mut rest)
            .await?;
        connection.shutdown().await
    });
    let hangs_up = hangs_up.await?;
    for mode in [PgSslMode::Disable, PgSslMode::Require] {
        let refused = both_ways(&options(hangs_up).ssl_mode(mode)).await;
        refused.err().ok_or("it hung up")?;
    }

    let free = TcpListener::bind("127.0.0.1:0").await?;
    let nobody = free.local_addr()?.port();
    drop(free);
    let refused = both_ways(&options(nobody)).await.err();
    let refused = refused.ok_or("nobody is there")?;
    assert!(refused.contains("refused"), "{refused}");
    Ok(())
}

/// Where TLS is only preferred, a server is reached without it if its TLS cannot be used, or if
/// it lets nobody in over it. Who asks for TLS never is. The agents never only prefer it.
#[cfg(feature = "openssl")]
#[tokio::test]
async fn a_server_is_reached_without_tls_where_that_is_only_preferred() -> TestResult {
    let error = |error: ou_http_kit::testing::TestError| error.to_string();
    let authority = TestCa::new("A certificate authority").map_err(error)?;
    let config = authority
        .server_config(&["db.example.com"])
        .map_err(error)?;
    let picky = TlsDatabase::start(DatabaseProtocol::Postgres, config).await?;
    let broken = TlsDatabase::with_broken_tls(DatabaseProtocol::Postgres).await?;
    let refusal = async |database: &TlsDatabase, mode| {
        let options = options(database.port()).ssl_mode(mode);
        outcome(connect(&options).await).err().unwrap_or_default()
    };
    for database in [&picky, &broken] {
        let refused = refusal(database, PgSslMode::Prefer).await;
        assert!(
            refused.contains(TlsDatabase::REFUSAL_WITHOUT_TLS),
            "{refused}"
        );
    }
    let refused = refusal(&picky, PgSslMode::Require).await;
    assert!(refused.contains(TlsDatabase::REFUSAL), "{refused}");
    let refused = refusal(&broken, PgSslMode::Require).await;
    assert!(refused.contains("TLS connection"), "{refused}");
    Ok(())
}

/// The names of the settings that the client of a session asked for.
const ASKED_FOR: &str =
    "SELECT array_agg(name::text ORDER BY name) FROM pg_settings WHERE source = 'client'";

/// A login's time zone and dates are the server's to give, and a query counts minutes by them. A
/// time that names its zone is the same instant in each.
async fn counts_as_the_server_says(options: &PgConnectOptions) -> Result<(), sqlx::Error> {
    let mut connection = connect(&options.clone().application_name("reader")).await?;
    let settings: (String, String) =
        sqlx::query_as("SELECT current_setting('TimeZone'), current_setting('DateStyle')")
            .fetch_one(&mut connection)
            .await?;
    let expected = (CancelledOrders::TIME_ZONE, CancelledOrders::DATE_STYLE);
    assert_eq!((settings.0.as_str(), settings.1.as_str()), expected);
    let asked_for: Vec<String> = sqlx::query_scalar(ASKED_FOR)
        .fetch_one(&mut connection)
        .await?;
    assert_eq!(asked_for, ["application_name", "client_encoding"]);
    let cancelled: i64 = sqlx::query_scalar(CancelledOrders::QUERY)
        .fetch_one(&mut connection)
        .await?;
    assert_eq!(cancelled, 1);
    let instant: DateTime<Utc> = sqlx::query_scalar("SELECT '2026-12-25 12:00+00'::timestamptz")
        .fetch_one(&mut connection)
        .await?;
    assert_eq!(instant.to_rfc3339(), "2026-12-25T12:00:00+00:00");
    connection.close().await
}

#[tokio::test]
async fn a_session_has_the_settings_the_server_gives_its_login() -> TestResult {
    let orders = or_skip!(CancelledOrders::create().await?);
    let options = PgConnectOptions::from_str(orders.url().as_str())?;
    counts_as_the_server_says(&options).await?;
    Ok(())
}

/// A server of the same machine is named by the folder of its socket, which has no TLS.
#[cfg(unix)]
#[tokio::test]
async fn a_server_is_reached_by_the_folder_of_its_socket() -> TestResult {
    let orders = or_skip!(CancelledOrders::create().await?);
    let options = PgConnectOptions::from_str(orders.url().as_str())?;
    let folder = tempfile::tempdir()?;
    let socket = format!(".s.PGSQL.{}", options.get_port());
    let listener = tokio::net::UnixListener::bind(folder.path().join(socket))?;
    let server = orders.url().socket_addrs(|| None)?;
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let mut server = TcpStream::connect(server.as_slice()).await?;
            tokio::io::copy_bidirectional(&mut client, &mut server).await?;
        }
        Ok::<_, Error>(())
    });
    let by_folder = options.host(&folder.path().display().to_string());
    for mode in [PgSslMode::Disable, PgSslMode::Prefer, PgSslMode::VerifyFull] {
        counts_as_the_server_says(&by_folder.clone().ssl_mode(mode)).await?;
    }
    // Whoever may connect to certain addresses alone is not taken there.
    let refused = connect_at(&by_folder, &[]).await;
    assert!(matches!(refused, Err(sqlx::Error::Io(_))), "{refused:?}");
    Ok(())
}

/// A host's address is looked up once, when it is checked; the options hold it from then on.
#[tokio::test]
async fn the_address_the_options_hold_is_the_one_connected_to() -> TestResult {
    let port = serve(1, None).await?;
    // Neither can stand in a URL, nor be looked up.
    for host in ["no such host", "[db.example.com", "db.example.com/shop"] {
        connect(&options(port).host(host).username("a b:c@d")).await?;
    }
    // The same port of another address of this machine, where nobody listens.
    let elsewhere = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
    let refused = connect(&options(port).host("127.0.0.1").hostaddr(elsewhere)).await;
    assert!(refused.is_err());
    // Without one, the host is looked up.
    let by_name = PgConnectOptions::new_without_pgpass()
        .host("localhost")
        .port(port)
        .ssl_mode(PgSslMode::Disable);
    connect(&by_name).await?;
    Ok(())
}

#[tokio::test]
async fn the_first_approved_address_that_answers_is_connected_to() -> TestResult {
    let port = serve(1, None).await?;
    let silent = SilentAddress::on(port).await?;
    let silent = silent.address().ip();
    let approved = [silent, IpAddr::V4(Ipv4Addr::LOCALHOST)];
    // The address the options hold counts for nothing beside them.
    let options = options(port).hostaddr(silent);
    tokio::time::timeout(Duration::from_secs(5), connect_at(&options, &approved)).await??;
    // Nor is the host looked up when none is approved.
    let refused = connect_at(&options.host("localhost"), &[]).await;
    assert!(matches!(refused, Err(sqlx::Error::Io(_))), "{refused:?}");
    Ok(())
}

/// What a server that lets everybody in was told after that, once it is told no more.
async fn told_after(
    then: impl AsyncFnOnce(PgConnection) -> Result<(), sqlx::Error>,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let options = options(listener.local_addr()?.port());
    let server = async {
        let (mut connection, _) = listener.accept().await?;
        let length = connection.read_u32().await?.saturating_sub(4);
        let mut startup = vec![0; usize::try_from(length).map_err(Error::other)?];
        connection.read_exact(&mut startup).await?;
        connection
            .write_all(b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I")
            .await?;
        let mut told = Vec::new();
        connection.read_to_end(&mut told).await?;
        Ok::<_, Error>(told)
    };
    let client = async { then(connect(&options).await?).await };
    let both = async { tokio::join!(server, client) };
    let (told, client) = tokio::time::timeout(Duration::from_secs(20), both).await?;
    client?;
    Ok(told?)
}

#[tokio::test]
async fn a_server_learns_that_a_connection_ended() -> TestResult {
    let closed = told_after(async |connection| connection.close().await).await?;
    assert_eq!(closed, b"X\0\0\0\x04");
    let dropped = told_after(async |connection| {
        drop(connection);
        Ok(())
    });
    assert_eq!(dropped.await?, b"");
    Ok(())
}

/// Whoever waits for a server only so long leaves nothing behind that goes on waiting.
#[tokio::test]
async fn a_connection_given_up_on_is_closed() -> TestResult {
    let silent = TcpListener::bind("127.0.0.1:0").await?;
    let options = options(silent.local_addr()?.port());
    let connecting = tokio::time::timeout(Duration::from_millis(300), connect(&options));
    let (given_up, accepted) = tokio::join!(connecting, silent.accept());
    assert!(given_up.is_err());
    let mut told = Vec::new();
    let (mut connection, _) = accepted?;
    let until_closed = connection.read_to_end(&mut told);
    tokio::time::timeout(Duration::from_secs(20), until_closed).await??;
    Ok(())
}

/// `connect_at` pins connections to approved IP addresses and must never bypass the relay or
/// egress guard to dial a local Unix domain socket, even when a URL sets both an authority socket
/// path (`%2f...`) and a `?host=` query override (#21426).
#[tokio::test]
async fn connect_at_refuses_unix_domain_socket_from_url_authority_or_socket_option() -> TestResult {
    let url_opts = PgConnectOptions::from_str(
        "postgres://u:p@%2fvar%2frun%2fpostgresql/postgres?host=public.example.com",
    )?;
    assert!(
        url_opts.get_socket().is_some(),
        "sqlx parses percent-encoded authority path into options.socket even with ?host="
    );
    let direct_opts = PgConnectOptions::new_without_pgpass()
        .host("public.example.com")
        .socket("/var/run/postgresql");
    let approved = [IpAddr::V4(Ipv4Addr::LOCALHOST)];

    for (label, opts) in [
        ("url authority socket + ?host=", &url_opts),
        ("explicit .socket()", &direct_opts),
    ] {
        for addrs in [&approved[..], &[][..]] {
            let refused = connect_at(opts, addrs).await;
            assert!(
                matches!(refused, Err(sqlx::Error::Configuration(_))),
                "{label} ({addrs:?}): expected Configuration error, got {refused:?}"
            );
            let message = refused
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(
                message.contains("Unix domain socket"),
                "{label}: unexpected message {message:?}"
            );
        }
    }

    #[cfg(unix)]
    {
        let folder = tempfile::tempdir()?;
        let socket_path = folder.path().join(".s.PGSQL.5432");
        let listener = tokio::net::UnixListener::bind(&socket_path)?;
        let dialed = Arc::new(AtomicBool::new(false));
        let dialed_hook = Arc::clone(&dialed);
        let accept_task = tokio::spawn(async move {
            if let Ok((_stream, _)) = listener.accept().await {
                dialed_hook.store(true, Ordering::SeqCst);
            }
        });

        let encoded_folder = folder.path().to_string_lossy().replace('/', "%2f");
        let live_url_opts = PgConnectOptions::from_str(&format!(
            "postgres://shop:secret@{encoded_folder}/postgres?host=public.example.com"
        ))?;
        let live_socket_opts = PgConnectOptions::new_without_pgpass()
            .host("public.example.com")
            .port(5432)
            .socket(folder.path());

        for opts in [&live_url_opts, &live_socket_opts] {
            let refused = connect_at(opts, &approved).await;
            assert!(
                matches!(refused, Err(sqlx::Error::Configuration(_))),
                "live socket must be refused by connect_at: {refused:?}"
            );
        }
        tokio::task::yield_now().await;
        assert!(
            !dialed.load(Ordering::SeqCst),
            "connect_at must never dial the local Unix socket"
        );

        // `connect` (without approved IP pinning) still dials the Unix socket as before.
        let _ = connect(&live_socket_opts).await;
        let _ = tokio::time::timeout(Duration::from_secs(2), accept_task).await;
        assert!(
            dialed.load(Ordering::SeqCst),
            "unpinned connect() should still reach the local Unix socket"
        );
    }

    Ok(())
}

/// Captures the StartupMessage bytes received from the relay on one plaintext connection.
async fn capture_startup(
    dial: impl AsyncFnOnce(u16) -> Result<PgConnection, sqlx::Error>,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = async {
        let (mut socket, _) = listener.accept().await?;
        let length = socket.read_u32().await?.saturating_sub(4);
        let mut startup = vec![0; usize::try_from(length).map_err(Error::other)?];
        socket.read_exact(&mut startup).await?;
        socket.write_all(b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I").await?;
        Ok::<_, Error>(startup)
    };
    let client = async {
        let conn = dial(port).await?;
        let _ = conn.close().await;
        Ok::<_, sqlx::Error>(())
    };
    let (startup, client_res) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(server, client)
    })
    .await?;
    client_res?;
    Ok(startup?)
}

/// Isolated connections (`connect_at` and `connect_without_env`) ignore file-based TLS certs,
/// `hostaddr`, and process `PG*` / `.pgpass` settings, while still honoring inline PEM certs.
#[tokio::test]
async fn isolated_connections_ignore_file_tls_certs_hostaddr_and_process_pg_env() -> TestResult {
    const CHILD_ENV: &str = "OU_TEST_PG_RELAY_ENV_CHILD";

    let mut authority = CertificateParams::new(Vec::<String>::new())?;
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    authority
        .distinguished_name
        .push(DnType::CommonName, "OneUptime Relay Test CA");
    let authority = CertifiedIssuer::self_signed(authority, KeyPair::generate()?)?;
    let (server_key, client_key) = (KeyPair::generate()?, KeyPair::generate()?);
    let mut server_params = CertificateParams::new(vec!["db.example.com".to_string()])?;
    server_params
        .distinguished_name
        .push(DnType::CommonName, "db.example.com");
    let server_cert = server_params.signed_by(&server_key, &authority)?;
    let mut client_params = CertificateParams::new(vec!["shop".to_string()])?;
    client_params
        .distinguished_name
        .push(DnType::CommonName, "shop");
    let client_cert = client_params.signed_by(&client_key, &authority)?;

    let dir = tempfile::tempdir()?;
    let ca_file = dir.path().join("ca.pem");
    let cert_file = dir.path().join("client.crt");
    let key_file = dir.path().join("client.key");
    let pgpass_file = dir.path().join("pgpass");
    std::fs::write(&ca_file, authority.pem())?;
    std::fs::write(&cert_file, client_cert.pem())?;
    std::fs::write(&key_file, client_key.serialize_pem())?;
    std::fs::write(&pgpass_file, "*:*:*:*:pgpass_secret\n")?;

    if std::env::var_os(CHILD_ENV).is_none() {
        // In-process checks: file-based certs and hostaddr are ignored by isolated connects.
        let mut clients = RootCertStore::empty();
        clients.add(authority.der().clone())?;
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mtls_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(
                WebPkiClientVerifier::builder_with_provider(Arc::new(clients), provider).build()?,
            )
            .with_single_cert(
                vec![server_cert.der().clone()],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
            )?;
        let mtls_port = serve(1, Some(TlsAcceptor::from(Arc::new(mtls_cfg)))).await?;
        let approved = [IpAddr::V4(Ipv4Addr::LOCALHOST)];

        let with_file_identity = options(mtls_port)
            .ssl_mode(PgSslMode::Require)
            .ssl_client_cert(&cert_file)
            .ssl_client_key(&key_file);
        for result in [
            connect_at(&with_file_identity, &approved).await,
            connect_without_env(&with_file_identity, Some(&approved)).await,
        ] {
            let err = result
                .err()
                .ok_or("file-based client cert must be ignored")?;
            assert!(
                err.to_string().contains("certificate required"),
                "unexpected error: {err}"
            );
        }

        // Inline PEM client cert and CA continue working over connect_at / connect_without_env.
        let with_inline_identity = clean_options()
            .host("db.example.com")
            .port(mtls_port)
            .username("shop")
            .password("secret")
            .database("shop")
            .ssl_mode(PgSslMode::VerifyFull)
            .ssl_root_cert_from_pem(authority.pem().into_bytes())
            .ssl_client_cert_from_pem(client_cert.pem())
            .ssl_client_key_from_pem(client_key.serialize_pem());
        connect_at(&with_inline_identity, &approved).await?;
        connect_without_env(&with_inline_identity, Some(&approved)).await?;

        // Unpinned connect_without_env ignores hostaddr (e.g., inherited PGHOSTADDR).
        let plain_port = serve(1, None).await?;
        let dead_addr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        let by_host = clean_options()
            .host("localhost")
            .hostaddr(dead_addr)
            .port(plain_port)
            .username("shop")
            .password("secret")
            .database("shop")
            .ssl_mode(PgSslMode::Disable);
        connect_without_env(&by_host, None).await?;

        // Spawn child process with all PG* env vars and PGPASSFILE poisoned.
        let exe = std::env::current_exe()?;
        let output = std::process::Command::new(exe)
            .args([
                "--exact",
                "isolated_connections_ignore_file_tls_certs_hostaddr_and_process_pg_env",
                "--nocapture",
            ])
            .env(CHILD_ENV, "1")
            .env("PGHOST", "env-host.invalid")
            .env("PGPORT", "65432")
            .env("PGHOSTADDR", "127.0.0.2")
            .env("PGUSER", "env_admin")
            .env("PGPASSWORD", "env_secret")
            .env("PGDATABASE", "env_db")
            .env("PGAPPNAME", "env_app")
            .env("PGSSLMODE", "disable")
            .env("PGSSLROOTCERT", &ca_file)
            .env("PGSSLCERT", &cert_file)
            .env("PGSSLKEY", &key_file)
            .env("PGOPTIONS", "-c role=env_admin")
            .env("PGPASSFILE", &pgpass_file)
            .output()?;
        assert!(
            output.status.success(),
            "child failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }

    // Child process: every PG* env var and PGPASSFILE is active.
    let base = clean_options();
    let base_dbg = format!("{base:?}");
    assert_eq!(base.get_host(), "");
    assert_eq!(base.get_port(), 5432);
    assert_eq!(base.get_username(), "");
    assert!(base_dbg.contains(r#"password: Some("")"#), "{base_dbg}");
    assert_eq!(base.get_database(), Some(""));
    assert_eq!(base.get_application_name(), Some(""));
    assert!(matches!(base.get_ssl_mode(), PgSslMode::Prefer));
    let base_url = base
        .clone()
        .host("localhost")
        .username("postgres")
        .to_url_lossy();
    for key in ["sslrootcert", "sslcert", "sslkey"] {
        let val = base_url
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        assert!(val.is_empty(), "{key} leaked from env: {val:?}");
    }

    // StartupMessage over connect_at and connect_without_env strips PGOPTIONS while keeping
    // explicit session options and never sends env user/db/app_name.
    let approved = [IpAddr::V4(Ipv4Addr::LOCALHOST)];
    for use_pinned in [true, false] {
        let startup = capture_startup(async |port| {
            let opts = clean_options()
                .host("localhost")
                .port(port)
                .username("tenant_user")
                .password("tenant_pass")
                .database("tenant_db")
                .application_name("tenant_app")
                .options([("statement_timeout", "5000")])
                .ssl_mode(PgSslMode::Disable);
            if use_pinned {
                connect_at(&opts, &approved).await
            } else {
                connect_without_env(&opts, None).await
            }
        })
        .await?;
        let text = String::from_utf8_lossy(&startup);
        assert!(text.contains("user\0tenant_user\0"), "{text:?}");
        assert!(text.contains("database\0tenant_db\0"), "{text:?}");
        assert!(text.contains("application_name\0tenant_app\0"), "{text:?}");
        assert!(
            text.contains("options\0-c statement_timeout=5000\0"),
            "{text:?}"
        );
        assert!(
            !text.contains("env_admin") && !text.contains("env_db") && !text.contains("env_app"),
            "process PG* env leaked into StartupMessage: {text:?}"
        );
    }

    // mTLS server rejects connection because process PGSSLCERT/PGSSLKEY are ignored.
    let mut clients = RootCertStore::empty();
    clients.add(authority.der().clone())?;
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mtls_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(Arc::new(clients), provider).build()?,
        )
        .with_single_cert(
            vec![server_cert.der().clone()],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
        )?;
    let mtls_port = serve(1, Some(TlsAcceptor::from(Arc::new(mtls_cfg)))).await?;
    let opts = clean_options()
        .host("db.example.com")
        .port(mtls_port)
        .username("shop")
        .password("secret")
        .database("shop")
        .ssl_mode(PgSslMode::Require);
    let refused = connect_at(&opts, &approved)
        .await
        .err()
        .ok_or("PGSSLCERT/PGSSLKEY from env must not authenticate")?;
    assert!(
        refused.to_string().contains("certificate required"),
        "unexpected error: {refused}"
    );
    Ok(())
}
