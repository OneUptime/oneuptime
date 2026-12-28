//! Node's `KubernetesEphemeralVolumeClaims`: the claim a pod's generic ephemeral
//! volume's usage belongs to.
//!
//! The kubelet names a claim's volume after the claim, but a generic ephemeral
//! volume's series arrive without one: Kubernetes makes the claim `<pod>-<volume>` for
//! it. A series that names its claim is taken as it came; a volume a collector types
//! `ephemeral` needs no lookup; a volume left untyped is named only when the cluster
//! holds a claim of that name owned by that pod. The ingest stamps the claim on the
//! resource's metric rows and the claim's disk reading is written to its inventory row.

use crate::inventory::kubernetes::store::pod_owned_volume_claims;
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::pipelines::trim_js;
use crate::ttl_cache::TtlCache;
use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// `k8s.volume.name`.
pub const K8S_VOLUME_NAME_ATTRIBUTE: &str = "k8s.volume.name";
/// `k8s.volume.type`.
pub const K8S_VOLUME_TYPE_ATTRIBUTE: &str = "k8s.volume.type";
/// `k8s.persistentvolumeclaim.name`.
pub const K8S_CLAIM_NAME_ATTRIBUTE: &str = "k8s.persistentvolumeclaim.name";
/// `k8s.pod.name`.
pub const K8S_POD_NAME_ATTRIBUTE: &str = "k8s.pod.name";
/// `k8s.namespace.name`.
pub const K8S_NAMESPACE_ATTRIBUTE: &str = "k8s.namespace.name";
/// The type the kubelet gives a claim's volume.
pub const K8S_CLAIM_VOLUME_TYPE: &str = "persistentVolumeClaim";
/// The type a collector that types a generic ephemeral volume gives it.
pub const K8S_EPHEMERAL_VOLUME_TYPE: &str = "ephemeral";
/// `EPHEMERAL_CLAIMS_CACHE_MS`: how long a cluster's pod-owned claims are kept.
pub const EPHEMERAL_CLAIMS_CACHE: Duration = Duration::from_secs(60);
const CLAIMS_CACHE_MAX_ENTRIES: usize = 5000;

/// What a volume's resource says of it, as the receiver stamps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeIdentity {
    /// `k8s.namespace.name`.
    pub namespace: String,
    /// `k8s.pod.name`.
    pub pod_name: String,
    /// `k8s.volume.name`.
    pub volume_name: String,
    /// `k8s.persistentvolumeclaim.name`.
    pub claim_name: String,
    /// `k8s.volume.type`.
    pub volume_type: String,
}

/// `readString`: the first attribute of that key, its string value trimmed (`""` when
/// it holds anything else).
fn read_string(attributes: &[KeyValue], key: &str) -> String {
    attributes
        .iter()
        .find(|attribute| attribute.key == key)
        .map(|attribute| match &attribute.value {
            AnyValue::String(value) => trim_js(value).to_string(),
            _ => String::new(),
        })
        .unwrap_or_default()
}

/// `readKubernetesVolumeIdentity`: a volume's identity, or `None` for a resource that
/// is no volume.
pub fn read_volume_identity(attributes: &[KeyValue]) -> Option<VolumeIdentity> {
    let volume_name = read_string(attributes, K8S_VOLUME_NAME_ATTRIBUTE);
    if volume_name.is_empty() {
        return None;
    }
    Some(VolumeIdentity {
        namespace: read_string(attributes, K8S_NAMESPACE_ATTRIBUTE),
        pod_name: read_string(attributes, K8S_POD_NAME_ATTRIBUTE),
        volume_name,
        claim_name: read_string(attributes, K8S_CLAIM_NAME_ATTRIBUTE),
        volume_type: read_string(attributes, K8S_VOLUME_TYPE_ATTRIBUTE),
    })
}

/// `getEphemeralVolumeClaimName`: the claim Kubernetes makes for a pod's ephemeral
/// volume.
pub fn ephemeral_volume_claim_name(pod_name: &str, volume_name: &str) -> String {
    format!("{pod_name}-{volume_name}")
}

/// Where a volume's claim name comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimSource {
    /// The series names it.
    Series,
    /// The collector typed the volume ephemeral.
    Type,
    /// Untyped: named only when the cluster holds the pod's claim of that name.
    Lookup,
}

/// `KubernetesVolumeClaimPlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimPlan {
    /// Where the name comes from.
    pub source: ClaimSource,
    /// The claim.
    pub claim_name: String,
}

/// `planKubernetesVolumeClaim`: how a volume's claim is named, or `None` for a volume
/// that belongs to no claim (an `emptyDir`, a `configMap`, ...).
pub fn plan_volume_claim(identity: Option<&VolumeIdentity>) -> Option<ClaimPlan> {
    let identity = identity?;
    let typed_ephemeral = identity.volume_type == K8S_EPHEMERAL_VOLUME_TYPE;

    if !identity.claim_name.is_empty() {
        // A claim named on a volume a collector types ephemeral, or types not.
        if typed_ephemeral || identity.volume_type.is_empty() {
            return Some(ClaimPlan {
                source: ClaimSource::Series,
                claim_name: identity.claim_name.clone(),
            });
        }
        return None;
    }

    // The claim's name and where it lives come from the pod.
    if identity.namespace.is_empty() || identity.pod_name.is_empty() {
        return None;
    }
    let claim_name = ephemeral_volume_claim_name(&identity.pod_name, &identity.volume_name);
    if typed_ephemeral {
        return Some(ClaimPlan {
            source: ClaimSource::Type,
            claim_name,
        });
    }
    if identity.volume_type.is_empty() {
        return Some(ClaimPlan {
            source: ClaimSource::Lookup,
            claim_name,
        });
    }
    None
}

/// `getPodOwnedClaimKey`: a pod-owned claim's key.
pub fn pod_owned_claim_key(namespace: &str, claim_name: &str, pod_name: &str) -> String {
    format!("{namespace}\u{0}{claim_name}\u{0}{pod_name}")
}

/// `nameEphemeralVolumeClaim`: the claim to stamp on the resource, given the cluster's
/// pod-owned claims (needed only for an untyped volume).
pub fn volume_claim_to_stamp(
    attributes: &[KeyValue],
    pod_owned_claims: Option<&HashSet<String>>,
) -> Option<String> {
    let identity = read_volume_identity(attributes)?;
    let plan = plan_volume_claim(Some(&identity))?;
    if plan.source == ClaimSource::Lookup
        && !pod_owned_claims.is_some_and(|claims| {
            claims.contains(&pod_owned_claim_key(
                &identity.namespace,
                &plan.claim_name,
                &identity.pod_name,
            ))
        })
    {
        return None;
    }
    Some(plan.claim_name)
}

static CLAIMS_BY_CLUSTER: LazyLock<Mutex<TtlCache<Arc<HashSet<String>>>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(CLAIMS_CACHE_MAX_ENTRIES)));

/// `getPodOwnedClaims`: a cluster's pod-owned claims, read at most once a minute. A
/// failed read is logged and kept as none, so the cluster asks again in a minute.
async fn pod_owned_claims(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
) -> Arc<HashSet<String>> {
    let cache_key = format!("{project_id}:{cluster_id}");
    if let Some(cached) = CLAIMS_BY_CLUSTER.lock().get(&cache_key, Instant::now()) {
        return cached;
    }
    let claims: HashSet<String> = match pod_owned_volume_claims(pool, project_id, cluster_id).await
    {
        Ok(rows) => rows
            .iter()
            .map(|(namespace, name, pod)| pod_owned_claim_key(namespace, name, pod))
            .collect(),
        Err(err) => {
            tracing::warn!(
                cluster_id,
                error = %err,
                "Could not read the pod-owned claims of a Kubernetes cluster; its ephemeral volumes go unnamed for a minute"
            );
            HashSet::new()
        }
    };
    let claims = Arc::new(claims);
    CLAIMS_BY_CLUSTER.lock().set(
        &cache_key,
        Arc::clone(&claims),
        EPHEMERAL_CLAIMS_CACHE,
        Instant::now(),
    );
    claims
}

/// `KubernetesEphemeralVolumeClaims.nameClaim`: the claim a cluster's volume resource
/// belongs to, to stamp on its rows, or `None` to leave them as they came.
pub async fn name_volume_claim(
    pool: Option<&PgPool>,
    project_id: &str,
    cluster_id: &str,
    attributes: &[KeyValue],
) -> Option<String> {
    let plan = plan_volume_claim(read_volume_identity(attributes).as_ref())?;
    if plan.source != ClaimSource::Lookup {
        return volume_claim_to_stamp(attributes, None);
    }
    let claims = pod_owned_claims(pool?, project_id, cluster_id).await;
    if claims.is_empty() {
        return None;
    }
    volume_claim_to_stamp(attributes, Some(&claims))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attributes(pairs: &[(&str, &str)]) -> Vec<KeyValue> {
        pairs
            .iter()
            .map(|(key, value)| KeyValue {
                key: (*key).to_string(),
                value: AnyValue::String((*value).to_string()),
            })
            .collect()
    }

    fn identity(claim: &str, volume_type: &str) -> VolumeIdentity {
        VolumeIdentity {
            namespace: "shop".into(),
            pod_name: "web-0".into(),
            volume_name: "scratch".into(),
            claim_name: claim.into(),
            volume_type: volume_type.into(),
        }
    }

    #[test]
    fn reads_a_volume_from_its_resource() {
        let read = read_volume_identity(&attributes(&[
            ("k8s.volume.name", " scratch "),
            ("k8s.namespace.name", "shop"),
            ("k8s.pod.name", "web-0"),
        ]));
        assert_eq!(read, Some(identity("", "")));
        // A resource without a volume name is no volume's.
        assert_eq!(
            read_volume_identity(&attributes(&[("k8s.pod.name", "web-0")])),
            None
        );
        // A value that is not a string reads as none.
        let mut odd = attributes(&[("k8s.volume.name", "scratch")]);
        odd.push(KeyValue {
            key: "k8s.pod.name".into(),
            value: AnyValue::Int(3),
        });
        assert_eq!(
            read_volume_identity(&odd).map(|i| i.pod_name),
            Some(String::new())
        );
    }

    #[test]
    fn plans_each_kind_of_volume_as_node_did() {
        let series = plan_volume_claim(Some(&identity("data-web-0", "")));
        assert_eq!(
            series,
            Some(ClaimPlan {
                source: ClaimSource::Series,
                claim_name: "data-web-0".into()
            })
        );
        assert_eq!(
            plan_volume_claim(Some(&identity("data-web-0", "ephemeral"))).map(|p| p.source),
            Some(ClaimSource::Series)
        );
        // A claim the kubelet typed persistentVolumeClaim is named already.
        assert_eq!(
            plan_volume_claim(Some(&identity("data-web-0", "persistentVolumeClaim"))),
            None
        );
        assert_eq!(
            plan_volume_claim(Some(&identity("", "ephemeral"))),
            Some(ClaimPlan {
                source: ClaimSource::Type,
                claim_name: "web-0-scratch".into()
            })
        );
        assert_eq!(
            plan_volume_claim(Some(&identity("", ""))).map(|p| p.source),
            Some(ClaimSource::Lookup)
        );
        assert_eq!(plan_volume_claim(Some(&identity("", "emptyDir"))), None);
        let mut no_pod = identity("", "ephemeral");
        no_pod.pod_name = String::new();
        assert_eq!(plan_volume_claim(Some(&no_pod)), None);
        assert_eq!(plan_volume_claim(None), None);
    }

    #[test]
    fn names_an_untyped_volume_only_after_a_claim_its_pod_owns() {
        let untyped = attributes(&[
            ("k8s.volume.name", "scratch"),
            ("k8s.namespace.name", "shop"),
            ("k8s.pod.name", "web-0"),
        ]);
        assert_eq!(volume_claim_to_stamp(&untyped, None), None);
        let mut claims = HashSet::new();
        claims.insert(pod_owned_claim_key("shop", "web-0-scratch", "web-1"));
        assert_eq!(volume_claim_to_stamp(&untyped, Some(&claims)), None);
        claims.insert(pod_owned_claim_key("shop", "web-0-scratch", "web-0"));
        assert_eq!(
            volume_claim_to_stamp(&untyped, Some(&claims)).as_deref(),
            Some("web-0-scratch")
        );
        let typed = attributes(&[
            ("k8s.volume.name", "scratch"),
            ("k8s.volume.type", "ephemeral"),
            ("k8s.namespace.name", "shop"),
            ("k8s.pod.name", "web-0"),
        ]);
        assert_eq!(
            volume_claim_to_stamp(&typed, None).as_deref(),
            Some("web-0-scratch")
        );
    }
}
