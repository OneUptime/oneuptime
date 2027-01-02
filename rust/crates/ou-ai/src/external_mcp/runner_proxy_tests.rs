//! Unit and mock-store tests covering `external_mcp/runner_proxy.rs`.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_db_pg::{DbError, InteractionProps};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::external_mcp::store::StoredMcpServer;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct MockProxyStore {
    runners: Mutex<VecDeque<Result<Option<McpProxyRunner>, String>>>,
    insert_err: Mutex<Option<String>>,
    inserted_jobs: Mutex<Vec<McpProxyJob>>,
    reads: Mutex<VecDeque<Result<Option<RunnerJobState>, String>>>,
    timeout_outcome: Mutex<Option<Result<Option<RunnerJobState>, String>>>,
    timed_out_reasons: Mutex<Vec<String>>,
}

impl MockProxyStore {
    fn push_runner(&self, r: Result<Option<McpProxyRunner>, String>) {
        self.runners.lock().push_back(r);
    }

    fn push_read(&self, r: Result<Option<RunnerJobState>, String>) {
        self.reads.lock().push_back(r);
    }

    fn set_timeout_result(&self, r: Result<Option<RunnerJobState>, String>) {
        *self.timeout_outcome.lock() = Some(r);
    }
}

#[async_trait]
impl ExternalMcpServerStore for MockProxyStore {
    async fn server_to_test(
        &self,
        _id: Uuid,
        _props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError> {
        Ok(None)
    }

    async fn record_connection(&self, _id: Uuid, _data: Map<String, Value>) -> Result<(), DbError> {
        Ok(())
    }

    async fn find_runner(&self, _id: Uuid) -> Result<Option<McpProxyRunner>, String> {
        let mut q = self.runners.lock();
        if q.len() > 1 {
            q.pop_front().unwrap_or(Ok(None))
        } else {
            q.front().cloned().unwrap_or(Ok(None))
        }
    }

    async fn insert_mcp_proxy_job(&self, job: &McpProxyJob) -> Result<(), String> {
        if let Some(err) = self.insert_err.lock().clone() {
            return Err(err);
        }
        self.inserted_jobs.lock().push(job.clone());
        Ok(())
    }

    async fn read_runner_job(&self, _id: Uuid) -> Result<Option<RunnerJobState>, String> {
        let mut q = self.reads.lock();
        if q.len() > 1 {
            q.pop_front().unwrap_or(Ok(None))
        } else {
            q.front().cloned().unwrap_or(Ok(None))
        }
    }

    async fn time_out_runner_job(
        &self,
        _id: Uuid,
        reason: &str,
    ) -> Result<Option<RunnerJobState>, String> {
        self.timed_out_reasons.lock().push(reason.to_string());
        if let Some(res) = self.timeout_outcome.lock().take() {
            return res;
        }
        Ok(Some(RunnerJobState {
            status: "TimedOut".to_string(),
            output: None,
            error_message: Some(reason.to_string()),
            claim_deadline_at: None,
            lease_expires_at: None,
        }))
    }
}

fn valid_runner(project_id: Uuid) -> McpProxyRunner {
    McpProxyRunner {
        project_id: Some(project_id),
        is_global_runner: false,
        name: Some("prod-runner".to_string()),
        host_info: Some(json!({})),
        can_run_runbooks: Some(true),
    }
}

fn make_client<'a>(
    store: &'a MockProxyStore,
    project_id: Uuid,
    runner_id: String,
    mode: ProxyTransportMode,
) -> ProxyClient<'a> {
    ProxyClient {
        store,
        project_id,
        ai_run_id: None,
        server_id: "srv-1".to_string(),
        server_is_enabled: Some(true),
        url: "http://10.0.0.5:8080/mcp".to_string(),
        config: RunnerProxyConfig {
            runner_id,
            transport_mode: mode,
            target_url: None,
            allow_private_network: Some(true),
            stdio: (mode == ProxyTransportMode::Stdio)
                .then(|| json!({"command": "/usr/local/bin/mcp-server", "args": ["--stdio"]})),
            claim_timeout_ms: Some(10_000.0),
        },
        client_info: ClientInfo {
            name: "oneuptime-ai".to_string(),
            version: "1.0.0".to_string(),
            title: Some("OneUptime AI".to_string()),
        },
        user_agent: "OneUptime/1.0".to_string(),
        secrets: vec![
            "super-secret-token-value".to_string(),
            "abc".to_string(),                      // < 4 chars ignored
            "super-secret-token-value".to_string(), // duplicate deduped
        ],
        connect_timeout_ms: 15_000,
        list_timeout_ms: 15_000,
        handshake: None,
        is_closed: false,
    }
}

/// Store that dynamically echoes the enqueued `requestId` back inside each queued JSON payload.
#[derive(Debug)]
struct DynamicProxyStore {
    runner: McpProxyRunner,
    responses: Mutex<VecDeque<Value>>,
    last_request_id: Mutex<Option<String>>,
    last_payloads: Mutex<Vec<Value>>,
}

impl DynamicProxyStore {
    fn new(project_id: Uuid, responses: Vec<Value>) -> Self {
        Self {
            runner: valid_runner(project_id),
            responses: Mutex::new(VecDeque::from(responses)),
            last_request_id: Mutex::new(None),
            last_payloads: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ExternalMcpServerStore for DynamicProxyStore {
    async fn server_to_test(
        &self,
        _id: Uuid,
        _props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError> {
        Ok(None)
    }

    async fn record_connection(&self, _id: Uuid, _data: Map<String, Value>) -> Result<(), DbError> {
        Ok(())
    }

    async fn find_runner(&self, _id: Uuid) -> Result<Option<McpProxyRunner>, String> {
        Ok(Some(self.runner.clone()))
    }

    async fn insert_mcp_proxy_job(&self, job: &McpProxyJob) -> Result<(), String> {
        let req_id = job
            .payload
            .get("requestId")
            .and_then(Value::as_str)
            .map(str::to_string);
        *self.last_request_id.lock() = req_id;
        self.last_payloads.lock().push(job.payload.clone());
        Ok(())
    }

    async fn read_runner_job(&self, _id: Uuid) -> Result<Option<RunnerJobState>, String> {
        let req_id = self
            .last_request_id
            .lock()
            .clone()
            .unwrap_or_else(|| "missing".to_string());
        let mut resp = self
            .responses
            .lock()
            .pop_front()
            .unwrap_or_else(|| json!({}));
        if let Some(obj) = resp.as_object_mut() {
            if obj.get("requestId").is_none() {
                obj.insert("requestId".to_string(), json!(req_id));
            }
        }
        Ok(Some(RunnerJobState {
            status: "Succeeded".to_string(),
            output: Some(resp.to_string()),
            error_message: None,
            claim_deadline_at: None,
            lease_expires_at: None,
        }))
    }

    async fn time_out_runner_job(
        &self,
        _id: Uuid,
        _reason: &str,
    ) -> Result<Option<RunnerJobState>, String> {
        Ok(None)
    }
}

#[test]
fn covers_stdio_url_config_redaction_and_response_validation_branches() {
    // Clamp helpers with non-finite / negative / out-of-range values.
    assert_eq!(clamp_proxy_timeout_ms(f64::NAN), 30_000);
    assert_eq!(clamp_proxy_timeout_ms(-5.0), 30_000);
    assert_eq!(
        clamp_proxy_timeout_ms(1.0),
        MIN_EXTERNAL_MCP_TOOL_CALL_TIMEOUT_MS as u64
    );
    assert_eq!(clamp_claim_timeout_ms(None), 30_000);
    assert_eq!(clamp_claim_timeout_ms(Some(f64::INFINITY)), 30_000);
    assert_eq!(clamp_claim_timeout_ms(Some(999_999.0)), 300_000);
    assert_eq!(clamp_response_bytes(0.0), MAX_EXTERNAL_MCP_RESPONSE_BYTES);
    assert_eq!(clamp_response_bytes(10.0), 1_024);

    // Blocked metadata hostnames.
    assert!(is_blocked_metadata_hostname(""));
    assert!(is_blocked_metadata_hostname("169.254.1.2"));
    assert!(is_blocked_metadata_hostname("[fd00:ec2::254]"));
    assert!(is_blocked_metadata_hostname(
        "sub.metadata.google.internal."
    ));
    assert!(!is_blocked_metadata_hostname("10.0.0.5"));

    // validate_stdio_command errors & valid paths.
    assert!(validate_stdio_command(None).is_err());
    assert!(validate_stdio_command(Some(&json!("   "))).is_err());
    assert!(validate_stdio_command(Some(&json!("a".repeat(MAX_STDIO_COMMAND_CHARS + 1)))).is_err());
    assert!(validate_stdio_command(Some(&json!("cmd\x07"))).is_err());
    assert!(validate_stdio_command(Some(&json!("cmd;ls"))).is_err());
    assert!(validate_stdio_command(Some(&json!("-flag"))).is_err());
    assert!(validate_stdio_command(Some(&json!("bin/mcp"))).is_err());
    assert!(validate_stdio_command(Some(&json!("/usr/../bin/mcp"))).is_err());
    assert!(validate_stdio_command(Some(&json!("/usr/./bin/mcp"))).is_err());
    assert!(validate_stdio_command(Some(&json!("/usr/bin/"))).is_err());
    assert_eq!(
        validate_stdio_command(Some(&json!(" /usr/bin/mcp-server ")))
            .ok()
            .as_deref(),
        Some("/usr/bin/mcp-server")
    );

    // validate_stdio_spec: non-object, args errors, workingDirectory errors, env errors, and full valid spec.
    assert!(validate_stdio_spec(Some(&json!("bad"))).is_err());
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "args": "not-array"}))).is_err());
    let too_many_args: Vec<Value> = (0..=MAX_STDIO_ARGS)
        .map(|i| json!(format!("a{i}")))
        .collect();
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "args": too_many_args}))).is_err());
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "args": [123]}))).is_err());
    assert!(validate_stdio_spec(Some(
        &json!({"command": "mcp", "args": ["x".repeat(MAX_STDIO_ARG_CHARS + 1)]})
    ))
    .is_err());
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "args": ["a\0b"]}))).is_err());

    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "workingDirectory": 42}))).is_err());
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "workingDirectory": format!("/{}", "a".repeat(MAX_STDIO_WORKDIR_CHARS))}))).is_err());
    assert!(validate_stdio_spec(Some(
        &json!({"command": "mcp", "workingDirectory": "/tmp/\x07"})
    ))
    .is_err());
    assert!(validate_stdio_spec(Some(
        &json!({"command": "mcp", "workingDirectory": "relative/dir"})
    ))
    .is_err());
    assert!(validate_stdio_spec(Some(
        &json!({"command": "mcp", "workingDirectory": "/tmp/../etc"})
    ))
    .is_err());

    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "env": "not-obj"}))).is_err());
    let mut too_many_env = Map::new();
    for i in 0..=MAX_STDIO_ENV_ENTRIES {
        too_many_env.insert(format!("KEY_{i}"), json!("v"));
    }
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "env": too_many_env}))).is_err());
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "env": {"1BAD": "x"}}))).is_err());
    assert!(validate_stdio_spec(Some(
        &json!({"command": "mcp", "env": {"LD_PRELOAD": "/evil.so"}})
    ))
    .is_err());
    assert!(
        validate_stdio_spec(Some(&json!({"command": "mcp", "env": {"PATH": "/tmp"}}))).is_err()
    );
    assert!(validate_stdio_spec(Some(&json!({"command": "mcp", "env": {"OK_KEY": 99}}))).is_err());
    assert!(validate_stdio_spec(Some(
        &json!({"command": "mcp", "env": {"OK_KEY": "x".repeat(MAX_STDIO_ENV_VALUE_CHARS + 1)}})
    ))
    .is_err());
    assert!(
        validate_stdio_spec(Some(&json!({"command": "mcp", "env": {"OK_KEY": "a\0b"}}))).is_err()
    );

    let valid_spec = validate_stdio_spec(Some(&json!({
        "command": "npx",
        "args": ["-y", "mcp-server"],
        "workingDirectory": "",
        "env": {"APP_ENV": "prod"}
    })));
    assert!(valid_spec.is_ok());
    let valid_with_wd = validate_stdio_spec(Some(&json!({
        "command": "/usr/bin/mcp",
        "workingDirectory": " /srv/app "
    })));
    assert_eq!(
        valid_with_wd
            .ok()
            .and_then(|v| v.get("workingDirectory").cloned()),
        Some(json!("/srv/app"))
    );

    // validate_proxy_http_url all rejection branches.
    assert!(validate_proxy_http_url(None).is_err());
    assert!(validate_proxy_http_url(Some(&json!(""))).is_err());
    assert!(validate_proxy_http_url(Some(&json!(format!(
        "http://example.com/{}",
        "a".repeat(MAX_EXTERNAL_MCP_URL_CHARS)
    ))))
    .is_err());
    assert!(validate_proxy_http_url(Some(&json!("http://example.com/\x01"))).is_err());
    assert!(validate_proxy_http_url(Some(&json!("not a url"))).is_err());
    assert!(validate_proxy_http_url(Some(&json!("ftp://10.0.0.1/mcp"))).is_err());
    assert!(validate_proxy_http_url(Some(&json!("http://user:pass@10.0.0.1/mcp"))).is_err());
    assert!(validate_proxy_http_url(Some(&json!("http://metadata.google.internal/"))).is_err());

    // validate_runner_proxy_config + extract_runner_proxy_config + to_value for Stdio & allowPrivateNetwork.
    let runner_id = Uuid::new_v4().to_string();
    assert!(validate_runner_proxy_config(&json!({
        "runnerId": runner_id,
        "transportMode": "PrivateHttp",
        "allowPrivateNetwork": "yes"
    }))
    .is_err());
    let cfg = validate_runner_proxy_config(&json!({
        "runnerId": runner_id,
        "transportMode": "Stdio",
        "targetUrl": "",
        "allowPrivateNetwork": false,
        "stdio": {"command": "mcp"}
    }));
    assert!(cfg.is_ok());
    if let Ok(cfg) = cfg {
        let v = cfg.to_value();
        assert_eq!(v["transportMode"], json!("Stdio"));
        assert_eq!(v["allowPrivateNetwork"], json!(false));
        assert!(v.get("stdio").is_some());
    }
    assert_eq!(
        extract_runner_proxy_config(None),
        ExtractedProxyConfig::None
    );
    assert_eq!(
        extract_runner_proxy_config(Some(&json!({ RUNNER_PROXY_METADATA_KEY: null }))),
        ExtractedProxyConfig::None
    );
    assert!(matches!(
        extract_runner_proxy_config(Some(
            &json!({ RUNNER_PROXY_METADATA_KEY: {"runnerId": "bad"} })
        )),
        ExtractedProxyConfig::Invalid(_)
    ));
    assert!(matches!(
        extract_runner_proxy_config(Some(&json!({
            RUNNER_PROXY_METADATA_KEY: {"runnerId": runner_id, "transportMode": "PrivateHttp"}
        }))),
        ExtractedProxyConfig::Valid(_)
    ));

    // proxy_redact longest-first and truncation.
    let redacted = proxy_redact(
        "leaked super-secret and super-secret-long!",
        &[
            "ab".to_string(),
            "super-secret".to_string(),
            "super-secret-long".to_string(),
            "super-secret".to_string(),
        ],
        25,
    );
    assert!(redacted.contains("[redacted]"));
    assert!(redacted.ends_with('…'));

    // parse_proxy_response missing fields, invalid operation/mode/error, and valid error object.
    let p = |s: &str| parse_proxy_response(s, 64 * 1024);
    assert!(p(r#"{"version":1}"#).is_err());
    assert!(p(r#"{"version":1,"requestId":"r1"}"#).is_err());
    assert!(p(r#"{"version":1,"requestId":"r1","ok":true,"operation":"Bad"}"#).is_err());
    assert!(p(
        r#"{"version":1,"requestId":"r1","ok":true,"operation":"Ping","transportMode":"Bad"}"#
    )
    .is_err());
    assert!(p(r#"{"version":1,"requestId":"r1","ok":false,"operation":"Ping","transportMode":"Stdio","error":"str"}"#).is_err());
    let parsed_err = p(
        r#"{"version":1,"requestId":"r1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp","resolvedHttpTransport":"Sse","error":{"kind":"TimedOut","message":"slow","status":504,"rpcCode":-32000}}"#,
    );
    assert!(parsed_err.is_ok());
    if let Ok(resp) = parsed_err {
        assert_eq!(resp.resolved_http_transport, Some(McpTransport::Sse));
        let err = resp
            .error
            .unwrap_or_else(|| McpError::new(FailureKind::Other, ""));
        assert_eq!(err.kind, FailureKind::TimedOut);
        assert_eq!(err.status, Some(504));
        assert_eq!(err.rpc_code, Some(-32000.0));
    }
    let parsed_streamable = p(
        r#"{"version":1,"requestId":"r2","ok":true,"operation":"Initialize","transportMode":"PrivateHttp","resolvedHttpTransport":"StreamableHttp","error":{}}"#,
    );
    assert!(parsed_streamable.is_ok());
    if let Ok(resp) = parsed_streamable {
        assert_eq!(
            resp.resolved_http_transport,
            Some(McpTransport::StreamableHttp)
        );
        assert_eq!(
            resp.error.as_ref().map(|e| e.message.as_str()),
            Some("MCP proxy call failed.")
        );
    }
}

#[tokio::test]
async fn covers_proxy_client_runner_checks_polling_timeouts_and_terminal_errors() -> TestResult {
    let project_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();

    // 1. assert_tenant_runner error branches: disabled server, bad UUID, store err, missing runner,
    //    global runner, wrong project, k8s agent runner, can_run_runbooks=false.
    let store = MockProxyStore::default();
    let mut client = make_client(
        &store,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    client.server_is_enabled = Some(false);
    assert!(client.assert_tenant_runner().await.is_err());
    client.server_is_enabled = Some(true);

    client.config.runner_id = "not-a-uuid".to_string();
    assert!(client.assert_tenant_runner().await.is_err());
    client.config.runner_id = runner_id.to_string();

    store.push_runner(Err("db down".to_string()));
    assert!(client.assert_tenant_runner().await.is_err());

    let store_missing = MockProxyStore::default();
    store_missing.push_runner(Ok(None));
    let c = make_client(
        &store_missing,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    assert_eq!(
        c.assert_tenant_runner().await.err().map(|e| e.kind),
        Some(FailureKind::Unreachable)
    );

    for (bad_runner, expected_kind) in [
        (
            McpProxyRunner {
                is_global_runner: true,
                ..valid_runner(project_id)
            },
            FailureKind::AddressNotAllowed,
        ),
        (
            McpProxyRunner {
                project_id: Some(Uuid::new_v4()),
                ..valid_runner(project_id)
            },
            FailureKind::AddressNotAllowed,
        ),
        (
            McpProxyRunner {
                name: Some("kubernetes-agent/prod".to_string()),
                ..valid_runner(project_id)
            },
            FailureKind::AddressNotAllowed,
        ),
        (
            McpProxyRunner {
                can_run_runbooks: Some(false),
                ..valid_runner(project_id)
            },
            FailureKind::Unreachable,
        ),
    ] {
        let s = MockProxyStore::default();
        s.push_runner(Ok(Some(bad_runner.clone())));
        let cl = make_client(
            &s,
            project_id,
            runner_id.to_string(),
            ProxyTransportMode::PrivateHttp,
        );
        assert_eq!(
            cl.assert_tenant_runner().await.err().map(|e| e.kind),
            Some(expected_kind)
        );
        // Also cover enqueue() re-check of the same runner rejections!
        let enq_err = cl
            .enqueue(
                runner_id,
                "req-1",
                ProxyOperation::Initialize,
                Map::new(),
                5_000,
                5_000,
            )
            .await;
        assert!(enq_err.is_err());
    }
    let s_none = MockProxyStore::default();
    let cl_none = make_client(
        &s_none,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    assert!(cl_none
        .enqueue(
            runner_id,
            "req-1",
            ProxyOperation::Initialize,
            Map::new(),
            5_000,
            5_000
        )
        .await
        .is_err());

    // 2. build_request: empty server_id fallback, Stdio missing settings error, Stdio ok, bad PrivateHttp url error.
    let s_ok = MockProxyStore::default();
    let mut cl_stdio = make_client(
        &s_ok,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::Stdio,
    );
    cl_stdio.server_id = "  ".to_string();
    let (_rid, payload) = cl_stdio.build_request(
        ProxyOperation::CallTool,
        &JsJson::Object(Vec::new()),
        10_000,
    )?;
    assert_eq!(payload["serverId"], json!("external-mcp-server"));
    // The program is not kept in the job: the Runner is handed it as it picks the job up.
    assert!(payload.get("stdio").is_none());
    cl_stdio.config.stdio = None;
    assert!(cl_stdio
        .build_request(ProxyOperation::Initialize, &JsJson::Null, 10_000)
        .is_err());

    let mut cl_http = make_client(
        &s_ok,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    cl_http.url = "http://169.254.169.254/latest".to_string();
    assert_eq!(
        cl_http
            .build_request(ProxyOperation::Initialize, &JsJson::Null, 10_000)
            .err()
            .map(|e| e.kind),
        Some(FailureKind::AddressNotAllowed)
    );

    // 3. poll_until_terminal: disappeared, Pending past claim_deadline, Running past lease_expires,
    //    timeout job not found!
    let job_id = Uuid::new_v4();
    let s_disappeared = MockProxyStore::default();
    s_disappeared.push_read(Ok(None));
    let cl_d = make_client(
        &s_disappeared,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    assert!(cl_d
        .poll_until_terminal(job_id, 5_000, 5_000)
        .await
        .is_err());

    let s_unclaimed = MockProxyStore::default();
    s_unclaimed.push_read(Ok(Some(RunnerJobState {
        status: "Pending".to_string(),
        output: None,
        error_message: None,
        claim_deadline_at: Some(Utc::now() - Duration::seconds(5)),
        lease_expires_at: None,
    })));
    let cl_u = make_client(
        &s_unclaimed,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    let timed = cl_u.poll_until_terminal(job_id, 5_000, 5_000).await?;
    assert_eq!(timed.status, "TimedOut");
    assert!(s_unclaimed.timed_out_reasons.lock()[0].contains("did not pick up"));

    let s_lease = MockProxyStore::default();
    s_lease.push_read(Ok(Some(RunnerJobState {
        status: "Running".to_string(),
        output: None,
        error_message: None,
        claim_deadline_at: None,
        lease_expires_at: Some(Utc::now() - Duration::seconds(5)),
    })));
    let cl_l = make_client(
        &s_lease,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    let timed_lease = cl_l.poll_until_terminal(job_id, 5_000, 5_000).await?;
    assert_eq!(timed_lease.status, "TimedOut");
    assert!(s_lease.timed_out_reasons.lock()[0].contains("stopped responding"));

    let s_timeout_missing = MockProxyStore::default();
    s_timeout_missing.push_read(Ok(Some(RunnerJobState {
        status: "Claimed".to_string(),
        output: None,
        error_message: None,
        claim_deadline_at: None,
        lease_expires_at: Some(Utc::now() - Duration::seconds(5)),
    })));
    s_timeout_missing.set_timeout_result(Ok(None));
    let cl_tm = make_client(
        &s_timeout_missing,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    assert!(cl_tm
        .poll_until_terminal(job_id, 5_000, 5_000)
        .await
        .is_err());

    // 4. interpret_terminal_job: TimedOut, Cancelled, empty output Failed vs Succeeded,
    //    invalid JSON, size limit TooLarge, mismatched requestId, ok=false error redaction.
    let cl_i = make_client(
        &s_ok,
        project_id,
        runner_id.to_string(),
        ProxyTransportMode::PrivateHttp,
    );
    let mk_job = |status: &str, output: Option<&str>, err: Option<&str>| RunnerJobState {
        status: status.to_string(),
        output: output.map(str::to_string),
        error_message: err.map(str::to_string),
        claim_deadline_at: None,
        lease_expires_at: None,
    };
    let e_to = cl_i
        .interpret_terminal_job(
            &mk_job("TimedOut", None, Some("leak super-secret-token-value")),
            "r1",
        )
        .err();
    assert_eq!(e_to.as_ref().map(|e| e.kind), Some(FailureKind::TimedOut));
    assert!(e_to.is_some_and(|e| e.message.contains("[redacted]")));

    assert_eq!(
        cl_i.interpret_terminal_job(&mk_job("Cancelled", None, None), "r1")
            .err()
            .map(|e| e.kind),
        Some(FailureKind::Other)
    );
    assert_eq!(
        cl_i.interpret_terminal_job(&mk_job("Failed", Some("   "), None), "r1")
            .err()
            .map(|e| e.kind),
        Some(FailureKind::Unreachable)
    );
    assert_eq!(
        cl_i.interpret_terminal_job(&mk_job("Succeeded", Some(""), None), "r1")
            .err()
            .map(|e| e.kind),
        Some(FailureKind::Other)
    );
    assert_eq!(
        cl_i.interpret_terminal_job(&mk_job("Succeeded", Some("not json"), None), "r1")
            .err()
            .map(|e| e.kind),
        Some(FailureKind::NotAnMcpServer)
    );
    let huge = "x".repeat(MAX_EXTERNAL_MCP_RESPONSE_BYTES + 100);
    assert_eq!(
        cl_i.interpret_terminal_job(&mk_job("Succeeded", Some(&huge), None), "r1")
            .err()
            .map(|e| e.kind),
        Some(FailureKind::TooLarge)
    );
    assert!(cl_i
        .interpret_terminal_job(
            &mk_job(
                "Succeeded",
                Some(r#"{"version":1,"requestId":"other","ok":true,"operation":"Ping","transportMode":"PrivateHttp"}"#),
                None,
            ),
            "r1",
        )
        .is_err());
    let fail_resp = cl_i
        .interpret_terminal_job(
            &mk_job(
                "Failed",
                Some(r#"{"version":1,"requestId":"r1","ok":false,"operation":"CallTool","transportMode":"PrivateHttp"}"#),
                Some("runner err super-secret-token-value"),
            ),
            "r1",
        )
        .err();
    assert!(fail_resp.is_some_and(|e| e.message.contains("[redacted]")));

    Ok(())
}

#[tokio::test]
async fn covers_proxy_client_connect_list_tools_pagination_call_tool_and_close() -> TestResult {
    let project_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();

    // 1. Happy path: connect (cached on 2nd call), list_tools across 2 pages with duplicate name, call_tool, close!
    let store = Arc::new(DynamicProxyStore::new(
        project_id,
        vec![
            json!({
                "version": 1,
                "ok": true,
                "operation": "Initialize",
                "transportMode": "PrivateHttp",
                "resolvedHttpTransport": "Sse",
                "result": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "jira-mcp", "title": "Jira", "version": "2.0" },
                    "instructions": "Use carefully"
                }
            }),
            json!({
                "version": 1,
                "ok": true,
                "operation": "ListTools",
                "transportMode": "PrivateHttp",
                "result": {
                    "tools": [
                        { "name": "search_issues", "description": "Search", "inputSchema": {"type": "object"} }
                    ],
                    "nextCursor": "p2"
                }
            }),
            json!({
                "version": 1,
                "ok": true,
                "operation": "ListTools",
                "transportMode": "PrivateHttp",
                "result": {
                    "tools": [
                        { "name": "search_issues", "description": "Dup", "inputSchema": {"type": "object"} },
                        { "name": "get_issue", "description": "Get", "inputSchema": {"type": "object"} }
                    ]
                }
            }),
            json!({
                "version": 1,
                "ok": true,
                "operation": "CallTool",
                "transportMode": "PrivateHttp",
                "result": { "content": [{"type": "text", "text": "issue-1"}] }
            }),
        ],
    ));
    let mut client = ProxyClient {
        store: store.as_ref(),
        project_id,
        ai_run_id: None,
        server_id: "srv-1".to_string(),
        server_is_enabled: Some(true),
        url: "http://10.0.0.5:3000/mcp".to_string(),
        config: RunnerProxyConfig {
            runner_id: runner_id.to_string(),
            transport_mode: ProxyTransportMode::PrivateHttp,
            target_url: None,
            allow_private_network: Some(true),
            stdio: None,
            claim_timeout_ms: Some(10_000.0),
        },
        client_info: ClientInfo {
            name: "oneuptime-ai".to_string(),
            version: "1.0".to_string(),
            title: None,
        },
        user_agent: "OneUptime/1.0".to_string(),
        secrets: Vec::new(),
        connect_timeout_ms: 10_000,
        list_timeout_ms: 10_000,
        handshake: None,
        is_closed: false,
    };

    let hs = client.connect().await?;
    assert_eq!(hs.transport, McpTransport::Sse);
    assert_eq!(hs.server_name.as_deref(), Some("jira-mcp"));
    assert!(hs.offers_tools);
    // Second connect hits cached handshake without enqueueing a job.
    assert_eq!(client.connect().await?, hs);

    let listed = client.list_tools().await?;
    assert!(listed.is_complete);
    assert_eq!(listed.tools.len(), 2);
    assert_eq!(listed.tools[0].name, "search_issues");
    assert_eq!(listed.tools[1].name, "get_issue");

    let called = client
        .call_tool("get_issue", JsJson::Object(Vec::new()), 10_000)
        .await?;
    assert!(matches!(called, JsJson::Object(_)));

    // close() causes connect, list_tools, call_tool to return closed error.
    client.close();
    assert!(client.connect().await.is_err());
    assert!(client.list_tools().await.is_err());
    assert!(client.call_tool("x", JsJson::Null, 5_000).await.is_err());

    // 2. Connect missing protocolVersion -> NotAnMcpServer.
    let store_bad_hs = DynamicProxyStore::new(
        project_id,
        vec![json!({
            "version": 1,
            "ok": true,
            "operation": "Initialize",
            "transportMode": "Stdio",
            "result": {}
        })],
    );
    let mut cl_bad = ProxyClient {
        store: &store_bad_hs,
        project_id,
        ai_run_id: None,
        server_id: "s".to_string(),
        server_is_enabled: Some(true),
        url: String::new(),
        config: RunnerProxyConfig {
            runner_id: runner_id.to_string(),
            transport_mode: ProxyTransportMode::Stdio,
            target_url: None,
            allow_private_network: None,
            stdio: Some(json!({"command": "mcp"})),
            claim_timeout_ms: None,
        },
        client_info: ClientInfo {
            name: "oneuptime-ai".to_string(),
            version: "1.0".to_string(),
            title: None,
        },
        user_agent: String::new(),
        secrets: Vec::new(),
        connect_timeout_ms: 10_000,
        list_timeout_ms: 10_000,
        handshake: None,
        is_closed: false,
    };
    assert_eq!(
        cl_bad.connect().await.err().map(|e| e.kind),
        Some(FailureKind::NotAnMcpServer)
    );

    // 3. Server with offers_tools = false returns empty complete list without ListTools job.
    let store_no_tools = DynamicProxyStore::new(
        project_id,
        vec![json!({
            "version": 1,
            "ok": true,
            "operation": "Initialize",
            "transportMode": "Stdio",
            "result": { "protocolVersion": "2025-11-25", "capabilities": {} }
        })],
    );
    let mut cl_nt = ProxyClient {
        store: &store_no_tools,
        project_id,
        ai_run_id: None,
        server_id: "s".to_string(),
        server_is_enabled: Some(true),
        url: String::new(),
        config: RunnerProxyConfig {
            runner_id: runner_id.to_string(),
            transport_mode: ProxyTransportMode::Stdio,
            target_url: None,
            allow_private_network: None,
            stdio: Some(json!({"command": "mcp"})),
            claim_timeout_ms: None,
        },
        client_info: ClientInfo {
            name: "oneuptime-ai".to_string(),
            version: "1.0".to_string(),
            title: None,
        },
        user_agent: String::new(),
        secrets: Vec::new(),
        connect_timeout_ms: 10_000,
        list_timeout_ms: 10_000,
        handshake: None,
        is_closed: false,
    };
    let empty_list = cl_nt.list_tools().await?;
    assert!(empty_list.is_complete && empty_list.tools.is_empty());

    // 4. ListTools returning JSON_RPC_METHOD_NOT_FOUND treats server as having empty tool list.
    let store_mnf = DynamicProxyStore::new(
        project_id,
        vec![
            json!({
                "version": 1,
                "ok": true,
                "operation": "Initialize",
                "transportMode": "Stdio",
                "result": { "protocolVersion": "2025-11-25" }
            }),
            json!({
                "version": 1,
                "ok": false,
                "operation": "ListTools",
                "transportMode": "Stdio",
                "error": { "kind": "ServerError", "message": "not found", "rpcCode": -32601 }
            }),
        ],
    );
    let mut cl_mnf = ProxyClient {
        store: &store_mnf,
        project_id,
        ai_run_id: None,
        server_id: "s".to_string(),
        server_is_enabled: Some(true),
        url: String::new(),
        config: RunnerProxyConfig {
            runner_id: runner_id.to_string(),
            transport_mode: ProxyTransportMode::Stdio,
            target_url: None,
            allow_private_network: None,
            stdio: Some(json!({"command": "mcp"})),
            claim_timeout_ms: None,
        },
        client_info: ClientInfo {
            name: "oneuptime-ai".to_string(),
            version: "1.0".to_string(),
            title: None,
        },
        user_agent: String::new(),
        secrets: Vec::new(),
        connect_timeout_ms: 10_000,
        list_timeout_ms: 10_000,
        handshake: None,
        is_closed: false,
    };
    let mnf_list = cl_mnf.list_tools().await?;
    assert!(mnf_list.is_complete && mnf_list.tools.is_empty());

    Ok(())
}
