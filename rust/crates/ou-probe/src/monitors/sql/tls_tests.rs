//! The three engines over TLS: which servers and certificates the probe takes, and what it says
//! of those it does not, as Node's drivers did.

use crate::monitors::sql::fakes::{self, script, Answer, FakeServer, TdsPreloginConfig};
use crate::monitors::sql::{mssql, mysql, postgres, DbError, SqlConnectionConfig};
use ou_tls::testing::{
    accept, Certificate, Key, Server, Speaks, SslContext, TestError, Wanted, RSA_KEY_EXCHANGE,
};
use serde_json::json;
use std::net::SocketAddr;
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const POSTGRES: &str = "PostgreSQL";
const MYSQL: &str = "MySQL";
const SQL_SERVER: &str = "Microsoft SQL Server";
pub(crate) const ENGINES: [&str; 3] = [POSTGRES, MYSQL, SQL_SERVER];
/// What each fake says once TLS is done.
pub(crate) const LET_IN: &str = "the login is read";

/// A database that speaks TLS, and what it stands before.
pub(crate) struct Database {
    pub(crate) address: SocketAddr,
    _front: Option<Server>,
    _fake: FakeServer,
}

/// A fake of `engine` over TLS as `context` speaks it, which answers a login with [`LET_IN`].
pub(crate) async fn over_tls(engine: &str, context: SslContext) -> Result<Database, TestError> {
    let answering = |code: &str| {
        script(vec![(
            "<connect>",
            Answer::Error(code.to_string(), LET_IN.to_string()),
        )])
    };
    if engine == SQL_SERVER {
        let speaking = TdsPreloginConfig::Tls(context);
        let fake = fakes::sql_server_with_prelogin(speaking, answering("18456")).await?;
        return Ok(Database {
            address: fake.addr,
            _front: None,
            _fake: fake,
        });
    }
    let is_postgres = engine == POSTGRES;
    let fake = match is_postgres {
        true => fakes::postgres(answering("28000")).await?,
        false => fakes::mysql(answering("1045")).await?,
    };
    let behind = fake.addr;
    let front = Server::start(move |mut client| {
        let context = context.clone();
        async move {
            let Ok(mut database) = TcpStream::connect(behind).await else {
                return;
            };
            let asked = match is_postgres {
                true => postgres_asks_for_tls(&mut client).await,
                false => mysql_asks_for_tls(&mut client, &mut database).await,
            };
            if asked.is_err() {
                return;
            }
            if let Ok(mut client) = accept(&context, client).await {
                let _ = copy_bidirectional(&mut client, &mut database).await;
            }
        }
    })
    .await?;
    Ok(Database {
        address: front.address,
        _front: Some(front),
        _fake: fake,
    })
}

/// Answers PostgreSQL's request for TLS with yes.
async fn postgres_asks_for_tls(client: &mut TcpStream) -> std::io::Result<()> {
    client.read_exact(&mut [0; 8]).await?;
    client.write_all(b"S").await
}

/// Passes MySQL's greeting on with TLS among what the server can, and reads the request for it.
async fn mysql_asks_for_tls(
    client: &mut TcpStream,
    database: &mut TcpStream,
) -> std::io::Result<()> {
    /// Where the second byte of the capabilities is: after the packet's head, the protocol's
    /// version, the server's version, the connection's number and the first half of the salt.
    const CAPABILITIES: usize = 4 + 1 + "8.0.36-fake\0".len() + 4 + 9 + 1;
    const TLS: u8 = 0x08;
    let mut greeting = [0; 4];
    database.read_exact(&mut greeting).await?;
    let mut greeting = greeting.to_vec();
    greeting.resize(4 + usize::from(greeting[0]), 0);
    database.read_exact(&mut greeting[4..]).await?;
    greeting[CAPABILITIES] |= TLS;
    client.write_all(&greeting).await?;
    client.read_exact(&mut [0; 4 + 32]).await?;
    Ok(())
}

/// Why `engine` at `address` does not let the probe in.
async fn refusal(engine: &str, address: SocketAddr, checked: bool) -> Result<DbError, TestError> {
    let step = json!({
        "databaseType": engine,
        "host": address.ip().to_string(),
        "port": address.port(),
        "databaseName": "app",
        "username": "monitor",
        "password": "open sesame",
        "useSsl": true,
        "rejectUnauthorizedSsl": checked,
    });
    let config = SqlConnectionConfig::from_json(&step, 15_000.0);
    let error = match engine {
        POSTGRES => postgres::connect(&config, "test", false).await.err(),
        MYSQL => mysql::connect(&config).await.err(),
        _ => mssql::connect(&config).await.err(),
    };
    Ok(error.ok_or("it was let in")?)
}

/// #17370, #17371: no check is asked for, so none is made, and Node's ciphers are offered.
#[tokio::test]
async fn an_old_database_is_reached_where_no_certificate_is_checked() -> Result<(), TestError> {
    let certificate = Certificate::self_signed(Wanted {
        key: Key::Rsa1024,
        ..Wanted::version_1()
    })?;
    for engine in ENGINES {
        let database = over_tls(engine, RSA_KEY_EXCHANGE.server(&certificate, None)?).await?;
        let error = refusal(engine, database.address, false).await?;
        assert_eq!(error.message, LET_IN, "{engine}");
    }
    Ok(())
}

#[tokio::test]
async fn a_refused_certificate_is_told_in_the_drivers_words() -> Result<(), TestError> {
    let certificate = Certificate::self_signed(Wanted::default())?;
    let words = "self-signed certificate";
    for engine in ENGINES {
        let context = Speaks::Tls12("ALL").server(&certificate, None)?;
        let database = over_tls(engine, context).await?;
        let expected = match engine {
            POSTGRES => DbError::new(words),
            MYSQL => DbError::coded(words, "HANDSHAKE_SSL_ERROR"),
            _ => DbError::coded(
                format!("Failed to connect to {} - {words}", database.address),
                "ESOCKET",
            ),
        };
        let error = refusal(engine, database.address, true).await?;
        assert_eq!(error, expected, "{engine}");
    }
    Ok(())
}
