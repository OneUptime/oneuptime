//! Minimal vSphere SOAP (`vim25` + `urn:vsan`) client and in-memory session cache
//! (`packages/Probe/Utils/VMware/VSphereSoapClient.ts` and `VSphereSessionCache.ts` at `9d77202ce4e`).

use crate::vmware::tls::{
    VSphereHttpRequest, VSphereHttpResponse, VSphereTransport, VSphereTransportError,
};
use crate::vmware::xml::{parse_xml, XmlElement, XmlParseError};
use ou_config::escape::escape_xml;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

/// Default vSphere API version spoken when vCenter does not declare one (`DEFAULT_VIM_VERSION`).
pub const DEFAULT_VIM_VERSION: &str = "6.5";
/// Session idle timeout (`SESSION_IDLE_TIMEOUT_IN_MS`: 30 minutes).
pub const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Maximum cached vCenter sessions (`MAX_CACHED_SESSIONS`).
pub const MAX_CACHED_SESSIONS: usize = 500;

const SOAP_ENVELOPE_START: &str = r#"<?xml version="1.0" encoding="UTF-8"?><soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><soapenv:Body>"#;
const SOAP_ENVELOPE_END: &str = "</soapenv:Body></soapenv:Envelope>";
const SESSION_COOKIE_NAME: &str = "vmware_soap_session";
const VIM_NAMESPACE: &str = "urn:vim25";
const VSAN_NAMESPACE: &str = "urn:vsan";

/// Managed object reference (`MoRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoRef {
    /// Managed object type (e.g. `"HostSystem"`, `"VirtualMachine"`).
    pub kind: String,
    /// Managed object ID (e.g. `"host-12"`, `"vm-42"`).
    pub value: String,
}

/// ServiceContent.about metadata (`VSphereAbout`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VSphereAbout {
    /// Product name (e.g. `"VMware vCenter Server"`).
    pub name: Option<String>,
    /// Full version string.
    pub full_name: Option<String>,
    /// Product version (e.g. `"8.0.2"`).
    pub version: Option<String>,
    /// Build number.
    pub build: Option<String>,
    /// `"VirtualCenter"` or `"HostAgent"`.
    pub api_type: Option<String>,
    /// API version.
    pub api_version: Option<String>,
    /// Instance UUID.
    pub instance_uuid: Option<String>,
}

/// Top-level `ServiceContent` handles (`VSphereServiceContent`).
#[derive(Debug, Clone)]
pub struct VSphereServiceContent {
    /// Root folder MoRef.
    pub root_folder: MoRef,
    /// PropertyCollector MoRef.
    pub property_collector: MoRef,
    /// ViewManager MoRef.
    pub view_manager: MoRef,
    /// SessionManager MoRef.
    pub session_manager: MoRef,
    /// Optional PerformanceManager MoRef.
    pub perf_manager: Option<MoRef>,
    /// Product about info.
    pub about: VSphereAbout,
}

/// One object returned by `PropertyCollector` (`VSphereObject`).
#[derive(Debug, Clone)]
pub struct VSphereObject {
    /// Object reference.
    pub mo_ref: MoRef,
    /// Returned properties keyed by path.
    pub properties: BTreeMap<String, XmlElement>,
    /// Missing properties mapped to their fault type.
    pub missing: BTreeMap<String, String>,
}

/// Performance counter descriptor (`PerfCounterInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfCounterInfo {
    /// Counter key ID.
    pub key: i64,
    /// `"group.name.rollup"`, e.g. `"net.bytesTx.average"`.
    pub name: String,
    /// Unit key (e.g. `"kiloBytesPerSecond"`).
    pub unit: Option<String>,
}

/// Sample timestamp + interval metadata (`PerfSampleInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfSampleInfo {
    /// ISO-8601 sample timestamp.
    pub timestamp: String,
    /// Sample interval in seconds.
    pub interval: i64,
}

/// One counter series for a specific instance (`PerfSeries`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfSeries {
    /// Counter ID.
    pub counter_id: i64,
    /// Instance name (`""`, `"*"`, NIC/disk name).
    pub instance: String,
    /// Sample values aligned with `sample_info`.
    pub values: Vec<i64>,
}

/// Performance samples for one entity (`PerfEntityMetric`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfEntityMetric {
    /// Entity MoRef.
    pub entity: MoRef,
    /// Sample timestamps.
    pub sample_info: Vec<PerfSampleInfo>,
    /// Counter series.
    pub series: Vec<PerfSeries>,
}

/// Input spec for `QueryPerf` (`PerfQuery`).
#[derive(Debug, Clone)]
pub struct PerfQuery {
    /// Entity to query.
    pub entity: MoRef,
    /// Counter IDs.
    pub counter_ids: Vec<i64>,
    /// Refresh interval in seconds (20 for real-time).
    pub interval_id: i64,
    /// Maximum samples to return.
    pub max_sample: usize,
}

/// SOAP/vSphere client error.
#[derive(Debug, Clone, Error)]
pub enum VSphereSoapError {
    /// Underlying transport/DNS/TLS error.
    #[error(transparent)]
    Transport(#[from] VSphereTransportError),
    /// XML parsing error.
    #[error(transparent)]
    Xml(#[from] XmlParseError),
    /// Endpoint does not speak vSphere SOAP (`VSphereNotVSphereError`).
    #[error("{0}")]
    NotVSphere(String),
    /// vSphere SOAP fault (`VSphereFault`).
    #[error("{fault_type}{}", if fault_string.is_empty() { String::new() } else { format!(": {fault_string}") })]
    Fault {
        /// Fault type (`InvalidLogin`, `NotAuthenticated`, `NoPermission`, `ManagedObjectNotFound`, ...).
        fault_type: String,
        /// Human-readable faultstring.
        fault_string: String,
        /// Optional managed object reference inside the fault detail.
        object_ref: Option<MoRef>,
    },
    /// Internal contract misuse.
    #[error("{0}")]
    Internal(String),
}

/// Formats a `<tag type="Kind">value</tag>` XML fragment (`morefXml`).
pub fn moref_xml(tag: &str, mo_ref: &MoRef) -> String {
    format!(
        "<{tag} type=\"{}\">{}</{tag}>",
        escape_xml(&mo_ref.kind),
        escape_xml(&mo_ref.value)
    )
}

/// Extracts a [`MoRef`] from an XML element carrying a `type` attribute (`readMoRef`).
pub fn read_moref(element: Option<&XmlElement>) -> Option<MoRef> {
    let el = element?;
    let value = el.text.trim();
    let kind = el.attributes.get("type").map(String::as_str)?;
    if value.is_empty() || kind.is_empty() {
        return None;
    }
    Some(MoRef {
        kind: kind.to_string(),
        value: value.to_string(),
    })
}

/// Extracts the `vmware_soap_session` cookie value from `Set-Cookie` headers (`readSessionCookie`).
pub fn read_session_cookie(headers: &[String]) -> Option<String> {
    for header in headers {
        let first_part = header.split(';').next().unwrap_or_default();
        let Some((name, val)) = first_part.split_once('=') else {
            continue;
        };
        if name.trim() == SESSION_COOKIE_NAME {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Computes the deterministic SHA-256 session cache key (`getSessionKey`).
pub fn session_cache_key(
    vmware_vcenter_id: &str,
    vcenter_url: &str,
    username: &str,
    password: &str,
    trusted_fingerprint: Option<&str>,
) -> String {
    let payload = serde_json::json!([
        vmware_vcenter_id,
        vcenter_url,
        username,
        password,
        trusted_fingerprint.unwrap_or(""),
    ])
    .to_string();
    hex::encode(Sha256::digest(payload.as_bytes()))
}

#[derive(Debug, Clone)]
struct CachedSession {
    cookie: String,
    last_used_at: Instant,
}

/// Bounded in-memory vSphere session cookie cache (`VSphereSessionCache`).
#[derive(Debug, Clone, Default)]
pub struct VSphereSessionCache {
    inner: Arc<Mutex<SessionCacheInner>>,
}

#[derive(Debug, Default)]
struct SessionCacheInner {
    map: HashMap<String, CachedSession>,
    order: VecDeque<String>,
}

impl VSphereSessionCache {
    /// Creates an empty session cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a live session cookie if present and younger than 30 minutes.
    pub fn get(&self, key: &str) -> Option<String> {
        self.get_at(key, Instant::now())
    }

    /// Returns a live session cookie at explicit `now` (for deterministic tests).
    pub fn get_at(&self, key: &str, now: Instant) -> Option<String> {
        let mut inner = self.inner.lock();
        let expired = inner
            .map
            .get(key)
            .is_some_and(|s| now.saturating_duration_since(s.last_used_at) > SESSION_IDLE_TIMEOUT);
        if expired {
            inner.map.remove(key);
            inner.order.retain(|k| k != key);
            return None;
        }
        inner.map.get(key).map(|s| s.cookie.clone())
    }

    /// Stores or refreshes a session cookie, evicting oldest entries above [`MAX_CACHED_SESSIONS`].
    pub fn set(&self, key: String, cookie: String) {
        self.set_at(key, cookie, Instant::now());
    }

    /// Stores or refreshes a session cookie at explicit `now`.
    pub fn set_at(&self, key: String, cookie: String, now: Instant) {
        let mut inner = self.inner.lock();
        inner.order.retain(|k| k != &key);
        inner.map.insert(
            key.clone(),
            CachedSession {
                cookie,
                last_used_at: now,
            },
        );
        inner.order.push_back(key);
        while inner.map.len() > MAX_CACHED_SESSIONS {
            if let Some(oldest) = inner.order.pop_front() {
                inner.map.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Drops a cached session (e.g. after `InvalidLogin` or certificate change).
    pub fn forget(&self, key: &str) {
        let mut inner = self.inner.lock();
        inner.map.remove(key);
        inner.order.retain(|k| k != key);
    }

    /// Number of entries currently cached.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.inner.lock().map.len()
    }

    /// True when no sessions are cached.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.inner.lock().map.is_empty()
    }
}

/// Stateful SOAP client for a single vCenter collection or connection test (`VSphereSoapClient`).
#[derive(Debug)]
pub struct VSphereSoapClient {
    transport: Arc<dyn VSphereTransport>,
    user_agent: String,
    vim_version: String,
    session_cookie: Option<String>,
    service_content: Option<VSphereServiceContent>,
    perf_counters: Option<Vec<PerfCounterInfo>>,
    credentials: Option<(String, String)>,
}

impl VSphereSoapClient {
    /// Creates a new SOAP client over `transport`, optionally reusing a cached `session_cookie`.
    pub fn new(
        transport: Arc<dyn VSphereTransport>,
        user_agent: String,
        session_cookie: Option<String>,
    ) -> Self {
        Self {
            transport,
            user_agent,
            vim_version: DEFAULT_VIM_VERSION.to_string(),
            session_cookie,
            service_content: None,
            perf_counters: None,
            credentials: None,
        }
    }

    /// Current session cookie, if logged in.
    pub fn session_cookie(&self) -> Option<&str> {
        self.session_cookie.as_deref()
    }

    /// Whether a session cookie is currently held.
    pub fn has_session(&self) -> bool {
        self.session_cookie.is_some()
    }

    /// Saves credentials so an expired cached session can transparently re-authenticate once.
    pub fn set_credentials(&mut self, username: String, password: String) {
        self.credentials = Some((username, password));
    }

    /// Returns the retrieved `ServiceContent`, or an internal error if not retrieved yet.
    pub fn service_content(&self) -> Result<&VSphereServiceContent, VSphereSoapError> {
        self.service_content.as_ref().ok_or_else(|| {
            VSphereSoapError::Internal("RetrieveServiceContent has not run.".to_string())
        })
    }

    /// Negotiates the `urn:vim25` version via `GET /sdk/vimServiceVersions.xml`.
    pub async fn negotiate_version(&mut self) -> Result<String, VSphereSoapError> {
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        let response = self
            .transport
            .send(VSphereHttpRequest {
                method: "GET".to_string(),
                path: "/sdk/vimServiceVersions.xml".to_string(),
                headers,
                body: None,
            })
            .await?;

        if response.status != 200 {
            return Err(VSphereSoapError::NotVSphere(format!(
                "The address answered HTTP {} for /sdk/vimServiceVersions.xml, which every vCenter Server and ESXi host serves.",
                response.status
            )));
        }

        let document = parse_xml(&response.body).map_err(|_| {
            VSphereSoapError::NotVSphere(
                "The address answered /sdk/vimServiceVersions.xml with something that is not vSphere's list of API versions."
                    .to_string(),
            )
        })?;

        for ns in document.children_named("namespace") {
            if ns.child_text("name").map(str::trim) == Some(VIM_NAMESPACE) {
                if let Some(version) = ns
                    .child_text("version")
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                {
                    self.vim_version = version.to_string();
                    return Ok(self.vim_version.clone());
                }
            }
        }

        Err(VSphereSoapError::NotVSphere(
            "The address's /sdk/vimServiceVersions.xml does not list the vim25 API.".to_string(),
        ))
    }

    /// Calls `RetrieveServiceContent` on `ServiceInstance`.
    pub async fn retrieve_service_content(
        &mut self,
    ) -> Result<VSphereServiceContent, VSphereSoapError> {
        let body = moref_xml(
            "_this",
            &MoRef {
                kind: "ServiceInstance".to_string(),
                value: "ServiceInstance".to_string(),
            },
        );
        let response = self
            .call_opts(
                "RetrieveServiceContent",
                &body,
                false,
                false,
                "/sdk",
                VIM_NAMESPACE,
            )
            .await?;

        let content = response.child("returnval");
        let about = content.and_then(|c| c.child("about"));

        let required = |name: &str| -> Result<MoRef, VSphereSoapError> {
            read_moref(content.and_then(|c| c.child(name))).ok_or_else(|| {
                VSphereSoapError::NotVSphere(format!("vSphere's service content has no {name}."))
            })
        };
        let about_text = |name: &str| -> Option<String> {
            about
                .and_then(|a| a.child_text(name))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };

        let sc = VSphereServiceContent {
            root_folder: required("rootFolder")?,
            property_collector: required("propertyCollector")?,
            view_manager: required("viewManager")?,
            session_manager: required("sessionManager")?,
            perf_manager: read_moref(content.and_then(|c| c.child("perfManager"))),
            about: VSphereAbout {
                name: about_text("name"),
                full_name: about_text("fullName"),
                version: about_text("version"),
                build: about_text("build"),
                api_type: about_text("apiType"),
                api_version: about_text("apiVersion"),
                instance_uuid: about_text("instanceUuid"),
            },
        };
        self.service_content = Some(sc.clone());
        Ok(sc)
    }

    /// Authenticates via `Login` and captures the `vmware_soap_session` cookie.
    pub async fn login(&mut self, username: &str, password: &str) -> Result<(), VSphereSoapError> {
        self.credentials = Some((username.to_string(), password.to_string()));
        self.login_with_saved_credentials().await
    }

    async fn login_with_saved_credentials(&mut self) -> Result<(), VSphereSoapError> {
        let session_manager = self.service_content()?.session_manager.clone();
        let (username, password) = self.credentials.clone().ok_or_else(|| {
            VSphereSoapError::Internal("No credentials to log in with.".to_string())
        })?;

        self.session_cookie = None;
        let body = format!(
            "{}<userName>{}</userName><password>{}</password>",
            moref_xml("_this", &session_manager),
            escape_xml(&username),
            escape_xml(&password)
        );
        self.call_once("Login", &body, "/sdk", VIM_NAMESPACE)
            .await?;

        if self.session_cookie.is_none() {
            return Err(VSphereSoapError::NotVSphere(
                "vSphere accepted the login but set no session cookie.".to_string(),
            ));
        }
        Ok(())
    }

    /// Calls `Logout` and clears the local session cookie.
    pub async fn logout(&mut self) -> Result<(), VSphereSoapError> {
        let Some(session_manager) = self
            .service_content
            .as_ref()
            .map(|c| c.session_manager.clone())
        else {
            return Ok(());
        };
        if self.session_cookie.is_none() {
            return Ok(());
        }
        let body = moref_xml("_this", &session_manager);
        let res = self
            .call_opts("Logout", &body, false, false, "/sdk", VIM_NAMESPACE)
            .await;
        self.session_cookie = None;
        res.map(|_| ())
    }

    /// Calls `CreateContainerView` recursively under `container` for `types`.
    pub async fn create_container_view(
        &mut self,
        container: &MoRef,
        types: &[&str],
    ) -> Result<MoRef, VSphereSoapError> {
        let view_manager = self.service_content()?.view_manager.clone();
        let mut body = moref_xml("_this", &view_manager);
        body.push_str(&moref_xml("container", container));
        for t in types {
            body.push_str("<type>");
            body.push_str(&escape_xml(t));
            body.push_str("</type>");
        }
        body.push_str("<recursive>true</recursive>");

        let resp = self.call("CreateContainerView", &body).await?;
        read_moref(resp.child("returnval")).ok_or_else(|| {
            VSphereSoapError::NotVSphere("CreateContainerView returned no view.".to_string())
        })
    }

    /// Calls `DestroyView`.
    pub async fn destroy_view(&mut self, view: &MoRef) -> Result<(), VSphereSoapError> {
        let body = moref_xml("_this", view);
        let _ = self.call("DestroyView", &body).await?;
        Ok(())
    }

    /// Retrieves paged properties of all objects of `kind` inside `view`.
    pub async fn retrieve_from_view(
        &mut self,
        view: &MoRef,
        kind: &str,
        paths: &[&str],
        max_objects: usize,
    ) -> Result<Vec<VSphereObject>, VSphereSoapError> {
        let mut spec = String::from("<specSet><propSet><type>");
        spec.push_str(&escape_xml(kind));
        spec.push_str("</type><all>false</all>");
        for path in paths {
            spec.push_str("<pathSet>");
            spec.push_str(&escape_xml(path));
            spec.push_str("</pathSet>");
        }
        spec.push_str("</propSet><objectSet>");
        spec.push_str(&moref_xml("obj", view));
        spec.push_str(
            "<skip>true</skip><selectSet xsi:type=\"TraversalSpec\"><name>traverseEntities</name><type>ContainerView</type><path>view</path><skip>false</skip></selectSet></objectSet></specSet>",
        );
        self.retrieve_paged(&spec, max_objects).await
    }

    /// Retrieves properties directly for a single object `mo_ref`.
    pub async fn retrieve_object(
        &mut self,
        mo_ref: &MoRef,
        kind: &str,
        paths: &[&str],
    ) -> Result<Option<VSphereObject>, VSphereSoapError> {
        let objects = self
            .retrieve_objects(std::slice::from_ref(mo_ref), kind, paths)
            .await?;
        Ok(objects.into_iter().next())
    }

    /// Retrieves properties of the objects `mo_refs`, all in one call. `kind` may be a type they
    /// share, such as `ManagedEntity`.
    pub async fn retrieve_objects(
        &mut self,
        mo_refs: &[MoRef],
        kind: &str,
        paths: &[&str],
    ) -> Result<Vec<VSphereObject>, VSphereSoapError> {
        if mo_refs.is_empty() {
            return Ok(Vec::new());
        }
        let mut spec = String::from("<specSet><propSet><type>");
        spec.push_str(&escape_xml(kind));
        spec.push_str("</type><all>false</all>");
        for path in paths {
            spec.push_str("<pathSet>");
            spec.push_str(&escape_xml(path));
            spec.push_str("</pathSet>");
        }
        spec.push_str("</propSet>");
        for mo_ref in mo_refs {
            spec.push_str("<objectSet>");
            spec.push_str(&moref_xml("obj", mo_ref));
            spec.push_str("<skip>false</skip></objectSet>");
        }
        spec.push_str("</specSet>");
        self.retrieve_paged(&spec, mo_refs.len()).await
    }

    /// Reads and caches `PerformanceManager.perfCounter`.
    pub async fn get_perf_counters(&mut self) -> Result<Vec<PerfCounterInfo>, VSphereSoapError> {
        if let Some(ref cached) = self.perf_counters {
            return Ok(cached.clone());
        }
        let Some(perf_manager) = self.service_content()?.perf_manager.clone() else {
            self.perf_counters = Some(Vec::new());
            return Ok(Vec::new());
        };
        let manager = self
            .retrieve_object(&perf_manager, "PerformanceManager", &["perfCounter"])
            .await?;
        let mut counters = Vec::new();
        if let Some(list) = manager
            .as_ref()
            .and_then(|m| m.properties.get("perfCounter"))
        {
            for info in &list.children {
                let Some(key) = info
                    .child_text("key")
                    .and_then(|s| s.trim().parse::<i64>().ok())
                else {
                    continue;
                };
                let Some(group) = info
                    .path(&["groupInfo", "key"])
                    .map(|e| e.text.trim())
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(name) = info
                    .path(&["nameInfo", "key"])
                    .map(|e| e.text.trim())
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(rollup) = info
                    .child_text("rollupType")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let unit = info
                    .path(&["unitInfo", "key"])
                    .map(|e| e.text.trim())
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                counters.push(PerfCounterInfo {
                    key,
                    name: format!("{group}.{name}.{rollup}"),
                    unit,
                });
            }
        }
        self.perf_counters = Some(counters.clone());
        Ok(counters)
    }

    /// Calls `QueryPerf` for a batch of entity performance queries.
    pub async fn query_perf(
        &mut self,
        queries: &[PerfQuery],
    ) -> Result<Vec<PerfEntityMetric>, VSphereSoapError> {
        let Some(perf_manager) = self.service_content()?.perf_manager.clone() else {
            return Ok(Vec::new());
        };
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        let mut body = moref_xml("_this", &perf_manager);
        for query in queries {
            body.push_str("<querySpec>");
            body.push_str(&moref_xml("entity", &query.entity));
            body.push_str(&format!("<maxSample>{}</maxSample>", query.max_sample));
            for cid in &query.counter_ids {
                body.push_str(&format!(
                    "<metricId><counterId>{cid}</counterId><instance>*</instance></metricId>"
                ));
            }
            body.push_str(&format!(
                "<intervalId>{}</intervalId><format>normal</format></querySpec>",
                query.interval_id
            ));
        }

        let response = self.call("QueryPerf", &body).await?;
        let mut results = Vec::new();
        for entity_metric in response.children_named("returnval") {
            let Some(entity) = read_moref(entity_metric.child("entity")) else {
                continue;
            };
            let sample_info: Vec<PerfSampleInfo> = entity_metric
                .children_named("sampleInfo")
                .map(|sample| PerfSampleInfo {
                    timestamp: sample
                        .child_text("timestamp")
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    interval: sample
                        .child_text("interval")
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .unwrap_or(20),
                })
                .collect();
            let series: Vec<PerfSeries> = entity_metric
                .children_named("value")
                .map(|s| {
                    let counter_id = s
                        .path(&["id", "counterId"])
                        .and_then(|e| e.text.trim().parse::<i64>().ok())
                        .unwrap_or(0);
                    let instance = s
                        .path(&["id", "instance"])
                        .map(|e| e.text.clone())
                        .unwrap_or_default();
                    let values = s
                        .children_named("value")
                        .filter_map(|v| v.text.trim().parse::<i64>().ok())
                        .collect();
                    PerfSeries {
                        counter_id,
                        instance,
                        values,
                    }
                })
                .collect();
            results.push(PerfEntityMetric {
                entity,
                sample_info,
                series,
            });
        }
        Ok(results)
    }

    /// Calls `VsanPerfQueryPerf` on `/vsanHealth` (`urn:vsan`).
    pub async fn query_vsan_perf(
        &mut self,
        cluster: &MoRef,
        entity_ref_id: &str,
        labels: &[&str],
        start_time: &str,
        end_time: &str,
    ) -> Result<Vec<XmlElement>, VSphereSoapError> {
        let mut body = moref_xml(
            "_this",
            &MoRef {
                kind: "VsanPerformanceManager".to_string(),
                value: "vsan-performance-manager".to_string(),
            },
        );
        body.push_str("<querySpecs>");
        body.push_str(&format!(
            "<entityRefId>{}</entityRefId><startTime>{}</startTime><endTime>{}</endTime>",
            escape_xml(entity_ref_id),
            escape_xml(start_time),
            escape_xml(end_time)
        ));
        for label in labels {
            body.push_str(&format!("<labels>{}</labels>", escape_xml(label)));
        }
        body.push_str("</querySpecs>");
        body.push_str(&moref_xml("cluster", cluster));

        let resp = self
            .call_opts(
                "VsanPerfQueryPerf",
                &body,
                true,
                false,
                "/vsanHealth",
                VSAN_NAMESPACE,
            )
            .await?;
        Ok(resp.children_named("returnval").cloned().collect())
    }

    async fn retrieve_paged(
        &mut self,
        spec_set: &str,
        max_objects: usize,
    ) -> Result<Vec<VSphereObject>, VSphereSoapError> {
        let collector = self.service_content()?.property_collector.clone();
        let mut objects = Vec::new();
        let first_body = format!(
            "{}{}<options><maxObjects>{}</maxObjects></options>",
            moref_xml("_this", &collector),
            spec_set,
            max_objects.max(1)
        );
        let mut response = self.call("RetrievePropertiesEx", &first_body).await?;

        for _ in 0..100_000 {
            let Some(result) = response.child("returnval") else {
                break;
            };
            for obj_content in result.children_named("objects") {
                let Some(mo_ref) = read_moref(obj_content.child("obj")) else {
                    continue;
                };
                let mut properties = BTreeMap::new();
                for prop in obj_content.children_named("propSet") {
                    if let (Some(name), Some(val)) = (prop.child_text("name"), prop.child("val")) {
                        properties.insert(name.trim().to_string(), val.clone());
                    }
                }
                let mut missing = BTreeMap::new();
                for miss in obj_content.children_named("missingSet") {
                    let fault = miss.child("fault");
                    let fault_type = fault
                        .and_then(|f| f.child("fault"))
                        .and_then(XmlElement::xsi_type)
                        .or_else(|| fault.and_then(XmlElement::xsi_type))
                        .unwrap_or("Fault");
                    if let Some(path) = miss.child_text("path") {
                        missing.insert(path.trim().to_string(), fault_type.to_string());
                    }
                }
                objects.push(VSphereObject {
                    mo_ref,
                    properties,
                    missing,
                });
            }

            let Some(token) = result
                .child_text("token")
                .map(str::trim)
                .filter(|t| !t.is_empty())
            else {
                break;
            };
            let cont_body = format!(
                "{}<token>{}</token>",
                moref_xml("_this", &collector),
                escape_xml(token)
            );
            response = self
                .call("ContinueRetrievePropertiesEx", &cont_body)
                .await?;
        }

        Ok(objects)
    }

    async fn call(&mut self, method: &str, body_xml: &str) -> Result<XmlElement, VSphereSoapError> {
        self.call_opts(method, body_xml, true, false, "/sdk", VIM_NAMESPACE)
            .await
    }

    async fn call_opts(
        &mut self,
        method: &str,
        body_xml: &str,
        is_authenticated: bool,
        is_login: bool,
        path: &str,
        namespace: &str,
    ) -> Result<XmlElement, VSphereSoapError> {
        match self.call_once(method, body_xml, path, namespace).await {
            Ok(el) => Ok(el),
            Err(VSphereSoapError::Fault { ref fault_type, .. })
                if is_authenticated
                    && !is_login
                    && fault_type == "NotAuthenticated"
                    && self.credentials.is_some() =>
            {
                self.login_with_saved_credentials().await?;
                self.call_once(method, body_xml, path, namespace).await
            }
            Err(err) => Err(err),
        }
    }

    async fn call_once(
        &mut self,
        method: &str,
        body_xml: &str,
        path: &str,
        namespace: &str,
    ) -> Result<XmlElement, VSphereSoapError> {
        let mut headers = BTreeMap::new();
        headers.insert(
            "Content-Type".to_string(),
            r#"text/xml; charset="utf-8""#.to_string(),
        );
        headers.insert(
            "SOAPAction".to_string(),
            format!("\"{namespace}/{}\"", self.vim_version),
        );
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        if let Some(ref cookie) = self.session_cookie {
            headers.insert(
                "Cookie".to_string(),
                format!("{SESSION_COOKIE_NAME}={cookie}"),
            );
        }

        let response: VSphereHttpResponse = self
            .transport
            .send(VSphereHttpRequest {
                method: "POST".to_string(),
                path: path.to_string(),
                headers,
                body: Some(format!(
                    "{SOAP_ENVELOPE_START}<{method} xmlns=\"{namespace}\">{body_xml}</{method}>{SOAP_ENVELOPE_END}"
                )),
            })
            .await?;

        if let Some(set_cookies) = response.headers.get("set-cookie") {
            if let Some(cookie) = read_session_cookie(set_cookies) {
                self.session_cookie = Some(cookie);
            }
        }

        let envelope = parse_xml(&response.body).map_err(|_| {
            VSphereSoapError::NotVSphere(format!(
                "The address answered {method} with HTTP {} and no SOAP envelope: it is not a vSphere API.",
                response.status
            ))
        })?;
        let Some(body) = envelope.child("Body") else {
            return Err(VSphereSoapError::NotVSphere(format!(
                "The address answered {method} with something that is not a SOAP envelope."
            )));
        };
        if envelope.name != "Envelope" {
            return Err(VSphereSoapError::NotVSphere(format!(
                "The address answered {method} with something that is not a SOAP envelope."
            )));
        }
        if let Some(fault) = body.child("Fault") {
            return Err(read_soap_fault(fault));
        }
        let response_tag = format!("{method}Response");
        body.child(&response_tag).cloned().ok_or_else(|| {
            VSphereSoapError::NotVSphere(format!(
                "vSphere answered {method} without a {response_tag}."
            ))
        })
    }
}

/// Parses a SOAP `<Fault>` element into [`VSphereSoapError::Fault`] (`VSphereSoapClient.readFault`).
pub fn read_soap_fault(fault: &XmlElement) -> VSphereSoapError {
    let fault_string = fault
        .child_text("faultstring")
        .unwrap_or_default()
        .trim()
        .to_string();
    let detail_fault = fault.child("detail").and_then(|d| d.children.first());
    let mut fault_type = detail_fault
        .and_then(XmlElement::xsi_type)
        .map(ToString::to_string)
        .or_else(|| {
            detail_fault.map(|d| d.name.strip_suffix("Fault").unwrap_or(&d.name).to_string())
        })
        .unwrap_or_default();
    if fault_type.is_empty() {
        fault_type = if fault_string
            .to_ascii_lowercase()
            .contains("not authenticated")
        {
            "NotAuthenticated".to_string()
        } else {
            "Fault".to_string()
        };
    }
    let object_ref = read_moref(detail_fault.and_then(|d| d.child("obj")));
    VSphereSoapError::Fault {
        fault_type,
        fault_string,
        object_ref,
    }
}
