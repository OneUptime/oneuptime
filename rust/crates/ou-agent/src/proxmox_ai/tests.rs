//! What the Proxmox VE API is sent for a command, and what the agent prints of its answers,
//! against a cluster of the test's own (Node's `ProxmoxExecutor.test.ts`).

use super::run::{PveRuntime, MAX_RESPONSE_BYTES};
use super::*;
use crate::direct_http::{
    DirectError, DirectFuture, DirectRequest, DirectResponse, DirectTransport, FailureKind, Trust,
};
use crate::resource_ai::{
    evaluate_resource_argv, tokenize_resource_command, MAX_RESOURCE_OUTPUT_BYTES,
};
use crate::test_support::serve_https;
use axum::{Json, Router};
use http::header::{HeaderMap, HeaderValue, CONTENT_TYPE, LOCATION};
use http::{Method, StatusCode, Uri};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::Write;
use std::sync::Arc;
use tokio::net::TcpListener;

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(super) const TOKEN_ID: &str = "monitoring@pam!oneuptime";
pub(super) const TOKEN_SECRET: &str = "0b7f2a1e-5c3d-4e8f-9a6b-1c2d3e4f5a6b";
const AI_TOKEN_ID: &str = "oneuptime-ai@pve!fixes";
const AI_TOKEN_SECRET: &str = "7d1c9e3a-2b4f-4c6d-8e0a-9f1b2c3d4e5f";
/// The settings of a token of the agent's own.
pub(super) const OWN_TOKEN: [(&str, &str); 2] = [
    ("ONEUPTIME_AI_PVE_API_TOKEN_ID", AI_TOKEN_ID),
    ("ONEUPTIME_AI_PVE_API_TOKEN_SECRET", AI_TOKEN_SECRET),
];

/// The task that `START` becomes, and as it stands in a path.
pub(super) const UPID: &str =
    "UPID:pve1:0001A2B3:0C4D5E6F:65A1B2C3:qmstart:101:oneuptime-ai@pve!fixes:";
pub(super) const ENCODED_UPID: &str =
    "UPID%3Apve1%3A0001A2B3%3A0C4D5E6F%3A65A1B2C3%3Aqmstart%3A101%3Aoneuptime-ai%40pve!fixes%3A";
pub(super) const START: &str = "pvesh create /nodes/pve1/qemu/101/status/start";

/// What a node does with one request: how long it takes, and what comes back.
pub(super) type Reply = (Duration, Result<DirectResponse, DirectError>);

/// An answer with this status line and body.
pub(super) fn answer(status: u16, reason: &str, body: &str) -> Reply {
    let response = DirectResponse {
        status,
        reason: reason.to_string(),
        body: body.to_string(),
        ..DirectResponse::default()
    };
    (Duration::ZERO, Ok(response))
}

/// `data`, as the API answers a call that went well.
pub(super) fn data(data: &Value) -> Reply {
    answer(200, "OK", &json!({ "data": data }).to_string())
}

/// A refusal of the API's, whose reason stands in the status line.
pub(super) fn refusal(status: u16, reason: &str) -> Reply {
    answer(status, reason, "{\"data\":null}")
}

/// No answer.
pub(super) fn silence(kind: FailureKind, code: Option<&'static str>, message: &str) -> Reply {
    (Duration::ZERO, Err(DirectError::new(kind, message, code)))
}

/// A redirect to `target`.
pub(super) fn redirect(target: &'static str) -> Reply {
    let response = DirectResponse {
        status: 302,
        reason: "Found".to_string(),
        headers: HeaderMap::from_iter([(LOCATION, HeaderValue::from_static(target))]),
        ..DirectResponse::default()
    };
    (Duration::ZERO, Ok(response))
}

/// A page of a server that is not the API.
pub(super) fn page(body: &str) -> Reply {
    let response = DirectResponse {
        status: 200,
        reason: "OK".to_string(),
        headers: HeaderMap::from_iter([(CONTENT_TYPE, HeaderValue::from_static("text/html"))]),
        body: body.to_string(),
        ..DirectResponse::default()
    };
    (Duration::ZERO, Ok(response))
}

/// The collector's settings, and `more`: an empty one is not set.
pub(super) fn settings(more: &[(&str, &str)]) -> EnvSource {
    let collectors = [
        ("PVE_HOST", "192.168.1.10"),
        ("PVE_API_TOKEN_ID", TOKEN_ID),
        ("PVE_API_TOKEN_SECRET", TOKEN_SECRET),
    ];
    EnvSource::from_pairs(collectors.iter().chain(more).copied())
}

/// `command` as the guard hands it to the executor.
fn guarded(command: &str, timeout_in_ms: u64) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(command)?;
    let policy = evaluate_resource_argv(AiResourceType::ProxmoxCluster, &argv);
    Ok(GuardedCommand {
        resource_type: AiResourceType::ProxmoxCluster,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms,
    })
}

/// A cluster that answers what the test says, and keeps what it was sent.
pub(super) struct FakeCluster {
    pub(super) runtime: PveRuntime,
    seen: Arc<Mutex<Vec<DirectRequest>>>,
}

impl FakeCluster {
    pub(super) fn new(answer: impl Fn(&DirectRequest) -> Reply + Send + Sync + 'static) -> Self {
        let seen: Arc<Mutex<Vec<DirectRequest>>> = Arc::default();
        let log = Arc::clone(&seen);
        let transport: DirectTransport = Arc::new(move |request: DirectRequest| -> DirectFuture {
            let (takes, reply) = answer(&request);
            log.lock().push(request);
            Box::pin(async move {
                tokio::time::sleep(takes).await;
                reply
            })
        });
        let runtime = PveRuntime {
            transport,
            user_agent: "oneuptime-resource-ai-agent/test".to_string(),
            answered_last: Arc::default(),
        };
        Self { runtime, seen }
    }

    pub(super) async fn run(
        &self,
        env: &EnvSource,
        command: &str,
    ) -> Result<ResourceCommandExecutionResult, String> {
        self.run_within(env, command, 30_000).await
    }

    pub(super) async fn run_within(
        &self,
        env: &EnvSource,
        command: &str,
        timeout_in_ms: u64,
    ) -> Result<ResourceCommandExecutionResult, String> {
        let guarded = guarded(command, timeout_in_ms)?;
        Ok(execute_with(env, &guarded, &self.runtime).await)
    }

    pub(super) fn requests(&self) -> Vec<DirectRequest> {
        self.seen.lock().clone()
    }

    /// Each request it was sent, as `GET 192.168.1.10 /api2/json/version`.
    pub(super) fn sent(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|request| format!("{} {} {}", request.method, request.host, request.path))
            .collect()
    }
}

/// What a command came to that went well: its output alone.
pub(super) fn went_well(stdout: &str) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: true,
        exit_code: 0,
        stdout: stdout.to_string(),
        stderr: String::new(),
        truncated: false,
        error: None,
    }
}

/// Neither token's secret is in what the agent says.
pub(super) fn assert_no_secret(said: &impl std::fmt::Debug) {
    let said = format!("{said:?}");
    assert!(!said.contains(TOKEN_SECRET), "{said}");
    assert!(!said.contains(AI_TOKEN_SECRET), "{said}");
}

/// A CA file, as far as its text tells.
pub(super) fn ca_file() -> std::io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(b"-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n")?;
    Ok(file)
}

// ---- What is sent ------------------------------------------------------------------------------

#[tokio::test]
async fn a_read_is_one_get_with_the_token_and_nothing_else_of_the_environment() -> TestResult {
    let api = FakeCluster::new(|_| data(&json!([])));
    let env = settings(&[
        ("HTTPS_PROXY", "http://proxy.example.com:3128"),
        ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "ingestion-key-1"),
    ]);
    let read = api.run(&env, "pvesh get /cluster/status").await?;
    assert_eq!(read, went_well("[]"));
    let requests = api.requests();
    let [sent] = requests.as_slice() else {
        return Err(format!("{:?}", api.sent()).into());
    };
    assert_eq!(sent.method, Method::GET);
    assert!(sent.is_https);
    assert_eq!((sent.host.as_str(), sent.port), ("192.168.1.10", 8006));
    assert_eq!(sent.path, "/api2/json/cluster/status");
    let authorization = format!("PVEAPIToken={TOKEN_ID}={TOKEN_SECRET}");
    assert_eq!(
        sent.headers,
        [
            ("Authorization".to_string(), authorization),
            ("Accept".to_string(), "application/json".to_string()),
            (
                "User-Agent".to_string(),
                "oneuptime-resource-ai-agent/test".to_string()
            ),
        ]
    );
    assert_eq!(sent.body, None);
    assert!(sent.trust == Trust::Anyone);
    assert_eq!(sent.timeout, Duration::from_secs(30));
    assert_eq!(sent.connect_timeout, None);
    assert_eq!(sent.max_response_bytes, MAX_RESPONSE_BYTES);
    Ok(())
}

#[tokio::test]
async fn options_become_the_query_and_the_output_format_stays_with_the_agent() -> TestResult {
    let api = FakeCluster::new(|_| data(&json!([])));
    let env = settings(&[]);
    for command in [
        "pvesh get /nodes/pve1/syslog --since \"2025-01-31 14:05\" --limit 10",
        "pvesh get /nodes/pve1/tasks --errors 1 --limit 20",
        "pvesh get /cluster/resources --type vm --output-format json",
        "pvesh get /nodes/pve1/disks/smart --disk /dev/sda --healthonly 1",
        &format!("pvesh get /nodes/pve1/tasks/{UPID}/status"),
    ] {
        let read = api.run(&env, command).await?;
        assert!(read.success, "{command}: {read:?}");
    }
    let on_the_node = "GET 192.168.1.10 /api2/json";
    assert_eq!(
        api.sent(),
        [
            format!("{on_the_node}/nodes/pve1/syslog?since=2025-01-31%2014%3A05&limit=10"),
            format!("{on_the_node}/nodes/pve1/tasks?errors=1&limit=20"),
            format!("{on_the_node}/cluster/resources?type=vm"),
            format!("{on_the_node}/nodes/pve1/disks/smart?disk=%2Fdev%2Fsda&healthonly=1"),
            format!("{on_the_node}/nodes/pve1/tasks/{ENCODED_UPID}/status"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_change_is_a_post_with_its_options_as_a_form() -> TestResult {
    let api = FakeCluster::new(|_| data(&Value::Null));
    let env = settings(&OWN_TOKEN);
    let started = api.run(&env, &format!("{START} --timeout 30")).await?;
    assert_eq!(started, went_well("null"));
    api.run(&env, "pvesh create /nodes/pve1/qemu/101/status/stop")
        .await?;
    api.run(
        &env,
        "pvesh create /nodes/pve1/lxc/200/migrate --target pve2 --restart 1",
    )
    .await?;
    assert_eq!(
        api.sent(),
        [
            "POST 192.168.1.10 /api2/json/nodes/pve1/qemu/101/status/start",
            "POST 192.168.1.10 /api2/json/nodes/pve1/qemu/101/status/stop",
            "POST 192.168.1.10 /api2/json/nodes/pve1/lxc/200/migrate",
        ]
    );
    let requests = api.requests();
    let bodies: Vec<Option<&str>> = requests.iter().map(|sent| sent.body.as_deref()).collect();
    assert_eq!(
        bodies,
        [Some("timeout=30"), Some(""), Some("target=pve2&restart=1")]
    );
    // The agent's own token signs them, and each says how long its form is.
    let authorization = format!("PVEAPIToken={AI_TOKEN_ID}={AI_TOKEN_SECRET}");
    for (sent, length) in requests.iter().zip(["10", "0", "21"]) {
        for (name, value) in [
            ("Authorization", authorization.as_str()),
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Content-Length", length),
        ] {
            let header = (name.to_string(), value.to_string());
            assert!(sent.headers.contains(&header), "{name} is not {value}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_address_the_time_and_the_ca_file_are_the_ones_that_are_set() -> TestResult {
    let api = FakeCluster::new(|_| data(&json!({})));
    let env = settings(&[("PVE_HOST", "https://[fd00::10]:8443")]);
    api.run_within(&env, "pvesh get /version", 7_500).await?;
    let ca = ca_file()?;
    let path = ca.path().display().to_string();
    // The collector's compose file turns the check off for its exporter.
    let env = settings(&[("PVE_CA_FILE", path.as_str()), ("PVE_VERIFY_SSL", "false")]);
    api.run(&env, "pvesh get /version").await?;
    let env = settings(&[("PVE_VERIFY_SSL", "1")]);
    api.run(&env, "pvesh get /version").await?;
    let requests = api.requests();
    let [by_address, by_ca_file, by_authorities] = requests.as_slice() else {
        return Err(format!("{:?}", api.sent()).into());
    };
    assert_eq!(
        (by_address.host.as_str(), by_address.port),
        ("fd00::10", 8443)
    );
    assert_eq!(by_address.timeout, Duration::from_millis(7_500));
    assert!(
        matches!(&by_ca_file.trust, Trust::Only(pem) if pem.contains("BEGIN CERTIFICATE")),
        "the CA file is not what the API is checked against"
    );
    assert!(by_authorities.trust == Trust::Agent);
    Ok(())
}

#[tokio::test]
async fn a_setting_that_is_wrong_refuses_the_command_before_anything_is_sent() -> TestResult {
    let api = FakeCluster::new(|_| data(&json!({})));
    for (setting, value, said) in [
        ("PVE_HOST", "", "PVE_HOST is not set."),
        (
            "PVE_HOST",
            "http://pve1",
            "is a http:// address, but the Proxmox VE API is served over HTTPS only.",
        ),
        (
            "PVE_API_TOKEN_SECRET",
            "",
            "PVE_API_TOKEN_ID is set but PVE_API_TOKEN_SECRET is not.",
        ),
        (
            "PVE_API_TOKEN_ID",
            "root@pam",
            "PVE_API_TOKEN_ID is not a Proxmox VE API token id.",
        ),
        (
            "PVE_PORT",
            "eighty",
            "PVE_PORT=\"eighty\" is not a port (1-65535).",
        ),
    ] {
        let env = settings(&[(setting, value)]);
        let refused = api.run(&env, "pvesh get /version").await?;
        let error = refused.error.clone().unwrap_or_default();
        assert_eq!(refused, never_ran(error.clone()), "{setting}={value}");
        assert!(
            error.starts_with("Refused by the Proxmox AI agent: "),
            "{error}"
        );
        assert!(error.contains(said), "{error}");
        // The loop asks for the same before it says that a command begins.
        let command = guarded("pvesh get /version", 30_000)?;
        assert_eq!(prepare_refusal(&env, &command), Some(error));
    }
    let nowhere = settings(&[("PVE_CA_FILE", "/nonexistent/pve-root-ca.pem")]);
    let unread = api.run(&nowhere, "pvesh get /version").await?;
    assert_eq!(unread, never_ran("Could not read PVE_CA_FILE=\"/nonexistent/pve-root-ca.pem\" (ENOENT). Mount the cluster's CA certificate (/etc/pve/pve-root-ca.pem on any node) into the agent and point PVE_CA_FILE at it, or unset PVE_CA_FILE.".to_string()));
    assert_eq!(api.sent(), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_command_is_only_ever_sent_as_the_tier_it_was_let_through_with() -> TestResult {
    let api = FakeCluster::new(|_| data(&Value::Null));
    let env = settings(&[]);
    let mut change = guarded(START, 30_000)?;
    change.tier = ResourceCommandTier::Read;
    let refused = execute_with(&env, &change, &api.runtime).await;
    assert_eq!(refused, never_ran(format!("Refused by the Proxmox AI agent: its command policy reads \"{START}\" as Read but it would be an HTTP POST, so it does not run. Run the agent image version that matches your OneUptime server.")));
    let mut denied = guarded("pvesh get /version", 30_000)?;
    denied.argv = tokenize_resource_command("pvesh delete /nodes/pve1/qemu/101")?;
    let refused = execute_with(&env, &denied, &api.runtime).await;
    let error = refused.error.unwrap_or_default();
    assert!(
        error.starts_with("Refused by the Proxmox AI agent: its pvesh translation refuses "),
        "{error}"
    );
    assert_eq!(api.sent(), Vec::<String>::new());
    Ok(())
}

// ---- What is printed ---------------------------------------------------------------------------

/// Two guests, in the order the API names their fields.
const RESOURCES: &str = r#"[{"id":"qemu/101","type":"qemu","node":"pve1","vmid":101,"name":"web-1","status":"running","maxmem":4294967296},{"id":"lxc/200","type":"lxc","node":"pve2","vmid":200,"name":"dns","status":"stopped","tags":["infra","dns"]}]"#;

#[tokio::test]
async fn an_answer_is_printed_without_its_envelope_in_the_format_asked_for() -> TestResult {
    let api = FakeCluster::new(|request| {
        if request.path == "/api2/json/version" {
            let version = r#"{"data":{"version":"8.2.4","release":"8.2","repoid":"faa83925"}}"#;
            answer(200, "OK", version)
        } else {
            answer(200, "OK", &format!("{{\"data\":{RESOURCES}}}"))
        }
    });
    let env = settings(&[]);
    let resources = "pvesh get /cluster/resources --output-format";
    for (command, printed) in [
        (
            "pvesh get /version".to_string(),
            "{\n  \"version\": \"8.2.4\",\n  \"release\": \"8.2\",\n  \"repoid\": \"faa83925\"\n}"
                .to_string(),
        ),
        (format!("{resources} json"), RESOURCES.to_string()),
        (
            format!("{resources} text"),
            [
                "id        type  node  vmid  name   status   maxmem      tags",
                "qemu/101  qemu  pve1  101   web-1  running  4294967296",
                "lxc/200   lxc   pve2  200   dns    stopped              [\"infra\",\"dns\"]",
            ]
            .join("\n"),
        ),
    ] {
        assert_eq!(api.run(&env, &command).await?, went_well(&printed));
    }
    Ok(())
}

#[tokio::test]
async fn a_guests_password_is_masked_in_every_format() -> TestResult {
    let api = FakeCluster::new(|request| {
        if request.path.ends_with("/pending") {
            data(&json!([
                { "key": "cipassword", "value": "old-secret", "pending": "new-secret" },
                { "key": "cores", "value": 2, "pending": 4 },
            ]))
        } else {
            data(&json!({
                "cipassword": "hunter2",
                "sshkeys": "ssh-ed25519%20AAAAC3NzaC1lZDI1NTE5AAAAIPp",
                "name": "web-1",
            }))
        }
    });
    let env = settings(&[]);
    for format in ["json-pretty", "json", "text"] {
        for (read, still_said) in [("config", "web-1"), ("pending", "cores")] {
            let command = format!("pvesh get /nodes/pve1/qemu/101/{read} --output-format {format}");
            let printed = api.run(&env, &command).await?;
            assert!(printed.success, "{command}: {printed:?}");
            assert!(
                printed.stdout.contains(still_said),
                "{command}: {printed:?}"
            );
            for secret in ["hunter2", "old-secret", "new-secret", "AAAAC3Nza"] {
                assert!(!printed.stdout.contains(secret), "{command}: {printed:?}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_object_as_text_is_its_fields_in_order_with_secrets_masked() -> TestResult {
    let api = FakeCluster::new(|_| {
        data(&json!({
            "name": "web-1",
            "cipassword": "hunter2",
            "cores": 4,
            "net0": "virtio=BC:24:11:00:00:01,bridge=vmbr0",
            "description": "line one\nline two",
        }))
    });
    let command = "pvesh get /nodes/pve1/qemu/101/config --output-format text";
    let lines = [
        "cipassword: [redacted]",
        "cores: 4",
        "description: \"line one\\nline two\"",
        "name: web-1",
        "net0: virtio=BC:24:11:00:00:01,bridge=vmbr0",
    ];
    let printed = api.run(&settings(&[]), command).await?;
    assert_eq!(printed, went_well(&lines.join("\n")));
    Ok(())
}

#[tokio::test]
async fn a_long_list_is_printed_up_to_what_oneuptime_keeps() -> TestResult {
    let lines: Vec<Value> = (1..=20_000)
        .map(|n| json!({ "n": n, "t": format!("pve1 pvedaemon[1234]: <root@pam> starting task {n}") }))
        .collect();
    let lines = Value::Array(lines);
    let api = FakeCluster::new(move |_| data(&lines));
    let command = "pvesh get /nodes/pve1/syslog --limit 5000";
    let printed = api.run(&settings(&[]), command).await?;
    assert!(printed.success && printed.truncated, "{:?}", printed.error);
    assert!(printed.stdout.starts_with("[\n  {\n    \"n\": 1,"));
    assert!(printed.stdout.len() <= MAX_RESOURCE_OUTPUT_BYTES + 100);
    Ok(())
}

#[test]
fn what_a_very_long_answer_leaves_out_is_counted() {
    let entry = || JsValue::from(json!({ "t": "x".repeat(MAX_RESOURCE_OUTPUT_BYTES) }));
    let list = JsValue::Array((0..6).map(|_| entry()).collect());
    let shown = shown_answer(&list, Some(ProxmoxOutputFormat::Json));
    let (_, note) = shown.rsplit_once('\n').unwrap_or_default();
    assert_eq!(note, "... [3 more entries not shown: the answer is longer than the agent prints. Ask for less, e.g. with --limit.]");
}

#[tokio::test]
async fn an_answer_that_is_too_long_to_read_is_not_printed_at_all() -> TestResult {
    let api = FakeCluster::new(|_| {
        let cut = DirectResponse {
            status: 200,
            body: "{\"data\":[{\"t\":\"password=hunt".to_string(),
            truncated: true,
            ..DirectResponse::default()
        };
        (Duration::ZERO, Ok(cut))
    });
    let read = api
        .run(&settings(&[]), "pvesh get /nodes/pve1/syslog")
        .await?;
    assert_eq!(read, went_well("[The Proxmox VE API's answer is larger than 4194304 bytes, so the agent does not print it. Ask for less: most lists take --limit, and /cluster/resources takes --type.]"));
    Ok(())
}

// ---- Over HTTPS --------------------------------------------------------------------------------

#[tokio::test]
async fn a_change_is_sent_over_https_and_followed_to_its_end() -> TestResult {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    let api = Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: String| async move {
            let token = format!("PVEAPIToken={TOKEN_ID}={TOKEN_SECRET}");
            if headers
                .get("authorization")
                .and_then(|sent| sent.to_str().ok())
                != Some(token.as_str())
            {
                return (StatusCode::UNAUTHORIZED, Json(json!({ "data": null })));
            }
            log.lock().push(format!("{method} {uri} {body}"));
            let answer = if method == Method::POST {
                json!(UPID)
            } else {
                json!({ "status": "stopped", "exitstatus": "OK" })
            };
            (StatusCode::OK, Json(json!({ "data": answer })))
        },
    );
    let (port, certificate) = serve_https(api).await?;
    let mut ca = tempfile::NamedTempFile::new()?;
    ca.write_all(certificate.as_bytes())?;
    let ca = ca.path().display().to_string();
    let config =
        ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::ProxmoxCluster));
    let change = guarded(&format!("{START} --timeout 30"), 30_000)?;

    // PVE_HOST's node is down, so the other one is asked.
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        listener.local_addr()?.port()
    };
    let env = settings(&[
        ("PVE_HOST", &format!("127.0.0.1:{closed}")),
        (
            "PVE_NODES",
            &format!("[127.0.0.1:{closed},127.0.0.1:{port}]"),
        ),
        ("PVE_CA_FILE", &ca),
    ]);
    let done = execute(&config, &env, &change).await;
    let printed = format!("\"{UPID}\"\n\nTask {UPID} finished: OK");
    assert_eq!(done, went_well(&printed));
    assert_eq!(
        *seen.lock(),
        [
            "POST /api2/json/nodes/pve1/qemu/101/status/start timeout=30".to_string(),
            format!("GET /api2/json/nodes/pve1/tasks/{ENCODED_UPID}/status "),
        ]
    );

    // A certificate that is not the CA file's gets nothing.
    let (_, others) = serve_https(Router::new()).await?;
    std::fs::write(&ca, others)?;
    let refused = execute(&config, &env, &change).await;
    let error = refused.error.clone().unwrap_or_default();
    assert_eq!(refused, never_ran(error.clone()));
    assert!(error.contains("does not chain to PVE_CA_FILE="), "{error}");
    assert_eq!(seen.lock().len(), 2);
    Ok(())
}
