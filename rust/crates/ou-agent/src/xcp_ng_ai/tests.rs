//! The XCP-ng AI agent's executor, against a fake Xen Orchestra that records every request.

mod coverage;

use super::transport::{XoHttpRequest, XoHttpResponse, XoTransportFuture};
use super::*;
use crate::resource_ai::{
    evaluate_resource_argv, GuardedCommand, PrepareGuard, ResourceAiConfig, ResourceCommandJob,
};
use ou_resource_policy::tokenize_resource_command;
use serde_json::json;
use std::io::Write;
use std::sync::atomic::{AtomicI64, Ordering};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const POOL: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const OTHER_POOL: &str = "ffffffff-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const VM: &str = "e8a5b2c1-3d4e-4f5a-8b6c-7d8e9f0a1b2c";
const HOST: &str = "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e";
const OTHER_HOST: &str = "1b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e";
const READ_TOKEN: &str = "read-token-0123456789abcdef";
const WRITE_TOKEN: &str = "write-token-0123456789abcdef";
const READ_ONLY_USER: &str = "8f6c2d1e-reader";

/// One request as the fake saw it: which token it carried, and where it went.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    method: XenOrchestraApiMethod,
    path: String,
    token: String,
    body: Option<String>,
}

/// A fake Xen Orchestra: every request it was sent, and what it answers each with.
struct FakeXo {
    seen: Arc<parking_lot::Mutex<Vec<Seen>>>,
    runtime: XoRuntime,
    clock: Arc<AtomicI64>,
}

impl FakeXo {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    /// What was sent after the read token's check.
    fn sent_after_check(&self) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|seen| !seen.path.contains("/users/"))
            .collect()
    }
}

fn ok(body: serde_json::Value) -> Result<XoHttpResponse, XoTransportError> {
    Ok(XoHttpResponse {
        status_code: 200,
        location: None,
        content_type: Some("application/json".to_string()),
        body: body.to_string(),
        truncated: false,
    })
}

fn status(code: u16, body: serde_json::Value) -> Result<XoHttpResponse, XoTransportError> {
    Ok(XoHttpResponse {
        status_code: code,
        location: None,
        content_type: Some("application/json".to_string()),
        body: body.to_string(),
        truncated: false,
    })
}

/// The read-only user's answers to the read token's check.
fn read_only_user(request: &XoHttpRequest) -> Option<Result<XoHttpResponse, XoTransportError>> {
    if request.path == "/rest/v0/users/me" {
        return Some(Ok(XoHttpResponse {
            status_code: 307,
            location: Some(format!("/rest/v0/users/{READ_ONLY_USER}")),
            ..XoHttpResponse::default()
        }));
    }
    if request.path == format!("/rest/v0/users/{READ_ONLY_USER}") {
        return Some(ok(
            json!({"id": READ_ONLY_USER, "name": "oneuptime-reader", "permission": "none"}),
        ));
    }
    if request
        .path
        .starts_with(&format!("/rest/v0/users/{READ_ONLY_USER}/acl-privileges"))
    {
        return Some(ok(json!([
            {"action": "read", "resource": "vm", "effect": "allow"},
            {"action": "read", "resource": "host", "effect": "allow"},
            {"action": "start", "resource": "vm", "effect": "deny"}
        ])));
    }
    None
}

fn fake_xo(
    answers: impl Fn(&XoHttpRequest) -> Result<XoHttpResponse, XoTransportError> + Send + Sync + 'static,
) -> FakeXo {
    let seen: Arc<parking_lot::Mutex<Vec<Seen>>> = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let answers = Arc::new(answers);
    let transport: XoTransport = Arc::new(move |request: XoHttpRequest| -> XoTransportFuture {
        let token = request
            .header("Cookie")
            .and_then(|cookie| cookie.strip_prefix("authenticationToken="))
            .unwrap_or_default()
            .to_string();
        recorded.lock().push(Seen {
            method: request.method,
            path: request.path.clone(),
            token,
            body: request.body.clone(),
        });
        let answer = answers(&request);
        Box::pin(async move { answer })
    });
    let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
    let now = Arc::clone(&clock);
    let slept = Arc::clone(&clock);
    FakeXo {
        seen,
        clock,
        runtime: XoRuntime {
            transport,
            now_ms: Arc::new(move || now.load(Ordering::SeqCst)),
            // A wait moves the clock on, and waits for nothing.
            sleep: Arc::new(move |wait: Duration| {
                slept.fetch_add(
                    i64::try_from(wait.as_millis()).unwrap_or(0),
                    Ordering::SeqCst,
                );
                Box::pin(async {})
            }),
            poll_interval_ms: 1_000,
            user_agent: "oneuptime-resource-ai-agent/test".to_string(),
        },
    }
}

/// A CA file: what is in it does not matter to a fake transport, only that it is one.
fn ca_file() -> Result<tempfile::NamedTempFile, std::io::Error> {
    let mut file = tempfile::NamedTempFile::new()?;
    writeln!(
        file,
        "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----"
    )?;
    Ok(file)
}

/// The agent's environment: its own Xen Orchestra per test (the read token's check is
/// remembered per Xen Orchestra), both tokens, writes on.
fn env_for(name: &str, ca: &tempfile::NamedTempFile, extra: &[(&str, &str)]) -> EnvSource {
    let address = format!("xo-{name}.example.com:8443");
    let ca = ca.path().to_string_lossy().to_string();
    let mut pairs: Vec<(String, String)> = vec![
        (XO_ADDRESS_ENV.to_string(), address),
        (XO_READ_TOKEN_ENV.to_string(), READ_TOKEN.to_string()),
        (XO_WRITE_TOKEN_ENV.to_string(), WRITE_TOKEN.to_string()),
        (AI_XO_CA_FILE_ENV.to_string(), ca),
        ("ONEUPTIME_AI_ALLOW_WRITES".to_string(), "true".to_string()),
        (XCP_NG_POOL_ID_ENV.to_string(), POOL.to_string()),
    ];
    for (name, value) in extra {
        pairs.retain(|(known, _)| known != name);
        pairs.push(((*name).to_string(), (*value).to_string()));
    }
    EnvSource::from_pairs(pairs)
}

fn config_of(env: &EnvSource) -> ResourceAiConfig {
    let mut config = ResourceAiConfig::from_env(env, Some(AiResourceType::XcpNgPool));
    config.resource_identifier = POOL.to_string();
    config
}

fn guarded(command: &str) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(command)?;
    let policy = evaluate_resource_argv(AiResourceType::XcpNgPool, &argv);
    Ok(GuardedCommand {
        resource_type: AiResourceType::XcpNgPool,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 30_000,
    })
}

fn vm(power_state: &str, pool: &str, container: &str) -> serde_json::Value {
    json!({
        "id": VM,
        "uuid": VM,
        "name_label": "web-01",
        "power_state": power_state,
        "$pool": pool,
        "$container": container,
    })
}

#[tokio::test]
async fn a_read_sends_one_get_with_the_read_token_narrowed_to_the_pool() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("read", &ca, &[]);
    let xo = fake_xo(|request| {
        read_only_user(request).unwrap_or_else(|| {
            ok(json!([{"name_label": "web-01", "power_state": "Halted", "device_config": {"password": "hunter2"}}]))
        })
    });
    let command = guarded(
        "xo-cli rest get vms fields=name_label,power_state filter=power_state:Halted limit=5",
    )?;
    assert_eq!(
        command.tier,
        ResourceCommandTier::Read,
        "{}",
        command.policy.reason
    );
    let outcome = execute_with(&config_of(&env), &env, &command, &xo.runtime).await;
    assert!(outcome.success, "{outcome:?}");
    assert_eq!(outcome.exit_code, 0);
    // The answer as indented JSON, its secrets masked.
    assert!(
        outcome.stdout.contains("\"name_label\": \"web-01\""),
        "{}",
        outcome.stdout
    );
    assert!(!outcome.stdout.contains("hunter2"), "{}", outcome.stdout);

    let seen = xo.seen();
    // The read token's check first: who it is, then what it may do.
    assert_eq!(
        seen.first().map(|seen| seen.path.as_str()),
        Some("/rest/v0/users/me")
    );
    assert!(seen
        .iter()
        .all(|seen| seen.token == READ_TOKEN && seen.method == XenOrchestraApiMethod::Get));
    let reads = xo.sent_after_check();
    assert_eq!(
        reads,
        vec![Seen {
            method: XenOrchestraApiMethod::Get,
            path: format!("/rest/v0/vms?fields=name_label%2Cpower_state&filter=%28power_state%3AHalted%29+%24pool%3A{POOL}&limit=5"),
            token: READ_TOKEN.to_string(),
            body: None,
        }]
    );

    // The token's check is remembered: a second read sends the read alone.
    let again = execute_with(
        &config_of(&env),
        &env,
        &guarded("xo-cli rest get hosts")?,
        &xo.runtime,
    )
    .await;
    assert!(again.success, "{again:?}");
    assert_eq!(xo.seen().len(), seen.len() + 1);
    assert_eq!(
        xo.seen().last().map(|seen| seen.path.clone()),
        Some(format!("/rest/v0/hosts?filter=%24pool%3A{POOL}"))
    );
    Ok(())
}

#[tokio::test]
async fn a_change_uses_the_write_token_for_the_change_alone_and_follows_its_task() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("change", &ca, &[]);
    let polls = Arc::new(AtomicI64::new(0));
    let counted = Arc::clone(&polls);
    let xo = fake_xo(move |request| {
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        match (request.method, request.path.as_str()) {
            (XenOrchestraApiMethod::Post, path)
                if path == format!("/rest/v0/vms/{VM}/actions/clean_reboot") =>
            {
                Ok(XoHttpResponse {
                    status_code: 202,
                    location: Some("/rest/v0/tasks/0mdd1basu".to_string()),
                    content_type: Some("application/json".to_string()),
                    body: json!({"taskId": "0mdd1basu"}).to_string(),
                    truncated: false,
                })
            }
            (XenOrchestraApiMethod::Get, "/rest/v0/tasks/0mdd1basu") => {
                if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                    ok(json!({"status": "pending"}))
                } else {
                    ok(json!({"status": "success"}))
                }
            }
            (XenOrchestraApiMethod::Get, path) if path == format!("/rest/v0/vms/{VM}") => {
                ok(vm("Running", POOL, HOST))
            }
            _ => status(404, json!({"error": "no such object"})),
        }
    });
    let command = guarded(&format!("xo-cli rest post vms/{VM}/actions/clean_reboot"))?;
    assert_eq!(
        command.tier,
        ResourceCommandTier::RiskyWrite,
        "{}",
        command.policy.reason
    );
    let outcome = execute_with(&config_of(&env), &env, &command, &xo.runtime).await;
    assert!(outcome.success, "{outcome:?}");
    assert!(
        outcome
            .stdout
            .contains("Xen Orchestra's task 0mdd1basu finished: success"),
        "{}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.ends_with(&format!(
            "VM {VM} now: name_label: web-01, power_state: Running, $container: {HOST}"
        )),
        "{}",
        outcome.stdout
    );
    let sent = xo.sent_after_check();
    let paths: Vec<(XenOrchestraApiMethod, String, String)> = sent
        .iter()
        .map(|seen| (seen.method, seen.path.clone(), seen.token.clone()))
        .collect();
    assert_eq!(
        paths,
        vec![
            // The VM is read first, with the read token: it is the pool's.
            (
                XenOrchestraApiMethod::Get,
                format!("/rest/v0/vms/{VM}"),
                READ_TOKEN.to_string()
            ),
            // The change itself, the only request with the write token.
            (
                XenOrchestraApiMethod::Post,
                format!("/rest/v0/vms/{VM}/actions/clean_reboot"),
                WRITE_TOKEN.to_string()
            ),
            (
                XenOrchestraApiMethod::Get,
                "/rest/v0/tasks/0mdd1basu".to_string(),
                READ_TOKEN.to_string()
            ),
            (
                XenOrchestraApiMethod::Get,
                "/rest/v0/tasks/0mdd1basu".to_string(),
                READ_TOKEN.to_string()
            ),
            (
                XenOrchestraApiMethod::Get,
                format!("/rest/v0/vms/{VM}"),
                READ_TOKEN.to_string()
            ),
        ]
    );
    assert_eq!(
        sent.iter()
            .find(|seen| seen.method == XenOrchestraApiMethod::Post)
            .and_then(|seen| seen.body.clone()),
        Some("{}".to_string())
    );
    // The read token never writes, and the write token never reads.
    for seen in xo.seen() {
        assert_eq!(
            seen.token == WRITE_TOKEN,
            seen.method == XenOrchestraApiMethod::Post,
            "{seen:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_path_trick_is_refused_and_sends_nothing() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("tricks", &ca, &[]);
    let xo = fake_xo(|request| read_only_user(request).unwrap_or_else(|| ok(json!({}))));
    let tricks = [
        format!("xo-cli rest get vms/{VM}/../../users"),
        "xo-cli rest get vms/../users".to_string(),
        "xo-cli rest get /rest/v0/../users".to_string(),
        "xo-cli rest get vms/./tokens".to_string(),
        "xo-cli rest get vms//users".to_string(),
        "xo-cli rest get vms/%2e%2e/users".to_string(),
        "xo-cli rest get vms?fields=a".to_string(),
        "xo-cli rest get 'vms#users'".to_string(),
        "xo-cli rest get 'vms\\..\\users'".to_string(),
        "xo-cli rest get https://evil.example.com/rest/v0/vms".to_string(),
        format!("xo-cli rest post vms/{VM}/../../users/x/actions/start"),
        format!("xo-cli rest post vms/../vms/{VM}/actions/start"),
        format!("xo-cli rest post vms/{VM}%2F../actions/start"),
        format!("xo-cli rest post vms/{}/actions/start", VM.to_uppercase()),
        "xo-cli rest post vms/web-01/actions/start".to_string(),
        format!("xo-cli rest post vms/{VM}/actions/start hostId=../{HOST}"),
        format!("xo-cli rest post vms/{VM}/actions/start hostId={HOST}/../x"),
        format!("xo-cli rest get vms/{VM} fields=../password"),
        format!("xo-cli rest get vms/{VM}/../../users/me"),
        "xo-cli rest get users/me".to_string(),
        "xo-cli rest get tasks/../users".to_string(),
    ];
    for trick in &tricks {
        let command = guarded(trick)?;
        assert_eq!(
            command.tier,
            ResourceCommandTier::Denied,
            "{trick}: {}",
            command.policy.reason
        );
        // Were it to reach the executor anyway, it would send nothing either.
        let as_read = GuardedCommand {
            tier: ResourceCommandTier::Read,
            ..command.clone()
        };
        let outcome = execute_with(&config_of(&env), &env, &as_read, &xo.runtime).await;
        assert!(!outcome.success, "{trick}: {outcome:?}");
        assert_eq!(outcome.exit_code, -1, "{trick}: {outcome:?}");
        assert!(
            outcome.error.as_deref().is_some_and(|error| error
                .starts_with("Refused by the XCP-ng AI agent: its xo-cli translation refuses")),
            "{trick}: {outcome:?}"
        );
    }
    assert!(xo.seen().is_empty(), "{:?}", xo.seen());
    Ok(())
}

#[tokio::test]
async fn a_read_token_that_could_change_anything_stops_every_command() -> TestResult {
    let ca = ca_file()?;
    for (name, user, privileges, said) in [
        (
            "admin",
            json!({"id": "admin-1", "name": "admin@example.com", "permission": "admin"}),
            json!([]),
            "belongs to a Xen Orchestra administrator (admin@example.com)",
        ),
        (
            "roles",
            json!({"id": "operator-1", "name": "operator", "permission": "none"}),
            json!([{"action": "start", "resource": "vm"}, {"action": "read", "resource": "vm"}]),
            "belongs to a user (operator) whose roles allow changes (vm:start)",
        ),
    ] {
        let env = env_for(&format!("token-{name}"), &ca, &[]);
        let id = user
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let xo = fake_xo(move |request| {
            if request.path == "/rest/v0/users/me" {
                return ok(user.clone());
            }
            if request
                .path
                .starts_with(&format!("/rest/v0/users/{id}/acl-privileges"))
            {
                return ok(privileges.clone());
            }
            ok(json!([]))
        });
        let outcome = execute_with(
            &config_of(&env),
            &env,
            &guarded("xo-cli rest get vms")?,
            &xo.runtime,
        )
        .await;
        assert!(!outcome.success, "{outcome:?}");
        assert_eq!(outcome.exit_code, -1);
        assert!(
            outcome.stdout.is_empty() && outcome.stderr.is_empty(),
            "{outcome:?}"
        );
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|error| error.contains(said)),
            "{outcome:?}"
        );
        // Nothing but the check itself was sent.
        assert!(xo.sent_after_check().is_empty(), "{:?}", xo.seen());
    }
    Ok(())
}

#[tokio::test]
async fn the_read_tokens_user_is_followed_only_to_its_own_address() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("me-redirect", &ca, &[]);
    let xo = fake_xo(|request| {
        if request.path == "/rest/v0/users/me" {
            return Ok(XoHttpResponse {
                status_code: 307,
                location: Some("https://login.example.com/rest/v0/users/me".to_string()),
                ..XoHttpResponse::default()
            });
        }
        ok(json!([]))
    });
    let outcome = execute_with(
        &config_of(&env),
        &env,
        &guarded("xo-cli rest get vms")?,
        &xo.runtime,
    )
    .await;
    assert!(!outcome.success, "{outcome:?}");
    assert!(
        outcome.error.as_deref().is_some_and(
            |error| error.contains("/rest/v0/users/me somewhere the agent does not follow")
        ),
        "{outcome:?}"
    );
    assert_eq!(xo.seen().len(), 1, "{:?}", xo.seen());
    Ok(())
}

#[tokio::test]
async fn another_pools_object_is_neither_shown_nor_changed() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("other-pool", &ca, &[]);
    let xo = fake_xo(|request| {
        read_only_user(request).unwrap_or_else(|| ok(vm("Halted", OTHER_POOL, HOST)))
    });
    let read = execute_with(
        &config_of(&env),
        &env,
        &guarded(&format!("xo-cli rest get vms/{VM}"))?,
        &xo.runtime,
    )
    .await;
    assert!(!read.success, "{read:?}");
    assert!(read.stdout.is_empty(), "{read:?}");
    assert!(
        read.error.as_deref().is_some_and(
            |error| error.contains(&format!("is in pool {OTHER_POOL}, not in pool {POOL}"))
        ),
        "{read:?}"
    );
    // What belongs to it is not read at all.
    let alarms = execute_with(
        &config_of(&env),
        &env,
        &guarded(&format!("xo-cli rest get vms/{VM}/alarms"))?,
        &xo.runtime,
    )
    .await;
    assert_eq!(alarms.exit_code, -1, "{alarms:?}");
    let start = execute_with(
        &config_of(&env),
        &env,
        &guarded(&format!("xo-cli rest post vms/{VM}/actions/start"))?,
        &xo.runtime,
    )
    .await;
    assert_eq!(start.exit_code, -1, "{start:?}");
    assert!(
        start.error.as_deref().is_some_and(
            |error| error.contains("it neither reads nor changes another pool's objects")
        ),
        "{start:?}"
    );
    assert!(
        xo.seen().iter().all(|seen| seen.method == XenOrchestraApiMethod::Get && !seen.path.contains("/alarms")),
        "{:?}",
        xo.seen()
    );
    Ok(())
}

#[tokio::test]
async fn a_change_with_nothing_to_do_or_that_cannot_apply_is_not_sent() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("states", &ca, &[]);
    let xo = fake_xo(|request| {
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        if request.path == format!("/rest/v0/hosts/{HOST}") {
            return ok(json!({"id": HOST, "$pool": POOL}));
        }
        // The VM is running on HOST.
        ok(vm("Running", POOL, HOST))
    });
    let config = config_of(&env);
    let already = execute_with(
        &config,
        &env,
        &guarded(&format!("xo-cli rest post vms/{VM}/actions/start"))?,
        &xo.runtime,
    )
    .await;
    assert!(already.success, "{already:?}");
    assert_eq!(
        already.stdout,
        format!("VM {VM} is already power_state Running: nothing was changed.")
    );
    // A running VM is already what resuming it would make it.
    let resume = execute_with(
        &config,
        &env,
        &guarded(&format!("xo-cli rest post vms/{VM}/actions/resume"))?,
        &xo.runtime,
    )
    .await;
    assert_eq!(
        (resume.success, resume.stdout.as_str()),
        (
            true,
            format!("VM {VM} is already power_state Running: nothing was changed.").as_str()
        )
    );
    let migrate = execute_with(
        &config,
        &env,
        &guarded(&format!(
            "xo-cli rest post vms/{VM}/actions/migrate hostId={HOST}"
        ))?,
        &xo.runtime,
    )
    .await;
    assert_eq!(
        migrate.error.as_deref(),
        Some(format!("VM {VM} already runs on host {HOST}: name another host of the pool as hostId. Nothing was sent.").as_str())
    );
    assert!(
        xo.seen()
            .iter()
            .all(|seen| seen.method == XenOrchestraApiMethod::Get),
        "{:?}",
        xo.seen()
    );
    Ok(())
}

#[tokio::test]
async fn a_halted_vm_is_not_resumed_and_the_reason_says_what_to_do() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("resume-halted", &ca, &[]);
    let xo =
        fake_xo(|request| read_only_user(request).unwrap_or_else(|| ok(vm("Halted", POOL, HOST))));
    let outcome = execute_with(
        &config_of(&env),
        &env,
        &guarded(&format!("xo-cli rest post vms/{VM}/actions/resume"))?,
        &xo.runtime,
    )
    .await;
    assert_eq!(
        outcome.error.as_deref(),
        Some(format!("VM {VM} is Halted, but resume needs it Suspended; start it instead (vms/<uuid>/actions/start). Nothing was sent.").as_str())
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_task_fails_the_command_and_a_lost_answer_may_have_changed_it() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("task-failed", &ca, &[]);
    let xo = fake_xo(|request| {
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        match request.method {
            XenOrchestraApiMethod::Post => ok(json!({"taskId": "0mdd1basu"})),
            XenOrchestraApiMethod::Get if request.path.contains("/tasks/") => ok(json!({
                "status": "failure",
                "result": {"message": "VM_BAD_POWER_STATE", "code": "VM_BAD_POWER_STATE"}
            })),
            XenOrchestraApiMethod::Get => ok(vm("Running", POOL, HOST)),
        }
    });
    let outcome = execute_with(
        &config_of(&env),
        &env,
        &guarded(&format!("xo-cli rest post vms/{VM}/actions/hard_reboot"))?,
        &xo.runtime,
    )
    .await;
    assert!(!outcome.success, "{outcome:?}");
    assert_eq!(outcome.exit_code, 1);
    assert_eq!(
        outcome.error.as_deref(),
        Some("Exit code 1: Xen Orchestra's task 0mdd1basu failed: VM_BAD_POWER_STATE")
    );

    // No answer after the change went out: it may have landed, and the result says so.
    let env = env_for("change-timeout", &ca, &[]);
    let xo = fake_xo(|request| {
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        match request.method {
            XenOrchestraApiMethod::Post => Err(XoTransportError::new(
                XoTransportFailureKind::Timeout,
                "no answer within 28500ms",
                None,
            )),
            XenOrchestraApiMethod::Get => ok(vm("Running", POOL, HOST)),
        }
    });
    let outcome = execute_with(
        &config_of(&env),
        &env,
        &guarded(&format!("xo-cli rest post vms/{VM}/actions/hard_reboot"))?,
        &xo.runtime,
    )
    .await;
    assert_eq!(outcome.exit_code, -1, "{outcome:?}");
    assert!(
        outcome
            .stderr
            .contains("may still have been carried out: read the object's state"),
        "{outcome:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_task_still_running_at_the_budget_is_reported_as_pending() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("task-pending", &ca, &[]);
    let xo = fake_xo(|request| {
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        match request.method {
            XenOrchestraApiMethod::Post => ok(json!({"taskId": "0mdd1basu"})),
            XenOrchestraApiMethod::Get if request.path.contains("/tasks/") => {
                ok(json!({"status": "pending"}))
            }
            XenOrchestraApiMethod::Get => ok(vm("Running", POOL, HOST)),
        }
    });
    let mut command = guarded(&format!("xo-cli rest post vms/{VM}/actions/clean_shutdown"))?;
    command.timeout_in_ms = 5_000;
    let started = xo.clock.load(Ordering::SeqCst);
    let outcome = execute_with(&config_of(&env), &env, &command, &xo.runtime).await;
    assert!(outcome.success, "{outcome:?}");
    assert!(
        outcome.stdout.contains("Xen Orchestra's task 0mdd1basu was still running when the agent stopped waiting (3.5 s after the change was sent). Follow it with: xo-cli rest get tasks/0mdd1basu"),
        "{}",
        outcome.stdout
    );
    assert_eq!(xo.clock.load(Ordering::SeqCst) - started, 3_500);
    Ok(())
}

#[tokio::test]
async fn what_is_wrong_before_anything_is_sent_is_said_and_nothing_runs() -> TestResult {
    let ca = ca_file()?;
    let xo = fake_xo(|request| read_only_user(request).unwrap_or_else(|| ok(json!([]))));
    let missing_ca = "/nonexistent/xo-ca.pem";
    for (extra, command, said) in [
        (vec![(XO_ADDRESS_ENV, "")], "xo-cli rest get vms", "XO_ADDRESS is not set."),
        (vec![(XO_ADDRESS_ENV, "http://xo.example.com")], "xo-cli rest get vms", "is a http:// address, but the AI agent talks to Xen Orchestra over HTTPS only"),
        (vec![(XO_ADDRESS_ENV, "admin:secret@xo.example.com")], "xo-cli rest get vms", "holds an \"@\""),
        (vec![(XO_SCHEME_ENV, "http")], "xo-cli rest get vms", "XO_SCHEME=http: the AI agent talks to Xen Orchestra over HTTPS only"),
        (vec![(XO_READ_TOKEN_ENV, "")], "xo-cli rest get vms", "ONEUPTIME_AI_XO_READ_TOKEN is not set."),
        (vec![(XO_READ_TOKEN_ENV, "a b c d e f g h")], "xo-cli rest get vms", "ONEUPTIME_AI_XO_READ_TOKEN is not a Xen Orchestra token."),
        (vec![(XO_WRITE_TOKEN_ENV, "")], &format!("xo-cli rest post vms/{VM}/actions/start"), "changes use a Xen Orchestra token of their own, so set ONEUPTIME_AI_XO_WRITE_TOKEN and restart the agent."),
        (vec![(AI_XO_CA_FILE_ENV, missing_ca)], "xo-cli rest get vms", "Could not read the certificates trusted for Xen Orchestra at /nonexistent/xo-ca.pem (ENOENT)."),
    ] {
        let env = env_for("settings", &ca, &extra);
        let outcome = execute_with(&config_of(&env), &env, &guarded(command)?, &xo.runtime).await;
        assert_eq!(outcome.exit_code, -1, "{extra:?}: {outcome:?}");
        assert!(outcome.stdout.is_empty() && outcome.stderr.is_empty(), "{outcome:?}");
        assert!(
            outcome.error.as_deref().is_some_and(|error| error.contains(said)),
            "{extra:?}: {outcome:?}"
        );
    }
    // A change the guard was told is a read is not sent as one.
    let env = env_for("tier", &ca, &[]);
    let mut change_as_read = guarded(&format!("xo-cli rest post vms/{VM}/actions/start"))?;
    change_as_read.tier = ResourceCommandTier::Read;
    let outcome = execute_with(&config_of(&env), &env, &change_as_read, &xo.runtime).await;
    assert!(
        outcome.error.as_deref().is_some_and(
            |error| error.contains("as Read but it would be an HTTP POST, so it does not run")
        ),
        "{outcome:?}"
    );
    assert!(xo.seen().is_empty(), "{:?}", xo.seen());
    Ok(())
}

#[tokio::test]
async fn xen_orchestras_refusals_and_odd_answers_read_as_node_read_them() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("answers", &ca, &[]);
    let xo = fake_xo(|request| {
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        match request.path.as_str() {
            "/rest/v0/pools"
            | "/rest/v0/pools?filter=%24pool%3A0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d" => {
                Ok(XoHttpResponse {
                    status_code: 302,
                    location: Some("https://login.example.com/".to_string()),
                    ..XoHttpResponse::default()
                })
            }
            path if path.starts_with("/rest/v0/hosts") => Ok(XoHttpResponse {
                status_code: 200,
                location: None,
                content_type: Some("text/html".to_string()),
                body: "<html>login</html>".to_string(),
                truncated: false,
            }),
            path if path.starts_with("/rest/v0/srs") => status(
                403,
                json!({"error": "not enough permissions", "data": {"missingPrivileges": [{"resource": "sr", "action": "read"}]}}),
            ),
            _ => status(500, json!({"error": "internal"})),
        }
    });
    let config = config_of(&env);
    let redirected = execute_with(
        &config,
        &env,
        &guarded("xo-cli rest get pools")?,
        &xo.runtime,
    )
    .await;
    assert_eq!(redirected.exit_code, -1, "{redirected:?}");
    assert!(
        redirected.error.as_deref().is_some_and(|error| error.contains("with a redirect (HTTP 302 to https://login.example.com/), which the agent never follows")),
        "{redirected:?}"
    );
    let not_json = execute_with(
        &config,
        &env,
        &guarded("xo-cli rest get hosts")?,
        &xo.runtime,
    )
    .await;
    assert_eq!(not_json.exit_code, 1);
    assert_eq!(not_json.stdout, "<html>login</html>");
    assert_eq!(
        not_json.stderr,
        "HTTP 200: the answer is not Xen Orchestra's JSON (text/html)"
    );
    let refused = execute_with(&config, &env, &guarded("xo-cli rest get srs")?, &xo.runtime).await;
    assert_eq!(
        refused.error.as_deref(),
        Some("Exit code 1: Xen Orchestra answered HTTP 403 (not enough permissions). Xen Orchestra refused the read: the Read only user of ONEUPTIME_AI_XO_READ_TOKEN lacks sr:read. Give it a copy of the built-in Read only role.")
    );
    assert_eq!(refused.stderr, "HTTP 403 not enough permissions");
    Ok(())
}

#[tokio::test]
async fn the_pool_is_the_one_xen_orchestra_shows_the_read_token() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("pools", &ca, &[]);
    let one = fake_xo(|_| ok(json!([{"uuid": POOL.to_uppercase(), "name_label": "Production"}])));
    assert_eq!(
        resolve_pool_id_with(&env, &one.runtime).await,
        Ok(POOL.to_string())
    );
    assert_eq!(
        one.seen()
            .first()
            .map(|seen| (seen.path.clone(), seen.token.clone())),
        Some((
            "/rest/v0/pools?fields=uuid%2Cname_label".to_string(),
            READ_TOKEN.to_string()
        ))
    );
    let two = fake_xo(|_| {
        ok(
            json!([{"uuid": POOL, "name_label": "Production"}, {"uuid": OTHER_POOL, "name_label": ""}]),
        )
    });
    assert_eq!(
        resolve_pool_id_with(&env, &two.runtime).await,
        Err(format!("Xen Orchestra at https://xo-pools.example.com:8443 manages 2 pools (\"Production\" {POOL}, {OTHER_POOL}): set XCP_NG_POOL_ID to the UUID of the one this agent serves, and run one AI agent per pool."))
    );
    let none = fake_xo(|_| ok(json!([])));
    assert!(resolve_pool_id_with(&env, &none.runtime)
        .await
        .is_err_and(|problem| problem.contains("shows ONEUPTIME_AI_XO_READ_TOKEN no pool")));
    Ok(())
}

#[test]
fn xen_orchestras_address_is_read_as_the_xcp_ng_agent_writes_it() {
    assert_eq!(
        parse_xo_address("xo.example.com:443"),
        Ok(("xo.example.com".to_string(), 443))
    );
    assert_eq!(
        parse_xo_address(" https://XO.example.com/ "),
        Ok(("xo.example.com".to_string(), 443))
    );
    assert_eq!(
        parse_xo_address("10.0.0.5:8443"),
        Ok(("10.0.0.5".to_string(), 8443))
    );
    assert_eq!(
        parse_xo_address("[fd00::5]:8443"),
        Ok(("fd00::5".to_string(), 8443))
    );
    assert_eq!(
        parse_xo_address("fd00::5"),
        Ok(("fd00::5".to_string(), 443))
    );
    for (raw, said) in [
        (
            "xo.example.com:0",
            "names a port that is not a number from 1 to 65535.",
        ),
        (
            "xo.example.com:99999",
            "names a port that is not a number from 1 to 65535.",
        ),
        (
            "xo.example.com:",
            "names a port that is not a number from 1 to 65535.",
        ),
        ("xo.example.com/rest/v0", "is not a host and port."),
        (
            "[xo.example.com]:443",
            "has brackets but no IPv6 address inside them.",
        ),
        ("xo example.com", "is not a host name or address."),
        ("ftp://xo.example.com", "is a ftp:// address"),
    ] {
        assert!(
            parse_xo_address(raw).is_err_and(|problem| problem.contains(said)),
            "{raw}: {:?}",
            parse_xo_address(raw)
        );
    }
    assert_eq!(
        build_xo_request_path(
            "/vms",
            &[("filter".to_string(), "name_label:\"a b\"".to_string())]
        ),
        "/rest/v0/vms?filter=name_label%3A%22a+b%22"
    );
    assert_eq!(
        scope_filter_to_pool(Some(" a:b "), POOL),
        format!("(a:b) $pool:{POOL}")
    );
}

#[tokio::test]
async fn a_read_only_agent_never_sends_a_change_and_the_guard_refuses_it_first() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("read-only", &ca, &[("ONEUPTIME_AI_ALLOW_WRITES", "")]);
    let config = config_of(&env);
    assert!(!config.allow_writes);
    let job = ResourceCommandJob {
        job_id: "job-1".to_string(),
        origin: "AiRemediation".to_string(),
        timeout_in_ms: Some(30_000),
        payload: json!({
            "resourceType": "XcpNgPool",
            "resourceIdentifier": POOL,
            "program": "xo-cli",
            "args": ["rest", "post", format!("vms/{VM}/actions/hard_shutdown")],
            "tier": "RiskyWrite",
        }),
    };
    let refused = PrepareGuard::check(&config, &job, None, &[]);
    assert!(
        refused
            .as_ref()
            .is_err_and(|refusal| refusal.contains("this agent is read-only")),
        "{refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_migration_goes_only_to_a_host_of_the_agents_own_pool() -> TestResult {
    let ca = ca_file()?;
    let env = env_for("migrate", &ca, &[]);
    let xo = fake_xo(|request| {
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        if request.path == format!("/rest/v0/hosts/{OTHER_HOST}") {
            return ok(json!({"id": OTHER_HOST, "$pool": OTHER_POOL}));
        }
        if request.path == format!("/rest/v0/hosts/{HOST}") {
            return ok(json!({"id": HOST, "$pool": POOL}));
        }
        if request.method == XenOrchestraApiMethod::Post {
            return Ok(XoHttpResponse {
                status_code: 204,
                ..XoHttpResponse::default()
            });
        }
        ok(vm("Running", POOL, "2b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e"))
    });
    let config = config_of(&env);
    let elsewhere = guarded(&format!(
        "xo-cli rest post vms/{VM}/actions/migrate hostId={OTHER_HOST}"
    ))?;
    assert!(elsewhere.policy.requires_human, "{:?}", elsewhere.policy);
    let refused = execute_with(&config, &env, &elsewhere, &xo.runtime).await;
    assert_eq!(
        refused.error.as_deref(),
        Some(format!("host {OTHER_HOST} is in pool {OTHER_POOL}, not in pool {POOL}, which this agent serves: it neither reads nor changes another pool's objects.").as_str())
    );
    assert!(xo
        .seen()
        .iter()
        .all(|seen| seen.method == XenOrchestraApiMethod::Get));
    let moved = execute_with(
        &config,
        &env,
        &guarded(&format!(
            "xo-cli rest post vms/{VM}/actions/migrate hostId={HOST}"
        ))?,
        &xo.runtime,
    )
    .await;
    assert!(moved.success, "{moved:?}");
    let post = xo
        .seen()
        .into_iter()
        .find(|seen| seen.method == XenOrchestraApiMethod::Post);
    assert_eq!(
        post.map(|seen| (seen.path, seen.token, seen.body)),
        Some((
            format!("/rest/v0/vms/{VM}/actions/migrate"),
            WRITE_TOKEN.to_string(),
            Some(format!("{{\"hostId\":\"{HOST}\"}}"))
        ))
    );
    Ok(())
}

#[test]
fn a_pool_is_served_by_its_uuid_or_asked_of_xen_orchestra() {
    let config = |pairs: &[(&str, &str)]| {
        ResourceAiConfig::from_env(
            &EnvSource::from_pairs(pairs.iter().copied()),
            Some(AiResourceType::XcpNgPool),
        )
    };
    let by_id = config(&[(XCP_NG_POOL_ID_ENV, &POOL.to_uppercase())]);
    assert_eq!(by_id.resource_identifier, POOL);
    assert_eq!(by_id.identity_problem, None);
    let overridden = config(&[
        ("ONEUPTIME_AI_AGENT_RESOURCE_NAME", POOL),
        (XCP_NG_POOL_ID_ENV, OTHER_POOL),
    ]);
    assert_eq!(overridden.resource_identifier, POOL);

    // A name is never looked up: the agent serves nothing until it is a UUID.
    let named = config(&[(XCP_NG_POOL_ID_ENV, "Production"), ("HOSTNAME", "box")]);
    assert_eq!(named.resource_identifier, "");
    assert_eq!(
        named.identity_problem.as_deref(),
        Some("XCP_NG_POOL_ID=\"Production\" is not a pool's UUID. Set it to the XAPI UUID of the pool this agent serves (on the pool's Settings in OneUptime, or in Xen Orchestra), or leave it unset when Xen Orchestra manages one pool: the agent then asks Xen Orchestra which.")
    );

    // Unset: no host name stands in for it; Xen Orchestra names it when the agent starts.
    let mut unset = config(&[("HOSTNAME", "box")]);
    assert_eq!(
        (
            unset.resource_identifier.as_str(),
            unset.identity_problem.as_deref()
        ),
        ("", None)
    );
    unset.adopt_resource_identifier(POOL);
    assert_eq!(unset.resource_identifier, POOL);
    assert_eq!(unset.agent_id, format!("ou-resource-ai-{POOL}"));
    let mut own_id = config(&[("ONEUPTIME_AGENT_ID", "agent-7")]);
    own_id.adopt_resource_identifier(POOL);
    assert_eq!(own_id.agent_id, "agent-7");
}

const WRITER: &str = "9a7d3e2f-writer";

/// The write token's user, whose roles allow `privileges`.
fn writer_user(
    request: &XoHttpRequest,
    privileges: serde_json::Value,
) -> Option<Result<XoHttpResponse, XoTransportError>> {
    let cookie = request.header("Cookie").unwrap_or_default();
    if cookie != format!("authenticationToken={WRITE_TOKEN}") {
        return None;
    }
    if request.path == "/rest/v0/users/me" {
        return Some(ok(
            json!({"id": WRITER, "name": "oneuptime-writer", "permission": "none"}),
        ));
    }
    if request
        .path
        .starts_with(&format!("/rest/v0/users/{WRITER}/acl-privileges"))
    {
        return Some(ok(privileges));
    }
    Some(status(404, json!({})))
}

/// A pool that answers the posture's look: its pools, its master, both tokens' users.
fn posture_xo(pools: serde_json::Value, privileges: serde_json::Value) -> FakeXo {
    fake_xo(move |request| {
        if let Some(answer) = writer_user(request, privileges.clone()) {
            return answer;
        }
        if let Some(answer) = read_only_user(request) {
            return answer;
        }
        if request.path.starts_with("/rest/v0/pools") {
            return ok(pools.clone());
        }
        if request.path == format!("/rest/v0/hosts/{HOST}") {
            return ok(
                json!({"productBrand": "XCP-ng", "version": "8.3.0", "name_label": "xcp-01"}),
            );
        }
        ok(json!([]))
    })
}

fn details_of(probe: &crate::posture::RawProbe) -> serde_json::Map<String, serde_json::Value> {
    probe.details.iter().cloned().collect()
}

#[tokio::test]
async fn the_posture_says_what_xen_orchestra_shows_each_token_and_which_xcp_ng_the_pool_runs(
) -> TestResult {
    let ca = ca_file()?;
    let env = env_for("posture", &ca, &[]);
    let pools = json!([
        {"uuid": POOL, "name_label": "Production", "master": HOST, "HA_enabled": true},
        {"uuid": OTHER_POOL, "name_label": "Lab"}
    ]);
    let starts = json!([{"action": "start", "resource": "vm", "effect": "allow"}]);
    let xo = posture_xo(pools, starts.clone());
    let probe = probe_posture_with(&config_of(&env), &env, &xo.runtime).await;
    assert!(probe.reachable, "{probe:?}");
    assert_eq!(probe.reach_error, None);
    assert_eq!(probe.tool_version.as_deref(), Some("XCP-ng 8.3.0"));
    let allowed = read_allowed_changes(parse_xo_json(&starts.to_string()).as_ref());
    assert_eq!(
        details_of(&probe),
        json!({
            "xenOrchestra": "https://xo-posture.example.com:8443",
            "tlsTrust": ca.path().to_string_lossy(),
            "tlsVerified": true,
            "writeTokenConfigured": true,
            "poolsVisible": 2,
            "readTokenUser": "oneuptime-reader",
            "readTokenReadOnly": true,
            "poolId": POOL,
            "poolName": "Production",
            "haEnabled": true,
            "poolMaster": "xcp-01",
            "writeTokenUser": "oneuptime-writer",
            "writeTokenRole": format!("may {}", describe_changes(&allowed)),
            "writeCredentialWorks": true
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    );
    let seen = xo.seen();
    assert!(seen.iter().any(|seen| seen.path
        == "/rest/v0/pools?fields=uuid%2Cname_label%2Cmaster%2CHA_enabled"
        && seen.token == READ_TOKEN));
    assert!(seen
        .iter()
        .any(|seen| seen.path == format!("/rest/v0/hosts/{HOST}") && seen.token == READ_TOKEN));
    // The write token only says who it is: nothing is ever read or changed with it here.
    assert!(seen
        .iter()
        .filter(|seen| seen.token == WRITE_TOKEN)
        .all(|seen| seen.path.contains("/users/") && seen.method == XenOrchestraApiMethod::Get));
    // The look checked the read token, so a command right after it does not ask again.
    let before = xo.seen().len();
    let outcome = execute_with(
        &config_of(&env),
        &env,
        &guarded("xo-cli rest get vms fields=name_label limit=5")?,
        &xo.runtime,
    )
    .await;
    assert!(outcome.success, "{outcome:?}");
    let after: Vec<Seen> = xo.seen().into_iter().skip(before).collect();
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(after.iter().all(|seen| !seen.path.contains("/users/")));
    Ok(())
}

#[tokio::test]
async fn the_posture_says_why_the_agent_cannot_use_xen_orchestra_or_its_write_token() -> TestResult
{
    let ca = ca_file()?;
    // Not set up: why, and nothing else.
    let unset = EnvSource::from_pairs([(XO_READ_TOKEN_ENV, READ_TOKEN)]);
    let probe = probe_posture_with(
        &config_of(&unset),
        &unset,
        &fake_xo(|_| ok(json!([]))).runtime,
    )
    .await;
    assert!(!probe.reachable);
    assert_eq!(
        probe.reach_error,
        resolve_xen_orchestra_connection(&unset).err()
    );
    assert!(probe.details.is_empty());
    // A pool the read token does not show.
    let env = env_for("posture-other-pool", &ca, &[]);
    let xo = posture_xo(json!([{"uuid": OTHER_POOL}]), json!([]));
    let probe = probe_posture_with(&config_of(&env), &env, &xo.runtime).await;
    assert!(!probe.reachable);
    assert_eq!(probe.reach_error, Some(format!("Xen Orchestra at https://xo-posture-other-pool.example.com:8443 shows ONEUPTIME_AI_XO_READ_TOKEN no pool {POOL}: check XCP_NG_POOL_ID (the pool's UUID, on its Settings in OneUptime) and that the token's user may read that pool.")));
    assert_eq!(details_of(&probe).get("poolsVisible"), Some(&json!(1)));
    // A read token of an administrator: the agent runs nothing, and says so.
    let env = env_for("posture-admin", &ca, &[]);
    let admin = fake_xo(|request| {
        if request.path == "/rest/v0/users/me" {
            return ok(json!({"id": "admin-1", "name": "admin", "permission": "admin"}));
        }
        ok(json!([{"uuid": POOL}]))
    });
    let probe = probe_posture_with(&config_of(&env), &env, &admin.runtime).await;
    assert!(!probe.reachable);
    assert!(probe
        .reach_error
        .as_deref()
        .is_some_and(|said| said.starts_with(
            "ONEUPTIME_AI_XO_READ_TOKEN belongs to a Xen Orchestra administrator (admin)"
        )));
    let details = details_of(&probe);
    assert_eq!(details.get("readTokenReadOnly"), Some(&json!(false)));
    assert_eq!(details.get("readTokenUser"), Some(&json!("admin")));
    // A write token whose roles allow no change: Xen Orchestra answered, so it does not work.
    let env = env_for("posture-read-only-writer", &ca, &[]);
    let xo = posture_xo(json!([{"uuid": POOL}]), json!([]));
    let probe = probe_posture_with(&config_of(&env), &env, &xo.runtime).await;
    assert!(probe.reachable, "{probe:?}");
    assert_eq!(probe.tool_version, None);
    let details = details_of(&probe);
    assert_eq!(
        details.get("writeTokenRole"),
        Some(&json!(
            "read only, so Xen Orchestra refuses every change made with it"
        ))
    );
    assert_eq!(details.get("writeCredentialWorks"), Some(&json!(false)));
    assert_eq!(details.get("writeCredentialProblem"), Some(&json!("ONEUPTIME_AI_XO_WRITE_TOKEN belongs to a user (oneuptime-writer) whose roles allow no change, so Xen Orchestra refuses every fix made with it. Give that user a role with the privileges fixes use (the XCP-ng Agent's README lists them), or set ONEUPTIME_AI_XO_WRITE_TOKEN to a token of a user who has one.")));
    // The read token in the write token's place.
    let env = env_for(
        "posture-one-token",
        &ca,
        &[(XO_WRITE_TOKEN_ENV, READ_TOKEN)],
    );
    let xo = posture_xo(json!([{"uuid": POOL}]), json!([]));
    let probe = probe_posture_with(&config_of(&env), &env, &xo.runtime).await;
    assert_eq!(
        details_of(&probe).get("writeTokenRole"),
        Some(&json!(
            "the read token, so Xen Orchestra refuses every change made with it"
        ))
    );
    assert!(!details_of(&probe).contains_key("writeCredentialWorks"));
    Ok(())
}

#[test]
fn limit_raw_text_cuts_oversized_bodies_on_line_boundaries() {
    assert_eq!(limit_raw_text("short body"), "short body");

    let line = format!("{}\n", "a".repeat(100));
    let multi = line.repeat((XO_RENDER_BUDGET_BYTES / line.len()) + 5);
    let limited = limit_raw_text(&multi);
    assert!(limited.ends_with("\n... [the rest of the answer is not shown]"));
    let kept = limited
        .strip_suffix("\n... [the rest of the answer is not shown]")
        .unwrap_or_default();
    assert!(!kept.is_empty());
    assert!(kept.len() < XO_RENDER_BUDGET_BYTES);
    assert!(kept.lines().all(|l| l.len() == 100));

    let single = "z".repeat(XO_RENDER_BUDGET_BYTES + 10);
    assert_eq!(
        limit_raw_text(&single),
        "\n... [the rest of the answer is not shown]"
    );
}
