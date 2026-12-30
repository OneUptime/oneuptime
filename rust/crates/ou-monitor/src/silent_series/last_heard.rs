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
use sqlx::{PgPool, Row as SqlxRow};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// Attribute naming a Data Observability check on `oneuptime.data.check.value`.
pub(crate) const DATA_CHECK_ID_ATTR: &str = "oneuptime.data.check.id";
/// Attribute naming a Data Observability reconciliation on `oneuptime.data.reconciliation.drifted`.
pub(crate) const DATA_RECONCILIATION_ID_ATTR: &str = "oneuptime.data.reconciliation.id";
/// PromQL-sanitized spellings of the two attributes above.
const DATA_CHECK_ID_PROMQL: &str = "oneuptime_data_check_id";
const DATA_RECONCILIATION_ID_PROMQL: &str = "oneuptime_data_reconciliation_id";
/// `DataCheckType.DbtTest`.
const DBT_TEST_CHECK_TYPE: &str = "dbt Test";
/// `DataCheckRunStatus.Failed` / `DataReconciliationStatus.Failed`.
const FAILED_STATUS: &str = "Failed";
/// `DBT_TEST_ERRORED_STATUS`.
const DBT_ERRORED_STATUS: &str = "Errored";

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

/// A data check or reconciliation that a series or metric monitor watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DataWatchId {
    Check(Uuid),
    Reconciliation(Uuid),
}

/// A data check or reconciliation whose last run could not complete, so silence is not recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CannotRunWatch {
    /// `"Data check"` or `"Data reconciliation"`.
    pub(crate) kind: &'static str,
    /// Human-readable name.
    pub(crate) name: String,
    /// Why it could not run (`lastRunMessage` / `statusMessage`), when known.
    pub(crate) reason: Option<String>,
}

/// Why a series that a check did not find is kept open instead of resolving.
#[derive(Debug, Clone)]
pub(crate) enum SilentReason {
    /// A listed infrastructure resource was not heard of in the window.
    ResourceSilent {
        /// The resource as people know it: "Host: web-03".
        resource: String,
        last_heard_at: DateTime<Utc>,
    },
    /// The data check or reconciliation behind the series could not run on its last run.
    CannotRun(CannotRunWatch),
}

/// A series that a monitor acts on, that its check did not find and that is either about a
/// resource that was not heard of in the window or about a data check/reconciliation that could
/// not run.
#[derive(Debug, Clone)]
pub(crate) struct SilentSeries {
    pub(crate) fingerprint: String,
    pub(crate) labels: Map<String, Value>,
    pub(crate) reason: SilentReason,
    /// The criteria whose incident or alert is open for it, and would resolve by itself.
    pub(crate) open_for: HashSet<String>,
}

/// Extracts the data check or reconciliation named by a series' labels, if any.
pub(crate) fn data_watch_in_labels(labels: &Map<String, Value>) -> Option<DataWatchId> {
    for key in [DATA_CHECK_ID_ATTR, DATA_CHECK_ID_PROMQL] {
        if let Some(id) = labels
            .get(key)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        {
            return Some(DataWatchId::Check(id));
        }
    }
    for key in [DATA_RECONCILIATION_ID_ATTR, DATA_RECONCILIATION_ID_PROMQL] {
        if let Some(id) = labels
            .get(key)
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok())
        {
            return Some(DataWatchId::Reconciliation(id));
        }
    }
    None
}

/// The data checks and/or reconciliations named by every query of a metric monitor step.
/// Returns `None` when the step has no queries or any query watches something else.
pub(crate) fn data_watches_in_step(step: &Map<String, Value>) -> Option<Vec<DataWatchId>> {
    let queries = step
        .get("metricMonitor")
        .and_then(|m| m.pointer("/metricViewConfig/queryConfigs"))
        .and_then(Value::as_array)?;
    if queries.is_empty() {
        return None;
    }
    let mut watches = Vec::with_capacity(queries.len());
    for query in queries {
        let attributes = query
            .pointer("/metricQueryData/filterData/attributes")
            .and_then(Value::as_object)?;
        let watch = data_watch_in_labels(attributes)?;
        if !watches.contains(&watch) {
            watches.push(watch);
        }
    }
    Some(watches)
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

/// The labels of a series that name a resource OneUptime lists, or a data check / reconciliation.
pub(crate) fn labels_of_resources(
    kind_of_monitor: &str,
    labels: &Map<String, Value>,
) -> Map<String, Value> {
    let of_resources = labels.iter().filter(|(label, _)| {
        attribute_of(kind_of_monitor, label).is_some()
            || matches!(
                label.as_str(),
                DATA_CHECK_ID_ATTR
                    | DATA_CHECK_ID_PROMQL
                    | DATA_RECONCILIATION_ID_ATTR
                    | DATA_RECONCILIATION_ID_PROMQL
            )
    });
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

    /// Which of `watches` (data checks and reconciliations of this project) currently stand as
    /// Could Not Run: enabled, not deleted, and their last run failed (or dbt test errored).
    pub(crate) async fn look_up_cannot_run(
        &self,
        watches: &[DataWatchId],
    ) -> Result<HashMap<DataWatchId, CannotRunWatch>, sqlx::Error> {
        let mut check_ids = Vec::new();
        let mut reconciliation_ids = Vec::new();
        for watch in watches {
            match watch {
                DataWatchId::Check(id) if !check_ids.contains(id) => check_ids.push(*id),
                DataWatchId::Reconciliation(id) if !reconciliation_ids.contains(id) => {
                    reconciliation_ids.push(*id);
                }
                _ => {}
            }
        }
        let mut cannot_run = HashMap::new();
        if !check_ids.is_empty() {
            let rows = sqlx::query(
                r#"SELECT "_id", "name", "checkType", "lastRunStatus", "lastRunMessage"
                   FROM "DataCheck"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "isEnabled" IS NOT FALSE
                     AND "_id" = ANY($2)"#,
            )
            .bind(self.project_id)
            .bind(&check_ids)
            .fetch_all(self.pool)
            .await?;
            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let check_type: Option<String> = row.try_get("checkType")?;
                let status: Option<String> = row.try_get("lastRunStatus")?;
                let is_failed = if check_type.as_deref() == Some(DBT_TEST_CHECK_TYPE) {
                    status.as_deref() == Some(DBT_ERRORED_STATUS)
                } else {
                    status.as_deref() == Some(FAILED_STATUS)
                };
                if !is_failed {
                    continue;
                }
                let name = row
                    .try_get::<Option<String>, _>("name")?
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| id.to_string());
                let reason = row
                    .try_get::<Option<String>, _>("lastRunMessage")?
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                cannot_run.insert(
                    DataWatchId::Check(id),
                    CannotRunWatch {
                        kind: "Data check",
                        name,
                        reason,
                    },
                );
            }
        }
        if !reconciliation_ids.is_empty() {
            let rows = sqlx::query(
                r#"SELECT r."_id", r."name", r."status", r."statusMessage",
                          src."isEnabled" AS src_enabled,
                          src."lastRunStatus" AS src_status,
                          src."lastRunMessage" AS src_message,
                          tgt."isEnabled" AS tgt_enabled,
                          tgt."lastRunStatus" AS tgt_status,
                          tgt."lastRunMessage" AS tgt_message
                   FROM "DataReconciliation" r
                   LEFT JOIN "DataCheck" src
                     ON src."_id" = r."sourceDataCheckId" AND src."deletedAt" IS NULL
                   LEFT JOIN "DataCheck" tgt
                     ON tgt."_id" = r."targetDataCheckId" AND tgt."deletedAt" IS NULL
                   WHERE r."projectId" = $1
                     AND r."deletedAt" IS NULL
                     AND r."_id" = ANY($2)"#,
            )
            .bind(self.project_id)
            .bind(&reconciliation_ids)
            .fetch_all(self.pool)
            .await?;
            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let status: Option<String> = row.try_get("status")?;
                let status_message: Option<String> = row.try_get("statusMessage")?;
                let src_enabled: Option<bool> = row.try_get("src_enabled")?;
                let src_status: Option<String> = row.try_get("src_status")?;
                let src_message: Option<String> = row.try_get("src_message")?;
                let tgt_enabled: Option<bool> = row.try_get("tgt_enabled")?;
                let tgt_status: Option<String> = row.try_get("tgt_status")?;
                let tgt_message: Option<String> = row.try_get("tgt_message")?;
                let clean = |text: Option<String>| {
                    text.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
                };
                let failed_reason = if status.as_deref() == Some(FAILED_STATUS) {
                    Some(clean(status_message))
                } else if src_enabled != Some(false) && src_status.as_deref() == Some(FAILED_STATUS)
                {
                    Some(clean(src_message))
                } else if tgt_enabled != Some(false) && tgt_status.as_deref() == Some(FAILED_STATUS)
                {
                    Some(clean(tgt_message))
                } else {
                    None
                };
                let Some(reason) = failed_reason else {
                    continue;
                };
                let name = row
                    .try_get::<Option<String>, _>("name")?
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| id.to_string());
                cannot_run.insert(
                    DataWatchId::Reconciliation(id),
                    CannotRunWatch {
                        kind: "Data reconciliation",
                        name,
                        reason,
                    },
                );
            }
        }
        Ok(cannot_run)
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

    #[test]
    fn extracts_data_check_and_reconciliation_ids_from_step_and_labels() {
        let check_id = Uuid::new_v4();
        let rec_id = Uuid::new_v4();
        let step_map = |queries: Value| {
            let val = json!({
                "metricMonitor": {
                    "metricViewConfig": {
                        "queryConfigs": queries
                    }
                }
            });
            val.as_object().cloned().unwrap_or_default()
        };
        let query_with = |attrs: Value| {
            json!({
                "metricQueryData": {
                    "filterData": {
                        "metricName": "oneuptime.data.check.value",
                        "attributes": attrs
                    }
                }
            })
        };
        assert_eq!(
            data_watches_in_step(&step_map(json!([query_with(
                json!({ "oneuptime.data.check.id": check_id.to_string() })
            )]))),
            Some(vec![DataWatchId::Check(check_id)])
        );
        assert_eq!(
            data_watches_in_step(&step_map(json!([query_with(
                json!({ "oneuptime.data.reconciliation.id": rec_id.to_string() })
            )]))),
            Some(vec![DataWatchId::Reconciliation(rec_id)])
        );
        // Mixed monitor (data check + unrelated host query): not wholly a data watch.
        assert_eq!(
            data_watches_in_step(&step_map(json!([
                query_with(json!({ "oneuptime.data.check.id": check_id.to_string() })),
                query_with(json!({ "host.name": "web-1" })),
            ]))),
            None
        );
        // Series labels (both dotted and PromQL underscore spellings).
        let labels = json!({ "oneuptime_data_check_id": check_id.to_string() });
        let labels = labels.as_object().cloned().unwrap_or_default();
        assert_eq!(
            data_watch_in_labels(&labels),
            Some(DataWatchId::Check(check_id))
        );
        assert!(labels_of_resources(METRICS, &labels).contains_key("oneuptime_data_check_id"));
    }
}
