//! A Kubernetes step written as an action, on the Rust Runner, against what
//! Node's `KubernetesExecutor` (packages/Runner/Services/KubernetesExecutor.ts)
//! answered and sent for the same steps: each action and each refusal
//! against a stub API server, the cluster CA's check, the outbound proxy,
//! and each way a request fails. Node's answers were recorded from Node and
//! are kept below as text.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ou_config::EnvSource;
use ou_runbook::{
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerStepExecutor,
};
use parking_lot::Mutex;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A step Node ran against its stub API server: its name, whether it
/// succeeded, its output and error, and the requests the server saw.
type NodeAction = (
    &'static str,
    bool,
    &'static str,
    Option<&'static str>,
    &'static [&'static str],
);

/// What the stub API server heard, one string per request.
type Heard = Arc<Mutex<Vec<String>>>;

/// A Runner whose environment is `env`.
fn runner(env: &[(&str, String)]) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-kubernetes-action-tests",
    );
    let mut environment = BTreeMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
    environment.extend(
        env.iter()
            .map(|(name, value)| ((*name).to_string(), value.clone())),
    );
    executor.base_env_override = Some(environment);
    Ok(executor)
}

fn job(payload: Value, credential: Value, timeout_in_ms: u64) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Kubernetes,
        script: String::new(),
        payload,
        credential: Some(credential),
        inputs: json!({}),
        trigger: None,
        timeout_in_ms,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

/// `text` with each timestamp `toISOString` writes shown as `<time>`.
fn untimed(text: &str) -> String {
    let shape = b"0000-00-00T00:00:00.000Z";
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut at = 0;
    while at < bytes.len() {
        let fits = bytes.get(at..at + shape.len()).is_some_and(|window| {
            window.iter().zip(shape).all(|(byte, want)| match want {
                b'0' => byte.is_ascii_digit(),
                want => byte == want,
            })
        });
        if fits {
            out.push_str("<time>");
            at += shape.len();
        } else {
            let next = text[at..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&text[at..at + next]);
            at += next;
        }
    }
    out
}

/// Reads a full HTTP/1.1 request (head + Content-Length body) from `stream`,
/// returning `(method, uri, headers_lower, body)`.
async fn read_full_http_request(
    stream: &mut (impl AsyncRead + Unpin),
) -> Option<(String, String, BTreeMap<String, String>, String)> {
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head_end, content_len) = loop {
        if let Some(pos) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
            let head_str = String::from_utf8_lossy(&seen[..pos]);
            let length = head_str
                .lines()
                .skip(1)
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            if seen.len() >= pos + 4 + length {
                break (pos, length);
            }
        }
        match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
            Ok(Ok(read)) if read > 0 => seen.extend_from_slice(&chunk[..read]),
            _ => return None,
        }
    };
    let head_bytes = &seen[..head_end];
    let mut lines = head_bytes.split(|b| *b == b'\n');
    let first = String::from_utf8_lossy(lines.next()?.strip_suffix(b"\r").unwrap_or_default());
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let uri = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    for raw_line in lines {
        let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if let Some(colon) = raw_line.iter().position(|b| *b == b':') {
            let key = String::from_utf8_lossy(&raw_line[..colon])
                .trim()
                .to_ascii_lowercase();
            let val: String = raw_line[colon + 1..]
                .trim_ascii()
                .iter()
                .map(|b| char::from(*b))
                .collect();
            headers.insert(key, val);
        }
    }
    let body = String::from_utf8_lossy(&seen[head_end + 4..head_end + 4 + content_len]).to_string();
    Some((method, uri, headers, body))
}

/// A request as the stub servers record it.
fn record(method: &str, uri: &str, headers: &BTreeMap<String, String>, body: &str) -> String {
    let shown: String = ["accept", "content-type", "authorization", "content-length"]
        .iter()
        .filter_map(|name| headers.get(*name).map(|value| format!("{name}: {value}\n")))
        .collect();
    format!("{method} {uri}\n{shown}\n{body}")
}

/// What a stub server answers every request with.
#[derive(Clone)]
struct Answer {
    status: u16,
    content_type: Option<&'static str>,
    body: Vec<u8>,
}

fn answer(status: u16, content_type: Option<&'static str>, body: &[u8]) -> Answer {
    Answer {
        status,
        content_type,
        body: body.to_vec(),
    }
}

/// Builds a `tokio_rustls::TlsAcceptor` from `chain` and `key`.
fn tls_acceptor(
    chain: Vec<CertificateDer<'static>>,
    key: &KeyPair,
) -> Result<tokio_rustls::TlsAcceptor, Box<dyn std::error::Error>> {
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    Ok(tokio_rustls::TlsAcceptor::from(Arc::new(config)))
}

/// An HTTPS server on 127.0.0.1 answering every request with `answer`; its
/// port, what it heard, and its self-signed CA PEM.
async fn api_server(answer: Answer) -> Result<(u16, Heard, String), Box<dyn std::error::Error>> {
    let (cert, key, pem) = self_signed(&["127.0.0.1", "localhost"], "127.0.0.1")?;
    let acceptor = tls_acceptor(vec![cert], &key)?;
    let heard: Heard = Arc::default();
    let port = tcp_server({
        let heard = heard.clone();
        move |socket| {
            let (acceptor, heard, answer) = (acceptor.clone(), heard.clone(), answer.clone());
            async move {
                if let Ok(mut stream) = acceptor.accept(socket).await {
                    if let Some((method, uri, headers, body)) =
                        read_full_http_request(&mut stream).await
                    {
                        heard.lock().push(record(&method, &uri, &headers, &body));
                    }
                    let ct = answer
                        .content_type
                        .map(|ct| format!("Content-Type: {ct}\r\n"))
                        .unwrap_or_default();
                    let head = format!(
                        "HTTP/1.1 {} OK\r\n{ct}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        answer.status,
                        answer.body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&answer.body).await;
                    let _ = stream.shutdown().await;
                }
            }
        }
    })
    .await?;
    Ok((port, heard, pem))
}

/// The payload, the credential (for the API server at `base` with `ca_pem`) and the
/// answer of the step Node ran as `name`.
fn scenario(name: &str, base: &str, ca_pem: &str) -> (Value, Value, Answer) {
    let action = |kind: Value, namespace: &str, workload: &str| json!({"action": "RestartWorkload", "workloadKind": kind, "namespace": namespace, "workloadName": workload});
    let scale = |kind: &str, replicas: Value| json!({"action": "ScaleWorkload", "workloadKind": kind, "namespace": "n", "workloadName": "w", "replicas": replicas});
    let credential =
        json!({"apiServerUrl": format!("{base}/"), "token": "tok-k8s-1", "caCertificate": ca_pem});
    let token =
        |token: Value| json!({"apiServerUrl": base, "token": token, "caCertificate": ca_pem});
    let ok = answer(200, Some("application/json"), br#"{"kind":"Deployment"}"#);
    let restart_nw = action(json!("Deployment"), "n", "w");
    let (payload, credential, answer) = match name {
        "restartDeployment" => (action(json!("Deployment"), "default", "web"), credential, ok),
        "restartDaemonSet" => (action(json!("DaemonSet"), "kube-system", "agent"), credential, answer(201, None, b"")),
        "restartBasePath" => (
            restart_nw,
            json!({"apiServerUrl": format!("{base}/k8s/clusters/c-1/"), "token": "tok-k8s-1", "caCertificate": ca_pem}),
            ok,
        ),
        "scaleDeployment" => (
            json!({"action": "ScaleWorkload", "workloadKind": "Deployment", "namespace": "default", "workloadName": "web", "replicas": 3}),
            credential,
            ok,
        ),
        "scaleStatefulSetZero" => (
            json!({"action": "ScaleWorkload", "workloadKind": "StatefulSet", "namespace": "db", "workloadName": "pg", "replicas": 0}),
            credential,
            ok,
        ),
        "scaleFraction" => (scale("Deployment", json!(2.5)), credential, ok),
        "scaleHuge" => (scale("Deployment", json!(1e21)), credential, ok),
        "scaleNegativeZero" => (scale("Deployment", json!(-0.0)), credential, ok),
        "scaleDaemonSet" => (scale("DaemonSet", json!(2)), credential, ok),
        "scaleDaemonSetNegative" => (scale("DaemonSet", json!(-1)), credential, ok),
        "scaleNoReplicas" => (
            json!({"action": "ScaleWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w"}),
            credential,
            ok,
        ),
        "scaleStringReplicas" => (scale("Deployment", json!("3")), credential, ok),
        "scaleNegative" => (scale("Deployment", json!(-1)), credential, ok),
        "kindPod" => (action(json!("Pod"), "n", "w"), credential, ok),
        "kindMissing" => (json!({"action": "RestartWorkload", "namespace": "n", "workloadName": "w"}), credential, ok),
        "kindLower" => (action(json!("deployment"), "n", "w"), credential, ok),
        "kindNumber" => (action(json!(5), "n", "w"), credential, ok),
        "actionDelete" => (
            json!({"action": "DeleteWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w"}),
            credential,
            ok,
        ),
        "actionMissing" => (json!({"workloadKind": "Deployment", "namespace": "n", "workloadName": "w"}), credential, ok),
        "missingUrl" => (json!({"action": "RestartWorkload", "workloadKind": "Deployment"}), json!({"token": "t"}), ok),
        "missingToken" => (json!({"action": "RestartWorkload", "workloadKind": "Pod"}), json!({"apiServerUrl": base}), ok),
        "tokenZero" => (json!({"action": "RestartWorkload", "workloadKind": "Deployment"}), token(json!(0)), ok),
        "tokenNumber" => (restart_nw, token(json!(123)), ok),
        "forbidden" => (
            action(json!("Deployment"), "default", "web"),
            credential,
            answer(
                403,
                Some("application/json"),
                br#"{"kind":"Status","apiVersion":"v1","status":"Failure","message":"deployments.apps \"web\" is forbidden: User \"system:serviceaccount:x:y\" cannot patch resource","reason":"Forbidden","code":403}"#,
            ),
        ),
        "plain404" => (
            json!({"action": "ScaleWorkload", "workloadKind": "Deployment", "namespace": "default", "workloadName": "web", "replicas": 1}),
            credential,
            answer(404, Some("text/plain"), b"404 page not found"),
        ),
        "emptyMessage" => (restart_nw, credential, answer(409, None, br#"{"message":""}"#)),
        "arrayBody" => (restart_nw, credential, answer(500, None, br#"[{"message":"x"}]"#)),
        "numberMessage" => (restart_nw, credential, answer(422, None, br#"{"message":5}"#)),
        "dupMessage" => (restart_nw, credential, answer(400, None, br#"{"message":"first","message":"second"}"#)),
        "bomBody" => (
            restart_nw,
            credential,
            answer(403, None, "\u{feff}{\"message\":\"with bom\"}".as_bytes()),
        ),
        "textJsonMessage" => (
            restart_nw,
            credential,
            answer(401, Some("text/plain"), br#" {"message":"Unauthorized"} "#),
        ),
        "nullBody" => (restart_nw, credential, answer(502, None, b"null")),
        "status304" => (restart_nw, credential, answer(304, None, b"")),
        "tokenNewline" => (restart_nw, token(json!("tok\n")), ok),
        "tokenLatin1" => (restart_nw, token(json!("t\u{f6}k")), ok),
        "tokenWide" => (restart_nw, token(json!("t\u{20ac}k")), ok),
        _ => (Value::Null, Value::Null, ok),
    };
    (payload, credential, answer)
}

#[tokio::test]
async fn each_action_and_refusal_is_sent_and_answered_as_node_does() -> TestResult {
    let executor = runner(&[])?;
    let mut differences = Vec::new();
    for (name, success, output, error, requests) in NODE_ACTIONS {
        let (port, heard, ca_pem) = api_server(scenario(name, "", "").2).await?;
        let base = format!("https://127.0.0.1:{port}");
        let (payload, credential, _) = scenario(name, &base, &ca_pem);
        let result = executor.execute(&job(payload, credential, 5_000)).await;
        let got = (
            result.success,
            untimed(&result.output),
            result.error_message.as_deref(),
        );
        if got != (*success, output.to_string(), *error) || result.exit_code.is_some() {
            differences.push(format!("{name}: {result:?}"));
        }
        let sent: Vec<String> = heard.lock().clone();
        // A restart reports the moment it sent.
        let reported = result
            .output
            .strip_prefix("Restarted ")
            .and_then(|rest| rest.strip_suffix('.'))
            .and_then(|rest| rest.rsplit(" at ").next());
        if let Some(reported) = reported {
            if !sent
                .first()
                .is_some_and(|request| request.contains(reported))
            {
                differences.push(format!("{name}: sent {sent:?}, reported {reported}"));
            }
        }
        let heard: Vec<String> = sent.iter().map(|request| untimed(request)).collect();
        if heard != *requests {
            differences.push(format!("{name}: {heard:#?}"));
        }
    }
    assert!(differences.is_empty(), "{differences:#?}");
    Ok(())
}

#[tokio::test]
async fn a_step_without_a_timeout_waits_for_its_answer() -> TestResult {
    let (port, _, ca_pem) = api_server(answer(200, None, b"{}")).await?;
    let (payload, credential, _) = scenario(
        "restartDeployment",
        &format!("https://127.0.0.1:{port}"),
        &ca_pem,
    );
    let result = runner(&[])?.execute(&job(payload, credential, 0)).await;
    assert!(result.success, "{result:?}");
    Ok(())
}

/// Accepts connections on 127.0.0.1, handing each to `serve`; its port.
async fn tcp_server<F, Fut>(serve: F) -> Result<u16, Box<dyn std::error::Error>>
where
    F: Fn(TcpStream) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(serve(socket));
        }
    });
    Ok(port)
}

/// Reads a request's head and the body its Content-Length names, at most
/// five seconds; the head's first line.
async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> String {
    let mut seen = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let text = String::from_utf8_lossy(&seen).to_string();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            if body.len() >= length {
                return head.lines().next().unwrap_or_default().to_string();
            }
        }
        match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
            Ok(Ok(read)) if read > 0 => seen.extend_from_slice(&chunk[..read]),
            _ => return String::new(),
        }
    }
}

/// A TLS server that reads each request, writes `reply`, and then holds the
/// connection open or closes it.
async fn replying_server(
    reply: &'static [u8],
    hold: bool,
) -> Result<(u16, String), Box<dyn std::error::Error>> {
    let (cert, key, pem) = self_signed(&["127.0.0.1", "localhost"], "127.0.0.1")?;
    let acceptor = tls_acceptor(vec![cert], &key)?;
    let port = tcp_server(move |socket| {
        let acceptor = acceptor.clone();
        async move {
            if let Ok(mut stream) = acceptor.accept(socket).await {
                read_request(&mut stream).await;
                let _ = stream.write_all(reply).await;
                if hold {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
            }
        }
    })
    .await?;
    Ok((port, pem))
}

#[tokio::test]
async fn a_request_that_fails_is_described_in_nodes_words() -> TestResult {
    let executor = runner(&[])?;
    let restart = json!({"action": "RestartWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w"});
    let silent = tcp_server(|socket| async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        drop(socket);
    })
    .await?;
    let (stall, stall_ca) =
        replying_server(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{", true).await?;
    let (cut, cut_ca) =
        replying_server(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{", false).await?;
    let (cut403, cut403_ca) = replying_server(
        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 100\r\n\r\n{\"message\":\"x\"",
        false,
    )
    .await?;
    let (hang, hang_ca) = replying_server(b"", false).await?;
    let url = |port: u16| format!("https://127.0.0.1:{port}");
    let cases = [
        ("refused", "https://127.0.0.1:9".to_string(), None, 5_000),
        (
            "dns",
            "https://nonexistent.invalid:6443".to_string(),
            None,
            5_000,
        ),
        ("timeout", url(silent), None, 1_000),
        ("stallBody", url(stall), Some(stall_ca), 1_000),
        ("cutBody", url(cut), Some(cut_ca), 5_000),
        ("cutBody403", url(cut403), Some(cut403_ca), 5_000),
        ("hangUp", url(hang), Some(hang_ca), 5_000),
        ("ftpUrl", "ftp://127.0.0.1:9".to_string(), None, 5_000),
    ];
    for (name, api_server_url, ca, timeout) in cases {
        let credential = json!({"apiServerUrl": api_server_url, "token": "t", "caCertificate": ca});
        let result = executor
            .execute(&job(restart.clone(), credential, timeout))
            .await;
        let node = NODE_FAILURES
            .iter()
            .find(|(node_name, _)| *node_name == name)
            .map(|(_, words)| *words);
        assert_eq!(result.error_message.as_deref(), node, "{name}");
        assert!(!result.success && result.output.is_empty(), "{name}");
    }
    // An API server URL that is no URL: a string, and a number.
    for api_server_url in [json!("not a url"), json!(123)] {
        let credential = json!({"apiServerUrl": api_server_url, "token": "t"});
        let result = executor
            .execute(&job(restart.clone(), credential, 5_000))
            .await;
        assert_eq!(result.error_message.as_deref(), Some(NODE_INVALID_URL));
    }
    Ok(())
}

/// An HTTPS server on 127.0.0.1 presenting `chain`, signed with `key`,
/// answering each request with an empty JSON object; its port.
async fn tls_server(
    chain: Vec<CertificateDer<'static>>,
    key: &KeyPair,
) -> Result<u16, Box<dyn std::error::Error>> {
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    tcp_server(move |socket| {
        let acceptor = acceptor.clone();
        async move {
            if let Ok(mut stream) = acceptor.accept(socket).await {
                read_request(&mut stream).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .await;
                let _ = stream.shutdown().await;
            }
        }
    })
    .await
}

/// A self-signed certificate for `names`, named `common_name`.
fn self_signed(
    names: &[&str],
    common_name: &str,
) -> Result<(CertificateDer<'static>, KeyPair, String), rcgen::Error> {
    let mut params = CertificateParams::new(
        names
            .iter()
            .map(|name| (*name).to_string())
            .collect::<Vec<_>>(),
    )?;
    params
        .distinguished_name
        .push(DnType::CommonName, common_name);
    let key = KeyPair::generate()?;
    let certificate = params.self_signed(&key)?;
    Ok((certificate.der().clone(), key, certificate.pem()))
}

fn ca_params(name: &str) -> Result<CertificateParams, rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    Ok(params)
}

#[tokio::test]
async fn the_api_servers_certificate_is_checked_as_node_checks_it() -> TestResult {
    let executor = runner(&[])?;
    // The certificates Node's were made as.
    let (cert, cert_key, cert_pem) = self_signed(&["localhost", "127.0.0.1"], "localhost")?;
    let (other, other_key, other_pem) = self_signed(&["other.test"], "other")?;
    let (multi, multi_key, multi_pem) = self_signed(
        &["other.test", "10.1.2.3", "2001:db8::1", "*.example.org"],
        "multi",
    )?;
    let (cn_only, cn_only_key, cn_only_pem) = self_signed(&[], "localhost")?;
    let (v6, v6_key, v6_pem) = self_signed(&["::1"], "v6")?;
    let root = CertifiedIssuer::self_signed(ca_params("Root A")?, KeyPair::generate()?)?;
    let intermediate =
        CertifiedIssuer::signed_by(ca_params("Inter A")?, KeyPair::generate()?, &root)?;
    let leaf_key = KeyPair::generate()?;
    let leaf = CertificateParams::new(vec!["127.0.0.1".to_string(), "localhost".to_string()])?
        .signed_by(&leaf_key, &intermediate)?;

    let cert_port = tls_server(vec![cert], &cert_key).await?;
    let other_port = tls_server(vec![other], &other_key).await?;
    let multi_port = tls_server(vec![multi], &multi_key).await?;
    let cn_only_port = tls_server(vec![cn_only], &cn_only_key).await?;
    let v6_port = tls_server(vec![v6], &v6_key).await?;
    let chain_port = tls_server(
        vec![leaf.der().clone(), intermediate.der().clone()],
        &leaf_key,
    )
    .await?;
    let leaf_port = tls_server(vec![leaf.der().clone()], &leaf_key).await?;
    let root_pem = root.pem();

    let at = |host: &str, port: u16| format!("https://{host}:{port}");
    let cases: Vec<(&str, String, Option<String>)> = vec![
        ("tlsNoCa", at("127.0.0.1", cert_port), None),
        ("tlsCa", at("127.0.0.1", cert_port), Some(cert_pem.clone())),
        (
            "tlsOtherCa",
            at("127.0.0.1", cert_port),
            Some(other_pem.clone()),
        ),
        (
            "tlsGarbageCa",
            at("127.0.0.1", cert_port),
            Some("garbage".to_string()),
        ),
        (
            "tlsCaFalsy",
            at("127.0.0.1", cert_port),
            Some(String::new()),
        ),
        (
            "tlsCaBoth",
            at("127.0.0.1", cert_port),
            Some(format!("{other_pem}{cert_pem}")),
        ),
        (
            "tlsWrongName",
            at("127.0.0.1", other_port),
            Some(other_pem.clone()),
        ),
        ("chainUnknownRoot", at("127.0.0.1", chain_port), None),
        (
            "chainRootTrusted",
            at("127.0.0.1", chain_port),
            Some(root_pem.clone()),
        ),
        (
            "leafOnlyRootTrusted",
            at("127.0.0.1", leaf_port),
            Some(root_pem.clone()),
        ),
        ("leafOnlyUntrusted", at("127.0.0.1", leaf_port), None),
        (
            "multiByIp",
            at("127.0.0.1", multi_port),
            Some(multi_pem.clone()),
        ),
        (
            "multiByName",
            at("localhost", multi_port),
            Some(multi_pem.clone()),
        ),
        (
            "multiByNameDot",
            at("localhost.", multi_port),
            Some(multi_pem),
        ),
        (
            "cnOnlyByIp",
            at("127.0.0.1", cn_only_port),
            Some(cn_only_pem.clone()),
        ),
        ("v6ByIp", at("127.0.0.1", v6_port), Some(v6_pem)),
        (
            "otherByName",
            at("localhost", other_port),
            Some(other_pem.clone()),
        ),
        ("otherUntrusted", at("localhost", other_port), None),
    ];
    let restart = json!({"action": "RestartWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w"});
    for (name, url, ca) in cases {
        let credential = json!({"apiServerUrl": url, "token": "t", "caCertificate": ca});
        let result = executor
            .execute(&job(restart.clone(), credential, 5_000))
            .await;
        let node = NODE_TLS
            .iter()
            .find(|(node_name, _)| *node_name == name)
            .map(|(_, words)| *words);
        assert_eq!(Some(result.error_message.as_deref()), node, "{name}");
        assert_eq!(result.success, result.error_message.is_none(), "{name}");
    }

    // A certificate that names its host only in its Common Name, as Node took it. And a chain
    // that ends at a trusted intermediate CA, which Node refused ("unable to get issuer
    // certificate"): any certificate the Runner trusts ends one.
    for (url, ca) in [
        (at("localhost", cn_only_port), cn_only_pem),
        (at("127.0.0.1", chain_port), intermediate.pem()),
    ] {
        let credential = json!({"apiServerUrl": url, "token": "t", "caCertificate": ca});
        let result = executor
            .execute(&job(restart.clone(), credential, 5_000))
            .await;
        assert!(result.success, "{result:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_request_goes_through_the_outbound_proxy_as_nodes_does() -> TestResult {
    // HTTPS through a tunnel, the cluster CA checked on the API server
    // inside it.
    let (cert, cert_key, cert_pem) = self_signed(&["kube.example.test"], "kube")?;
    let api_port = tls_server(vec![cert], &cert_key).await?;
    let connects: Heard = Arc::default();
    let tunnel = tcp_server({
        let connects = connects.clone();
        move |mut client| {
            let connects = connects.clone();
            async move {
                let asked = read_request(&mut client).await.replace(" HTTP/1.1", "");
                connects.lock().push(asked);
                if let Ok(mut upstream) = TcpStream::connect(("127.0.0.1", api_port)).await {
                    let _ = client
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await;
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                }
            }
        }
    })
    .await?;
    let executor = runner(&[("HTTPS_PROXY", format!("http://127.0.0.1:{tunnel}"))])?;
    let restart = json!({"action": "RestartWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w"});
    let credential = json!({"apiServerUrl": "https://kube.example.test:6443", "token": "t", "caCertificate": cert_pem});
    let result = executor.execute(&job(restart, credential, 5_000)).await;
    assert!(result.success, "{result:?}");
    assert_eq!(connects.lock().as_slice(), NODE_TUNNEL);

    // A host NO_PROXY names is reached straight, and its silence is the
    // request's timeout.
    connects.lock().clear();
    let silent = tcp_server(|socket| async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        drop(socket);
    })
    .await?;
    let payload = json!({"action": "ScaleWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w", "replicas": 4});
    let executor = runner(&[
        ("HTTPS_PROXY", format!("http://127.0.0.1:{tunnel}")),
        ("NO_PROXY", "127.0.0.1".to_string()),
    ])?;
    let credential = json!({"apiServerUrl": format!("https://127.0.0.1:{silent}"), "token": "t"});
    let result = executor.execute(&job(payload, credential, 500)).await;
    let node = NODE_FAILURES
        .iter()
        .find(|(name, _)| *name == "noProxy")
        .map(|(_, words)| *words);
    assert_eq!(result.error_message.as_deref(), node);
    assert!(connects.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn where_the_runner_departs_from_node_it_refuses() -> TestResult {
    let executor = runner(&[])?;
    // A kind Node takes because every object has it: Node PATCHed a path
    // made of a function's source.
    let (port, heard, ca_pem) = api_server(answer(200, None, b"{}")).await?;
    let base = format!("https://127.0.0.1:{port}");
    let payload = json!({"action": "RestartWorkload", "workloadKind": "constructor", "namespace": "n", "workloadName": "w"});
    let result = executor
        .execute(&job(
            payload,
            json!({"apiServerUrl": &base, "token": "t", "caCertificate": &ca_pem}),
            5_000,
        ))
        .await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("Unsupported workload kind: constructor")
    );
    assert!(heard.lock().is_empty());

    // Plaintext http://, userinfo, query, and fragment in apiServerUrl are refused before dialing.
    for (bad_url, expected) in [
        (format!("http://127.0.0.1:{port}"), "must use https://"),
        (format!("https://user:pass@127.0.0.1:{port}"), "userinfo"),
        (format!("https://127.0.0.1:{port}/?a=b"), "query string"),
        (format!("https://127.0.0.1:{port}/#frag"), "fragment"),
        ("https://169.254.169.254".to_string(), "cloud metadata"),
    ] {
        let payload = json!({"action": "RestartWorkload", "workloadKind": "Deployment", "namespace": "default", "workloadName": "web"});
        let res = executor
            .execute(&job(
                payload,
                json!({"apiServerUrl": bad_url, "token": "t", "caCertificate": &ca_pem}),
                5_000,
            ))
            .await;
        assert!(!res.success, "{bad_url}");
        assert!(
            res.error_message
                .as_deref()
                .is_some_and(|m| m.contains(expected)),
            "{bad_url}: {:?}",
            res.error_message
        );
    }
    assert!(heard.lock().is_empty());

    // Traversal, missing, or non-DNS namespace/workloadName values are refused before dialing.
    for (ns, wl) in [
        ("..", "."),
        ("a b/c", "x?y#z%\u{e9}"),
        ("", ""),
        ("Default", "web"),
        ("default", "../secret"),
        ("default", "Web"),
    ] {
        let payload = json!({"action": "RestartWorkload", "workloadKind": "Deployment", "namespace": ns, "workloadName": wl});
        let res = executor
            .execute(&job(
                payload,
                json!({"apiServerUrl": &base, "token": "t", "caCertificate": &ca_pem}),
                5_000,
            ))
            .await;
        assert!(!res.success, "expected refusal for {ns:?}/{wl:?}");
    }
    assert!(heard.lock().is_empty());

    // A redirect: Node's axios follows it, PATCH and token included; the
    // Runner reports it as the API server's answer.
    for status in [302, 307] {
        let (port, heard, ca_pem) = api_server(answer(status, None, b"")).await?;
        let payload = json!({"action": "ScaleWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w", "replicas": 2});
        let credential = json!({"apiServerUrl": format!("https://127.0.0.1:{port}"), "token": "t", "caCertificate": ca_pem});
        let result = executor.execute(&job(payload, credential, 5_000)).await;
        assert_eq!(
            result.error_message,
            Some(format!("Kubernetes API returned {status}."))
        );
        assert_eq!(heard.lock().len(), 1);
    }
    Ok(())
}

/// What Node's KubernetesExecutor answered for each step run against the
/// stub API server (its success, output and error, a timestamp shown as
/// `<time>`), and the requests the server saw.
const NODE_ACTIONS: &[NodeAction] = &[
    (
        "restartDeployment",
        true,
        r#"Restarted deployment default/web at <time>."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/default/deployments/web
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "restartDaemonSet",
        true,
        r#"Restarted daemonset kube-system/agent at <time>."#,
        None,
        &[
            r#"PATCH /apis/apps/v1/namespaces/kube-system/daemonsets/agent
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#,
        ],
    ),
    (
        "restartBasePath",
        true,
        r#"Restarted deployment n/w at <time>."#,
        None,
        &[
            r#"PATCH /k8s/clusters/c-1/apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#,
        ],
    ),
    (
        "scaleDeployment",
        true,
        r#"Scaled deployment default/web to 3 replica(s)."#,
        None,
        &[
            r#"PATCH /apis/apps/v1/namespaces/default/deployments/web/scale
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 23

{"spec":{"replicas":3}}"#,
        ],
    ),
    (
        "scaleStatefulSetZero",
        true,
        r#"Scaled statefulset db/pg to 0 replica(s)."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/db/statefulsets/pg/scale
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 23

{"spec":{"replicas":0}}"#],
    ),
    (
        "scaleFraction",
        true,
        r#"Scaled deployment n/w to 2.5 replica(s)."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w/scale
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 25

{"spec":{"replicas":2.5}}"#],
    ),
    (
        "scaleHuge",
        true,
        r#"Scaled deployment n/w to 1e+21 replica(s)."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w/scale
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 27

{"spec":{"replicas":1e+21}}"#],
    ),
    (
        "scaleNegativeZero",
        true,
        r#"Scaled deployment n/w to 0 replica(s)."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w/scale
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 23

{"spec":{"replicas":0}}"#],
    ),
    (
        "scaleDaemonSet",
        false,
        r#""#,
        Some(r#"A DaemonSet cannot be scaled — it runs one pod per node. Restart it instead."#),
        &[],
    ),
    (
        "scaleDaemonSetNegative",
        false,
        r#""#,
        Some(r#"Scale action needs a replica count of zero or more."#),
        &[],
    ),
    (
        "scaleNoReplicas",
        false,
        r#""#,
        Some(r#"Scale action needs a replica count of zero or more."#),
        &[],
    ),
    (
        "scaleStringReplicas",
        false,
        r#""#,
        Some(r#"Scale action needs a replica count of zero or more."#),
        &[],
    ),
    (
        "scaleNegative",
        false,
        r#""#,
        Some(r#"Scale action needs a replica count of zero or more."#),
        &[],
    ),
    (
        "kindPod",
        false,
        r#""#,
        Some(r#"Unsupported workload kind: Pod"#),
        &[],
    ),
    (
        "kindMissing",
        false,
        r#""#,
        Some(r#"Unsupported workload kind: "#),
        &[],
    ),
    (
        "kindLower",
        false,
        r#""#,
        Some(r#"Unsupported workload kind: deployment"#),
        &[],
    ),
    (
        "kindNumber",
        false,
        r#""#,
        Some(r#"Unsupported workload kind: 5"#),
        &[],
    ),
    (
        "actionDelete",
        false,
        r#""#,
        Some(r#"Unsupported Kubernetes action: DeleteWorkload"#),
        &[],
    ),
    (
        "actionMissing",
        false,
        r#""#,
        Some(r#"Unsupported Kubernetes action: "#),
        &[],
    ),
    (
        "missingUrl",
        false,
        r#""#,
        Some(r#"Kubernetes credential is missing an API server URL or token."#),
        &[],
    ),
    (
        "missingToken",
        false,
        r#""#,
        Some(r#"Kubernetes credential is missing an API server URL or token."#),
        &[],
    ),
    (
        "tokenZero",
        false,
        r#""#,
        Some(r#"Kubernetes credential is missing an API server URL or token."#),
        &[],
    ),
    (
        "tokenNumber",
        true,
        r#"Restarted deployment n/w at <time>."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer 123
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "forbidden",
        false,
        r#""#,
        Some(
            r#"Kubernetes API 403: deployments.apps "web" is forbidden: User "system:serviceaccount:x:y" cannot patch resource"#,
        ),
        &[r#"PATCH /apis/apps/v1/namespaces/default/deployments/web
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "plain404",
        false,
        r#""#,
        Some(r#"Kubernetes API returned 404."#),
        &[
            r#"PATCH /apis/apps/v1/namespaces/default/deployments/web/scale
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 23

{"spec":{"replicas":1}}"#,
        ],
    ),
    (
        "emptyMessage",
        false,
        r#""#,
        Some(r#"Kubernetes API returned 409."#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "arrayBody",
        false,
        r#""#,
        Some(r#"Kubernetes API returned 500."#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "numberMessage",
        false,
        r#""#,
        Some(r#"Kubernetes API returned 422."#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "dupMessage",
        false,
        r#""#,
        Some(r#"Kubernetes API 400: second"#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "bomBody",
        false,
        r#""#,
        Some(r#"Kubernetes API 403: with bom"#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "textJsonMessage",
        false,
        r#""#,
        Some(r#"Kubernetes API 401: Unauthorized"#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "nullBody",
        false,
        r#""#,
        Some(r#"Kubernetes API returned 502."#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "status304",
        false,
        r#""#,
        Some(r#"Kubernetes API returned 304."#),
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok-k8s-1
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "tokenNewline",
        true,
        r#"Restarted deployment n/w at <time>."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tok
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "tokenLatin1",
        true,
        r#"Restarted deployment n/w at <time>."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tök
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
    (
        "tokenWide",
        true,
        r#"Restarted deployment n/w at <time>."#,
        None,
        &[r#"PATCH /apis/apps/v1/namespaces/n/deployments/w
accept: application/json, text/plain, */*
content-type: application/strategic-merge-patch+json
authorization: Bearer tk
content-length: 107

{"spec":{"template":{"metadata":{"annotations":{"oneuptime.com/restartedAt":"<time>"}}}}}"#],
    ),
];

/// Node's error for a request that got no answer, or a bad one.
const NODE_FAILURES: &[(&str, &str)] = &[
    ("refused", r#"connect ECONNREFUSED 127.0.0.1:9"#),
    ("dns", r#"getaddrinfo ENOTFOUND nonexistent.invalid"#),
    ("timeout", r#"timeout of 1000ms exceeded"#),
    ("stallBody", r#"stream has been aborted"#),
    ("cutBody", r#"stream has been aborted"#),
    ("cutBody403", r#"stream has been aborted"#),
    ("hangUp", r#"socket hang up"#),
    ("ftpUrl", r#"Unsupported protocol ftp:"#),
    ("noProxy", r#"timeout of 500ms exceeded"#),
];

/// Node's answer for each certificate check (null for a success).
const NODE_TLS: &[(&str, Option<&str>)] = &[
    (
        "tlsNoCa",
        Some(
            r#"self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca"#,
        ),
    ),
    ("tlsCa", None),
    (
        "tlsOtherCa",
        Some(
            r#"self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca"#,
        ),
    ),
    (
        "tlsGarbageCa",
        Some(
            r#"self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca"#,
        ),
    ),
    (
        "tlsCaFalsy",
        Some(
            r#"self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca"#,
        ),
    ),
    ("tlsCaBoth", None),
    (
        "tlsWrongName",
        Some(
            r#"Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: "#,
        ),
    ),
    (
        "chainUnknownRoot",
        Some(r#"unable to get local issuer certificate"#),
    ),
    ("chainRootTrusted", None),
    (
        "leafOnlyRootTrusted",
        Some(
            r#"unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca"#,
        ),
    ),
    (
        "leafOnlyUntrusted",
        Some(
            r#"unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca"#,
        ),
    ),
    (
        "multiByIp",
        Some(
            r#"Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: 10.1.2.3, 2001:db8::1"#,
        ),
    ),
    (
        "multiByName",
        Some(
            r#"Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:other.test, IP Address:10.1.2.3, IP Address:2001:DB8:0:0:0:0:0:1, DNS:*.example.org"#,
        ),
    ),
    (
        "multiByNameDot",
        Some(
            r#"Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:other.test, IP Address:10.1.2.3, IP Address:2001:DB8:0:0:0:0:0:1, DNS:*.example.org"#,
        ),
    ),
    (
        "cnOnlyByIp",
        Some(
            r#"Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: "#,
        ),
    ),
    (
        "v6ByIp",
        Some(
            r#"Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: ::1"#,
        ),
    ),
    (
        "otherByName",
        Some(
            r#"Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:other.test"#,
        ),
    ),
    (
        "otherUntrusted",
        Some(
            r#"self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca"#,
        ),
    ),
];

/// What the tunnelling proxy was asked, as Node asked it.
const NODE_TUNNEL: &[&str] = &["CONNECT kube.example.test:6443"];
/// Node's error for each API server URL that is no URL it can send to
/// (`TypeError: Invalid URL` in jest's realm).
const NODE_INVALID_URL: &str = r#"Invalid URL"#;
