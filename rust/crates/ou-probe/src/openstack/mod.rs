//! OpenStack Cloud native probe collector, connection tester, and outside API & lifecycle
//! checks (`OpenStackCollector.ts`, `FetchOpenStackWork.ts`, `FetchOpenStackChecks.ts` at
//! `9d77202ce4e`).

pub mod access_check;
pub mod checks;
pub mod client;
mod collection;
pub mod collectors;
pub mod inventory;
pub mod keystone;
pub mod otlp;
pub mod transport;
pub mod types;

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod rating_regions_tests;

use crate::openstack::access_check::{
    get_openstack_access_level, get_plain_http_message, run_openstack_access_check,
    OpenStackAccessCheckInput, OpenStackRefusedEndpoint,
};
use crate::openstack::checks::{
    run_openstack_api_check, run_openstack_lifecycle_check, OpenStackCheckDeps,
};
use crate::openstack::client::{
    get_openstack_rolling_turns, get_openstack_slow_service_every_minutes, gets_to_vouch_for_rows,
    is_openstack_summary_mode, openstack_rolling_turn_was_not_sent, start_openstack_rolling_cycle,
    stop_openstack_rolling_cycle, OpenStackClock, OpenStackGetOptions, OpenStackListOptions,
    OpenStackPaging, OpenStackRollingSend, OpenStackRollingState, OpenStackSendGate,
    OpenStackServiceClient, OpenStackServiceClientOptions, OpenStackServiceRun,
    SystemOpenStackClock, OPENSTACK_REQUEST_TIMEOUT_IN_MS, OPENSTACK_ROLLING_BYTES_PER_DATAPOINT,
};
use crate::openstack::collectors::{
    choose_compute_microversion, collect_bare_metal, collect_compute, collect_container_infra,
    collect_database, collect_dns, collect_identity, collect_image, collect_key_manager,
    collect_load_balancer, collect_metric, collect_network, collect_object_store,
    collect_orchestration, collect_placement, collect_rating, collect_shared_file_systems,
    collect_volume, compute_microversion_headers, remember_openstack_capacity_facts, GetProjectsFn,
    OpenStackCollectorContext, OpenStackProjectRef, CINDER_MICROVERSION, IRONIC_MICROVERSION,
};
use crate::openstack::inventory::{
    build_openstack_instance_action_logs, OpenStackBareMetalInventory, OpenStackComputeInventory,
    OpenStackContainerInfraInventory, OpenStackDatabaseInventory, OpenStackDnsInventory,
    OpenStackIdentityInventory, OpenStackImageInventory, OpenStackInventoryByService,
    OpenStackKeyManagerInventory, OpenStackLoadBalancerInventory, OpenStackMetricInventory,
    OpenStackNetworkInventory, OpenStackObjectStoreInventory, OpenStackOrchestrationInventory,
    OpenStackPlacementInventory, OpenStackRatingInventory, OpenStackSharedFileSystemsInventory,
    OpenStackVolumeInventory,
};
use crate::openstack::keystone::{
    diagnose_password_scope, find_openstack_endpoint, get_openstack_catalog_regions,
    get_openstack_compute_root_url, get_openstack_credential_key,
    get_openstack_regions_sharing_service, keystone_login, revoke_keystone_token,
    to_openstack_service_base_url, KeystoneLoginFn, OpenStackBackoffFailure,
    OpenStackBackoffMemory, OpenStackCollectorMemory, OpenStackKeystoneSession, OpenStackToken,
    BACKOFF_BASE_IN_MS, KEYSTONE_LOGIN_TIMEOUT_IN_MS, MAX_BACKOFF_IN_MS,
    MAX_REFUSED_CREDENTIAL_BACKOFF_IN_MS, REFUSED_CREDENTIAL_BACKOFF_BASE_IN_MS,
};
use crate::openstack::otlp::{
    build_openstack_otlp_metrics, OpenStackOtlpBuildResult, OpenStackServiceInventory,
    OpenStackServiceReading,
};
use crate::openstack::transport::{
    classify_openstack_error, resolve_openstack_url, ClassifiedOpenStackError,
    LiveOpenStackTransport, OpenStackTransport, OpenStackTransportError, ResolveFn,
};
use crate::openstack::types::{
    get_catalog_url_refusal, get_openstack_metrics_size_in_bytes, normalize_openstack_auth_url,
    OpenStackAccessRead, OpenStackApiCheckJob, OpenStackApiCheckResult,
    OpenStackCollectionErrorCode, OpenStackCollectionJob, OpenStackCollectionReport,
    OpenStackCollectionSummary, OpenStackConnectionTestJob, OpenStackConnectionTestReport,
    OpenStackConnectionTestSummary, OpenStackCredential, OpenStackLifecycleCheckJob,
    OpenStackLifecycleRun, OpenStackServiceOutcome, OpenStackServiceSummary, OpenStackServiceType,
    MAX_SUMMARY_WARNINGS, OPENSTACK_COLLECTION_MAX_TOTAL_PAYLOAD_BYTES, OPENSTACK_CONNECT_TIMEOUT,
    OPENSTACK_MAX_RESPONSE_BYTES, SERVICES_IN_ORDER,
};
use crate::trusted_ca::TrustedCas;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;

pub use crate::openstack::types::split_openstack_collection_report;
pub use collection::collect_openstack;

pub const MAX_COLLECTION_TIME_IN_MS: i64 = 10 * 60_000;
pub const TEST_TIME_IN_MS: i64 = 150_000;
pub const HARD_STOP_GRACE_IN_MS: i64 = 5_000;
const KNOWN_REGIONS_REMEMBERED_FOR_IN_MS: i64 = 24 * 60 * 60_000;
const USUAL_ANSWER_REMEMBERED_FOR_IN_MS: i64 = 24 * 60 * 60_000;
const USUAL_ANSWER_WEIGHT: f64 = 0.2;

/// Shared memory & backoff state held across poll cycles by `AgentlessPoller`.
#[derive(Debug, Default)]
pub struct OpenStackPollerState {
    pub collector_memory: Arc<OpenStackCollectorMemory>,
    pub check_backoff: Arc<OpenStackBackoffMemory>,
}

impl OpenStackPollerState {
    pub fn new() -> Self {
        Self {
            collector_memory: Arc::new(OpenStackCollectorMemory::new()),
            check_backoff: Arc::new(OpenStackBackoffMemory::default()),
        }
    }

    pub fn collector_deps(
        &self,
        trusted_cas: TrustedCas,
        scope_version: String,
    ) -> OpenStackCollectorDeps {
        OpenStackCollectorDeps::live(
            Arc::clone(&self.collector_memory),
            trusted_cas,
            scope_version,
        )
    }

    pub fn check_deps(&self, trusted_cas: TrustedCas) -> OpenStackCheckDeps {
        OpenStackCheckDeps::live(Arc::clone(&self.check_backoff), trusted_cas)
    }
}

pub type CreateCollectorTransportFn =
    Arc<dyn Fn(Vec<String>, ResolveFn) -> Arc<dyn OpenStackTransport> + Send + Sync>;

pub struct OpenStackCollectorDeps {
    pub resolve: ResolveFn,
    pub create_transport: CreateCollectorTransportFn,
    pub clock: Arc<dyn OpenStackClock>,
    pub memory: Arc<OpenStackCollectorMemory>,
    pub scope_version: String,
    /// The most metrics of one collection, where not
    /// [`OPENSTACK_COLLECTION_MAX_TOTAL_PAYLOAD_BYTES`].
    pub max_payload_bytes: Option<usize>,
    pub collection_timeout_in_ms: Option<i64>,
    pub test_timeout_in_ms: Option<i64>,
    pub request_timeout_in_ms: Option<u64>,
    pub page_size: Option<usize>,
    pub summary_mode_instance_limit: Option<usize>,
    pub rolling_bytes_per_collection: Option<usize>,
}

impl fmt::Debug for OpenStackCollectorDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackCollectorDeps")
            .field("scope_version", &self.scope_version)
            .finish()
    }
}

impl OpenStackCollectorDeps {
    pub fn live(
        memory: Arc<OpenStackCollectorMemory>,
        trusted_cas: TrustedCas,
        scope_version: String,
    ) -> Self {
        let resolve: ResolveFn =
            Arc::new(|url| Box::pin(async move { resolve_openstack_url(&url).await }));
        let create_transport: CreateCollectorTransportFn = Arc::new(move |fps, res| {
            Arc::new(LiveOpenStackTransport::new(
                fps,
                res,
                OPENSTACK_CONNECT_TIMEOUT,
                OPENSTACK_MAX_RESPONSE_BYTES,
                trusted_cas.clone(),
                None,
            ))
        });
        Self {
            resolve,
            create_transport,
            clock: Arc::new(SystemOpenStackClock),
            memory,
            scope_version,
            max_payload_bytes: None,
            collection_timeout_in_ms: None,
            test_timeout_in_ms: None,
            request_timeout_in_ms: None,
            page_size: None,
            summary_mode_instance_limit: None,
            rolling_bytes_per_collection: None,
        }
    }
}

fn user_agent() -> String {
    format!(
        "OneUptime-Probe/{} (OpenStack collection)",
        env!("CARGO_PKG_VERSION")
    )
}

fn iso_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn get_collection_budget_in_ms(collection_interval_in_minutes: u64) -> i64 {
    let mins = collection_interval_in_minutes.max(1) as i64;
    ((mins * 60_000 * 9) / 10).min(MAX_COLLECTION_TIME_IN_MS)
}

pub fn get_slow_service_interval_in_ms(collection_interval_in_minutes: u64) -> i64 {
    let every = get_openstack_slow_service_every_minutes(collection_interval_in_minutes as i64);
    every * 60_000 - 30_000
}

pub fn format_size(bytes: usize) -> String {
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if mib >= 10.0 {
        format!("{} MiB", mib.round() as u64)
    } else if mib >= 1.0 {
        format!("{mib:.1} MiB")
    } else {
        format!("{} KiB", (bytes as f64 / 1024.0).round().max(1.0) as u64)
    }
}

fn is_keystone_unavailable(code: OpenStackCollectionErrorCode) -> bool {
    matches!(
        code,
        OpenStackCollectionErrorCode::KeystoneFailing
            | OpenStackCollectionErrorCode::ConnectionRefused
            | OpenStackCollectionErrorCode::ConnectionTimedOut
            | OpenStackCollectionErrorCode::ConnectionFailed
            | OpenStackCollectionErrorCode::TimedOut
    )
}

fn login_failure_readings(
    regions: &[String],
    code: OpenStackCollectionErrorCode,
    now_ms: i64,
) -> Vec<OpenStackServiceReading> {
    let mut out = Vec::new();
    for region_name in regions {
        for service in SERVICES_IN_ORDER {
            let api_up =
                if service == OpenStackServiceType::Identity && is_keystone_unavailable(code) {
                    Some(false)
                } else {
                    None
                };
            out.push(OpenStackServiceReading {
                service,
                region_name: region_name.clone(),
                inventory: None,
                api_up,
                answered: true,
                observed_at_ms: now_ms,
                duration_in_ms: 0,
                refresh_cycle_in_minutes: None,
                does_not_vouch_for_rows: false,
            });
        }
    }
    out
}

fn count_rolling_datapoints(inventories: &[OpenStackInventoryByService]) -> usize {
    let mut count = 0usize;
    for inv in inventories {
        count += inv
            .compute
            .as_ref()
            .and_then(|c| c.servers.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .volume
            .as_ref()
            .and_then(|v| v.volumes.as_ref())
            .map_or(0, Vec::len)
            * 2;
        count += inv
            .volume
            .as_ref()
            .and_then(|v| v.snapshots.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .volume
            .as_ref()
            .and_then(|v| v.backups.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .network
            .as_ref()
            .and_then(|n| n.networks.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .network
            .as_ref()
            .and_then(|n| n.subnets.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .network
            .as_ref()
            .and_then(|n| n.routers.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .network
            .as_ref()
            .and_then(|n| n.floating_ips.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .image
            .as_ref()
            .and_then(|i| i.images.as_ref())
            .map_or(0, Vec::len)
            * 2;
        count += inv
            .identity
            .as_ref()
            .and_then(|i| i.projects.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .orchestration
            .as_ref()
            .and_then(|o| o.stacks.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .container_infra
            .as_ref()
            .and_then(|c| c.clusters.as_ref())
            .map_or(0, Vec::len)
            * 3;
        count += inv
            .sharev2
            .as_ref()
            .and_then(|s| s.shares.as_ref())
            .map_or(0, Vec::len)
            * 2;
        count += inv
            .load_balancer
            .as_ref()
            .and_then(|l| l.load_balancers.as_ref())
            .map_or(0, Vec::len)
            * 3;
        count += inv
            .load_balancer
            .as_ref()
            .and_then(|l| l.members.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .database
            .as_ref()
            .and_then(|d| d.instances.as_ref())
            .map_or(0, Vec::len)
            * 3;
        count += inv
            .dns
            .as_ref()
            .and_then(|d| d.zones.as_ref())
            .map_or(0, Vec::len);
        count += inv
            .dns
            .as_ref()
            .and_then(|d| d.recordsets.as_ref())
            .map_or(0, Vec::len);
    }
    count
}

/// Lets through what says whether each API answers, and nothing else.
struct AvailabilityOnlyGate;

impl OpenStackSendGate for AvailabilityOnlyGate {
    fn should_send(
        &mut self,
        metric_name: &str,
        _labels: &[(&str, &str)],
        _value: Option<f64>,
    ) -> bool {
        metric_name.ends_with("_up")
    }
}

struct NoPerPartSeriesGate;

impl OpenStackSendGate for NoPerPartSeriesGate {
    fn should_send(
        &mut self,
        metric_name: &str,
        _labels: &[(&str, &str)],
        _value: Option<f64>,
    ) -> bool {
        !matches!(
            metric_name,
            "openstack_nova_server_status"
                | "openstack_cinder_volume_gb"
                | "openstack_cinder_volume_status"
                | "openstack_cinder_snapshot_gb"
                | "openstack_cinder_backup_gb"
                | "openstack_neutron_network"
                | "openstack_neutron_subnet"
                | "openstack_neutron_router"
                | "openstack_neutron_floating_ip"
                | "openstack_glance_image_bytes"
                | "openstack_glance_image_created_at"
                | "openstack_identity_project_info"
        )
    }
}

fn summarize_run(run: &OpenStackServiceRun) -> OpenStackServiceSummary {
    let failure = run.first_failure();
    let paused = run.client.paused_for_in_ms();
    OpenStackServiceSummary {
        service: run.service,
        region_name: run.region_name.clone(),
        outcome: run.outcome().as_str().to_string(),
        error_code: failure.as_ref().map(|f| f.code),
        error_message: failure.map(|f| f.message),
        backing_off_until: None,
        duration_in_ms: run.duration_in_ms().max(0) as u64,
        request_count: run.client.request_count(),
        slowest_answer_in_ms: (paused > 0).then(|| run.client.slowest_answer_in_ms().max(0) as u64),
        paused_for_in_ms: (paused > 0).then(|| paused.max(0) as u64),
    }
}

fn is_summary_mode_for_regions(
    job: &OpenStackCollectionJob,
    deps: &OpenStackCollectorDeps,
    credential_key: &str,
    regions: &[String],
) -> bool {
    let now = deps.clock.now_ms();
    let mut instance_count = 0usize;
    for rn in regions {
        if let Some(st) = deps
            .memory
            .get_instance_state(&format!("{credential_key}/{rn}/instances"), now)
        {
            instance_count += st.servers.len();
        }
    }
    is_openstack_summary_mode(
        job.options.instance_series_mode,
        instance_count,
        deps.summary_mode_instance_limit,
    )
}

fn create_project_reader(
    auth_url: String,
    transport: Arc<dyn OpenStackTransport>,
    session: Arc<OpenStackKeystoneSession>,
    clock: Arc<dyn OpenStackClock>,
    request_timeout_in_ms: Option<u64>,
    deadline_at: i64,
    region_name: String,
) -> GetProjectsFn {
    let cached: Arc<OnceCell<Option<Vec<OpenStackProjectRef>>>> = Arc::new(OnceCell::new());
    Arc::new(move || {
        let cached = Arc::clone(&cached);
        let auth_url = auth_url.clone();
        let transport = Arc::clone(&transport);
        let session = Arc::clone(&session);
        let clock = Arc::clone(&clock);
        let region_name = region_name.clone();
        Box::pin(async move {
            let val = cached
                .get_or_init(|| async move {
                    let client = OpenStackServiceClient::new(OpenStackServiceClientOptions {
                        service: OpenStackServiceType::Identity,
                        region_name,
                        base_url: format!("{}/v3", auth_url.trim_end_matches('/')),
                        transport,
                        clock,
                        deadline_at,
                        session: Arc::clone(&session),
                        user_agent: user_agent(),
                        request_timeout_in_ms,
                        headers: BTreeMap::new(),
                        page_size: None,
                        usual_answer_in_ms: None,
                    });
                    match client
                        .list(OpenStackListOptions {
                            read: "projects".to_string(),
                            path: "/projects".to_string(),
                            key: "projects".to_string(),
                            paging: OpenStackPaging::None,
                            query: Vec::new(),
                            id_field: None,
                            url: None,
                        })
                        .await
                    {
                        Ok(ans) => {
                            let refs: Vec<OpenStackProjectRef> = ans
                                .items
                                .iter()
                                .filter(|i| {
                                    i.get("is_domain").and_then(Value::as_bool) != Some(true)
                                })
                                .filter_map(|i| {
                                    let id = i.get("id")?.as_str()?.to_string();
                                    let name = i
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .map(ToString::to_string);
                                    Some(OpenStackProjectRef { id, name })
                                })
                                .collect();
                            Some(refs)
                        }
                        Err(_) => {
                            let tok = session.get_token();
                            tok.project_id.map(|id| {
                                vec![OpenStackProjectRef {
                                    id,
                                    name: tok.project_name,
                                }]
                            })
                        }
                    }
                })
                .await;
            val.clone()
        })
    })
}

fn outcome_worked(outcome: &str) -> bool {
    matches!(outcome, "Succeeded" | "Partial" | "Refused")
}

fn outcome_failed(outcome: &str) -> bool {
    matches!(outcome, "Partial" | "Failed" | "BackingOff")
}

fn apply_collection_outcome(
    report: &mut OpenStackCollectionReport,
    summaries: &[OpenStackServiceSummary],
    first_failure: Option<&ClassifiedOpenStackError>,
) {
    let asked: Vec<&OpenStackServiceSummary> = summaries
        .iter()
        .filter(|s| s.outcome != "NotDeployed" && s.outcome != "NotDue")
        .collect();
    if asked.is_empty() {
        report.status = "Succeeded".to_string();
        return;
    }

    let any_worked = asked.iter().any(|s| outcome_worked(&s.outcome));
    let any_failed = asked.iter().any(|s| outcome_failed(&s.outcome));
    let any_answered = asked
        .iter()
        .any(|s| s.outcome == "Succeeded" || s.outcome == "Partial");
    let failure = asked
        .iter()
        .find(|s| outcome_failed(&s.outcome) && s.error_code.is_some());

    if !any_worked {
        report.status = "Failed".to_string();
        report.error_code = failure
            .and_then(|f| f.error_code)
            .or_else(|| first_failure.map(|f| f.code))
            .or(Some(OpenStackCollectionErrorCode::ApiError));
        report.error_message = failure
            .and_then(|f| f.error_message.clone())
            .or_else(|| first_failure.map(|f| f.message.clone()))
            .or_else(|| Some("No service in the catalog could be read.".to_string()));
    } else if !any_answered {
        report.status = "Failed".to_string();
        report.error_code = Some(OpenStackCollectionErrorCode::NoPermission);
        report.error_message = Some(
            "The credential logged in, and every service refused every read. The connection test lists what each one would need.".to_string(),
        );
    } else if any_failed {
        report.status = "PartiallySucceeded".to_string();
        report.error_code = failure
            .and_then(|f| f.error_code)
            .or_else(|| first_failure.map(|f| f.code));
        report.error_message = failure
            .and_then(|f| f.error_message.clone())
            .or_else(|| first_failure.map(|f| f.message.clone()));
    } else {
        report.status = "Succeeded".to_string();
    }

    if report.status != "Succeeded" {
        if let Some(cert) = first_failure.and_then(|f| f.presented_certificate.clone()) {
            report.presented_certificate = Some(cert);
        }
    }
}

fn build_test_warnings(
    credential: &OpenStackCredential,
    token: &OpenStackToken,
    reads: &[OpenStackAccessRead],
    has_admin_role: bool,
    project_holdings: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if matches!(credential, OpenStackCredential::Password { .. }) {
        warnings.push(
            "This is a username and password. It can do whatever its account can, and an application credential is better: it can be limited to reading, and can expire.".to_string(),
        );
    } else if token.is_unrestricted {
        warnings.push(
            "This application credential was created --unrestricted: it can make more credentials. Replace it with one that is not.".to_string(),
        );
    } else if has_admin_role && !token.has_access_rules {
        warnings.push(
            "A plain admin application credential: it has no access rules, so it can write. Add them where you can.".to_string(),
        );
    }

    for (rn, holds) in project_holdings {
        warnings.push(format!(
            "This credential's project holds things in region {rn}: {}. Where Cinder has enforce_new_defaults off, which is Cinder's own default, any role on a project can create that project's volumes. Unless this is the project you mean to watch, give this credential a project of its own that holds nothing and has zero quota.",
            holds.join(", ")
        ));
    }

    let gaps = reads
        .iter()
        .filter(|r| r.access == "OwnProjectOnly" || r.access == "Refused")
        .count();
    if gaps > 0 {
        warnings.push(format!(
            "This credential cannot read everything: {gaps} of its reads are refused or may be its own project only. The list says what goes without each. That is fine if it is the level of access you chose."
        ));
    }

    warnings.truncate(MAX_SUMMARY_WARNINGS);
    warnings
}

/// Runs one OpenStack connection test (`OpenStackCollector.test`).
pub async fn test_openstack(
    job: &OpenStackConnectionTestJob,
    deps: &OpenStackCollectorDeps,
) -> OpenStackConnectionTestReport {
    let started_at = deps.clock.now_ms();
    let mut report = OpenStackConnectionTestReport {
        open_stack_cloud_connection_test_id: job.open_stack_cloud_connection_test_id.clone(),
        status: "Failed".to_string(),
        error_code: None,
        error_message: None,
        presented_certificate: None,
        summary: None,
        duration_in_ms: 0,
    };

    let address = match normalize_openstack_auth_url(&job.auth_url) {
        Ok(addr) => addr,
        Err(err) => {
            report.error_code = Some(OpenStackCollectionErrorCode::InvalidAddress);
            report.error_message = Some(err);
            return report;
        }
    };

    let transport = (deps.create_transport)(
        job.trusted_certificate_fingerprints.clone(),
        Arc::clone(&deps.resolve),
    );
    let deadline_at = started_at + deps.test_timeout_in_ms.unwrap_or(TEST_TIME_IN_MS);

    let login_res = keystone_login(
        &address.url,
        &job.credential,
        transport.as_ref(),
        &user_agent(),
        None,
    )
    .await;

    let token = match login_res {
        Ok(tok) => tok,
        Err(err) => {
            let final_err = if matches!(
                err,
                OpenStackTransportError::Collection {
                    code: OpenStackCollectionErrorCode::InvalidCredential,
                    ..
                }
            ) {
                diagnose_password_scope(
                    &address.url,
                    &job.credential,
                    transport.as_ref(),
                    &user_agent(),
                )
                .await
                .unwrap_or(err)
            } else {
                err
            };
            let classified = classify_openstack_error(&final_err, &address.host, address.port);
            report.error_code = Some(classified.code);
            report.error_message = Some(classified.message);
            report.presented_certificate = classified.presented_certificate;
            report.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
            return report;
        }
    };

    async {
        let regions_in_catalog = get_openstack_catalog_regions(&token.catalog);
        if regions_in_catalog.is_empty() {
            report.error_code = Some(OpenStackCollectionErrorCode::NoCatalog);
            report.error_message = Some(
                "Keystone gave this credential a token with no endpoints in it, so the probe cannot tell where any service answers. Scope the credential to a project.".to_string(),
            );
            return;
        }

        let missing: Vec<String> = job
            .regions
            .iter()
            .filter(|r| !regions_in_catalog.contains(*r))
            .cloned()
            .collect();
        if !missing.is_empty() {
            report.error_code = Some(OpenStackCollectionErrorCode::RegionNotFound);
            report.error_message = Some(format!(
                "The catalog has no region named {}. It names {}.",
                missing.join(", "),
                regions_in_catalog.join(", ")
            ));
            return;
        }

        let regions = if !job.regions.is_empty() {
            job.regions.clone()
        } else {
            regions_in_catalog.clone()
        };

        let tok_clone = token.clone();
        let login_noop: KeystoneLoginFn = Arc::new(move || {
            let t = tok_clone.clone();
            Box::pin(async move { Ok(t) })
        });
        let session = Arc::new(OpenStackKeystoneSession::new(
            token.clone(),
            true,
            HashSet::new(),
            login_noop,
        ));
        let has_admin_role = token.role_names.iter().any(|r| r == "admin");

        let check = run_openstack_access_check(
            OpenStackAccessCheckInput {
                auth_url: &address.url,
                catalog: &token.catalog,
                regions: &regions,
                endpoint_interface: &job.endpoint_interface,
                own_project_id: token.project_id.as_deref(),
                has_admin_role,
                has_access_rules: token.has_access_rules,
            },
            |service, region_name, base_url| {
                OpenStackServiceClient::new(OpenStackServiceClientOptions {
                    service,
                    region_name: region_name.to_string(),
                    base_url,
                    transport: Arc::clone(&transport),
                    clock: Arc::clone(&deps.clock),
                    deadline_at,
                    session: Arc::clone(&session),
                    user_agent: user_agent(),
                    request_timeout_in_ms: deps.request_timeout_in_ms,
                    headers: BTreeMap::new(),
                    page_size: None,
                    usual_answer_in_ms: None,
                })
            },
            |client| async move {
                let mut hdrs = BTreeMap::new();
                match client.service {
                    OpenStackServiceType::Volume => {
                        hdrs.insert(
                            "OpenStack-API-Version".to_string(),
                            format!("volume {CINDER_MICROVERSION}"),
                        );
                    }
                    OpenStackServiceType::BareMetal => {
                        hdrs.insert(
                            "X-OpenStack-Ironic-API-Version".to_string(),
                            IRONIC_MICROVERSION.to_string(),
                        );
                    }
                    OpenStackServiceType::ContainerInfra => {
                        hdrs.insert(
                            "OpenStack-API-Version".to_string(),
                            "container-infra latest".to_string(),
                        );
                    }
                    OpenStackServiceType::SharedFileSystems => {
                        hdrs.insert(
                            "X-OpenStack-Manila-API-Version".to_string(),
                            "2.65".to_string(),
                        );
                    }
                    OpenStackServiceType::Dns => {
                        hdrs.insert("X-Auth-All-Projects".to_string(), "true".to_string());
                    }
                    OpenStackServiceType::Compute => {
                        if let Ok(ans) = client
                            .get(OpenStackGetOptions {
                                read: "its versions".to_string(),
                                url: Some(get_openstack_compute_root_url(&client.base_url)),
                                without_token: true,
                                accepts_multiple_choices: true,
                                ..Default::default()
                            })
                            .await
                        {
                            hdrs = compute_microversion_headers(
                                choose_compute_microversion(&ans.body).as_deref(),
                            );
                        }
                    }
                    _ => {}
                }
                hdrs
            },
        )
        .await;

        let warnings = build_test_warnings(
            &job.credential,
            &token,
            &check.reads,
            has_admin_role,
            &check.project_holdings,
        );
        let holds_anything = !check.project_holdings.is_empty();

        report.summary = Some(OpenStackConnectionTestSummary {
            credential_kind: job.credential.kind().to_string(),
            project_name: token.project_name.clone(),
            role_names: token.role_names.clone(),
            has_access_rules: token.has_access_rules,
            is_unrestricted: token.is_unrestricted,
            can_probably_write: !token.has_access_rules && (has_admin_role || holds_anything),
            regions_in_catalog,
            services_by_region: check.services_by_region,
            access_level: get_openstack_access_level(&check.reads).to_string(),
            reads: check.reads.clone(),
            warnings,
        });

        if let Some(cert_err) = check.certificate_error {
            let classified = classify_openstack_error(&cert_err, &address.host, address.port);
            report.status = "Failed".to_string();
            report.error_code = Some(classified.code);
            report.error_message = Some(classified.message);
            report.presented_certificate = classified.presented_certificate;
            return;
        }

        let plain_http: Vec<OpenStackRefusedEndpoint> = check
            .refused_endpoints
            .into_iter()
            .filter(|e| e.is_plain_http)
            .collect();
        if !plain_http.is_empty() {
            report.status = "Failed".to_string();
            report.error_code = Some(OpenStackCollectionErrorCode::InsecureEndpoint);
            report.error_message = Some(get_plain_http_message(&plain_http));
            return;
        }

        if !check
            .reads
            .iter()
            .any(|r| r.access == "ReadsEverything" || r.access == "OwnProjectOnly")
        {
            report.status = "Failed".to_string();
            report.error_code = Some(OpenStackCollectionErrorCode::NoPermission);
            report.error_message = Some(
                "The credential logged in, and every read was refused or failed. The list below says what each one would need.".to_string(),
            );
            return;
        }

        report.status = "Succeeded".to_string();
    }
    .await;

    revoke_keystone_token(&address.url, &token.id, transport.as_ref(), &user_agent()).await;
    report.duration_in_ms = (deps.clock.now_ms() - started_at).max(0) as u64;
    report
}

/// Runs an API check (`OpenStackApiCheck.run`).
pub async fn run_api_check(
    job: &OpenStackApiCheckJob,
    deps: &OpenStackCheckDeps,
) -> OpenStackApiCheckResult {
    run_openstack_api_check(job, deps).await
}

/// Runs a lifecycle check (`OpenStackLifecycleCheck.run`).
pub async fn run_lifecycle_check(
    job: &OpenStackLifecycleCheckJob,
    deps: &OpenStackCheckDeps,
) -> Vec<OpenStackLifecycleRun> {
    run_openstack_lifecycle_check(job, deps).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openstack::transport::{
        OpenStackHttpRequest, OpenStackHttpResponse, OpenStackTransport,
    };
    use crate::openstack::types::{
        build_openstack_check_name, build_openstack_check_run_id, get_openstack_check_key,
        OpenStackCollectionOptions, OpenStackLifecycleCheckOptions, OpenStackPresentedCertificate,
        OpenStackResourceMetrics, OSPROFILER_TRACE_HMAC_HEADER, OSPROFILER_TRACE_INFO_HEADER,
    };
    use crate::test_support::self_signed_localhost_leaf;
    use crate::vmware::tls::describe_der_certificate;
    use async_trait::async_trait;
    use http_body_util::Full;
    use hyper::body::Bytes;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use rustls::pki_types::CertificateDer;
    use serde_json::json;
    use std::net::IpAddr;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    struct FakeClock(AtomicI64);

    impl FakeClock {
        fn new(start_ms: i64) -> Self {
            Self(AtomicI64::new(start_ms))
        }
        fn advance(&self, delta_ms: i64) {
            self.0.fetch_add(delta_ms, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl OpenStackClock for FakeClock {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
        async fn sleep(&self, ms: u64) {
            self.0.fetch_add(ms as i64, Ordering::SeqCst);
        }
        fn random(&self) -> f64 {
            0.5
        }
    }

    type MockHandler = Arc<
        dyn Fn(OpenStackHttpRequest) -> Result<OpenStackHttpResponse, OpenStackTransportError>
            + Send
            + Sync,
    >;

    struct MockTransport {
        handler: MockHandler,
        requests: Arc<Mutex<Vec<OpenStackHttpRequest>>>,
    }

    impl fmt::Debug for MockTransport {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("MockTransport").finish()
        }
    }

    #[async_trait]
    impl OpenStackTransport for MockTransport {
        async fn send(
            &self,
            request: OpenStackHttpRequest,
        ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
            self.requests.lock().push(request.clone());
            (self.handler)(request)
        }
    }

    fn ok_json(body: Value) -> OpenStackHttpResponse {
        let mut headers = BTreeMap::new();
        headers.insert(
            "content-type".to_string(),
            vec!["application/json".to_string()],
        );
        headers.insert(
            "date".to_string(),
            vec!["Tue, 01 Dec 2026 12:00:00 GMT".to_string()],
        );
        OpenStackHttpResponse {
            status: 200,
            headers,
            body: body.to_string(),
        }
    }

    fn full_catalog_json() -> Value {
        json!([
            {
                "type": "identity",
                "name": "keystone",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://keystone.cloud.test:5000/v3" }]
            },
            {
                "type": "compute",
                "name": "nova",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://nova.cloud.test:8774/v2.1" }]
            },
            {
                "type": "placement",
                "name": "placement",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://placement.cloud.test:8778" }]
            },
            {
                "type": "network",
                "name": "neutron",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://neutron.cloud.test:9696" }]
            },
            {
                "type": "volumev3",
                "name": "cinderv3",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://cinder.cloud.test:8776/v3/proj-ops" }]
            },
            {
                "type": "image",
                "name": "glance",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://glance.cloud.test:9292" }]
            },
            {
                "type": "baremetal",
                "name": "ironic",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://ironic.cloud.test:6385" }]
            },
            {
                "type": "orchestration",
                "name": "heat",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://heat.cloud.test:8004/v1/proj-ops" }]
            },
            {
                "type": "container-infra",
                "name": "magnum",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://magnum.cloud.test:9511/v1" }]
            },
            {
                "type": "load-balancer",
                "name": "octavia",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://octavia.cloud.test:9876" }]
            },
            {
                "type": "sharev2",
                "name": "manilav2",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://manila.cloud.test:8786/v2/proj-ops" }]
            },
            {
                "type": "database",
                "name": "trove",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://trove.cloud.test:8779/v1.0/proj-ops" }]
            },
            {
                "type": "metric",
                "name": "gnocchi",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://gnocchi.cloud.test:8041" }]
            },
            {
                "type": "dns",
                "name": "designate",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://designate.cloud.test:9001" }]
            },
            {
                "type": "object-store",
                "name": "swift",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://swift.cloud.test:8080/v1/AUTH_proj-ops" }]
            },
            {
                "type": "key-manager",
                "name": "barbican",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://barbican.cloud.test:9311" }]
            },
            {
                "type": "rating",
                "name": "cloudkitty",
                "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://cloudkitty.cloud.test:8889" }]
            }
        ])
    }

    fn metric_names_in(resource_metrics: &[OpenStackResourceMetrics]) -> HashSet<String> {
        resource_metrics
            .iter()
            .flat_map(|entry| &entry.scope_metrics[0].metrics)
            .map(|metric| metric.name.clone())
            .collect()
    }

    #[tokio::test]
    async fn collects_all_17_services_and_uses_incremental_changes_since_on_second_poll() {
        let clock = Arc::new(FakeClock::new(1_796_126_400_000)); // 2026-12-01T12:00:00Z
        let login_calls = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::<OpenStackHttpRequest>::new()));
        let login_calls_ref = Arc::clone(&login_calls);

        let handler: MockHandler = Arc::new(move |req: OpenStackHttpRequest| {
            let u = &req.url;
            if req.method == "POST" && u.ends_with("/v3/auth/tokens") {
                login_calls_ref.fetch_add(1, Ordering::SeqCst);
                let mut headers = BTreeMap::new();
                headers.insert(
                    "x-subject-token".to_string(),
                    vec!["tok-valid-1".to_string()],
                );
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers,
                    body: json!({
                        "token": {
                            "expires_at": "2026-12-01T13:00:00.000000Z",
                            "project": { "id": "proj-ops", "name": "ops" },
                            "roles": [{ "name": "admin" }, { "name": "ResellerAdmin" }],
                            "catalog": full_catalog_json()
                        }
                    })
                    .to_string(),
                });
            }
            if u.contains("keystone.cloud.test") {
                if u.ends_with("/domains") {
                    return Ok(ok_json(
                        json!({ "domains": [{ "id": "default", "name": "Default", "enabled": true }] }),
                    ));
                }
                if u.ends_with("/projects") {
                    return Ok(ok_json(json!({ "projects": [
                        { "id": "proj-ops", "name": "ops", "domain_id": "default", "enabled": true, "is_domain": false },
                        { "id": "proj-app", "name": "app", "domain_id": "default", "enabled": true, "is_domain": false }
                    ] })));
                }
                if u.ends_with("/regions") {
                    return Ok(ok_json(json!({ "regions": [{ "id": "RegionOne" }] })));
                }
                if u.ends_with("/users") {
                    return Ok(ok_json(json!({ "users": [{ "id": "u1" }] })));
                }
                if u.ends_with("/groups") {
                    return Ok(ok_json(json!({ "groups": [] })));
                }
            }
            if u.contains("nova.cloud.test") {
                if u == "https://nova.cloud.test:8774/" {
                    return Ok(ok_json(
                        json!({ "versions": [{ "id": "v2.1", "min_version": "2.1", "version": "2.95" }] }),
                    ));
                }
                if u.contains("/os-services") {
                    return Ok(ok_json(
                        json!({ "services": [{ "id": "1", "binary": "nova-compute", "host": "hv-1.local", "zone": "nova", "status": "enabled", "state": "up", "forced_down": false }] }),
                    ));
                }
                if u.contains("/os-hypervisors/detail") {
                    return Ok(ok_json(json!({ "hypervisors": [{
                        "id": "hv-id-1", "hypervisor_hostname": "hv-1.local",
                        "service": { "host": "hv-1.local" },
                        "running_vms": 1, "current_workload": 0,
                        "cpu_info": "{\"topology\":{\"cells\":1,\"sockets\":2,\"cores\":4,\"threads\":2}}",
                        "vcpus": 16, "vcpus_used": 2, "memory_mb": 32768, "memory_mb_used": 4096,
                        "local_gb": 500, "local_gb_used": 40, "free_disk_gb": 460
                    }] })));
                }
                if u.contains("/os-aggregates") {
                    return Ok(ok_json(
                        json!({ "aggregates": [{ "name": "fast-ssd", "availability_zone": "az1", "hosts": ["hv-1.local"], "metadata": { "tier": "ssd" } }] }),
                    ));
                }
                if u.contains("/os-availability-zone") {
                    return Ok(ok_json(
                        json!({ "availabilityZoneInfo": [{ "zoneName": "az1" }] }),
                    ));
                }
                if u.contains("/flavors/detail") {
                    return Ok(ok_json(
                        json!({ "flavors": [{ "id": "flv-1", "name": "m1.small", "vcpus": 2, "ram": 2048, "disk": 20, "os-flavor-access:is_public": true, "OS-FLV-DISABLED:disabled": false, "extra_specs": {} }] }),
                    ));
                }
                if u.contains("/servers/detail") {
                    if u.contains("changes-since=") {
                        return Ok(ok_json(json!({ "servers": [] })));
                    }
                    return Ok(ok_json(json!({ "servers": [{
                        "id": "srv-1", "name": "web-1", "status": "ERROR",
                        "tenant_id": "proj-app", "user_id": "u1",
                        "addresses": { "private": [{ "addr": "10.0.0.5", "version": 4, "OS-EXT-IPS:type": "fixed" }, { "addr": "198.51.100.10", "version": 4, "OS-EXT-IPS:type": "floating" }] },
                        "OS-EXT-SRV-ATTR:hypervisor_hostname": "hv-1.local",
                        "OS-EXT-AZ:availability_zone": "az1",
                        "flavor": { "original_name": "m1.small" },
                        "image": { "id": "img-1" },
                        "updated": "2026-12-01T11:58:00Z",
                        "fault": { "message": "No valid host was found" }
                    }] })));
                }
                if u.contains("/os-instance-actions/req-fail-1") {
                    return Ok(ok_json(
                        json!({ "instanceAction": { "events": [{ "event": "conductor_schedule", "result": "Error", "details": "Out of memory on host" }] } }),
                    ));
                }
                if u.contains("/os-instance-actions") {
                    return Ok(ok_json(json!({ "instanceActions": [{
                        "action": "create", "request_id": "req-fail-1",
                        "user_id": "u1", "project_id": "proj-app",
                        "message": "Error", "start_time": "2026-12-01T11:57:00",
                        "updated_at": "2026-12-01T11:58:00"
                    }] })));
                }
            }
            if u.contains("placement.cloud.test") {
                if u.ends_with("/resource_providers") {
                    return Ok(ok_json(
                        json!({ "resource_providers": [{ "uuid": "rp-1", "name": "hv-1.local", "generation": 2 }] }),
                    ));
                }
                if u.contains("/inventories") {
                    return Ok(ok_json(
                        json!({ "resource_provider_generation": 2, "inventories": { "VCPU": { "total": 16, "reserved": 0, "allocation_ratio": 4.0 } } }),
                    ));
                }
                if u.contains("/usages") {
                    return Ok(ok_json(json!({ "usages": { "VCPU": 2 } })));
                }
                if u.contains("/allocations") {
                    return Ok(ok_json(
                        json!({ "allocations": { "srv-1": { "resources": { "VCPU": 2 } } } }),
                    ));
                }
                if u.contains("/allocation_candidates") {
                    return Ok(ok_json(json!({
                        "allocation_requests": [{ "allocations": { "rp-1": { "resources": { "VCPU": 2 } } } }],
                        "provider_summaries": { "rp-1": { "root_provider_uuid": "rp-1", "resources": { "VCPU": { "capacity": 64, "used": 2 } } } }
                    })));
                }
            }
            if u.contains("neutron.cloud.test") {
                if u.contains("/agents") {
                    return Ok(ok_json(
                        json!({ "agents": [{ "id": "ag-1", "binary": "ovn-controller", "host": "hv-1.local", "alive": true, "admin_state_up": true }] }),
                    ));
                }
                if u.contains("/networks") {
                    return Ok(ok_json(
                        json!({ "networks": [{ "id": "net-1", "name": "public", "project_id": "proj-ops", "status": "ACTIVE", "shared": true, "router:external": true, "mtu": 1500 }] }),
                    ));
                }
                if u.contains("/subnets") {
                    return Ok(ok_json(
                        json!({ "subnets": [{ "id": "sub-1", "name": "pub-sub", "network_id": "net-1", "cidr": "198.51.100.0/24", "enable_dhcp": true }] }),
                    ));
                }
                if u.contains("/routers") {
                    return Ok(ok_json(
                        json!({ "routers": [{ "id": "rtr-1", "name": "edge", "project_id": "proj-app", "status": "ACTIVE", "admin_state_up": true }] }),
                    ));
                }
                if u.contains("/floatingips") {
                    return Ok(ok_json(
                        json!({ "floatingips": [{ "id": "fip-1", "floating_ip_address": "198.51.100.10", "floating_network_id": "net-1", "status": "ACTIVE", "project_id": "proj-app" }] }),
                    ));
                }
                if u.contains("/network-ip-availabilities") {
                    return Ok(ok_json(
                        json!({ "network_ip_availabilities": [{ "network_id": "net-1", "network_name": "public", "subnet_ip_availability": [{ "ip_version": 4, "cidr": "198.51.100.0/24", "subnet_name": "pub-sub", "total_ips": 250, "used_ips": 12 }] }] }),
                    ));
                }
                if u.contains("/security-groups") {
                    return Ok(ok_json(json!({ "security_groups": [{ "id": "sg-1" }] })));
                }
                if u.contains("/extensions") {
                    return Ok(ok_json(json!({ "extensions": [] })));
                }
            }
            if u.contains("cinder.cloud.test") {
                if u.contains("/os-services") {
                    return Ok(ok_json(
                        json!({ "services": [{ "binary": "cinder-volume", "host": "stor-1@ceph", "zone": "nova", "status": "enabled", "state": "up" }] }),
                    ));
                }
                if u.contains("/scheduler-stats/get_pools") {
                    return Ok(ok_json(
                        json!({ "pools": [{ "name": "stor-1@ceph#rbd", "capabilities": { "volume_backend_name": "ceph", "vendor_name": "Ceph", "storage_protocol": "ceph", "location_info": "ceph:/etc/ceph/ceph.conf:11111111-2222-3333-4444-555555555555:cinder:volumes", "free_capacity_gb": 800, "total_capacity_gb": 1000 } }] }),
                    ));
                }
                if u.contains("/volumes/detail") {
                    return Ok(ok_json(
                        json!({ "volumes": [{ "id": "vol-1", "name": "data", "status": "in-use", "size": 50, "os-vol-tenant-attr:tenant_id": "proj-app", "attachments": [{ "server_id": "srv-1" }] }] }),
                    ));
                }
                if u.contains("/snapshots/detail") {
                    return Ok(ok_json(
                        json!({ "snapshots": [{ "id": "snap-1", "name": "s1", "status": "available", "size": 50, "volume_id": "vol-1" }] }),
                    ));
                }
                if u.contains("/backups/detail") {
                    return Ok(ok_json(
                        json!({ "backups": [{ "id": "bk-1", "name": "b1", "status": "available", "size": 50, "volume_id": "vol-1", "is_incremental": false }] }),
                    ));
                }
            }
            if u.contains("glance.cloud.test") {
                return Ok(ok_json(
                    json!({ "images": [{ "id": "img-1", "name": "ubuntu", "owner": "proj-ops", "size": 536870912, "status": "active", "visibility": "public", "created_at": "2026-01-01T00:00:00Z" }] }),
                ));
            }
            if u.contains("ironic.cloud.test") {
                if u.contains("/v1/nodes") {
                    return Ok(ok_json(
                        json!({ "nodes": [{ "uuid": "bm-1", "name": "bare-1", "provision_state": "active", "power_state": "power on", "maintenance": false }] }),
                    ));
                }
                if u.contains("/v1/conductors") {
                    return Ok(ok_json(
                        json!({ "conductors": [{ "hostname": "ironic-1", "alive": true }] }),
                    ));
                }
            }
            if u.contains("heat.cloud.test") {
                if u.contains("/resources") {
                    return Ok(ok_json(
                        json!({ "resources": [{ "resource_type": "OS::Nova::Server", "physical_resource_id": "srv-1" }] }),
                    ));
                }
                if u.contains("/stacks") {
                    return Ok(ok_json(
                        json!({ "stacks": [{ "id": "stk-1", "stack_name": "app-stack", "project": "proj-app", "stack_status": "CREATE_COMPLETE" }] }),
                    ));
                }
                if u.contains("/services") {
                    return Ok(ok_json(
                        json!({ "services": [{ "engine_id": "eng-1", "hostname": "heat-1", "binary": "heat-engine", "status": "up" }] }),
                    ));
                }
            }
            if u.contains("magnum.cloud.test") {
                if u.ends_with("/clusters/cl-1") {
                    return Ok(ok_json(
                        json!({ "status": "CREATE_COMPLETE", "project_id": "proj-app", "coe_version": "v1.30.0" }),
                    ));
                }
                if u.contains("/clusters") {
                    return Ok(ok_json(
                        json!({ "clusters": [{ "uuid": "cl-1", "name": "k8s-1", "status": "CREATE_COMPLETE", "node_count": 3, "master_count": 1, "cluster_template_id": "tpl-1" }] }),
                    ));
                }
                if u.contains("/clustertemplates") {
                    return Ok(ok_json(
                        json!({ "clustertemplates": [{ "uuid": "tpl-1", "name": "k8s-default" }] }),
                    ));
                }
                if u.contains("/mservices") {
                    return Ok(ok_json(
                        json!({ "mservices": [{ "host": "mag-1", "binary": "magnum-conductor", "state": "up", "disabled": false }] }),
                    ));
                }
            }
            if u.contains("octavia.cloud.test") {
                if u.contains("/loadbalancers/lb-1/stats") {
                    return Ok(ok_json(
                        json!({ "stats": { "active_connections": 5, "total_connections": 100, "bytes_in": 1000, "bytes_out": 2000, "request_errors": 0 } }),
                    ));
                }
                if u.contains("/loadbalancers") {
                    return Ok(ok_json(
                        json!({ "loadbalancers": [{ "id": "lb-1", "name": "ingress", "project_id": "proj-app", "provisioning_status": "ACTIVE", "operating_status": "ONLINE", "provider": "amphora" }] }),
                    ));
                }
                if u.contains("/pools/pool-1/members") {
                    return Ok(ok_json(
                        json!({ "members": [{ "id": "m-1", "name": "web-1", "address": "10.0.0.5", "protocol_port": 80, "operating_status": "ONLINE" }] }),
                    ));
                }
                if u.contains("/pools") {
                    return Ok(ok_json(
                        json!({ "pools": [{ "id": "pool-1", "name": "http", "provisioning_status": "ACTIVE", "loadbalancers": [{ "id": "lb-1" }] }] }),
                    ));
                }
                if u.contains("/listeners") {
                    return Ok(ok_json(json!({ "listeners": [] })));
                }
                if u.contains("/amphorae") {
                    return Ok(ok_json(
                        json!({ "amphorae": [{ "id": "amp-1", "loadbalancer_id": "lb-1", "status": "ALLOCATED", "cert_expiration": "2027-01-01T00:00:00" }] }),
                    ));
                }
            }
            if u.contains("manila.cloud.test") {
                if u.contains("/shares/detail") {
                    return Ok(ok_json(
                        json!({ "shares": [{ "id": "sh-1", "name": "nfs-1", "status": "available", "size": 10, "share_proto": "NFS" }] }),
                    ));
                }
                if u.contains("/services") {
                    return Ok(ok_json(
                        json!({ "services": [{ "host": "manila-1", "binary": "manila-share", "state": "up", "status": "enabled" }] }),
                    ));
                }
            }
            if u.contains("trove.cloud.test") {
                return Ok(ok_json(
                    json!({ "instances": [{ "id": "db-1", "name": "pg-1", "status": "ACTIVE", "volume": { "size": 20, "used": 4 } }] }),
                ));
            }
            if u.contains("gnocchi.cloud.test") {
                return Ok(ok_json(
                    json!({ "storage": { "summary": { "measures": 42, "metrics": 7 } }, "metricd": { "processors": ["p1", "p2"] } }),
                ));
            }
            if u.contains("designate.cloud.test") {
                if u.contains("/v2/zones/z-err/recordsets") {
                    return Ok(ok_json(
                        json!({ "recordsets": [{ "id": "rs-1", "name": "a.example.com.", "status": "ERROR", "type": "A", "zone_id": "z-err" }] }),
                    ));
                }
                if u.contains("/v2/zones") {
                    return Ok(ok_json(
                        json!({ "zones": [{ "id": "z-err", "name": "example.com.", "status": "ERROR", "type": "PRIMARY" }] }),
                    ));
                }
                if u.contains("/v2/service_statuses") {
                    return Ok(ok_json(
                        json!({ "service_statuses": [{ "hostname": "dns-1", "service_name": "central", "status": "UP" }] }),
                    ));
                }
            }
            if u.contains("swift.cloud.test") {
                return Ok(ok_json(
                    json!([{ "name": "backups", "bytes": 4096, "count": 3 }]),
                ));
            }
            if u.contains("10.0.0.99:6000/recon/") {
                if u.ends_with("/ringmd5") {
                    return Ok(ok_json(json!({ "/etc/swift/object.ring.gz": "abc123" })));
                }
                if u.contains("/replication/") {
                    return Ok(ok_json(
                        json!({ "replication_last": 1_796_126_300, "replication_stats": { "failure": 0 } }),
                    ));
                }
                if u.ends_with("/unmounted") {
                    return Ok(ok_json(json!([])));
                }
            }
            if u.contains("barbican.cloud.test") {
                return Ok(ok_json(json!({ "total": 9 })));
            }
            if u.contains("cloudkitty.cloud.test") {
                if u.contains("/v2/summary") {
                    return Ok(ok_json(json!({
                        "total": 1,
                        "columns": ["project_id", "rate"],
                        "results": [["proj-app", 123.45]]
                    })));
                }
                return Ok(ok_json(json!({ "versions": [{ "id": "v2" }] })));
            }
            Ok(OpenStackHttpResponse {
                status: 404,
                headers: BTreeMap::new(),
                body: format!("unhandled mock URL: {u}"),
            })
        });

        let memory = Arc::new(OpenStackCollectorMemory::new());
        let transport = Arc::new(MockTransport {
            handler,
            requests: Arc::clone(&requests),
        });
        let deps = OpenStackCollectorDeps {
            resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([198, 51, 100, 1])]) })),
            create_transport: Arc::new(move |_, _| {
                Arc::clone(&transport) as Arc<dyn OpenStackTransport>
            }),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            memory,
            scope_version: "test".to_string(),
            max_payload_bytes: None,
            collection_timeout_in_ms: Some(60_000),
            test_timeout_in_ms: None,
            request_timeout_in_ms: Some(10_000),
            page_size: None,
            summary_mode_instance_limit: None,
            rolling_bytes_per_collection: None,
        };

        let job = OpenStackCollectionJob {
            open_stack_cloud_id: "cloud-1".to_string(),
            cloud_name: "prod".to_string(),
            auth_url: "https://keystone.cloud.test:5000/v3".to_string(),
            regions: vec!["RegionOne".to_string()],
            endpoint_interface: "public".to_string(),
            trusted_certificate_fingerprints: Vec::new(),
            collection_interval_in_minutes: 2,
            settings_version: 1,
            credential: OpenStackCredential::ApplicationCredential {
                id: "cred-1".to_string(),
                secret: "sec-1".to_string(),
            },
            options: OpenStackCollectionOptions {
                swift_recon_addresses: vec!["10.0.0.99:6000".to_string()],
                ..Default::default()
            },
        };

        // First collection: Full read across all 17 services
        let report1 = collect_openstack(&job, &deps).await;
        assert_eq!(
            report1.status, "Succeeded",
            "report1 error: {:?}",
            report1.error_message
        );
        let Some(summary1) = report1.summary.as_ref() else {
            assert!(report1.summary.is_some(), "missing summary1");
            return;
        };
        assert_eq!(summary1.hypervisor_count, 1);
        assert_eq!(summary1.instance_count, 1);
        assert_eq!(summary1.network_count, 1);
        assert_eq!(summary1.volume_count, 1);
        assert_eq!(summary1.project_count, 2);
        assert_eq!(
            summary1
                .compute_microversions
                .get("RegionOne")
                .map(String::as_str),
            Some("2.87")
        );
        assert_eq!(
            summary1
                .instance_read_modes
                .get("RegionOne")
                .map(String::as_str),
            Some("Full")
        );
        assert_eq!(login_calls.load(Ordering::SeqCst), 1);

        let names = metric_names_in(report1.resource_metrics.as_deref().unwrap_or(&[]));
        for expected in [
            "openstack_identity_projects",
            "openstack_nova_server_status",
            "openstack_nova_vcpus_available",
            "openstack_placement_resource_total",
            "openstack_neutron_network",
            "openstack_cinder_pool_capacity_free_gb",
            "openstack_glance_image_bytes",
            "openstack_ironic_node",
            "openstack_heat_stack_status",
            "openstack_container_infra_cluster_status",
            "openstack_loadbalancer_loadbalancer_status",
            "openstack_sharev2_share_status",
            "openstack_trove_instance_status",
            "openstack_gnocchi_status_measures_to_process",
            "openstack_designate_zone_status",
            "openstack_object_store_bytes",
            "openstack_object_store_recon_up",
            "openstack_barbican_secrets",
            "openstack_cloudkitty_rated",
        ] {
            assert!(
                names.contains(expected),
                "missing expected metric {expected}"
            );
        }

        // Verify Nova instance action log was emitted for the ERROR server!
        let Some(logs) = report1.resource_logs.as_ref() else {
            assert!(report1.resource_logs.is_some(), "missing action logs");
            return;
        };
        assert_eq!(logs.len(), 1);
        let log_body = logs[0]["scopeLogs"][0]["logRecords"][0]["body"]["stringValue"]
            .as_str()
            .unwrap_or("");
        assert!(log_body.contains("os-instance-actions/srv-1/req-fail-1/failed"));
        assert!(log_body.contains("Out of memory on host"));

        // Second collection 2 minutes later: reuses token, uses changes-since, asks Placement allocation_candidates, skips slow services (NotDue)!
        clock.advance(2 * 60_000);
        let report2 = collect_openstack(&job, &deps).await;
        assert_eq!(report2.status, "Succeeded");
        assert_eq!(
            login_calls.load(Ordering::SeqCst),
            1,
            "should reuse cached token"
        );
        let Some(summary2) = report2.summary.as_ref() else {
            assert!(report2.summary.is_some(), "missing summary2");
            return;
        };
        assert_eq!(
            summary2
                .instance_read_modes
                .get("RegionOne")
                .map(String::as_str),
            Some("Incremental")
        );
        let names2 = metric_names_in(report2.resource_metrics.as_deref().unwrap_or(&[]));
        assert!(
            names2.contains("openstack_placement_flavor_fits"),
            "second collection should emit Placement allocation_candidates flavor_fits"
        );
        assert!(summary2
            .services
            .iter()
            .any(|s| s.service == OpenStackServiceType::Image && s.outcome == "NotDue"));
    }

    #[tokio::test]
    async fn connection_test_refuses_plain_http_catalog_and_revokes_token() {
        let clock = Arc::new(FakeClock::new(1_796_126_400_000));
        let revoked = Arc::new(AtomicUsize::new(0));
        let revoked_ref = Arc::clone(&revoked);

        let handler: MockHandler = Arc::new(move |req: OpenStackHttpRequest| {
            if req.method == "POST" && req.url.ends_with("/v3/auth/tokens") {
                let mut headers = BTreeMap::new();
                headers.insert(
                    "x-subject-token".to_string(),
                    vec!["tok-test-1".to_string()],
                );
                return Ok(OpenStackHttpResponse {
                    status: 201,
                    headers,
                    body: json!({
                        "token": {
                            "expires_at": "2026-12-01T13:00:00Z",
                            "project": { "id": "p1", "name": "mon" },
                            "roles": [{ "name": "reader" }],
                            "catalog": [
                                {
                                    "type": "compute",
                                    "name": "nova",
                                    "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "http://nova.plain.test:8774/v2.1" }]
                                }
                            ]
                        }
                    })
                    .to_string(),
                });
            }
            if req.method == "DELETE" && req.url.ends_with("/v3/auth/tokens") {
                revoked_ref.fetch_add(1, Ordering::SeqCst);
                return Ok(OpenStackHttpResponse {
                    status: 204,
                    headers: BTreeMap::new(),
                    body: String::new(),
                });
            }
            if req.url.contains("nova.plain.test") {
                return Err(OpenStackTransportError::ConnectionFailed {
                    code: "TEST_FAIL".to_string(),
                    message: "plain HTTP catalog URL must NEVER be contacted!".to_string(),
                });
            }
            Ok(ok_json(
                json!({ "projects": [], "domains": [], "regions": [] }),
            ))
        });

        let transport = Arc::new(MockTransport {
            handler,
            requests: Arc::new(Mutex::new(Vec::new())),
        });
        let deps = OpenStackCollectorDeps {
            resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([198, 51, 100, 1])]) })),
            create_transport: Arc::new(move |_, _| {
                Arc::clone(&transport) as Arc<dyn OpenStackTransport>
            }),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            memory: Arc::new(OpenStackCollectorMemory::new()),
            scope_version: "test".to_string(),
            max_payload_bytes: None,
            collection_timeout_in_ms: None,
            test_timeout_in_ms: Some(30_000),
            request_timeout_in_ms: Some(5_000),
            page_size: None,
            summary_mode_instance_limit: None,
            rolling_bytes_per_collection: None,
        };

        let report = test_openstack(
            &OpenStackConnectionTestJob {
                open_stack_cloud_connection_test_id: "test-1".to_string(),
                auth_url: "https://keystone.cloud.test:5000/v3".to_string(),
                regions: vec!["RegionOne".to_string()],
                endpoint_interface: "public".to_string(),
                trusted_certificate_fingerprints: Vec::new(),
                credential: OpenStackCredential::ApplicationCredential {
                    id: "c1".to_string(),
                    secret: "s1".to_string(),
                },
            },
            &deps,
        )
        .await;

        assert_eq!(report.status, "Failed");
        assert_eq!(
            report.error_code,
            Some(OpenStackCollectionErrorCode::InsecureEndpoint)
        );
        assert_eq!(revoked.load(Ordering::SeqCst), 1, "token must be revoked");
    }

    #[tokio::test]
    async fn live_tls_transport_enforces_multi_fingerprint_trust_and_zero_http_bytes_on_mismatch(
    ) -> Result<(), String> {
        let (cert_der, key_der) = self_signed_localhost_leaf()
            .map_err(|e| format!("self_signed_localhost_leaf failed: {e}"))?;
        let fp = describe_der_certificate(&cert_der, None).fingerprint256;
        let server_cfg = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("tls versions failed: {e}"))?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(cert_der)], key_der)
            .map_err(|e| format!("with_single_cert failed: {e}"))?,
        );
        let acceptor = TlsAcceptor::from(server_cfg);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("bind failed: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("local_addr failed: {e}"))?
            .port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);

        let srv_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let hits_conn = Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let io = TokioIo::new(tls);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(move |_req| {
                                let hits_req = Arc::clone(&hits_conn);
                                async move {
                                    hits_req.fetch_add(1, Ordering::SeqCst);
                                    let resp = hyper::Response::builder()
                                        .status(201)
                                        .header("x-subject-token", "tok-tls")
                                        .header("content-type", "application/json")
                                        .body(Full::new(Bytes::from(
                                            json!({
                                                "token": {
                                                    "expires_at": "2027-01-01T00:00:00Z",
                                                    "project": { "id": "p1", "name": "demo" },
                                                    "roles": [{ "name": "member" }],
                                                    "catalog": []
                                                }
                                            })
                                            .to_string(),
                                        )))
                                        .unwrap_or_else(|_| {
                                            hyper::Response::new(Full::new(Bytes::new()))
                                        });
                                    Ok::<_, std::convert::Infallible>(resp)
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let resolve_loopback: ResolveFn =
            Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([127, 0, 0, 1])]) }));
        let auth_url = format!("https://openstack.local.test:{port}");

        // 1. Untrusted self-signed cert -> UntrustedCertificate + 0 HTTP hits + on_certificate fired!
        let seen = Arc::new(Mutex::new(Vec::<OpenStackPresentedCertificate>::new()));
        let seen_cb = Arc::clone(&seen);
        let tr_untrusted = LiveOpenStackTransport::new(
            Vec::new(),
            Arc::clone(&resolve_loopback),
            Duration::from_secs(5),
            1024 * 1024,
            TrustedCas::default(),
            Some(Arc::new(move |c| seen_cb.lock().push(c))),
        );
        let res1 = keystone_login(
            &auth_url,
            &OpenStackCredential::ApplicationCredential {
                id: "c1".to_string(),
                secret: "s1".to_string(),
            },
            &tr_untrusted,
            "test",
            Some(5_000),
        )
        .await;
        let Err(err1) = res1 else {
            return Err("must reject untrusted cert".to_string());
        };
        let c1 = classify_openstack_error(&err1, "openstack.local.test", port);
        assert_eq!(c1.code, OpenStackCollectionErrorCode::UntrustedCertificate);
        assert_eq!(
            c1.presented_certificate
                .as_ref()
                .map(|c| c.fingerprint256.as_str()),
            Some(fp.as_str())
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "0 HTTP bytes may be sent before trust!"
        );
        assert_eq!(
            seen.lock().len(),
            1,
            "on_certificate must capture untrusted cert too"
        );

        // 2. Wrong pinned fingerprint -> CertificateChanged + 0 HTTP hits!
        let tr_changed = LiveOpenStackTransport::new(
            vec!["00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF".to_string()],
            Arc::clone(&resolve_loopback),
            Duration::from_secs(5),
            1024 * 1024,
            TrustedCas::default(),
            None,
        );
        let res2 = keystone_login(
            &auth_url,
            &OpenStackCredential::ApplicationCredential {
                id: "c1".to_string(),
                secret: "s1".to_string(),
            },
            &tr_changed,
            "test",
            Some(5_000),
        )
        .await;
        let Err(err2) = res2 else {
            return Err("must reject mismatched fingerprint".to_string());
        };
        let c2 = classify_openstack_error(&err2, "openstack.local.test", port);
        assert_eq!(c2.code, OpenStackCollectionErrorCode::CertificateChanged);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 3. Matching multi-fingerprint pin -> succeeds!
        let tr_trusted = LiveOpenStackTransport::new(
            vec![
                "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99".to_string(),
                fp.clone(),
            ],
            Arc::clone(&resolve_loopback),
            Duration::from_secs(5),
            1024 * 1024,
            TrustedCas::default(),
            None,
        );
        let res3 = keystone_login(
            &auth_url,
            &OpenStackCredential::ApplicationCredential {
                id: "c1".to_string(),
                secret: "s1".to_string(),
            },
            &tr_trusted,
            "test",
            Some(5_000),
        )
        .await;
        let Ok(tok) = res3 else {
            return Err(format!(
                "matching pinned fingerprint must succeed: {res3:?}"
            ));
        };
        assert_eq!(tok.id, "tok-tls");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        srv_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn api_check_reports_service_outcomes_certificates_and_refused_backoff() {
        let clock = Arc::new(FakeClock::new(1_796_126_400_000));
        let backoff = Arc::new(OpenStackBackoffMemory::default());
        let login_attempts = Arc::new(AtomicUsize::new(0));
        let la_ref = Arc::clone(&login_attempts);

        let deps = OpenStackCheckDeps {
            resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([198, 51, 100, 1])]) })),
            create_transport: Arc::new(move |_, _, on_cert| {
                let la = Arc::clone(&la_ref);
                let handler: MockHandler = Arc::new(move |req| {
                    if let Some(ref cb) = on_cert {
                        if req.url.contains("keystone.api.test") {
                            cb(OpenStackPresentedCertificate {
                                subject: "CN=keystone.api.test".to_string(),
                                issuer: "CN=TestCA".to_string(),
                                subject_alt_name: None,
                                valid_from: Some("2026-01-01T00:00:00Z".to_string()),
                                valid_to: Some("2027-01-01T00:00:00Z".to_string()),
                                fingerprint256: "AA:BB".to_string(),
                                is_self_signed: false,
                                verification_error: None,
                                host: Some("keystone.api.test".to_string()),
                                port: Some(5000),
                            });
                        }
                    }
                    if req.method == "POST" && req.url.ends_with("/v3/auth/tokens") {
                        la.fetch_add(1, Ordering::SeqCst);
                        if req.body.as_deref().unwrap_or("").contains("bad-secret") {
                            return Ok(OpenStackHttpResponse {
                                status: 401,
                                headers: BTreeMap::new(),
                                body: String::new(),
                            });
                        }
                        let mut headers = BTreeMap::new();
                        headers.insert("x-subject-token".to_string(), vec!["tok-api".to_string()]);
                        return Ok(OpenStackHttpResponse {
                            status: 201,
                            headers,
                            body: json!({
                                "token": {
                                    "expires_at": "2026-12-01T13:00:00Z",
                                    "project": { "id": "p1", "name": "canary" },
                                    "roles": [{ "name": "member" }],
                                    "catalog": [
                                        {
                                            "type": "compute",
                                            "name": "nova",
                                            "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://nova.api.test:8774/v2.1" }]
                                        },
                                        {
                                            "type": "placement",
                                            "name": "placement",
                                            "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://placement.api.test:8778" }]
                                        }
                                    ]
                                }
                            })
                            .to_string(),
                        });
                    }
                    if req.url.contains("placement.api.test") {
                        return Ok(OpenStackHttpResponse {
                            status: 403,
                            headers: BTreeMap::new(),
                            body: json!({ "error": { "message": "Forbidden" } }).to_string(),
                        });
                    }
                    Ok(ok_json(json!({ "ok": true })))
                });
                Arc::new(MockTransport {
                    handler,
                    requests: Arc::new(Mutex::new(Vec::new())),
                })
            }),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            ping: Arc::new(|_, _| Box::pin(async { true })),
            random_hex: Arc::new(|_| "a1b2c3".to_string()),
            random_uuid: Arc::new(|| "4e3e0ec6-2938-40b1-8504-09eb1d4b0dee".to_string()),
            backoff,
            user_agent: "test-checks".to_string(),
            report_retry_delay: Duration::ZERO,
        };

        // Happy API check
        let ok_res = run_api_check(
            &OpenStackApiCheckJob {
                open_stack_cloud_check_id: "chk-1".to_string(),
                open_stack_cloud_id: "cloud-1".to_string(),
                cloud_name: "prod".to_string(),
                auth_url: "https://keystone.api.test:5000/v3".to_string(),
                regions: vec!["RegionOne".to_string()],
                endpoint_interface: "public".to_string(),
                trusted_certificate_fingerprints: Vec::new(),
                settings_version: 1,
                credential: OpenStackCredential::ApplicationCredential {
                    id: "c1".to_string(),
                    secret: "good-secret".to_string(),
                },
                interval_in_minutes: 1,
            },
            &deps,
        )
        .await;

        assert_eq!(ok_res.token.status, "Passed");
        assert_eq!(ok_res.services.len(), 3);
        assert!(ok_res
            .services
            .iter()
            .any(|s| s.service_type == "compute" && s.outcome == "Answered"));
        assert!(ok_res
            .services
            .iter()
            .any(|s| s.service_type == "placement" && s.outcome == "Refused"));
        assert_eq!(ok_res.certificates.len(), 1);
        assert_eq!(ok_res.certificates[0].host, "keystone.api.test");
        assert_eq!(ok_res.certificates[0].valid_to, "2027-01-01T00:00:00Z");

        // Refused credential backs off on immediate retry
        let bad_job = OpenStackApiCheckJob {
            open_stack_cloud_check_id: "chk-bad".to_string(),
            open_stack_cloud_id: "cloud-1".to_string(),
            cloud_name: "prod".to_string(),
            auth_url: "https://keystone.api.test:5000/v3".to_string(),
            regions: vec!["RegionOne".to_string()],
            endpoint_interface: "public".to_string(),
            trusted_certificate_fingerprints: Vec::new(),
            settings_version: 1,
            credential: OpenStackCredential::ApplicationCredential {
                id: "c-bad".to_string(),
                secret: "bad-secret".to_string(),
            },
            interval_in_minutes: 1,
        };
        let before_bad = login_attempts.load(Ordering::SeqCst);
        let r1 = run_api_check(&bad_job, &deps).await;
        assert_eq!(r1.token.status, "Failed");
        assert_eq!(
            r1.token.error_code,
            Some(OpenStackCollectionErrorCode::InvalidCredential)
        );
        let r2 = run_api_check(&bad_job, &deps).await;
        assert_eq!(r2.token.status, "BackingOff");
        assert_eq!(
            login_attempts.load(Ordering::SeqCst),
            before_bad + 1,
            "refused credential must not hit Keystone again during backoff"
        );
    }

    #[tokio::test]
    async fn lifecycle_check_happy_path_with_fip_ping_volume_osprofiler_and_full_cleanup() {
        let clock = Arc::new(FakeClock::new(1_796_126_400_000));
        let trace_headers_seen = Arc::new(AtomicUsize::new(0));
        let th_ref = Arc::clone(&trace_headers_seen);

        #[derive(Default)]
        struct CloudState {
            sg_deleted: bool,
            srv_deleted: bool,
            fip_deleted: bool,
            vol_status: String,
            vol_deleted: bool,
            created_srv_name: String,
            created_vol_name: String,
            created_sg_name: String,
            created_fip_name: String,
        }
        let state = Arc::new(Mutex::new(CloudState::default()));
        let state_ref = Arc::clone(&state);

        let deps = OpenStackCheckDeps {
            resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([198, 51, 100, 1])]) })),
            create_transport: Arc::new(move |_, _, _| {
                let st = Arc::clone(&state_ref);
                let th = Arc::clone(&th_ref);
                let handler: MockHandler = Arc::new(move |req| {
                    if req.headers.contains_key(OSPROFILER_TRACE_INFO_HEADER)
                        && req.headers.contains_key(OSPROFILER_TRACE_HMAC_HEADER)
                    {
                        th.fetch_add(1, Ordering::SeqCst);
                    }
                    let u = &req.url;
                    if req.method == "POST" && u.ends_with("/v3/auth/tokens") {
                        let mut headers = BTreeMap::new();
                        headers.insert("x-subject-token".to_string(), vec!["tok-lc".to_string()]);
                        return Ok(OpenStackHttpResponse {
                            status: 201,
                            headers,
                            body: json!({
                                "token": {
                                    "expires_at": "2026-12-01T14:00:00Z",
                                    "project": { "id": "proj-canary", "name": "canary-check" },
                                    "is_admin_project": false,
                                    "roles": [{ "name": "member" }],
                                    "application_credential": { "restricted": true },
                                    "catalog": [
                                        { "type": "compute", "name": "nova", "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://nova.lc.test:8774/v2.1" }] },
                                        { "type": "network", "name": "neutron", "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://neutron.lc.test:9696" }] },
                                        { "type": "volumev3", "name": "cinder", "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://cinder.lc.test:8776/v3/proj-canary" }] },
                                        { "type": "image", "name": "glance", "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://glance.lc.test:9292" }] }
                                    ]
                                }
                            })
                            .to_string(),
                        });
                    }
                    // Admin-only reads refused for member
                    if u.contains("/projects") || u.contains("/os-hypervisors") {
                        return Ok(OpenStackHttpResponse {
                            status: 403,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    if u.contains("/agents") {
                        return Ok(ok_json(json!({ "agents": [] })));
                    }
                    if req.method == "GET" && u.contains("/servers/detail") {
                        return Ok(ok_json(json!({ "servers": [] })));
                    }
                    if req.method == "GET" && u.contains("/volumes/detail") {
                        return Ok(ok_json(json!({ "volumes": [] })));
                    }
                    if req.method == "GET" && u.contains("/floatingips") {
                        return Ok(ok_json(json!({ "floatingips": [] })));
                    }
                    if req.method == "GET" && u.contains("/security-groups") {
                        return Ok(ok_json(json!({ "security_groups": [] })));
                    }
                    if req.method == "GET" && u.contains("/images") {
                        return Ok(ok_json(
                            json!({ "images": [{ "id": "img-cirros", "name": "cirros-0.6.2", "size": 21432896, "min_ram": 64, "min_disk": 1 }] }),
                        ));
                    }
                    if req.method == "GET" && u.contains("/flavors/detail") {
                        return Ok(ok_json(
                            json!({ "flavors": [{ "id": "flv-tiny", "name": "m1.tiny", "ram": 512, "vcpus": 1, "disk": 1 }] }),
                        ));
                    }
                    if req.method == "GET" && u.contains("/networks") {
                        return Ok(ok_json(json!({ "networks": [
                            { "id": "net-priv", "name": "private", "project_id": "proj-canary", "router:external": false, "subnets": ["sub-1"] },
                            { "id": "net-ext", "name": "public", "router:external": true, "subnets": ["sub-ext"] }
                        ] })));
                    }
                    if req.method == "POST" && u.ends_with("/security-groups") {
                        let parsed: Value =
                            serde_json::from_str(req.body.as_deref().unwrap_or("{}"))
                                .unwrap_or_default();
                        st.lock().created_sg_name = parsed["security_group"]["name"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                        return Ok(ok_json(json!({ "security_group": { "id": "sg-1" } })));
                    }
                    if req.method == "POST" && u.ends_with("/security-group-rules") {
                        return Ok(ok_json(json!({ "security_group_rule": { "id": "sgr-1" } })));
                    }
                    if req.method == "POST" && u.ends_with("/servers") {
                        let parsed: Value =
                            serde_json::from_str(req.body.as_deref().unwrap_or("{}"))
                                .unwrap_or_default();
                        st.lock().created_srv_name =
                            parsed["server"]["name"].as_str().unwrap_or("").to_string();
                        return Ok(ok_json(json!({ "server": { "id": "srv-lc-1" } })));
                    }
                    if req.method == "GET" && u.ends_with("/servers/srv-lc-1") {
                        if st.lock().srv_deleted {
                            return Ok(OpenStackHttpResponse {
                                status: 404,
                                headers: BTreeMap::new(),
                                body: String::new(),
                            });
                        }
                        return Ok(ok_json(
                            json!({ "server": { "id": "srv-lc-1", "status": "ACTIVE" } }),
                        ));
                    }
                    if req.method == "GET" && u.contains("/ports") {
                        return Ok(ok_json(json!({ "ports": [{ "id": "port-1" }] })));
                    }
                    if req.method == "POST" && u.ends_with("/floatingips") {
                        let parsed: Value =
                            serde_json::from_str(req.body.as_deref().unwrap_or("{}"))
                                .unwrap_or_default();
                        st.lock().created_fip_name = parsed["floatingip"]["description"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                        return Ok(ok_json(
                            json!({ "floatingip": { "id": "fip-1", "floating_ip_address": "198.51.100.55" } }),
                        ));
                    }
                    if req.method == "POST" && u.ends_with("/volumes") {
                        let parsed: Value =
                            serde_json::from_str(req.body.as_deref().unwrap_or("{}"))
                                .unwrap_or_default();
                        let mut g = st.lock();
                        g.created_vol_name =
                            parsed["volume"]["name"].as_str().unwrap_or("").to_string();
                        g.vol_status = "available".to_string();
                        return Ok(ok_json(json!({ "volume": { "id": "vol-lc-1" } })));
                    }
                    if req.method == "POST" && u.ends_with("/os-volume_attachments") {
                        st.lock().vol_status = "in-use".to_string();
                        return Ok(ok_json(
                            json!({ "volumeAttachment": { "volumeId": "vol-lc-1" } }),
                        ));
                    }
                    if req.method == "DELETE" && u.contains("/os-volume_attachments/vol-lc-1") {
                        st.lock().vol_status = "available".to_string();
                        return Ok(OpenStackHttpResponse {
                            status: 202,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    if req.method == "GET" && u.ends_with("/volumes/vol-lc-1") {
                        let g = st.lock();
                        if g.vol_deleted {
                            return Ok(OpenStackHttpResponse {
                                status: 404,
                                headers: BTreeMap::new(),
                                body: String::new(),
                            });
                        }
                        return Ok(ok_json(
                            json!({ "volume": { "id": "vol-lc-1", "status": g.vol_status } }),
                        ));
                    }
                    if req.method == "DELETE" && u.ends_with("/volumes/vol-lc-1") {
                        st.lock().vol_deleted = true;
                        return Ok(OpenStackHttpResponse {
                            status: 202,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    if req.method == "DELETE" && u.ends_with("/floatingips/fip-1") {
                        st.lock().fip_deleted = true;
                        return Ok(OpenStackHttpResponse {
                            status: 204,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    if req.method == "DELETE" && u.ends_with("/servers/srv-lc-1") {
                        st.lock().srv_deleted = true;
                        return Ok(OpenStackHttpResponse {
                            status: 204,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    if req.method == "DELETE" && u.ends_with("/security-groups/sg-1") {
                        st.lock().sg_deleted = true;
                        return Ok(OpenStackHttpResponse {
                            status: 204,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    Ok(OpenStackHttpResponse {
                        status: 404,
                        headers: BTreeMap::new(),
                        body: format!("unhandled: {} {u}", req.method),
                    })
                });
                Arc::new(MockTransport {
                    handler,
                    requests: Arc::new(Mutex::new(Vec::new())),
                })
            }),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            ping: Arc::new(|addr, _| Box::pin(async move { addr == "198.51.100.55" })),
            random_hex: Arc::new(|_| "a1b2c3".to_string()),
            random_uuid: Arc::new(|| "4e3e0ec6-2938-40b1-8504-09eb1d4b0dee".to_string()),
            backoff: Arc::new(OpenStackBackoffMemory::default()),
            user_agent: "test-lc".to_string(),
            report_retry_delay: Duration::ZERO,
        };

        let check_key = get_openstack_check_key("chk-lc-1");
        let runs = run_lifecycle_check(
            &OpenStackLifecycleCheckJob {
                open_stack_cloud_check_id: "chk-lc-1".to_string(),
                open_stack_cloud_id: "cloud-1".to_string(),
                cloud_name: "prod".to_string(),
                auth_url: "https://keystone.lc.test:5000/v3".to_string(),
                regions: vec!["RegionOne".to_string()],
                endpoint_interface: "public".to_string(),
                trusted_certificate_fingerprints: Vec::new(),
                settings_version: 1,
                credential: OpenStackCredential::ApplicationCredential {
                    id: "c-lc".to_string(),
                    secret: "s-lc".to_string(),
                },
                interval_in_minutes: 30,
                check_key,
                expected_project_name: "canary-check".to_string(),
                pinned_project_id: None,
                options: OpenStackLifecycleCheckOptions {
                    is_floating_ip_enabled: true,
                    is_volume_enabled: true,
                    ..Default::default()
                },
                os_profiler_key: Some("profiler-hmac-secret".to_string()),
                is_sweep_only: false,
            },
            &deps,
        )
        .await;

        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(
            run.status, "Succeeded",
            "run failed: {:?} {:?}",
            run.failed_step, run.fault
        );
        assert_eq!(
            run.phases.get("credential").map(String::as_str),
            Some("Passed")
        );
        assert_eq!(run.phases.get("boot").map(String::as_str), Some("Passed"));
        assert_eq!(
            run.phases.get("floating_ip").map(String::as_str),
            Some("Passed")
        );
        assert_eq!(run.phases.get("volume").map(String::as_str), Some("Passed"));
        assert_eq!(
            run.phases.get("cleanup").map(String::as_str),
            Some("Passed")
        );
        assert_eq!(run.leftover_count, 0);
        assert_eq!(run.verified_project_id.as_deref(), Some("proj-canary"));
        assert_eq!(
            run.trace_id.as_deref(),
            Some("4e3e0ec6293840b1850409eb1d4b0dee")
        );
        assert!(
            trace_headers_seen.load(Ordering::SeqCst) >= 8,
            "every write step must carry OSProfiler HMAC headers"
        );

        let g = state.lock();
        assert!(g.sg_deleted && g.srv_deleted && g.fip_deleted && g.vol_deleted);
        assert!(g.created_srv_name.starts_with("oneuptime-check-"));
    }

    #[tokio::test]
    async fn lifecycle_guard_refuses_admin_role_and_behavioral_admin_with_zero_writes(
    ) -> Result<(), String> {
        let clock = Arc::new(FakeClock::new(1_796_126_400_000));
        let writes = Arc::new(AtomicUsize::new(0));
        let w_ref = Arc::clone(&writes);

        // 1. Token with `admin` role is refused immediately before any region runs.
        let deps_admin = OpenStackCheckDeps {
            resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([198, 51, 100, 1])]) })),
            create_transport: Arc::new(move |_, _, _| {
                let w = Arc::clone(&w_ref);
                let handler: MockHandler = Arc::new(move |req| {
                    if req.method == "POST" && req.url.ends_with("/v3/auth/tokens") {
                        let mut headers = BTreeMap::new();
                        headers.insert("x-subject-token".to_string(), vec!["tok-adm".to_string()]);
                        return Ok(OpenStackHttpResponse {
                            status: 201,
                            headers,
                            body: json!({
                                "token": {
                                    "expires_at": "2026-12-01T14:00:00Z",
                                    "project": { "id": "p-canary", "name": "canary-check" },
                                    "roles": [{ "name": "admin" }],
                                    "catalog": []
                                }
                            })
                            .to_string(),
                        });
                    }
                    if req.method != "GET" {
                        w.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(ok_json(json!({})))
                });
                Arc::new(MockTransport {
                    handler,
                    requests: Arc::new(Mutex::new(Vec::new())),
                })
            }),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            ping: Arc::new(|_, _| Box::pin(async { false })),
            random_hex: Arc::new(|_| "112233".to_string()),
            random_uuid: Arc::new(|| "4e3e0ec6-2938-40b1-8504-09eb1d4b0dee".to_string()),
            backoff: Arc::new(OpenStackBackoffMemory::default()),
            user_agent: "test".to_string(),
            report_retry_delay: Duration::ZERO,
        };

        let runs1 = run_lifecycle_check(
            &OpenStackLifecycleCheckJob {
                open_stack_cloud_check_id: "chk-adm".to_string(),
                open_stack_cloud_id: "cloud-1".to_string(),
                cloud_name: "prod".to_string(),
                auth_url: "https://keystone.lc.test:5000/v3".to_string(),
                regions: vec!["RegionOne".to_string()],
                endpoint_interface: "public".to_string(),
                trusted_certificate_fingerprints: Vec::new(),
                settings_version: 1,
                credential: OpenStackCredential::ApplicationCredential {
                    id: "c1".to_string(),
                    secret: "s1".to_string(),
                },
                interval_in_minutes: 30,
                check_key: get_openstack_check_key("chk-adm"),
                expected_project_name: "canary-check".to_string(),
                pinned_project_id: None,
                options: OpenStackLifecycleCheckOptions::default(),
                os_profiler_key: None,
                is_sweep_only: false,
            },
            &deps_admin,
        )
        .await;
        assert_eq!(runs1[0].status, "Refused");
        assert_eq!(runs1[0].write_count, 0);
        assert_eq!(writes.load(Ordering::SeqCst), 0);

        // 2. Sweep-only janitor deletes stale owned server but NEVER detaches volume attached to stranger!
        let check_key = get_openstack_check_key("chk-sweep");
        let old_run_id = build_openstack_check_run_id(1_796_126_400_000 - 120 * 60_000, "aabbcc");
        let old_srv_name = build_openstack_check_name(&check_key, &old_run_id, "server")?;
        let old_vol_name = build_openstack_check_name(&check_key, &old_run_id, "volume")?;
        let deleted_urls = Arc::new(Mutex::new(Vec::<String>::new()));
        let du_ref = Arc::clone(&deleted_urls);

        let deps_sweep = OpenStackCheckDeps {
            resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([198, 51, 100, 1])]) })),
            create_transport: Arc::new(move |_, _, _| {
                let du = Arc::clone(&du_ref);
                let sname = old_srv_name.clone();
                let vname = old_vol_name.clone();
                let handler: MockHandler = Arc::new(move |req| {
                    let u = &req.url;
                    if req.method == "POST" && u.ends_with("/v3/auth/tokens") {
                        let mut headers = BTreeMap::new();
                        headers.insert("x-subject-token".to_string(), vec!["tok-sw".to_string()]);
                        return Ok(OpenStackHttpResponse {
                            status: 201,
                            headers,
                            body: json!({
                                "token": {
                                    "expires_at": "2026-12-01T14:00:00Z",
                                    "project": { "id": "p-canary", "name": "canary-check" },
                                    "roles": [{ "name": "member" }],
                                    "catalog": [
                                        { "type": "compute", "name": "nova", "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://nova.lc.test:8774/v2.1" }] },
                                        { "type": "network", "name": "neutron", "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://neutron.lc.test:9696" }] },
                                        { "type": "volumev3", "name": "cinder", "endpoints": [{ "interface": "public", "region_id": "RegionOne", "url": "https://cinder.lc.test:8776/v3/p-canary" }] }
                                    ]
                                }
                            })
                            .to_string(),
                        });
                    }
                    if u.contains("/projects") || u.contains("/os-hypervisors") {
                        return Ok(OpenStackHttpResponse {
                            status: 403,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    if u.contains("/agents") {
                        return Ok(ok_json(json!({ "agents": [] })));
                    }
                    if req.method == "GET" && u.contains("/servers/detail") {
                        return Ok(ok_json(json!({ "servers": [
                            { "id": "old-srv", "name": sname, "status": "ACTIVE", "tenant_id": "p-canary", "created": "2026-12-01T10:00:00Z" },
                            { "id": "stranger-srv", "name": "prod-db", "status": "ACTIVE", "tenant_id": "p-canary" }
                        ] })));
                    }
                    if req.method == "GET" && u.contains("/volumes/detail") {
                        return Ok(ok_json(json!({ "volumes": [
                            { "id": "old-vol-stranger", "name": vname, "status": "in-use", "attachments": [{ "server_id": "stranger-srv" }], "created_at": "2026-12-01T10:00:00" }
                        ] })));
                    }
                    if req.method == "GET" && u.contains("/floatingips") {
                        return Ok(ok_json(json!({ "floatingips": [] })));
                    }
                    if req.method == "GET" && u.contains("/security-groups") {
                        return Ok(ok_json(json!({ "security_groups": [] })));
                    }
                    if req.method == "DELETE" {
                        du.lock().push(u.clone());
                        return Ok(OpenStackHttpResponse {
                            status: 204,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    if req.method == "GET" && u.ends_with("/servers/old-srv") {
                        return Ok(OpenStackHttpResponse {
                            status: 404,
                            headers: BTreeMap::new(),
                            body: String::new(),
                        });
                    }
                    Ok(OpenStackHttpResponse {
                        status: 404,
                        headers: BTreeMap::new(),
                        body: String::new(),
                    })
                });
                Arc::new(MockTransport {
                    handler,
                    requests: Arc::new(Mutex::new(Vec::new())),
                })
            }),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            ping: Arc::new(|_, _| Box::pin(async { false })),
            random_hex: Arc::new(|_| "112233".to_string()),
            random_uuid: Arc::new(|| "4e3e0ec6-2938-40b1-8504-09eb1d4b0dee".to_string()),
            backoff: Arc::new(OpenStackBackoffMemory::default()),
            user_agent: "test".to_string(),
            report_retry_delay: Duration::ZERO,
        };

        let sweep_runs = run_lifecycle_check(
            &OpenStackLifecycleCheckJob {
                open_stack_cloud_check_id: "chk-sweep".to_string(),
                open_stack_cloud_id: "cloud-1".to_string(),
                cloud_name: "prod".to_string(),
                auth_url: "https://keystone.lc.test:5000/v3".to_string(),
                regions: vec!["RegionOne".to_string()],
                endpoint_interface: "public".to_string(),
                trusted_certificate_fingerprints: Vec::new(),
                settings_version: 1,
                credential: OpenStackCredential::ApplicationCredential {
                    id: "c1".to_string(),
                    secret: "s1".to_string(),
                },
                interval_in_minutes: 30,
                check_key,
                expected_project_name: "canary-check".to_string(),
                pinned_project_id: None,
                options: OpenStackLifecycleCheckOptions::default(),
                os_profiler_key: None,
                is_sweep_only: true,
            },
            &deps_sweep,
        )
        .await;

        assert_eq!(sweep_runs[0].status, "Swept");
        let deleted = deleted_urls.lock().clone();
        assert_eq!(
            deleted,
            vec!["https://nova.lc.test:8774/v2.1/servers/old-srv"]
        );
        let janitor = sweep_runs[0]
            .janitor
            .as_ref()
            .ok_or_else(|| "missing janitor result".to_string())?;
        assert_eq!(janitor.removed.len(), 1);
        assert_eq!(janitor.remaining_count, 1);
        assert!(janitor.errors[0].contains("stranger-srv"));
        Ok(())
    }
}
