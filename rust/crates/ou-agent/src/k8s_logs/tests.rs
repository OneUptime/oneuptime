//! Tests of the log tailer: its settings, filters and connection here, what it reads of a
//! cluster in `following`.

mod fakes;
mod following;

use super::api::KubernetesApi;
use super::lines::{
    build_k8s_otlp_logs_payload, parse_timestamped_line, BoundedLineSplitter, K8sLogEntry,
    LogSource, K8S_LOG_TAILER_SCOPE,
};
use super::pods::{parse_pod, K8sContainer, K8sOwnerReference, K8sPodSummary, Run, Runs};
use super::*;
use crate::config::{AgentRuntimeConfig, CollectorKind};
use crate::framework::build_http_client;
use crate::health::HealthState;
use crate::otlp::{OtlpExporter, OtlpExporterConfig};
use crate::severity::{derive_severity, LogStreamKind};
use crate::test_support::joined;
use axum::Router;
use serde_json::json;
use std::fs;
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Serves `app` on an ephemeral loopback port for the rest of the test.
async fn serve(app: Router) -> Result<SocketAddr, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(addr)
}

fn collector_ctx(
    env: EnvSource,
    otlp: OtlpExporterConfig,
) -> Result<CollectorContext, Box<dyn std::error::Error>> {
    let env = Arc::new(env);
    Ok(CollectorContext {
        config: Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sLogs],
            &env,
        )?),
        env,
        otlp: Arc::new(OtlpExporter::new(otlp)?),
        health: Arc::new(HealthState::new("test")),
        http: build_http_client(None, Duration::from_secs(5), true)?,
    })
}

/// The collector context of a tailer with these settings; nobody takes what it sends.
fn ctx_with(env: &[(&str, &str)]) -> Result<CollectorContext, Box<dyn std::error::Error>> {
    let mut pairs = vec![
        ("ONEUPTIME_URL", "http://127.0.0.1:1"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "c"),
    ];
    pairs.extend_from_slice(env);
    collector_ctx(
        EnvSource::from_pairs(pairs),
        OtlpExporterConfig::new("http://127.0.0.1:1", "k"),
    )
}

fn log_entry(body: &str, source: LogSource) -> K8sLogEntry {
    K8sLogEntry {
        source: Arc::new(source),
        timestamp_nanos: 1,
        body: body.to_string(),
        severity: derive_severity(body, LogStreamKind::Stdout),
    }
}

#[test]
fn service_names_skip_owners_without_identity_and_empty_labels() {
    let owner = |kind: &str, name: &str| K8sOwnerReference {
        kind: kind.to_string(),
        name: name.to_string(),
    };
    let mut pod = K8sPodSummary {
        pod_name: "pod-x".to_string(),
        labels: BTreeMap::from([
            ("app.kubernetes.io/name".to_string(), String::new()),
            ("app".to_string(), "checkout".to_string()),
        ]),
        owner_references: vec![owner("ReplicaSet", "batch-runner")],
        ..K8sPodSummary::default()
    };
    // Only a pod-template-hash suffix is stripped from a ReplicaSet name.
    assert_eq!(derive_service_name(&pod), "batch-runner");
    // A nameless ReplicaSet and a Node owner say nothing; a nameless Job means the pod.
    pod.owner_references = vec![
        owner("ReplicaSet", ""),
        owner("Node", "n1"),
        owner("Job", ""),
    ];
    assert_eq!(derive_service_name(&pod), "pod-x");
    // An empty app.kubernetes.io/name label falls through to `app`, as in the TS tailer.
    pod.owner_references = vec![owner("Node", "n1")];
    assert_eq!(derive_service_name(&pod), "checkout");
}

#[test]
fn lines_without_a_time_that_can_be_told_have_none() {
    assert_eq!(
        parse_timestamped_line("1970-01-01T00:00:01.000000002Z a line"),
        Some((1_000_000_002, "a line"))
    );
    // Past 2262 a nanosecond count no longer fits an i64.
    assert_eq!(parse_timestamped_line("2300-01-01T00:00:00Z late"), None);
    assert_eq!(parse_timestamped_line("not-a-time but spaced"), None);
    assert_eq!(parse_timestamped_line("no-timestamp-line"), None);
    // Pre-epoch stamps clamp to zero instead of going negative.
    assert_eq!(
        parse_timestamped_line("1960-01-01T00:00:00Z old"),
        Some((0, "old"))
    );
}

#[test]
fn line_splitter_skips_blank_lines_and_cuts_on_char_boundaries() {
    let mut splitter = BoundedLineSplitter::with_exact_cap(2);
    // "a\u{e9}" is three bytes; a two-byte cut would split the "\u{e9}", so it backs off.
    assert_eq!(splitter.push_chunk("ab\n\n\r\na\u{e9}\n"), vec!["ab", "a"]);
    assert_eq!(splitter.push_chunk("x\n\r"), vec!["x"]);
    // A lone carriage return left at EOF is not a line.
    assert_eq!(splitter.finish(), None);
    assert_eq!(splitter.finish(), None);
}

#[test]
fn line_splitter_puts_together_what_the_network_cut() {
    let mut splitter = BoundedLineSplitter::with_exact_cap(8);
    assert_eq!(splitter.push_chunk("123456789012345"), vec!["12345678"]);
    assert!(splitter.push_chunk("still-dropped").is_empty());
    assert_eq!(splitter.push_chunk("discard\nnext\npar"), vec!["next"]);
    assert_eq!(splitter.finish().as_deref(), Some("par"));
    // A character, and a line's end, that lie in two chunks.
    assert!(splitter.push_chunk(b"caf\xc3").is_empty());
    assert_eq!(splitter.push_chunk(b"\xa9\r"), Vec::<String>::new());
    assert_eq!(
        splitter.push_chunk("\n12345678\r\n"),
        vec!["caf\u{e9}", "12345678"]
    );
    // A byte that is no text is replaced, not the line left out.
    assert_eq!(splitter.push_chunk(b"a\xffb\n"), vec!["a\u{fffd}b"]);
}

#[test]
fn pods_tell_which_runs_of_their_containers_can_be_read() {
    assert!(parse_pod(&json!({"metadata": {"namespace": "app", "name": "no-uid"}})).is_none());
    let ended =
        |id: &str| json!({"terminated": {"containerID": id, "finishedAt": "2026-01-02T03:04:05Z"}});
    let pod = parse_pod(&json!({
        "metadata": {
            "namespace": "app", "name": "p", "uid": "u",
            "labels": {"team": "core", "replicas": 3},
        },
        "status": {
            "initContainerStatuses": [{"name": "init", "state": ended("a")}],
            "containerStatuses": [
                {"name": "", "started": true},
                {"name": "pulling", "state": {"waiting": {"reason": "ImagePullBackOff"}}},
                {"name": "nulled", "state": {"running": null, "terminated": null}},
                {
                    "name": "again", "containerID": "c", "restartCount": 2,
                    "state": {"running": {}}, "lastState": ended("b"),
                },
                {
                    "name": "crashing", "restartCount": 4,
                    "state": {"waiting": {"reason": "CrashLoopBackOff"}}, "lastState": ended("d"),
                },
            ],
            "ephemeralContainerStatuses": [{"name": "debug", "started": true}],
        },
    }));
    let pod = pod.unwrap_or_default();
    let run = |id: &str, restarts: u64, ended: bool| Run {
        container_id: id.to_string(),
        restarts,
        ended,
        ended_at: ended.then(|| "2026-01-02T03:04:05Z".parse().ok()).flatten(),
    };
    let container = |name: &str, newest: Run, earlier: Option<Run>| K8sContainer {
        name: name.to_string(),
        runs: Runs {
            newest: Some(newest),
            earlier,
        },
    };
    let expected = [
        container("again", run("c", 2, false), Some(run("b", 1, true))),
        // While it waits for its next start, the log is that of the run that ended last.
        container("crashing", run("d", 4, true), None),
        container("init", run("a", 0, true), None),
        container("debug", run("", 0, false), None),
    ];
    assert_eq!(format!("{:?}", pod.containers), format!("{expected:?}"));
    assert_eq!(pod.runs_of("again"), expected[0].runs);
    assert_eq!(pod.runs_of("pulling"), Runs::default());
    assert_eq!(
        pod.labels,
        BTreeMap::from([("team".to_string(), "core".to_string())])
    );
    assert_eq!(pod.node_name, "");
    // One run is the same before and after it ended, with and without an id.
    assert!(run("a", 1, false).is(&run("a", 1, true)));
    assert!(!run("a", 1, false).is(&run("b", 1, false)));
    assert!(run("", 1, false).is(&run("a", 1, true)));
    assert!(!run("", 1, false).is(&run("a", 2, true)));
}

#[test]
fn payloads_put_the_records_of_each_container_under_its_resource() -> TestResult {
    let source = |pod_uid: &str, node_name: &str| LogSource {
        namespace: "app".to_string(),
        pod_name: "api-1".to_string(),
        pod_uid: pod_uid.to_string(),
        container_name: "api".to_string(),
        node_name: node_name.to_string(),
        service_name: "api".to_string(),
        labels: BTreeMap::from([("tier".to_string(), "backend".to_string())]),
    };
    let first = log_entry("[ERROR] boom", source("u1", "n1"));
    let second = K8sLogEntry {
        timestamp_nanos: 2,
        body: "just a word".to_string(),
        severity: derive_severity("just a word", LogStreamKind::Stdout),
        ..first.clone()
    };
    // Another pod of the same name, not scheduled yet.
    let other = log_entry("INFO up", source("u2", ""));
    let labels = BTreeMap::from([("env".to_string(), "prod".to_string())]);
    let payload = build_k8s_otlp_logs_payload("prod-eks", &labels, vec![first, other, second]);
    let text = |key: &str, value: &str| json!({"key": key, "value": {"stringValue": value}});
    let mut attributes = vec![
        text("k8s.cluster.name", "prod-eks"),
        text("k8s.namespace.name", "app"),
        text("k8s.pod.name", "api-1"),
        text("k8s.pod.uid", "u1"),
        text("k8s.container.name", "api"),
        text("service.name", "api"),
        text("k8s.node.name", "n1"),
        text("k8s.pod.label.tier", "backend"),
        text("oneuptime.label.env", "prod"),
    ];
    let resources = payload["resourceLogs"].as_array().ok_or("resourceLogs")?;
    assert_eq!(resources.len(), 2);
    assert_eq!(resources[0]["resource"]["attributes"], json!(attributes));
    assert_eq!(
        resources[0]["scopeLogs"],
        json!([{
            "scope": {"name": K8S_LOG_TAILER_SCOPE},
            "logRecords": [
                {
                    "timeUnixNano": "1",
                    "observedTimeUnixNano": "1",
                    "severityNumber": 17,
                    "severityText": "ERROR",
                    "body": {"stringValue": "[ERROR] boom"},
                    "attributes": [text("log.iostream", "stdout")],
                },
                {
                    "timeUnixNano": "2",
                    "observedTimeUnixNano": "2",
                    "severityNumber": 9,
                    "severityText": "INFO",
                    "body": {"stringValue": "just a word"},
                    "attributes": [
                        text("log.iostream", "stdout"),
                        {"key": "oneuptime.severity.inferred", "value": {"boolValue": true}},
                    ],
                },
            ],
        }])
    );
    // The name of a node is left out while there is none.
    attributes[3] = text("k8s.pod.uid", "u2");
    attributes.remove(6);
    assert_eq!(resources[1]["resource"]["attributes"], json!(attributes));
    Ok(())
}

#[tokio::test]
async fn pod_lists_that_fail_are_errors_not_an_empty_cluster() -> TestResult {
    let forbidden = json!({"kind": "Status", "code": 403, "message": "pods is forbidden"});
    let app = Router::new().fallback(move |uri: axum::http::Uri| async move {
        if uri.path().starts_with("/denied") {
            (axum::http::StatusCode::FORBIDDEN, forbidden.to_string())
        } else {
            (axum::http::StatusCode::OK, "not json".to_string())
        }
    });
    let base = format!("http://{}", serve(app).await?);
    for (base, expected) in [
        (
            format!("{base}/denied"),
            "k8s list pods failed: HTTP 403 Forbidden: pods is forbidden",
        ),
        (format!("{base}/garbage"), "k8s pods json failed: "),
        ("http://127.0.0.1:1".to_string(), "k8s list pods failed: "),
    ] {
        let api = KubernetesApi::new(base.clone(), "/nowhere", "/nowhere".to_string())?;
        let error = api
            .pods("")
            .await
            .err()
            .ok_or("expected the list to fail")?;
        assert!(error.message.starts_with(expected), "{base}: {error}");
    }
    Ok(())
}

#[tokio::test]
async fn collector_rereads_a_rotated_service_account_token() -> TestResult {
    let dir = tempfile::tempdir()?;
    let token_path = dir.path().join("token");
    fs::write(&token_path, "tok-1\n")?;
    let (seen, mut asked) = mpsc::unbounded_channel();
    let rotate_path = token_path.clone();
    let app = Router::new().fallback(move |headers: axum::http::HeaderMap| {
        // Swap the token the way the kubelet does: write aside, then rename.
        let staged = rotate_path.with_extension("new");
        let _ = fs::write(&staged, "tok-2\n").and_then(|()| fs::rename(&staged, &rotate_path));
        let _ = seen.send(headers.get("authorization").cloned());
        async { axum::Json(json!({"items": []})) }
    });
    let base = format!("http://{}", serve(app).await?);
    let ctx = ctx_with(&[
        ("KUBERNETES_API_URL", base.as_str()),
        ("KUBERNETES_TOKEN_PATH", &token_path.to_string_lossy()),
    ])?;
    let (stop, stopped) = watch::channel(false);
    let tailer = tokio::spawn(async move { K8sLogsCollector::new().run(ctx, stopped).await });
    for expected in ["Bearer tok-1", "Bearer tok-2"] {
        let token = tokio::time::timeout(Duration::from_secs(30), asked.recv()).await?;
        assert_eq!(token.flatten().ok_or("no token")?, expected);
    }
    stop.send(true)?;
    Ok(joined(tailer).await??)
}

/// Runs `openssl` in `dir`, failing the test with its stderr if it fails.
fn openssl(dir: &Path, args: &[&str]) -> TestResult {
    let out = std::process::Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .output()?;
    assert!(
        out.status.success(),
        "openssl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

/// Writes a CA certificate and key (`<name>.crt`, `<name>.key`) into `dir`.
fn make_ca(dir: &Path, name: &str) -> TestResult {
    let subject = format!("/CN={name}");
    let (key, crt) = (format!("{name}.key"), format!("{name}.crt"));
    openssl(
        dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-days",
            "1",
            "-subj",
            &subject,
            "-keyout",
            &key,
            "-out",
            &crt,
        ],
    )
}

/// A Kubernetes API on 127.0.0.1 over TLS, whose certificate the CA `signer` (made by
/// `make_ca` in `dir`) issued. It answers a list with no pods and leaves a watch open. The
/// task returns the `Authorization` header of the watch, or `None` once a client refused the
/// handshake.
async fn tls_kubernetes_api(
    dir: &Path,
    signer: &str,
) -> Result<
    (
        String,
        tokio::task::JoinHandle<std::io::Result<Option<String>>>,
    ),
    Box<dyn std::error::Error>,
> {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};

    fs::write(
        dir.join("api.ext"),
        "subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n",
    )?;
    openssl(
        dir,
        &[
            "req",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-subj",
            "/CN=kubernetes",
            "-keyout",
            "api.key",
            "-out",
            "api.csr",
        ],
    )?;
    let (ca_crt, ca_key) = (format!("{signer}.crt"), format!("{signer}.key"));
    openssl(
        dir,
        &[
            "x509",
            "-req",
            "-in",
            "api.csr",
            "-CA",
            &ca_crt,
            "-CAkey",
            &ca_key,
            "-CAcreateserial",
            "-days",
            "1",
            "-extfile",
            "api.ext",
            "-out",
            "api.crt",
        ],
    )?;
    let certificate = CertificateDer::from_pem_file(dir.join("api.crt"))?;
    let key = PrivateKeyDer::from_pem_file(dir.join("api.key"))?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("https://{}", listener.local_addr()?);
    let api = tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await?;
            let Ok(tls) = acceptor.accept(tcp).await else {
                return Ok(None);
            };
            let mut conn = tokio::io::BufReader::new(tls);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") && conn.read_line(&mut head).await? > 0 {}
            if head.contains("watch=1") {
                return Ok(head.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("authorization")
                        .then(|| value.trim().to_string())
                }));
            }
            let no_pods = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                content-length: 12\r\nconnection: close\r\n\r\n{\"items\":[]}";
            conn.get_mut().write_all(no_pods.as_bytes()).await?;
            conn.get_mut().shutdown().await?;
        }
    });
    Ok((base, api))
}

/// Runs the tailer against the Kubernetes API at `api_base` with the cluster CA at `ca_path`
/// until `api` has seen what it waits for, then stops it. Returns that, and the error the
/// tailer told before it.
async fn ask_kubernetes_api(
    api_base: &str,
    api: tokio::task::JoinHandle<std::io::Result<Option<String>>>,
    ca_path: &Path,
    token_path: &Path,
) -> Result<(Option<String>, Option<String>), Box<dyn std::error::Error>> {
    let ctx = ctx_with(&[
        ("KUBERNETES_API_URL", api_base),
        ("KUBERNETES_CA_PATH", &ca_path.to_string_lossy()),
        ("KUBERNETES_TOKEN_PATH", &token_path.to_string_lossy()),
    ])?;
    let health = ctx.health.clone();
    let (stop, stopped) = watch::channel(false);
    let tailer = tokio::spawn(async move { K8sLogsCollector::new().run(ctx, stopped).await });
    let seen = tokio::time::timeout(Duration::from_secs(30), api).await???;
    if seen.is_none() {
        fakes::eventually("the refused API server is told", || {
            health.snapshot().last_export_error.is_some()
        })
        .await?;
    }
    let error = health.snapshot().last_export_error;
    stop.send(true)?;
    joined(tailer).await??;
    Ok((seen, error))
}

#[tokio::test]
async fn collector_trusts_an_api_server_the_cluster_ca_signed() -> TestResult {
    let dir = tempfile::tempdir()?;
    make_ca(dir.path(), "cluster-ca")?;
    let (base, api) = tls_kubernetes_api(dir.path(), "cluster-ca").await?;
    let token = dir.path().join("token");
    fs::write(&token, "sa-token\n")?;

    let ca = dir.path().join("cluster-ca.crt");
    let (authorization, _) = ask_kubernetes_api(&base, api, &ca, &token).await?;

    assert_eq!(authorization.as_deref(), Some("Bearer sa-token"));
    Ok(())
}

#[tokio::test]
async fn collector_never_sends_its_token_to_an_api_server_the_cluster_ca_did_not_sign() -> TestResult
{
    let dir = tempfile::tempdir()?;
    make_ca(dir.path(), "cluster-ca")?;
    make_ca(dir.path(), "impostor-ca")?;
    let (base, api) = tls_kubernetes_api(dir.path(), "impostor-ca").await?;
    let token = dir.path().join("token");
    fs::write(&token, "sa-token\n")?;

    let ca = dir.path().join("cluster-ca.crt");
    let (authorization, error) = ask_kubernetes_api(&base, api, &ca, &token).await?;

    assert_eq!(authorization, None, "the token went to the impostor");
    let error = error.ok_or("the refused API server was not reported")?;
    assert!(error.contains(&format!("{base}/api/v1/pods")), "{error}");
    assert!(error.contains("UNABLE_TO_VERIFY_LEAF_SIGNATURE"), "{error}");
    Ok(())
}

#[tokio::test]
async fn a_cluster_ca_holding_a_broken_certificate_stops_the_collector() -> TestResult {
    // No certificate, and one that was cut off.
    for (body, said) in [
        ("AAAA", "it holds a certificate that cannot be read"),
        ("MIIB*", "it is no PEM file"),
    ] {
        let dir = tempfile::tempdir()?;
        let ca = dir.path().join("ca.crt");
        let pem = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
        fs::write(&ca, pem)?;
        let ctx = ctx_with(&[
            ("KUBERNETES_API_URL", "https://127.0.0.1:1"),
            ("KUBERNETES_CA_PATH", &ca.to_string_lossy()),
        ])?;
        let (_stop, stopped) = watch::channel(false);
        let tailer = K8sLogsCollector::new();
        let ended = tokio::time::timeout(Duration::from_secs(20), tailer.run(ctx, stopped));
        let error = ended
            .await?
            .err()
            .ok_or("the collector started with a broken cluster CA")?;

        // Names the file and says what is wrong with it.
        let error = error.to_string();
        let prefix = format!("HTTP error: cannot use the cluster CA {}: ", ca.display());
        assert!(error.starts_with(&prefix), "{error}");
        assert!(error.contains(said), "{error}");
    }
    Ok(())
}

#[test]
fn the_cluster_ca_and_the_excluded_namespace_have_defaults() -> TestResult {
    let required = [
        ("ONEUPTIME_URL", "http://a"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "c"),
    ];
    let default = K8sLogsConfig::from_env(&EnvSource::from_pairs(required))?;
    assert_eq!(
        default.kubernetes_ca_path,
        "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt"
    );
    // The same for a tailer that is started by hand, which nobody told what to leave out.
    assert_eq!(default.namespace_exclude, ["kube-system"]);
    let custom = K8sLogsConfig::from_env(&EnvSource::from_pairs(
        required
            .into_iter()
            .chain([("KUBERNETES_CA_PATH", "/etc/kubernetes/ca.pem")]),
    ))?;
    assert_eq!(custom.kubernetes_ca_path, "/etc/kubernetes/ca.pem");
    Ok(())
}

#[tokio::test]
async fn collector_speaks_tls_to_an_ipv4_service_host() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port().to_string();
    let ctx = ctx_with(&[
        ("KUBERNETES_SERVICE_HOST", "127.0.0.1"),
        ("KUBERNETES_SERVICE_PORT", &port),
    ])?;
    let health = ctx.health.clone();
    let (stop, stopped) = watch::channel(false);
    let tailer = tokio::spawn(async move { K8sLogsCollector::new().run(ctx, stopped).await });
    let (mut conn, _) = tokio::time::timeout(Duration::from_secs(30), listener.accept()).await??;
    let mut first_byte = [0u8; 1];
    tokio::time::timeout(Duration::from_secs(30), conn.read_exact(&mut first_byte)).await??;
    drop(conn);
    // 0x16 opens a TLS handshake record: the in-cluster URL is https://127.0.0.1:<port>.
    assert_eq!(first_byte[0], 0x16);
    fakes::eventually("the broken connection is told", || {
        health.snapshot().last_export_error.is_some()
    })
    .await?;
    let error = health.snapshot().last_export_error.unwrap_or_default();
    assert!(
        error.contains(&format!("https://127.0.0.1:{port}/api/v1/pods")),
        "{error}"
    );
    stop.send(true)?;
    Ok(joined(tailer).await??)
}

#[test]
fn namespace_glob_opt_out_self_exclusion_and_service_name_work() {
    let nf = NamespaceFilter::new(
        &["prod-*".to_string(), "payments".to_string()],
        &["prod-canary".to_string(), "kube-system".to_string()],
    );
    assert!(nf.is_allowed("prod-api"));
    assert!(nf.is_allowed("payments"));
    assert!(!nf.is_allowed("prod-canary"));
    assert!(!nf.is_allowed("staging"));
    assert!(!nf.is_allowed("kube-system"));
    assert!(format!("{nf:?}").contains("NamespaceFilter"));

    let mut pod = K8sPodSummary {
        namespace: "oneuptime".to_string(),
        pod_name: "checkout-7f9b8c7d6e-abc12".to_string(),
        pod_uid: "uid-1".to_string(),
        node_name: "node-win-1".to_string(),
        labels: BTreeMap::from([
            (
                "app.kubernetes.io/part-of".to_string(),
                "oneuptime".to_string(),
            ),
            ("app".to_string(), "checkout-lbl".to_string()),
        ]),
        annotations: BTreeMap::from([(
            POD_LOGS_OPT_OUT_ANNOTATION.to_string(),
            "false".to_string(),
        )]),
        owner_references: vec![K8sOwnerReference {
            kind: "ReplicaSet".to_string(),
            name: "checkout-7f9b8c7d6e".to_string(),
        }],
        containers: Vec::new(),
    };
    assert!(is_pod_logs_opted_out(&pod));
    assert!(matches_agent_selector(
        &pod,
        "oneuptime",
        "app.kubernetes.io/part-of=oneuptime"
    ));
    assert!(!matches_agent_selector(
        &pod,
        "other-ns",
        "app.kubernetes.io/part-of=oneuptime"
    ));
    assert_eq!(derive_service_name(&pod), "checkout");

    pod.owner_references = vec![K8sOwnerReference {
        kind: "StatefulSet".to_string(),
        name: "postgres".to_string(),
    }];
    assert_eq!(derive_service_name(&pod), "postgres");

    pod.owner_references.clear();
    assert_eq!(derive_service_name(&pod), "checkout-lbl");

    let mut os_filter = NodeOsFilter::new(&["windows".to_string()]);
    assert!(os_filter.is_active());
    assert_eq!(os_filter.lookup("node-win-1"), NodeOsVerdict::Unknown);
    os_filter.record_node_os("node-win-1", "Windows");
    os_filter.record_node_os("node-lin-1", "linux");
    assert_eq!(os_filter.lookup("node-win-1"), NodeOsVerdict::Allowed);
    assert_eq!(os_filter.lookup("node-lin-1"), NodeOsVerdict::Denied);
    assert_eq!(NodeOsFilter::new(&[]).lookup("any"), NodeOsVerdict::Allowed);

    // A selector of label names, and none at all.
    pod.labels = BTreeMap::from([("agent-flag".to_string(), "1".to_string())]);
    assert!(!matches_agent_selector(&pod, "oneuptime", ""));
    assert!(matches_agent_selector(&pod, "oneuptime", "agent-flag"));
    assert!(!matches_agent_selector(&pod, "oneuptime", "missing-flag"));
    assert_eq!(derive_service_name(&pod), "checkout-7f9b8c7d6e-abc12");
}

#[test]
fn settings_are_read_from_the_environment() -> TestResult {
    assert!(K8sLogsConfig::from_env(&EnvSource::new()).is_err());
    assert!(
        K8sLogsConfig::from_env(&EnvSource::from_pairs([("ONEUPTIME_URL", "http://a")])).is_err()
    );
    assert!(K8sLogsConfig::from_env(&EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://a"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
    ]))
    .is_err());

    let full = K8sLogsConfig::from_env(&EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://a/"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "c"),
        ("ONEUPTIME_LABELS", "env=prod,tier=web"),
        ("NAMESPACE_INCLUDE", "app-*"),
        ("NAMESPACE_EXCLUDE", "kube-system,temp-*"),
        ("NODE_OS_INCLUDE", "linux"),
        ("BATCH_MAX_RECORDS", "250"),
        ("BATCH_MAX_MS", "2000"),
        ("LOG_RECOMBINE_ENABLED", "false"),
        ("LOG_RECOMBINE_FLUSH_MS", "3000"),
        ("LOG_RECOMBINE_MAX_BYTES", "524288"),
        ("MIN_SEVERITY", "WARN"),
        ("SINCE_SECONDS_ON_START", "30"),
    ]))?;
    assert_eq!(full.batch_max_records, 250);
    assert_eq!(full.batch_max_ms, 2000);
    assert!(!full.recombine_enabled);
    assert_eq!(full.recombine_flush_ms, 3000);
    assert_eq!(full.min_severity, 13);
    assert_eq!(full.since_seconds_on_start, 30);
    assert_eq!(full.max_line_bytes(), 524_288);
    assert_eq!(K8sLogsCollector::new().name(), "k8s-logs");

    // Regex literal escaping with metacharacters
    let re = compile_namespace_glob("prod.ns+(a)*").ok_or("glob compiles")?;
    assert!(re.is_match("prod.ns+(a)123"));
    assert!(!re.is_match("prodXns+(a)123"));

    // An empty NAMESPACE_EXCLUDE leaves no namespace out, EXPORT_MAX_RETRIES parsed.
    let cfg = K8sLogsConfig::from_env(&EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://127.0.0.1:1"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "c"),
        ("NAMESPACE_EXCLUDE", "   "),
        ("EXPORT_MAX_RETRIES", "2"),
        ("BATCH_MAX_MS", "2500"),
    ]))?;
    assert_eq!(cfg.namespace_exclude, Vec::<String>::new());
    assert_eq!(cfg.export_max_retries, 2);
    assert_eq!(cfg.batch_max_ms, 2500);
    Ok(())
}

#[test]
fn every_pod_is_in_the_share_of_one_tailer() -> TestResult {
    let share = |settings: &[(&str, &str)]| {
        let required = [
            ("ONEUPTIME_URL", "http://a"),
            ("ONEUPTIME_INGESTION_KEY", "k"),
            ("CLUSTER_NAME", "c"),
        ];
        let settings = required.iter().chain(settings).copied();
        K8sLogsConfig::from_env(&EnvSource::from_pairs(settings)).map(|cfg| cfg.share)
    };
    // The same in every version: during an update tailers of two versions share the pods.
    for (uid, reader) in [
        ("0f3c7c1e-5f0b-4b1e-9a53-2f1f6f0d9a01", "2"),
        ("7a1d2c44-8c3e-4a52-b0a7-6c1f4e2b9d02", "1"),
        ("c2b9e6f0-1d7a-4f38-8e64-9b0a3d5c7e03", "2"),
    ] {
        for index in ["0", "1", "2"] {
            let share = share(&[("SHARD_INDEX", index), ("SHARD_COUNT", "3")])?;
            assert_eq!(share.has(uid), index == reader, "{uid}: {index}");
        }
        assert!(share(&[])?.has(uid), "one alone reads all");
    }
    for settings in [
        [("SHARD_INDEX", "2"), ("SHARD_COUNT", "2")],
        [("SHARD_INDEX", "0"), ("SHARD_COUNT", "0")],
        [("SHARD_INDEX", "first"), ("SHARD_COUNT", "2")],
    ] {
        let error = share(&settings).err().ok_or("it started")?.to_string();
        assert!(error.contains("SHARD_INDEX"), "{error}");
    }
    Ok(())
}

#[tokio::test]
async fn collector_needs_an_address_of_the_kubernetes_api() -> TestResult {
    let (stop, stopped) = watch::channel(true);
    let tailer = K8sLogsCollector::new();
    let error = tailer
        .run(ctx_with(&[])?, stopped.clone())
        .await
        .err()
        .ok_or("the collector ran without one")?;
    assert!(error.to_string().contains("KUBERNETES_API_URL"), "{error}");
    // An IPv6 address without brackets is one, and a tailer told to stop stops.
    let ctx = ctx_with(&[
        ("KUBERNETES_SERVICE_HOST", "fd00::1"),
        ("KUBERNETES_SERVICE_PORT", "443"),
    ])?;
    tailer.run(ctx, stopped).await?;
    drop(stop);
    Ok(())
}

#[test]
fn healthz_waits_before_it_calls_a_failure_one() {
    let limit = Duration::from_secs(300);
    let since = |seconds| Instant::now().checked_sub(Duration::from_secs(seconds));
    for (seconds, expected) in [
        (299, None),
        (301, Some("log export has been failing for 301s: HTTP 503")),
    ] {
        let told = since(seconds).and_then(|since| {
            assess_logs_health("log export has been failing", since, limit, "HTTP 503")
        });
        assert_eq!(told.as_deref(), expected);
    }
}

#[test]
fn pauses_grow_up_to_the_longest_one() {
    let pace = Pace::default();
    for (failures, seconds) in [
        (0, 1.0),
        (1, 1.0),
        (2, 2.0),
        (4, 8.0),
        (7, 60.0),
        (900, 60.0),
    ] {
        let pause = pace.pause_after(failures).as_secs_f64();
        assert!(
            (seconds * 0.8..=seconds * 1.2).contains(&pause),
            "{failures} failures: {pause} s"
        );
    }
}

#[tokio::test]
async fn kubernetes_api_does_not_follow_redirects() -> TestResult {
    use axum::http::{header, StatusCode};
    use axum::routing::get;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let sink_hits = Arc::new(AtomicUsize::new(0));
    let sink_hits_c = Arc::clone(&sink_hits);
    let sink = serve(Router::new().route(
        "/stolen",
        get(move || {
            let hits = Arc::clone(&sink_hits_c);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, "{}")
            }
        }),
    ))
    .await?;

    let redirect_to = format!("http://{sink}/stolen");
    let api_addr = serve(Router::new().route(
        "/api/v1/pods",
        get(move || {
            let loc = redirect_to.clone();
            async move { (StatusCode::FOUND, [(header::LOCATION, loc)]) }
        }),
    ))
    .await?;

    let dir = tempfile::tempdir()?;
    let ca_path = dir.path().join("ca.crt");
    let token_path = dir.path().join("token");
    fs::write(&ca_path, "")?;
    fs::write(&token_path, "sa-secret-token")?;

    let api = KubernetesApi::new(
        format!("http://{api_addr}"),
        &ca_path.display().to_string(),
        token_path.display().to_string(),
    )?;
    assert!(api.pods("").await.is_err());
    assert_eq!(sink_hits.load(Ordering::SeqCst), 0);
    Ok(())
}
