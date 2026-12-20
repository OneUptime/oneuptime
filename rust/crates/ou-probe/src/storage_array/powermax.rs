//! Dell PowerMax collector via Unisphere for PowerMax REST API
//! (`UnisphereClient.ts`, `PowerMaxReading.ts`, `PowerMaxOtlpBuilder.ts`, `PowerMaxPoller.ts`
//! at `9d77202ce4e`).

mod client;
mod otlp;

use crate::storage_array::otlp::StorageArrayOtlpResource;
use crate::storage_array::transport::{
    classify_transport_error, ClassifiedStorageArrayError, StorageArrayErrorContext,
    StorageArrayHttpRequest, StorageArrayHttpResponse, StorageArrayPollerDeps,
    StorageArrayTransport, StorageArrayTransportError,
};
use crate::storage_array::types::{
    encode_uri_component, json_to_f64, json_to_text, normalize_storage_array_address,
    storage_array_user_agent, StorageArrayAddress, StorageArrayAddressShape,
    StorageArrayCollectionArraySummary, StorageArrayCollectionErrorCode, StorageArrayCollectionJob,
    StorageArrayCollectionReport, StorageArrayCollectionSummary, StorageArrayConnectionTestJob,
    StorageArrayConnectionTestReport, RESOURCE_KIND_NETWORK_INTERFACE, RESOURCE_KIND_VOLUME,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
pub use client::read_api_version_number;
use client::{
    UnisphereClient, UnisphereError, UnispherePage, UnispherePerfInstance, UnisphereTimedPoint,
    UnisphereVersion,
};
use otlp::{
    build_powermax_otlp, derive_srdf_groups_from_sgs, powermax_counts, read_alert, read_capacity,
    read_director, read_health_scores, read_port, read_registration, read_srdf_group, read_srp,
    read_storage_group, read_volume, srdf_group_port_ids, PowerMaxArrayReading,
    PowerMaxRegistration, PowerMaxStorageGroup, PowerMaxVolume,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

const UNISPHERE_REST_BASE: &str = "/univmax/restapi";
const UNISPHERE_ENHANCED_BASE: &str = "/univmax/rest/v1";
const UNISPHERE_APPLICATION_TYPE: &str = "OneUptime";
const SERVER_PRODUCT_NAME: &str = "Unisphere for PowerMax";
const SERVER_SHORT_NAME: &str = "Unisphere";

pub const POWERMAX_ADDRESS_SHAPE: StorageArrayAddressShape = StorageArrayAddressShape {
    default_port: 8443,
    accepted_paths: &["/", "/univmax", "/univmax/restapi", "/univmax/rest"],
};

const MIN_UNISPHERE_API_VERSION: u32 = 101;
const UNISPHERE_API_VERSION_WITH_HARDWARE: u32 = 103;
const MAX_STORAGE_GROUPS_PER_ARRAY: usize = 5_000;
const MAX_VOLUMES_PER_ARRAY: usize = 10_000;
const MAX_NEW_ALERT_DETAILS_PER_ARRAY: usize = 200;
const MAX_REALTIME_STORAGE_GROUPS: usize = 100;
const ENHANCED_PAGE_SIZE: usize = 1_000;
const MAX_CACHED_ALERTS: usize = 5_000;
const DEFAULT_COLLECTION_TIMEOUT: Duration = Duration::from_secs(8 * 60);
const DEFAULT_TEST_TIMEOUT: Duration = Duration::from_secs(90);

const TB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
const GB: f64 = 1024.0 * 1024.0 * 1024.0;
const MB: f64 = 1024.0 * 1024.0;
const USEC_PER_MS: f64 = 1000.0;

const KIND_STORAGE_GROUP: &str = "StorageGroup";
const KIND_SRP: &str = "StorageResourcePool";
const KIND_DIRECTOR: &str = "Director";
const KIND_SRDF_GROUP: &str = "SrdfGroup";

const SYMMETRIX_ID_ATTR: &str = "dell.powermax.symmetrix_id";
const POWERMAX_METRIC_PREFIX: &str = "powermax_";

const EP_ARRAY: &str = "array";
const EP_STORAGE_GROUPS: &str = "storage_groups";
const EP_VOLUMES: &str = "volumes";
const EP_SRPS: &str = "srps";
const EP_DIRECTORS: &str = "directors";
const EP_PORTS: &str = "ports";
const EP_SRDF_GROUPS: &str = "srdf_groups";

const ALERT_SEVERITIES: [&str; 4] = ["FATAL", "CRITICAL", "WARNING", "MINOR"];

const PERFORMANCE_CATEGORIES: [&str; 11] = [
    "Array",
    "StorageGroup",
    "SRP",
    "FEDirector",
    "FEPort",
    "BEDirector",
    "BEPort",
    "RDFDirector",
    "RDFPort",
    "RDFA",
    "RDFS",
];

const SG_SELECT: &[&str] = &[
    "id",
    "type",
    "srp",
    "service_level",
    "num_of_volumes",
    "cap_gb",
    "effective_used_capacity_gb",
    "data_reduction_ratio_to_one",
    "num_of_rdf_infos",
];
const SG_MINIMAL_SELECT: &[&str] = &["id", "num_of_volumes", "cap_gb"];
const SG_RDF_SELECT: &[&str] = &[
    "id",
    "rdf_infos.states",
    "rdf_infos.modes",
    "rdf_infos.local_rdf_group",
];
const VOLUME_SELECT: &[&str] = &[
    "id",
    "identifier",
    "type",
    "status",
    "emulation",
    "cap_gb",
    "effective_used_capacity_gb",
    "storage_groups",
];
const VOLUME_MINIMAL_SELECT: &[&str] = &["id", "cap_gb"];
const VOLUME_FILTER: &[&str] = &["num_of_storage_groups gt 0"];
const DIRECTOR_SELECT: &[&str] = &[
    "id",
    "type",
    "status",
    "director_number",
    "engine_number",
    "slot_number",
];
const PORT_SELECT: &[&str] = &[
    "id",
    "port_number",
    "director",
    "type",
    "protocol",
    "port_status",
    "max_speed",
    "negotiated_speed",
    "rx_power_level_mw",
    "tx_power_level_mw",
    "iscsi_endpoint",
    "nvmetcp_endpoint",
    "num_of_port_groups",
    "num_of_masking_views",
];
const SRDF_SELECT: &[&str] = &[
    "id",
    "label",
    "type",
    "modes",
    "offline",
    "async",
    "metro",
    "cap_gb",
    "num_of_volumes",
    "remote_rdf_group",
    "witness_degraded",
    "rdfa_properties",
    "ports",
];
const REALTIME_SG_METRICS: &[&str] = &[
    "HostIOs",
    "HostMBs",
    "ResponseTime",
    "ReadResponseTime",
    "WriteResponseTime",
    "HostReads",
    "HostWrites",
];
const REALTIME_SG_FALLBACK_METRICS: &[&str] = &[
    "HostIOs",
    "HostMBs",
    "ReadResponseTime",
    "WriteResponseTime",
];
const VOLUME_METRICS: &[&str] = &[
    "IoRate",
    "HostMBs",
    "ResponseTime",
    "ReadResponseTime",
    "WriteResponseTime",
];

type JsonObj = Map<String, Value>;

/// Bounded FIFO alert detail cache shared across PowerMax polls (`alertCache`).
#[derive(Debug, Default)]
pub struct PowerMaxAlertCache {
    inner: Mutex<AlertCacheState>,
}

#[derive(Debug, Default)]
struct AlertCacheState {
    entries: HashMap<String, JsonObj>,
    order: VecDeque<String>,
}

impl PowerMaxAlertCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Option<JsonObj> {
        self.inner.lock().entries.get(key).cloned()
    }

    pub fn insert(&self, key: String, alert: JsonObj) {
        let mut guard = self.inner.lock();
        if guard.entries.contains_key(&key) {
            guard.order.retain(|k| k != &key);
        }
        guard.entries.insert(key.clone(), alert);
        guard.order.push_back(key);
        while guard.entries.len() > MAX_CACHED_ALERTS {
            if let Some(oldest) = guard.order.pop_front() {
                guard.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.inner.lock().entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.inner.lock().entries.is_empty()
    }
}

fn pick_api_version(version: &UnisphereVersion) -> Result<u32, UnisphereError> {
    let mut newest = 0u32;
    if let Some(n) = read_api_version_number(&version.api_version) {
        newest = newest.max(n);
    }
    for cand in &version.supported_api_versions {
        if let Some(n) = read_api_version_number(cand) {
            newest = newest.max(n);
        }
    }
    if newest < MIN_UNISPHERE_API_VERSION {
        return Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::UnsupportedVersion,
            format!(
                "Unisphere {} is older than OneUptime reads. Upgrade to Unisphere for PowerMax 10.1 or later (10.3 or later to see ports and SRDF groups).",
                version.version
            ),
        )));
    }
    Ok(newest)
}

async fn read_version(
    client: &UnisphereClient,
    address: &StorageArrayAddress,
    username: &str,
) -> Result<UnisphereVersion, UnisphereError> {
    let where_str = format!("{}:{}", address.host, address.port);
    match client.get_version().await {
        Ok(v) => Ok(v),
        Err(err) if err.is_status(&[401]) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidLogin,
                format!(
                    "Unisphere at {where_str} refused the login for {username}: the user name or password is wrong, or the account is locked or not yet set up in Unisphere."
                ),
            )))
        }
        Err(err) if err.is_status(&[403]) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "{username} logged in to Unisphere at {where_str} but may not use its REST API. Give the user the Monitor role (and PerfMonitor for performance)."
                ),
            )))
        }
        Err(err) if err.is_status(&[404, 405]) || matches!(err, UnisphereError::NotRestApi(_)) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!(
                    "{where_str} is not Unisphere for PowerMax's REST API (it does not answer /univmax/restapi/version). Enter the address and port you open Unisphere at, usually port 8443."
                ),
            )))
        }
        Err(err @ UnisphereError::Http { .. }) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::ApiError,
                format!(
                    "Unisphere at {where_str} answered with an error: {}",
                    err.describe()
                ),
            )))
        }
        Err(err) => Err(err),
    }
}

async fn list_arrays(
    client: &UnisphereClient,
    address: &StorageArrayAddress,
    username: &str,
) -> Result<Vec<String>, UnisphereError> {
    match client.list_array_ids().await {
        Ok(ids) => Ok(ids),
        Err(err) if err.is_status(&[403]) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "{username} logged in to Unisphere at {}:{} but may not list its arrays. Give the user the Monitor role (and PerfMonitor for performance) on every array it should read.",
                    address.host, address.port
                ),
            )))
        }
        Err(err) => Err(err),
    }
}

async fn read_array_details_or_skip(
    client: &UnisphereClient,
    sym_id: &str,
    username: &str,
    arrays: &mut Vec<StorageArrayCollectionArraySummary>,
    forbidden: &mut BTreeMap<String, ClassifiedStorageArrayError>,
) -> Result<Option<JsonObj>, UnisphereError> {
    match client.get_system_array(sym_id).await {
        Ok(details) => Ok(Some(details)),
        Err(err) if err.is_status(&[403]) => {
            let classified = ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "{username} may not read array {sym_id} in Unisphere. Give the user the Monitor role on it (and PerfMonitor for performance)."
                ),
            );
            arrays.push(StorageArrayCollectionArraySummary {
                id: sym_id.to_string(),
                model: None,
                os_version: None,
                is_local: true,
                is_collected: false,
                is_performance_collected: None,
                is_realtime_collected: None,
                realtime_objects: None,
                counts: BTreeMap::new(),
                warnings: vec![classified.message.clone()],
            });
            forbidden.insert(sym_id.to_string(), classified);
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

fn array_summary_from_details(
    sym_id: &str,
    details: &JsonObj,
) -> StorageArrayCollectionArraySummary {
    let is_local = details.get("local").and_then(Value::as_bool) != Some(false);
    StorageArrayCollectionArraySummary {
        id: sym_id.to_string(),
        model: json_to_text(details.get("model")),
        os_version: json_to_text(details.get("microcode"))
            .or_else(|| json_to_text(details.get("ucode"))),
        is_local,
        is_collected: false,
        is_performance_collected: None,
        is_realtime_collected: None,
        realtime_objects: None,
        counts: BTreeMap::new(),
        warnings: if is_local {
            Vec::new()
        } else {
            vec![format!(
                "{sym_id} is a remote array this Unisphere sees through SRDF. Connect the Unisphere at its own site to collect it."
            )]
        },
    }
}

fn assert_some_local_array(
    arrays: &[StorageArrayCollectionArraySummary],
    forbidden: &BTreeMap<String, ClassifiedStorageArrayError>,
) -> Result<(), UnisphereError> {
    let has_readable_local = arrays
        .iter()
        .any(|a| a.is_local && !forbidden.contains_key(&a.id));
    if !has_readable_local {
        if let Some((_, first)) = forbidden.iter().next() {
            return Err(UnisphereError::Collection(first.clone()));
        }
        let msg = if arrays.is_empty() {
            "Unisphere manages no array the account can see. Check that this Unisphere manages PowerMax arrays, and that the user has the Monitor role on them.".to_string()
        } else if arrays.len() == 1 {
            "Unisphere sees one array, all remote (through SRDF). Connect the Unisphere that manages them locally.".to_string()
        } else {
            format!(
                "Unisphere sees {} arrays, all remote (through SRDF). Connect the Unisphere that manages them locally.",
                arrays.len()
            )
        };
        return Err(UnisphereError::Collection(
            ClassifiedStorageArrayError::new(StorageArrayCollectionErrorCode::NoArrays, msg),
        ));
    }
    Ok(())
}

async fn read_registration_or_warn(
    client: &UnisphereClient,
    sym_id: &str,
    warnings: &mut Vec<String>,
) -> Result<PowerMaxRegistration, UnisphereError> {
    match client.get_registration_details(sym_id).await {
        Ok(details) => Ok(read_registration(details.as_ref())),
        Err(err) => {
            if err.is_fatal() {
                return Err(err);
            }
            if err.is_status(&[403]) {
                warnings.push(format!(
                    "The account may not read whether Unisphere collects the performance of {sym_id}: give the Unisphere user the PerfMonitor role."
                ));
            } else {
                warnings.push(format!(
                    "Unisphere did not say whether it collects the performance of {sym_id}: {}",
                    err.describe()
                ));
            }
            Ok(PowerMaxRegistration::default())
        }
    }
}

async fn run_part<T, F, Fut>(
    warnings: &mut Vec<String>,
    what: &str,
    sym_id: &str,
    quiet_when_missing: bool,
    f: F,
) -> Result<Option<T>, UnisphereError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, UnisphereError>>,
{
    match f().await {
        Ok(val) => Ok(Some(val)),
        Err(err) => {
            if err.is_fatal() {
                return Err(err);
            }
            if quiet_when_missing && err.is_status(&[404]) {
                return Ok(None);
            }
            if err.is_status(&[403]) {
                warnings.push(format!(
                    "The account may not read the {what} of {sym_id}: give the Unisphere user the Monitor role."
                ));
            } else {
                warnings.push(format!(
                    "Unisphere did not answer the {what} of {sym_id}: {}",
                    err.describe()
                ));
            }
            Ok(None)
        }
    }
}

async fn list_with_fallback(
    client: &UnisphereClient,
    sym_id: &str,
    object_type: &str,
    select: &[&str],
    minimal_select: &[&str],
    filter: Option<&[&str]>,
    max_items: usize,
) -> Result<UnispherePage, UnisphereError> {
    match client
        .list_enhanced(
            sym_id,
            object_type,
            select,
            filter,
            ENHANCED_PAGE_SIZE,
            max_items,
        )
        .await
    {
        Ok(p) => Ok(p),
        Err(err) if err.is_status(&[400]) => {
            client
                .list_enhanced(
                    sym_id,
                    object_type,
                    minimal_select,
                    filter,
                    ENHANCED_PAGE_SIZE,
                    max_items,
                )
                .await
        }
        Err(err) => Err(err),
    }
}

async fn read_one_array(
    client: &UnisphereClient,
    address: &StorageArrayAddress,
    api_version: u32,
    sym_id: &str,
    details: &JsonObj,
    alert_cache: &PowerMaxAlertCache,
    deps: &StorageArrayPollerDeps,
) -> Result<PowerMaxArrayReading, UnisphereError> {
    let mut warnings = Vec::new();
    let mut totals = BTreeMap::new();

    let mut reading = PowerMaxArrayReading {
        symmetrix_id: sym_id.to_string(),
        model: json_to_text(details.get("model")),
        microcode: json_to_text(details.get("microcode"))
            .or_else(|| json_to_text(details.get("ucode"))),
        capacity: None,
        health_scores: Vec::new(),
        registration: PowerMaxRegistration::default(),
        performance: HashMap::new(),
        storage_groups: None,
        volumes: None,
        srps: None,
        directors: None,
        ports: None,
        srdf_groups: None,
        alerts: None,
        realtime_storage_groups: BTreeMap::new(),
        volume_performance: BTreeMap::new(),
        totals: BTreeMap::new(),
        warnings: Vec::new(),
    };

    reading.srps = run_part(
        &mut warnings,
        "storage resource pools",
        sym_id,
        false,
        || async {
            let mut srps = Vec::new();
            for srp_id in client.list_srp_ids(sym_id).await? {
                if let Some(srp) = read_srp(&client.get_srp(sym_id, &srp_id).await?) {
                    srps.push(srp);
                }
            }
            Ok(srps)
        },
    )
    .await?;

    let prov = run_part(&mut warnings, "capacity", sym_id, false, || {
        client.get_provisioning_array(sym_id)
    })
    .await?;
    reading.capacity = read_capacity(prov.as_ref(), reading.srps.as_deref());

    let health = run_part(&mut warnings, "health scores", sym_id, true, || {
        client.get_health(sym_id)
    })
    .await?;
    reading.health_scores = read_health_scores(health.as_ref());

    reading.registration = read_registration_or_warn(client, sym_id, &mut warnings).await?;
    let rt_set: HashSet<String> = reading
        .registration
        .realtime_storage_groups
        .iter()
        .cloned()
        .collect();

    read_array_storage_groups_and_volumes(
        client,
        sym_id,
        &rt_set,
        &mut reading,
        &mut totals,
        &mut warnings,
    )
    .await?;
    read_array_hardware_and_srdf(client, sym_id, api_version, &mut reading, &mut warnings).await?;
    read_array_alerts(
        client,
        address,
        sym_id,
        alert_cache,
        &mut reading,
        &mut warnings,
    )
    .await?;
    read_array_diagnostic_performance(client, sym_id, &mut reading, &mut warnings).await?;
    read_array_realtime_performance(client, sym_id, deps, &mut reading, &mut warnings).await?;
    reading.totals = totals;
    reading.warnings = warnings;
    Ok(reading)
}

async fn read_array_storage_groups_and_volumes(
    client: &UnisphereClient,
    sym_id: &str,
    rt_set: &HashSet<String>,
    reading: &mut PowerMaxArrayReading,
    totals: &mut BTreeMap<String, usize>,
    warnings: &mut Vec<String>,
) -> Result<(), UnisphereError> {
    // Storage groups
    let groups_page = run_part(warnings, "storage groups", sym_id, false, || {
        list_with_fallback(
            client,
            sym_id,
            "storage-groups",
            SG_SELECT,
            SG_MINIMAL_SELECT,
            None,
            MAX_STORAGE_GROUPS_PER_ARRAY,
        )
    })
    .await?;
    if let Some(page) = groups_page {
        let mut groups: Vec<PowerMaxStorageGroup> = page
            .items
            .iter()
            .filter_map(|item| read_storage_group(item, rt_set))
            .collect();
        if page.is_truncated {
            totals.insert(KIND_STORAGE_GROUP.to_string(), page.total);
            warnings.push(format!(
                "Only the first {} of {} storage groups of {sym_id} are listed.",
                groups.len(),
                page.total
            ));
        }
        let has_replicated = page
            .items
            .iter()
            .any(|item| json_to_f64(item.get("num_of_rdf_infos")).unwrap_or(0.0) > 0.0);
        if has_replicated {
            let rdf_page = run_part(
                warnings,
                "the SRDF states of its storage groups",
                sym_id,
                false,
                || {
                    client.list_enhanced(
                        sym_id,
                        "storage-groups",
                        SG_RDF_SELECT,
                        Some(&["num_of_rdf_infos gt 0"]),
                        ENHANCED_PAGE_SIZE,
                        MAX_STORAGE_GROUPS_PER_ARRAY,
                    )
                },
            )
            .await?;
            if let Some(rp) = rdf_page {
                for item in &rp.items {
                    if let Some(with_states) = read_storage_group(item, rt_set) {
                        if let Some(group) = groups.iter_mut().find(|g| g.id == with_states.id) {
                            group.srdf_states = with_states.srdf_states;
                            group.srdf_modes = with_states.srdf_modes;
                            group.srdf_groups = with_states.srdf_groups;
                        }
                    }
                }
            }
        }
        reading.storage_groups = Some(groups);
    }

    // Volumes
    let volumes_page = run_part(warnings, "volumes", sym_id, false, || {
        list_with_fallback(
            client,
            sym_id,
            "volumes",
            VOLUME_SELECT,
            VOLUME_MINIMAL_SELECT,
            Some(VOLUME_FILTER),
            MAX_VOLUMES_PER_ARRAY,
        )
    })
    .await?;
    if let Some(page) = volumes_page {
        let vols: Vec<PowerMaxVolume> = page.items.iter().filter_map(read_volume).collect();
        if page.is_truncated {
            totals.insert(RESOURCE_KIND_VOLUME.to_string(), page.total);
            warnings.push(format!(
                "Only the first {} of {} volumes of {sym_id} are listed. Their storage groups' figures cover every volume.",
                vols.len(),
                page.total
            ));
        }
        reading.volumes = Some(vols);
    }

    Ok(())
}

async fn read_array_hardware_and_srdf(
    client: &UnisphereClient,
    sym_id: &str,
    api_version: u32,
    reading: &mut PowerMaxArrayReading,
    warnings: &mut Vec<String>,
) -> Result<(), UnisphereError> {
    // Directors, ports, SRDF groups
    if api_version >= UNISPHERE_API_VERSION_WITH_HARDWARE {
        let states_by_group: HashMap<String, Vec<String>> =
            derive_srdf_groups_from_sgs(reading.storage_groups.as_deref().unwrap_or(&[]))
                .into_iter()
                .map(|g| (g.id, g.states))
                .collect();
        let mut srdf_port_ids: HashSet<String> = HashSet::new();
        let srdf_page = run_part(warnings, "SRDF groups", sym_id, false, || {
            client.list_enhanced(
                sym_id,
                "rdf-groups",
                SRDF_SELECT,
                None,
                ENHANCED_PAGE_SIZE,
                10_000,
            )
        })
        .await?;
        if let Some(page) = srdf_page {
            let mut srdf_groups = Vec::new();
            for item in &page.items {
                if let Some(g) = read_srdf_group(item, &states_by_group) {
                    for pid in srdf_group_port_ids(item) {
                        srdf_port_ids.insert(pid);
                    }
                    srdf_groups.push(g);
                }
            }
            reading.srdf_groups = Some(srdf_groups);
        }

        let dir_page = run_part(warnings, "directors", sym_id, false, || {
            client.list_enhanced(
                sym_id,
                "directors",
                DIRECTOR_SELECT,
                None,
                ENHANCED_PAGE_SIZE,
                10_000,
            )
        })
        .await?;
        if let Some(page) = dir_page {
            reading.directors = Some(page.items.iter().filter_map(read_director).collect());
        }

        let port_page = run_part(warnings, "ports", sym_id, false, || {
            client.list_enhanced(
                sym_id,
                "ports",
                PORT_SELECT,
                None,
                ENHANCED_PAGE_SIZE,
                10_000,
            )
        })
        .await?;
        if let Some(page) = port_page {
            reading.ports = Some(
                page.items
                    .iter()
                    .filter_map(|item| read_port(item, &srdf_port_ids))
                    .collect(),
            );
        }
    } else {
        reading.directors = run_part(warnings, "directors", sym_id, false, || async {
            let mut dirs = Vec::new();
            for dir_id in client.list_director_ids(sym_id).await? {
                if let Some(d) = read_director(&client.get_director(sym_id, &dir_id).await?) {
                    dirs.push(d);
                }
            }
            Ok(dirs)
        })
        .await?;
        if let Some(ref sgs) = reading.storage_groups {
            reading.srdf_groups = Some(derive_srdf_groups_from_sgs(sgs));
        }
    }

    Ok(())
}

async fn read_array_alerts(
    client: &UnisphereClient,
    address: &StorageArrayAddress,
    sym_id: &str,
    alert_cache: &PowerMaxAlertCache,
    reading: &mut PowerMaxArrayReading,
    warnings: &mut Vec<String>,
) -> Result<(), UnisphereError> {
    // Open alerts (with bounded cross-poll detail cache)
    let mut alert_warnings = Vec::new();
    let alerts_res = run_part(warnings, "alerts", sym_id, false, || async {
        let mut ids = Vec::new();
        let mut seen = BTreeSet::new();
        for sev in ALERT_SEVERITIES {
            for id in client.list_open_alert_ids(sym_id, sev).await? {
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            }
        }
        let mut out = Vec::new();
        let mut read_new = 0usize;
        let mut unread = 0usize;
        for id in ids {
            let cache_key = format!("{}:{}|{id}", address.host, address.port);
            let detail = if let Some(cached) = alert_cache.get(&cache_key) {
                cached
            } else {
                if read_new >= MAX_NEW_ALERT_DETAILS_PER_ARRAY {
                    unread += 1;
                    continue;
                }
                read_new += 1;
                match client.get_alert(sym_id, &id).await {
                    Ok(d) => {
                        alert_cache.insert(cache_key, d.clone());
                        d
                    }
                    Err(err) if err.is_status(&[404]) => continue,
                    Err(err) => return Err(err),
                }
            };
            if let Some(a) = read_alert(&detail) {
                out.push(a);
            }
        }
        if unread > 0 {
            alert_warnings.push(format!(
                "{unread} more open alerts of {sym_id} are read in the next collections."
            ));
        }
        Ok(out)
    })
    .await?;
    warnings.extend(alert_warnings);
    reading.alerts = alerts_res;

    Ok(())
}

async fn read_array_diagnostic_performance(
    client: &UnisphereClient,
    sym_id: &str,
    reading: &mut PowerMaxArrayReading,
    warnings: &mut Vec<String>,
) -> Result<(), UnisphereError> {
    // Diagnostic performance
    if reading.registration.diagnostic != Some(false) {
        match client.list_performance_categories(sym_id).await {
            Ok(available) => {
                for cat in PERFORMANCE_CATEGORIES {
                    if !available.is_empty() && !available.iter().any(|c| c == cat) {
                        continue;
                    }
                    match client.get_performance_category(sym_id, cat).await {
                        Ok(instances) => {
                            reading.performance.insert(cat.to_string(), instances);
                        }
                        Err(err) => {
                            if err.is_fatal() {
                                return Err(err);
                            }
                            if !err.is_status(&[400, 404]) {
                                warnings.push(format!(
                                    "Unisphere did not answer the {cat} performance of {sym_id}: {}",
                                    err.describe()
                                ));
                            }
                        }
                    }
                }
            }
            Err(err) => {
                if err.is_fatal() {
                    return Err(err);
                }
                if err.is_status(&[403]) {
                    warnings.push(format!(
                        "The account may not read the performance of {sym_id}: give the Unisphere user the PerfMonitor role."
                    ));
                } else {
                    warnings.push(format!(
                        "Unisphere did not answer the performance of {sym_id}: {}",
                        err.describe()
                    ));
                }
            }
        }
    }

    Ok(())
}

async fn read_array_realtime_performance(
    client: &UnisphereClient,
    sym_id: &str,
    deps: &StorageArrayPollerDeps,
    reading: &mut PowerMaxArrayReading,
    warnings: &mut Vec<String>,
) -> Result<(), UnisphereError> {
    // Real-time storage group & volume metrics
    if reading.registration.realtime == Some(true)
        && !reading.registration.realtime_storage_groups.is_empty()
    {
        let end_ms = (deps.now)().timestamp_millis();
        let groups: Vec<String> = reading
            .registration
            .realtime_storage_groups
            .iter()
            .take(MAX_REALTIME_STORAGE_GROUPS)
            .cloned()
            .collect();
        let mut metrics: Vec<String> = REALTIME_SG_FALLBACK_METRICS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        match client.list_realtime_metrics(sym_id, "StorageGroups").await {
            Ok(avail) => {
                let wanted: Vec<String> = REALTIME_SG_METRICS
                    .iter()
                    .filter(|m| avail.iter().any(|a| a == *m))
                    .map(|s| (*s).to_string())
                    .collect();
                if !wanted.is_empty() {
                    metrics = wanted;
                }
            }
            Err(err) if err.is_fatal() => return Err(err),
            Err(_) => {}
        }
        for sg_id in &groups {
            match client
                .get_realtime_sg_metrics(sym_id, sg_id, end_ms - 5 * 60_000, end_ms, &metrics)
                .await
            {
                Ok(pts) if !pts.is_empty() => {
                    reading.realtime_storage_groups.insert(sg_id.clone(), pts);
                }
                Ok(_) => {}
                Err(err) if err.is_fatal() => return Err(err),
                Err(err) => warnings.push(format!(
                    "Unisphere did not answer the real-time figures of storage group {sg_id} on {sym_id}: {}",
                    err.describe()
                )),
            }
        }
        match client
            .get_volume_metrics(sym_id, &groups, end_ms - 15 * 60_000, end_ms, VOLUME_METRICS)
            .await
        {
            Ok(vols) => {
                for (vol_id, pts) in vols {
                    if let Some(newest) = pts.into_iter().last() {
                        reading.volume_performance.insert(vol_id, newest);
                    }
                }
            }
            Err(err) if err.is_fatal() => return Err(err),
            Err(err) => warnings.push(format!(
                "Unisphere did not answer the volume figures of the real-time storage groups on {sym_id}: {}",
                err.describe()
            )),
        }
    }

    Ok(())
}

fn fit_into_one_upload(
    resources: &mut [(StorageArrayCollectionArraySummary, StorageArrayOtlpResource)],
    warnings: &mut Vec<String>,
    scope_version: &str,
    max_payload_bytes: usize,
) -> Result<Vec<Value>, UnisphereError> {
    let build_all = |items: &[(StorageArrayCollectionArraySummary, StorageArrayOtlpResource)]| {
        items
            .iter()
            .map(|(_, r)| r.build(scope_version))
            .collect::<Vec<Value>>()
    };

    let mut built = build_all(resources);
    let mut size = serde_json::to_vec(&built)
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if size <= max_payload_bytes {
        return Ok(built);
    }

    let mut indices: Vec<usize> = (0..resources.len()).collect();
    indices.sort_by(|&a, &b| {
        resources[b]
            .1
            .datapoint_count()
            .cmp(&resources[a].1.datapoint_count())
    });

    for idx in indices {
        let dropped = resources[idx]
            .1
            .drop_metrics(&format!("{POWERMAX_METRIC_PREFIX}volume_"));
        if dropped > 0 {
            resources[idx].1.drop_datapoints(
                "powermax_inventory_listed",
                "scrape_endpoint",
                EP_VOLUMES,
            );
            let w = format!(
                "The volumes of {} were left out of this collection: all of it is larger than one probe upload may be. Read this Unisphere less often, or connect its arrays through more than one Unisphere.",
                resources[idx].0.id
            );
            resources[idx].0.warnings.push(w.clone());
            warnings.push(w);
        }
        built = build_all(resources);
        size = serde_json::to_vec(&built)
            .map(|v| v.len())
            .unwrap_or(usize::MAX);
        if size <= max_payload_bytes {
            return Ok(built);
        }
    }

    Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
        StorageArrayCollectionErrorCode::PayloadTooLarge,
        format!(
            "The collection is {} MiB of metrics, more than one probe upload may be ({} MiB), even without its volumes.",
            (size as f64 / (1024.0 * 1024.0)).round() as u64,
            (max_payload_bytes as f64 / (1024.0 * 1024.0)).round() as u64
        ),
    )))
}

async fn connect_powermax(
    address_raw: &str,
    username: &str,
    password: &str,
    trusted_fingerprint: Option<&str>,
    deps: &StorageArrayPollerDeps,
) -> Result<(StorageArrayAddress, UnisphereClient, UnisphereVersion, u32), UnisphereError> {
    let address =
        normalize_storage_array_address(address_raw, POWERMAX_ADDRESS_SHAPE).map_err(|msg| {
            UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidAddress,
                msg,
            ))
        })?;
    let pinned = (deps.resolve)(address.host.clone(), address.port)
        .await
        .map_err(UnisphereError::Transport)?;
    let transport = (deps.create_transport)(
        &address,
        pinned,
        trusted_fingerprint.map(ToString::to_string),
    );
    let mut client = UnisphereClient::new(transport, username, password, &deps.scope_version);
    let version = read_version(&client, &address, username).await?;
    let api_version = pick_api_version(&version)?;
    client.set_api_version(api_version);
    Ok((address, client, version, api_version))
}

/// Executes a Dell PowerMax collection job (`PowerMaxPoller.collect`).
pub async fn collect_powermax(
    job: &StorageArrayCollectionJob,
    alert_cache: &PowerMaxAlertCache,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayCollectionReport {
    let started_at = (deps.now)();
    let timeout = deps
        .collection_timeout
        .unwrap_or(DEFAULT_COLLECTION_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, POWERMAX_ADDRESS_SHAPE).ok();

    let fut = async {
        let (address, client, version, api_version) = connect_powermax(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let mut arrays: Vec<StorageArrayCollectionArraySummary> = Vec::new();
        let mut forbidden: BTreeMap<String, ClassifiedStorageArrayError> = BTreeMap::new();
        let mut resources: Vec<(StorageArrayCollectionArraySummary, StorageArrayOtlpResource)> =
            Vec::new();
        let mut warnings: Vec<String> = Vec::new();

        for sym_id in list_arrays(&client, &address, &job.username).await? {
            let Some(details) = read_array_details_or_skip(
                &client,
                &sym_id,
                &job.username,
                &mut arrays,
                &mut forbidden,
            )
            .await?
            else {
                continue;
            };
            let mut entry = array_summary_from_details(&sym_id, &details);
            if !entry.is_local {
                arrays.push(entry);
                continue;
            }
            let reading = read_one_array(
                &client,
                &address,
                api_version,
                &sym_id,
                &details,
                alert_cache,
                deps,
            )
            .await?;
            entry.is_performance_collected = Some(reading.registration.diagnostic);
            entry.is_realtime_collected = Some(reading.registration.realtime);
            entry.realtime_objects = Some(
                reading
                    .registration
                    .realtime_storage_groups
                    .iter()
                    .take(MAX_REALTIME_STORAGE_GROUPS)
                    .cloned()
                    .collect(),
            );
            entry.counts = powermax_counts(&reading);
            entry.warnings.extend(reading.warnings.iter().cloned());
            entry.is_collected = true;
            let otlp =
                build_powermax_otlp(&reading, &version.version, started_at.timestamp_millis());
            arrays.push(entry.clone());
            resources.push((entry, otlp));
        }

        assert_some_local_array(&arrays, &forbidden)?;
        if api_version < UNISPHERE_API_VERSION_WITH_HARDWARE {
            warnings.push(format!(
                "Unisphere {} lists no ports or SRDF groups for a read-only account. Upgrade to Unisphere for PowerMax 10.3 or later to see them.",
                version.version
            ));
        }

        let resource_metrics = fit_into_one_upload(
            &mut resources,
            &mut warnings,
            &deps.scope_version,
            deps.max_payload_bytes,
        )?;
        // Propagate any trim warnings added to resource summaries back to `arrays`.
        for (res_summary, _) in &resources {
            if let Some(a) = arrays.iter_mut().find(|a| a.id == res_summary.id) {
                a.warnings = res_summary.warnings.clone();
            }
        }
        let datapoint_count: usize = resources.iter().map(|(_, r)| r.datapoint_count()).sum();

        Ok::<_, UnisphereError>((
            resource_metrics,
            StorageArrayCollectionSummary {
                server_product_name: Some(SERVER_PRODUCT_NAME.to_string()),
                server_version: Some(version.version),
                api_version: Some(api_version.to_string()),
                arrays,
                resource_count: Some(resources.len()),
                datapoint_count: Some(datapoint_count),
                warnings,
            },
        ))
    };

    let outcome = match tokio::time::timeout(timeout, fut).await {
        Ok(res) => res,
        Err(_) => {
            let where_str = normalized
                .as_ref()
                .map(|a| format!("{}:{}", a.host, a.port))
                .unwrap_or_else(|| job.address.clone());
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::TimedOut,
                format!(
                    "The collection of Unisphere at {where_str} took longer than {} seconds. Unisphere may be overloaded: read it every 10 minutes, or check its health.",
                    timeout.as_secs()
                ),
            )))
        }
    };

    let duration_in_ms = ((deps.now)() - started_at).num_milliseconds().max(0) as u64;
    match outcome {
        Ok((resource_metrics, summary)) => StorageArrayCollectionReport {
            storage_array_connection_id: job.storage_array_connection_id.clone(),
            settings_version: job.settings_version,
            collected_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: Some(summary),
            resource_metrics: Some(resource_metrics),
            duration_in_ms,
        },
        Err(err) => {
            let classified = err.classify(normalized.as_ref(), &job.address, &job.username);
            StorageArrayCollectionReport {
                storage_array_connection_id: job.storage_array_connection_id.clone(),
                settings_version: job.settings_version,
                collected_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                status: "Failed".to_string(),
                error_code: Some(classified.code),
                error_message: Some(classified.message),
                presented_certificate: classified.presented_certificate.map(|c| *c),
                summary: None,
                resource_metrics: None,
                duration_in_ms,
            }
        }
    }
}

/// Executes a Dell PowerMax connection test (`PowerMaxPoller.test`).
pub async fn test_powermax(
    job: &StorageArrayConnectionTestJob,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayConnectionTestReport {
    let started_at = (deps.now)();
    let timeout = deps.test_timeout.unwrap_or(DEFAULT_TEST_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, POWERMAX_ADDRESS_SHAPE).ok();

    let fut = async {
        let (address, client, version, api_version) = connect_powermax(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let mut arrays: Vec<StorageArrayCollectionArraySummary> = Vec::new();
        let mut forbidden: BTreeMap<String, ClassifiedStorageArrayError> = BTreeMap::new();
        let mut warnings: Vec<String> = Vec::new();

        for sym_id in list_arrays(&client, &address, &job.username).await? {
            let Some(details) = read_array_details_or_skip(
                &client,
                &sym_id,
                &job.username,
                &mut arrays,
                &mut forbidden,
            )
            .await?
            else {
                continue;
            };
            let mut entry = array_summary_from_details(&sym_id, &details);
            if !entry.is_local {
                arrays.push(entry);
                continue;
            }
            let reg = read_registration_or_warn(&client, &sym_id, &mut entry.warnings).await?;
            entry.is_performance_collected = Some(reg.diagnostic);
            entry.is_realtime_collected = Some(reg.realtime);
            entry.realtime_objects = Some(
                reg.realtime_storage_groups
                    .iter()
                    .take(MAX_REALTIME_STORAGE_GROUPS)
                    .cloned()
                    .collect(),
            );

            let max_items = if api_version >= UNISPHERE_API_VERSION_WITH_HARDWARE {
                1
            } else {
                usize::MAX
            };
            for (kind, obj_type, filter, label) in [
                (KIND_STORAGE_GROUP, "storage-groups", None, "storage groups"),
                (
                    RESOURCE_KIND_VOLUME,
                    "volumes",
                    Some(VOLUME_FILTER),
                    "volumes",
                ),
            ] {
                match client
                    .list_enhanced(&sym_id, obj_type, &["id"], filter, 1, max_items)
                    .await
                {
                    Ok(page) => {
                        entry.counts.insert(kind.to_string(), page.total);
                    }
                    Err(err) => {
                        if err.is_fatal() {
                            return Err(err);
                        }
                        entry.warnings.push(format!(
                            "The account could not count the {label} of {sym_id}: {}",
                            err.describe()
                        ));
                    }
                }
            }

            if reg.diagnostic == Some(true) {
                match client.list_performance_categories(&sym_id).await {
                    Ok(_) => {}
                    Err(err) => {
                        if err.is_fatal() {
                            return Err(err);
                        }
                        if err.is_status(&[403]) {
                            entry.warnings.push(format!(
                                "The account may not read the performance of {sym_id}. Give the Unisphere user the PerfMonitor role, as well as Monitor."
                            ));
                        } else {
                            entry.warnings.push(format!(
                                "Unisphere did not answer the performance of {sym_id}: {}",
                                err.describe()
                            ));
                        }
                    }
                }
            } else if reg.diagnostic == Some(false) {
                entry.warnings.push(format!(
                    "Performance collection is off for {sym_id}: turn it on in Unisphere at Settings > Performance > System Registrations (Diagnostic). Until then, its inventory and alerts are collected, its performance is not."
                ));
            }
            arrays.push(entry);
        }

        assert_some_local_array(&arrays, &forbidden)?;
        if api_version < UNISPHERE_API_VERSION_WITH_HARDWARE {
            warnings.push(format!(
                "Unisphere {} lists no ports or SRDF groups for a read-only account. Upgrade to Unisphere for PowerMax 10.3 or later to see them; directors, storage groups, volumes and performance are read either way.",
                version.version
            ));
        }

        Ok::<_, UnisphereError>(StorageArrayCollectionSummary {
            server_product_name: Some(SERVER_PRODUCT_NAME.to_string()),
            server_version: Some(version.version),
            api_version: Some(api_version.to_string()),
            arrays,
            resource_count: None,
            datapoint_count: None,
            warnings,
        })
    };

    let outcome = match tokio::time::timeout(timeout, fut).await {
        Ok(res) => res,
        Err(_) => {
            let where_str = normalized
                .as_ref()
                .map(|a| format!("{}:{}", a.host, a.port))
                .unwrap_or_else(|| job.address.clone());
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::TimedOut,
                format!(
                    "The test of Unisphere at {where_str} took longer than {} seconds. Unisphere may be overloaded: read it every 10 minutes, or check its health.",
                    timeout.as_secs()
                ),
            )))
        }
    };

    let duration_in_ms = ((deps.now)() - started_at).num_milliseconds().max(0) as u64;
    match outcome {
        Ok(summary) => StorageArrayConnectionTestReport {
            storage_array_connection_test_id: job.storage_array_connection_test_id.clone(),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: Some(summary),
            duration_in_ms,
        },
        Err(err) => {
            let classified = err.classify(normalized.as_ref(), &job.address, &job.username);
            StorageArrayConnectionTestReport {
                storage_array_connection_test_id: job.storage_array_connection_test_id.clone(),
                status: "Failed".to_string(),
                error_code: Some(classified.code),
                error_message: Some(classified.message),
                presented_certificate: classified.presented_certificate.map(|c| *c),
                summary: None,
                duration_in_ms,
            }
        }
    }
}
