//! Keystone login, OpenStack service HTTP calls, change-fact readers, and guarded command execution.

use super::*;
use ou_resource_policy::openstack::OpenStackChangeReach;
use reqwest::Client;
use tokio::time::Instant;

/// How much of a service's own words about a refusal is said.
const MAX_API_MESSAGE_CHARS: usize = 500;

// ---------------------------------------------------------------------------
// Direct HTTP Keystone + OpenStack Service Client
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct KeystoneSession {
    token: String,
    endpoints: HashMap<OpenStackApiService, String>,
    /// Where they are, and every region of the cloud.
    region: Option<String>,
    regions: BTreeSet<String>,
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

    let region_of =
        |endpoint: &Value| text_of(endpoint, "region_id").or_else(|| text_of(endpoint, "region"));
    let regions: BTreeSet<String> = catalog
        .iter()
        .filter_map(|entry| entry.get("endpoints")?.as_array())
        .flatten()
        .filter_map(region_of)
        .collect();
    let region = conn
        .region_name
        .clone()
        .or_else(|| regions.first().cloned());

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
                    iface_ok && (region.is_none() || region_of(ep) == region)
                });
                if let Some(ep_url) = picked.and_then(|e| e.get("url")).and_then(Value::as_str) {
                    endpoints.insert(service, to_service_base_url(service, ep_url));
                    break 'svc;
                }
            }
        }
    }

    Ok(KeystoneSession {
        token,
        endpoints,
        region,
        regions,
    })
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

/// Why a call got no answer.
struct NoAnswer {
    message: String,
    /// Whether the request went out: the cloud may then have done what it asks.
    may_have_been_sent: bool,
}

/// What stops a call before anything of it is sent.
impl From<String> for NoAnswer {
    fn from(message: String) -> Self {
        Self {
            message,
            may_have_been_sent: false,
        }
    }
}

pub(super) async fn call_openstack_service(
    client: &reqwest::Client,
    session: &KeystoneSession,
    call: OpenStackServiceCall<'_>,
) -> Result<ServiceResponse, String> {
    send_openstack_call(client, session, call)
        .await
        .map_err(|no_answer| no_answer.message)
}

async fn send_openstack_call(
    client: &reqwest::Client,
    session: &KeystoneSession,
    call: OpenStackServiceCall<'_>,
) -> Result<ServiceResponse, NoAnswer> {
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
        let name = format!("{} ({})", service.display_name(), service.as_str());
        let Some(region) = &session.region else {
            return format!("Service {name} is not present in the Keystone catalog");
        };
        let regions: Vec<&str> = session.regions.iter().map(String::as_str).collect();
        format!(
            "Service {name} is not present in the Keystone catalog of region {region}. Regions in the catalog: {}. Name another with --os-region-name.",
            regions.join(", ")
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

    let resp = builder.send().await.map_err(|e| NoAnswer {
        may_have_been_sent: !(e.is_connect() || e.is_builder()),
        message: format!("OpenStack {} request failed: {e}", service.display_name()),
    })?;
    let after_it_was_sent = |message: String| NoAnswer {
        message,
        may_have_been_sent: true,
    };
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.map_err(|e| {
        after_it_was_sent(format!(
            "Failed reading {} response body: {e}",
            service.display_name()
        ))
    })?;
    if bytes.len() > MAX_OPENSTACK_RESPONSE_BYTES {
        return Err(after_it_was_sent(format!(
            "{} response exceeded 8 MiB safety limit",
            service.display_name()
        )));
    }
    let body_text = String::from_utf8_lossy(&bytes).into_owned();
    let json = serde_json::from_slice::<Value>(&bytes).ok();
    Ok(ServiceResponse {
        status,
        body_text,
        json,
    })
}

/// The text `key` of `row`, where it has one.
fn text_of(row: &Value, key: &str) -> Option<String> {
    let text = row.get(key).and_then(Value::as_str)?;
    (!text.is_empty()).then(|| text.to_string())
}

pub(super) fn to_reach_instance(row: &Value) -> OpenStackReachInstance {
    OpenStackReachInstance {
        id: text_of(row, "id").unwrap_or_default(),
        name: text_of(row, "name"),
        project_id: text_of(row, "tenant_id").or_else(|| text_of(row, "project_id")),
        project_name: None,
        host: text_of(row, "OS-EXT-SRV-ATTR:host").or_else(|| text_of(row, "host")),
        status: text_of(row, "status"),
    }
}

/// What a change names, as the agent just read it.
#[derive(Default)]
struct ChangeFacts {
    instances: Vec<OpenStackReachInstance>,
    live_targets: Vec<OpenStackLiveTarget>,
    hosts: Vec<OpenStackReachHost>,
    /// What their host holds: everything, or only what the change does not name.
    on_host: Vec<OpenStackReachInstance>,
    agent: Option<OpenStackReachAgent>,
    /// What could not be read, and whether that leaves instances out.
    problems: Vec<String>,
    is_incomplete: bool,
}

impl ChangeFacts {
    /// Keeps why a read failed that says which instances a change touches.
    fn miss(&mut self, problem: String) {
        self.problems.push(problem);
        self.is_incomplete = true;
    }
}

/// The reads a change and its dry run make, with the read credential, until `deadline`.
struct ChangeReader<'a> {
    client: &'a Client,
    session: &'a KeystoneSession,
    deadline: Instant,
}

impl ChangeReader<'_> {
    /// What `service` answers `GET path`, or why that is not known.
    async fn get(
        &self,
        service: OpenStackApiService,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Value, String> {
        let query: BTreeMap<String, String> = query
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        let no_headers = BTreeMap::new();
        let call = OpenStackServiceCall {
            service,
            method: "GET",
            path,
            query: &query,
            extra_headers: &no_headers,
            microversion: None,
            body: None,
        };
        let name = service.display_name();
        let sending = call_openstack_service(self.client, self.session, call);
        let answer = tokio::time::timeout_at(self.deadline, sending)
            .await
            .map_err(|_| format!("{name} did not answer GET {path} in time."))??;
        if !(200..300).contains(&answer.status) {
            return Err(describe_refusal(service, "GET", path, &answer));
        }
        answer
            .json
            .ok_or_else(|| format!("{name}'s answer to GET {path} is not JSON."))
    }

    /// The instance `id`. Nova shows one to anybody but an administrator only in their own
    /// project, in its own code after its policy has passed, so any other read credential asks
    /// the list of all projects. That ignores a filter such a credential may not use: the row is
    /// looked for in what it answers.
    async fn instance(&self, id: &str) -> Result<Value, String> {
        let shown = self
            .get(OpenStackApiService::Compute, &format!("/servers/{id}"), &[])
            .await;
        let problem = match shown {
            Ok(mut body) => match body.get_mut("server").map(Value::take) {
                Some(row) if row.is_object() => return Ok(row),
                _ => format!("Nova's answer about {id} holds no instance."),
            },
            Err(problem) => problem,
        };
        let listed = self.instances(&[("uuid", id)]).await.ok().and_then(|rows| {
            rows.into_iter()
                .find(|row| text_of(row, "id").as_deref() == Some(id))
        });
        listed.ok_or(problem)
    }

    /// The instances of all projects that `filter` lets through, as many as one read answers.
    async fn instances(&self, filter: &[(&str, &str)]) -> Result<Vec<Value>, String> {
        let limit = OPENSTACK_MAX_LIST_LIMIT.to_string();
        let mut query = vec![("all_tenants", "1"), ("limit", limit.as_str())];
        query.extend(filter);
        let mut body = self
            .get(OpenStackApiService::Compute, "/servers/detail", &query)
            .await?;
        match body.get_mut("servers").map(Value::take) {
            Some(Value::Array(rows)) => Ok(rows),
            _ => Err("Nova's list of instances holds none.".to_string()),
        }
    }

    /// Every instance on `host`, but those of `named`, put with `facts`.
    async fn put_instances_on(&self, host: &str, named: &[String], facts: &mut ChangeFacts) {
        let rows = match self.instances(&[("host", host)]).await {
            Ok(rows) => rows,
            Err(problem) => return facts.miss(problem),
        };
        facts.is_incomplete |= rows.len() >= OPENSTACK_MAX_LIST_LIMIT;
        // Nova ignores a filter the credential may not use and answers the whole cloud, so only
        // what says it is on this host counts as on it.
        let on_host = rows.iter().map(to_reach_instance).filter(|instance| {
            instance.host.as_deref() == Some(host) && !named.contains(&instance.id)
        });
        facts.on_host.extend(on_host);
    }

    /// What nova-compute on `host` says of itself, put with `facts`.
    async fn put_host(&self, host: &str, facts: &mut ChangeFacts) {
        let query = [
            ("host", host),
            ("binary", OPENSTACK_CHANGEABLE_COMPUTE_SERVICE),
        ];
        let read = self
            .get(OpenStackApiService::Compute, "/os-services", &query)
            .await;
        let row = match read {
            Ok(body) => body.pointer("/services/0").cloned().unwrap_or_else(|| {
                facts
                    .problems
                    .push(format!("Nova has no nova-compute on a host called {host}."));
                Value::Null
            }),
            Err(problem) => {
                facts.problems.push(problem);
                Value::Null
            }
        };
        facts.hosts.push(OpenStackReachHost {
            name: host.to_string(),
            state: text_of(&row, "state"),
            status: text_of(&row, "status"),
            forced_down: row.get("forced_down").and_then(Value::as_bool),
            disabled_reason: text_of(&row, "disabled_reason"),
        });
    }

    /// What `change` names, read just now: everything a list of targets could be compared with,
    /// and for a dry run also what a person who approves it should see. It says what it could
    /// not read (`readChangeFacts`).
    async fn facts(&self, change: &OpenStackChange, for_dry_run: bool) -> ChangeFacts {
        let mut facts = ChangeFacts::default();
        for id in &change.servers {
            let row = self.instance(id).await.unwrap_or_else(|problem| {
                facts.miss(problem);
                Value::Null
            });
            let instance = OpenStackReachInstance {
                id: id.clone(),
                ..to_reach_instance(&row)
            };
            // An operator may name a host as Nova does, or as its hypervisor calls itself.
            let hypervisor = text_of(&row, "OS-EXT-SRV-ATTR:hypervisor_hostname");
            facts.live_targets.push(OpenStackLiveTarget {
                target: format!("{INSTANCE_TARGET_PREFIX}{id}"),
                project_id: instance.project_id.clone(),
                hosts: instance.host.iter().cloned().chain(hypervisor).collect(),
            });
            facts.instances.push(instance);
        }
        if let Some(host) = &change.host {
            facts.live_targets.push(OpenStackLiveTarget {
                target: format!("{HOST_TARGET_PREFIX}{host}"),
                project_id: None,
                hosts: vec![host.clone()],
            });
            if for_dry_run {
                self.put_host(host, &mut facts).await;
                self.put_instances_on(host, &[], &mut facts).await;
            }
        }
        if let Some(agent) = &change.agent {
            self.put_agent(agent, for_dry_run, &mut facts).await;
        }
        if for_dry_run && change.route == "server evacuate" {
            let hosts: BTreeSet<String> = facts
                .instances
                .iter()
                .filter_map(|instance| instance.host.clone())
                .collect();
            for host in &hosts {
                self.put_host(host, &mut facts).await;
                self.put_instances_on(host, &change.servers, &mut facts)
                    .await;
            }
        }
        facts
    }

    /// The network agent `id`, and what its host holds, put with `facts`.
    async fn put_agent(&self, id: &str, for_dry_run: bool, facts: &mut ChangeFacts) {
        let read = self
            .get(OpenStackApiService::Network, &format!("/agents/{id}"), &[])
            .await;
        let (row, problem) = match read {
            Ok(body) => (
                body.get("agent").cloned().unwrap_or_default(),
                format!("Neutron's answer about {id} names no host."),
            ),
            Err(problem) => (Value::Null, problem),
        };
        let host = text_of(&row, "host");
        facts.live_targets.push(OpenStackLiveTarget {
            target: format!("{AGENT_TARGET_PREFIX}{id}"),
            project_id: None,
            hosts: host.iter().cloned().collect(),
        });
        facts.agent = Some(OpenStackReachAgent {
            id: id.to_string(),
            binary: text_of(&row, "binary"),
            host: host.clone(),
        });
        match host {
            None => facts.miss(problem),
            Some(host) if for_dry_run => self.put_instances_on(&host, &[], facts).await,
            Some(_) => {}
        }
    }

    /// Keystone's names for the projects of `facts`, as far as it will say.
    async fn project_names(&self, facts: &ChangeFacts) -> HashMap<String, String> {
        let ids: BTreeSet<&str> = facts
            .instances
            .iter()
            .chain(&facts.on_host)
            .filter_map(|instance| instance.project_id.as_deref())
            .collect();
        let mut names = HashMap::new();
        for id in ids.into_iter().take(OPENSTACK_REACH_MAX_LISTED_PROJECTS) {
            if Instant::now() >= self.deadline {
                break;
            }
            let path = format!("/projects/{}", utf8_percent_encode(id, URL_ENCODE_SET));
            let read = self.get(OpenStackApiService::Identity, &path, &[]).await;
            let name = read
                .ok()
                .and_then(|body| text_of(body.get("project")?, "name"));
            if let Some(name) = name {
                names.insert(id.to_string(), name);
            }
        }
        names
    }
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

    let mut read_conn = match resolve_openstack_read_connection(env) {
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
    // What the command says of a region comes before what the agent was set up with: a host can
    // have the same name in two.
    if let Some(region) = &parsed.region_name {
        read_conn.region_name = Some(region.clone());
    }

    let started = Instant::now();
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

    let run = |change| ChangeRun {
        env,
        config,
        guarded,
        change,
        read_conn: &read_conn,
        read_client: &read_client,
        read_session: &read_session,
        refused_prefix: &refused_prefix,
        started,
        timeout,
    };

    // 1. Dry run (`openstack dry-run <change>`).
    if let Some(inner) = parsed.dry_run_of.as_deref() {
        return match inner.change.as_ref() {
            Some(change) => execute_openstack_dry_run(run(change)).await,
            None => never_ran(format!("{refused_prefix}: dry-run target is not a change")),
        };
    }

    // 2. Write change (`SafeWrite` / `RiskyWrite`).
    if let Some(change) = parsed.change.as_ref() {
        return execute_openstack_write_change(run(change), &parsed).await;
    }

    // 3. Regular Read route (`GET`).
    execute_openstack_read_route(&read_client, &read_session, &parsed).await
}

/// A change to make, or to say what it would touch.
struct ChangeRun<'a> {
    env: &'a EnvSource,
    config: &'a ResourceAiConfig,
    guarded: &'a GuardedCommand,
    change: &'a OpenStackChange,
    read_conn: &'a OpenStackConnection,
    read_client: &'a Client,
    read_session: &'a KeystoneSession,
    refused_prefix: &'a str,
    started: Instant,
    timeout: Duration,
}

impl ChangeRun<'_> {
    /// Reads what the change touches, for at most `time` since the command started.
    fn reader(&self, time: Duration) -> ChangeReader<'_> {
        ChangeReader {
            client: self.read_client,
            session: self.read_session,
            deadline: self.started + time,
        }
    }

    /// What the change touches, on the facts just read (`buildReach`).
    fn reach(
        &self,
        facts: &ChangeFacts,
        project_names: &HashMap<String, String>,
        would_be_refused: Option<String>,
    ) -> OpenStackChangeReach {
        let (kind, instances, left_behind) = if self.change.servers.is_empty() {
            (OpenStackReachKind::OnHost, &facts.on_host, [].as_slice())
        } else {
            (
                OpenStackReachKind::Changes,
                &facts.instances,
                facts.on_host.as_slice(),
            )
        };
        build_openstack_change_reach(OpenStackChangeReachInput {
            route: &self.change.route,
            kind,
            instances,
            project_names,
            hosts: &facts.hosts,
            agent: facts.agent.clone(),
            left_behind,
            is_complete: !facts.is_incomplete,
            problems: &facts.problems,
            would_be_refused,
        })
    }

    /// Why this agent would not make the change, on what it just read. The write switch and the
    /// targets its words name are the guard's, which a dry run, a read, never met.
    fn would_be_refused(&self, facts: &ChangeFacts) -> Option<String> {
        let argv: Vec<String> = std::iter::once(OPENSTACK_PROGRAM.to_string())
            .chain(self.guarded.argv.iter().skip(2).cloned())
            .collect();
        let policy = evaluate_openstack_argv(&argv);
        let protected = merge_targets(&[&self.config.protected_targets]);
        let running = facts
            .hosts
            .iter()
            .filter(|_| self.change.route == "server evacuate")
            .find(|host| host.state.as_deref() == Some("up"));
        PrepareGuard::describe_write_refusal(
            self.config,
            &policy,
            &protected,
            AiResourceType::OpenStackCloud,
        )
        .or_else(|| {
            get_openstack_live_scope_refusal(
                &policy.display_command,
                &facts.live_targets,
                &protected,
                &self.config.write_targets,
            )
        })
        .or_else(|| resolve_openstack_write_connection(self.env, self.read_conn).err())
        .or_else(|| {
            let name = &running?.name;
            Some(format!("Nova only takes an evacuation once the instance's host is down, and nova-compute on {name} reads up. Evacuating a host that is alive would run an instance twice."))
        })
    }
}

/// `openstack dry-run <change>`: every read a change makes first, and no change (`runDryRun`).
async fn execute_openstack_dry_run(run: ChangeRun<'_>) -> ResourceCommandExecutionResult {
    let reader = run.reader(run.timeout);
    let facts = reader.facts(run.change, true).await;
    let project_names = reader.project_names(&facts).await;
    let reach = run.reach(&facts, &project_names, run.would_be_refused(&facts));
    let body = format!(
        "Nothing was changed. {}\n{}",
        describe_openstack_change_reach_counts(&reach),
        render_openstack_change_reach(&reach)
    );
    let redacted = redact_openstack_text(&body);
    let (stdout, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    ResourceCommandExecutionResult {
        success: true,
        exit_code: 0,
        stdout,
        stderr: String::new(),
        truncated,
        error: None,
    }
}

/// A command that did not run: the server reads a result without an exit code and without output
/// as one that changed nothing.
fn never_ran(error: String) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(redact_openstack_text(&error)),
    }
}

/// Makes a change (`runChange`): what it touches is read first with the read credential and
/// held to the protected and the write targets, then the call or calls that make it go out with
/// the write credential. Nothing is sent when any of that says no.
async fn execute_openstack_write_change(
    run: ChangeRun<'_>,
    request: &OpenStackApiRequest,
) -> ResourceCommandExecutionResult {
    let ChangeRun {
        config,
        guarded,
        change,
        refused_prefix,
        ..
    } = run;
    let write_conn = match resolve_openstack_write_connection(run.env, run.read_conn) {
        Ok(c) => c,
        Err(err) => return never_ran(format!("{refused_prefix}: {err}")),
    };

    // Half of its time at most to read, however many instances it names: the rest is the calls'.
    let facts = run.reader(run.timeout / 2).facts(change, false).await;
    if let Some(problem) = facts.problems.first() {
        return never_ran(format!(
            "{refused_prefix}: it could not read what \"{}\" would touch, so it changed nothing. {problem}",
            guarded.display_command
        ));
    }
    let protected = merge_targets(&[&config.protected_targets]);
    if let Some(scope_refusal) = get_openstack_live_scope_refusal(
        &guarded.display_command,
        &facts.live_targets,
        &protected,
        &config.write_targets,
    ) {
        return never_ran(format!("{refused_prefix}: {scope_refusal}"));
    }

    let write_client = match build_http_client(&write_conn, run.timeout) {
        Ok(c) => c,
        Err(err) => return never_ran(err),
    };
    let write_session = match keystone_login(&write_client, &write_conn).await {
        Ok(s) => s,
        Err(err) => return never_ran(err),
    };

    let made = make_change(&run, request, &write_client, &write_session).await;
    if !made.may_have_happened {
        return never_ran(
            made.failure.unwrap_or_else(|| {
                format!("Nothing was sent for \"{}\".", guarded.display_command)
            }),
        );
    }
    let reach = run.reach(&facts, &HashMap::new(), None);
    // A change reads what it names and no more. What its host holds was read when it was
    // proposed, so here that goes unsaid rather than reading as nothing.
    let mut lines = vec![match reach.kind {
        OpenStackReachKind::Changes => describe_openstack_change_reach_counts(&reach),
        OpenStackReachKind::OnHost => "This changes no instance.".to_string(),
    }];
    lines.extend(made.lines);
    if made.failure.is_none() {
        let read_again = if change.servers.is_empty() {
            "read it again"
        } else {
            "Nova works on an instance in the background, so read it again"
        };
        lines.push(format!(
            "The API took it, which is not the same as done: {read_again} to see it took effect."
        ));
    }
    lines.push(render_openstack_change_reach(&reach));

    let redacted = redact_openstack_text(&lines.join("\n"));
    let (stdout, truncated) = cap_output_bytes(&redacted, MAX_RESOURCE_OUTPUT_BYTES);
    let failure = made.failure.as_deref().map(redact_openstack_text);
    ResourceCommandExecutionResult {
        success: failure.is_none(),
        exit_code: i32::from(failure.is_some()),
        stdout,
        stderr: failure.clone().unwrap_or_default(),
        truncated,
        error: failure.map(|failure| format!("Exit code 1: {failure}")),
    }
}

/// What came of the calls of a change.
struct ChangeMade {
    /// One line per call: accepted, refused and why, or no answer.
    lines: Vec<String>,
    /// The last thing that went wrong.
    failure: Option<String>,
    /// Whether the cloud answered a call, or may have received one it did not answer.
    may_have_happened: bool,
}

/// Sends the calls of a change, one after the other, for as long as it has time.
async fn make_change(
    run: &ChangeRun<'_>,
    request: &OpenStackApiRequest,
    client: &Client,
    session: &KeystoneSession,
) -> ChangeMade {
    let service = request.service.display_name();
    let mut made = ChangeMade {
        lines: Vec::new(),
        failure: None,
        may_have_happened: false,
    };
    for path in &request.paths {
        let call = OpenStackServiceCall {
            service: request.service,
            method: &request.method,
            path,
            query: &request.query,
            extra_headers: &request.headers,
            microversion: request.microversion.as_deref(),
            body: request.body.as_ref(),
        };
        let sending = send_openstack_call(client, session, call);
        let answer = tokio::time::timeout_at(run.started + run.timeout, sending)
            .await
            .unwrap_or_else(|_| {
                Err(NoAnswer {
                    message: format!(
                        "Killed (timeout {}ms): no answer for {service}'s {} {path} in time.",
                        run.timeout.as_millis(),
                        request.method
                    ),
                    may_have_been_sent: true,
                })
            });
        match answer {
            Ok(answer) if (200..300).contains(&answer.status) => {
                made.may_have_happened = true;
                made.lines.push(format!(
                    "{path}: {service} accepted it (HTTP {}).",
                    answer.status
                ));
            }
            Ok(answer) => {
                made.may_have_happened = true;
                let refused = describe_refusal(request.service, &request.method, path, &answer);
                made.lines.push(format!("{path}: refused: {refused}"));
                made.failure = Some(refused);
                // A credential that may not do it may not do the next one either. Anything
                // else is about this instance, and the others of an evacuation still need a
                // home.
                if matches!(answer.status, 401 | 403) {
                    break;
                }
            }
            Err(no_answer) => {
                // It may be the cloud in trouble, so the rest are not sent.
                made.may_have_happened |= no_answer.may_have_been_sent;
                made.lines
                    .push(format!("{path}: no answer: {}", no_answer.message));
                made.failure = Some(no_answer.message);
                break;
            }
        }
    }
    made
}

/// Why a service did not do what it was asked, in its own words, and what to do about it
/// (`describeHttpFailure`).
fn describe_refusal(
    service: OpenStackApiService,
    method: &str,
    path: &str,
    answer: &ServiceResponse,
) -> String {
    let service = service.display_name();
    let is_change = method != "GET";
    let advice = match answer.status {
        401 => format!(" {service} did not accept the token of the {} credential: check that {service}'s keystonemiddleware can validate tokens, and that the credential's access rules, where it has any, name this path.", if is_change { "write" } else { "read" }),
        403 if is_change => " The write credential may not make this change. The OpenStack agent's README says how to give it the least it needs, on each way of deploying a cloud.".to_string(),
        403 => " The read credential may not read this. The OpenStack agent's README says what each level of access sees.".to_string(),
        404 => format!(" This cloud has no such thing, or {service} here does not have this API."),
        409 if is_change => format!(" {service} will not do this while the thing it names is in the state it is in: read it again before trying anything else."),
        300 | 406 => format!(" This {service} does not speak the API version the agent asked for."),
        500.. => format!(" {service} is failing, or something in front of it is: this is itself a finding."),
        _ => String::new(),
    };
    let said = answer
        .json
        .as_ref()
        .and_then(read_api_error_message)
        .map(|said| format!(" ({said})"))
        .unwrap_or_default();
    format!(
        "{service} answered {method} {path} with HTTP {}{said}.{advice}",
        answer.status
    )
}

/// What a service's error answer says (`readApiErrorMessage`): Nova and Cinder wrap it in the
/// error's own name, Neutron in NeutronError, Keystone in error and Placement in errors.
fn read_api_error_message(body: &Value) -> Option<String> {
    let said = |of: &Value, key: &str| of.get(key).and_then(Value::as_str).map(str::to_string);
    let text = match body.pointer("/errors/0") {
        Some(first) => [said(first, "title"), said(first, "detail")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(": "),
        None => body
            .as_object()?
            .values()
            .find_map(|value| said(value, "message"))
            .or_else(|| said(body, "message"))?,
    };
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    Some(match flat.char_indices().nth(MAX_API_MESSAGE_CHARS) {
        Some((end, _)) => format!("{}...", &flat[..end]),
        None => flat,
    })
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
