//! The MongoDB driver and a server, with the relay between them.

use mongodb::bson::{doc, Document};
use mongodb::options::{ClientOptions, ServerAddress, Tls, TlsOptions};
use mongodb::Client;
use ou_http_kit::testing::TestCa;
use ou_mongodb_relay::testing::{nested_answer, serve};
use ou_mongodb_relay::MongoRelay;
use ou_testkit::block_on_a_server_thread;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio_rustls::TlsAcceptor;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a server says of itself, and that all is well: an answer to every command.
fn answer() -> Document {
    doc! {
        "isWritablePrimary": true,
        "minWireVersion": 0_i32,
        "maxWireVersion": 21_i32,
        "maxBsonObjectSize": 16_777_216_i32,
        "maxMessageSizeBytes": 48_000_000_i32,
        "ok": 1.0,
    }
}

/// The options of a client for the server at `port` of this machine.
fn options(port: u16) -> ClientOptions {
    let mut options = ClientOptions::default();
    options.hosts = vec![ServerAddress::Tcp {
        host: "127.0.0.1".to_string(),
        port: Some(port),
    }];
    options.direct_connection = Some(true);
    options.server_selection_timeout = Some(Duration::from_secs(2));
    options
}

/// Asks the server `options` name for a sign of life through a relay, `host` its name: its answer,
/// or what a person reads instead.
async fn ask(mut options: ClientOptions, host: &str) -> Result<Document, String> {
    let relay = MongoRelay::start(&mut options, host).await?;
    let client = Client::with_options(options).map_err(|error| error.to_string())?;
    let database = client.database("shop");
    let answer = database.run_command(doc! { "ping": 1 }).await;
    answer.map_err(|error| relay.explain(&error))
}

/// [`ask`]s a server whose every answer holds `levels` documents in each other, on a server's
/// thread.
fn ask_nested(levels: usize) -> std::io::Result<Result<Document, String>> {
    block_on_a_server_thread(move || async move {
        let port = serve(nested_answer(&answer(), levels)?, None).await?;
        Ok(ask(options(port), "db.example.com").await)
    })?
}

#[test]
fn an_answer_nested_without_end_does_not_reach_the_driver() -> TestResult {
    let refused = ask_nested(100_000)?.err().ok_or("it was read")?;
    assert!(refused.contains("db.example.com"), "{refused}");
    assert!(refused.contains("deeper than 200 levels"), "{refused}");
    Ok(())
}

/// As deep as passes: the driver, which reads such an answer by calling itself, has room for it.
#[test]
fn an_answer_nested_as_deep_as_mongodb_nests_is_read() -> TestResult {
    let read = ask_nested(199)??;
    assert_eq!(read.get_f64("ok")?, 1.0);
    let mut levels = 0;
    let mut inside = read.get_document("nested").ok();
    while let Some(document) = inside {
        levels += 1;
        inside = document.get_document("").ok();
    }
    assert_eq!(levels, 199);
    Ok(())
}

#[tokio::test]
async fn a_server_that_is_not_there_is_named() -> TestResult {
    let free = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = free.local_addr()?.port();
    drop(free);
    let refused = ask(options(port), "db.example.com").await.err();
    let refused = refused.ok_or("nothing is there")?;
    let expected = format!("The MongoDB server at db.example.com:{port} could not be reached: ");
    assert!(refused.starts_with(&expected), "{refused}");
    Ok(())
}

/// A server hands out its error as an answer, which is what a person reads then.
#[tokio::test]
async fn what_the_server_says_itself_is_kept() -> TestResult {
    let error = doc! { "ok": 0.0, "errmsg": "not authorized on shop", "code": 13_i32 };
    let port = serve(nested_answer(&error, 0)?, None).await?;
    let refused = ask(options(port), "db.example.com").await.err();
    let refused = refused.ok_or("it was refused")?;
    assert!(refused.contains("not authorized on shop"), "{refused}");
    assert!(!refused.contains("127.0.0.1"), "{refused}");
    Ok(())
}

/// The options of a client that asks for TLS and trusts the authority in `authority`.
fn with_tls(port: u16, authority: Option<PathBuf>, accepts_any: bool) -> ClientOptions {
    let mut tls = TlsOptions::default();
    tls.ca_file_path = authority;
    tls.allow_invalid_certificates = accepts_any.then_some(true);
    let mut options = options(port);
    options.tls = Some(Tls::Enabled(tls));
    options
}

/// The driver itself is told an address, which is on no certificate of a hosted database.
#[tokio::test]
async fn a_certificate_is_checked_against_the_servers_name() -> TestResult {
    let error = |error: ou_http_kit::testing::TestError| error.to_string();
    let authority = TestCa::new("A certificate authority").map_err(error)?;
    let file = authority.pem_file().map_err(error)?;
    let trusted = || Some(file.path().to_path_buf());
    let config = authority
        .server_config(&["db.example.com"])
        .map_err(error)?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let port = serve(nested_answer(&answer(), 0)?, Some(acceptor)).await?;

    let read = ask(with_tls(port, trusted(), false), "db.example.com").await?;
    assert_eq!(read.get_f64("ok")?, 1.0);

    let refused = ask(with_tls(port, trusted(), false), "other.example.com").await;
    let refused = refused.err().ok_or("the certificate is for another")?;
    assert!(refused.contains("DNS:db.example.com"), "{refused}");

    let refused = ask(with_tls(port, None, false), "db.example.com").await;
    let refused = refused.err().ok_or("nobody trusts it")?;
    assert!(refused.contains("certificate"), "{refused}");

    let read = ask(with_tls(port, None, true), "other.example.com").await?;
    assert_eq!(read.get_f64("ok")?, 1.0);

    let missing = Some(PathBuf::from("/no/such/authority.pem"));
    let refused = ask(with_tls(port, missing, false), "db.example.com").await;
    let refused = refused.err().ok_or("there is no such file")?;
    assert!(refused.contains("/no/such/authority.pem"), "{refused}");
    Ok(())
}
