//! Comprehensive unit & mock-Keystone/Nova/Neutron/Cinder/Placement/Manila HTTP coverage tests
//! for `openstack_ai` and `openstack_ai::executor`.

use super::super::answer::mask_secret_fields;
use super::super::clouds::parse_clouds_yaml;
use super::super::columns::project_list_rows;
use super::super::connection::{
    resolve_openstack_read_connection, resolve_openstack_write_connection, OpenStackCredential,
};
use super::super::session::build_keystone_auth_body;
use super::super::*;
use crate::proxmox_ai::render::SecretNames;
use crate::resource_ai::{evaluate_resource_argv, GuardedCommand, ResourceAiConfig};
use ou_config::js_json::{self, JsValue};
use ou_config::EnvSource;
use ou_resource_policy::openstack::read_openstack_change_reach;
use ou_resource_policy::{tokenize_resource_command, AiResourceType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn mk_guarded(cmd: &str) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(cmd)?;
    let policy = evaluate_resource_argv(AiResourceType::OpenStackCloud, &argv);
    Ok(GuardedCommand {
        resource_type: AiResourceType::OpenStackCloud,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 10_000,
    })
}

async fn start_mock_openstack(
    handler: impl Fn(&str, &str, &str) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let handler = Arc::new(handler);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let raw = String::from_utf8_lossy(&buf[..n]);
                let first_line = raw.lines().next().unwrap_or_default();
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let target = parts.next().unwrap_or("/");
                let body = raw.split("\r\n\r\n").nth(1).unwrap_or_default();
                let (status, headers, resp_body) = h(method, target, body);
                let mut wire = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
                    resp_body.len()
                );
                for (k, v) in headers {
                    wire.push_str(&format!("{k}: {v}\r\n"));
                }
                wire.push_str("\r\n");
                wire.push_str(&resp_body);
                let _ = sock.write_all(wire.as_bytes()).await;
            });
        }
    });
    Ok((base, handle))
}

fn keystone_catalog_json(base: &str) -> String {
    let mk_svc = |ty: &str, suffix: &str| {
        json!({
            "type": ty,
            "endpoints": [{
                "interface": "public",
                "region_id": "RegionOne",
                "url": format!("{base}{suffix}")
            }]
        })
    };
    json!({
        "token": {
            "catalog": [
                mk_svc("compute", "/nova/v2.1"),
                mk_svc("placement", "/placement"),
                mk_svc("network", "/neutron"),
                mk_svc("block-storage", "/cinder/v3"),
                mk_svc("image", "/glance"),
                mk_svc("identity", "/keystone/v3"),
                mk_svc("sharev2", "/manila/v2"),
                mk_svc("dns", "/designate/v2"),
                mk_svc("object-store", "/swift/v1"),
                mk_svc("database", "/trove/v1"),
                mk_svc("metric", "/gnocchi/v1"),
            ]
        }
    })
    .to_string()
}

#[test]
fn openstack_services_yaml_connections_projections_table_and_reach_roundtrip() -> TestResult {
    // 1. All 11 OpenStackApiService methods + to_service_base_url variants
    let all = [
        OpenStackApiService::Compute,
        OpenStackApiService::Placement,
        OpenStackApiService::Network,
        OpenStackApiService::Volume,
        OpenStackApiService::Image,
        OpenStackApiService::Identity,
        OpenStackApiService::Sharev2,
        OpenStackApiService::Dns,
        OpenStackApiService::ObjectStore,
        OpenStackApiService::Database,
        OpenStackApiService::Metric,
    ];
    for svc in all {
        assert!(!svc.as_str().is_empty());
        assert!(!svc.catalog_types().is_empty());
        assert!(!svc.display_name().is_empty());
        let _ = to_service_base_url(svc, "https://os.example:8774");
    }
    assert_eq!(
        to_service_base_url(OpenStackApiService::Compute, "https://os.example/v2"),
        "https://os.example/v2.1"
    );
    assert_eq!(
        to_service_base_url(OpenStackApiService::Compute, "https://os.example/v2.1/"),
        "https://os.example/v2.1"
    );
    assert_eq!(
        to_service_base_url(OpenStackApiService::Network, "https://os.example/v2.0"),
        "https://os.example/v2.0"
    );
    assert_eq!(
        to_service_base_url(OpenStackApiService::Image, "https://os.example/v2"),
        "https://os.example/v2"
    );
    assert_eq!(
        to_service_base_url(OpenStackApiService::Volume, "https://os.example/v3/proj"),
        "https://os.example/v3/proj"
    );
    assert_eq!(
        to_service_base_url(OpenStackApiService::Identity, "https://os.example/v3"),
        "https://os.example/v3"
    );

    // 2. parse_clouds_yaml edge cases + resolve_openstack_read/write_connection
    let yaml = "\
---
# comment
clouds:
  prod:
    region_name: 'Region''One'
    interface: \"public\"
    verify: false
    cacert: /etc/ssl/os.pem # inline comment
    auth:
      auth_url: https://keystone.example:5000
      username: admin
      password: \"secret\\nval\"
      user_domain_id: dom-1
      project_id: proj-1
  staging:
    auth:
      auth_url: https://keystone-stg.example:5000/v3
      application_credential_id: app-id-1
      application_credential_secret: app-sec-1
other_top_level:
  ignored: true
...
";
    let entries = parse_clouds_yaml(yaml)?;
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0].fields.get("region_name").map(String::as_str),
        Some("Region'One")
    );
    assert_eq!(
        entries[0].fields.get("cacert").map(String::as_str),
        Some("/etc/ssl/os.pem")
    );

    let dir = tempfile::tempdir()?;
    let clouds_file = dir.path().join("clouds.yaml");
    std::fs::write(&clouds_file, yaml)?;
    let clouds_path = clouds_file.display().to_string();

    // Multiple clouds without selector -> the file's first
    let env_first = EnvSource::from_pairs([("OS_CLIENT_CONFIG_FILE", clouds_path.as_str())]);
    let first_conn = resolve_openstack_read_connection(&env_first)?;
    assert_eq!(first_conn.auth_url, "https://keystone.example:5000/v3");

    // Unknown cloud name -> error
    let env_unknown = EnvSource::from_pairs([
        ("OS_CLIENT_CONFIG_FILE", clouds_path.as_str()),
        ("ONEUPTIME_AI_OPENSTACK_CLOUD", "missing"),
    ]);
    assert!(resolve_openstack_read_connection(&env_unknown).is_err());

    // Select password-auth cloud `prod` and app-cred cloud `staging`
    let env_prod = EnvSource::from_pairs([
        ("OS_CLIENT_CONFIG_FILE", clouds_path.as_str()),
        ("ONEUPTIME_AI_OPENSTACK_CLOUD", "prod"),
    ]);
    let prod_conn = resolve_openstack_read_connection(&env_prod)?;
    assert_eq!(prod_conn.auth_url, "https://keystone.example:5000/v3");
    // The authority it names is checked against, whatever `verify` says.
    assert!(prod_conn.verify_tls);
    let _ = build_keystone_auth_body(&prod_conn.credential);

    // Password auth with project_name & project_domain_id
    let pw_body = build_keystone_auth_body(&OpenStackCredential::Password {
        username: "u".to_string(),
        password: "p".to_string(),
        user_domain_name: Some("Default".to_string()),
        user_domain_id: None,
        project_name: Some("demo".to_string()),
        project_id: None,
        project_domain_name: None,
        project_domain_id: Some("pdom-1".to_string()),
    });
    assert_eq!(
        pw_body["auth"]["scope"]["project"]["domain"]["id"],
        "pdom-1"
    );

    let env_stg = EnvSource::from_pairs([
        ("OS_CLIENT_CONFIG_FILE", clouds_path.as_str()),
        ("ONEUPTIME_AI_OPENSTACK_CLOUD", "staging"),
    ]);
    let stg_conn = resolve_openstack_read_connection(&env_stg)?;
    assert_eq!(stg_conn.auth_url, "https://keystone-stg.example:5000/v3");

    // Write connection errors (missing id, missing secret, same ID as read) and success
    assert!(resolve_openstack_write_connection(&EnvSource::new(), &stg_conn).is_err());
    assert!(resolve_openstack_write_connection(
        &EnvSource::from_pairs([(
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
            "w1"
        )]),
        &stg_conn
    )
    .is_err());
    assert!(resolve_openstack_write_connection(
        &EnvSource::from_pairs([
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
                "app-id-1"
            ),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
                "sec"
            ),
        ]),
        &stg_conn
    )
    .is_err());
    let wconn = resolve_openstack_write_connection(
        &EnvSource::from_pairs([
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
                "write-id",
            ),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
                "write-sec",
            ),
        ]),
        &stg_conn,
    )?;
    assert_eq!(wconn.auth_url, stg_conn.auth_url);

    // Empty clouds.yaml & missing credentials cloud
    let empty_clouds = dir.path().join("empty.yaml");
    std::fs::write(&empty_clouds, "clouds:\n")?;
    assert!(resolve_openstack_read_connection(&EnvSource::from_pairs([(
        "OS_CLIENT_CONFIG_FILE",
        empty_clouds.display().to_string().as_str()
    )]))
    .is_err());
    let nocred_clouds = dir.path().join("nocred.yaml");
    std::fs::write(
        &nocred_clouds,
        "clouds:\n  only:\n    auth:\n      auth_url: https://k.example/v3\n",
    )?;
    assert!(resolve_openstack_read_connection(&EnvSource::from_pairs([(
        "OS_CLIENT_CONFIG_FILE",
        nocred_clouds.display().to_string().as_str()
    )]))
    .is_err());
    // App-cred env missing auth_url & invalid auth_url
    assert!(resolve_openstack_read_connection(&EnvSource::from_pairs([
        ("ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID", "id"),
        ("ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET", "s"),
    ]))
    .is_err());
    assert!(resolve_openstack_read_connection(&EnvSource::from_pairs([
        ("ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID", "id"),
        ("ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET", "s"),
        ("ONEUPTIME_AI_OPENSTACK_AUTH_URL", "ftp://bad"),
    ]))
    .is_err());

    // 3. project_list_rows across all routes & power_state codes
    let servers: Vec<Value> = [0u64, 1, 3, 4, 6, 7, 99]
        .iter()
        .map(|ps| {
            json!({
                "id": format!("s-{ps}"),
                "name": format!("srv-{ps}"),
                "status": "ACTIVE",
                "OS-EXT-STS:task_state": null,
                "OS-EXT-STS:power_state": ps,
                "OS-EXT-SRV-ATTR:host": "compute-01",
                "OS-EXT-SRV-ATTR:hypervisor_hostname": "compute-01.local",
                "host_status": "UP",
                "OS-EXT-AZ:availability_zone": "nova",
                "tenant_id": "p1",
                "flavor": {"original_name": "m1.small"},
                "updated": "2026-01-01T00:00:00Z",
                "locked": false,
                "fault": {"message": "none"}
            })
        })
        .collect();
    let projected = |route: &str, rows: &[Value]| {
        let rows: Vec<JsValue> = rows.iter().map(JsValue::from).collect();
        project_list_rows(route, &rows)
    };
    let proj_s = projected("server list", &servers);
    assert_eq!(proj_s[0]["power_state"], "NOSTATE");
    assert_eq!(proj_s[1]["power_state"], "Running");
    assert_eq!(proj_s[2]["power_state"], "Paused");
    assert_eq!(proj_s[3]["power_state"], "Shutdown");
    assert_eq!(proj_s[4]["power_state"], "Crashed");
    assert_eq!(proj_s[5]["power_state"], "Suspended");
    assert_eq!(proj_s[6]["power_state"], json!(99));

    assert_eq!(
        projected(
            "server event list",
            &[json!({"action": "reboot", "request_id": "r1"})]
        )
        .len(),
        1
    );
    assert_eq!(
        projected(
            "compute service list",
            &[json!({"id": 1, "binary": "nova-compute", "host": "h1"})]
        )
        .len(),
        1
    );
    assert_eq!(
        projected("hypervisor list", &[json!({"id": 1, "hypervisor_hostname": "h1", "service": {"host": "h1", "disabled_reason": "maint"}})]).len(),
        1
    );
    assert_eq!(
        projected(
            "resource provider list",
            &[json!({"uuid": "rp-1", "name": "h1", "generation": 2})]
        )[0]["id"],
        "rp-1"
    );
    assert_eq!(
        projected(
            "network agent list",
            &[json!({"id": "a1", "binary": "neutron-openvswitch-agent", "alive": true})]
        )
        .len(),
        1
    );
    assert_eq!(
        projected(
            "volume service list",
            &[json!({"binary": "cinder-volume", "host": "h1", "state": "up"})]
        )
        .len(),
        1
    );
    assert_eq!(projected("other route", &[json!({"x": 1})]).len(), 1);

    // 4. mask_secret_fields depth limit & array handling + format_resource_output
    let mut deep = json!({"a": 1});
    for _ in 0..36 {
        deep = json!({"nested": deep});
    }
    let masked = mask_secret_fields(
        JsValue::from(json!([deep, {"password": "s", "empty_secret": ""}])),
        &mut SecretNames::new(redact_openstack_text),
        0,
    );
    assert!(js_json::stringify(&masked).contains(OPENSTACK_REDACTED_MARKER));
    let fmt = format_resource_output(&ResourceCommandExecutionResult {
        success: false,
        exit_code: 1,
        stdout: "out".to_string(),
        stderr: "err".to_string(),
        truncated: false,
        error: None,
    });
    assert!(fmt.contains("[stdout]\nout") && fmt.contains("[stderr]\nerr"));

    // 5. Reach build, describe, render, read roundtrip with hosts, agent, left_behind, problems, would_be_refused
    let inst1 = OpenStackReachInstance {
        id: "11111111-1111-4111-8111-111111111111".to_string(),
        name: Some("web-1".to_string()),
        project_id: Some("proj-1".to_string()),
        project_name: None,
        host: Some("compute-01".to_string()),
        status: Some("ACTIVE".to_string()),
    };
    let inst2 = OpenStackReachInstance {
        id: "22222222-2222-4222-8222-222222222222".to_string(),
        name: Some("db-1".to_string()),
        project_id: Some("proj-2".to_string()),
        project_name: None,
        host: Some("compute-01".to_string()),
        status: Some("SHUTOFF".to_string()),
    };
    let mut pnames = HashMap::new();
    pnames.insert("proj-1".to_string(), "Payments".to_string());
    let reach = build_openstack_change_reach(OpenStackChangeReachInput {
        route: "server evacuate",
        kind: OpenStackReachKind::Changes,
        instances: &[inst1],
        project_names: &pnames,
        hosts: &[OpenStackReachHost {
            name: "compute-01".to_string(),
            state: Some("down".to_string()),
            status: Some("disabled".to_string()),
            forced_down: Some(true),
            disabled_reason: Some("hardware fault".to_string()),
        }],
        agent: Some(OpenStackReachAgent {
            id: "agent-1".to_string(),
            binary: Some("neutron-l3-agent".to_string()),
            host: Some("net-01".to_string()),
        }),
        left_behind: &[inst2],
        is_complete: false,
        problems: &["Nova partial list".to_string()],
        would_be_refused: Some("Host is protected".to_string()),
    });
    let desc = describe_openstack_change_reach_counts(&reach);
    assert!(desc.contains("at least 1 instance"), "{desc}");
    let rendered = render_openstack_change_reach(&reach);
    let parsed = read_openstack_change_reach(&rendered).ok_or("parse reach")?;
    assert_eq!(parsed.route, "server evacuate");
    assert_eq!(parsed.hosts.len(), 1);
    assert_eq!(parsed.left_behind.len(), 1);
    assert_eq!(parsed.problems.len(), 1);
    assert_eq!(
        parsed.would_be_refused.as_deref(),
        Some("Host is protected")
    );
    assert!(read_openstack_change_reach("unrelated text").is_none());

    // Exercise parse_openstack_argv Denied path
    assert!(matches!(
        parse_openstack_argv(&[
            "openstack".to_string(),
            "server".to_string(),
            "delete".to_string()
        ]),
        OpenStackParseOutcome::Denied(_)
    ));
    Ok(())
}

#[tokio::test]
async fn openstack_executor_end_to_end_reads_dry_runs_writes_and_errors() -> TestResult {
    let srv_id = "11111111-1111-4111-8111-111111111111";
    let other_srv = "22222222-2222-4222-8222-222222222222";
    let agent_id = "33333333-3333-4333-8333-333333333333";

    let host_state = Arc::new(parking_lot::Mutex::new("up".to_string()));
    let hs = Arc::clone(&host_state);
    let base_holder = Arc::new(parking_lot::Mutex::new(String::new()));
    let bh = Arc::clone(&base_holder);

    let (base, handle) = start_mock_openstack(move |method, target, body| {
        let base = bh.lock().clone();
        if target == "/v3/auth/tokens" {
            if body.contains("bad-secret") {
                return (401, vec![], r#"{"error":{"message":"Unauthorized"}}"#.to_string());
            }
            if body.contains("no-token-hdr") {
                return (201, vec![], keystone_catalog_json(&base));
            }
            return (
                201,
                vec![("X-Subject-Token".to_string(), "fernet-tok-123".to_string())],
                keystone_catalog_json(&base),
            );
        }
        if target.starts_with("/nova/v2.1/servers/detail") {
            return (
                200,
                vec![],
                json!({
                    "servers": [
                        {"id": srv_id, "name": "web-1", "status": "ACTIVE", "tenant_id": "p1", "OS-EXT-SRV-ATTR:host": "compute-01", "OS-EXT-STS:power_state": 1, "OS-EXT-SRV-ATTR:user_data": "topsecret"},
                        {"id": other_srv, "name": "db-1", "status": "ACTIVE", "tenant_id": "p2", "OS-EXT-SRV-ATTR:host": "compute-01", "OS-EXT-STS:power_state": 1}
                    ]
                })
                .to_string(),
            );
        }
        if target == format!("/nova/v2.1/servers/{srv_id}") && method == "GET" {
            return (
                200,
                vec![],
                json!({
                    "server": {
                        "id": srv_id,
                        "name": "web-1",
                        "status": "ACTIVE",
                        "tenant_id": "p1",
                        "OS-EXT-SRV-ATTR:host": "compute-01",
                        "OS-EXT-SRV-ATTR:user_data": "should-be-masked"
                    }
                })
                .to_string(),
            );
        }
        if target == format!("/nova/v2.1/servers/{srv_id}/action") && method == "POST" {
            return (202, vec![], String::new());
        }
        if target.starts_with("/nova/v2.1/os-services") && method == "GET" {
            if target.contains("ghost-host") {
                return (200, vec![], json!({"services": []}).to_string());
            }
            let st = hs.lock().clone();
            return (
                200,
                vec![],
                json!({
                    "services": [{
                        "id": 10,
                        "binary": "nova-compute",
                        "host": "compute-01",
                        "state": st,
                        "status": "enabled",
                        "forced_down": false
                    }]
                })
                .to_string(),
            );
        }
        if target.starts_with("/nova/v2.1/os-services") && method == "PUT" {
            if body.contains("ghost-host") {
                return (
                    404,
                    vec![],
                    json!({"itemNotFound": {"code": 404, "message": "Compute host ghost-host could not be found."}}).to_string(),
                );
            }
            return (200, vec![], json!({"service": {"status": "disabled"}}).to_string());
        }
        if target.starts_with("/cinder/v3/os-services") {
            return (
                200,
                vec![],
                json!({"services": [{"binary": "cinder-volume", "host": "vol-1", "state": "up"}]}).to_string(),
            );
        }
        if target.starts_with("/placement/resource_providers") {
            return (
                200,
                vec![],
                json!({"resource_providers": [{"uuid": "rp-1", "name": "compute-01", "generation": 1}]}).to_string(),
            );
        }
        if target.starts_with("/manila/v2/services") {
            return (200, vec![], json!({"services": []}).to_string());
        }
        if target == format!("/neutron/v2.0/agents/{agent_id}") {
            if method == "PUT" {
                return (200, vec![], json!({"agent": {"id": agent_id, "admin_state_up": false}}).to_string());
            }
            return (
                200,
                vec![],
                json!({"agent": {"id": agent_id, "binary": "neutron-l3-agent", "host": "net-01"}}).to_string(),
            );
        }
        if target.starts_with("/keystone/v3/projects/") {
            return (
                200,
                vec![],
                json!({"project": {"id": "p1", "name": "Payments"}}).to_string(),
            );
        }
        (404, vec![], r#"{"error":"not found"}"#.to_string())
    })
    .await?;
    *base_holder.lock() = base.clone();

    let env = EnvSource::from_pairs([
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            format!("{base}/v3").as_str(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            "read-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            "read-sec",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
            "write-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
            "write-sec",
        ),
        ("ONEUPTIME_AI_OPENSTACK_REGION", "RegionOne"),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
    ]);
    let cfg = ResourceAiConfig::from_env(&env, Some(AiResourceType::OpenStackCloud));

    // 1. Read routes: table, json, show (unwrapped + secret masked), volume, placement, manila, 404 error
    let r_tbl =
        execute_openstack_guarded_command(&cfg, &env, &mk_guarded("openstack server list")?).await;
    assert!(r_tbl.success, "{r_tbl:?}");
    assert!(r_tbl.stdout.contains("web-1") && !r_tbl.stdout.contains("topsecret"));

    let r_json = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded("openstack server list -f json")?,
    )
    .await;
    assert!(r_json.success, "{r_json:?}");
    assert!(r_json.stdout.contains("\"power_state\": \"Running\""));

    let r_show = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded(&format!("openstack server show {srv_id}"))?,
    )
    .await;
    assert!(r_show.success, "{r_show:?}");
    assert!(r_show.stdout.contains("[redacted]") && !r_show.stdout.contains("should-be-masked"));

    let r_vol = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded("openstack volume service list")?,
    )
    .await;
    assert!(r_vol.success, "{r_vol:?}");
    let r_rp = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded("openstack resource provider list")?,
    )
    .await;
    assert!(r_rp.success, "{r_rp:?}");
    let r_manila =
        execute_openstack_guarded_command(&cfg, &env, &mk_guarded("openstack share service list")?)
            .await;
    assert!(r_manila.success, "{r_manila:?}");
    assert_eq!(r_manila.stdout, "[No services in this answer.]");

    // 2. Dry runs: evacuate while host is up (wouldBeRefused), evacuate while host is down (lists left-behind), host disable, network agent disable
    let dr_up = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded(&format!("openstack dry-run server evacuate {srv_id}"))?,
    )
    .await;
    assert!(dr_up.success, "{dr_up:?}");
    assert!(
        dr_up
            .stdout
            .contains("evacuation once the instance's host is down"),
        "{}",
        dr_up.stdout
    );

    *host_state.lock() = "down".to_string();
    let dr_down = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded(&format!("openstack dry-run server evacuate {srv_id}"))?,
    )
    .await;
    assert!(dr_down.success, "{dr_down:?}");
    assert!(dr_down.stdout.contains("left-behind"), "{}", dr_down.stdout);

    let dr_host = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded("openstack dry-run compute service set --disable --disable-reason maint compute-01 nova-compute")?,
    )
    .await;
    assert!(dr_host.success, "{dr_host:?}");
    assert!(
        dr_host.stdout.contains("kind on-host"),
        "{}",
        dr_host.stdout
    );

    let dr_agent = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded(&format!(
            "openstack dry-run network agent set --disable {agent_id}"
        ))?,
    )
    .await;
    assert!(dr_agent.success, "{dr_agent:?}");
    assert!(dr_agent.stdout.contains("agent "), "{}", dr_agent.stdout);

    // 3. Live write changes: server reboot, compute service disable, network agent disable
    let w_reboot = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded(&format!("openstack server reboot --soft {srv_id}"))?,
    )
    .await;
    assert!(w_reboot.success, "{w_reboot:?}");
    assert!(w_reboot.stdout.contains("HTTP 202"));

    let w_agent = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded(&format!("openstack network agent set --disable {agent_id}"))?,
    )
    .await;
    assert!(w_agent.success, "{w_agent:?}");

    // 4. Write refusals: missing write creds, protected target, fact-read problem (missing host), denied argv, Keystone 401/missing header, bad CA file
    let env_no_write = EnvSource::from_pairs([
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            format!("{base}/v3").as_str(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            "read-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            "read-sec",
        ),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
    ]);
    let w_nocred = execute_openstack_guarded_command(
        &cfg,
        &env_no_write,
        &mk_guarded(&format!("openstack server reboot --soft {srv_id}"))?,
    )
    .await;
    assert!(!w_nocred.success);

    let mut cfg_prot = cfg.clone();
    cfg_prot.protected_targets = vec![format!("instance:{srv_id}")];
    let w_prot = execute_openstack_guarded_command(
        &cfg_prot,
        &env,
        &mk_guarded(&format!("openstack server reboot --soft {srv_id}"))?,
    )
    .await;
    assert!(!w_prot.success);

    let w_ghost = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded("openstack compute service set --disable --disable-reason maint ghost-host nova-compute")?,
    )
    .await;
    // Nova says it, not a read made first: whether its host is there is nothing the lists of
    // protected and write targets are compared with, and reading it takes an administrator.
    assert!(!w_ghost.success);
    assert!(
        w_ghost
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Compute host ghost-host could not be found."),
        "{:?}",
        w_ghost.error
    );

    // Denied command
    let denied_g = mk_guarded("openstack server delete 11111111-1111-4111-8111-111111111111")?;
    let r_denied = execute_openstack_guarded_command(&cfg, &env, &denied_g).await;
    assert!(!r_denied.success);

    // Keystone 401 & missing X-Subject-Token & missing CA file
    for (sec, expected) in [
        (
            "bad-secret",
            "refused the credential in ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
        ),
        ("no-token-hdr", "is not Keystone"),
    ] {
        let e = EnvSource::from_pairs([
            (
                "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
                format!("{base}/v3").as_str(),
            ),
            (
                "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
                "read-id",
            ),
            ("ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET", sec),
        ]);
        let r = execute_openstack_guarded_command(&cfg, &e, &mk_guarded("openstack server list")?)
            .await;
        assert!(!r.success);
        assert!(
            r.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            r.error
        );
    }
    let e_bad_ca = EnvSource::from_pairs([
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            format!("{base}/v3").as_str(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            "read-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            "read-sec",
        ),
        ("ONEUPTIME_AI_OPENSTACK_CA_FILE", "/nonexistent/ca.pem"),
    ]);
    let r_ca =
        execute_openstack_guarded_command(&cfg, &e_bad_ca, &mk_guarded("openstack server list")?)
            .await;
    assert!(!r_ca.success);
    assert!(r_ca
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("Could not read the CA file /nonexistent/ca.pem (ENOENT)"));

    // Non-existent server returns HTTP 404 cleanly on read
    let r_404 = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded("openstack server show 99999999-9999-4999-8999-999999999999")?,
    )
    .await;
    assert!(!r_404.success);
    assert_eq!(r_404.exit_code, 1);

    // Missing service in Keystone catalog returns clean error
    let (empty_base, empty_handle) = start_mock_openstack(|_, _, _| {
        (
            201,
            vec![("X-Subject-Token".to_string(), "tok-empty".to_string())],
            r#"{"token":{"catalog":[]}}"#.to_string(),
        )
    })
    .await?;
    let env_empty_cat = EnvSource::from_pairs([
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            format!("{empty_base}/v3").as_str(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            "read-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            "read-sec",
        ),
    ]);
    let r_nosvc = execute_openstack_guarded_command(
        &cfg,
        &env_empty_cat,
        &mk_guarded("openstack server list")?,
    )
    .await;
    assert!(!r_nosvc.success);
    assert!(r_nosvc
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("empty catalog"));
    empty_handle.abort();

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn openstack_executor_error_paths_ca_validation_facts_failures_and_write_errors() -> TestResult
{
    let base_cell: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
    let base_for_srv = Arc::clone(&base_cell);
    // Mock server that injects 500s / missing objects / 409 / plain text / write 401
    let (err_base, err_handle) = start_mock_openstack(move |method, path, body| {
        let base = base_for_srv.get().map(String::as_str).unwrap_or_default();
        if path == "/v3/auth/tokens" {
            if body.contains("\"write-bad\"") {
                return (401, vec![], r#"{"error":{"message":"invalid write cred"}}"#.to_string());
            }
            return (
                201,
                vec![("X-Subject-Token".to_string(), "tok-err".to_string())],
                keystone_catalog_json(base),
            );
        }
        if path.starts_with("/nova/v2.1/servers/11111111") && method == "GET" {
            // Valid 200 with missing "server" wrapper
            return (200, vec![], "{}".to_string());
        }
        if path.starts_with("/nova/v2.1/servers/22222222") && method == "GET" {
            return (500, vec![], "nova failed".to_string());
        }
        if path.starts_with("/nova/v2.1/servers/33333333") && method == "GET" {
            return (
                200,
                vec![],
                json!({"server": {"id": "33333333-3333-4333-8333-333333333333", "name": "web", "status": "ACTIVE", "OS-EXT-SRV-ATTR:host": "compute-bad", "tenant_id": "p1"}}).to_string(),
            );
        }
        if path.starts_with("/nova/v2.1/servers/33333333") && method == "POST" {
            return (409, vec![], r#"{"conflictingRequest":{"message":"locked"}}"#.to_string());
        }
        if path.starts_with("/nova/v2.1/os-services") || path.starts_with("/nova/v2.1/servers/detail") {
            return (500, vec![], "nova down".to_string());
        }
        if path.starts_with("/neutron/v2.0/agents/") {
            return (500, vec![], "neutron down".to_string());
        }
        if path.starts_with("/cinder/") || path.starts_with("/placement/") || path.starts_with("/manila/") {
            return (200, vec![], "plain-text-answer".to_string());
        }
        (404, vec![], "not found".to_string())
    })
    .await?;
    let _ = base_cell.set(err_base.clone());

    let mut cfg =
        ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::OpenStackCloud));
    cfg.allow_writes = true;
    let env = EnvSource::from_pairs([
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            format!("{err_base}/v3").as_str(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            "read-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            "read-sec",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
            "write-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
            "write-sec",
        ),
    ]);

    // 1. Invalid PEM in CA file
    let tmp = tempfile::tempdir()?;
    let bad_pem = tmp.path().join("bad.pem");
    std::fs::write(&bad_pem, "not a pem cert")?;
    let bad_ca_env = EnvSource::from_pairs([
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            format!("{err_base}/v3").as_str(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            "read-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            "read-sec",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_CA_FILE",
            bad_pem.display().to_string().as_str(),
        ),
    ]);
    let r_bad_pem =
        execute_openstack_guarded_command(&cfg, &bad_ca_env, &mk_guarded("openstack server list")?)
            .await;
    assert!(!r_bad_pem.success);

    // 2. Missing read credentials
    let r_nocreds = execute_openstack_guarded_command(
        &cfg,
        &EnvSource::new(),
        &mk_guarded("openstack server list")?,
    )
    .await;
    assert!(!r_nocreds.success);

    // 3. Read non-JSON plain text + Volume / Placement / Sharev2 microversion header branches
    for cmd in [
        "openstack volume service list",
        "openstack resource provider list",
        "openstack share service list",
    ] {
        let r = execute_openstack_guarded_command(&cfg, &env, &mk_guarded(cmd)?).await;
        assert_eq!((r.success, r.exit_code), (false, 1), "{cmd}: {r:?}");
        assert!(r.stdout.contains("plain-text-answer"));
        let why = r.error.unwrap_or_default();
        assert!(why.contains("its answer is not JSON"), "{why}");
    }

    // 4. Dry-run fact collection errors: missing "server" key, Nova 500, host & on-host 500, Neutron agent 500
    for cmd in [
        "openstack dry-run server reboot --soft 11111111-1111-4111-8111-111111111111",
        "openstack dry-run server reboot --soft 22222222-2222-4222-8222-222222222222",
        "openstack dry-run server evacuate 33333333-3333-4333-8333-333333333333",
        "openstack dry-run compute service set --disable --disable-reason maint compute-bad nova-compute",
        "openstack dry-run network agent set --disable 44444444-4444-4444-8444-444444444444",
    ] {
        let r = execute_openstack_guarded_command(&cfg, &env, &mk_guarded(cmd)?).await;
        assert!(r.success, "{cmd}: {r:?}");
        assert!(r.stdout.contains("oneuptime-openstack-reach"), "{cmd}: {}", r.stdout);
    }

    // 5. Write change with bad write credentials -> which of the settings holds them
    let bad_write_env = EnvSource::from_pairs([
        (
            "ONEUPTIME_AI_OPENSTACK_AUTH_URL",
            format!("{err_base}/v3").as_str(),
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
            "read-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
            "read-sec",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
            "write-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
            "write-bad",
        ),
    ]);
    let r_w401 = execute_openstack_guarded_command(
        &cfg,
        &bad_write_env,
        &mk_guarded("openstack server reboot --soft 33333333-3333-4333-8333-333333333333")?,
    )
    .await;
    assert!(!r_w401.success);
    assert!(r_w401.error.as_deref().unwrap_or_default().contains(
        "refused the credential in ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID"
    ));

    // 6. Write change with Nova POST HTTP 409 conflict
    let r_w409 = execute_openstack_guarded_command(
        &cfg,
        &env,
        &mk_guarded("openstack server reboot --soft 33333333-3333-4333-8333-333333333333")?,
    )
    .await;
    assert!(!r_w409.success);
    assert_eq!(r_w409.exit_code, 1);
    assert!(r_w409
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("HTTP 409"));

    // 7. Unparseable command refusal
    let mut bad_g = mk_guarded("openstack server list")?;
    bad_g.argv = vec!["openstack".to_string(), "bogus".to_string()];
    let r_bad = execute_openstack_guarded_command(&cfg, &env, &bad_g).await;
    assert!(!r_bad.success);

    err_handle.abort();
    Ok(())
}
