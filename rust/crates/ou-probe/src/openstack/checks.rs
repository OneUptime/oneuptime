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
    OpenStackBackoffFailure, OpenStackBackoffMemory, OpenStackCatalogService,
    OpenStackKeystoneSession, OpenStackToken, MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS,
    REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS,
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

#[cfg(test)]
mod launch_tests;
mod lifecycle_cloud;
mod lifecycle_run;

pub use lifecycle_cloud::{bound_fault_message, CheckResourceKind, OpenStackOwnedResource};
pub use lifecycle_run::{
    get_openstack_janitor_age_in_ms, get_openstack_lifecycle_run_budget_in_ms,
    run_openstack_lifecycle_check,
};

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
                deps.backoff.record_failure(OpenStackBackoffFailure {
                    key: &backoff_key,
                    now_ms: deps.clock.now_ms(),
                    random: deps.clock.random(),
                    base_in_ms: REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS,
                    max_in_ms: MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS,
                    code: classified.code,
                    message: classified.message,
                    presented_certificate: None,
                });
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
