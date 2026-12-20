//! OpenStack outside checks: API checks (`OpenStackApiCheck.ts`), lifecycle safety guard
//! (`OpenStackCheckGuard.ts`), guarded write client (`OpenStackLifecycleCloud.ts`),
//! leftover janitor (`OpenStackCheckJanitor.ts`), lifecycle check (`OpenStackLifecycleCheck.ts`),
//! and check dependencies (`OpenStackCheckDependencies.ts` at `9d77202ce4e`).

use crate::openstack::client::{
    encode_uri_component, map_with_limit, OpenStackClock, OpenStackGetOptions,
    OpenStackListOptions, OpenStackPaging, OpenStackQuery, OpenStackQueryValue,
    OpenStackServiceClient, OpenStackServiceClientOptions, SystemOpenStackClock,
};
use crate::openstack::collectors::CINDER_MICROVERSION;
use crate::openstack::keystone::{
    find_openstack_endpoint, get_openstack_catalog_regions, get_openstack_credential_key,
    keystone_login, service_of_catalog_type, to_openstack_service_base_url, KeystoneLoginFn,
    OpenStackBackoffMemory, OpenStackCatalogService, OpenStackKeystoneSession, OpenStackToken,
    MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS, REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS,
};
use crate::openstack::transport::{
    classify_openstack_error, read_error_message, resolve_openstack_url, LiveOpenStackTransport,
    OnCertificateFn, OpenStackApiErrorKind, OpenStackHttpRequest, OpenStackHttpResponse,
    OpenStackTransport, OpenStackTransportError, ResolveFn,
};
use crate::openstack::types::{
    build_openstack_check_name, build_openstack_check_run_id, get_openstack_trace_headers,
    is_forbidden_host_literal, json_to_f64, normalize_openstack_auth_url,
    parse_openstack_check_name, parse_openstack_utc_ms, read_openstack_trace_id,
    OpenStackApiCheckJob, OpenStackApiCheckResult, OpenStackApiServiceResult,
    OpenStackApiTokenResult, OpenStackCertificateResult, OpenStackCheckFault,
    OpenStackCheckRemovedResource, OpenStackCollectionErrorCode, OpenStackLifecycleCheckJob,
    OpenStackLifecycleCheckOptions, OpenStackLifecycleJanitorResult, OpenStackLifecycleRun,
    OpenStackLifecycleStepResult, OpenStackPresentedCertificate, OpenStackServiceType,
    DEFAULT_OPENSTACK_LIFECYCLE_VOLUME_SIZE_IN_GIB,
    MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES, OPENSTACK_CHECK_MAX_RESPONSE_BYTES,
    OPENSTACK_CONNECT_TIMEOUT,
};
use crate::trusted_ca::TrustedCas;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

fn iso_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn host_port_of(url: &str) -> Option<(String, u16)> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let port = parsed.port_or_known_default().unwrap_or(443);
    Some((host, port))
}

// =========================================================================
// Dependencies & Ping (`OpenStackCheckDependencies.ts`)
// =========================================================================

pub type CreateCheckTransportFn = Arc<
    dyn Fn(Vec<String>, ResolveFn, Option<OnCertificateFn>) -> Arc<dyn OpenStackTransport>
        + Send
        + Sync,
>;

pub type PingFn =
    Arc<dyn Fn(String, u64) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

pub struct OpenStackCheckDeps {
    pub resolve: ResolveFn,
    pub create_transport: CreateCheckTransportFn,
    pub clock: Arc<dyn OpenStackClock>,
    pub ping: PingFn,
    pub random_hex: Arc<dyn Fn(usize) -> String + Send + Sync>,
    pub random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
    pub backoff: Arc<OpenStackBackoffMemory>,
    pub user_agent: String,
    pub report_retry_delay: Duration,
}

impl fmt::Debug for OpenStackCheckDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackCheckDeps")
            .field("user_agent", &self.user_agent)
            .finish()
    }
}

/// Pings one validated IP address without a shell (`pingOpenStackAddress`).
pub async fn ping_openstack_address(address: String, timeout_in_ms: u64) -> bool {
    let Ok(ip) = address.parse::<IpAddr>() else {
        return false;
    };
    if is_forbidden_host_literal(&address) {
        return false;
    }
    let timeout_secs = (timeout_in_ms.div_ceil(1000)).max(1);
    let bin = if ip.is_ipv6() { "ping6" } else { "ping" };
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("-c")
        .arg("1")
        .arg("-W")
        .arg(timeout_secs.to_string())
        .arg("--")
        .arg(ip.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    let wait = Duration::from_secs(timeout_secs + 2);
    match tokio::time::timeout(wait, cmd.status()).await {
        Ok(Ok(status)) => status.success(),
        _ => false,
    }
}

impl OpenStackCheckDeps {
    pub fn live(backoff: Arc<OpenStackBackoffMemory>, trusted_cas: TrustedCas) -> Self {
        let resolve: ResolveFn =
            Arc::new(|url| Box::pin(async move { resolve_openstack_url(&url).await }));
        let create_transport: CreateCheckTransportFn = Arc::new(move |fps, res, on_cert| {
            Arc::new(LiveOpenStackTransport::new(
                fps,
                res,
                OPENSTACK_CONNECT_TIMEOUT,
                OPENSTACK_CHECK_MAX_RESPONSE_BYTES,
                trusted_cas.clone(),
                on_cert,
            ))
        });
        let ping: PingFn = Arc::new(|addr, ms| Box::pin(ping_openstack_address(addr, ms)));
        let random_hex: Arc<dyn Fn(usize) -> String + Send + Sync> = Arc::new(|bytes| {
            let mut buf = vec![0u8; bytes];
            for b in &mut buf {
                *b = rand::random::<u8>();
            }
            hex::encode(buf)
        });
        let random_uuid: Arc<dyn Fn() -> String + Send + Sync> =
            Arc::new(|| uuid::Uuid::new_v4().to_string());
        Self {
            resolve,
            create_transport,
            clock: Arc::new(SystemOpenStackClock),
            ping,
            random_hex,
            random_uuid,
            backoff,
            user_agent: format!(
                "OneUptime-Probe/{} (OpenStack checks)",
                env!("CARGO_PKG_VERSION")
            ),
            report_retry_delay: Duration::from_secs(15),
        }
    }
}

// =========================================================================
// API Check (`OpenStackApiCheck.ts`)
// =========================================================================

const API_CHECK_REQUEST_TIMEOUT_IN_MS: u64 = 15_000;
const API_CHECK_LOGIN_TIMEOUT_IN_MS: u64 = 15_000;
const API_CHECK_READS_AT_A_TIME: usize = 8;
const API_CHECK_TIME_IN_MS: i64 = 50_000;

struct CheckReadDef {
    path: &'static str,
    query: Option<&'static str>,
    headers: &'static [(&'static str, &'static str)],
}

fn read_def_for_service(service: OpenStackServiceType) -> CheckReadDef {
    match service {
        OpenStackServiceType::Identity => CheckReadDef {
            path: "/auth/projects",
            query: None,
            headers: &[],
        },
        OpenStackServiceType::Compute => CheckReadDef {
            path: "/servers",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::Network => CheckReadDef {
            path: "/networks",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::Volume => CheckReadDef {
            path: "/volumes",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::Image => CheckReadDef {
            path: "/images",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::Placement => CheckReadDef {
            path: "/resource_classes",
            query: None,
            headers: &[("OpenStack-API-Version", "placement 1.2")],
        },
        OpenStackServiceType::Orchestration => CheckReadDef {
            path: "/stacks",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::ContainerInfra => CheckReadDef {
            path: "/clusters",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::BareMetal => CheckReadDef {
            path: "/v1/nodes",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::SharedFileSystems => CheckReadDef {
            path: "/shares",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::Database => CheckReadDef {
            path: "/instances",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::LoadBalancer => CheckReadDef {
            path: "/v2/lbaas/loadbalancers",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::KeyManager => CheckReadDef {
            path: "/v1/secrets",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::ObjectStore => CheckReadDef {
            path: "",
            query: Some("limit=1&format=json"),
            headers: &[],
        },
        OpenStackServiceType::Metric => CheckReadDef {
            path: "/v1/metric",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::Dns => CheckReadDef {
            path: "/v2/zones",
            query: Some("limit=1"),
            headers: &[],
        },
        OpenStackServiceType::Rating => CheckReadDef {
            path: "/v1/info/metrics",
            query: None,
            headers: &[],
        },
    }
}

fn read_def_for_other(catalog_type: &str) -> Option<CheckReadDef> {
    match catalog_type {
        "alarming" => Some(CheckReadDef {
            path: "/v2/alarms",
            query: Some("limit=1"),
            headers: &[],
        }),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct PlannedApiRead {
    pub service_type: String,
    pub service_name: String,
    pub region_names: Vec<String>,
    pub url: String,
    pub read: String,
    pub is_known_read: bool,
    pub headers: BTreeMap<String, String>,
}

pub fn plan_openstack_api_check_reads(
    catalog: &[OpenStackCatalogService],
    regions: &[String],
    endpoint_interface: &str,
    identity_url: &str,
) -> Vec<PlannedApiRead> {
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut planned: Vec<PlannedApiRead> = Vec::new();

    let identity_service = catalog
        .iter()
        .find(|s| service_of_catalog_type(&s.service_type) == Some(OpenStackServiceType::Identity));
    let id_def = read_def_for_service(OpenStackServiceType::Identity);
    planned.push(PlannedApiRead {
        service_type: identity_service
            .map(|s| s.service_type.clone())
            .unwrap_or_else(|| "identity".to_string()),
        service_name: identity_service
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "keystone".to_string()),
        region_names: regions.to_vec(),
        url: format!("{}{}", identity_url.trim_end_matches('/'), id_def.path),
        read: format!("GET {}", id_def.path),
        is_known_read: true,
        headers: BTreeMap::new(),
    });

    for svc in catalog {
        let collected = service_of_catalog_type(&svc.service_type);
        if collected == Some(OpenStackServiceType::Identity) {
            continue;
        }
        for ep in &svc.endpoints {
            if ep.interface_name != endpoint_interface || !regions.contains(&ep.region_name) {
                continue;
            }
            let dedup_key = format!("{} {}", ep.region_name, ep.url);
            if !seen_keys.insert(dedup_key) {
                continue;
            }
            let def = collected
                .map(read_def_for_service)
                .or_else(|| read_def_for_other(&svc.service_type));
            let base = match collected {
                Some(c) => to_openstack_service_base_url(c, &ep.url),
                None => ep.url.trim_end_matches('/').to_string(),
            };
            let (path, query, read_label, headers) = match def {
                Some(d) => {
                    let q = d.query.map(|q| format!("?{q}")).unwrap_or_default();
                    let label = format!("GET {}{q}", if d.path.is_empty() { "/" } else { d.path });
                    let hdrs: BTreeMap<String, String> = d
                        .headers
                        .iter()
                        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                        .collect();
                    (d.path, q, label, hdrs)
                }
                None => ("", String::new(), "GET /".to_string(), BTreeMap::new()),
            };
            planned.push(PlannedApiRead {
                service_type: svc.service_type.clone(),
                service_name: svc.name.clone(),
                region_names: vec![ep.region_name.clone()],
                url: format!("{base}{path}{query}"),
                read: read_label,
                is_known_read: collected.is_some(),
                headers,
            });
        }
    }

    planned
}

pub fn judge_openstack_api_answer(
    status: u16,
    is_known_read: bool,
    has_access_rules: bool,
) -> &'static str {
    if status >= 500 || status == 429 {
        return "Failing";
    }
    if status == 401 {
        return if has_access_rules {
            "Refused"
        } else {
            "Failing"
        };
    }
    if status == 403 || status == 409 {
        return "Refused";
    }
    if status == 404 {
        return if is_known_read { "Failing" } else { "Answered" };
    }
    "Answered"
}

fn get_certificate_results(
    planned: &[PlannedApiRead],
    seen: &[OpenStackPresentedCertificate],
) -> Vec<OpenStackCertificateResult> {
    let mut by_host: BTreeMap<String, OpenStackCertificateResult> = BTreeMap::new();
    for cert in seen {
        let (Some(ref host), Some(port), Some(ref valid_to)) =
            (&cert.host, cert.port, &cert.valid_to)
        else {
            continue;
        };
        let key = format!("{host}:{port}");
        by_host.insert(
            key,
            OpenStackCertificateResult {
                host: host.clone(),
                port,
                valid_to: valid_to.clone(),
                subject: (!cert.subject.is_empty()).then(|| cert.subject.clone()),
                issuer: (!cert.issuer.is_empty()).then(|| cert.issuer.clone()),
                fingerprint256: (!cert.fingerprint256.is_empty())
                    .then(|| cert.fingerprint256.clone()),
                region_names: Vec::new(),
                service_types: Vec::new(),
            },
        );
    }

    for read in planned {
        let Some((host, port)) = host_port_of(&read.url) else {
            continue;
        };
        let key = format!("{host}:{port}");
        let Some(entry) = by_host.get_mut(&key) else {
            continue;
        };
        for region in &read.region_names {
            if !entry.region_names.contains(region) {
                entry.region_names.push(region.clone());
            }
        }
        if !entry.service_types.contains(&read.service_type) {
            entry.service_types.push(read.service_type.clone());
        }
    }

    by_host.into_values().collect()
}

/// Runs one read-only API check (`OpenStackApiCheck.run`). Never panics or throws.
pub async fn run_openstack_api_check(
    job: &OpenStackApiCheckJob,
    deps: &OpenStackCheckDeps,
) -> OpenStackApiCheckResult {
    let started_at = deps.clock.now_ms();
    let mut result = OpenStackApiCheckResult {
        started_at: iso_ms(started_at),
        duration_in_ms: 0,
        region_names: job.regions.clone(),
        token: OpenStackApiTokenResult {
            status: "Failed".to_string(),
            duration_in_ms: 0,
            error_code: None,
            message: None,
        },
        services: Vec::new(),
        certificates: Vec::new(),
        warnings: Vec::new(),
    };

    let address = match normalize_openstack_auth_url(&job.auth_url) {
        Ok(addr) => addr,
        Err(err) => {
            result.token.error_code = Some(OpenStackCollectionErrorCode::InvalidAddress);
            result.token.message = Some(err);
            result.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
            return result;
        }
    };

    let backoff_key = get_openstack_credential_key(
        &job.open_stack_cloud_check_id,
        &address.url,
        &job.credential,
        &job.trusted_certificate_fingerprints,
    );

    if let Some(held) = deps.backoff.check(&backoff_key, started_at) {
        result.token.status = "BackingOff".to_string();
        result.token.error_code = Some(held.code);
        result.token.message = Some(format!(
            "{} Repeating a refused credential is what locks an account, so the probe asks again at {}.",
            held.message,
            iso_ms(held.next_try_at)
        ));
        result.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
        return result;
    }

    let seen_certs: Arc<Mutex<Vec<OpenStackPresentedCertificate>>> =
        Arc::new(Mutex::new(Vec::new()));
    let seen_cb_ref = Arc::clone(&seen_certs);
    let on_cert: OnCertificateFn = Arc::new(move |cert| {
        seen_cb_ref.lock().push(cert);
    });
    let transport = (deps.create_transport)(
        job.trusted_certificate_fingerprints.clone(),
        Arc::clone(&deps.resolve),
        Some(on_cert),
    );

    let token = match keystone_login(
        &address.url,
        &job.credential,
        transport.as_ref(),
        &deps.user_agent,
        Some(API_CHECK_LOGIN_TIMEOUT_IN_MS),
    )
    .await
    {
        Ok(tok) => tok,
        Err(err) => {
            let classified = classify_openstack_error(&err, &address.host, address.port);
            result.token.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
            result.token.error_code = Some(classified.code);
            result.token.message = Some(classified.message.clone());
            if let Some(cert) = classified.presented_certificate {
                seen_certs.lock().push(cert);
            }
            if matches!(
                classified.code,
                OpenStackCollectionErrorCode::InvalidCredential
                    | OpenStackCollectionErrorCode::WrongProjectScope
            ) {
                deps.backoff.record_failure(
                    &backoff_key,
                    deps.clock.now_ms(),
                    deps.clock.random(),
                    REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS,
                    MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS,
                    classified.code,
                    classified.message,
                    None,
                );
            }
            let seen_snapshot = seen_certs.lock().clone();
            result.certificates = get_certificate_results(&[], &seen_snapshot);
            result.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
            return result;
        }
    };

    deps.backoff.record_success(&backoff_key);
    result.token.status = "Passed".to_string();
    result.token.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;

    let in_catalog = get_openstack_catalog_regions(&token.catalog);
    let regions: Vec<String> = if !job.regions.is_empty() {
        for r in &job.regions {
            if !in_catalog.contains(r) {
                result.warnings.push(format!(
                    "The catalog has no region named {r}, so it was left out. It names {}.",
                    in_catalog.join(", ")
                ));
            }
        }
        job.regions
            .iter()
            .filter(|r| in_catalog.contains(*r))
            .cloned()
            .collect()
    } else {
        in_catalog
    };
    result.region_names = regions.clone();

    let planned = plan_openstack_api_check_reads(
        &token.catalog,
        &regions,
        &job.endpoint_interface,
        &format!("{}/v3", address.url.trim_end_matches('/')),
    );

    let deadline_at = started_at + API_CHECK_TIME_IN_MS;
    let service_results: Arc<Mutex<Vec<OpenStackApiServiceResult>>> =
        Arc::new(Mutex::new(Vec::new()));
    let cert_errors: Arc<Mutex<Vec<OpenStackPresentedCertificate>>> =
        Arc::new(Mutex::new(Vec::new()));
    let token_id = token.id.clone();
    let has_access_rules = token.has_access_rules;
    let user_agent = deps.user_agent.clone();

    map_with_limit(planned.clone(), API_CHECK_READS_AT_A_TIME, |read| {
        let transport = Arc::clone(&transport);
        let clock = Arc::clone(&deps.clock);
        let service_results = Arc::clone(&service_results);
        let cert_errors = Arc::clone(&cert_errors);
        let token_id = token_id.clone();
        let user_agent = user_agent.clone();
        async move {
            let read_started = clock.now_ms();
            let make_rows = |outcome: &str, status: Option<u16>, message: Option<String>| {
                let dur = (clock.now_ms() - read_started).max(0) as u64;
                read.region_names
                    .iter()
                    .map(|rn| OpenStackApiServiceResult {
                        region_name: rn.clone(),
                        service_type: read.service_type.clone(),
                        service_name: read.service_name.clone(),
                        read: read.read.clone(),
                        outcome: outcome.to_string(),
                        status,
                        duration_in_ms: dur,
                        message: message.clone(),
                    })
                    .collect::<Vec<_>>()
            };

            let remaining = deadline_at - clock.now_ms();
            if remaining <= 0 {
                service_results.lock().extend(make_rows(
                    "Failing",
                    None,
                    Some(
                        "The check ran out of time before this service could be asked.".to_string(),
                    ),
                ));
                return;
            }

            let mut headers = read.headers.clone();
            headers.insert("Accept".to_string(), "application/json".to_string());
            headers.insert("User-Agent".to_string(), user_agent);
            headers.insert("X-Auth-Token".to_string(), token_id);

            let rows = match transport
                .send(OpenStackHttpRequest {
                    method: "GET".to_string(),
                    url: read.url.clone(),
                    headers,
                    body: None,
                    timeout_in_ms: API_CHECK_REQUEST_TIMEOUT_IN_MS.min(remaining as u64),
                })
                .await
            {
                Ok(resp) => {
                    let outcome = judge_openstack_api_answer(
                        resp.status,
                        read.is_known_read,
                        has_access_rules,
                    );
                    let msg = if outcome == "Answered" {
                        None
                    } else {
                        Some(
                            read_error_message(&resp.body)
                                .unwrap_or_else(|| format!("HTTP {}", resp.status)),
                        )
                    };
                    make_rows(outcome, Some(resp.status), msg)
                }
                Err(err) => {
                    if let OpenStackTransportError::CertificateUntrusted { ref cert, .. }
                    | OpenStackTransportError::CertificateChanged { ref cert, .. } = err
                    {
                        cert_errors.lock().push((**cert).clone());
                    }
                    if let OpenStackTransportError::EndpointRefused { ref message, .. } = err {
                        make_rows("NotChecked", None, Some(message.clone()))
                    } else {
                        let (host, port) =
                            host_port_of(&read.url).unwrap_or_else(|| (read.url.clone(), 443));
                        let classified = classify_openstack_error(&err, &host, port);
                        make_rows("Failing", None, Some(classified.message))
                    }
                }
            };
            service_results.lock().extend(rows);
        }
    })
    .await;

    let mut services = service_results.lock().clone();
    for ans in &services {
        if ans.outcome == "NotChecked" {
            if let Some(ref msg) = ans.message {
                if !result.warnings.contains(msg) {
                    result.warnings.push(msg.clone());
                }
            }
        }
    }
    services.sort_by(|a, b| {
        a.region_name
            .cmp(&b.region_name)
            .then_with(|| a.service_type.cmp(&b.service_type))
    });
    result.services = services;

    let mut all_seen = seen_certs.lock().clone();
    all_seen.extend(cert_errors.lock().clone());
    result.certificates = get_certificate_results(&planned, &all_seen);
    result.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
    result
}

// =========================================================================
// Lifecycle Safety Guard (`OpenStackCheckGuard.ts`)
// =========================================================================

const ROLE_WORDS_REFUSED: [&str; 2] = ["admin", "service"];
const PROJECT_NAMES_REFUSED: [&str; 2] = ["admin", "service"];

pub fn is_openstack_role_refused(role_name: &str) -> bool {
    let lower = role_name.to_ascii_lowercase();
    ROLE_WORDS_REFUSED.iter().any(|word| lower.contains(word))
}

pub fn get_openstack_check_token_refusal(
    token: &OpenStackToken,
    expected_project_name: &str,
    pinned_project_id: Option<&str>,
) -> Option<String> {
    let Some(ref project_id) = token.project_id else {
        return Some(
            "This credential's token is not scoped to a project, so it could act across the cloud. The lifecycle check only runs on a credential scoped to the one project it has to itself.".to_string(),
        );
    };

    let expected = expected_project_name.trim();
    if expected.is_empty() {
        return Some(
            "This check names no project of its own, so there is nothing to hold the credential to."
                .to_string(),
        );
    }

    if PROJECT_NAMES_REFUSED.contains(&expected.to_ascii_lowercase().as_str()) {
        return Some(format!(
            "Project {expected} is the cloud's own, and the lifecycle check only runs in a project it has to itself. Create one with its own quota and give this check a credential on it."
        ));
    }

    if token.project_name.as_deref() != Some(expected) {
        let actual = token.project_name.as_deref().unwrap_or(project_id.as_str());
        return Some(format!(
            "This credential is scoped to project {actual}, and this check was given project {expected}. Nothing was written. Give it a credential on {expected}, or say which project it has to itself."
        ));
    }

    if let Some(pinned) = pinned_project_id {
        if !pinned.is_empty() && project_id != pinned {
            return Some(format!(
                "This credential is scoped to a project called {expected} with id {project_id}, and earlier runs were on id {pinned}. A project of that name is not the same project. Nothing was written. To run on this one, enter the credential again."
            ));
        }
    }

    if token.is_admin_project {
        return Some(format!(
            "Keystone says project {expected} is its admin project, which policy treats as acting for the whole cloud. Nothing was written. Give this check a project of its own."
        ));
    }

    let refused_roles: Vec<&str> = token
        .role_names
        .iter()
        .filter(|r| is_openstack_role_refused(r))
        .map(String::as_str)
        .collect();
    if !refused_roles.is_empty() {
        return Some(format!(
            "This credential has the {} role, so it could act beyond its project. Nothing was written. The lifecycle check only runs on a credential with the member role on the project it has to itself.",
            refused_roles.join(", ")
        ));
    }

    if token.is_unrestricted {
        return Some(
            "This application credential was created --unrestricted: it can make more credentials. Nothing was written. Replace it with one that is not.".to_string(),
        );
    }

    None
}

struct AdminOnlyRead {
    service: OpenStackServiceType,
    read: &'static str,
    path: &'static str,
    key: &'static str,
    query: &'static [(&'static str, &'static str)],
}

const ADMIN_ONLY_READS: [AdminOnlyRead; 3] = [
    AdminOnlyRead {
        service: OpenStackServiceType::Identity,
        read: "every project",
        path: "/projects",
        key: "projects",
        query: &[],
    },
    AdminOnlyRead {
        service: OpenStackServiceType::Compute,
        read: "every hypervisor",
        path: "/os-hypervisors",
        key: "hypervisors",
        query: &[("limit", "1")],
    },
    AdminOnlyRead {
        service: OpenStackServiceType::Network,
        read: "every network agent",
        path: "/agents",
        key: "agents",
        query: &[("limit", "1")],
    },
];

fn get_check_reach_refusal(reads: &[&str]) -> String {
    format!(
        "This credential can read {}, which a project's member cannot, so it can see further than its project. Nothing was written. The lifecycle check only runs on a credential with the member role on the project it has to itself.",
        reads.join(" and ")
    )
}

// =========================================================================
// Lifecycle Cloud & Owned Resource (`OpenStackLifecycleCloud.ts`)
// =========================================================================

const MAX_FAULT_LENGTH: usize = 1000;
const WRITE_TIMEOUT_IN_MS: u64 = 60_000;
const READ_TIMEOUT_IN_MS: u64 = 30_000;
const TOKEN_RENEWAL_MARGIN_IN_MS: i64 = 2 * 60_000;

pub fn bound_fault_message(msg: &str) -> String {
    let trimmed = msg.trim();
    if trimmed.chars().count() <= MAX_FAULT_LENGTH {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(MAX_FAULT_LENGTH - 1).collect();
        out.push('…');
        out
    }
}

#[derive(Debug, Clone)]
enum LifecycleErr {
    Refused(String),
    Fault(OpenStackCheckFault),
}

fn fault_err(source: &str, message: impl Into<String>, code: Option<u16>) -> LifecycleErr {
    LifecycleErr::Fault(OpenStackCheckFault {
        source: source.to_string(),
        code,
        message: bound_fault_message(&message.into()),
    })
}

fn source_of_service(service: OpenStackServiceType) -> &'static str {
    match service {
        OpenStackServiceType::Identity => "keystone",
        OpenStackServiceType::Compute => "nova",
        OpenStackServiceType::Network => "neutron",
        OpenStackServiceType::Volume => "cinder",
        OpenStackServiceType::Image => "glance",
        _ => "probe",
    }
}

fn transport_err_to_fault(err: &OpenStackTransportError, url: &str, source: &str) -> LifecycleErr {
    if let OpenStackTransportError::Api {
        status, message, ..
    } = err
    {
        return fault_err(source, message.clone(), Some(*status));
    }
    let (host, port) = host_port_of(url).unwrap_or_else(|| (url.to_string(), 443));
    let classified = classify_openstack_error(err, &host, port);
    fault_err("probe", classified.message, None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckResourceKind {
    Server,
    Volume,
    FloatingIp,
    SecurityGroup,
}

impl CheckResourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Volume => "volume",
            Self::FloatingIp => "floating_ip",
            Self::SecurityGroup => "security_group",
        }
    }

    fn name_part(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Volume => "volume",
            Self::FloatingIp => "fip",
            Self::SecurityGroup => "sg",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpenStackOwnedResource {
    pub kind: CheckResourceKind,
    pub id: String,
    pub name: String,
    pub run_id: String,
    pub age_in_ms: i64,
    pub row: Value,
}

impl OpenStackOwnedResource {
    fn from_create(kind: CheckResourceKind, id: String, name: String, run_id: String) -> Self {
        Self {
            kind,
            id,
            name,
            run_id,
            age_in_ms: 0,
            row: json!({}),
        }
    }

    pub fn from_row(
        kind: CheckResourceKind,
        row: &Value,
        check_key: &str,
        project_id: &str,
        now_ms: i64,
    ) -> Option<Self> {
        let name = if kind == CheckResourceKind::FloatingIp {
            row.get("description")
        } else {
            row.get("name")
        }
        .and_then(Value::as_str)?;
        let parsed = parse_openstack_check_name(name)?;
        if parsed.check_key != check_key || parsed.part != kind.name_part() {
            return None;
        }
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())?
            .to_string();

        for owner_key in ["tenant_id", "project_id", "os-vol-tenant-attr:tenant_id"] {
            if let Some(owner) = row
                .get(owner_key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if owner != project_id {
                    return None;
                }
            }
        }

        let created_at = parse_openstack_utc_ms(
            row.get("created")
                .or_else(|| row.get("created_at"))
                .and_then(Value::as_str),
        )
        .unwrap_or(0);
        let made_at = parsed.started_at_ms.max(created_at);

        Some(Self {
            kind,
            id,
            name: name.to_string(),
            run_id: parsed.run_id,
            age_in_ms: now_ms - made_at,
            row: row.clone(),
        })
    }
}

#[derive(Debug, Clone)]
struct LifecycleEndpoints {
    identity: String,
    compute: String,
    network: String,
    volume: Option<String>,
    image: Option<String>,
}

type RefusalFn = Arc<dyn Fn(&OpenStackToken) -> Option<String> + Send + Sync>;

struct OpenStackLifecycleCloud {
    region_name: String,
    transport: Arc<dyn OpenStackTransport>,
    clock: Arc<dyn OpenStackClock>,
    session: Arc<OpenStackKeystoneSession>,
    endpoints: LifecycleEndpoints,
    user_agent: String,
    get_refusal: RefusalFn,
    os_profiler_key: Option<String>,
    random_uuid: Arc<dyn Fn() -> String + Send + Sync>,
    hard_stop_at: i64,
    clients: Mutex<HashMap<OpenStackServiceType, Arc<OpenStackServiceClient>>>,
    writes: Mutex<Vec<(String, String)>>,
    trace_base_id: Mutex<Option<String>>,
}

impl OpenStackLifecycleCloud {
    fn has_volume_service(&self) -> bool {
        self.endpoints.volume.is_some()
    }

    fn request_count(&self) -> usize {
        let reads: usize = self
            .clients
            .lock()
            .values()
            .map(|c| c.request_count())
            .sum();
        reads + self.writes.lock().len()
    }

    fn write_count(&self) -> usize {
        self.writes.lock().len()
    }

    fn begin_trace(&self) -> Option<String> {
        if self.os_profiler_key.is_none() {
            *self.trace_base_id.lock() = None;
            return None;
        }
        let base = (self.random_uuid)();
        let tid = read_openstack_trace_id(&base);
        *self.trace_base_id.lock() = Some(base);
        tid
    }

    fn end_trace(&self) {
        *self.trace_base_id.lock() = None;
    }

    fn base_url_of(&self, service: OpenStackServiceType) -> &str {
        match service {
            OpenStackServiceType::Identity => &self.endpoints.identity,
            OpenStackServiceType::Compute => &self.endpoints.compute,
            OpenStackServiceType::Network => &self.endpoints.network,
            OpenStackServiceType::Volume => self.endpoints.volume.as_deref().unwrap_or(""),
            OpenStackServiceType::Image => self.endpoints.image.as_deref().unwrap_or(""),
            _ => "",
        }
    }

    fn client_of(&self, service: OpenStackServiceType) -> Arc<OpenStackServiceClient> {
        let mut guard = self.clients.lock();
        if let Some(existing) = guard.get(&service) {
            return Arc::clone(existing);
        }
        let mut headers = BTreeMap::new();
        if service == OpenStackServiceType::Volume {
            headers.insert(
                "OpenStack-API-Version".to_string(),
                format!("volume {CINDER_MICROVERSION}"),
            );
        }
        let client = Arc::new(OpenStackServiceClient::new(OpenStackServiceClientOptions {
            service,
            region_name: self.region_name.clone(),
            base_url: self.base_url_of(service).to_string(),
            transport: Arc::clone(&self.transport),
            clock: Arc::clone(&self.clock),
            deadline_at: self.hard_stop_at,
            session: Arc::clone(&self.session),
            user_agent: self.user_agent.clone(),
            request_timeout_in_ms: Some(READ_TIMEOUT_IN_MS),
            headers,
            page_size: None,
            usual_answer_in_ms: None,
        }));
        guard.insert(service, Arc::clone(&client));
        client
    }

    async fn list_of(
        &self,
        service: OpenStackServiceType,
        read: &str,
        path: &str,
        key: &str,
        paging: OpenStackPaging,
        query: OpenStackQuery,
    ) -> Result<Vec<Value>, LifecycleErr> {
        let client = self.client_of(service);
        client
            .list(OpenStackListOptions {
                read: read.to_string(),
                path: path.to_string(),
                key: key.to_string(),
                paging,
                query,
                id_field: None,
                url: None,
            })
            .await
            .map(|a| a.items)
            .map_err(|e| {
                transport_err_to_fault(&e, self.base_url_of(service), source_of_service(service))
            })
    }

    async fn reads_rows(&self, read: &AdminOnlyRead) -> Result<bool, LifecycleErr> {
        let client = self.client_of(read.service);
        let query: OpenStackQuery = read
            .query
            .iter()
            .map(|(k, v)| ((*k).to_string(), OpenStackQueryValue::str(*v)))
            .collect();
        match client
            .get(OpenStackGetOptions {
                read: read.read.to_string(),
                path: Some(read.path.to_string()),
                query,
                ..Default::default()
            })
            .await
        {
            Ok(ans) => Ok(ans
                .body
                .get(read.key)
                .and_then(Value::as_array)
                .is_some_and(|rows| !rows.is_empty())),
            Err(OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Refused | OpenStackApiErrorKind::Absent,
                ..
            }) => Ok(false),
            Err(err) => Err(transport_err_to_fault(
                &err,
                self.base_url_of(read.service),
                source_of_service(read.service),
            )),
        }
    }

    async fn get_one(
        &self,
        service: OpenStackServiceType,
        read: &str,
        path: &str,
        key: &str,
    ) -> Result<Option<Value>, OpenStackTransportError> {
        let client = self.client_of(service);
        match client
            .get(OpenStackGetOptions {
                read: read.to_string(),
                path: Some(path.to_string()),
                ..Default::default()
            })
            .await
        {
            Ok(ans) => match ans.body.get(key) {
                Some(v) if v.is_object() => Ok(Some(v.clone())),
                _ => Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Malformed,
                    status: 200,
                    url: format!("{}{path}", self.base_url_of(service)),
                    message: format!("Asked for {read}, and the answer did not hold it."),
                }),
            },
            Err(OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Absent,
                ..
            }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn list_servers(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Compute,
            "servers",
            "/servers/detail",
            "servers",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    async fn list_volumes(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Volume,
            "volumes",
            "/volumes/detail",
            "volumes",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    async fn list_floating_ips(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Network,
            "floating IPs",
            "/floatingips",
            "floatingips",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    async fn list_security_groups(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Network,
            "security groups",
            "/security-groups",
            "security_groups",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    async fn list_flavors(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Compute,
            "flavors",
            "/flavors/detail",
            "flavors",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    async fn list_images(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Image,
            "images",
            "/images",
            "images",
            OpenStackPaging::Next,
            vec![("status".to_string(), OpenStackQueryValue::str("active"))],
        )
        .await
    }

    async fn list_networks(&self) -> Result<Vec<Value>, LifecycleErr> {
        self.list_of(
            OpenStackServiceType::Network,
            "networks",
            "/networks",
            "networks",
            OpenStackPaging::Links,
            Vec::new(),
        )
        .await
    }

    async fn get_server(&self, id: &str) -> Result<Option<Value>, OpenStackTransportError> {
        self.get_one(
            OpenStackServiceType::Compute,
            "the server",
            &format!("/servers/{}", encode_uri_component(id)),
            "server",
        )
        .await
    }

    async fn get_volume(&self, id: &str) -> Result<Option<Value>, OpenStackTransportError> {
        self.get_one(
            OpenStackServiceType::Volume,
            "the volume",
            &format!("/volumes/{}", encode_uri_component(id)),
            "volume",
        )
        .await
    }

    async fn get_floating_ip(&self, id: &str) -> Result<Option<Value>, OpenStackTransportError> {
        self.get_one(
            OpenStackServiceType::Network,
            "the floating IP",
            &format!("/floatingips/{}", encode_uri_component(id)),
            "floatingip",
        )
        .await
    }

    async fn get_port_of_server(&self, server_id: &str) -> Result<Option<Value>, LifecycleErr> {
        let ports = self
            .list_of(
                OpenStackServiceType::Network,
                "the server's port",
                "/ports",
                "ports",
                OpenStackPaging::Links,
                vec![("device_id".to_string(), OpenStackQueryValue::str(server_id))],
            )
            .await?;
        Ok(ports.into_iter().next())
    }

    async fn get_volume_messages(&self, volume_id: &str) -> Result<Vec<String>, LifecycleErr> {
        let mut msgs = self
            .list_of(
                OpenStackServiceType::Volume,
                "what Cinder said about the volume",
                "/messages",
                "messages",
                OpenStackPaging::Links,
                vec![(
                    "resource_uuid".to_string(),
                    OpenStackQueryValue::str(volume_id),
                )],
            )
            .await?;
        msgs.sort_by(|a, b| {
            let ca = a.get("created_at").and_then(Value::as_str).unwrap_or("");
            let cb = b.get("created_at").and_then(Value::as_str).unwrap_or("");
            cb.cmp(ca)
        });
        Ok(msgs
            .into_iter()
            .filter_map(|m| {
                m.get("user_message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .collect())
    }

    async fn get_attach_action_message(
        &self,
        server_id: &str,
    ) -> Result<Option<String>, LifecycleErr> {
        let actions = self
            .list_of(
                OpenStackServiceType::Compute,
                "what Nova did to the server",
                &format!(
                    "/servers/{}/os-instance-actions",
                    encode_uri_component(server_id)
                ),
                "instanceActions",
                OpenStackPaging::Links,
                Vec::new(),
            )
            .await?;
        Ok(actions.into_iter().find_map(|a| {
            if a.get("action").and_then(Value::as_str) == Some("attach_volume") {
                a.get("message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            } else {
                None
            }
        }))
    }

    async fn token_for_write(&self) -> Result<OpenStackToken, LifecycleErr> {
        let mut token = self.session.get_token();
        if let Some(exp) = token.expires_at {
            if exp - self.clock.now_ms() < TOKEN_RENEWAL_MARGIN_IN_MS {
                let _ = self.session.renew(&token.id).await;
                token = self.session.get_token();
            }
        }
        if let Some(refusal) = (self.get_refusal)(&token) {
            return Err(LifecycleErr::Refused(refusal));
        }
        Ok(token)
    }

    async fn write(
        &self,
        service: OpenStackServiceType,
        method: &str,
        path: &str,
        body: Option<Value>,
        also_fine: &[u16],
    ) -> Result<OpenStackHttpResponse, LifecycleErr> {
        let token = self.token_for_write().await?;
        let url = format!("{}{path}", self.base_url_of(service));
        self.writes.lock().push((method.to_string(), url.clone()));

        let mut headers = self.client_of(service).headers_snapshot();
        if body.is_some() {
            headers.insert("Content-Type".to_string(), "application/json".to_string());
        }
        headers.insert("Accept".to_string(), "application/json".to_string());
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        headers.insert("X-Auth-Token".to_string(), token.id);
        if let (Some(ref key), Some(ref trace_id)) =
            (&self.os_profiler_key, self.trace_base_id.lock().clone())
        {
            headers.extend(get_openstack_trace_headers(key, trace_id));
        }

        let remaining = (self.hard_stop_at - self.clock.now_ms()).max(1_000) as u64;
        let resp = self
            .transport
            .send(OpenStackHttpRequest {
                method: method.to_string(),
                url: url.clone(),
                headers,
                body: body.map(|v| v.to_string()),
                timeout_in_ms: WRITE_TIMEOUT_IN_MS.min(remaining),
            })
            .await
            .map_err(|e| transport_err_to_fault(&e, &url, source_of_service(service)))?;

        if (200..300).contains(&resp.status) || also_fine.contains(&resp.status) {
            return Ok(resp);
        }

        Err(fault_err(
            source_of_service(service),
            read_error_message(&resp.body).unwrap_or_else(|| format!("HTTP {}", resp.status)),
            Some(resp.status),
        ))
    }

    fn read_created_body(
        resp: &OpenStackHttpResponse,
        key: &str,
        source: &str,
    ) -> Result<Value, LifecycleErr> {
        let parsed: Option<Value> = serde_json::from_str(&resp.body).ok();
        let item = parsed.as_ref().and_then(|v| v.get(key));
        if let Some(obj) =
            item.filter(|v| v.is_object() && v.get("id").and_then(Value::as_str).is_some())
        {
            return Ok(obj.clone());
        }
        Err(fault_err(
            source,
            "It accepted the request, and its answer does not say what was made.",
            Some(resp.status),
        ))
    }

    async fn create_security_group(
        &self,
        name: String,
        run_id: String,
    ) -> Result<OpenStackOwnedResource, LifecycleErr> {
        let resp = self
            .write(
                OpenStackServiceType::Network,
                "POST",
                "/security-groups",
                Some(json!({
                    "security_group": {
                        "name": name,
                        "description": "Made by OneUptime's lifecycle check, and deleted when the run ends. Lets a ping in.",
                    }
                })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "security_group", "neutron")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(OpenStackOwnedResource::from_create(
            CheckResourceKind::SecurityGroup,
            id,
            name,
            run_id,
        ))
    }

    async fn allow_ping(&self, sg: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Network,
                "POST",
                "/security-group-rules",
                Some(json!({
                    "security_group_rule": {
                        "security_group_id": sg.id,
                        "direction": "ingress",
                        "ethertype": "IPv4",
                        "protocol": "icmp",
                        "remote_ip_prefix": "0.0.0.0/0",
                    }
                })),
                &[],
            )
            .await?;
        Ok(())
    }

    async fn create_server(
        &self,
        name: String,
        run_id: String,
        flavor_id: &str,
        image_id: &str,
        network_id: &str,
        sg: Option<&OpenStackOwnedResource>,
    ) -> Result<OpenStackOwnedResource, LifecycleErr> {
        let mut server_obj = json!({
            "name": name,
            "flavorRef": flavor_id,
            "imageRef": image_id,
            "networks": [{ "uuid": network_id }],
            "metadata": { "oneuptime-lifecycle-check": run_id },
        });
        if let (Some(sg), Some(map)) = (sg, server_obj.as_object_mut()) {
            map.insert("security_groups".to_string(), json!([{ "name": sg.name }]));
        }
        let resp = self
            .write(
                OpenStackServiceType::Compute,
                "POST",
                "/servers",
                Some(json!({ "server": server_obj })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "server", "nova")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(OpenStackOwnedResource::from_create(
            CheckResourceKind::Server,
            id,
            name,
            run_id,
        ))
    }

    async fn create_floating_ip(
        &self,
        name: String,
        run_id: String,
        network_id: &str,
        port_id: &str,
    ) -> Result<(OpenStackOwnedResource, String), LifecycleErr> {
        let resp = self
            .write(
                OpenStackServiceType::Network,
                "POST",
                "/floatingips",
                Some(json!({
                    "floatingip": {
                        "floating_network_id": network_id,
                        "port_id": port_id,
                        "description": name,
                    }
                })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "floatingip", "neutron")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let addr = row
            .get("floating_ip_address")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok((
            OpenStackOwnedResource::from_create(CheckResourceKind::FloatingIp, id, name, run_id),
            addr,
        ))
    }

    async fn create_volume(
        &self,
        name: String,
        run_id: String,
        size_in_gib: u64,
        volume_type: Option<&str>,
    ) -> Result<OpenStackOwnedResource, LifecycleErr> {
        let mut vol_obj = json!({
            "name": name,
            "size": size_in_gib,
            "description": "Made by OneUptime's lifecycle check.",
        });
        if let (Some(vt), Some(map)) = (volume_type, vol_obj.as_object_mut()) {
            if !vt.is_empty() {
                map.insert("volume_type".to_string(), Value::String(vt.to_string()));
            }
        }
        let resp = self
            .write(
                OpenStackServiceType::Volume,
                "POST",
                "/volumes",
                Some(json!({ "volume": vol_obj })),
                &[],
            )
            .await?;
        let row = Self::read_created_body(&resp, "volume", "cinder")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(OpenStackOwnedResource::from_create(
            CheckResourceKind::Volume,
            id,
            name,
            run_id,
        ))
    }

    async fn attach_volume(
        &self,
        server: &OpenStackOwnedResource,
        volume: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Compute,
                "POST",
                &format!(
                    "/servers/{}/os-volume_attachments",
                    encode_uri_component(&server.id)
                ),
                Some(json!({ "volumeAttachment": { "volumeId": volume.id } })),
                &[],
            )
            .await?;
        Ok(())
    }

    async fn detach_volume(
        &self,
        server: &OpenStackOwnedResource,
        volume: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Compute,
                "DELETE",
                &format!(
                    "/servers/{}/os-volume_attachments/{}",
                    encode_uri_component(&server.id),
                    encode_uri_component(&volume.id)
                ),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    async fn delete_volume(&self, volume: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Volume,
                "DELETE",
                &format!("/volumes/{}", encode_uri_component(&volume.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    async fn delete_floating_ip(&self, fip: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Network,
                "DELETE",
                &format!("/floatingips/{}", encode_uri_component(&fip.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    async fn delete_server(&self, server: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Compute,
                "DELETE",
                &format!("/servers/{}", encode_uri_component(&server.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }

    async fn delete_security_group(&self, sg: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let _ = self
            .write(
                OpenStackServiceType::Network,
                "DELETE",
                &format!("/security-groups/{}", encode_uri_component(&sg.id)),
                None,
                &[404],
            )
            .await?;
        Ok(())
    }
}

// =========================================================================
// Lifecycle Janitor (`OpenStackCheckJanitor.ts`)
// =========================================================================

const JANITOR_SERVER_GONE_WAIT_IN_MS: i64 = 60_000;
const JANITOR_VOLUME_FREE_WAIT_IN_MS: i64 = 60_000;
const JANITOR_SWEEP_POLL_IN_MS: u64 = 5_000;
const VOLUME_IN_USE_STATUSES: [&str; 4] = ["in-use", "attaching", "detaching", "reserved"];

struct OwnedListing {
    owned: Vec<OpenStackOwnedResource>,
    other_server_count: usize,
    other_volume_count: usize,
}

async fn list_owned_resources(
    cloud: &OpenStackLifecycleCloud,
    check_key: &str,
    project_id: &str,
    clock: &dyn OpenStackClock,
) -> Result<OwnedListing, LifecycleErr> {
    let servers: Vec<Value> = cloud
        .list_servers()
        .await?
        .into_iter()
        .filter(|r| r.get("status").and_then(Value::as_str) != Some("DELETED"))
        .collect();
    let volumes = if cloud.has_volume_service() {
        cloud.list_volumes().await?
    } else {
        Vec::new()
    };
    let fips = cloud.list_floating_ips().await?;
    let sgs = cloud.list_security_groups().await?;
    let now = clock.now_ms();

    let owned_of = |kind: CheckResourceKind, rows: &[Value]| -> Vec<OpenStackOwnedResource> {
        rows.iter()
            .filter_map(|r| OpenStackOwnedResource::from_row(kind, r, check_key, project_id, now))
            .collect()
    };

    let owned_fips = owned_of(CheckResourceKind::FloatingIp, &fips);
    let owned_servers = owned_of(CheckResourceKind::Server, &servers);
    let owned_volumes = owned_of(CheckResourceKind::Volume, &volumes);
    let owned_sgs = owned_of(CheckResourceKind::SecurityGroup, &sgs);

    let other_server_count = servers.len().saturating_sub(owned_servers.len());
    let other_volume_count = volumes.len().saturating_sub(owned_volumes.len());

    let mut owned = Vec::new();
    owned.extend(owned_fips);
    owned.extend(owned_servers);
    owned.extend(owned_volumes);
    owned.extend(owned_sgs);

    Ok(OwnedListing {
        owned,
        other_server_count,
        other_volume_count,
    })
}

fn attached_server_ids(row: &Value) -> Vec<String> {
    row.get("attachments")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    a.get("server_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn err_msg(err: &LifecycleErr) -> &str {
    match err {
        LifecycleErr::Refused(m) => m,
        LifecycleErr::Fault(f) => &f.message,
    }
}

async fn remove_owned_resources(
    cloud: &OpenStackLifecycleCloud,
    clock: &dyn OpenStackClock,
    resources: &[OpenStackOwnedResource],
    all_owned: &[OpenStackOwnedResource],
) -> OpenStackLifecycleJanitorResult {
    let mut removed = Vec::new();
    let mut errors = Vec::new();
    let mut remaining_count = 0usize;

    let note = |removed: &mut Vec<OpenStackCheckRemovedResource>, res: &OpenStackOwnedResource| {
        removed.push(OpenStackCheckRemovedResource {
            kind: res.kind.as_str().to_string(),
            id: res.id.clone(),
            name: res.name.clone(),
            age_in_minutes: (res.age_in_ms.max(0) as f64 / 60_000.0).round() as u64,
        });
    };

    for fip in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::FloatingIp)
    {
        match cloud.delete_floating_ip(fip).await {
            Ok(()) => note(&mut removed, fip),
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", fip.name, err_msg(&err)));
            }
        }
    }

    let mut deleted_servers = Vec::new();
    for srv in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::Server)
    {
        match cloud.delete_server(srv).await {
            Ok(()) => {
                deleted_servers.push(srv);
                note(&mut removed, srv);
            }
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", srv.name, err_msg(&err)));
            }
        }
    }

    let servers_gone_by = clock.now_ms() + JANITOR_SERVER_GONE_WAIT_IN_MS;
    for srv in deleted_servers {
        while clock.now_ms() < servers_gone_by {
            match cloud.get_server(&srv.id).await {
                Ok(None) => break,
                Ok(Some(row)) if row.get("status").and_then(Value::as_str) == Some("DELETED") => {
                    break;
                }
                Ok(_) => clock.sleep(JANITOR_SWEEP_POLL_IN_MS).await,
                Err(_) => break,
            }
        }
    }

    let owned_server_ids: HashSet<&str> = all_owned
        .iter()
        .filter(|r| r.kind == CheckResourceKind::Server)
        .map(|r| r.id.as_str())
        .collect();

    for vol in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::Volume)
    {
        if let Some(stranger) = attached_server_ids(&vol.row)
            .into_iter()
            .find(|sid| !owned_server_ids.contains(sid.as_str()))
        {
            remaining_count += 1;
            errors.push(format!(
                "{} is attached to server {stranger}, which this check did not make, so it was left as it is.",
                vol.name
            ));
            continue;
        }

        let free_by = clock.now_ms() + JANITOR_VOLUME_FREE_WAIT_IN_MS;
        let mut row: Option<Value> = Some(vol.row.clone());
        let mut poll_err: Option<String> = None;

        while let Some(ref cur) = row {
            let st = cur.get("status").and_then(Value::as_str).unwrap_or("");
            if !VOLUME_IN_USE_STATUSES.contains(&st) || clock.now_ms() >= free_by {
                break;
            }
            clock.sleep(JANITOR_SWEEP_POLL_IN_MS).await;
            match cloud.get_volume(&vol.id).await {
                Ok(next) => row = next,
                Err(e) => {
                    poll_err = Some(e.to_string());
                    break;
                }
            }
        }

        if let Some(msg) = poll_err {
            remaining_count += 1;
            errors.push(format!("Could not delete {}: {msg}", vol.name));
            continue;
        }
        let Some(ref cur) = row else {
            note(&mut removed, vol);
            continue;
        };
        let st = cur.get("status").and_then(Value::as_str).unwrap_or("");
        if VOLUME_IN_USE_STATUSES.contains(&st) {
            remaining_count += 1;
            continue;
        }
        match cloud.delete_volume(vol).await {
            Ok(()) => note(&mut removed, vol),
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", vol.name, err_msg(&err)));
            }
        }
    }

    for sg in resources
        .iter()
        .filter(|r| r.kind == CheckResourceKind::SecurityGroup)
    {
        match cloud.delete_security_group(sg).await {
            Ok(()) => note(&mut removed, sg),
            Err(LifecycleErr::Fault(ref f)) if f.code == Some(409) => {
                remaining_count += 1;
            }
            Err(err) => {
                remaining_count += 1;
                errors.push(format!("Could not delete {}: {}", sg.name, err_msg(&err)));
            }
        }
    }

    OpenStackLifecycleJanitorResult {
        removed,
        remaining_count,
        errors,
    }
}

// =========================================================================
// Lifecycle Check (`OpenStackLifecycleCheck.ts`)
// =========================================================================

pub const SERVER_ACTIVE_TIMEOUT_IN_MS: i64 = 10 * 60_000;
pub const PING_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub const VOLUME_AVAILABLE_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub const VOLUME_ATTACH_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub const VOLUME_DETACH_TIMEOUT_IN_MS: i64 = 3 * 60_000;
pub const VOLUME_DELETE_TIMEOUT_IN_MS: i64 = 3 * 60_000;
pub const SERVER_DELETE_TIMEOUT_IN_MS: i64 = 5 * 60_000;
pub const SECURITY_GROUP_DELETE_TIMEOUT_IN_MS: i64 = 2 * 60_000;
pub const CLEANUP_RESERVE_IN_MS: i64 = 5 * 60_000;
const MINIMUM_CLEANUP_WAIT_IN_MS: i64 = 60_000;
const PING_ATTEMPT_TIMEOUT_IN_MS: u64 = 3_000;
const PING_RETRY_DELAY_IN_MS: u64 = 5_000;
const LIFECYCLE_KEYSTONE_TIMEOUT_IN_MS: u64 = 30_000;
const LIFECYCLE_REGIONS_AT_A_TIME: usize = 4;
const POLL_DELAYS_IN_MS: [u64; 6] = [1_000, 2_000, 2_000, 3_000, 3_000, 5_000];
const POLL_DELAY_AFTERWARDS_IN_MS: u64 = 10_000;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn get_openstack_lifecycle_run_budget_in_ms(interval_in_minutes: u64) -> i64 {
    let mins = interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES) as i64;
    ((mins * 60_000 * 9) / 10).min(40 * 60_000)
}

fn lifecycle_budget_ms(interval_in_minutes: u64) -> i64 {
    get_openstack_lifecycle_run_budget_in_ms(interval_in_minutes)
}

pub fn get_openstack_janitor_age_in_ms(interval_in_minutes: u64) -> i64 {
    let mins = interval_in_minutes.max(MIN_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES) as i64;
    mins * 2 * 60_000
}

fn poll_delay_ms(attempt: usize) -> u64 {
    POLL_DELAYS_IN_MS
        .get(attempt)
        .copied()
        .unwrap_or(POLL_DELAY_AFTERWARDS_IN_MS)
}

fn describe_wait(ms: i64) -> String {
    let mins = (ms as f64 / 60_000.0).round() as i64;
    if mins >= 2 {
        format!("{mins} minutes")
    } else {
        format!("{} seconds", (ms as f64 / 1000.0).round() as i64)
    }
}

fn describe_others(count: usize, what: &str) -> String {
    if count == 1 {
        format!("1 {what}")
    } else {
        format!("{count} {what}s")
    }
}

fn step_phase(step: &str) -> &'static str {
    match step {
        "token" | "credential_check" => "credential",
        "prepare" | "server_create" | "server_active" => "boot",
        "security_group_create" | "floating_ip_create" | "ping" => "floating_ip",
        "volume_create" | "volume_attach" => "volume",
        _ => "cleanup",
    }
}

fn step_source(step: &str) -> &'static str {
    match step {
        "server_create" | "server_active" | "server_delete" | "volume_attach" | "volume_detach"
        | "credential_check" | "prepare" | "janitor" => "nova",
        "volume_create" | "volume_delete" => "cinder",
        "token" => "keystone",
        "ping" => "probe",
        _ => "neutron",
    }
}

fn read_server_fault(server: &Value) -> OpenStackCheckFault {
    let fault = server.get("fault").and_then(Value::as_object);
    let msg = fault
        .and_then(|f| f.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Nova says the server is in ERROR, and gave no fault.");
    let code = fault
        .and_then(|f| json_to_f64(f.get("code")))
        .filter(|c| *c > 0.0)
        .map(|c| c as u16);
    OpenStackCheckFault {
        source: "nova".to_string(),
        code,
        message: bound_fault_message(msg),
    }
}

fn num_val(v: Option<&Value>) -> f64 {
    json_to_f64(v).unwrap_or(0.0)
}

fn str_val(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

fn names_of(rows: &[&Value]) -> String {
    rows.iter()
        .map(|r| {
            let n = str_val(r.get("name"));
            if n.is_empty() {
                str_val(r.get("id"))
            } else {
                n
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn find_by_id_or_name<'a>(
    rows: &'a [Value],
    wanted: &str,
    what: &str,
) -> Result<&'a Value, String> {
    if let Some(by_id) = rows.iter().find(|r| str_val(r.get("id")) == wanted) {
        return Ok(by_id);
    }
    let named: Vec<&Value> = rows
        .iter()
        .filter(|r| str_val(r.get("name")) == wanted)
        .collect();
    match named.len() {
        1 => Ok(named[0]),
        0 => Err(format!("This project can see no {what} called {wanted}.")),
        n => Err(format!(
            "{n} {what}s are called {wanted}. Give this check the one you mean by its ID."
        )),
    }
}

fn choose_image(images: &[Value]) -> Option<&Value> {
    let mut by_size: Vec<&Value> = images.iter().collect();
    by_size.sort_by(|a, b| {
        num_val(a.get("size"))
            .total_cmp(&num_val(b.get("size")))
            .then_with(|| str_val(a.get("name")).cmp(str_val(b.get("name"))))
    });
    by_size
        .iter()
        .copied()
        .find(|img| {
            str_val(img.get("name"))
                .to_ascii_lowercase()
                .contains("cirros")
        })
        .or_else(|| by_size.first().copied())
}

fn choose_flavor<'a>(flavors: &'a [Value], image: &Value) -> Option<&'a Value> {
    let min_ram = num_val(image.get("min_ram"));
    let min_disk = num_val(image.get("min_disk"))
        .max((num_val(image.get("size")) / GIB).ceil())
        .max(1.0);
    let mut fits: Vec<&Value> = flavors
        .iter()
        .filter(|f| {
            f.get("OS-FLV-DISABLED:disabled").and_then(Value::as_bool) != Some(true)
                && num_val(f.get("ram")) >= min_ram
                && num_val(f.get("disk")) >= min_disk
        })
        .collect();
    fits.sort_by(|a, b| {
        num_val(a.get("ram"))
            .total_cmp(&num_val(b.get("ram")))
            .then_with(|| num_val(a.get("vcpus")).total_cmp(&num_val(b.get("vcpus"))))
            .then_with(|| num_val(a.get("disk")).total_cmp(&num_val(b.get("disk"))))
            .then_with(|| str_val(a.get("name")).cmp(str_val(b.get("name"))))
    });
    fits.first().copied()
}

fn is_external_net(net: &Value) -> bool {
    net.get("router:external").and_then(Value::as_bool) == Some(true)
}

fn choose_network<'a>(networks: &'a [Value], project_id: &str) -> Result<&'a Value, String> {
    let usable: Vec<&Value> = networks
        .iter()
        .filter(|n| {
            !is_external_net(n)
                && n.get("subnets")
                    .and_then(Value::as_array)
                    .is_some_and(|s| !s.is_empty())
        })
        .collect();
    let own: Vec<&Value> = usable
        .iter()
        .copied()
        .filter(|n| {
            str_val(n.get("project_id")) == project_id || str_val(n.get("tenant_id")) == project_id
        })
        .collect();
    let candidates = if !own.is_empty() { own } else { usable };
    match candidates.len() {
        1 => Ok(candidates[0]),
        0 => Err(
            "This project can see no network with a subnet to plug a server into. Create one in the project, or share one with it.".to_string(),
        ),
        _ => Err(format!(
            "This project can see several networks a server could go on: {}. Name one in the check's settings.",
            names_of(&candidates)
        )),
    }
}

struct PreparedRun {
    flavor_id: String,
    image_id: String,
    network_id: String,
    floating_network_id: Option<String>,
    floating_network_error: Option<OpenStackCheckFault>,
}

enum WaitPoll {
    Done,
    Pending(Option<String>),
}

async fn wait_for_condition<F, Fut>(
    clock: &dyn OpenStackClock,
    auth_url: &str,
    timeout_in_ms: i64,
    source: &str,
    what: &str,
    mut poll: F,
) -> Result<(), LifecycleErr>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<WaitPoll, Result<LifecycleErr, OpenStackTransportError>>>,
{
    let stop_at = clock.now_ms() + timeout_in_ms;
    let mut attempt = 0usize;
    let mut sofar: Option<String> = None;

    loop {
        let last_err = match poll().await {
            Ok(WaitPoll::Done) => return Ok(()),
            Ok(WaitPoll::Pending(note)) => {
                if note.is_some() {
                    sofar = note;
                }
                None
            }
            Err(Ok(final_err)) => return Err(final_err),
            Err(Err(transport_err)) => {
                Some(transport_err_to_fault(&transport_err, auth_url, source))
            }
        };

        let delay = poll_delay_ms(attempt);
        attempt += 1;
        if clock.now_ms() + delay as i64 >= stop_at {
            if let Some(err) = last_err {
                return Err(err);
            }
            let suffix = sofar.map(|s| format!(" {s}")).unwrap_or_default();
            return Err(fault_err(
                source,
                format!("{what} after {}.{suffix}", describe_wait(timeout_in_ms)),
                None,
            ));
        }
        clock.sleep(delay).await;
    }
}

struct RegionRun<'a> {
    job: &'a OpenStackLifecycleCheckJob,
    deps: &'a OpenStackCheckDeps,
    cloud: &'a OpenStackLifecycleCloud,
    region_name: String,
    run_id: String,
    started_at: i64,
    project_id: String,
    project_name: Option<String>,
    options: OpenStackLifecycleCheckOptions,
    budget_in_ms: i64,
    steps: Vec<OpenStackLifecycleStepResult>,
    warnings: Vec<String>,
    status: String,
    message: Option<String>,
    janitor: Option<OpenStackLifecycleJanitorResult>,
    leftover_count: usize,
    trace_id: Option<String>,
    security_group: Option<OpenStackOwnedResource>,
    server: Option<OpenStackOwnedResource>,
    floating_ip: Option<OpenStackOwnedResource>,
    volume: Option<OpenStackOwnedResource>,
    is_volume_attached: bool,
}

impl<'a> RegionRun<'a> {
    fn now(&self) -> i64 {
        self.deps.clock.now_ms()
    }

    fn name_of(&self, part: &str) -> Result<String, LifecycleErr> {
        build_openstack_check_name(&self.job.check_key, &self.run_id, part)
            .map_err(|e| fault_err("probe", e, None))
    }

    fn forward_time(&self, wanted: i64) -> i64 {
        let remaining = self.started_at + self.budget_in_ms - CLEANUP_RESERVE_IN_MS - self.now();
        wanted.min(remaining).max(1_000)
    }

    fn cleanup_time(&self, wanted: i64) -> i64 {
        let remaining = self.started_at + self.budget_in_ms - self.now();
        wanted.min(remaining).max(MINIMUM_CLEANUP_WAIT_IN_MS)
    }

    async fn run_step<T, F, Fut>(
        &mut self,
        step_name: &str,
        is_signed: bool,
        work: F,
    ) -> Result<Option<T>, LifecycleErr>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, LifecycleErr>>,
    {
        let step_started = self.now();
        let trace_id = if is_signed {
            self.cloud.begin_trace()
        } else {
            None
        };
        let outcome = work().await;
        self.cloud.end_trace();
        let dur = (self.now() - step_started).max(0) as u64;

        match outcome {
            Ok(val) => {
                self.steps.push(OpenStackLifecycleStepResult {
                    step: step_name.to_string(),
                    status: "Passed".to_string(),
                    duration_in_ms: dur,
                    fault: None,
                    trace_id,
                });
                Ok(Some(val))
            }
            Err(LifecycleErr::Refused(msg)) => Err(LifecycleErr::Refused(msg)),
            Err(LifecycleErr::Fault(f)) => {
                let final_fault = if f.source.is_empty() {
                    OpenStackCheckFault {
                        source: step_source(step_name).to_string(),
                        code: f.code,
                        message: f.message,
                    }
                } else {
                    f
                };
                self.steps.push(OpenStackLifecycleStepResult {
                    step: step_name.to_string(),
                    status: "Failed".to_string(),
                    duration_in_ms: dur,
                    fault: Some(final_fault),
                    trace_id,
                });
                Ok(None)
            }
        }
    }

    async fn execute(mut self, token_step: OpenStackLifecycleStepResult) -> OpenStackLifecycleRun {
        self.steps.push(token_step);
        if let Err(LifecycleErr::Refused(msg)) = self.run_steps().await {
            self.status = "Refused".to_string();
            self.message = Some(msg);
        }
        self.finish()
    }

    async fn run_steps(&mut self) -> Result<(), LifecycleErr> {
        // 1. Behavioral credential check (admin-only reads must return no rows)
        let cloud = self.cloud;
        let cred_ok = self
            .run_step("credential_check", false, || async move {
                let mut reachable: Vec<&str> = Vec::new();
                for read in &ADMIN_ONLY_READS {
                    if cloud.reads_rows(read).await? {
                        reachable.push(read.read);
                    }
                }
                if !reachable.is_empty() {
                    return Err(LifecycleErr::Refused(get_check_reach_refusal(&reachable)));
                }
                Ok(())
            })
            .await?
            .is_some();
        if !cred_ok {
            return Ok(());
        }

        // 2. List owned resources
        let check_key = self.job.check_key.clone();
        let project_id = self.project_id.clone();
        let clock = self.deps.clock.as_ref();
        let Some(found) = self
            .run_step("prepare", false, || {
                list_owned_resources(cloud, &check_key, &project_id, clock)
            })
            .await?
        else {
            return Ok(());
        };

        if found.other_server_count > 0 || found.other_volume_count > 0 {
            let proj_label = self.project_name.as_deref().unwrap_or(&self.project_id);
            self.warnings.push(format!(
                "Project {proj_label} also holds {} and {} this check did not make, so it is not a project of its own. They are not touched, but they share its quota.",
                describe_others(found.other_server_count, "server"),
                describe_others(found.other_volume_count, "volume")
            ));
        }

        // 3. Overlap guard
        if !self.job.is_sweep_only {
            if let Some(young) = found.owned.iter().find(|r| r.age_in_ms < self.budget_in_ms) {
                self.status = "Skipped".to_string();
                self.message = Some(format!(
                    "Skipped: {} is {} old, and a run can take {}, so another run may be going.",
                    young.name,
                    describe_wait(young.age_in_ms.max(0)),
                    describe_wait(self.budget_in_ms)
                ));
                return Ok(());
            }
        }

        // 4. Janitor sweep
        let age_limit = get_openstack_janitor_age_in_ms(self.job.interval_in_minutes);
        let old: Vec<OpenStackOwnedResource> = found
            .owned
            .iter()
            .filter(|r| r.age_in_ms > age_limit)
            .cloned()
            .collect();
        let young_remaining = found.owned.len() - old.len();
        let all_owned = found.owned;
        let janitor_res = Arc::new(Mutex::new(None::<OpenStackLifecycleJanitorResult>));
        let janitor_ref = Arc::clone(&janitor_res);
        let _ = self
            .run_step("janitor", false, || async move {
                let res = remove_owned_resources(cloud, clock, &old, &all_owned).await;
                let first_err = res.errors.first().cloned();
                *janitor_ref.lock() = Some(OpenStackLifecycleJanitorResult {
                    removed: res.removed,
                    remaining_count: res.remaining_count + young_remaining,
                    errors: res.errors,
                });
                if let Some(err) = first_err {
                    return Err(fault_err("probe", err, None));
                }
                Ok(())
            })
            .await?;
        if let Some(jr) = janitor_res.lock().take() {
            for e in &jr.errors {
                self.warnings.push(e.clone());
            }
            self.janitor = Some(jr);
        }

        if self.job.is_sweep_only {
            self.status = "Swept".to_string();
            return Ok(());
        }

        // 5. Prepare flavor / image / networks
        let opts = self.options.clone();
        let pid = self.project_id.clone();
        let prepared = self
            .run_step("prepare", false, || async move {
                let images = cloud.list_images().await?;
                let flavors = cloud.list_flavors().await?;
                let networks = cloud.list_networks().await?;

                let image = if let Some(ref wanted) = opts.image {
                    find_by_id_or_name(&images, wanted, "image")
                        .map_err(|e| fault_err("glance", e, None))?
                } else {
                    choose_image(&images).ok_or_else(|| {
                        fault_err("glance", "This project can see no active image to boot.", None)
                    })?
                };

                let flavor = if let Some(ref wanted) = opts.flavor {
                    find_by_id_or_name(&flavors, wanted, "flavor")
                        .map_err(|e| fault_err("nova", e, None))?
                } else {
                    choose_flavor(&flavors, image).ok_or_else(|| {
                        fault_err(
                            "nova",
                            format!(
                                "This project can use no flavor that fits image {}. Give the project access to a small one, or name one in the check's settings.",
                                str_val(image.get("name"))
                            ),
                            None,
                        )
                    })?
                };

                let network = if let Some(ref wanted) = opts.network {
                    find_by_id_or_name(&networks, wanted, "network")
                        .map_err(|e| fault_err("neutron", e, None))?
                } else {
                    choose_network(&networks, &pid)
                        .map_err(|e| fault_err("neutron", e, None))?
                };

                let mut floating_network_id = None;
                let mut floating_network_error = None;
                if opts.is_floating_ip_enabled {
                    if let Some(ref wanted) = opts.floating_ip_network {
                        match find_by_id_or_name(&networks, wanted, "network") {
                            Ok(net) => {
                                floating_network_id = Some(str_val(net.get("id")).to_string())
                            }
                            Err(e) => {
                                floating_network_error = Some(OpenStackCheckFault {
                                    source: "neutron".to_string(),
                                    code: None,
                                    message: bound_fault_message(&e),
                                })
                            }
                        }
                    } else {
                        let external: Vec<&Value> =
                            networks.iter().filter(|n| is_external_net(n)).collect();
                        if external.len() == 1 {
                            floating_network_id = Some(str_val(external[0].get("id")).to_string());
                        } else {
                            let msg = if external.is_empty() {
                                "This project can see no external network to take a floating IP from.".to_string()
                            } else {
                                format!(
                                    "This project can see several external networks: {}. Name one in the check's settings.",
                                    names_of(&external)
                                )
                            };
                            floating_network_error = Some(OpenStackCheckFault {
                                source: "neutron".to_string(),
                                code: None,
                                message: bound_fault_message(&msg),
                            });
                        }
                    }
                }

                Ok(PreparedRun {
                    flavor_id: str_val(flavor.get("id")).to_string(),
                    image_id: str_val(image.get("id")).to_string(),
                    network_id: str_val(network.get("id")).to_string(),
                    floating_network_id,
                    floating_network_error,
                })
            })
            .await?;

        self.merge_prepare_steps();
        let Some(prepared) = prepared else {
            return Ok(());
        };

        // 6. Forward steps + guaranteed cleanup
        let forward_res = self.go_forward(&prepared).await;
        let cleanup_res = self.clean_up().await;
        forward_res?;
        cleanup_res
    }

    fn merge_prepare_steps(&mut self) {
        let positions: Vec<usize> = self
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.step == "prepare")
            .map(|(i, _)| i)
            .collect();
        if positions.len() != 2 {
            return;
        }
        let second = self.steps.remove(positions[1]);
        let first = &mut self.steps[positions[0]];
        first.duration_in_ms = first.duration_in_ms.saturating_add(second.duration_in_ms);
        first.status = second.status;
        if second.fault.is_some() {
            first.fault = second.fault;
        }
    }

    async fn go_forward(&mut self, prepared: &PreparedRun) -> Result<(), LifecycleErr> {
        let cloud = self.cloud;

        if self.options.is_floating_ip_enabled && prepared.floating_network_id.is_some() {
            let sg_name = self.name_of("sg")?;
            let run_id = self.run_id.clone();
            let made_sg = Arc::new(Mutex::new(None::<OpenStackOwnedResource>));
            let made_ref = Arc::clone(&made_sg);
            let _ = self
                .run_step("security_group_create", true, || async move {
                    let sg = cloud.create_security_group(sg_name, run_id).await?;
                    *made_ref.lock() = Some(sg.clone());
                    cloud.allow_ping(&sg).await?;
                    Ok(())
                })
                .await?;
            self.security_group = made_sg.lock().take();
        }

        let srv_name = self.name_of("server")?;
        let run_id = self.run_id.clone();
        let sg_for_boot = self.security_group.clone();
        let fid = prepared.flavor_id.clone();
        let iid = prepared.image_id.clone();
        let nid = prepared.network_id.clone();
        let created_srv = self
            .run_step("server_create", true, || async move {
                cloud
                    .create_server(srv_name, run_id, &fid, &iid, &nid, sg_for_boot.as_ref())
                    .await
            })
            .await?;

        self.trace_id = self
            .steps
            .iter()
            .find(|s| s.step == "server_create")
            .and_then(|s| s.trace_id.clone());

        let Some(server) = created_srv else {
            return Ok(());
        };
        self.server = Some(server.clone());

        let active_timeout = self.forward_time(SERVER_ACTIVE_TIMEOUT_IN_MS);
        let srv_id = server.id.clone();
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let active_ok = self
            .run_step("server_active", false, || {
                let srv_id = srv_id.clone();
                let clock = Arc::clone(&clock);
                let auth_url = auth_url.clone();
                async move {
                    wait_for_condition(
                        clock.as_ref(),
                        &auth_url,
                        active_timeout,
                        "nova",
                        "The server never reached ACTIVE",
                        || {
                            let srv_id = srv_id.clone();
                            async move {
                                let row = cloud.get_server(&srv_id).await.map_err(Err)?;
                                let Some(row) = row else {
                                    return Err(Ok(fault_err(
                                        "nova",
                                        "The server is gone: Nova no longer has it.",
                                        Some(404),
                                    )));
                                };
                                let st = str_val(row.get("status"));
                                if st == "ACTIVE" {
                                    return Ok(WaitPoll::Done);
                                }
                                if st == "ERROR" {
                                    return Err(Ok(LifecycleErr::Fault(read_server_fault(&row))));
                                }
                                let task = str_val(row.get("OS-EXT-STS:task_state"));
                                let task_part = if task.is_empty() {
                                    String::new()
                                } else {
                                    format!(" ({task})")
                                };
                                Ok(WaitPoll::Pending(Some(format!(
                                    "Nova still says {st}{task_part}, and gave no fault."
                                ))))
                            }
                        },
                    )
                    .await
                }
            })
            .await?
            .is_some();

        if !active_ok {
            return Ok(());
        }

        if self.options.is_floating_ip_enabled {
            self.floating_ip_part(&server, prepared).await?;
        }

        if self.options.is_volume_enabled && self.cloud.has_volume_service() {
            self.volume_part(&server).await?;
        }

        Ok(())
    }

    async fn floating_ip_part(
        &mut self,
        server: &OpenStackOwnedResource,
        prepared: &PreparedRun,
    ) -> Result<(), LifecycleErr> {
        if let Some(ref fip_err) = prepared.floating_network_error {
            let err = fip_err.clone();
            let _ = self
                .run_step("floating_ip_create", false, || async move {
                    Err::<(), LifecycleErr>(LifecycleErr::Fault(err))
                })
                .await?;
            return Ok(());
        }

        if self
            .steps
            .iter()
            .any(|s| s.step == "security_group_create" && s.status == "Failed")
        {
            return Ok(());
        }

        let fip_name = self.name_of("fip")?;
        let run_id = self.run_id.clone();
        let net_id = prepared.floating_network_id.clone().unwrap_or_default();
        let srv_id = server.id.clone();
        let cloud = self.cloud;
        let made = self
            .run_step("floating_ip_create", true, || async move {
                let port = cloud.get_port_of_server(&srv_id).await?;
                let port_id = port
                    .as_ref()
                    .and_then(|p| p.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        fault_err(
                            "neutron",
                            "The server is ACTIVE, and Neutron says it has no port.",
                            None,
                        )
                    })?
                    .to_string();
                cloud
                    .create_floating_ip(fip_name, run_id, &net_id, &port_id)
                    .await
            })
            .await?;

        let Some((fip_res, addr)) = made else {
            return Ok(());
        };
        let fip_id = fip_res.id.clone();
        self.floating_ip = Some(fip_res);

        let wait_ms = self.forward_time(PING_TIMEOUT_IN_MS);
        let deps = self.deps;
        let _ = self
            .run_step("ping", false, || async move {
                if addr.parse::<IpAddr>().is_err() || is_forbidden_host_literal(&addr) {
                    return Err(fault_err(
                        "neutron",
                        format!(
                            "Neutron gave this floating IP the address {addr}, which a probe does not ping."
                        ),
                        None,
                    ));
                }
                let stop_at = deps.clock.now_ms() + wait_ms;
                loop {
                    if (deps.ping)(addr.clone(), PING_ATTEMPT_TIMEOUT_IN_MS).await {
                        return Ok(());
                    }
                    if deps.clock.now_ms() + PING_RETRY_DELAY_IN_MS as i64 >= stop_at {
                        break;
                    }
                    deps.clock.sleep(PING_RETRY_DELAY_IN_MS).await;
                }
                let fip_desc = match cloud.get_floating_ip(&fip_id).await {
                    Ok(Some(row)) => {
                        let st = str_val(row.get("status"));
                        format!(
                            "Neutron says its status is {}.",
                            if st.is_empty() { "unknown" } else { st }
                        )
                    }
                    Ok(None) => "Neutron says its status is unknown.".to_string(),
                    Err(_) => String::new(),
                };
                Err(fault_err(
                    "probe",
                    format!(
                        "No reply from {addr} in {}. {fip_desc}",
                        describe_wait(wait_ms)
                    ),
                    None,
                ))
            })
            .await?;
        Ok(())
    }

    async fn volume_part(&mut self, server: &OpenStackOwnedResource) -> Result<(), LifecycleErr> {
        let vol_name = self.name_of("volume")?;
        let run_id = self.run_id.clone();
        let size = self
            .options
            .volume_size_in_gib
            .unwrap_or(DEFAULT_OPENSTACK_LIFECYCLE_VOLUME_SIZE_IN_GIB);
        let vol_type = self.options.volume_type.clone();
        let avail_timeout = self.forward_time(VOLUME_AVAILABLE_TIMEOUT_IN_MS);
        let cloud = self.cloud;

        let created_vol = Arc::new(Mutex::new(None::<OpenStackOwnedResource>));
        let created_ref = Arc::clone(&created_vol);
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let vol_ok = self
            .run_step("volume_create", true, || async move {
                let vol = cloud
                    .create_volume(vol_name, run_id, size, vol_type.as_deref())
                    .await?;
                *created_ref.lock() = Some(vol.clone());
                let vol_id = vol.id.clone();
                wait_for_condition(
                    clock.as_ref(),
                    &auth_url,
                    avail_timeout,
                    "cinder",
                    "The volume never became available",
                    || {
                        let vol_id = vol_id.clone();
                        async move {
                            let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                            let Some(row) = row else {
                                return Err(Ok(fault_err(
                                    "cinder",
                                    "The volume is gone: Cinder no longer has it.",
                                    Some(404),
                                )));
                            };
                            let st = str_val(row.get("status"));
                            if st == "available" {
                                return Ok(WaitPoll::Done);
                            }
                            if st.starts_with("error") {
                                let msg = cloud
                                    .get_volume_messages(&vol_id)
                                    .await
                                    .ok()
                                    .and_then(|m| m.into_iter().next())
                                    .unwrap_or_else(|| {
                                        format!(
                                            "Cinder says the volume is in {st}, and gave no reason."
                                        )
                                    });
                                return Err(Ok(fault_err("cinder", msg, None)));
                            }
                            Ok(WaitPoll::Pending(Some(format!("Cinder still says {st}."))))
                        }
                    },
                )
                .await?;
                Ok(())
            })
            .await?
            .is_some();

        self.volume = created_vol.lock().take();
        if !vol_ok {
            return Ok(());
        }
        let Some(vol) = self.volume.clone() else {
            return Ok(());
        };

        let attach_timeout = self.forward_time(VOLUME_ATTACH_TIMEOUT_IN_MS);
        let attached_flag = Arc::new(Mutex::new(false));
        let flag_ref = Arc::clone(&attached_flag);
        let srv = server.clone();
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let _ = self
            .run_step("volume_attach", true, || async move {
                cloud.attach_volume(&srv, &vol).await?;
                *flag_ref.lock() = true;
                wait_for_condition(
                    clock.as_ref(),
                    &auth_url,
                    attach_timeout,
                    "cinder",
                    "The volume never attached",
                    || {
                        let vol_id = vol.id.clone();
                        let srv_id = srv.id.clone();
                        let flag_ref = Arc::clone(&flag_ref);
                        async move {
                            let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                            let Some(row) = row else {
                                return Err(Ok(fault_err(
                                    "cinder",
                                    "The volume is gone: Cinder no longer has it.",
                                    Some(404),
                                )));
                            };
                            let st = str_val(row.get("status"));
                            if st == "in-use" {
                                return Ok(WaitPoll::Done);
                            }
                            if st == "available" || st.starts_with("error") {
                                *flag_ref.lock() = false;
                                if let Some(cinder_msg) = cloud
                                    .get_volume_messages(&vol_id)
                                    .await
                                    .ok()
                                    .and_then(|m| m.into_iter().next())
                                {
                                    return Err(Ok(fault_err("cinder", cinder_msg, None)));
                                }
                                let nova_msg = cloud
                                    .get_attach_action_message(&srv_id)
                                    .await
                                    .ok()
                                    .flatten();
                                let msg = match nova_msg {
                                    Some(m) => format!(
                                        "Nova's attach_volume action says: {m}. Cinder says the volume is {st}."
                                    ),
                                    None => format!(
                                        "The attach was accepted, and Cinder says the volume is {st}. Neither service said why."
                                    ),
                                };
                                return Err(Ok(fault_err("nova", msg, None)));
                            }
                            Ok(WaitPoll::Pending(Some(format!("Cinder still says {st}."))))
                        }
                    },
                )
                .await
            })
            .await?;
        self.is_volume_attached = *attached_flag.lock();
        Ok(())
    }

    async fn clean_up(&mut self) -> Result<(), LifecycleErr> {
        let server = self.server.clone();
        let volume = self.volume.clone();
        let cloud = self.cloud;

        let mut vol_still_attached = false;
        if let (Some(ref srv), Some(ref vol)) = (&server, &volume) {
            if self.is_volume_attached {
                let detach_timeout = self.cleanup_time(VOLUME_DETACH_TIMEOUT_IN_MS);
                let srv = srv.clone();
                let vol = vol.clone();
                let clock = Arc::clone(&self.deps.clock);
                let auth_url = self.job.auth_url.clone();
                let detached = self
                    .run_step("volume_detach", true, || async move {
                        cloud.detach_volume(&srv, &vol).await?;
                        wait_for_condition(
                            clock.as_ref(),
                            &auth_url,
                            detach_timeout,
                            "cinder",
                            "The volume never detached",
                            || {
                                let vol_id = vol.id.clone();
                                async move {
                                    let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                                    match row {
                                        None => Ok(WaitPoll::Done),
                                        Some(r) if str_val(r.get("status")) == "available" => {
                                            Ok(WaitPoll::Done)
                                        }
                                        Some(r) => Ok(WaitPoll::Pending(Some(format!(
                                            "Cinder still says {}.",
                                            str_val(r.get("status"))
                                        )))),
                                    }
                                }
                            },
                        )
                        .await
                    })
                    .await?
                    .is_some();
                vol_still_attached = !detached;
            }
        }

        if let Some(ref vol) = volume {
            if !vol_still_attached {
                self.delete_volume_step(vol).await?;
            }
        }

        if let Some(fip) = self.floating_ip.clone() {
            let _ = self
                .run_step("floating_ip_delete", true, || async move {
                    cloud.delete_floating_ip(&fip).await
                })
                .await?;
        }

        if let Some(srv) = server.clone() {
            let del_timeout = self.cleanup_time(SERVER_DELETE_TIMEOUT_IN_MS);
            let clock = Arc::clone(&self.deps.clock);
            let auth_url = self.job.auth_url.clone();
            let _ = self
                .run_step("server_delete", true, || async move {
                    cloud.delete_server(&srv).await?;
                    wait_for_condition(
                        clock.as_ref(),
                        &auth_url,
                        del_timeout,
                        "nova",
                        "The server was not gone",
                        || {
                            let srv_id = srv.id.clone();
                            async move {
                                let row = cloud.get_server(&srv_id).await.map_err(Err)?;
                                match row {
                                    None => Ok(WaitPoll::Done),
                                    Some(r) if str_val(r.get("status")) == "DELETED" => {
                                        Ok(WaitPoll::Done)
                                    }
                                    Some(r) => {
                                        let st = str_val(r.get("status"));
                                        let task = str_val(r.get("OS-EXT-STS:task_state"));
                                        let tp = if task.is_empty() {
                                            String::new()
                                        } else {
                                            format!(" ({task})")
                                        };
                                        Ok(WaitPoll::Pending(Some(format!(
                                            "Nova still says {st}{tp}."
                                        ))))
                                    }
                                }
                            }
                        },
                    )
                    .await
                })
                .await?;
        }

        if let Some(ref vol) = volume {
            if vol_still_attached {
                self.delete_volume_step(vol).await?;
            }
        }

        if let Some(sg) = self.security_group.clone() {
            let sg_timeout = self.cleanup_time(SECURITY_GROUP_DELETE_TIMEOUT_IN_MS);
            let clock = Arc::clone(&self.deps.clock);
            let auth_url = self.job.auth_url.clone();
            let _ = self
                .run_step("security_group_delete", true, || async move {
                    wait_for_condition(
                        clock.as_ref(),
                        &auth_url,
                        sg_timeout,
                        "neutron",
                        "The security group was not gone",
                        || {
                            let sg = sg.clone();
                            async move {
                                match cloud.delete_security_group(&sg).await {
                                    Ok(()) => Ok(WaitPoll::Done),
                                    Err(LifecycleErr::Fault(ref f)) if f.code == Some(409) => {
                                        Ok(WaitPoll::Pending(Some(f.message.clone())))
                                    }
                                    Err(err) => Err(Ok(err)),
                                }
                            }
                        },
                    )
                    .await
                })
                .await?;
        }

        self.check_nothing_is_left().await
    }

    async fn delete_volume_step(
        &mut self,
        vol: &OpenStackOwnedResource,
    ) -> Result<(), LifecycleErr> {
        let vol = vol.clone();
        let timeout = self.cleanup_time(VOLUME_DELETE_TIMEOUT_IN_MS);
        let cloud = self.cloud;
        let clock = Arc::clone(&self.deps.clock);
        let auth_url = self.job.auth_url.clone();
        let _ = self
            .run_step("volume_delete", true, || async move {
                cloud.delete_volume(&vol).await?;
                wait_for_condition(
                    clock.as_ref(),
                    &auth_url,
                    timeout,
                    "cinder",
                    "The volume was not gone",
                    || {
                    let vol_id = vol.id.clone();
                    async move {
                        let row = cloud.get_volume(&vol_id).await.map_err(Err)?;
                        let Some(row) = row else {
                            return Ok(WaitPoll::Done);
                        };
                        let st = str_val(row.get("status"));
                        if st == "error_deleting" {
                            let msg = cloud
                                .get_volume_messages(&vol_id)
                                .await
                                .ok()
                                .and_then(|m| m.into_iter().next())
                                .unwrap_or_else(|| {
                                    "Cinder says the volume is in error_deleting, and gave no reason.".to_string()
                                });
                            return Err(Ok(fault_err("cinder", msg, None)));
                        }
                        Ok(WaitPoll::Pending(Some(format!("Cinder still says {st}."))))
                    }
                })
                .await
            })
            .await?;
        Ok(())
    }

    async fn check_nothing_is_left(&mut self) -> Result<(), LifecycleErr> {
        match list_owned_resources(
            self.cloud,
            &self.job.check_key,
            &self.project_id,
            self.deps.clock.as_ref(),
        )
        .await
        {
            Ok(listing) => {
                let mine: Vec<OpenStackOwnedResource> = listing
                    .owned
                    .iter()
                    .filter(|r| r.run_id == self.run_id)
                    .cloned()
                    .collect();
                if mine.is_empty() {
                    return Ok(());
                }
                let res = remove_owned_resources(
                    self.cloud,
                    self.deps.clock.as_ref(),
                    &mine,
                    &listing.owned,
                )
                .await;
                self.leftover_count = mine.len().saturating_sub(res.removed.len());
                if !res.removed.is_empty() {
                    let names: Vec<&str> = res.removed.iter().map(|r| r.name.as_str()).collect();
                    self.warnings.push(format!(
                        "Deleted {} of this run's own that its steps had not: {}.",
                        res.removed.len(),
                        names.join(", ")
                    ));
                }
                self.warnings.extend(res.errors);
                Ok(())
            }
            Err(LifecycleErr::Refused(msg)) => Err(LifecycleErr::Refused(msg)),
            Err(LifecycleErr::Fault(f)) => {
                self.warnings.push(format!(
                    "Could not check that this run left nothing behind: {}",
                    f.message
                ));
                Ok(())
            }
        }
    }

    fn phases(&self) -> BTreeMap<String, String> {
        let ran = |phase: &str| {
            self.steps
                .iter()
                .filter(|s| step_phase(&s.step) == phase)
                .collect::<Vec<_>>()
        };
        let failed = |phase: &str| ran(phase).iter().any(|s| s.status == "Failed");
        let passed_step = |step: &str| {
            self.steps
                .iter()
                .any(|s| s.step == step && s.status == "Passed")
        };
        let verdict = |phase: &str, last_step: &str| -> String {
            if failed(phase) {
                "Failed".to_string()
            } else if passed_step(last_step) {
                "Passed".to_string()
            } else {
                "NotReached".to_string()
            }
        };

        let mut map = BTreeMap::new();
        map.insert(
            "credential".to_string(),
            verdict("credential", "credential_check"),
        );
        map.insert("boot".to_string(), verdict("boot", "server_active"));
        map.insert(
            "floating_ip".to_string(),
            if self.options.is_floating_ip_enabled {
                verdict("floating_ip", "ping")
            } else {
                "Off".to_string()
            },
        );
        map.insert(
            "volume".to_string(),
            if self.options.is_volume_enabled && self.cloud.has_volume_service() {
                verdict("volume", "volume_attach")
            } else {
                "Off".to_string()
            },
        );
        map.insert(
            "cleanup".to_string(),
            if failed("cleanup") {
                "Failed".to_string()
            } else if !ran("cleanup").is_empty() {
                "Passed".to_string()
            } else {
                "NotReached".to_string()
            },
        );
        map
    }

    fn finish(mut self) -> OpenStackLifecycleRun {
        let first_failure = self.steps.iter().find(|s| s.status == "Failed").cloned();
        if first_failure.is_some() && self.status == "Succeeded" {
            self.status = "Failed".to_string();
        }
        if self.options.is_volume_enabled && !self.cloud.has_volume_service() {
            self.warnings.push(format!(
                "The check is set to attach a volume, and region {} has no Cinder in its catalog, so it left that out.",
                self.region_name
            ));
        }

        let phases = self.phases();
        let finished_at = iso_ms(self.now());
        OpenStackLifecycleRun {
            run_id: self.run_id,
            region_name: self.region_name,
            started_at: iso_ms(self.started_at),
            finished_at,
            status: self.status,
            failed_step: first_failure.as_ref().map(|f| f.step.clone()),
            fault: first_failure.and_then(|f| f.fault),
            message: self.message,
            steps: self.steps,
            phases,
            janitor: self.janitor,
            leftover_count: self.leftover_count,
            verified_project_id: Some(self.project_id),
            verified_project_name: self.project_name,
            trace_id: self.trace_id,
            request_count: self.cloud.request_count(),
            write_count: self.cloud.write_count(),
            warnings: self.warnings,
        }
    }
}

fn unstarted_run(
    region_name: String,
    run_id: String,
    started_at: i64,
    finished_at: i64,
    status: &str,
    token_step: OpenStackLifecycleStepResult,
    message: Option<String>,
) -> OpenStackLifecycleRun {
    let is_failed = token_step.status == "Failed";
    let mut phases = BTreeMap::new();
    phases.insert(
        "credential".to_string(),
        if is_failed { "Failed" } else { "Passed" }.to_string(),
    );
    OpenStackLifecycleRun {
        run_id,
        region_name,
        started_at: iso_ms(started_at),
        finished_at: iso_ms(finished_at),
        status: status.to_string(),
        failed_step: is_failed.then(|| "token".to_string()),
        fault: if is_failed {
            token_step.fault.clone()
        } else {
            None
        },
        message,
        steps: vec![token_step],
        phases,
        janitor: None,
        leftover_count: 0,
        verified_project_id: None,
        verified_project_name: None,
        trace_id: None,
        request_count: 1,
        write_count: 0,
        warnings: Vec::new(),
    }
}

fn lifecycle_endpoints(
    catalog: &[OpenStackCatalogService],
    region_name: &str,
    identity_url: &str,
    endpoint_interface: &str,
) -> Option<LifecycleEndpoints> {
    let url_of = |svc: OpenStackServiceType| {
        find_openstack_endpoint(catalog, svc, region_name, endpoint_interface)
            .map(|u| to_openstack_service_base_url(svc, &u))
    };
    let compute = url_of(OpenStackServiceType::Compute)?;
    let network = url_of(OpenStackServiceType::Network)?;
    Some(LifecycleEndpoints {
        identity: identity_url.to_string(),
        compute,
        network,
        volume: url_of(OpenStackServiceType::Volume),
        image: url_of(OpenStackServiceType::Image),
    })
}

/// Runs one lifecycle check across all configured regions (`OpenStackLifecycleCheck.run`).
pub async fn run_openstack_lifecycle_check(
    job: &OpenStackLifecycleCheckJob,
    deps: &OpenStackCheckDeps,
) -> Vec<OpenStackLifecycleRun> {
    let started_at = deps.clock.now_ms();

    let make_unstarted = |regions: &[String],
                          status: &str,
                          token_step: OpenStackLifecycleStepResult,
                          message: Option<String>| {
        let targets: Vec<String> = if regions.is_empty() {
            vec![String::new()]
        } else {
            regions.to_vec()
        };
        targets
            .into_iter()
            .map(|rn| {
                unstarted_run(
                    rn,
                    build_openstack_check_run_id(started_at, &(deps.random_hex)(3)),
                    started_at,
                    deps.clock.now_ms(),
                    status,
                    token_step.clone(),
                    message.clone(),
                )
            })
            .collect::<Vec<_>>()
    };

    let failed_login = |source: &str, message: String| {
        make_unstarted(
            &job.regions,
            "Failed",
            OpenStackLifecycleStepResult {
                step: "token".to_string(),
                status: "Failed".to_string(),
                duration_in_ms: (deps.clock.now_ms() - started_at).max(0) as u64,
                fault: Some(OpenStackCheckFault {
                    source: source.to_string(),
                    code: None,
                    message: bound_fault_message(&message),
                }),
                trace_id: None,
            },
            None,
        )
    };

    let address = match normalize_openstack_auth_url(&job.auth_url) {
        Ok(addr) => addr,
        Err(err) => return failed_login("probe", err),
    };

    let backoff_key = get_openstack_credential_key(
        &job.open_stack_cloud_check_id,
        &address.url,
        &job.credential,
        &job.trusted_certificate_fingerprints,
    );

    if let Some(held) = deps.backoff.check(&backoff_key, started_at) {
        return failed_login(
            "keystone",
            format!(
                "{} Repeating a refused credential is what locks an account, so the probe asks again at {}.",
                held.message,
                iso_ms(held.next_try_at)
            ),
        );
    }

    let transport = (deps.create_transport)(
        job.trusted_certificate_fingerprints.clone(),
        Arc::clone(&deps.resolve),
        None,
    );

    let token = match keystone_login(
        &address.url,
        &job.credential,
        transport.as_ref(),
        &deps.user_agent,
        Some(LIFECYCLE_KEYSTONE_TIMEOUT_IN_MS),
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            let classified = classify_openstack_error(&err, &address.host, address.port);
            if matches!(
                classified.code,
                OpenStackCollectionErrorCode::InvalidCredential
                    | OpenStackCollectionErrorCode::WrongProjectScope
            ) {
                deps.backoff.record_failure(
                    &backoff_key,
                    deps.clock.now_ms(),
                    deps.clock.random(),
                    REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS,
                    MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS,
                    classified.code,
                    classified.message.clone(),
                    None,
                );
            }
            return failed_login("keystone", classified.message);
        }
    };

    deps.backoff.record_success(&backoff_key);

    let token_step = OpenStackLifecycleStepResult {
        step: "token".to_string(),
        status: "Passed".to_string(),
        duration_in_ms: (deps.clock.now_ms() - started_at).max(0) as u64,
        fault: None,
        trace_id: None,
    };

    let expected_project = job.expected_project_name.clone();
    let pinned_project = job
        .pinned_project_id
        .clone()
        .or_else(|| token.project_id.clone());
    let get_refusal: RefusalFn = Arc::new(move |candidate: &OpenStackToken| {
        get_openstack_check_token_refusal(candidate, &expected_project, pinned_project.as_deref())
    });

    if let Some(refusal) = (get_refusal)(&token) {
        return make_unstarted(&job.regions, "Refused", token_step, Some(refusal));
    }

    let in_catalog = get_openstack_catalog_regions(&token.catalog);
    let regions: Vec<String> = if !job.regions.is_empty() {
        job.regions.clone()
    } else {
        in_catalog.clone()
    };

    if regions.is_empty() {
        return failed_login(
            "keystone",
            "Keystone gave this credential a token with no endpoints in it, so the probe cannot tell where any service answers.".to_string(),
        );
    }

    let auth_url_owned = address.url.clone();
    let cred_owned = job.credential.clone();
    let ua_owned = deps.user_agent.clone();
    let transport_for_login = Arc::clone(&transport);
    let refusal_for_login = Arc::clone(&get_refusal);
    let login_fn: KeystoneLoginFn = Arc::new(move || {
        let auth_url = auth_url_owned.clone();
        let cred = cred_owned.clone();
        let ua = ua_owned.clone();
        let tr = Arc::clone(&transport_for_login);
        let refusal = Arc::clone(&refusal_for_login);
        Box::pin(async move {
            let fresh = keystone_login(
                &auth_url,
                &cred,
                tr.as_ref(),
                &ua,
                Some(LIFECYCLE_KEYSTONE_TIMEOUT_IN_MS),
            )
            .await?;
            if let Some(msg) = (refusal)(&fresh) {
                return Err(OpenStackTransportError::Collection {
                    code: OpenStackCollectionErrorCode::NoPermission,
                    message: msg,
                });
            }
            Ok(fresh)
        })
    });

    let session = Arc::new(OpenStackKeystoneSession::new(
        token.clone(),
        false,
        HashSet::new(),
        login_fn,
    ));

    let budget_in_ms = lifecycle_budget_ms(job.interval_in_minutes);
    let runs: Arc<Mutex<Vec<OpenStackLifecycleRun>>> = Arc::new(Mutex::new(Vec::new()));
    let identity_url = format!("{}/v3", address.url.trim_end_matches('/'));

    map_with_limit(regions, LIFECYCLE_REGIONS_AT_A_TIME, |region_name| {
        let runs = Arc::clone(&runs);
        let transport = Arc::clone(&transport);
        let session = Arc::clone(&session);
        let get_refusal = Arc::clone(&get_refusal);
        let token = token.clone();
        let token_step = token_step.clone();
        let in_catalog = in_catalog.clone();
        let identity_url = identity_url.clone();
        async move {
            let Some(endpoints) = lifecycle_endpoints(
                &token.catalog,
                &region_name,
                &identity_url,
                &job.endpoint_interface,
            ) else {
                let mut r = unstarted_run(
                    region_name.clone(),
                    build_openstack_check_run_id(started_at, &(deps.random_hex)(3)),
                    started_at,
                    deps.clock.now_ms(),
                    "Failed",
                    token_step,
                    None,
                );
                r.failed_step = Some("prepare".to_string());
                r.fault = Some(OpenStackCheckFault {
                    source: "keystone".to_string(),
                    code: None,
                    message: bound_fault_message(&format!(
                        "The catalog has no compute or network endpoint in region {region_name}, on the {} interface. It names {}.",
                        job.endpoint_interface,
                        in_catalog.join(", ")
                    )),
                });
                r.phases.insert("boot".to_string(), "Failed".to_string());
                runs.lock().push(r);
                return;
            };

            let cloud = OpenStackLifecycleCloud {
                region_name: region_name.clone(),
                transport,
                clock: Arc::clone(&deps.clock),
                session,
                endpoints,
                user_agent: deps.user_agent.clone(),
                get_refusal,
                os_profiler_key: job.os_profiler_key.clone(),
                random_uuid: Arc::clone(&deps.random_uuid),
                hard_stop_at: started_at + budget_in_ms + CLEANUP_RESERVE_IN_MS,
                clients: Mutex::new(HashMap::new()),
                writes: Mutex::new(Vec::new()),
                trace_base_id: Mutex::new(None),
            };

            let run_id = build_openstack_check_run_id(started_at, &(deps.random_hex)(3));
            let region_run = RegionRun {
                job,
                deps,
                cloud: &cloud,
                region_name,
                run_id,
                started_at,
                project_id: token.project_id.clone().unwrap_or_default(),
                project_name: token.project_name.clone(),
                options: job.options.clone(),
                budget_in_ms,
                steps: Vec::new(),
                warnings: Vec::new(),
                status: "Succeeded".to_string(),
                message: None,
                janitor: None,
                leftover_count: 0,
                trace_id: None,
                security_group: None,
                server: None,
                floating_ip: None,
                volume: None,
                is_volume_attached: false,
            };
            let outcome = region_run.execute(token_step).await;
            runs.lock().push(outcome);
        }
    })
    .await;

    let out = runs.lock().clone();
    out
}
