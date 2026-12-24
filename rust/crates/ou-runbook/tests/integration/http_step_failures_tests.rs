//! What an HTTP step whose call fails says, against real sockets and in the run's row (#16983):
//! why it failed, in the words of Node's `runHttpStep` (`StepExecutors.ts`), and never the URL it
//! called, which can hold a secret.

use ou_runbook::RunbookVariableRecord;
use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use crate::runs_at_work_tests::{database, Server, TestResult, LONG};

/// Reads a request, then does what the first part of its path says; any other path is not found,
/// which the answer says of the URL it was asked for.
async fn serve(mut socket: TcpStream) -> std::io::Result<()> {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        request.push(socket.read_u8().await?);
    }
    let request = String::from_utf8_lossy(&request);
    let asked = request.lines().next().unwrap_or_default();
    let not_found = format!(
        "HTTP/1.1 404 Not Found\r\ncontent-length: {}\r\n\r\n{asked}",
        asked.len()
    );
    let what = asked.split('/').nth(1).unwrap_or_default();
    let what = what.split(' ').next().unwrap_or_default();
    let answer = match what {
        "silent" | "hangs-up" => "",
        "stalls" | "breaks-off" => "HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nbeg",
        "speaks-smtp" => "220 mail.example.com ESMTP\r\n",
        "resets" => return socket.set_zero_linger(),
        _ => &not_found,
    };
    socket.write_all(answer.as_bytes()).await?;
    if matches!(what, "silent" | "stalls") {
        std::future::pending::<()>().await;
    }
    Ok(())
}

/// The port of a server on this machine that [`serve`]s, and one where nothing listens.
async fn ports() -> std::io::Result<(u16, u16)> {
    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(serve(socket));
        }
    });
    Ok((port, closed))
}

/// A step that calls `url` for at most a second and whose failure does not end the run.
fn step(url: &str) -> Value {
    json!({
        "id": Uuid::new_v4(), "title": "Call the API", "type": "HttpRequest",
        "continueOnFailure": true,
        "config": { "url": url, "method": "GET", "timeoutInMs": 1_000 },
    })
}

/// The row of a run whose steps all fail, the last of them ending it.
async fn failed_run(server: &Server, project: Uuid, mut steps: Vec<Value>) -> TestResult<Value> {
    if let Some(last) = steps.last_mut() {
        last["continueOnFailure"] = json!(false);
    }
    let run = server.start(project, json!(steps)).await?;
    server.is(run, "Failed").await?;
    server.row(run).await
}

/// What each step of the run failed with.
fn errors(row: &Value) -> Vec<&str> {
    let steps = row["stepExecutions"].as_array();
    let errors = steps
        .into_iter()
        .flatten()
        .map(|step| &step["errorMessage"]);
    errors
        .map(|error| error.as_str().unwrap_or("none"))
        .collect()
}

#[tokio::test]
async fn a_step_that_gets_no_answer_says_why() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "server").await?;
    server.work(LONG, LONG);
    let (port, closed) = ports().await?;
    let mut steps = vec![step(&format!("http://api.test:{closed}/"))];
    let paths = [
        "silent",
        "stalls",
        "hangs-up",
        "breaks-off",
        "resets",
        "speaks-smtp",
    ];
    steps.extend(paths.map(|path| step(&format!("http://api.test:{port}/{path}"))));
    let row = failed_run(&server, project, steps).await?;
    assert_eq!(
        errors(&row),
        [
            format!("connect ECONNREFUSED 127.0.0.1:{closed}").as_str(),
            "timeout of 1000ms exceeded",
            "timeout of 1000ms exceeded",
            "socket hang up",
            "stream has been aborted",
            "read ECONNRESET",
            "Parse Error: Expected HTTP/, RTSP/ or ICE/",
        ],
        "{row}"
    );
    assert_eq!(
        row["failureReason"],
        json!("Step \"Call the API\" failed: Parse Error: Expected HTTP/, RTSP/ or ICE/")
    );
    Ok(())
}

/// A global variable of the project: a reference to it.
async fn variable(
    server: &Server,
    project: Uuid,
    name: &str,
    value: &str,
    is_secret: bool,
) -> TestResult<String> {
    let variable = RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id: project,
        runbook_id: None,
        name: name.to_owned(),
        is_secret,
        value: (!is_secret).then(|| value.to_owned()),
        secret_value: is_secret.then(|| value.to_owned()),
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: Vec::new(),
    };
    let store = server.state.store();
    store.upsert_runbook_variable(&variable).await?;
    Ok(format!("{{{{global.variables.{name}}}}}"))
}

/// A secret is written its own way in each part of a URL, and one of three letters is looked for
/// in no text at all.
#[tokio::test]
async fn no_failure_shows_a_secret_the_steps_url_holds() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "server").await?;
    server.work(LONG, LONG);
    let (port, closed) = ports().await?;
    let secrets = [
        "it's-Marker42",
        "say \"Marker42\"",
        "<Marker42>",
        "two Marker42 words",
        "Marker42+1=2",
        "Marker42/of/three",
        "100%Marker42%25",
        "clé-Marker42-é",
        "a'b\"c<d> e+f%é{g}`h`|Marker42\\^",
        "Zq7",
    ];
    let mut steps = Vec::new();
    for (index, secret) in secrets.into_iter().enumerate() {
        let name = format!("SECRET_{index}");
        let named = variable(&server, project, &name, secret, true).await?;
        // A slash or a backslash ends the user part: what follows would be another URL.
        let user = match secret.contains(['/', '\\']) {
            true => String::new(),
            false => format!("ops:{named}@"),
        };
        let url = |port: u16, path: &str| {
            step(&format!(
                "http://{user}api.test:{port}/{path}/{named}/x?z=1&k={named}"
            ))
        };
        if secret.len() > 3 {
            steps.push(url(port, "missing"));
        }
        steps.push(url(closed, "refused"));
        steps.push(url(port, "hangs-up"));
    }
    let row = failed_run(&server, project, steps).await?;

    let refused = format!("connect ECONNREFUSED 127.0.0.1:{closed}");
    let mut expected = ["HTTP 404", &refused, "socket hang up"].repeat(secrets.len());
    expected.remove(expected.len() - 3);
    assert_eq!(errors(&row), expected, "{row}");
    let asked = row["stepExecutions"][0]["output"].as_str();
    assert!(
        asked.is_some_and(
            |output| output.ends_with("GET /missing/[REDACTED]/x?z=1&k=[REDACTED] HTTP/1.1")
        ),
        "{row}"
    );
    let row = row.to_string();
    assert!(!row.contains("Marker42") && !row.contains("Zq7"), "{row}");
    Ok(())
}

/// The port of a server on this machine that shows `certificate`.
async fn https_server(certificate: &CertificateDer<'static>, key: &KeyPair) -> TestResult<u16> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.clone()],
            PrivateKeyDer::try_from(key.serialize_der())?,
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let _ = acceptor.accept(socket).await;
        }
    });
    Ok(port)
}

#[tokio::test]
async fn a_certificate_a_step_refuses_says_why_and_what_to_do() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "server").await?;
    server.work(LONG, LONG);
    let authority = |name: &str| -> Result<CertifiedIssuer<'static, KeyPair>, rcgen::Error> {
        let mut ca = CertificateParams::new(Vec::<String>::new())?;
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.distinguished_name.push(DnType::CommonName, name);
        CertifiedIssuer::self_signed(ca, KeyPair::generate()?)
    };
    let (ca, other_ca) = (authority("Acme CA")?, authority("Other CA")?);
    let made_anew = authority("Acme CA")?;
    let key = KeyPair::generate()?;
    let named = |host: &str| CertificateParams::new(vec![host.to_owned()]);
    let (mut expired, mut early) = (named("api.test")?, named("api.test")?);
    expired.not_before = date_time_ymd(2020, 1, 1);
    expired.not_after = date_time_ymd(2021, 1, 1);
    early.not_before = date_time_ymd(2100, 1, 1);
    early.not_after = date_time_ymd(2101, 1, 1);

    let own = named("api.test")?.self_signed(&key)?;
    let own = https_server(own.der(), &key).await?;
    // The server's own certificate of before it was renewed.
    let its_old_one = named("api.test")?.self_signed(&KeyPair::generate()?)?;
    let mut signed = Vec::new();
    for certificate in [named("api.test")?, expired, early, named("other.test")?] {
        let certificate = certificate.signed_by(&key, &ca)?;
        signed.push(https_server(certificate.der(), &key).await?);
    }
    let variable = variable(&server, project, "OTHER_CA", &other_ca.pem(), false).await?;
    let mut steps = Vec::new();
    let calls = [
        (own, None),
        (signed[0], None),
        (own, Some(its_old_one.pem())),
        (signed[0], Some(made_anew.pem())),
        (signed[0], Some(other_ca.pem())),
        (signed[0], Some(variable)),
        (signed[1], Some(ca.pem())),
        (signed[2], Some(ca.pem())),
        (signed[3], Some(ca.pem())),
    ];
    for (port, ca) in calls {
        let mut step = step(&format!("https://api.test:{port}/v1"));
        step["config"]["caCertificate"] = json!(ca);
        steps.push(step);
    }
    let row = failed_run(&server, project, steps).await?;
    let untrusted = "The server's certificate is self-signed, or signed by a CA OneUptime does not trust, so the request was not sent. Under the step's More fields, paste that CA's certificate in CA certificate, or turn on Allow self-signed certificates.";
    let not_by_its_ca = "The server's certificate is not signed by the step's CA certificate, so the request was not sent. Under the step's More fields, paste the certificate of the CA that signed it, or the server's own certificate when it is self-signed.";
    assert_eq!(
        errors(&row),
        [
            untrusted,
            untrusted,
            not_by_its_ca,
            not_by_its_ca,
            not_by_its_ca,
            "The server's certificate is not signed by the step's CA certificate, the variable \"OTHER_CA\", so the request was not sent. Under Runbooks \u{2192} Settings \u{2192} Global Variables, replace its value with the certificate of the CA that signed it, or the server's own certificate when it is self-signed.",
            "The server's certificate has expired, so the request was not sent. Renew the certificate on the server, or turn on Allow self-signed certificates under the step's More fields to skip the check.",
            "The server's certificate is not valid yet, so the request was not sent. Check the clocks of the server and of OneUptime, or turn on Allow self-signed certificates under the step's More fields to skip the check.",
            "The server's certificate is not for api.test, so the request was not sent. Call the server by a name its certificate lists, or turn on Allow self-signed certificates under the step's More fields to skip the check.",
        ],
        "{row}"
    );
    Ok(())
}
