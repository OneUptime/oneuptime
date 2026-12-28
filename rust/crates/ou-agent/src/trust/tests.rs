//! Every connection of an agent against the certificates people make themselves (#18645), with the
//! TLS the agent is shipped with where it is built alone.

use super::{agent_roots_and, told_of_oneuptime};
use crate::database_ai::bson::{doc, Bson};
use crate::database_ai::drivers::{DatabaseDrivers, NativeDrivers};
use crate::database_ai::mongo_wire::encode_op_msg;
use crate::database_ai::settings::resolve_database_settings;
use crate::database_ai::types::DbError;
use crate::database_ai::{describe_connection_error, DatabaseExecutor};
use crate::framework::{agent_http_builder, agent_http_builder_trusting};
use ou_config::EnvSource;
use ou_http_kit::testing::run_again;
use ou_http_kit::CertificateCheck;
use ou_resource_policy::database::{DatabaseEngine, ALL_DATABASE_ENGINES};
use ou_tls::testing::{
    cases, mysql_over_tls, postgres_over_tls, Case, Certificate, Server, Speaks, TestError, Wanted,
    NO_USER_IS_LET_IN,
};
use reqwest::{ClientBuilder, Proxy};
use std::ffi::OsString;
use std::io::Write;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// How long a connection may take.
const LONGEST: Duration = Duration::from_secs(20);
/// What the OneUptime of a test answers.
const ALL_IS_WELL: &str = "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";

/// Those of [`cases`] and the two that the manuals of PostgreSQL and MySQL have made besides, all
/// of a server that is reached as "localhost".
fn certificates() -> Result<Vec<Case>, TestError> {
    let mut all = cases()?;
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let certificate = between.sign(Wanted {
        common_name: "localhost",
        ..Wanted::version_1()
    })?;
    all.push(Case {
        kind: "PostgreSQL's, under an authority between",
        certificate: certificate.sent_with(&between),
        ca: root,
        refused: None,
    });
    let (certificate, ca) = made_by_a_mysql()?;
    all.push(Case {
        kind: "the one a MySQL makes itself",
        certificate,
        ca,
        refused: Some("Host: localhost. is not cert's CN"),
    });
    Ok(all)
}

/// The certificate a MySQL makes itself, which names no host, and the authority it makes for it.
fn made_by_a_mysql() -> Result<(Certificate, Certificate), TestError> {
    let ca = "MySQL_Server_8.4.3_Auto_Generated_CA_Certificate";
    let ca = Certificate::self_signed(Wanted::authority(ca))?;
    let certificate = ca.sign(Wanted {
        common_name: "MySQL_Server_8.4.3_Auto_Generated_Server_Certificate",
        names: &[],
        authority: Some(false),
        ..Wanted::default()
    })?;
    Ok((certificate, ca))
}

/// A OneUptime that shows `certificate`.
async fn oneuptime(certificate: &Certificate) -> Result<Server, TestError> {
    Server::answering(Speaks::Tls13.server(certificate, None)?, ALL_IS_WELL).await
}

/// Asks the OneUptime on `port`: what the agent's log says where that fails.
async fn ask(client: ClientBuilder, port: u16) -> Result<Result<(), String>, TestError> {
    let request = client.build()?.get(format!("https://localhost:{port}/"));
    let answer = request.timeout(LONGEST).send().await;
    Ok(answer.map(drop).map_err(|error| told_of_oneuptime(&error)))
}

/// A proxy that opens every tunnel it is asked for.
async fn tunnelling_proxy() -> Result<Server, TestError> {
    Server::start(|mut client| async move {
        let mut asked = Vec::new();
        while !asked.ends_with(b"\r\n\r\n") {
            match client.read_u8().await {
                Ok(byte) => asked.push(byte),
                Err(_) => return,
            }
        }
        // "CONNECT localhost:4433 HTTP/1.1"
        let asked = String::from_utf8_lossy(&asked);
        let port = asked.split([' ', ':']).nth(2).map(str::parse::<u16>);
        let Some(Ok(port)) = port else { return };
        let Ok(mut server) = TcpStream::connect(("127.0.0.1", port)).await else {
            return;
        };
        if client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.is_ok() {
            let _ = copy_bidirectional(&mut client, &mut server).await;
        }
    })
    .await
}

#[tokio::test]
async fn oneuptimes_certificate_is_taken_or_refused_with_what_to_do() -> Result<(), TestError> {
    let proxy = tunnelling_proxy().await?;
    let proxy = format!("http://{}", proxy.address);
    for case in certificates()? {
        let kind = case.kind;
        let server = oneuptime(&case.certificate).await?;
        let roots = agent_roots_and(case.ca.pem()?.as_bytes())?;
        let client = || agent_http_builder_trusting(CertificateCheck::Required, &roots).no_proxy();
        for client in [client(), client().proxy(Proxy::all(&proxy)?)] {
            let asked = ask(client, server.port()).await?;
            let Some(words) = case.refused else {
                asked.map_err(|said| format!("{kind}: {said}"))?;
                continue;
            };
            let said = asked.err().ok_or_else(|| format!("{kind} was taken"))?;
            assert!(said.contains(words), "{kind}: {said}");
            let what_to_do = match words {
                "unable to verify the first certificate" => "the PEM file that NODE_EXTRA_CA_CERTS",
                "certificate has expired" => "Renew the certificate",
                _ if words.starts_with("Host:") => "-addext \"subjectAltName=DNS:localhost\"",
                _ => "Give the server another certificate",
            };
            assert!(said.contains(what_to_do), "{kind}: {said}");
        }
    }
    Ok(())
}

/// A database of `engine` that shows `certificate` and lets no user in. With `clients`, it takes
/// only a client whose certificate that authority signed.
async fn database(
    engine: DatabaseEngine,
    certificate: &Certificate,
    clients: Option<&Certificate>,
) -> Result<Server, TestError> {
    let answer = match engine {
        DatabaseEngine::PostgreSql => {
            return postgres_over_tls(Speaks::Tls13, certificate, clients).await
        }
        DatabaseEngine::MySql => return mysql_over_tls(Speaks::Tls13, certificate, clients).await,
        DatabaseEngine::Redis => format!("-ERR {NO_USER_IS_LET_IN}\r\n").into_bytes(),
        DatabaseEngine::MongoDb => {
            let refusal = doc(vec![
                ("ok", Bson::Int32(0)),
                ("errmsg", Bson::Str(NO_USER_IS_LET_IN.to_string())),
            ]);
            let mut answer = encode_op_msg(1, &refusal);
            // Which request it answers: the first.
            answer[8..12].copy_from_slice(&1_i32.to_le_bytes());
            answer
        }
    };
    Server::answering(Speaks::Tls13.server(certificate, clients)?, answer).await
}

/// How a connection ended to a database that lets nobody in, and what OneUptime AI is told of it.
struct Ended {
    why: DbError,
    said: String,
}

/// Connects to the database on `port` by the settings of a Database AI agent, `ca` its CA file.
async fn connect(
    engine: DatabaseEngine,
    port: u16,
    ca: Option<&Certificate>,
) -> Result<Ended, TestError> {
    let mut file = NamedTempFile::new()?;
    if let Some(ca) = ca {
        file.write_all(ca.pem()?.as_bytes())?;
    }
    let ca_file = ca.map_or_else(String::new, |_| file.path().display().to_string());
    let endpoint = format!("localhost:{port}");
    let system = match engine {
        DatabaseEngine::PostgreSql => "postgresql",
        DatabaseEngine::MySql => "mysql",
        DatabaseEngine::Redis => "redis",
        DatabaseEngine::MongoDb => "mongodb",
    };
    let settings = resolve_database_settings(&EnvSource::from_pairs([
        ("DATABASE_SYSTEM", system),
        ("DATABASE_ENDPOINT", endpoint.as_str()),
        ("DATABASE_USERNAME", "agent"),
        ("DATABASE_PASSWORD", "a made-up password"),
        ("DATABASE_TLS_INSECURE", "false"),
        ("ONEUPTIME_AI_DATABASE_CA_FILE", ca_file.as_str()),
    ]))?;
    let options = DatabaseExecutor::build_connect_options(&settings, None, 20_000)?;
    let connected = match engine {
        DatabaseEngine::PostgreSql => NativeDrivers.connect_postgres(&options).await.map(drop),
        DatabaseEngine::MySql => NativeDrivers.connect_mysql(&options).await.map(drop),
        DatabaseEngine::Redis => NativeDrivers.connect_redis(&options).await.map(drop),
        DatabaseEngine::MongoDb => NativeDrivers.connect_mongo(&options).await.map(drop),
    };
    let why = connected.err().ok_or("nobody is let in")?;
    let said = describe_connection_error(&why, &settings, 20_000);
    Ok(Ended { why, said })
}

#[tokio::test]
async fn a_databases_certificate_is_taken_or_refused_with_what_to_do() -> Result<(), TestError> {
    let certificates = certificates()?;
    for engine in ALL_DATABASE_ENGINES.iter().copied() {
        for case in &certificates {
            let kind = format!("{engine:?}, {}", case.kind);
            let server = database(engine, &case.certificate, None).await?;
            let Ended { why, said } = connect(engine, server.port(), Some(&case.ca)).await?;
            // Node's driver for MySQL never looked at the name.
            let looks_at_names = engine != DatabaseEngine::MySql;
            let is_checked = |words: &&str| looks_at_names || !words.starts_with("Host:");
            let Some(words) = case.refused.filter(is_checked) else {
                assert_eq!(why.tls, None, "{kind}");
                assert!(why.message.contains(NO_USER_IS_LET_IN), "{kind}: {why:?}");
                continue;
            };
            assert!(why.tls.is_some(), "{kind}: {why:?}");
            assert!(said.contains(words), "{kind}: {said}");
            let what_to_do = match words {
                "unable to verify the first certificate" => "Set ONEUPTIME_AI_DATABASE_CA_FILE",
                "certificate has expired" => "Renew it",
                _ if words.starts_with("Host:") => "-addext \"subjectAltName=DNS:localhost\"",
                _ => "Give the server another one",
            };
            assert!(said.contains(what_to_do), "{kind}: {said}");
        }
    }
    Ok(())
}

/// The agent has no certificate of its own to show.
#[tokio::test]
async fn a_database_that_wants_a_certificate_of_the_agent_is_told_so() -> Result<(), TestError> {
    let ca = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = ca.sign(Wanted {
        names: &["localhost"],
        ..Wanted::default()
    })?;
    for engine in ALL_DATABASE_ENGINES.iter().copied() {
        let server = database(engine, &certificate, Some(&ca)).await?;
        let Ended { said, .. } = connect(engine, server.port(), Some(&ca)).await?;
        let asked = "the server asks for a client certificate, and the agent has none";
        assert!(said.contains(asked), "{engine:?}: {said}");
        let setting = match engine {
            DatabaseEngine::Redis => "tls-auth-clients no",
            DatabaseEngine::MongoDb => "allowConnectionsWithoutCertificates",
            DatabaseEngine::PostgreSql | DatabaseEngine::MySql => "without one.",
        };
        assert!(said.contains(setting), "{engine:?}: {said}");
    }
    Ok(())
}

/// A MySQL 5.7 as Oracle builds it has no elliptic curve, and rustls no other key exchange.
#[tokio::test]
async fn a_mysql_5_7_is_reached() -> Result<(), TestError> {
    let (certificate, ca) = made_by_a_mysql()?;
    let server = mysql_over_tls(Speaks::MySql57, &certificate, None).await?;
    let Ended { why, said } = connect(DatabaseEngine::MySql, server.port(), Some(&ca)).await?;
    assert!(why.message.contains(NO_USER_IS_LET_IN), "{said}");
    Ok(())
}

/// Set in the child of the test below: the ports of its servers.
const CHILD_PORTS: &str = "OU_TEST_TRUST_PORTS";

/// Where no setting names an authority, the agent trusts this machine's store and the file
/// `NODE_EXTRA_CA_CERTS` names, for OneUptime and for its database. A process reads both once.
#[tokio::test]
async fn the_machines_certificates_count_for_every_connection() -> Result<(), TestError> {
    if let Ok(ports) = std::env::var(CHILD_PORTS) {
        let ports = ports
            .split(',')
            .map(str::parse)
            .collect::<Result<Vec<u16>, _>>()?;
        let [in_the_store, extra, of_nobody, postgres, own_of_mysql, mysql] = ports[..] else {
            return Err("six ports are asked".into());
        };
        for port in [in_the_store, extra] {
            ask(agent_http_builder().no_proxy(), port).await??;
        }
        let said = ask(agent_http_builder().no_proxy(), of_nobody).await?.err();
        let said = said.ok_or("nobody vouches for it")?;
        assert!(said.contains("NODE_EXTRA_CA_CERTS"), "{said}");
        for (engine, port) in [
            (DatabaseEngine::PostgreSql, postgres),
            (DatabaseEngine::MySql, mysql),
        ] {
            let Ended { why, said } = connect(engine, port, None).await?;
            assert!(
                why.message.contains(NO_USER_IS_LET_IN),
                "{engine:?}: {said}"
            );
        }
        // Many trust what stands there, so MySQL's name is looked at.
        let Ended { said, .. } = connect(DatabaseEngine::MySql, own_of_mysql, None).await?;
        assert!(said.contains("is for another name"), "{said}");
        return Ok(());
    }
    let wanted = Wanted {
        names: &["localhost"],
        ..Wanted::default()
    };
    let store = Certificate::self_signed(Wanted::authority("Company Root"))?;
    let (of_a_mysql, extra) = made_by_a_mysql()?;
    let nobody = Certificate::self_signed(Wanted::authority("Nobody's Root"))?;
    let (in_the_store, by_extra) = (store.sign(wanted)?, extra.sign(wanted)?);
    let servers = [
        oneuptime(&in_the_store).await?,
        oneuptime(&by_extra).await?,
        oneuptime(&nobody.sign(wanted)?).await?,
        database(DatabaseEngine::PostgreSql, &in_the_store, None).await?,
        database(DatabaseEngine::MySql, &of_a_mysql, None).await?,
        database(DatabaseEngine::MySql, &by_extra, None).await?,
    ];
    let ports: Vec<String> = servers
        .iter()
        .map(|server| server.port().to_string())
        .collect();
    let (mut store_file, mut extra_file) = (NamedTempFile::new()?, NamedTempFile::new()?);
    store_file.write_all(store.pem()?.as_bytes())?;
    extra_file.write_all(extra.pem()?.as_bytes())?;
    run_again(
        "trust::tests::the_machines_certificates_count_for_every_connection",
        &[
            (CHILD_PORTS, OsString::from(ports.join(","))),
            ("SSL_CERT_FILE", store_file.path().into()),
            ("NODE_EXTRA_CA_CERTS", extra_file.path().into()),
        ],
        &["SSL_CERT_DIR", "NODE_TLS_REJECT_UNAUTHORIZED"],
    )
    .await?;
    Ok(())
}

/// What is no certificate's fault gets no advice about one.
#[tokio::test]
async fn a_oneuptime_without_tls_is_told() -> Result<(), TestError> {
    let plain = Server::start(|mut stream| async move {
        let _ = stream.read(&mut [0; 16 * 1024]).await;
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
    })
    .await?;
    let said = ask(agent_http_builder().no_proxy(), plain.port()).await?;
    let said = said.err().ok_or("it speaks no TLS")?;
    let expected = "the server does not speak TLS on this port (ERR_SSL_WRONG_VERSION_NUMBER)";
    assert!(said.ends_with(expected), "{said}");
    Ok(())
}
