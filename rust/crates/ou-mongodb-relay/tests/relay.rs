//! The MongoDB driver and a server, with the relay between them.

use mongodb::bson::{doc, Document};
use mongodb::options::AuthMechanism;
use mongodb::Client;
use ou_http_kit::testing::run_again;
use ou_mongodb_relay::testing::{answer_all, message, nested_answer, serve};
use ou_mongodb_relay::{describe_mongo_error, read_connection_string, MongoRelay};
use ou_testkit::block_on_a_server_thread;
use ou_tls::testing::{
    accept, cases, Certificate, Server, Speaks, TestError, Wanted, RSA_KEY_EXCHANGE,
};
use std::io::Write;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The option of a connection string that has a certificate taken for any name.
const ANY_NAME: &str = "tlsAllowInvalidHostnames";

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

/// Asks the server at `port` of this machine for a sign of life through a relay, `host` its name
/// and `settings` those of its connection string: its answer, or what a person reads instead.
async fn ask(port: u16, settings: &str, host: &str) -> Result<Document, String> {
    let url = format!("mongodb://127.0.0.1:{port}/?directConnection=true&{settings}");
    let options = read_connection_string(&url).await;
    let mut options = options.map_err(|error| error.to_string())?;
    options.server_selection_timeout = Some(Duration::from_secs(2));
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
        let port = serve(nested_answer(&answer(), levels)?).await?;
        Ok(ask(port, "", "db.example.com").await)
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
    let refused = ask(port, "", "db.example.com").await.err();
    let refused = refused.ok_or("nothing is there")?;
    let expected = format!("The MongoDB server at db.example.com:{port} could not be reached: ");
    assert!(refused.starts_with(&expected), "{refused}");
    Ok(())
}

/// A server hands out its error as an answer, which is what a person reads then.
#[tokio::test]
async fn what_the_server_says_itself_is_kept() -> TestResult {
    let error = doc! { "ok": 0.0, "errmsg": "not authorized on shop", "code": 13_i32 };
    let port = serve(nested_answer(&error, 0)?).await?;
    let refused = ask(port, "", "db.example.com").await.err();
    let refused = refused.ok_or("it was refused")?;
    assert!(refused.contains("not authorized on shop"), "{refused}");
    assert!(!refused.contains("127.0.0.1"), "{refused}");
    Ok(())
}

/// `DEFAULT` names no sign-in in particular: the server's own choice, as where nothing is said.
#[tokio::test]
async fn a_default_sign_in_is_the_servers_choice() -> TestResult {
    for named in [
        "authMechanism=DEFAULT",
        "authmechanism=DEFAULT&appName=shop",
    ] {
        let text = format!("mongodb://reader:secret@db.example.com/shop?{named}");
        let credential = read_connection_string(&text).await?.credential;
        let credential = credential.ok_or("the user is known")?;
        assert_eq!(credential.username.as_deref(), Some("reader"));
        assert_eq!(credential.mechanism, None, "{named}");
    }
    let text = "mongodb://reader:secret@db.example.com/shop?authMechanism=PLAIN";
    let credential = read_connection_string(text).await?.credential;
    let mechanism = credential.and_then(|credential| credential.mechanism);
    assert_eq!(mechanism, Some(AuthMechanism::Plain));
    assert!(read_connection_string(&text.replace("PLAIN", "DEFAULTS"))
        .await
        .is_err());
    Ok(())
}

/// An empty option says nothing, such as after a last `&`. One without a value is refused, as
/// Node's driver refused it.
#[tokio::test]
async fn an_empty_option_of_a_connection_string_is_passed_over() -> TestResult {
    let text = "mongodb://db.example.com/?&directConnection=true&&appName=shop&";
    let options = read_connection_string(text).await?;
    assert_eq!(options.direct_connection, Some(true));
    assert_eq!(options.app_name.as_deref(), Some("shop"));

    let text = "mongodb://db.example.com/?tls=true&&tlsInsecure=true&";
    assert!(read_connection_string(text).await?.tls.is_some());

    let text = "mongodb://db.example.com/?directConnection";
    assert!(read_connection_string(text).await.is_err());
    Ok(())
}

/// A database is read whose settings ask for what makes no difference here. An option that no
/// driver knows is refused.
#[tokio::test]
async fn an_option_without_an_effect_on_what_is_read_is_passed_over() -> TestResult {
    let text = "mongodb://db.example.com/?compressors=zstd,zlib&zlibCompressionLevel=6\
                &appName=shop&j=true&fsync=false&wTimeout=500&timeoutMS=60000";
    let options = read_connection_string(text).await?;
    assert_eq!(options.app_name.as_deref(), Some("shop"));

    let text = "mongodb://db.example.com/?compressor=zlib";
    assert!(read_connection_string(text).await.is_err());
    Ok(())
}

/// A MongoDB that speaks TLS as `speaks` says and shows `certificate`. With `clients`, it takes
/// only a client whose certificate that authority signed.
async fn mongodb_over_tls(
    speaks: Speaks,
    certificate: &Certificate,
    clients: Option<&Certificate>,
) -> Result<Server, TestError> {
    let context = speaks.server(certificate, clients)?;
    let answer = nested_answer(&answer(), 0)?;
    Server::start(move |connection| {
        let (context, answer) = (context.clone(), answer.clone());
        async move {
            if let Ok(connection) = accept(&context, connection).await {
                let _ = answer_all(connection, &answer).await;
            }
        }
    })
    .await
}

/// A file that holds `text`, and its path.
fn file_of(text: &str) -> Result<(NamedTempFile, String), TestError> {
    let mut file = NamedTempFile::new()?;
    file.write_all(text.as_bytes())?;
    let path = file.path().display().to_string();
    Ok((file, path))
}

/// The certificates people make themselves are taken (#17370), and a server that knows only the
/// RSA key exchange is reached (#17371), as with Node.
#[tokio::test]
async fn a_certificate_is_taken_or_refused_as_node_did() -> Result<(), TestError> {
    for case in cases()? {
        let (_file, ca) = file_of(&case.ca.pem()?)?;
        for speaks in [Speaks::Tls13, RSA_KEY_EXCHANGE] {
            let server = mongodb_over_tls(speaks, &case.certificate, None).await?;
            let named = format!("tls=true&tlsCAFile={ca}");
            let came = ask(server.port(), &named, "localhost").await;
            match (came, case.refused) {
                (Ok(_), None) => {}
                (Err(why), Some(words)) => {
                    assert!(why.contains(words), "{}, {speaks:?}: {why}", case.kind);
                }
                (came, _) => return Err(format!("{}, {speaks:?}: {came:?}", case.kind).into()),
            }
            for unchecked in ["tlsAllowInvalidCertificates=true", "tlsInsecure=true"] {
                ask(server.port(), &format!("tls=true&{unchecked}"), "localhost").await?;
            }
        }
    }
    Ok(())
}

/// The driver itself is told an address, which is on no certificate of a hosted database.
#[tokio::test]
async fn a_certificate_is_checked_against_the_servers_name() -> Result<(), TestError> {
    let certificate = Certificate::self_signed(Wanted {
        names: &["db.example.com"],
        ..Wanted::default()
    })?;
    let (_file, ca) = file_of(&certificate.pem()?)?;
    let server = mongodb_over_tls(Speaks::Tls13, &certificate, None).await?;
    let named = format!("tls=true&tlsCAFile={ca}");
    ask(server.port(), &named, "db.example.com").await?;

    let refused = ask(server.port(), &named, "other.example.com").await.err();
    let refused = refused.ok_or("the certificate is for another")?;
    assert!(refused.contains("DNS:db.example.com"), "{refused}");

    // Whoever asks for it gets the authority checked alone.
    let any_name = format!("{ANY_NAME}=true");
    let with_any_name = format!("{named}&{any_name}");
    ask(server.port(), &with_any_name, "other.example.com").await?;
    let untrusted = format!("tls=true&{any_name}");
    let refused = ask(server.port(), &untrusted, "db.example.com").await.err();
    let refused = refused.ok_or("nobody trusts it")?;
    assert!(refused.contains("self-signed certificate"), "{refused}");

    // The option counts in any place and spelling, and "false" asks for the check.
    let first = format!("tlsallowinvalidhostnames=true&{named}");
    ask(server.port(), &first, "other.example.com").await?;
    let checked = format!("{named}&{ANY_NAME}=false");
    ask(server.port(), &checked, "db.example.com").await?;
    let refused = ask(server.port(), &checked, "other.example.com")
        .await
        .err();
    let refused = refused.ok_or("the certificate is for another")?;
    assert!(refused.contains("DNS:db.example.com"), "{refused}");
    for unreadable in ["=perhaps", "=true&tlsInsecure=true"] {
        let settings = format!("{named}&{ANY_NAME}{unreadable}");
        let refused = ask(server.port(), &settings, "db.example.com").await.err();
        let refused = refused.ok_or("it cannot be read")?;
        assert!(refused.contains("option"), "{refused}");
    }

    let missing = "tls=true&tlsCAFile=/no/such/authority.pem";
    let refused = ask(server.port(), missing, "db.example.com").await.err();
    let refused = refused.ok_or("there is no such file")?;
    assert!(refused.contains("/no/such/authority.pem"), "{refused}");
    Ok(())
}

/// Set in the child: the port of a MongoDB with a certificate nobody trusts.
const CHILD_PORT: &str = "OU_MONGODB_RELAY_TEST_PORT";

/// With `NODE_TLS_REJECT_UNAUTHORIZED=0` a server may show any certificate, unless the connection
/// string itself says that it is checked (#17957).
#[tokio::test]
async fn where_no_certificate_is_checked_a_server_may_show_any() -> Result<(), TestError> {
    if let Ok(port) = std::env::var(CHILD_PORT) {
        let port = port.parse()?;
        ask(port, "tls=true", "db.example.com").await?;
        let checked = "tls=true&tlsAllowInvalidCertificates=false";
        let refused = ask(port, checked, "db.example.com").await.err();
        let refused = refused.ok_or("nobody trusts it")?;
        assert!(refused.contains("self-signed certificate"), "{refused}");
        return Ok(());
    }
    let certificate = Certificate::self_signed(Wanted::default())?;
    let server = mongodb_over_tls(Speaks::Tls13, &certificate, None).await?;
    let set = [
        (CHILD_PORT, server.port().to_string().into()),
        ("NODE_TLS_REJECT_UNAUTHORIZED", "0".into()),
    ];
    let test = "where_no_certificate_is_checked_a_server_may_show_any";
    run_again(test, &set, &[]).await?;
    Ok(())
}

/// Some servers know a client by its certificate. Its key may have a password.
#[tokio::test]
async fn a_clients_own_certificate_is_shown() -> Result<(), TestError> {
    let authority = Certificate::self_signed(Wanted::authority("Internal CA"))?;
    let client = authority.sign(Wanted::default())?;
    let server = authority.sign(Wanted {
        names: &["db.example.com"],
        ..Wanted::default()
    })?;
    let server = mongodb_over_tls(Speaks::Tls13, &server, Some(&authority)).await?;
    let (_ca, ca) = file_of(&authority.pem()?)?;
    let (_open, open) = file_of(&[client.pem()?, client.key_pem()?].concat())?;
    let (_locked, locked) =
        file_of(&[client.pem()?, client.encrypted_key_pem("secret")?].concat())?;
    let port = server.port();
    let named = |more: &str| format!("tls=true&tlsCAFile={ca}{more}");

    let with_key = named(&format!("&tlsCertificateKeyFile={open}"));
    ask(port, &with_key, "db.example.com").await?;
    let with_password =
        format!("&tlsCertificateKeyFile={locked}&tlsCertificateKeyFilePassword=secret");
    ask(port, &named(&with_password), "db.example.com").await?;

    let refused = ask(port, &named(""), "db.example.com").await.err();
    let refused = refused.ok_or("the server knows nobody without a certificate")?;
    assert!(refused.contains("certificate required"), "{refused}");
    let without_password = named(&format!("&tlsCertificateKeyFile={locked}"));
    let refused = ask(port, &without_password, "db.example.com").await.err();
    refused.ok_or("nobody can read the key")?;
    Ok(())
}

/// A command refusal returns the server's own error text without the driver's `Kind:`,
/// `labels: {}`, `source: ...`, or hex `RawDocumentBuf` noise.
#[tokio::test]
async fn command_error_returns_server_message_without_driver_internals() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let server_port = listener.local_addr()?.port();
    let hello = nested_answer(&answer(), 0)?;
    let refusal = nested_answer(
        &doc! {
            "ok": 0.0,
            "errmsg": "'$' by itself is not a valid FieldPath",
            "code": 16872_i32,
            "codeName": "Location16872",
        },
        0,
    )?;
    let fake_server = tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            let hello = hello.clone();
            let refusal = refusal.clone();
            tokio::spawn(async move {
                let mut count = 0usize;
                while let Ok(length) = conn.read_i32_le().await {
                    let Ok(number) = conn.read_i32_le().await else {
                        break;
                    };
                    let rest = u64::try_from(length).unwrap_or(8).saturating_sub(8);
                    if tokio::io::copy(&mut (&mut conn).take(rest), &mut tokio::io::sink())
                        .await
                        .is_err()
                    {
                        break;
                    }
                    count += 1;
                    let payload = if count == 1 { &hello } else { &refusal };
                    if conn.write_all(&message(number, payload)).await.is_err() {
                        break;
                    }
                    let _ = conn.flush().await;
                }
            });
        }
    });

    let url = format!("mongodb://127.0.0.1:{server_port}/?directConnection=true");
    let mut options = read_connection_string(&url).await?;
    options.server_selection_timeout = Some(Duration::from_secs(5));
    let relay = MongoRelay::start(&mut options, "db.example.test").await?;
    let client = Client::with_options(options)?;
    let err = client
        .database("app")
        .run_command(doc! { "ping": 1 })
        .await
        .err()
        .ok_or("expected command refusal")?;

    let raw = err.to_string();
    assert!(
        raw.contains("Kind:") && raw.contains("RawDocumentBuf"),
        "{raw}"
    );
    assert_eq!(
        describe_mongo_error(&err),
        "'$' by itself is not a valid FieldPath"
    );
    assert_eq!(
        relay.explain(&err),
        "'$' by itself is not a valid FieldPath"
    );

    fake_server.abort();
    Ok(())
}
