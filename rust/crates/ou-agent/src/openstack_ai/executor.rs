//! Keystone login, OpenStack service HTTP calls, change-fact readers, and guarded command execution.

use super::*;
use reqwest::Client;

// ---------------------------------------------------------------------------
// Direct HTTP Keystone + OpenStack Service Client
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct KeystoneSession {
    token: String,
    endpoints: HashMap<OpenStackApiService, String>,
}

pub(super) fn build_http_client(
    conn: &OpenStackConnection,
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    let mut builder = crate::framework::agent_http_builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout)
        .danger_accept_invalid_certs(!conn.verify_tls);

    if let Some(ca_path) = &conn.ca_file {
        let pem = fs::read(ca_path)
            .map_err(|e| format!("Failed to read OpenStack CA file {ca_path}: {e}"))?;
        let cert = reqwest::Certificate::from_pem(&pem)
            .map_err(|e| format!("Invalid OpenStack CA certificate {ca_path}: {e}"))?;
        builder = builder.add_root_certificate(cert);
    }

    builder
        .build()
        .map_err(|e| format!("Failed to construct OpenStack HTTP client: {e}"))
}

pub(super) fn build_keystone_auth_body(cred: &OpenStackCredential) -> Value {
    match cred {
        OpenStackCredential::ApplicationCredential { id, secret } => json!({
            "auth": {
                "identity": {
                    "methods": ["application_credential"],
                    "application_credential": {
                        "id": id,
                        "secret": secret
                    }
                }
            }
        }),
        OpenStackCredential::Password {
            username,
            password,
            user_domain_name,
            user_domain_id,
            project_name,
            project_id,
            project_domain_name,
            project_domain_id,
        } => {
            let mut user = Map::new();
            user.insert("name".to_string(), Value::String(username.clone()));
            user.insert("password".to_string(), Value::String(password.clone()));
            if let Some(id) = user_domain_id {
                user.insert("domain".to_string(), json!({ "id": id }));
            } else {
                user.insert(
                    "domain".to_string(),
                    json!({ "name": user_domain_name.as_deref().unwrap_or("Default") }),
                );
            }

            let mut auth = Map::new();
            auth.insert(
                "identity".to_string(),
                json!({
                    "methods": ["password"],
                    "password": { "user": Value::Object(user) }
                }),
            );

            if project_id.is_some() || project_name.is_some() {
                let mut project = Map::new();
                if let Some(pid) = project_id {
                    project.insert("id".to_string(), Value::String(pid.clone()));
                } else if let Some(pname) = project_name {
                    project.insert("name".to_string(), Value::String(pname.clone()));
                    if let Some(pdid) = project_domain_id {
                        project.insert("domain".to_string(), json!({ "id": pdid }));
                    } else {
                        project.insert(
                            "domain".to_string(),
                            json!({ "name": project_domain_name.as_deref().unwrap_or("Default") }),
                        );
                    }
                }
                auth.insert(
                    "scope".to_string(),
                    json!({ "project": Value::Object(project) }),
                );
            }
            json!({ "auth": Value::Object(auth) })
        }
    }
}

pub(super) async fn keystone_login(
    client: &reqwest::Client,
    conn: &OpenStackConnection,
) -> Result<KeystoneSession, String> {
    let url = format!("{}/auth/tokens", conn.auth_url.trim_end_matches('/'));
    let body = build_keystone_auth_body(&conn.credential);
    let resp = client
        .post(&url)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Keystone login failed: {e}"))?;

    let status = resp.status();
    let token = resp
        .headers()
        .get("x-subject-token")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let raw_bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed reading Keystone login body: {e}"))?;
    if !status.is_success() {
        let preview = String::from_utf8_lossy(&raw_bytes);
        return Err(format!(
            "Keystone login returned HTTP {}: {}",
            status.as_u16(),
            redact_openstack_text(preview.trim())
        ));
    }
    let token = token.ok_or_else(|| "Keystone response missing X-Subject-Token".to_string())?;
    let parsed: Value = serde_json::from_slice(&raw_bytes)
        .map_err(|e| format!("Invalid JSON in Keystone login response: {e}"))?;

    let catalog = parsed
        .get("token")
        .and_then(|t| t.get("catalog"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let all_services = [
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

    let mut endpoints = HashMap::new();
    for service in all_services {
        'svc: for wanted_type in service.catalog_types() {
            for entry in &catalog {
                if entry.get("type").and_then(Value::as_str) != Some(*wanted_type) {
                    continue;
                }
                let eps = entry
                    .get("endpoints")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let picked = eps.iter().find(|ep| {
                    let iface_ok = ep.get("interface").and_then(Value::as_str)
                        == Some(conn.endpoint_interface.as_str());
                    let region_ok = conn.region_name.as_deref().is_none_or(|r| {
                        ep.get("region_id")
                            .or_else(|| ep.get("region"))
                            .and_then(Value::as_str)
                            == Some(r)
                    });
                    iface_ok && region_ok
                });
                if let Some(ep_url) = picked.and_then(|e| e.get("url")).and_then(Value::as_str) {
                    endpoints.insert(service, to_service_base_url(service, ep_url));
                    break 'svc;
                }
            }
        }
    }

    Ok(KeystoneSession { token, endpoints })
}

pub(super) struct ServiceResponse {
    status: u16,
    body_text: String,
    json: Option<Value>,
}

pub(super) struct OpenStackServiceCall<'a> {
    pub(super) service: OpenStackApiService,
    pub(super) method: &'a str,
    pub(super) path: &'a str,
    pub(super) query: &'a BTreeMap<String, String>,
    pub(super) extra_headers: &'a BTreeMap<String, String>,
    pub(super) microversion: Option<&'a str>,
    pub(super) body: Option<&'a Value>,
}

pub(super) async fn call_openstack_service(
    client: &reqwest::Client,
    session: &KeystoneSession,
    call: OpenStackServiceCall<'_>,
) -> Result<ServiceResponse, String> {
    let OpenStackServiceCall {
        service,
        method,
        path,
        query,
        extra_headers,
        microversion,
        body,
    } = call;
    let base = session.endpoints.get(&service).ok_or_else(|| {
        format!(
            "Service {} ({}) is not present in the Keystone catalog",
            service.display_name(),
            service.as_str()
        )
    })?;

    let mut url = if path.is_empty() {
        base.clone()
    } else {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    };
    if !query.is_empty() {
        let qs = query
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}={}",
                    utf8_percent_encode(k, URL_ENCODE_SET),
                    utf8_percent_encode(v, URL_ENCODE_SET)
                )
            })
            .collect::<Vec<_>>()
            .join("&");
        url.push('?');
        url.push_str(&qs);
    }

    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    let token_hdr = HeaderValue::from_str(&session.token)
        .map_err(|_| "Keystone token contains invalid HTTP header characters".to_string())?;
    headers.insert("x-auth-token", token_hdr);

    match service {
        OpenStackApiService::Compute => {
            let mv = microversion.unwrap_or(WANTED_COMPUTE_MICROVERSION);
            if let Ok(v) = HeaderValue::from_str(&format!("compute {mv}")) {
                headers.insert("openstack-api-version", v);
            }
            if let Ok(v) = HeaderValue::from_str(mv) {
                headers.insert("x-openstack-nova-api-version", v);
            }
        }
        OpenStackApiService::Volume => {
            if let Ok(v) = HeaderValue::from_str(&format!("volume {VOLUME_MICROVERSION}")) {
                headers.insert("openstack-api-version", v);
            }
        }
        OpenStackApiService::Placement => {
            if let Ok(v) = HeaderValue::from_str(&format!("placement {PLACEMENT_MICROVERSION}")) {
                headers.insert("openstack-api-version", v);
            }
        }
        OpenStackApiService::Sharev2 => {
            if let Ok(v) =
                HeaderValue::from_str(&format!("shared-file-system {MANILA_MICROVERSION}"))
            {
                headers.insert("openstack-api-version", v.clone());
                headers.insert("x-openstack-manila-api-version", v);
            }
        }
        _ => {}
    }

    for (k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }

    let req_method = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|e| format!("Invalid HTTP method {method}: {e}"))?;
    let mut builder = client.request(req_method, &url).headers(headers);
    if let Some(json_body) = body {
        builder = builder.json(json_body);
    }

    let resp = builder
        .send()
        .await
        .map_err(|e| format!("OpenStack {} request failed: {e}", service.display_name()))?;
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.map_err(|e| {
        format!(
            "Failed reading {} response body: {e}",
            service.display_name()
        )
    })?;
    if bytes.len() > MAX_OPENSTACK_RESPONSE_BYTES {
        return Err(format!(
            "{} response exceeded 8 MiB safety limit",
            service.display_name()
        ));
    }
    let body_text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_slice::<Value>(&bytes).ok();
    Ok(ServiceResponse {
        status,
        body_text,
        json,
    })
}

pub(super) fn to_reach_instance(row: &Value) -> OpenStackReachInstance {
    let obj = row.as_object();
    let str_field = |k: &str| {
        obj.and_then(|o| o.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    OpenStackReachInstance {
        id: str_field("id").unwrap_or_default(),
        name: str_field("name"),
        project_id: str_field("tenant_id").or_else(|| str_field("project_id")),
        project_name: None,
        host: str_field("OS-EXT-SRV-ATTR:host").or_else(|| str_field("host")),
        status: str_field("status"),
    }
}

pub(super) struct ChangeFacts {
    instances: Vec<OpenStackReachInstance>,
    live_targets: Vec<OpenStackLiveTarget>,
    hosts: Vec<OpenStackReachHost>,
    on_host: Vec<OpenStackReachInstance>,
    agent: Option<OpenStackReachAgent>,
    is_complete: bool,
    problems: Vec<String>,
}

pub(super) async fn read_host_fact(
    client: &reqwest::Client,
    session: &KeystoneSession,
    host: &str,
    problems: &mut Vec<String>,
) -> OpenStackReachHost {
    let mut query = BTreeMap::new();
    query.insert("host".to_string(), host.to_string());
    query.insert(
        "binary".to_string(),
        OPENSTACK_CHANGEABLE_COMPUTE_SERVICE.to_string(),
    );
    let empty_headers = BTreeMap::new();
    match call_openstack_service(
        client,
        session,
        OpenStackServiceCall {
            service: OpenStackApiService::Compute,
            method: "GET",
            path: "/os-services",
            query: &query,
            extra_headers: &empty_headers,
            microversion: None,
            body: None,
        },
    )
    .await
    {
        Ok(resp) if (200..300).contains(&resp.status) => {
            let row = resp
                .json
                .as_ref()
                .and_then(|j| j.get("services"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_object);
            if let Some(obj) = row {
                OpenStackReachHost {
                    name: host.to_string(),
                    state: obj.get("state").and_then(Value::as_str).map(str::to_string),
                    status: obj
                        .get("status")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    forced_down: obj.get("forced_down").and_then(Value::as_bool),
                    disabled_reason: obj
                        .get("disabled_reason")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                }
            } else {
                problems.push(format!("Nova has no nova-compute on a host called {host}."));
                OpenStackReachHost {
                    name: host.to_string(),
                    state: None,
                    status: None,
                    forced_down: None,
                    disabled_reason: None,
                }
            }
        }
        Ok(resp) => {
            problems.push(format!(
                "Nova /os-services for {host} returned HTTP {}",
                resp.status
            ));
            OpenStackReachHost {
                name: host.to_string(),
                state: None,
                status: None,
                forced_down: None,
                disabled_reason: None,
            }
        }
        Err(err) => {
            problems.push(err);
            OpenStackReachHost {
                name: host.to_string(),
                state: None,
                status: None,
                forced_down: None,
                disabled_reason: None,
            }
        }
    }
}

pub(super) async fn read_instances_on_host(
    client: &reqwest::Client,
    session: &KeystoneSession,
    host: &str,
    problems: &mut Vec<String>,
) -> (Vec<OpenStackReachInstance>, bool) {
    let mut query = BTreeMap::new();
    query.insert("all_tenants".to_string(), "1".to_string());
    query.insert("host".to_string(), host.to_string());
    query.insert("limit".to_string(), OPENSTACK_MAX_LIST_LIMIT.to_string());
    let empty_headers = BTreeMap::new();
    match call_openstack_service(
        client,
        session,
        OpenStackServiceCall {
            service: OpenStackApiService::Compute,
            method: "GET",
            path: "/servers/detail",
            query: &query,
            extra_headers: &empty_headers,
            microversion: None,
            body: None,
        },
    )
    .await
    {
        Ok(resp) if (200..300).contains(&resp.status) => {
            let rows = resp
                .json
                .as_ref()
                .and_then(|j| j.get("servers"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let complete = rows.len() < OPENSTACK_MAX_LIST_LIMIT;
            let filtered = rows
                .iter()
                .map(to_reach_instance)
                .filter(|inst| inst.host.as_deref() == Some(host))
                .collect();
            (filtered, complete)
        }
        Ok(resp) => {
            problems.push(format!(
                "Nova /servers/detail for host {host} returned HTTP {}",
                resp.status
            ));
            (Vec::new(), false)
        }
        Err(err) => {
            problems.push(err);
            (Vec::new(), false)
        }
    }
}

pub(super) async fn read_change_facts(
    client: &reqwest::Client,
    session: &KeystoneSession,
    change: &OpenStackChange,
    for_dry_run: bool,
) -> ChangeFacts {
    let mut facts = ChangeFacts {
        instances: Vec::new(),
        live_targets: Vec::new(),
        hosts: Vec::new(),
        on_host: Vec::new(),
        agent: None,
        is_complete: true,
        problems: Vec::new(),
    };

    if !change.servers.is_empty() {
        let mut seen_hosts: BTreeSet<String> = BTreeSet::new();
        for server_id in &change.servers {
            let path = format!("/servers/{server_id}");
            let empty_map = BTreeMap::new();
            match call_openstack_service(
                client,
                session,
                OpenStackServiceCall {
                    service: OpenStackApiService::Compute,
                    method: "GET",
                    path: &path,
                    query: &empty_map,
                    extra_headers: &empty_map,
                    microversion: None,
                    body: None,
                },
            )
            .await
            {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    if let Some(srv) = resp.json.as_ref().and_then(|j| j.get("server")) {
                        let inst = to_reach_instance(srv);
                        if let Some(h) = &inst.host {
                            seen_hosts.insert(h.clone());
                        }
                        facts.live_targets.push(OpenStackLiveTarget {
                            target: format!("{INSTANCE_TARGET_PREFIX}{}", inst.id),
                            project_id: inst.project_id.clone(),
                            hosts: inst.host.iter().cloned().collect(),
                        });
                        facts.instances.push(inst);
                    } else {
                        facts
                            .problems
                            .push(format!("Nova returned no server object for {server_id}"));
                        facts.is_complete = false;
                    }
                }
                Ok(resp) => {
                    facts.problems.push(format!(
                        "Nova /servers/{server_id} returned HTTP {}",
                        resp.status
                    ));
                    facts.is_complete = false;
                }
                Err(err) => {
                    facts.problems.push(err);
                    facts.is_complete = false;
                }
            }
        }
        if for_dry_run {
            let named_ids: BTreeSet<&str> = change.servers.iter().map(String::as_str).collect();
            for host in seen_hosts {
                let host_fact = read_host_fact(client, session, &host, &mut facts.problems).await;
                facts.hosts.push(host_fact);
                if change.route == "server evacuate" {
                    let (host_instances, complete) =
                        read_instances_on_host(client, session, &host, &mut facts.problems).await;
                    if !complete {
                        facts.is_complete = false;
                    }
                    for inst in host_instances {
                        if !named_ids.contains(inst.id.as_str()) {
                            facts.on_host.push(inst);
                        }
                    }
                }
            }
        }
    } else if let Some(host) = &change.host {
        let host_fact = read_host_fact(client, session, host, &mut facts.problems).await;
        facts.hosts.push(host_fact);
        facts.live_targets.push(OpenStackLiveTarget {
            target: format!("{HOST_TARGET_PREFIX}{host}"),
            project_id: None,
            hosts: vec![host.clone()],
        });
        if for_dry_run {
            let (host_instances, complete) =
                read_instances_on_host(client, session, host, &mut facts.problems).await;
            if !complete {
                facts.is_complete = false;
            }
            facts.on_host = host_instances;
        }
    } else if let Some(agent_id) = &change.agent {
        let path = format!("/agents/{agent_id}");
        let empty_map = BTreeMap::new();
        match call_openstack_service(
            client,
            session,
            OpenStackServiceCall {
                service: OpenStackApiService::Network,
                method: "GET",
                path: &path,
                query: &empty_map,
                extra_headers: &empty_map,
                microversion: None,
                body: None,
            },
        )
        .await
        {
            Ok(resp) if (200..300).contains(&resp.status) => {
                let obj = resp
                    .json
                    .as_ref()
                    .and_then(|j| j.get("agent"))
                    .and_then(Value::as_object);
                let host = obj
                    .and_then(|o| o.get("host"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let binary = obj
                    .and_then(|o| o.get("binary"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                facts.live_targets.push(OpenStackLiveTarget {
                    target: format!("{AGENT_TARGET_PREFIX}{agent_id}"),
                    project_id: None,
                    hosts: host.iter().cloned().collect(),
                });
                facts.agent = Some(OpenStackReachAgent {
                    id: agent_id.clone(),
                    binary,
                    host,
                });
            }
            Ok(resp) => {
                facts.problems.push(format!(
                    "Neutron /agents/{agent_id} returned HTTP {}",
                    resp.status
                ));
                facts.is_complete = false;
            }
            Err(err) => {
                facts.problems.push(err);
                facts.is_complete = false;
            }
        }
    }

    facts
}

pub(super) async fn read_project_names(
    client: &reqwest::Client,
    session: &KeystoneSession,
    project_ids: &[String],
) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for pid in project_ids.iter().take(OPENSTACK_REACH_MAX_LISTED_PROJECTS) {
        let path = format!("/projects/{pid}");
        let empty_map = BTreeMap::new();
        if let Ok(resp) = call_openstack_service(
            client,
            session,
            OpenStackServiceCall {
                service: OpenStackApiService::Identity,
                method: "GET",
                path: &path,
                query: &empty_map,
                extra_headers: &empty_map,
                microversion: None,
                body: None,
            },
        )
        .await
        {
            if (200..300).contains(&resp.status) {
                if let Some(name) = resp
                    .json
                    .as_ref()
                    .and_then(|j| j.get("project"))
                    .and_then(|p| p.get("name"))
                    .and_then(Value::as_str)
                {
                    names.insert(pid.clone(), name.to_string());
                }
            }
        }
    }
    names
}

/// Executes a [`GuardedCommand`] for `AiResourceType::OpenStackCloud` directly against
/// OpenStack REST endpoints using the configured read/write credentials.
pub async fn execute_openstack_guarded_command(
    config: &ResourceAiConfig,
    env: &EnvSource,
    guarded: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    let refused_prefix = refusal_prefix(Some(AiResourceType::OpenStackCloud));
    let parsed = match parse_openstack_argv(&guarded.argv) {
        OpenStackParseOutcome::Allowed(req) => req,
        OpenStackParseOutcome::Denied(reason) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!("{refused_prefix}: {reason}.")),
            };
        }
    };

    let read_conn = match resolve_openstack_read_connection(env) {
        Ok(c) => c,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!("{refused_prefix}: {err}")),
            };
        }
    };

    let timeout = Duration::from_millis(guarded.timeout_in_ms.max(1_000));
    let read_client = match build_http_client(&read_conn, timeout) {
        Ok(c) => c,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };

    let read_session = match keystone_login(&read_client, &read_conn).await {
        Ok(s) => s,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };

    // 1. Dry run (`openstack dry-run <change>`).
    if let Some(inner) = parsed.dry_run_of.as_deref() {
        let Some(change) = inner.change.as_ref() else {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!("{refused_prefix}: dry-run target is not a change")),
            };
        };
        let facts = read_change_facts(&read_client, &read_session, change, true).await;
        let project_ids: Vec<String> = facts
            .instances
            .iter()
            .chain(facts.on_host.iter())
            .filter_map(|i| i.project_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let project_names = read_project_names(&read_client, &read_session, &project_ids).await;

        let inner_argv: Vec<String> = std::iter::once(OPENSTACK_PROGRAM.to_string())
            .chain(guarded.argv.iter().skip(2).cloned())
            .collect();
        let inner_policy = evaluate_openstack_argv(&inner_argv);
        let merged_protected = merge_targets(&[&config.protected_targets]);

        let mut would_be_refused = PrepareGuard::describe_write_refusal(
            config,
            &inner_policy,
            &merged_protected,
            AiResourceType::OpenStackCloud,
        );
        if would_be_refused.is_none() {
            would_be_refused = get_openstack_live_scope_refusal(
                &inner_policy.display_command,
                &facts.live_targets,
                &merged_protected,
                &config.write_targets,
            );
        }
        if would_be_refused.is_none() {
            if let Err(err) = resolve_openstack_write_connection(env, &read_conn) {
                would_be_refused = Some(err);
            }
        }
        if would_be_refused.is_none() && change.route == "server evacuate" {
            if let Some(running) = facts
                .hosts
                .iter()
                .find(|h| h.state.as_deref() == Some("up"))
            {
                would_be_refused = Some(format!(
                    "Nova only takes an evacuation once the instance's host is down, and nova-compute on {} reads up. Evacuating a host that is alive would run an instance twice.",
                    running.name
                ));
            }
        }

        let is_about_instances = !change.servers.is_empty();
        let reach = build_openstack_change_reach(OpenStackChangeReachInput {
            route: &change.route,
            kind: if is_about_instances {
                "changes"
            } else {
                "on-host"
            },
            instances: if is_about_instances {
                &facts.instances
            } else {
                &facts.on_host
            },
            project_names: &project_names,
            hosts: &facts.hosts,
            agent: facts.agent.clone(),
            left_behind: if is_about_instances {
                &facts.on_host
            } else {
                &[]
            },
            is_complete: facts.is_complete,
            problems: &facts.problems,
            would_be_refused,
        });

        let body = format!(
            "Nothing was changed. {}\n{}",
            describe_openstack_change_reach_counts(&reach),
            render_openstack_change_reach(&reach)
        );
        let redacted = redact_openstack_text(&body);
        let (capped, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
        return ResourceCommandExecutionResult {
            success: true,
            exit_code: 0,
            stdout: capped,
            stderr: String::new(),
            truncated,
            error: None,
        };
    }

    // 2. Write change (`SafeWrite` / `RiskyWrite`).
    if let Some(change) = parsed.change.as_ref() {
        return execute_openstack_write_change(OpenStackWriteContext {
            env,
            config,
            guarded,
            parsed: &parsed,
            change,
            read_conn: &read_conn,
            read_client: &read_client,
            read_session: &read_session,
            refused_prefix: &refused_prefix,
            timeout,
        })
        .await;
    }

    // 3. Regular Read route (`GET`).
    execute_openstack_read_route(&read_client, &read_session, &parsed).await
}

struct OpenStackWriteContext<'a> {
    env: &'a EnvSource,
    config: &'a ResourceAiConfig,
    guarded: &'a GuardedCommand,
    parsed: &'a OpenStackApiRequest,
    change: &'a OpenStackChange,
    read_conn: &'a OpenStackConnection,
    read_client: &'a Client,
    read_session: &'a KeystoneSession,
    refused_prefix: &'a str,
    timeout: Duration,
}

async fn execute_openstack_write_change(
    ctx: OpenStackWriteContext<'_>,
) -> ResourceCommandExecutionResult {
    let OpenStackWriteContext {
        env,
        config,
        guarded,
        parsed,
        change,
        read_conn,
        read_client,
        read_session,
        refused_prefix,
        timeout,
    } = ctx;
    let write_conn = match resolve_openstack_write_connection(env, read_conn) {
        Ok(c) => c,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(format!("{refused_prefix}: {err}")),
            };
        }
    };

    let facts = read_change_facts(read_client, read_session, change, false).await;
    if let Some(first_problem) = facts.problems.first() {
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            error: Some(redact_openstack_text(&format!(
                "{refused_prefix}: it could not read what \"{}\" would touch, so it changed nothing. {first_problem}",
                guarded.display_command
            ))),
        };
    }

    let merged_protected = merge_targets(&[&config.protected_targets]);
    if let Some(scope_refusal) = get_openstack_live_scope_refusal(
        &guarded.display_command,
        &facts.live_targets,
        &merged_protected,
        &config.write_targets,
    ) {
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            error: Some(redact_openstack_text(&format!(
                "{refused_prefix}: {scope_refusal}"
            ))),
        };
    }

    let write_client = match build_http_client(&write_conn, timeout) {
        Ok(c) => c,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };
    let write_session = match keystone_login(&write_client, &write_conn).await {
        Ok(s) => s,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };

    let mut lines: Vec<String> = Vec::new();
    for path in &parsed.paths {
        match call_openstack_service(
            &write_client,
            &write_session,
            OpenStackServiceCall {
                service: parsed.service,
                method: &parsed.method,
                path,
                query: &parsed.query,
                extra_headers: &parsed.headers,
                microversion: parsed.microversion.as_deref(),
                body: parsed.body.as_ref(),
            },
        )
        .await
        {
            Ok(resp) if (200..300).contains(&resp.status) => {
                lines.push(format!(
                    "{} {} {} -> HTTP {}",
                    parsed.service.display_name(),
                    parsed.method,
                    path,
                    resp.status
                ));
            }
            Ok(resp) => {
                let msg = format!(
                    "{} {} {} returned HTTP {}: {}",
                    parsed.service.display_name(),
                    parsed.method,
                    path,
                    resp.status,
                    redact_openstack_text(resp.body_text.trim())
                );
                let (capped, truncated) =
                    cap_output_bytes(&lines.join("\n"), MAX_RESOURCE_OUTPUT_BYTES);
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: 1,
                    stdout: capped,
                    stderr: msg.clone(),
                    truncated,
                    error: Some(msg),
                };
            }
            Err(err) => {
                let (capped, truncated) =
                    cap_output_bytes(&lines.join("\n"), MAX_RESOURCE_OUTPUT_BYTES);
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: 1,
                    stdout: capped,
                    stderr: err.clone(),
                    truncated,
                    error: Some(err),
                };
            }
        }
    }

    let redacted = redact_openstack_text(&lines.join("\n"));
    let (capped, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    ResourceCommandExecutionResult {
        success: true,
        exit_code: 0,
        stdout: capped,
        stderr: String::new(),
        truncated,
        error: None,
    }
}

async fn execute_openstack_read_route(
    read_client: &Client,
    read_session: &KeystoneSession,
    parsed: &OpenStackApiRequest,
) -> ResourceCommandExecutionResult {
    let resp = match call_openstack_service(
        read_client,
        read_session,
        OpenStackServiceCall {
            service: parsed.service,
            method: &parsed.method,
            path: &parsed.path,
            query: &parsed.query,
            extra_headers: &parsed.headers,
            microversion: parsed.microversion.as_deref(),
            body: None,
        },
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            return ResourceCommandExecutionResult {
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                error: Some(err),
            };
        }
    };

    if !(200..300).contains(&resp.status) {
        let msg = format!(
            "{} returned HTTP {}: {}",
            parsed.service.display_name(),
            resp.status,
            redact_openstack_text(resp.body_text.trim())
        );
        return ResourceCommandExecutionResult {
            success: false,
            exit_code: 1,
            stdout: String::new(),
            stderr: msg.clone(),
            truncated: false,
            error: Some(msg),
        };
    }

    let rendered = if let Some(json_body) = resp.json {
        let masked_body = mask_secret_fields(&json_body, 0);
        if let Some(list_key) = &parsed.list_key {
            let rows = masked_body
                .as_array()
                .cloned()
                .or_else(|| masked_body.get(list_key).and_then(Value::as_array).cloned())
                .unwrap_or_default();
            let projected = project_list_rows(&parsed.route, &rows);
            let masked_projected = mask_secret_fields(&Value::Array(projected), 0);
            match parsed.format {
                OpenStackOutputFormat::Json => {
                    serde_json::to_string_pretty(&masked_projected).unwrap_or_default()
                }
                OpenStackOutputFormat::Table => {
                    let arr = masked_projected.as_array().cloned().unwrap_or_default();
                    render_table(&arr)
                }
            }
        } else {
            let unwrapped = unwrap_object_answer(&masked_body);
            let masked_unwrapped = mask_secret_fields(&unwrapped, 0);
            serde_json::to_string_pretty(&masked_unwrapped).unwrap_or_default()
        }
    } else {
        resp.body_text
    };

    let redacted = redact_openstack_text(&rendered);
    let (capped, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    ResourceCommandExecutionResult {
        success: true,
        exit_code: 0,
        stdout: capped,
        stderr: String::new(),
        truncated,
        error: None,
    }
}

/// Formats a [`ResourceCommandExecutionResult`] into the `[stdout]` / `[stderr]`
/// wire envelope expected by the server and E2E record rig.
pub fn format_resource_output(result: &ResourceCommandExecutionResult) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !result.stdout.is_empty() {
        parts.push(format!("[stdout]\n{}", result.stdout));
    }
    if !result.stderr.is_empty() {
        parts.push(format!("[stderr]\n{}", result.stderr));
    }
    parts.join("\n")
}
