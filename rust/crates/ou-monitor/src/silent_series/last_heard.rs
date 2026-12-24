//! When what a series is about was last heard of.
//!
//! A series that a check does not find any more is over, or nobody hears any more how it is. Its
//! labels name the host, cluster, database or other resource that sends it, and OneUptime lists
//! when each of those last sent anything. One that was not heard of in the window of the check is
//! silent, until it reports again, is archived, or is taken to be switched off for good.
//!
//! The time is written every minute, and every five for some: in a short window a resource may
//! look silent for a few minutes after one of its series is over.

use super::EXPECTED_FOR_HOURS;
use crate::criteria_types::monitor_type::IOT_DEVICE;
use crate::evaluation_summary::MonitorEvaluationWindow;
use crate::infra_scoping::AbsenceKind;
use crate::records::name_of_series;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_analytics_api::promql_loki::to_promql_label_name;
use ou_telemetry::canonicalize_entity_value;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// The kinds of resources that a series of any metric monitor can name.
static LISTED: [AbsenceKind; 12] = [
    AbsenceKind::Host,
    AbsenceKind::Database,
    AbsenceKind::KubernetesCluster,
    AbsenceKind::DockerHost,
    AbsenceKind::PodmanHost,
    AbsenceKind::DockerSwarmCluster,
    AbsenceKind::ProxmoxCluster,
    AbsenceKind::OpenStackCloud,
    AbsenceKind::VmwareVCenter,
    AbsenceKind::XcpNgPool,
    AbsenceKind::CephCluster,
    AbsenceKind::StorageArray,
];

/// What a series of an IoT monitor names beside them.
static DEVICE: AbsenceKind = AbsenceKind::IoTDevice {
    fleet_identifier: String::new(),
};

/// The attribute that names a resource, by the label a series has for it: the attribute itself,
/// or what a PromQL expression calls it: `host_name`.
static ATTRIBUTES: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let kinds = LISTED.iter().chain([&DEVICE]);
    let attributes = kinds.flat_map(|kind| kind.keys());
    attributes
        .flat_map(|name| {
            [
                ((*name).to_string(), *name),
                (to_promql_label_name(name), *name),
            ]
        })
        .collect()
});

/// A series that a monitor acts on, that its check did not find and that is about a resource that
/// was not heard of in the window of the check.
#[derive(Debug, Clone)]
pub(crate) struct SilentSeries {
    pub(crate) fingerprint: String,
    pub(crate) labels: Map<String, Value>,
    /// The resource as people know it: "Host: web-03".
    pub(crate) resource: String,
    pub(crate) last_heard_at: DateTime<Utc>,
    /// The criteria whose incident or alert is open for it, and would resolve by itself.
    pub(crate) open_for: HashSet<String>,
}

/// A resource as a label of a series names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct NamedResource {
    attribute: &'static str,
    /// In lower case: two spellings of a name are one resource.
    name: String,
}

impl NamedResource {
    /// Those that the labels of a series name, for a monitor of a type.
    pub(crate) fn all_in(kind_of_monitor: &str, labels: &Map<String, Value>) -> Vec<Self> {
        let named = labels.iter().filter_map(|(label, name)| {
            let attribute = attribute_of(kind_of_monitor, label)?;
            let name = canonicalize_entity_value(name.as_str()?);
            (!name.is_empty()).then_some(Self { attribute, name })
        });
        named.collect()
    }
}

/// The attribute behind a label that names a resource OneUptime lists; `None` for any other label.
/// Only the devices of an IoT fleet are listed.
fn attribute_of(kind_of_monitor: &str, label: &str) -> Option<&'static str> {
    let attribute = ATTRIBUTES.get(label).copied()?;
    let is_listed = kind_of_monitor == IOT_DEVICE || !DEVICE.keys().contains(&attribute);
    is_listed.then_some(attribute)
}

/// The labels of a series that name a resource OneUptime lists.
pub(crate) fn labels_of_resources(
    kind_of_monitor: &str,
    labels: &Map<String, Value>,
) -> Map<String, Value> {
    let of_resources = labels
        .iter()
        .filter(|(label, _)| attribute_of(kind_of_monitor, label).is_some());
    of_resources
        .map(|(label, name)| (label.clone(), name.clone()))
        .collect()
}

/// What OneUptime lists of a resource.
#[derive(Debug, Clone)]
pub(crate) struct Listed {
    /// The resource as people know it: "Host: web-03".
    pub(crate) resource: String,
    pub(crate) is_archived: bool,
    last_heard_at: Option<DateTime<Utc>>,
}

impl Listed {
    /// Adds another of the same name: a host that runs Docker is listed twice.
    fn add(&mut self, other: &Self) {
        self.is_archived |= other.is_archived;
        self.last_heard_at = self.last_heard_at.max(other.last_heard_at);
    }

    /// When it was last heard of, if that was before `window` and within the time for which it is
    /// expected to report again. What was sent before the window begins may arrive in it, so its
    /// first half does not count.
    pub(crate) fn silent_since(&self, window: &MonitorEvaluationWindow) -> Option<DateTime<Utc>> {
        let (start, end) = (window.starts_at, window.ends_at);
        let expected_since = end - ChronoDuration::hours(EXPECTED_FOR_HOURS);
        let middle = start + (end - start) / 2;
        self.last_heard_at
            .filter(|heard| *heard >= expected_since && *heard < middle)
    }
}

/// A row of a resource: what its telemetry calls it, in lower case; what people do; whether it is
/// archived; and when it was last heard of.
type Row = (String, String, bool, Option<DateTime<Utc>>);

/// Where the resources of a project are listed.
#[derive(Debug)]
pub(crate) struct Registry<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) project_id: Uuid,
    /// The fleet that an IoT monitor watches the devices of.
    pub(crate) fleet: Option<&'a str>,
}

impl Registry<'_> {
    /// What is known of `resources`. One that is not listed is not in the answer.
    pub(crate) async fn look_up(
        &self,
        resources: &HashSet<NamedResource>,
    ) -> Result<HashMap<NamedResource, Listed>, sqlx::Error> {
        let mut known: HashMap<NamedResource, Listed> = HashMap::new();
        for kind in LISTED.iter().chain([&DEVICE]) {
            let of_kind = |one: &&NamedResource| kind.keys().contains(&one.attribute);
            let of_kind: Vec<&NamedResource> = resources.iter().filter(of_kind).collect();
            if of_kind.is_empty() {
                continue;
            }
            let names: Vec<&str> = of_kind.iter().map(|one| one.name.as_str()).collect();
            let mut listed: HashMap<String, Listed> = HashMap::new();
            for (name, shown, is_archived, last_heard_at) in self.rows(kind, &names).await? {
                let label = Map::from_iter([(kind.known_by().to_string(), Value::from(shown))]);
                let row = Listed {
                    resource: name_of_series(Some(&label), None),
                    is_archived,
                    last_heard_at,
                };
                listed
                    .entry(name)
                    .and_modify(|listed| listed.add(&row))
                    .or_insert(row);
            }
            for one in of_kind {
                if let Some(listed) = listed.get(&one.name) {
                    known
                        .entry(one.clone())
                        .and_modify(|known| known.add(listed))
                        .or_insert_with(|| listed.clone());
                }
            }
        }
        Ok(known)
    }

    async fn rows(&self, kind: &AbsenceKind, names: &[&str]) -> Result<Vec<Row>, sqlx::Error> {
        let Some([table, name, last_seen]) = kind.registry() else {
            // One whose credential is turned off is not expected any more, like one that is
            // archived.
            return sqlx::query_as(
                r#"SELECT LOWER(TRIM(device."externalId")), device."externalId",
                          fleet."isArchived" OR credential."isEnabled" IS FALSE,
                          device."lastSeenAt"
                   FROM "IoTDevice" device
                   JOIN "IoTFleet" fleet
                     ON fleet."_id" = device."iotFleetId" AND fleet."deletedAt" IS NULL
                   LEFT JOIN "IoTDeviceCredential" credential
                     ON credential."iotFleetId" = device."iotFleetId"
                    AND credential."externalId" = device."externalId"
                    AND credential."deletedAt" IS NULL
                   WHERE device."projectId" = $1
                     AND device."deletedAt" IS NULL
                     AND LOWER(TRIM(device."externalId")) = ANY($2)
                     AND ($3::text IS NULL OR LOWER(TRIM(fleet."name")) = LOWER(TRIM($3)))"#,
            )
            .bind(self.project_id)
            .bind(names)
            .bind(self.fleet)
            .fetch_all(self.pool)
            .await;
        };
        let shown = if kind.has_an_id_for_a_name() {
            "name"
        } else {
            name
        };
        let sql = format!(
            r#"SELECT LOWER(TRIM("{name}"::text)), "{shown}"::text, "isArchived", "{last_seen}"
               FROM "{table}"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND LOWER(TRIM("{name}"::text)) = ANY($2)"#
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(names)
            .fetch_all(self.pool)
            .await
    }
}

impl AbsenceKind {
    /// Whether the telemetry of a resource names it by an id that tells nobody anything.
    const fn has_an_id_for_a_name(&self) -> bool {
        matches!(self, Self::Database | Self::XcpNgPool)
    }

    /// The attribute whose label says of what kind a resource is.
    fn known_by(&self) -> &'static str {
        match self {
            Self::Database => "oneuptime.database.server.name",
            Self::XcpNgPool => "xcp_ng.pool.name",
            _ => self.keys().first().copied().unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::criteria_types::monitor_type::{HOST, METRICS};
    use serde_json::json;

    #[test]
    fn a_label_names_the_resource_that_sends_a_series() {
        let labels = json!({
            "resource.host.name": " Web-03 ",
            "host_name": "web-04",
            "k8s.cluster.name": "Prod",
            "k8s.pod.name": "api-1",
            "device.id": "door-1",
            "mountpoint": "/data",
            "ceph.cluster.name": "",
            "docker.swarm.cluster.name": 7,
        });
        let labels = labels.as_object().cloned().unwrap_or_default();
        let named = |attribute, name: &str| NamedResource {
            attribute,
            name: name.to_string(),
        };
        let listed = [
            named("resource.host.name", "web-03"),
            named("host.name", "web-04"),
            named("k8s.cluster.name", "prod"),
        ];
        for (monitor, expected) in [
            (HOST, listed.to_vec()),
            (METRICS, listed.to_vec()),
            // Any telemetry may have the id of a device. Those of a fleet are listed.
            (
                IOT_DEVICE,
                [&listed[..], &[named("device.id", "door-1")]].concat(),
            ),
        ] {
            let found = NamedResource::all_in(monitor, &labels);
            let found: HashSet<NamedResource> = found.into_iter().collect();
            assert_eq!(found, expected.into_iter().collect(), "{monitor}");
        }
        let kept = labels_of_resources(METRICS, &labels);
        assert!(kept.contains_key("host_name") && !kept.contains_key("mountpoint"));
    }

    #[test]
    fn a_resource_is_silent_until_it_reports_or_is_given_up() {
        let start = DateTime::<Utc>::UNIX_EPOCH + ChronoDuration::days(20_000);
        let window = MonitorEvaluationWindow {
            starts_at: start,
            ends_at: start + ChronoDuration::minutes(10),
            includes_end: None,
        };
        for (heard, is_silent) in [
            (Some(ChronoDuration::minutes(-1)), true),
            // It was sent before the window, and arrived in it.
            (Some(ChronoDuration::minutes(4)), true),
            (Some(ChronoDuration::minutes(6)), false),
            (Some(ChronoDuration::hours(-23)), true),
            (Some(ChronoDuration::hours(-24)), false),
            (None, false),
        ] {
            let last_heard_at = heard.map(|heard| start + heard);
            let listed = Listed {
                resource: "Host: web-03".to_string(),
                is_archived: false,
                last_heard_at,
            };
            let expected = last_heard_at.filter(|_| is_silent);
            assert_eq!(listed.silent_since(&window), expected, "{heard:?}");
        }
    }
}
