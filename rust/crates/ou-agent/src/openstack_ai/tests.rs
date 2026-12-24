mod coverage;

use super::answer::mask_secret_fields;
use super::*;
use crate::proxmox_ai::render::SecretNames;
use crate::resource_ai::{render_resource_display_command, tokenize_resource_command};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use ou_config::js_json::JsValue;
use ou_resource_policy::openstack::read_openstack_change_reach;
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use tempfile::NamedTempFile;
use tokio::net::TcpListener;

#[test]
fn policy_evaluates_reads_writes_dry_run_and_denials() {
    let read = evaluate_openstack_argv(&[
        "openstack".into(),
        "compute".into(),
        "service".into(),
        "list".into(),
        "--service".into(),
        "nova-compute".into(),
    ]);
    assert_eq!(read.tier, ResourceCommandTier::Read);

    let enable = evaluate_openstack_argv(&[
        "openstack".into(),
        "compute".into(),
        "service".into(),
        "set".into(),
        "--enable".into(),
        "compute-01".into(),
        "nova-compute".into(),
    ]);
    assert_eq!(enable.tier, ResourceCommandTier::SafeWrite);
    assert!(!enable.requires_human);

    let evacuate = evaluate_openstack_argv(&[
        "openstack".into(),
        "server".into(),
        "evacuate".into(),
        "11111111-1111-4111-8111-111111111111".into(),
    ]);
    assert_eq!(evacuate.tier, ResourceCommandTier::RiskyWrite);
    assert!(evacuate.requires_human);

    let dry = get_openstack_dry_run_command(
        "openstack compute service set --enable compute-01 nova-compute",
    );
    assert_eq!(
        dry.as_deref(),
        Some("openstack dry-run compute service set --enable compute-01 nova-compute")
    );
    assert!(get_openstack_dry_run_command("openstack server list").is_none());

    for denied_cmd in [
        "openstack server delete srv-1",
        "openstack server stop srv-1",
        "openstack server set --state error srv-1",
        "openstack user list",
        "openstack quota set --instances 100 ou-research",
        "openstack security group delete default",
        "openstack compute service set --down compute-01 nova-compute",
        "openstack server migrate confirm srv-1",
        "openstack server reboot srv-1 --hard",
    ] {
        let argv = tokenize_resource_command(denied_cmd).unwrap_or_default();
        let res = evaluate_openstack_argv(&argv);
        assert_eq!(
            res.tier,
            ResourceCommandTier::Denied,
            "expected {denied_cmd} to be denied"
        );
    }
}

fn policy_of(command: &str) -> ResourceCommandPolicyResult {
    evaluate_openstack_argv(&tokenize_resource_command(command).unwrap_or_default())
}

fn entries(list: &[&str]) -> Vec<String> {
    list.iter().map(|entry| (*entry).to_string()).collect()
}

const INSTANCE: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_INSTANCE: &str = "22222222-2222-4222-8222-222222222222";

#[test]
fn a_change_names_its_targets_as_node_names_them() {
    let cases: [(String, Vec<String>); 6] = [
        (
            format!("openstack server start {INSTANCE}"),
            vec![format!("instance:{INSTANCE}")],
        ),
        (
            format!("openstack server migrate {INSTANCE}"),
            vec![
                format!("instance:{INSTANCE}"),
                "destination:the-scheduler-chooses".to_string(),
            ],
        ),
        (
            format!("openstack server migrate live {INSTANCE} --host compute-02"),
            vec![
                format!("instance:{INSTANCE}"),
                "destination:compute-02".to_string(),
            ],
        ),
        (
            format!("openstack server evacuate {INSTANCE}"),
            vec![
                format!("instance:{INSTANCE}"),
                "destination:the-scheduler-chooses".to_string(),
            ],
        ),
        (
            "openstack compute service set --enable compute-01 nova-compute".to_string(),
            vec!["host:compute-01".to_string()],
        ),
        (
            format!("openstack network agent set --disable {INSTANCE}"),
            vec![format!("agent:{INSTANCE}")],
        ),
    ];
    for (command, targets) in cases {
        let policy = policy_of(&command);
        assert!(policy.tier.is_write(), "{command}: {policy:?}");
        assert_eq!(policy.targets, targets, "{command}");
    }
    // A read names nothing it changes.
    assert!(policy_of("openstack server list").targets.is_empty());
}

#[test]
fn protected_and_write_entries_hold_a_change_as_node_held_it() {
    let refusal = |command: &str, write: &[&str], protected: &[&str]| {
        ou_resource_policy::get_write_scope_refusal(
            &policy_of(command),
            true,
            &entries(write),
            &entries(protected),
            AiResourceType::OpenStackCloud,
        )
    };
    let disable = "openstack compute service set --disable --disable-reason \"patching\" compute-01 nova-compute";
    // A protected host: its own service, a move the scheduler places, and a move to it by
    // its full name.
    for command in [
        disable.to_string(),
        format!("openstack server migrate {INSTANCE}"),
        format!("openstack server migrate {INSTANCE} --host compute-01.example.internal"),
    ] {
        let refused = refusal(&command, &[], &["host:compute-01"]);
        assert!(
            refused
                .as_deref()
                .is_some_and(|r| r.contains("protects (host:compute-01)")
                    && r.ends_with(PROTECTED_WINS_NOTE)),
            "{command}: {refused:?}"
        );
    }
    // A move named to another host stays off it.
    assert_eq!(
        refusal(
            &format!("openstack server migrate {INSTANCE} --host compute-02"),
            &[],
            &["host:compute-01"]
        ),
        None
    );
    // A protected instance, compared as the dispatcher compares (any case, a glob).
    assert!(refusal(
        &format!("openstack server start {INSTANCE}"),
        &[],
        &["INSTANCE:11111111-*"]
    )
    .is_some());
    assert_eq!(
        refusal(
            &format!("openstack server start {OTHER_INSTANCE}"),
            &[],
            &["instance:11111111-*"]
        ),
        None
    );

    // Write targets: an instance held to a project is decided on what the agent reads.
    assert_eq!(
        refusal(
            &format!("openstack server start {INSTANCE}"),
            &["project:abc123"],
            &[]
        ),
        None
    );
    assert_eq!(
        refusal(
            &format!("openstack server start {INSTANCE}"),
            &[&format!("instance:{INSTANCE}")],
            &[]
        ),
        None
    );
    let outside = refusal(
        &format!("openstack server start {OTHER_INSTANCE}"),
        &[&format!("instance:{INSTANCE}")],
        &[],
    );
    assert!(
        outside
            .as_deref()
            .is_some_and(|r| r.contains("which is outside the targets")),
        "{outside:?}"
    );
    // A host list holds a host's service and every move's destination.
    assert!(refusal(disable, &["host:compute-0*"], &[]).is_none());
    assert!(refusal(
        "openstack compute service set --enable compute-11 nova-compute",
        &["host:compute-0*"],
        &[]
    )
    .is_some());
    assert!(refusal(
        &format!("openstack server migrate {INSTANCE}"),
        &["host:compute-0*"],
        &[]
    )
    .is_some());
    // Reads are never held to either list.
    assert_eq!(
        refusal("openstack server list", &["host:x"], &["host:y"]),
        None
    );
}

#[test]
fn what_the_agent_read_holds_a_change_to_protected_projects_and_hosts() {
    let instance = |project: Option<&str>, hosts: &[&str]| OpenStackLiveTarget {
        target: format!("instance:{INSTANCE}"),
        project_id: project.map(str::to_string),
        hosts: hosts.iter().map(|host| (*host).to_string()).collect(),
    };
    let shown = "openstack server start";
    let refusal = |live: OpenStackLiveTarget, protected: &[&str], write: &[&str]| {
        get_openstack_live_scope_refusal(shown, &[live], &entries(protected), &entries(write))
    };
    assert_eq!(
        refusal(instance(Some("ab12"), &["compute-01"]), &["project:AB12"], &[]),
        Some(format!("\"{shown}\" would change instance:{INSTANCE}, in project ab12, which the OpenStack AI agent protects (project:AB12). {PROTECTED_WINS_NOTE}"))
    );
    assert_eq!(
        refusal(instance(None, &["compute-01"]), &["project:ab12"], &[]),
        Some(format!("\"{shown}\" would change instance:{INSTANCE}, and the agent could not read which project it is in, so it cannot show that it stays off project:ab12. It did not run."))
    );
    assert!(refusal(
        instance(Some("ab12"), &["compute-01.example.internal"]),
        &["host:compute-01"],
        &[]
    )
    .is_some_and(|r| r
        .contains("on host compute-01.example.internal, which the OpenStack AI agent protects")));
    assert!(
        refusal(instance(Some("ab12"), &[]), &["host:compute-01"], &[])
            .is_some_and(|r| r.contains("could not read which host it is on"))
    );
    assert!(refusal(
        instance(Some("ab12"), &["compute-01"]),
        &[&format!("instance:{INSTANCE}")],
        &[]
    )
    .is_some());
    // A host that is not protected, in a project that is not: nothing to refuse.
    assert_eq!(
        refusal(
            instance(Some("ab12"), &["compute-02"]),
            &["host:compute-01", "project:cd34"],
            &[]
        ),
        None
    );

    // Write targets, on what it read.
    assert_eq!(
        refusal(
            instance(Some("ab12"), &["compute-01"]),
            &[],
            &["project:ab*"]
        ),
        None
    );
    assert_eq!(
        refusal(
            instance(Some("ab12"), &["compute-01"]),
            &[],
            &["host:compute-01"]
        ),
        None
    );
    let outside = refusal(
        instance(Some("ab12"), &["compute-01"]),
        &[],
        &["project:cd34"],
    );
    assert_eq!(
        outside,
        Some(format!("\"{shown}\" would change instance:{INSTANCE}, in project ab12, on host compute-01, which is outside the targets the OpenStack AI agent may change (ONEUPTIME_AI_WRITE_TARGETS=project:cd34). Add it there and restart the agent, or leave this change to a person."))
    );
    // What it could not read is never in scope.
    assert!(refusal(instance(None, &[]), &[], &["project:ab12"]).is_some());
}

#[test]
fn an_entry_that_does_not_say_what_it_is_keeps_the_agent_read_only() {
    for (entry, problem) in [
        ("web-1", Some("\"web-1\" does not say what it is: write project:ID, host:NAME or instance:ID.")),
        ("Instance:ab12", Some("\"Instance:ab12\" does not say what it is: write project:ID, host:NAME or instance:ID.")),
        (":ab12", Some("\":ab12\" does not say what it is: write project:ID, host:NAME or instance:ID.")),
        ("host:bad name", Some("\"host:bad name\" is not a host's name: letters, digits, dots, dashes and underscores, with * for any run of them.")),
        ("instance:my-vm", Some("\"instance:my-vm\" is not an ID: write the ID a list prints (with * for any run of it), because a name can be reused. openstack project show NAME -f value -c id prints a project's.")),
        ("host:compute_01.example", None),
        ("host:*", None),
        ("instance:11111111-*", None),
        ("project:AB12cd", None),
    ] {
        assert_eq!(
            policy::describe_openstack_target_entry_problem(entry).as_deref(),
            problem,
            "{entry}"
        );
    }
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
            "id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
            "secret",
        ),
        ("ONEUPTIME_AI_PROTECTED_TARGETS", "web-1,host:compute-01"),
    ]);
    let config =
        crate::resource_ai::ResourceAiConfig::from_env(&env, Some(AiResourceType::OpenStackCloud));
    assert!(!config.allow_writes);
    assert_eq!(
        config.writes_off_reason.as_deref(),
        Some("ONEUPTIME_AI_PROTECTED_TARGETS: \"web-1\" does not say what it is: write project:ID, host:NAME or instance:ID.")
    );
}

#[test]
fn auto_execution_ladder_always_asks_for_evacuate() {
    let ladder = |command: &str, allowlist: &[String], bypass: bool| {
        ou_resource_policy::evaluate_for_auto_execution(
            AiResourceType::OpenStackCloud,
            command,
            allowlist,
            bypass,
        )
    };
    let cmd = "openstack server evacuate 11111111-1111-4111-8111-111111111111";
    for bypass in [false, true] {
        for allowlist in [vec![], vec![cmd.to_string()]] {
            let eval = ladder(cmd, &allowlist, bypass);
            assert_eq!(
                eval.verdict,
                ou_resource_policy::AutoExecutionVerdict::RequiresApproval
            );
            assert!(eval.requires_human);
        }
    }
    // A safe change runs unattended; a riskier one once allowlisted, or approvals bypassed.
    let enable = "openstack compute service set --enable compute-01 nova-compute";
    assert_eq!(
        ladder(enable, &[], false).verdict,
        ou_resource_policy::AutoExecutionVerdict::AutoApproved
    );
    let hard = "openstack server reboot --hard 11111111-1111-4111-8111-111111111111";
    assert_eq!(
        ladder(hard, &[], false).verdict,
        ou_resource_policy::AutoExecutionVerdict::RequiresApproval
    );
    assert_eq!(
        ladder(hard, &[hard.to_string()], false).verdict,
        ou_resource_policy::AutoExecutionVerdict::AutoApproved
    );
    assert_eq!(
        ladder(hard, &[], true).verdict,
        ou_resource_policy::AutoExecutionVerdict::AutoApproved
    );
}

#[test]
fn change_reach_round_trips_and_masks_user_data() {
    let mut projects = HashMap::new();
    projects.insert("proj-1".to_string(), "ou-research".to_string());
    let reach = build_openstack_change_reach(OpenStackChangeReachInput {
        route: "server evacuate",
        kind: OpenStackReachKind::Changes,
        instances: &[OpenStackReachInstance {
            id: "srv-1".to_string(),
            name: Some("ou-evacuate-research".to_string()),
            project_id: Some("proj-1".to_string()),
            project_name: None,
            host: Some("ou-fake-compute".to_string()),
            status: Some("ACTIVE".to_string()),
        }],
        project_names: &projects,
        hosts: &[OpenStackReachHost {
            name: "ou-fake-compute".to_string(),
            state: Some("down".to_string()),
            status: Some("enabled".to_string()),
            forced_down: Some(false),
            disabled_reason: None,
        }],
        agent: None,
        left_behind: &[],
        is_complete: true,
        problems: &[],
        would_be_refused: None,
    });
    let rendered = render_openstack_change_reach(&reach);
    let parsed = read_openstack_change_reach(&rendered);
    assert_eq!(parsed, Some(reach));

    let masked = mask_secret_fields(
        JsValue::from(json!({
            "id": "srv-1",
            "OS-EXT-SRV-ATTR:user_data": "cGFzc3dvcmQ6IHNlY3JldA==",
            "empty_user_data": "",
            "null_user_data": null
        })),
        &mut SecretNames::new(redact_openstack_text),
        0,
    );
    assert_eq!(masked["OS-EXT-SRV-ATTR:user_data"], "[redacted]");
    assert_eq!(masked["empty_user_data"], "");
    assert!(masked["null_user_data"].is_null());
}

#[derive(Clone)]
struct FakeCloudState {
    base_url: String,
    service_status: Arc<Mutex<String>>,
    write_tokens_seen: Arc<Mutex<Vec<String>>>,
}

#[tokio::test]
async fn live_mock_openstack_read_mask_dry_run_and_enable_write() {
    let listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(_) => return,
    };
    let addr = match listener.local_addr() {
        Ok(a) => a,
        Err(_) => return,
    };
    let base_url = format!("http://{addr}");
    let state = FakeCloudState {
        base_url: base_url.clone(),
        service_status: Arc::new(Mutex::new("disabled".to_string())),
        write_tokens_seen: Arc::new(Mutex::new(Vec::new())),
    };

    let app = Router::new()
        .route(
            "/identity/v3/auth/tokens",
            post(|State(st): State<FakeCloudState>, Json(body): Json<Value>| async move {
                let is_write = body
                    .pointer("/auth/identity/application_credential/id")
                    .and_then(Value::as_str)
                    == Some("write-cred-id");
                let token = if is_write { "write-token" } else { "read-token" };
                let catalog = json!({
                    "token": {
                        "catalog": [
                            { "type": "compute", "endpoints": [{ "interface": "public", "url": format!("{}/compute/v2.1", st.base_url) }] },
                            { "type": "identity", "endpoints": [{ "interface": "public", "url": format!("{}/identity/v3", st.base_url) }] }
                        ]
                    }
                });
                (
                    StatusCode::CREATED,
                    [("x-subject-token", token)],
                    Json(catalog),
                )
            }),
        )
        .route(
            "/compute/v2.1/servers/11111111-1111-4111-8111-111111111111",
            get(|| async {
                Json(json!({
                    "server": {
                        "id": "11111111-1111-4111-8111-111111111111",
                        "name": "ou-user-data",
                        "status": "ACTIVE",
                        "tenant_id": "proj-1",
                        "OS-EXT-SRV-ATTR:host": "compute-01",
                        "OS-EXT-SRV-ATTR:user_data": "c2VjcmV0LXBhc3N3b3Jk"
                    }
                }))
            }),
        )
        .route(
            "/compute/v2.1/servers/detail",
            get(|| async {
                Json(json!({
                    "servers": [{
                        "id": "11111111-1111-4111-8111-111111111111",
                        "name": "ou-user-data",
                        "status": "ACTIVE",
                        "tenant_id": "proj-1",
                        "host_status": "UP",
                        "OS-EXT-SRV-ATTR:host": "compute-01"
                    }]
                }))
            }),
        )
        .route(
            "/compute/v2.1/os-services",
            get(|State(st): State<FakeCloudState>| async move {
                let status = st.service_status.lock().clone();
                Json(json!({
                    "services": [{
                        "id": "1",
                        "binary": "nova-compute",
                        "host": "compute-01",
                        "zone": "nova",
                        "status": status,
                        "state": "up",
                        "forced_down": false,
                        "disabled_reason": "ou rig: planned"
                    }]
                }))
            }),
        )
        .route(
            "/compute/v2.1/os-services/enable",
            put(
                |State(st): State<FakeCloudState>, headers: axum::http::HeaderMap| async move {
                    let tok = headers
                        .get("x-auth-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    st.write_tokens_seen.lock().push(tok.clone());
                    if tok != "write-token" {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    *st.service_status.lock() = "enabled".to_string();
                    Json(json!({ "service": { "status": "enabled" } })).into_response()
                },
            ),
        )
        .route(
            "/identity/v3/projects/proj-1",
            get(|| async {
                Json(json!({ "project": { "id": "proj-1", "name": "ou-research" } }))
            }),
        )
        .with_state(state.clone());

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let clouds_file = match NamedTempFile::new() {
        Ok(f) => f,
        Err(_) => return,
    };
    let clouds_yaml = format!(
        "clouds:\n  devstack-admin:\n    auth:\n      auth_url: {base_url}/identity/v3\n      username: admin\n      password: read-password\n      project_name: admin\n"
    );
    assert!(std::fs::write(clouds_file.path(), clouds_yaml).is_ok());

    let env = EnvSource::from_pairs(vec![
        (
            "OS_CLIENT_CONFIG_FILE",
            clouds_file.path().to_string_lossy().into_owned(),
        ),
        ("ONEUPTIME_AI_OPENSTACK_CLOUD", "devstack-admin".to_string()),
        ("OPENSTACK_CLOUD_NAME", "rig".to_string()),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true".to_string()),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
            "write-cred-id".to_string(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
            "write-cred-secret".to_string(),
        ),
        ("OPENSTACK_AUTH_URL", format!("{base_url}/identity/v3")),
    ]);
    let config = ResourceAiConfig::from_env(&env, Some(AiResourceType::OpenStackCloud));

    // 1. Read server show redacts user_data
    let guarded_read = GuardedCommand {
        resource_type: AiResourceType::OpenStackCloud,
        program: "openstack".to_string(),
        args: vec![
            "server".into(),
            "show".into(),
            "11111111-1111-4111-8111-111111111111".into(),
            "-f".into(),
            "json".into(),
        ],
        argv: vec![
            "openstack".into(),
            "server".into(),
            "show".into(),
            "11111111-1111-4111-8111-111111111111".into(),
            "-f".into(),
            "json".into(),
        ],
        tier: ResourceCommandTier::Read,
        display_command: "openstack server show 11111111-1111-4111-8111-111111111111 -f json"
            .to_string(),
        policy: evaluate_openstack_argv(&[
            "openstack".into(),
            "server".into(),
            "show".into(),
            "11111111-1111-4111-8111-111111111111".into(),
            "-f".into(),
            "json".into(),
        ]),
        timeout_in_ms: 10_000,
    };
    let res = execute_openstack_guarded_command(&config, &env, &guarded_read).await;
    assert!(res.success, "read failed: {:?}", res.error);
    assert!(res.stdout.contains("\"[redacted]\""));
    assert!(!res.stdout.contains("c2VjcmV0LXBhc3N3b3Jk"));

    // 2. Dry-run reports disabled host and zero refusal
    let dry_argv = vec![
        "openstack".into(),
        "dry-run".into(),
        "compute".into(),
        "service".into(),
        "set".into(),
        "--enable".into(),
        "compute-01".into(),
        "nova-compute".into(),
    ];
    let guarded_dry = GuardedCommand {
        resource_type: AiResourceType::OpenStackCloud,
        program: "openstack".to_string(),
        args: dry_argv[1..].to_vec(),
        argv: dry_argv.clone(),
        tier: ResourceCommandTier::Read,
        display_command: render_resource_display_command(&dry_argv),
        policy: evaluate_openstack_argv(&dry_argv),
        timeout_in_ms: 10_000,
    };
    let dry_res = execute_openstack_guarded_command(&config, &env, &guarded_dry).await;
    assert!(dry_res.success, "dry-run failed: {:?}", dry_res.error);
    let reach = read_openstack_change_reach(&dry_res.stdout);
    assert!(reach.is_some());
    if let Some(reach) = reach {
        assert_eq!(reach.hosts.len(), 1);
        assert_eq!(reach.hosts[0].status.as_deref(), Some("disabled"));
        assert!(reach.would_be_refused.is_none());
        assert_eq!(reach.projects.len(), 1);
        assert_eq!(reach.projects[0].name.as_deref(), Some("ou-research"));
    }
    // Service stayed disabled during dry run.
    assert_eq!(*state.service_status.lock(), "disabled");

    // 3. Approved write uses dedicated write token and enables service
    let write_argv = vec![
        "openstack".into(),
        "compute".into(),
        "service".into(),
        "set".into(),
        "--enable".into(),
        "compute-01".into(),
        "nova-compute".into(),
    ];
    let guarded_write = GuardedCommand {
        resource_type: AiResourceType::OpenStackCloud,
        program: "openstack".to_string(),
        args: write_argv[1..].to_vec(),
        argv: write_argv.clone(),
        tier: ResourceCommandTier::SafeWrite,
        display_command: render_resource_display_command(&write_argv),
        policy: evaluate_openstack_argv(&write_argv),
        timeout_in_ms: 10_000,
    };
    let write_res = execute_openstack_guarded_command(&config, &env, &guarded_write).await;
    assert!(write_res.success, "write failed: {:?}", write_res.error);
    assert_eq!(*state.service_status.lock(), "enabled");
    assert_eq!(*state.write_tokens_seen.lock(), vec!["write-token"]);
}
