//! The certificates the Rust Runner trusts (#14099). Node's Runner ran with
//! `--use-openssl-ca`, so its HTTPS clients trusted OpenSSL's store and the
//! certificates `NODE_EXTRA_CA_CERTS` names. Each of the Runner's clients
//! here meets a server whose certificate a private CA signed: OneUptime, an
//! MCP server, a Kubernetes API server whose credential names no CA, and a
//! JavaScript step's target. Each refuses it, and takes it once the CA is
//! in `NODE_EXTRA_CA_CERTS`.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_http_kit::AllowlistEntry;
use ou_runbook::{
    ClaimedRunnerJob, CodeFixBackendClient, DefaultJsStepEvaluator, RunbookStepType, RunnerConfig,
    RunnerIngestClient, RunnerJobOrigin, RunnerRuntime, RunnerStepExecutor,
};
use ou_sandbox::SandboxRunner;
use parking_lot::Mutex;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_rustls::server::TlsStream;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What Node says of a certificate no CA it trusts signed.
const UNTRUSTED: &str = "unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca";

/// A CA of the test's own, its certificate in a file of its own.
struct PrivateCa {
    dir: TempDir,
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl PrivateCa {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params
            .distinguished_name
            .push(DnType::CommonName, "Private Root");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let issuer = CertifiedIssuer::self_signed(params, KeyPair::generate()?)?;
        let ca = Self {
            dir: TempDir::new()?,
            issuer,
        };
        std::fs::write(ca.file(), ca.issuer.pem())?;
        Ok(ca)
    }

    /// The file holding the CA's certificate.
    fn file(&self) -> PathBuf {
        self.dir.path().join("private-ca.pem")
    }

    /// A Runner's settings: none, or `NODE_EXTRA_CA_CERTS` naming this
    /// CA's file.
    fn env(&self, trusted: bool) -> EnvSource {
        let mut env = EnvSource::new();
        if trusted {
            env.set("NODE_EXTRA_CA_CERTS", self.file().display().to_string());
        }
        env
    }

    /// Serves `app` over HTTPS on 127.0.0.1 with a certificate this CA
    /// signed; its port.
    async fn serve(&self, app: Router) -> Result<u16, Box<dyn std::error::Error>> {
        let key = KeyPair::generate()?;
        let certificate =
            CertificateParams::new(vec!["127.0.0.1".to_string()])?.signed_by(&key, &self.issuer)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate.der().clone()],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )?;
        let tcp = TcpListener::bind("127.0.0.1:0").await?;
        let port = tcp.local_addr()?.port();
        let listener = TlsListener {
            tcp,
            acceptor: TlsAcceptor::from(Arc::new(config)),
        };
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(port)
    }
}

/// Hands axum each connection whose TLS handshake was done.
struct TlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            if let Ok((socket, addr)) = self.tcp.accept().await {
                if let Ok(stream) = self.acceptor.accept(socket).await {
                    return (stream, addr);
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

/// A step's job.
fn job(step_type: RunbookStepType, payload: Value, credential: Option<Value>) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type,
        script: String::new(),
        payload,
        credential,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 10_000,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

/// A Runner started with `env`, whose steps see only `PATH`.
fn runner(env: &EnvSource) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let mut executor = RunnerStepExecutor::new(RunnerConfig::from_env(env)?, "runner-trust-key");
    executor.base_env_override = Some(BTreeMap::from([(
        "PATH".to_string(),
        "/usr/bin:/bin".to_string(),
    )]));
    Ok(executor)
}

#[test]
fn node_extra_ca_certs_is_read_and_warned_of_as_node_did() -> TestResult {
    let missing = "/nonexistent/private-ca.pem";
    let config =
        RunnerConfig::from_env(&EnvSource::from_pairs([("NODE_EXTRA_CA_CERTS", missing)]))?;
    assert_eq!(config.extra_ca_certs, Some(PathBuf::from(missing)));
    assert_eq!(
        config.trust_roots().1.as_deref(),
        Some("Warning: Ignoring extra certs from `/nonexistent/private-ca.pem`, load failed: error:80000002:system library::No such file or directory")
    );
    // Empty, it names nothing: Node warns of nothing.
    let config = RunnerConfig::from_env(&EnvSource::from_pairs([("NODE_EXTRA_CA_CERTS", "")]))?;
    assert_eq!(config.extra_ca_certs, None);
    assert_eq!(config.trust_roots().1, None);
    // A Runner whose file cannot be read starts, as Node's did, trusting
    // OpenSSL's store.
    let env = EnvSource::from_pairs([("NODE_EXTRA_CA_CERTS", missing)]);
    assert_eq!(
        runner(&env)?.config.extra_ca_certs,
        Some(PathBuf::from(missing))
    );
    Ok(())
}

#[tokio::test]
async fn the_runner_reaches_a_oneuptime_whose_certificate_the_extra_ca_signed() -> TestResult {
    let ca = PrivateCa::new()?;
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = Router::new().fallback({
        let heard = heard.clone();
        move |request: Request| {
            let heard = heard.clone();
            async move {
                heard.lock().push(request.uri().path().to_string());
                Json(json!({"capabilities": {
                    "canRunRunbooks": false,
                    "canRunCodeFixTasks": false,
                    "canRunAiCommands": false,
                }}))
            }
        }
    });
    let port = ca.serve(app).await?;
    let temp = TempDir::new()?;
    for (trusted, within) in [(false, 3), (true, 20)] {
        heard.lock().clear();
        let mut env = ca.env(trusted);
        env.set("ONEUPTIME_URL", format!("https://127.0.0.1:{port}"));
        env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
        env.set("ONEUPTIME_RUNNER_KEY", "runner-key-for-trust-tests");
        env.set(
            "PORT",
            std::net::TcpListener::bind("0.0.0.0:0")?
                .local_addr()?
                .port()
                .to_string(),
        );
        env.set("TMPDIR", temp.path().display().to_string());
        let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
        let (stop, stopped) = watch::channel(false);
        let running = tokio::spawn(runtime.run_until(stopped));
        let deadline = Instant::now() + Duration::from_secs(within);
        while heard.lock().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stop.send(true)?;
        tokio::time::timeout(Duration::from_secs(20), running)
            .await
            .map_err(|_| "the Runner did not stop")???;
        let first = heard.lock().first().cloned();
        let expected = trusted.then(|| "/runner-ingest/heartbeat".to_string());
        assert_eq!(first, expected, "trusted: {trusted}");
    }
    Ok(())
}

/// Whoever starts a Runner whose OneUptime has a certificate that nobody trusts here learns that
/// from its log.
#[tokio::test]
async fn a_oneuptime_whose_certificate_is_not_trusted_is_told_of() -> TestResult {
    let port = PrivateCa::new()?.serve(Router::new()).await?;
    let url = format!("https://127.0.0.1:{port}");
    let runner = RunnerIngestClient::new(&url, Uuid::new_v4(), "runner-key-for-trust-tests")?;
    let heartbeat = runner.heartbeat("1.0.0", json!({}), false, None).await;
    let heartbeat = heartbeat.err().ok_or("it was trusted")?;
    let code_fixes = CodeFixBackendClient::new(&url, "agent-1", "key-1")?;
    let alive = code_fixes.alive().await.err().ok_or("it was trusted")?;
    for said in [heartbeat.explanation(), &alive.to_string()] {
        assert!(
            said.ends_with(": unable to verify the first certificate"),
            "{said}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_mcp_server_whose_certificate_the_extra_ca_signed_is_trusted() -> TestResult {
    let ca = PrivateCa::new()?;
    let app = Router::new().fallback(|request: Request| async move {
        let body = axum::body::to_bytes(request.into_body(), 1 << 20)
            .await
            .unwrap_or_default();
        let answer: Response = match String::from_utf8_lossy(&body).contains("\"initialize\"") {
            true => (
                [("content-type", "application/json")],
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"private","version":"1"},"capabilities":{}}}"#,
            )
                .into_response(),
            false => StatusCode::ACCEPTED.into_response(),
        };
        answer
    });
    let port = ca.serve(app).await?;
    let payload = json!({
        "version": 1,
        "requestId": "req-1",
        "serverId": "srv-1",
        "transportMode": "PrivateHttp",
        "operation": "Initialize",
        "timeoutMs": 5000,
        "maxResponseBytes": 65536,
        "http": {"url": format!("https://127.0.0.1:{port}/mcp"), "allowPrivateNetwork": true},
    });
    let job = job(RunbookStepType::McpProxy, payload, None);
    let mut outputs = Vec::new();
    for trusted in [false, true] {
        let mut executor = runner(&ca.env(trusted))?;
        // The test's server is on this machine, which no call reaches in
        // production.
        executor.mcp_egress_allowlist = AllowlistEntry::parse("127.0.0.1").into_iter().collect();
        let result = executor.execute(&job).await;
        let envelope: Value = serde_json::from_str(&result.output)?;
        outputs.push((envelope["ok"].clone(), envelope["error"]["message"].clone()));
    }
    assert_eq!(
        outputs,
        [
            (
                json!(false),
                json!("The server's TLS certificate was not accepted (UNABLE_TO_VERIFY_LEAF_SIGNATURE).")
            ),
            (json!(true), Value::Null),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn an_api_server_whose_certificate_the_extra_ca_signed_is_trusted() -> TestResult {
    let ca = PrivateCa::new()?;
    let port = ca
        .serve(Router::new().fallback(|| async { Json(json!({})) }))
        .await?;
    let restart = json!({"action": "RestartWorkload", "workloadKind": "Deployment", "namespace": "n", "workloadName": "w"});
    // A credential that names no CA: the API server's certificate is
    // checked against what the Runner trusts.
    let credential = json!({"apiServerUrl": format!("https://127.0.0.1:{port}"), "token": "t"});
    let job = job(RunbookStepType::Kubernetes, restart, Some(credential));
    let refused = runner(&ca.env(false))?.execute(&job).await;
    assert_eq!(refused.error_message.as_deref(), Some(UNTRUSTED));
    let taken = runner(&ca.env(true))?.execute(&job).await;
    assert!(
        taken.success && taken.output.starts_with("Restarted deployment n/w at "),
        "{taken:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_javascript_steps_request_trusts_what_the_runner_trusts() -> TestResult {
    let ca = PrivateCa::new()?;
    let port = ca
        .serve(Router::new().fallback(|| async { "tls ok" }))
        .await?;
    let script = format!("return (await axios.get('https://127.0.0.1:{port}/')).data;");
    let mut answers = Vec::new();
    for trusted in [false, true] {
        let executor = runner(&ca.env(trusted))?;
        let evaluator = DefaultJsStepEvaluator::new(executor.trust_roots.clone());
        let mut options = evaluator.options(&json!({}), false, Duration::from_secs(10));
        // A step reaches public addresses only; the test's server is let
        // through.
        options.http_policy.allowlist = AllowlistEntry::parse("127.0.0.1").into_iter().collect();
        let result = SandboxRunner::new().run_code(&script, options).await;
        answers.push((result.script_error, Value::from(result.return_value)));
    }
    assert_eq!(
        answers,
        [
            (Some(UNTRUSTED.to_string()), Value::Null),
            (None, json!("tls ok")),
        ]
    );
    Ok(())
}
