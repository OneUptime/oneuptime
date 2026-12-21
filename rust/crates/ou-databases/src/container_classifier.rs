//! "Is this pod / container a database, and which one?" - the pure classifier behind Kubernetes,
//! Docker and Podman database auto-detection (Node's
//! `Common/Types/DatabaseServer/DatabaseContainerClassifier.ts`).
//!
//! Evidence, strongest first:
//!   1. operator / Helm chart LABELS on a Kubernetes pod (CloudNativePG, Zalando, Crunchy,
//!      Percona, the Oracle MySQL operator, ECK, Altinity, cass-operator, the Vitess operator,
//!      Bitnami-style `app.kubernetes.io/name`) - they also name the logical cluster, its role and
//!      its Services;
//!   2. the container IMAGE, matched on the normalized repository or its basename EXACTLY (never
//!      a substring: `acme/redis-cache-warmer` is not Redis). Normalization drops the registry,
//!      `library/`, the tag and the digest, folds republishing organisations into the original
//!      (`bitnamilegacy/`, `bitnamisecure/` → `bitnami/`) and reads Red Hat Software Collections
//!      names (`rhel9/postgresql-16` → `postgresql`, 16).
//!
//! What it refuses, on purpose: exporters, operators, admin UIs, poolers and proxies, backup tools
//! (they run DB images or talk to one but are not one); batch pods (Job / CronJob owners -
//! `pg_dump` runs the postgres image); finished pods; client, debug and Sentinel runs of a
//! database image (`psql`, `redis-cli`, `sleep infinity`, an interactive shell, `redis-sentinel` -
//! only on positive evidence, see [`crate::container_command`]); an owner-less pod that declares
//! no port (`kubectl run --rm -it psql --image=postgres`); Docker containers started by
//! Testcontainers, `docker compose run` or the kubelet; and an application pod that merely has a
//! database SIDECAR (pod-level telemetry would show the whole app on the database's page).
//!
//! It NEVER reads environment variables: pod specs in the inventory keep direct env values
//! verbatim, passwords included. Only container name, image, declared ports and what a
//! container's command line runs are read.
//!
//! The inputs are read as Node read its loosely typed objects: a pod and a container are JSON,
//! each field taken only when it has the type Node checked for.

use crate::catalog::DATABASE_SYSTEMS;
use crate::container_command::is_non_server_command;
use crate::system::{default_port, describe, family_of, is_same_family, more_specific};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// What a container image is (`ImageClassification`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageClassification {
    /// A known database engine.
    Database {
        /// Its engine.
        system: &'static str,
    },
    /// Something that must not count as one, and why.
    Excluded {
        /// `exporter`, `operator`, `admin-ui`, `pooler`, `backup`, `companion`.
        reason: &'static str,
    },
    /// A mesh proxy, log shipper or agent that sits next to anything.
    InfrastructureSidecar,
    /// Anything else.
    Unknown,
}

impl ImageClassification {
    /// As Node writes it.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Database { system } => json!({ "kind": "database", "system": system }),
            Self::Excluded { reason } => json!({ "kind": "excluded", "reason": reason }),
            Self::InfrastructureSidecar => json!({ "kind": "infrastructure-sidecar" }),
            Self::Unknown => json!({ "kind": "unknown" }),
        }
    }
}

// ---- images --------------------------------------------------------------------------------

/// Same matching rule as a descriptor's image repositories: an entry without "/" is an exact
/// basename, an entry with one is an exact path (or a path suffix at a "/" boundary, for registry
/// mirrors).
const EXCLUDED_IMAGE_GROUPS: &[(&str, &[&str])] = &[
    (
        "exporter",
        &[
            "postgres-exporter",
            "postgres_exporter",
            "redis_exporter",
            "mysqld-exporter",
            "mongodb_exporter",
            "elasticsearch-exporter",
            "memcached-exporter",
        ],
    ),
    (
        "operator",
        &[
            "cloudnative-pg/cloudnative-pg",
            "zalando/postgres-operator",
            "acid/postgres-operator",
            "crunchydata/postgres-operator",
            "mongodb/mongodb-kubernetes",
            "eck/eck-operator",
        ],
    ),
    (
        "admin-ui",
        &[
            "dpage/pgadmin4",
            "pgadmin4",
            "phpmyadmin",
            "adminer",
            "mongo-express",
            "redisinsight",
            "redis-commander",
            "kibana",
            "opensearch-dashboards",
            "cerebro",
        ],
    ),
    (
        "pooler",
        &[
            "pgbouncer",
            "crunchydata/crunchy-pgbouncer",
            "pgpool",
            "pgpool2",
            "pgcat",
            "odyssey",
            "supavisor",
            "proxysql",
            "proxysql2",
            "haproxy",
            "mysql-router",
            "twemproxy",
            "gce-proxy",
            "cloud-sql-proxy",
        ],
    ),
    (
        "backup",
        &[
            "pgbackrest",
            "crunchydata/crunchy-pgbackrest",
            "barman",
            "wal-g",
            "kubectl",
            "percona-xtrabackup",
            "percona-backup-mongodb",
            "mydumper",
            "postgres-backup-local",
            "postgres-backup-s3",
            "mysql-backup",
            "db-backup",
        ],
    ),
    // Part of a database deployment, but not the database process itself.
    (
        "companion",
        &[
            "redis-sentinel",
            "mongodb-agent",
            "mongodb-agent-ubi",
            "k8ssandra/system-logger",
        ],
    ),
];

/// Basename suffixes that are never a database, whatever comes before them.
const EXCLUDED_BASENAME_SUFFIXES: &[(&str, &str)] = &[
    ("exporter", "-exporter"),
    ("exporter", "_exporter"),
    ("operator", "-operator"),
];

/// Mesh proxies, log shippers, VPN / tunnel and monitoring agents that sit next to anything.
const INFRASTRUCTURE_SIDECAR_REPOSITORIES: &[&str] = &[
    "proxyv2",
    "linkerd/proxy",
    "linkerd2-proxy",
    "envoy",
    "envoyproxy/envoy",
    "aws-appmesh-envoy",
    "hashicorp/vault",
    "hashicorp/consul-dataplane",
    "fluent-bit",
    "fluentd",
    "filebeat",
    "promtail",
    "opentelemetry-collector",
    "opentelemetry-collector-contrib",
    "opentelemetry-collector-k8s",
    "splunk-otel-collector",
    "busybox",
    "cadvisor",
    "datadog/agent",
    "datadoghq/agent",
    "grafana/agent",
    "grafana/alloy",
    "timberio/vector",
    "vectordotdev/vector",
    "jaeger-agent",
    "pmm-client",
    "aws-xray-daemon",
    "daprd",
    "kuma-dp",
    "tailscale/tailscale",
    "cloudflare/cloudflared",
    "bitnami/os-shell",
    "pause",
];

/// Organisations that republish another organisation's images unchanged.
const IMAGE_ORGANIZATION_ALIASES: &[(&str, &str)] =
    &[("bitnamilegacy", "bitnami"), ("bitnamisecure", "bitnami")];

/// An image reference, read (`SplitImageReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SplitImageReference {
    repository: String,
    tag: Option<String>,
    /// Engine version carried by a Software Collections image NAME.
    name_version: Option<String>,
}

/// `/^[a-z0-9._/-]+$/`.
fn is_image_repository(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._/-".contains(&byte)
        })
}

/// `/^(?:sha256:)?[0-9a-f]{12,64}$/`: a bare image id names no repository.
fn is_bare_image_id(text: &str) -> bool {
    let hex = text.strip_prefix("sha256:").unwrap_or(text);
    (12..=64).contains(&hex.len())
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `/^(?:rhel\d*|rhscl|sclorg|centos\d*|fedora)$/`.
fn is_software_collection_namespace(segment: &str) -> bool {
    let digits_after = |prefix: &str| {
        segment
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
    };
    digits_after("rhel")
        || digits_after("centos")
        || ["rhscl", "sclorg", "fedora"].contains(&segment)
}

/// `/^(?:rhel\d+|el\d+|centos\d+|c\d+s|ubi\d+|fedora)$/`.
fn is_software_collection_platform(part: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let digits_after = |prefix: &str| part.strip_prefix(prefix).is_some_and(digits);
    digits_after("rhel")
        || digits_after("el")
        || digits_after("centos")
        || digits_after("ubi")
        || part
            .strip_prefix('c')
            .and_then(|rest| rest.strip_suffix('s'))
            .is_some_and(digits)
        || part == "fedora"
}

/// `rhel9/postgresql-16` → (`postgresql`, `16`); none for any basename that is not
/// `<engine>-<1-4 digits>[-<platform>]` (`parseSoftwareCollectionBasename`).
fn parse_software_collection_basename(basename: &str) -> Option<(String, String)> {
    let mut parts: Vec<&str> = basename.split('-').collect();
    if parts.len() > 2
        && parts
            .last()
            .is_some_and(|last| is_software_collection_platform(last))
    {
        parts.pop();
    }
    let [engine, digits] = parts.as_slice() else {
        return None;
    };
    // `/^[a-z][a-z0-9]*$/` and `/^\d{1,4}$/`.
    let is_engine = engine
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase())
        && engine
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    let is_version =
        (1..=4).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit());
    (is_engine && is_version).then(|| (engine.to_string(), digits.to_string()))
}

/// Software Collections spell versions without the dot: `postgresql-96` is 9.6 but
/// `postgresql-16` is 16, `mysql-80` is 8.0, `mariadb-105` 10.5 and `mariadb-1011` 10.11
/// (`formatSoftwareCollectionVersion`).
fn format_software_collection_version(engine: &str, digits: &str) -> String {
    if engine == "postgresql" {
        return if digits.len() == 2 && digits.starts_with('9') {
            format!("9.{}", &digits[1..])
        } else {
            digits.to_string()
        };
    }
    match digits.len() {
        2 => format!("{}.{}", &digits[..1], &digits[1..]),
        3 | 4 => format!("{}.{}", &digits[..2], &digits[2..]),
        _ => digits.to_string(),
    }
}

fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `/-ubi\d*$/` removed.
fn without_ubi_suffix(basename: &str) -> &str {
    let digits = basename
        .bytes()
        .rev()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let head = &basename[..basename.len() - digits];
    head.strip_suffix("-ubi").unwrap_or(basename)
}

fn split_image_reference(image: Option<&str>) -> Option<SplitImageReference> {
    let mut value = js_trim(image?).to_lowercase();
    if value.is_empty() || is_bare_image_id(&value) {
        return None;
    }
    if let Some(at) = value.find('@') {
        value.truncate(at);
    }
    let mut tag: Option<String> = None;
    let last_slash = value.rfind('/');
    if let Some(colon) = value.rfind(':') {
        if last_slash.is_none_or(|slash| colon > slash) {
            let text = value[colon + 1..].to_string();
            tag = (!text.is_empty()).then_some(text);
            value.truncate(colon);
        }
    }
    let mut segments: Vec<String> = value
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect();
    // Registry host: the first segment when it has a "." or ":" or is localhost.
    if segments.len() > 1 {
        let first = &segments[0];
        if first.contains('.') || first.contains(':') || first == "localhost" {
            segments.remove(0);
        }
    }
    if segments.len() > 1 && segments[0] == "library" {
        segments.remove(0);
    }
    // Republishing organisations → the original (never the basename itself).
    let organizations = segments.len().saturating_sub(1);
    for segment in segments.iter_mut().take(organizations) {
        if let Some((_, original)) = IMAGE_ORGANIZATION_ALIASES
            .iter()
            .find(|(alias, _)| alias == segment)
        {
            *segment = (*original).to_string();
        }
    }
    let mut name_version: Option<String> = None;
    if let Some(last) = segments.len().checked_sub(1) {
        let mut basename = segments[last].clone();
        let without_ubi = without_ubi_suffix(&basename).to_string();
        if !without_ubi.is_empty() && without_ubi != basename {
            basename = without_ubi;
        }
        if last >= 1 && is_software_collection_namespace(&segments[last - 1]) {
            if let Some((engine, digits)) = parse_software_collection_basename(&basename) {
                name_version = Some(format_software_collection_version(&engine, &digits));
                basename = engine;
            }
        }
        segments[last] = basename;
    }
    let repository = segments.join("/");
    if !is_image_repository(&repository) {
        return None;
    }
    Some(SplitImageReference {
        repository,
        tag,
        name_version,
    })
}

fn basename_of(repository: &str) -> &str {
    repository
        .rsplit_once('/')
        .map_or(repository, |(_, name)| name)
}

fn repository_matches(repository: &str, entry: &str) -> bool {
    if entry.contains('/') {
        repository == entry || repository.ends_with(&format!("/{entry}"))
    } else {
        basename_of(repository) == entry
    }
}

fn matches_any(repository: &str, entries: &[&str]) -> bool {
    entries
        .iter()
        .any(|entry| repository_matches(repository, entry))
}

/// `normalizeImageRepository`: the image's repository path without registry host, `library/`,
/// tag or digest, lowercased (`docker.io/library/postgres:16` → `postgres`). Republished images
/// read as the original, a Red Hat Software Collections name loses its version and platform, and
/// a UBI rebuild its `-ubi` suffix. None for an empty value or a bare image id.
pub fn normalize_image_repository(image: Option<&str>) -> Option<String> {
    split_image_reference(image).map(|split| split.repository)
}

/// `/^spilo-(\d+)$/`.
fn spilo_version(basename: &str) -> Option<&str> {
    let digits = basename.strip_prefix("spilo-")?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then_some(digits)
}

/// `/(?:^|-)ppg(\d+(?:\.\d+)?)(?:-|$)/`: a Percona tag's PostgreSQL version.
fn percona_postgresql_version(tag: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut from = 0;
    while let Some(found) = tag[from..].find("ppg") {
        let start = from + found;
        from = start + 1;
        if start > 0 && bytes[start - 1] != b'-' {
            continue;
        }
        let mut end = start + 3;
        let digits = |at: usize| {
            bytes[at..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count()
        };
        let whole = digits(end);
        if whole == 0 {
            continue;
        }
        end += whole;
        // `(?:\.\d+)?`, taken when it can be, then backed off when what follows does not fit.
        let mut candidates = vec![end];
        if bytes.get(end) == Some(&b'.') {
            let fraction = digits(end + 1);
            if fraction > 0 {
                candidates.insert(0, end + 1 + fraction);
            }
        }
        for candidate in candidates {
            if candidate == bytes.len() || bytes[candidate] == b'-' {
                return Some(tag[start + 3..candidate].to_string());
            }
        }
    }
    None
}

/// `/^v?(\d+(?:\.\d+){0,2})/`: the version a tag starts with.
fn tag_version(tag: &str) -> Option<String> {
    let text = tag.strip_prefix('v').unwrap_or(tag);
    let bytes = text.as_bytes();
    let digits = |at: usize| {
        bytes[at..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let mut end = digits(0);
    if end == 0 {
        return None;
    }
    for _ in 0..2 {
        if bytes.get(end) != Some(&b'.') {
            break;
        }
        let more = digits(end + 1);
        if more == 0 {
            break;
        }
        end += 1 + more;
    }
    Some(text[..end].to_string())
}

/// `parseImageVersion`: the leading `major[.minor[.patch]]` of the tag (`16.2-alpine` → `16.2`),
/// the Postgres major of a Spilo image (`spilo-16` → `16`) or of a Percona `…-ppg16-postgres`
/// tag, and the version in a Software Collections name (`rhel9/mysql-80` → `8.0`; its tag is the
/// image build, never read). None for `latest`, a digest-only reference or a tag that does not
/// start with a number.
pub fn parse_image_version(image: Option<&str>) -> Option<String> {
    let split = split_image_reference(image)?;
    if split.name_version.is_some() {
        return split.name_version;
    }
    if let Some(version) = spilo_version(basename_of(&split.repository)) {
        return Some(version.to_string());
    }
    let tag = split.tag?;
    percona_postgresql_version(&tag).or_else(|| tag_version(&tag))
}

/// `/^spilo(?:-\d+)?$/`: Zalando's Spilo images, whose name carries a version.
fn is_spilo(basename: &str) -> bool {
    basename == "spilo" || spilo_version(basename).is_some()
}

/// `classifyImage`: what a container image is.
pub fn classify_image(image: Option<&str>) -> ImageClassification {
    let Some(repository) = normalize_image_repository(image) else {
        return ImageClassification::Unknown;
    };
    for (reason, repositories) in EXCLUDED_IMAGE_GROUPS {
        if matches_any(&repository, repositories) {
            return ImageClassification::Excluded { reason };
        }
    }
    let basename = basename_of(&repository);
    for (reason, suffix) in EXCLUDED_BASENAME_SUFFIXES {
        if basename.ends_with(suffix) {
            return ImageClassification::Excluded { reason };
        }
    }
    if matches_any(&repository, INFRASTRUCTURE_SIDECAR_REPOSITORIES) {
        return ImageClassification::InfrastructureSidecar;
    }
    for descriptor in DATABASE_SYSTEMS {
        if matches_any(&repository, descriptor.image_repositories) {
            return ImageClassification::Database {
                system: descriptor.system,
            };
        }
    }
    if is_spilo(basename) {
        return ImageClassification::Database {
            system: "postgresql",
        };
    }
    ImageClassification::Unknown
}

// ---- Kubernetes pods ----------------------------------------------------------------------

/// A container of a pod, as the rules read it (`ContainerView`).
#[derive(Debug, Clone)]
struct ContainerView {
    name: String,
    image: Option<String>,
    ports: Vec<u16>,
    non_server: bool,
    classification: ImageClassification,
}

/// A database a pod runs (`KubernetesDatabaseCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubernetesDatabaseCandidate {
    /// Its engine.
    pub system: String,
    /// The pod's namespace.
    pub namespace: String,
    /// `Cluster` for an operator's or a chart's, else the pod's owner's kind.
    pub workload_kind: String,
    /// Its name.
    pub workload_name: String,
    /// The workload that owns the pod, whatever identity the database got.
    pub owner_kind: Option<String>,
    /// Its name.
    pub owner_name: Option<String>,
    /// The pod.
    pub pod_name: String,
    /// The container taken for the database.
    pub container_name: String,
    /// Its image.
    pub image: Option<String>,
    /// Its version, from the image.
    pub version: Option<String>,
    /// The ports it declares.
    pub ports: Vec<u16>,
    /// The operator that runs it.
    pub operator: Option<String>,
    /// Its role in its cluster.
    pub role: Option<&'static str>,
    /// The Services it is reached by.
    pub service_names: Vec<String>,
    /// The headless Service of its StatefulSet.
    pub headless_service_name: Option<String>,
    /// What told it apart.
    pub evidence: Vec<String>,
}

impl KubernetesDatabaseCandidate {
    /// As Node writes it.
    pub fn to_json(&self) -> Value {
        json!({
            "system": self.system,
            "namespace": self.namespace,
            "workloadKind": self.workload_kind,
            "workloadName": self.workload_name,
            "ownerKind": self.owner_kind,
            "ownerName": self.owner_name,
            "podName": self.pod_name,
            "containerName": self.container_name,
            "image": self.image,
            "version": self.version,
            "ports": self.ports,
            "operator": self.operator,
            "role": self.role,
            "serviceNames": self.service_names,
            "headlessServiceName": self.headless_service_name,
            "evidence": self.evidence,
        })
    }
}

/// One database workload of a cluster (`KubernetesDatabaseGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubernetesDatabaseGroup {
    /// Its engine.
    pub system: String,
    /// Its namespace.
    pub namespace: String,
    /// Its workload's kind.
    pub workload_kind: String,
    /// Its workload's name.
    pub workload_name: String,
    /// Its member pods, sorted.
    pub pod_names: Vec<String>,
    /// The image of its representative member.
    pub image: Option<String>,
    /// That member's version.
    pub version: Option<String>,
    /// Every port its members declare, sorted.
    pub ports: Vec<u16>,
    /// The operator that runs it.
    pub operator: Option<String>,
    /// The Services it is reached by.
    pub service_names: Vec<String>,
    /// The first headless Service of its members.
    pub headless_service_name: Option<String>,
    /// Each member with the headless Service it resolves under.
    pub pod_service_names: Vec<(String, String)>,
    /// The workloads owning its members (kind, name), sorted.
    pub owner_workloads: Vec<(String, String)>,
}

impl KubernetesDatabaseGroup {
    /// As Node writes it.
    pub fn to_json(&self) -> Value {
        json!({
            "system": self.system,
            "namespace": self.namespace,
            "workloadKind": self.workload_kind,
            "workloadName": self.workload_name,
            "podNames": self.pod_names,
            "image": self.image,
            "version": self.version,
            "ports": self.ports,
            "operator": self.operator,
            "serviceNames": self.service_names,
            "headlessServiceName": self.headless_service_name,
            "podServiceNames": self.pod_service_names.iter().map(|(pod, service)| {
                json!({ "podName": pod, "serviceName": service })
            }).collect::<Vec<Value>>(),
            "ownerWorkloads": self.owner_workloads.iter().map(|(kind, name)| {
                json!({ "kind": kind, "name": name })
            }).collect::<Vec<Value>>(),
        })
    }
}

/// A connection-pooler pod of an operator cluster: not a member, but the Service it backs is one
/// more name clients reach the cluster by (`KubernetesPoolerService`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubernetesPoolerService {
    /// The engine it pools.
    pub system: String,
    /// Its namespace.
    pub namespace: String,
    /// The cluster it pools.
    pub cluster_name: String,
    /// Its Service.
    pub service_name: String,
}

impl KubernetesPoolerService {
    /// As Node writes it.
    pub fn to_json(&self) -> Value {
        json!({
            "system": self.system,
            "namespace": self.namespace,
            "clusterName": self.cluster_name,
            "serviceName": self.service_name,
        })
    }
}

/// `app.kubernetes.io/component` values of pods that carry a database's cluster/chart labels but
/// are not a database member.
const NON_MEMBER_COMPONENTS: &[&str] = &[
    "pgpool",
    "pgbouncer",
    "proxysql",
    "haproxy",
    "mongos",
    "metrics",
    "exporter",
    "router",
    "mysqlrouter",
    "orc",
    "orchestrator",
    "backup",
    "pmm",
];

/// Exclusion reasons that make a pod a non-member on their own.
const NON_MEMBER_IMAGE_REASONS: &[&str] = &["pooler", "exporter", "admin-ui", "backup"];

/// Owner kinds whose name conventionally is also a Service's name.
const SERVICE_NAMED_OWNER_KINDS: &[&str] = &["StatefulSet", "Deployment", "DaemonSet"];

/// False for a container whose image is never the database process itself
/// (`couldBeDatabaseProcess`).
fn could_be_database_process(container: &ContainerView) -> bool {
    match container.classification {
        ImageClassification::InfrastructureSidecar => false,
        ImageClassification::Excluded { reason } => {
            !(NON_MEMBER_IMAGE_REASONS.contains(&reason) || reason == "companion")
        }
        _ => true,
    }
}

/// `labelValue`: a label's text, trimmed; a number's or a boolean's as JavaScript writes it.
fn label_value(labels: &Map<String, Value>, key: &str) -> Option<String> {
    match labels.get(key)? {
        Value::String(text) => {
            let trimmed = js_trim(text);
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(js_number_text(number)),
        _ => None,
    }
}

/// `String(number)`.
fn js_number_text(number: &serde_json::Number) -> String {
    if let Some(whole) = number.as_i64() {
        return whole.to_string();
    }
    if let Some(whole) = number.as_u64() {
        return whole.to_string();
    }
    match number.as_f64() {
        Some(float) if float.fract() == 0.0 && float.abs() < 1e21 => format!("{float:.0}"),
        Some(float) => float.to_string(),
        None => number.to_string(),
    }
}

fn has_label(labels: &Map<String, Value>, key: &str) -> bool {
    labels.contains_key(key)
}

/// `roleFrom`.
fn role_from(value: Option<&str>) -> Option<&'static str> {
    let normalized = js_trim(value?).to_lowercase();
    if ["primary", "master"].contains(&normalized.as_str()) {
        return Some("primary");
    }
    if [
        "replica",
        "replicas",
        "read",
        "secondary",
        "slave",
        "standby",
    ]
    .contains(&normalized.as_str())
    {
        return Some("replica");
    }
    None
}

/// `CHART_SYSTEM_BY_NAME`: a chart's name, lowercased, to the engine it installs (the later
/// engine of two that share a chart).
fn chart_system(chart: &str) -> Option<&'static str> {
    static CHARTS: OnceLock<BTreeMap<String, &'static str>> = OnceLock::new();
    CHARTS
        .get_or_init(|| {
            let mut charts = BTreeMap::new();
            for descriptor in DATABASE_SYSTEMS {
                for chart in descriptor.kubernetes_chart_names {
                    charts.insert(chart.to_lowercase(), descriptor.system);
                }
            }
            charts
        })
        .get(chart)
        .copied()
}

/// `PERCONA_SYSTEM_BY_NAME`.
fn percona_system(name: &str) -> Option<&'static str> {
    match name {
        "percona-xtradb-cluster" | "percona-server" => Some("mysql"),
        "percona-server-mongodb" => Some("mongodb"),
        _ => None,
    }
}

/// `DATABASE_OPERATOR_LABEL_KEYS`: label keys whose presence makes an operator rule look at a
/// pod - with [`database_workload_name_label_values`], the whole trigger surface of the label
/// rules, so a store can pre-select the pods worth classifying.
pub const DATABASE_OPERATOR_LABEL_KEYS: &[&str] = &[
    "cnpg.io/cluster",
    "cluster-name",
    "postgres-operator.crunchydata.com/cluster",
    "mysql.oracle.com/cluster",
    "elasticsearch.k8s.elastic.co/cluster-name",
    "clickhouse.altinity.com/chi",
    "cassandra.datastax.com/cluster",
    "planetscale.com/cluster",
];

/// `DATABASE_WORKLOAD_NAME_LABEL_VALUES`: the lowercase `app.kubernetes.io/name` values a chart /
/// Percona rule matches, sorted.
pub fn database_workload_name_label_values() -> &'static [String] {
    static VALUES: OnceLock<Vec<String>> = OnceLock::new();
    VALUES.get_or_init(|| {
        let mut values: BTreeSet<String> = BTreeSet::new();
        for descriptor in DATABASE_SYSTEMS {
            for chart in descriptor.kubernetes_chart_names {
                values.insert(chart.to_lowercase());
            }
        }
        for name in [
            "percona-xtradb-cluster",
            "percona-server",
            "percona-server-mongodb",
        ] {
            values.insert(name.to_string());
        }
        values.into_iter().collect()
    })
}

/// `hasDatabaseWorkloadLabels`: whether a pod's labels could make an operator / chart rule match.
pub fn has_database_workload_labels(labels: &Value) -> bool {
    let Some(labels) = labels.as_object() else {
        return false;
    };
    if DATABASE_OPERATOR_LABEL_KEYS
        .iter()
        .any(|key| has_label(labels, key))
    {
        return true;
    }
    label_value(labels, "app.kubernetes.io/name").is_some_and(|name| {
        database_workload_name_label_values()
            .iter()
            .any(|value| *value == name.to_lowercase())
    })
}

/// What an operator / chart rule says of a pod (`OperatorMatch`).
#[derive(Debug, Clone)]
struct OperatorMatch {
    operator: Option<&'static str>,
    system: &'static str,
    /// None → name the workload after the pod's owner instead.
    cluster_name: Option<String>,
    role: Option<&'static str>,
    service_names: Vec<String>,
    evidence: String,
}

/// A rule's answer: a match, "skip" (a non-member of a database cluster), or not this operator.
enum Rule {
    Match(OperatorMatch),
    Skip,
    NotThis,
}

/// CloudNativePG.
fn cloudnative_pg(labels: &Map<String, Value>) -> Rule {
    let Some(cluster) = label_value(labels, "cnpg.io/cluster") else {
        return Rule::NotThis;
    };
    let pod_role = label_value(labels, "cnpg.io/podRole");
    if pod_role.is_some_and(|role| role.to_lowercase() != "instance")
        || label_value(labels, "cnpg.io/poolerName").is_some()
    {
        return Rule::Skip;
    }
    let role = label_value(labels, "cnpg.io/instanceRole").or_else(|| label_value(labels, "role"));
    Rule::Match(OperatorMatch {
        operator: Some("cloudnative-pg"),
        system: "postgresql",
        role: role_from(role.as_deref()),
        service_names: vec![
            format!("{cluster}-rw"),
            format!("{cluster}-ro"),
            format!("{cluster}-r"),
        ],
        evidence: format!("label:cnpg.io/cluster={cluster}"),
        cluster_name: Some(cluster),
    })
}

/// Zalando postgres-operator (Spilo).
fn zalando(labels: &Map<String, Value>) -> Rule {
    let application = label_value(labels, "application");
    let cluster = label_value(labels, "cluster-name");
    let (Some(application), Some(cluster)) = (application, cluster) else {
        return Rule::NotThis;
    };
    if application.to_lowercase() != "spilo" {
        return Rule::NotThis;
    }
    Rule::Match(OperatorMatch {
        operator: Some("zalando"),
        system: "postgresql",
        role: role_from(label_value(labels, "spilo-role").as_deref()),
        service_names: vec![
            cluster.clone(),
            format!("{cluster}-repl"),
            format!("{cluster}-pooler"),
            format!("{cluster}-pooler-repl"),
        ],
        evidence: format!("label:cluster-name={cluster}"),
        cluster_name: Some(cluster),
    })
}

/// Crunchy Data PGO v5 (also Percona's PostgreSQL operator v2, a fork).
fn crunchy(labels: &Map<String, Value>) -> Rule {
    let Some(cluster) = label_value(labels, "postgres-operator.crunchydata.com/cluster") else {
        return Rule::NotThis;
    };
    let role = label_value(labels, "postgres-operator.crunchydata.com/role");
    if role
        .as_deref()
        .is_some_and(|role| ["pgbouncer", "pgadmin"].contains(&role.to_lowercase().as_str()))
        || has_label(
            labels,
            "postgres-operator.crunchydata.com/pgbackrest-dedicated",
        )
        || has_label(labels, "postgres-operator.crunchydata.com/pgadmin")
    {
        return Rule::Skip;
    }
    Rule::Match(OperatorMatch {
        operator: Some("crunchy"),
        system: "postgresql",
        role: role_from(role.as_deref()),
        service_names: vec![
            format!("{cluster}-primary"),
            format!("{cluster}-replicas"),
            format!("{cluster}-ha"),
            format!("{cluster}-pgbouncer"),
        ],
        evidence: format!("label:postgres-operator.crunchydata.com/cluster={cluster}"),
        cluster_name: Some(cluster),
    })
}

/// Percona XtraDB Cluster / Server for MySQL / Server for MongoDB operators.
fn percona(labels: &Map<String, Value>) -> Rule {
    let managed_by = label_value(labels, "app.kubernetes.io/managed-by");
    let name = label_value(labels, "app.kubernetes.io/name");
    let instance = label_value(labels, "app.kubernetes.io/instance");
    let (Some(managed_by), Some(name), Some(instance)) = (managed_by, name, instance) else {
        return Rule::NotThis;
    };
    if !managed_by.to_lowercase().starts_with("percona-") {
        return Rule::NotThis;
    }
    let normalized = name.to_lowercase();
    let Some(system) = percona_system(&normalized) else {
        return Rule::NotThis;
    };
    let mut service_names: Vec<String> = Vec::new();
    if normalized == "percona-xtradb-cluster" {
        service_names.extend([
            format!("{instance}-pxc"),
            format!("{instance}-haproxy"),
            format!("{instance}-haproxy-replicas"),
            format!("{instance}-proxysql"),
        ]);
    } else if normalized == "percona-server" {
        service_names.extend([
            format!("{instance}-mysql"),
            format!("{instance}-mysql-primary"),
            format!("{instance}-haproxy"),
            format!("{instance}-router"),
        ]);
    } else {
        if let Some(replica_set) = label_value(labels, "app.kubernetes.io/replset") {
            service_names.push(format!("{instance}-{replica_set}"));
        }
        service_names.push(format!("{instance}-mongos"));
    }
    Rule::Match(OperatorMatch {
        operator: Some("percona"),
        system,
        role: None,
        service_names,
        evidence: format!("label:app.kubernetes.io/name={name}"),
        cluster_name: Some(instance),
    })
}

/// Oracle MySQL Operator (InnoDB Cluster).
fn mysql_operator(labels: &Map<String, Value>) -> Rule {
    let Some(cluster) = label_value(labels, "mysql.oracle.com/cluster") else {
        return Rule::NotThis;
    };
    if label_value(labels, "component")
        .is_some_and(|component| NON_MEMBER_COMPONENTS.contains(&component.to_lowercase().as_str()))
    {
        return Rule::Skip;
    }
    Rule::Match(OperatorMatch {
        operator: Some("mysql-operator"),
        system: "mysql",
        role: role_from(label_value(labels, "mysql.oracle.com/cluster-role").as_deref()),
        service_names: vec![format!("{cluster}-instances")],
        evidence: format!("label:mysql.oracle.com/cluster={cluster}"),
        cluster_name: Some(cluster),
    })
}

/// Elastic Cloud on Kubernetes.
fn eck(labels: &Map<String, Value>) -> Rule {
    let kind = label_value(labels, "common.k8s.elastic.co/type");
    let cluster = label_value(labels, "elasticsearch.k8s.elastic.co/cluster-name");
    let (Some(kind), Some(cluster)) = (kind, cluster) else {
        return Rule::NotThis;
    };
    if kind.to_lowercase() != "elasticsearch" {
        return Rule::NotThis;
    }
    Rule::Match(OperatorMatch {
        operator: Some("eck"),
        system: "elasticsearch",
        role: None,
        service_names: vec![format!("{cluster}-es-http")],
        evidence: format!("label:elasticsearch.k8s.elastic.co/cluster-name={cluster}"),
        cluster_name: Some(cluster),
    })
}

/// Altinity ClickHouse operator.
fn altinity(labels: &Map<String, Value>) -> Rule {
    let Some(installation) = label_value(labels, "clickhouse.altinity.com/chi") else {
        return Rule::NotThis;
    };
    Rule::Match(OperatorMatch {
        operator: Some("altinity"),
        system: "clickhouse",
        role: None,
        service_names: vec![format!("clickhouse-{installation}")],
        evidence: format!("label:clickhouse.altinity.com/chi={installation}"),
        cluster_name: Some(installation),
    })
}

/// K8ssandra cass-operator.
fn cass_operator(labels: &Map<String, Value>) -> Rule {
    let Some(cluster) = label_value(labels, "cassandra.datastax.com/cluster") else {
        return Rule::NotThis;
    };
    let service_names = match label_value(labels, "cassandra.datastax.com/datacenter") {
        Some(datacenter) => vec![
            format!("{cluster}-{datacenter}-service"),
            format!("{cluster}-{datacenter}-all-pods-service"),
        ],
        None => Vec::new(),
    };
    Rule::Match(OperatorMatch {
        operator: Some("cass-operator"),
        system: "cassandra",
        role: None,
        service_names,
        evidence: format!("label:cassandra.datastax.com/cluster={cluster}"),
        cluster_name: Some(cluster),
    })
}

/// The Vitess operator (PlanetScale): only vtgate, speaking MySQL, is what clients connect to.
fn vitess(labels: &Map<String, Value>) -> Rule {
    let Some(cluster) = label_value(labels, "planetscale.com/cluster") else {
        return Rule::NotThis;
    };
    let is_vtgate = label_value(labels, "planetscale.com/component")
        .is_some_and(|component| component.to_lowercase() == "vtgate");
    if !is_vtgate {
        return Rule::Skip;
    }
    Rule::Match(OperatorMatch {
        operator: Some("vitess-operator"),
        system: "vitess",
        role: None,
        service_names: Vec::new(),
        evidence: format!("label:planetscale.com/cluster={cluster}"),
        cluster_name: Some(cluster),
    })
}

/// Bitnami and most other Helm charts (`app.kubernetes.io/name`).
fn helm_chart(labels: &Map<String, Value>) -> Rule {
    let Some(chart_name) = label_value(labels, "app.kubernetes.io/name") else {
        return Rule::NotThis;
    };
    let chart = chart_name.to_lowercase();
    let Some(system) = chart_system(&chart) else {
        return Rule::NotThis;
    };
    let instance = label_value(labels, "app.kubernetes.io/instance");
    let component = label_value(labels, "app.kubernetes.io/component");
    // Helm's conventional fullname: the release name when it already contains the chart name,
    // else `${release}-${chart}`.
    let full_name = instance.map(|instance| {
        if instance.to_lowercase().contains(&chart) {
            instance
        } else {
            format!("{instance}-{chart}")
        }
    });
    let mut service_names: Vec<String> = Vec::new();
    if let Some(full_name) = &full_name {
        service_names.push(format!("{full_name}-headless"));
        service_names.push(format!("{full_name}-hl"));
        if let Some(component) = &component {
            let component = component.to_lowercase();
            service_names.push(format!("{full_name}-{component}"));
            if component == "replica" {
                service_names.push(format!("{full_name}-replicas"));
            }
        }
    }
    let is_helm = label_value(labels, "app.kubernetes.io/managed-by")
        .is_some_and(|managed_by| managed_by.to_lowercase() == "helm");
    Rule::Match(OperatorMatch {
        operator: is_helm.then_some("helm"),
        system,
        role: role_from(component.as_deref()),
        service_names,
        evidence: format!("label:app.kubernetes.io/name={chart_name}"),
        cluster_name: full_name,
    })
}

/// What one operator's rule makes of a pod's labels.
type OperatorRule = fn(&Map<String, Value>) -> Rule;

/// `OPERATOR_RULES`, most specific first.
const OPERATOR_RULES: [OperatorRule; 10] = [
    cloudnative_pg,
    zalando,
    crunchy,
    percona,
    mysql_operator,
    eck,
    altinity,
    cass_operator,
    vitess,
    helm_chart,
];

/// `readPorts`: the declared ports, each once, in order.
fn read_ports(declared: Option<&Value>) -> Vec<u16> {
    let mut ports: Vec<u16> = Vec::new();
    for entry in declared.and_then(Value::as_array).into_iter().flatten() {
        let Some(port) = entry
            .as_object()
            .and_then(|entry| entry.get("containerPort"))
        else {
            continue;
        };
        // `Number.isInteger(port) && port >= 1 && port <= 65535`.
        let port = port
            .as_f64()
            .filter(|port| port.fract() == 0.0 && (1.0..=65535.0).contains(port));
        if let Some(port) = port.and_then(|port| u16::try_from(port as i64).ok()) {
            if !ports.contains(&port) {
                ports.push(port);
            }
        }
    }
    ports
}

/// `readContainers`: name, image, declared ports and what command/args run - never `env`.
fn read_containers(pod: &Value) -> Vec<ContainerView> {
    let containers = pod
        .get("spec")
        .filter(|spec| spec.is_object())
        .and_then(|spec| spec.get("containers"))
        .and_then(Value::as_array);
    let mut views = Vec::new();
    let no_fields = Map::new();
    for container in containers.into_iter().flatten() {
        // An array is an object to JavaScript too: a container with none of the fields read.
        let fields = match container {
            Value::Object(fields) => fields,
            Value::Array(_) => &no_fields,
            _ => continue,
        };
        let name = fields
            .get("name")
            .and_then(Value::as_str)
            .map(|name| js_trim(name).to_string())
            .unwrap_or_default();
        let image = fields
            .get("image")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|image| !image.is_empty())
            .map(str::to_string);
        views.push(ContainerView {
            name,
            ports: read_ports(fields.get("ports")),
            non_server: is_non_server_command(fields.get("command"), fields.get("args")),
            classification: classify_image(image.as_deref()),
            image,
        });
    }
    views
}

/// `readOwners`: each owner with a kind and a name, trimmed.
fn read_owners(pod: &Value) -> Vec<(String, String)> {
    let items = pod
        .get("ownerReferences")
        .filter(|owners| owners.is_object())
        .and_then(|owners| owners.get("items"))
        .and_then(Value::as_array);
    let mut owners = Vec::new();
    for item in items.into_iter().flatten() {
        let text = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        if let (Some(kind), Some(name)) = (text("kind"), text("name")) {
            owners.push((kind, name));
        }
    }
    owners
}

/// `resolveOwnerWorkload`: the workload a pod's owner names (a Deployment after its ReplicaSet's
/// pod-template-hash is stripped), else the pod itself.
fn resolve_owner_workload(
    pod_name: &str,
    owner: Option<&(String, String)>,
    labels: &Map<String, Value>,
) -> (String, String) {
    let Some((kind, name)) = owner else {
        return ("Pod".to_string(), pod_name.to_string());
    };
    match kind.to_lowercase().as_str() {
        "statefulset" => ("StatefulSet".to_string(), name.clone()),
        "daemonset" => ("DaemonSet".to_string(), name.clone()),
        "replicaset" => {
            let hash = label_value(labels, "pod-template-hash");
            let suffix = hash
                .as_ref()
                .map(|hash| format!("-{hash}"))
                .unwrap_or_default();
            if hash.is_some() && name.ends_with(&suffix) && name.len() > suffix.len() {
                return (
                    "Deployment".to_string(),
                    name[..name.len() - suffix.len()].to_string(),
                );
            }
            ("ReplicaSet".to_string(), name.clone())
        }
        _ => (kind.clone(), name.clone()),
    }
}

/// `uniqueNonEmpty`: each text once, trimmed, in order.
fn unique_non_empty<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for value in values {
        let trimmed = js_trim(value);
        if !trimmed.is_empty() && !result.iter().any(|known| known == trimmed) {
            result.push(trimmed.to_string());
        }
    }
    result
}

/// `toleratesUnknownNeighbour`: a StatefulSet whose database container declares its engine's
/// default port keeps one unrecognised neighbour.
fn tolerates_unknown_neighbour(
    owner_kind: Option<&str>,
    database_container: &ContainerView,
    system: &str,
    unknown_neighbours: usize,
) -> bool {
    if unknown_neighbours != 1 || owner_kind != Some("StatefulSet") {
        return false;
    }
    default_port(system).is_some_and(|port| database_container.ports.contains(&port))
}

/// Whether a pod's phase says it finished.
fn is_finished(pod: &Value) -> bool {
    pod.get("phase")
        .and_then(Value::as_str)
        .is_some_and(|phase| {
            ["succeeded", "failed"].contains(&js_trim(phase).to_lowercase().as_str())
        })
}

fn text_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|text| js_trim(text).to_string())
        .unwrap_or_default()
}

/// `classifyKubernetesPod`: the database a Kubernetes pod runs, or none. Operator / chart labels
/// are consulted first (they name the cluster: workloadKind "Cluster"); otherwise the first
/// container whose image is a database, provided no other container is an unrecognised
/// application (one unknown neighbour is tolerated in a StatefulSet whose database container
/// declares the engine's default port). Batch pods, finished pods, client / debug runs,
/// owner-less pods declaring no port and non-member pods of a database cluster are none.
/// `stateful_set_service_names`: a StatefulSet's name → its `spec.serviceName`.
pub fn classify_kubernetes_pod(
    pod: &Value,
    stateful_set_service_names: Option<&Map<String, Value>>,
) -> Option<KubernetesDatabaseCandidate> {
    if !pod.is_object() {
        return None;
    }
    let pod_name = text_field(pod, "name");
    let namespace = text_field(pod, "namespaceKey");
    if pod_name.is_empty() || is_finished(pod) {
        return None;
    }
    let owners = read_owners(pod);
    if owners
        .iter()
        .any(|(kind, _)| ["job", "cronjob"].contains(&kind.to_lowercase().as_str()))
    {
        return None;
    }
    let owner = owners.first();
    let empty = Map::new();
    let labels = pod
        .get("labels")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let containers = read_containers(pod);
    let headless_service_name = owner
        .filter(|(kind, _)| kind.to_lowercase() == "statefulset")
        .and_then(|(_, name)| stateful_set_service_names?.get(name))
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|service| !service.is_empty())
        .map(str::to_string);
    let (owner_workload_kind, owner_workload_name) =
        resolve_owner_workload(&pod_name, owner, labels);
    let owner_kind = owner.map(|_| owner_workload_kind.clone());
    let owner_name = owner.map(|_| owner_workload_name.clone());

    // 1. Operator / chart labels.
    for rule in OPERATOR_RULES {
        let matched = match rule(labels) {
            Rule::NotThis => continue,
            Rule::Skip => return None,
            Rule::Match(matched) => matched,
        };
        let component = label_value(labels, "app.kubernetes.io/component");
        if component.is_some_and(|component| {
            NON_MEMBER_COMPONENTS.contains(&component.to_lowercase().as_str())
        }) {
            return None;
        }
        // A pod that only runs poolers / exporters / admin UIs / backup tools is not a member.
        let only_non_members = !containers.is_empty()
            && containers.iter().all(|container| {
                matches!(container.classification, ImageClassification::Excluded { reason }
                    if NON_MEMBER_IMAGE_REASONS.contains(&reason))
            });
        if only_non_members {
            return None;
        }
        // With no running container left that could be the server, it is not a member.
        let servers: Vec<&ContainerView> = containers
            .iter()
            .filter(|container| !container.non_server && could_be_database_process(container))
            .collect();
        if !containers.is_empty() && servers.is_empty() {
            return None;
        }
        let database_container = servers
            .iter()
            .find(|container| {
                matches!(container.classification, ImageClassification::Database { system }
                    if system == matched.system)
            })
            .or_else(|| {
                servers.iter().find(|container| {
                    matches!(
                        container.classification,
                        ImageClassification::Database { .. }
                    )
                })
            })
            .or_else(|| {
                servers
                    .iter()
                    .find(|container| container.classification == ImageClassification::Unknown)
            })
            .or_else(|| servers.first())
            .copied();
        let workload_kind = if matched.cluster_name.is_some() {
            "Cluster".to_string()
        } else {
            owner_workload_kind.clone()
        };
        let workload_name = matched
            .cluster_name
            .clone()
            .unwrap_or_else(|| owner_workload_name.clone());
        let mut evidence = vec![matched.evidence.clone()];
        if let Some(image) = database_container.and_then(|container| container.image.as_ref()) {
            evidence.push(format!("image:{image}"));
        }
        let owner_service = owner_kind
            .as_deref()
            .filter(|kind| SERVICE_NAMED_OWNER_KINDS.contains(kind))
            .and(owner_name.as_deref())
            .unwrap_or_default();
        let mut names: Vec<&str> = vec![workload_name.as_str()];
        names.extend(matched.service_names.iter().map(String::as_str));
        names.push(owner_service);
        names.push(headless_service_name.as_deref().unwrap_or_default());
        let image = database_container.and_then(|container| container.image.clone());
        return Some(KubernetesDatabaseCandidate {
            system: matched.system.to_string(),
            namespace,
            service_names: unique_non_empty(names),
            workload_kind,
            workload_name,
            owner_kind,
            owner_name,
            pod_name,
            container_name: database_container
                .map(|container| container.name.clone())
                .unwrap_or_default(),
            version: parse_image_version(image.as_deref()),
            image,
            ports: database_container
                .map(|container| container.ports.clone())
                .unwrap_or_default(),
            operator: matched.operator.map(str::to_string),
            role: matched.role,
            headless_service_name,
            evidence,
        });
    }

    // 2. Container images: the first database container that runs a server.
    let database_container = containers.iter().find(|container| {
        matches!(
            container.classification,
            ImageClassification::Database { .. }
        ) && !container.non_server
    })?;
    let ImageClassification::Database { system } = database_container.classification else {
        return None;
    };
    let unknown_neighbours = containers
        .iter()
        .filter(|container| {
            !std::ptr::eq(*container, database_container)
                && container.classification == ImageClassification::Unknown
        })
        .count();
    if unknown_neighbours > 0
        && !tolerates_unknown_neighbour(
            owner_kind.as_deref(),
            database_container,
            system,
            unknown_neighbours,
        )
    {
        return None;
    }
    // An owner-less pod is what `kubectl run` makes - usually a one-off client session in a
    // database image. A server run that way declares its port.
    if owner.is_none() && database_container.ports.is_empty() {
        return None;
    }
    let image = database_container.image.clone();
    Some(KubernetesDatabaseCandidate {
        system: system.to_string(),
        namespace,
        service_names: unique_non_empty([
            owner_workload_name.as_str(),
            headless_service_name.as_deref().unwrap_or_default(),
        ]),
        workload_kind: owner_workload_kind,
        workload_name: owner_workload_name,
        owner_kind,
        owner_name,
        pod_name,
        container_name: database_container.name.clone(),
        version: parse_image_version(image.as_deref()),
        evidence: vec![format!("image:{}", image.as_deref().unwrap_or("null"))],
        image,
        ports: database_container.ports.clone(),
        operator: None,
        role: None,
        headless_service_name,
    })
}

/// `classifyKubernetesPoolerPod`: the Service a CloudNativePG pooler pod backs (the Pooler's
/// name); none for any other pod.
pub fn classify_kubernetes_pooler_pod(pod: &Value) -> Option<KubernetesPoolerService> {
    if !pod.is_object() || is_finished(pod) {
        return None;
    }
    let empty = Map::new();
    let labels = pod
        .get("labels")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let cluster = label_value(labels, "cnpg.io/cluster")?;
    let pooler = label_value(labels, "cnpg.io/poolerName")?;
    Some(KubernetesPoolerService {
        system: "postgresql".to_string(),
        namespace: text_field(pod, "namespaceKey"),
        cluster_name: cluster,
        service_name: pooler,
    })
}

/// `pickMostSpecificDatabaseSystem`: the engine of a database whose members report several
/// engines of one family - the most specific of them, folded most-reported first, then by name.
/// None when no engine is given.
pub fn pick_most_specific_database_system<'a>(
    systems: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for system in systems {
        if !system.is_empty() {
            *counts.entry(system).or_default() += 1;
        }
    }
    let mut ordered: Vec<(&str, usize)> = counts.into_iter().collect();
    // BTreeMap order is the name's byte order, which is JavaScript's for these names; a stable
    // sort by count keeps it among equals.
    ordered.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let mut result: Option<String> = None;
    for (system, _) in ordered {
        result = more_specific(result.as_deref().unwrap_or_default(), system);
    }
    result
}

/// `groupKubernetesDatabaseCandidates`: per-pod candidates folded into one entry per database
/// workload (engine FAMILY + namespace + workload kind + workload name). Deterministic: groups and
/// pod names are sorted.
pub fn group_kubernetes_database_candidates(
    candidates: &[KubernetesDatabaseCandidate],
) -> Vec<KubernetesDatabaseGroup> {
    let mut keys: Vec<String> = Vec::new();
    let mut by_key: BTreeMap<String, Vec<&KubernetesDatabaseCandidate>> = BTreeMap::new();
    for candidate in candidates {
        if candidate.system.is_empty() || candidate.workload_name.is_empty() {
            continue;
        }
        let family = family_of(&candidate.system).unwrap_or_else(|| candidate.system.clone());
        let key = [
            family.as_str(),
            &candidate.namespace,
            &candidate.workload_kind,
            &candidate.workload_name,
        ]
        .join("\u{0}");
        if !by_key.contains_key(&key) {
            keys.push(key.clone());
        }
        by_key.entry(key).or_default().push(candidate);
    }
    let mut groups: Vec<KubernetesDatabaseGroup> = Vec::new();
    for key in keys {
        let Some(members) = by_key.get(&key) else {
            continue;
        };
        let mut sorted: Vec<&KubernetesDatabaseCandidate> = members.clone();
        sorted.sort_by(|a, b| a.pod_name.cmp(&b.pod_name));
        let Some(first) = sorted.first().copied() else {
            continue;
        };
        let system =
            pick_most_specific_database_system(sorted.iter().map(|member| member.system.as_str()))
                .unwrap_or_else(|| first.system.clone());
        // Image and version describe the engine the group is shown as.
        let running: Vec<&KubernetesDatabaseCandidate> = sorted
            .iter()
            .copied()
            .filter(|member| member.system == system)
            .collect();
        let pool = if running.is_empty() {
            &sorted
        } else {
            &running
        };
        let representative = pool
            .iter()
            .find(|member| member.role == Some("primary"))
            .or_else(|| pool.first())
            .copied()
            .unwrap_or(first);
        let pod_names = unique_non_empty(sorted.iter().map(|member| member.pod_name.as_str()));
        let mut ports: Vec<u16> = Vec::new();
        for member in &sorted {
            for port in &member.ports {
                if !ports.contains(port) {
                    ports.push(*port);
                }
            }
        }
        ports.sort_unstable();
        let service_names = unique_non_empty(
            sorted
                .iter()
                .flat_map(|member| member.service_names.iter().map(String::as_str)),
        );
        let mut pod_service_names: Vec<(String, String)> = Vec::new();
        for member in &sorted {
            if let Some(service) = &member.headless_service_name {
                if !pod_service_names
                    .iter()
                    .any(|(pod, _)| *pod == member.pod_name)
                {
                    pod_service_names.push((member.pod_name.clone(), service.clone()));
                }
            }
        }
        let mut owner_workloads: Vec<(String, String)> = Vec::new();
        for member in &sorted {
            if let (Some(kind), Some(name)) = (&member.owner_kind, &member.owner_name) {
                if !kind.is_empty()
                    && !name.is_empty()
                    && !owner_workloads
                        .iter()
                        .any(|(known_kind, known_name)| known_kind == kind && known_name == name)
                {
                    owner_workloads.push((kind.clone(), name.clone()));
                }
            }
        }
        owner_workloads.sort();
        groups.push(KubernetesDatabaseGroup {
            system,
            namespace: first.namespace.clone(),
            workload_kind: first.workload_kind.clone(),
            workload_name: first.workload_name.clone(),
            pod_names,
            image: representative.image.clone(),
            version: representative.version.clone(),
            ports,
            operator: sorted.iter().find_map(|member| {
                member
                    .operator
                    .clone()
                    .filter(|operator| !operator.is_empty())
            }),
            service_names,
            headless_service_name: sorted.iter().find_map(|member| {
                member
                    .headless_service_name
                    .clone()
                    .filter(|service| !service.is_empty())
            }),
            pod_service_names,
            owner_workloads,
        });
    }
    groups.sort_by(|a, b| {
        a.namespace
            .cmp(&b.namespace)
            .then_with(|| a.workload_kind.cmp(&b.workload_kind))
            .then_with(|| a.workload_name.cmp(&b.workload_name))
            .then_with(|| a.system.cmp(&b.system))
    });
    groups
}

/// `attachPoolerServices`: each pooler's Service added to the operator cluster it pools (same
/// engine family, namespace and cluster name); a pooler whose cluster has no group is dropped.
pub fn attach_pooler_services(
    groups: Vec<KubernetesDatabaseGroup>,
    poolers: &[KubernetesPoolerService],
) -> Vec<KubernetesDatabaseGroup> {
    groups
        .into_iter()
        .map(|mut group| {
            if group.workload_kind != "Cluster" {
                return group;
            }
            let mut extra: Vec<&str> = poolers
                .iter()
                .filter(|pooler| {
                    is_same_family(&pooler.system, &group.system)
                        && pooler.namespace == group.namespace
                        && pooler.cluster_name == group.workload_name
                })
                .map(|pooler| pooler.service_name.as_str())
                .collect();
            extra.sort_unstable();
            if extra.is_empty() {
                return group;
            }
            let names: Vec<String> = group.service_names.clone();
            group.service_names = unique_non_empty(
                names
                    .iter()
                    .map(String::as_str)
                    .chain(extra.iter().copied()),
            );
            group
        })
        .collect()
}

// ---- Docker / Podman containers -----------------------------------------------------------

/// What a Docker / Podman database's workload is (`ContainerWorkloadKind`): the Swarm service or
/// the Compose service its replicas were grouped by, else a container of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContainerWorkloadKind {
    /// A container of its own.
    Container,
    /// A Compose service.
    ComposeService,
    /// A Swarm service.
    SwarmService,
}

impl ContainerWorkloadKind {
    /// As it is stored and read back.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Container => "Container",
            Self::ComposeService => "Compose service",
            Self::SwarmService => "Swarm service",
        }
    }
}

/// The database a container runs (`ContainerDatabaseClassification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerDatabaseClassification {
    /// Its engine.
    pub system: String,
    /// What groups its replicas.
    pub workload_kind: ContainerWorkloadKind,
    /// Its workload's name.
    pub workload_name: String,
    /// The container.
    pub container_name: String,
    /// Its version, from its image.
    pub version: Option<String>,
}

impl ContainerDatabaseClassification {
    /// As Node writes it.
    pub fn to_json(&self) -> Value {
        json!({
            "system": self.system,
            "workloadKind": self.workload_kind.as_str(),
            "workloadName": self.workload_name,
            "containerName": self.container_name,
            "version": self.version,
        })
    }
}

/// The prefix the agents' `docker_stats` adds to every container label it copies onto resource
/// attributes (`CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX`).
pub const CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX: &str = "container.label.";

/// Every container label the classifier reads (`CONTAINER_CLASSIFIER_LABEL_KEYS`).
pub const CONTAINER_CLASSIFIER_LABEL_KEYS: &[&str] = &[
    "com.docker.compose.oneoff",
    "com.docker.compose.project",
    "com.docker.compose.service",
    "com.docker.swarm.service.name",
    "io.kubernetes.pod.name",
    "io.podman.compose.project",
    "io.podman.compose.service",
    "org.testcontainers",
    "org.testcontainers.sessionId",
];

fn container_label_value(labels: &Map<String, Value>, key: &str) -> Option<String> {
    label_value(
        labels,
        &format!("{CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX}{key}"),
    )
    .or_else(|| label_value(labels, key))
}

fn has_container_label(labels: &Map<String, Value>, key: &str) -> bool {
    has_label(
        labels,
        &format!("{CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX}{key}"),
    ) || has_label(labels, key)
}

/// `isEphemeralOrManagedContainer`: Testcontainers runs, `docker compose run` one-offs and
/// kubelet-managed containers.
fn is_ephemeral_or_managed(labels: &Map<String, Value>) -> bool {
    for raw in labels.keys() {
        let key = raw
            .strip_prefix(CONTAINER_LABEL_RESOURCE_ATTRIBUTE_PREFIX)
            .unwrap_or(raw);
        if key == "org.testcontainers" || key.starts_with("org.testcontainers.") {
            return true;
        }
    }
    if container_label_value(labels, "com.docker.compose.oneoff")
        .is_some_and(|one_off| one_off.to_lowercase() == "true")
    {
        return true;
    }
    has_container_label(labels, "io.kubernetes.pod.name")
        || has_container_label(labels, "io.kubernetes.container.name")
}

/// `/^[a-z0-9]{25}$/`: a Swarm task id.
fn is_swarm_task_id(text: &str) -> bool {
    text.len() == 25
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// `swarmServiceFromTaskName`: the Swarm service a task container belongs to, from its name
/// alone (`stack_db.1.<25-char task id>`).
fn swarm_service_from_task_name(container_name: &str) -> Option<String> {
    let parts: Vec<&str> = container_name.split('.').collect();
    if parts.len() < 3 {
        return None;
    }
    let task_id = parts[parts.len() - 1];
    let slot = parts[parts.len() - 2];
    let is_slot = (!slot.is_empty() && slot.bytes().all(|byte| byte.is_ascii_digit()))
        || is_swarm_task_id(slot);
    if !is_swarm_task_id(task_id) || !is_slot {
        return None;
    }
    let service = parts[..parts.len() - 2].join(".");
    (!service.is_empty()).then_some(service)
}

/// `containerWorkload`: its Swarm service, its Compose project + service, else the container's
/// own name exactly as it is.
fn container_workload(
    container_name: &str,
    labels: &Map<String, Value>,
) -> (ContainerWorkloadKind, String) {
    let swarm = container_label_value(labels, "com.docker.swarm.service.name")
        .or_else(|| swarm_service_from_task_name(container_name));
    if let Some(service) = swarm {
        return (ContainerWorkloadKind::SwarmService, service);
    }
    let project = container_label_value(labels, "com.docker.compose.project")
        .or_else(|| container_label_value(labels, "io.podman.compose.project"));
    let service = container_label_value(labels, "com.docker.compose.service")
        .or_else(|| container_label_value(labels, "io.podman.compose.service"));
    if let (Some(project), Some(service)) = (project, service) {
        return (
            ContainerWorkloadKind::ComposeService,
            format!("{project}-{service}"),
        );
    }
    (ContainerWorkloadKind::Container, container_name.to_string())
}

/// `classifyContainer`: the database a Docker / Podman container runs (`name`, `imageName`,
/// `labels` of `container`), or none. Testcontainers runs, `docker compose run` one-offs and
/// kubelet-managed containers are none.
pub fn classify_container(container: &Value) -> Option<ContainerDatabaseClassification> {
    let name = container.get("name").and_then(Value::as_str)?;
    // Docker reports names as "/name" (and occasionally "/a,/b").
    let container_name = js_trim(name.split(',').next().unwrap_or_default())
        .trim_start_matches('/')
        .to_string();
    if container_name.is_empty() {
        return None;
    }
    let empty = Map::new();
    let labels = container
        .get("labels")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    if is_ephemeral_or_managed(labels) {
        return None;
    }
    let image = container.get("imageName").and_then(Value::as_str);
    let ImageClassification::Database { system } = classify_image(image) else {
        return None;
    };
    let (workload_kind, workload_name) = container_workload(&container_name, labels);
    Some(ContainerDatabaseClassification {
        system: describe(system)
            .map_or(system, |known| known.system)
            .to_string(),
        workload_kind,
        workload_name,
        container_name,
        version: parse_image_version(image),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn label_value_and_js_number_text_cover_numeric_and_non_scalar_labels() {
        let mut labels = Map::new();
        labels.insert("int".to_string(), json!(-42));
        labels.insert("u64".to_string(), json!(u64::MAX));
        labels.insert("whole_float".to_string(), json!(12.0));
        labels.insert("frac_float".to_string(), json!(3.5));
        labels.insert("flag".to_string(), json!(true));
        labels.insert("obj".to_string(), json!({"nested": 1}));
        assert_eq!(label_value(&labels, "int").as_deref(), Some("-42"));
        assert_eq!(
            label_value(&labels, "u64").as_deref(),
            Some("18446744073709551615")
        );
        assert_eq!(label_value(&labels, "whole_float").as_deref(), Some("12"));
        assert_eq!(label_value(&labels, "frac_float").as_deref(), Some("3.5"));
        assert_eq!(label_value(&labels, "flag").as_deref(), Some("true"));
        assert_eq!(label_value(&labels, "obj"), None);
    }

    #[test]
    fn group_kubernetes_database_candidates_skips_blank_entries_and_dedups_pod_services() {
        let blank_sys = KubernetesDatabaseCandidate {
            system: String::new(),
            namespace: "prod".to_string(),
            workload_kind: "StatefulSet".to_string(),
            workload_name: "pg".to_string(),
            pod_name: "pg-0".to_string(),
            container_name: "postgres".to_string(),
            image: None,
            version: None,
            operator: None,
            role: None,
            ports: vec![5432],
            service_names: vec![],
            headless_service_name: None,
            owner_kind: None,
            owner_name: None,
            evidence: vec![],
        };
        let valid_a = KubernetesDatabaseCandidate {
            system: "postgresql".to_string(),
            headless_service_name: Some("pg-headless".to_string()),
            ..blank_sys.clone()
        };
        let valid_dup_pod = KubernetesDatabaseCandidate {
            headless_service_name: Some("pg-headless-dup".to_string()),
            ..valid_a.clone()
        };
        let groups = group_kubernetes_database_candidates(&[blank_sys, valid_a, valid_dup_pod]);
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0].pod_service_names,
            vec![("pg-0".to_string(), "pg-headless".to_string())]
        );
    }
}
