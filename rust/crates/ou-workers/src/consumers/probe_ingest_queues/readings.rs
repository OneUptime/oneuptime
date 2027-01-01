//! What a probe read, as the project's ingest takes it. The server says which host, vCenter,
//! array or cloud it is of: whatever the probe sent under those names is left out.

use super::*;
use ou_model_hooks::xcp_ng_events::{
    normalize_pool_identifier, ReportedXcpNgPool, XCP_NG_POOL_ID_ATTRIBUTE,
    XCP_NG_POOL_NAME_ATTRIBUTE, XEN_ORCHESTRA_NAME_ATTRIBUTE,
};
use ou_runtime::job_places::WaitsOutside;
use ou_telemetry::decode_budget::{self, DecodeByteLease};
use ou_telemetry::otlp_codec::{
    AnyValue, CodecError, KeyValue, OtlpMetricData, OtlpMetricsRequest, OtlpResource,
    ResourceMetrics,
};
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

/// About what a report's readings take in memory once they are decoded, for each byte of them.
const MEMORY_PER_BYTE: usize = 12;
/// A report whose readings take no more than this waits for no other.
const READ_AT_ONCE_BYTES: usize = 4 * 1024 * 1024;
/// How long a job waits for memory that others take, and after how long it asks again.
const ROOM_WITHIN: Duration = Duration::from_secs(10);

/// The starts of the attributes that say nothing of the resource itself: an agent's own, with
/// the labels it gives, and a service's.
const LEFT_OUT: &[&str] = &["oneuptime.", "service."];
/// A host is no part of a cluster, nor a container.
const LEFT_OUT_OF_A_HOST: &[&str] = &["oneuptime.", "service.", "k8s.", "container."];
/// A pool that is read from its hosts directly has no Xen Orchestra.
const LEFT_OUT_OF_A_POOL: &[&str] = &["oneuptime.", "service.", XEN_ORCHESTRA_NAME_ATTRIBUTE];

/// The attribute that holds an array's own identifier, for each platform a probe reads.
const ARRAY_IDENTIFIERS: [(&str, &str); 3] = [
    ("dell.powermax", "dell.powermax.symmetrix_id"),
    ("hpe.3par", "hpe.wsapi.serial_number"),
    ("hpe.nimble", "hpe.nimble.group_id"),
];
const MAX_ARRAY_IDENTIFIER: usize = 64;

/// Room for the readings of a large report in the memory for telemetry that is read at the same
/// time. A job that finds none in some seconds gives up its place and comes again, so that what
/// else the probes report does not wait for it.
pub(super) async fn room_for(report: &Value) -> Result<Option<DecodeByteLease>, HandlerError> {
    let lists = ["resourceMetrics", "resourceLogs"].into_iter();
    let length: usize = lists
        .filter_map(|field| report.get(field)?.as_str().map(str::len))
        .sum();
    let bytes = length.saturating_mul(MEMORY_PER_BYTE);
    if bytes <= READ_AT_ONCE_BYTES {
        return Ok(None);
    }
    let budget = decode_budget::global();
    let room = budget.acquire(bytes, Some(ROOM_WITHIN)).outside().await;
    room.map(Some).map_err(|_| HandlerError::NotItsTurn {
        wait: ROOM_WITHIN,
        reason: "other telemetry takes the memory that this report needs".to_string(),
    })
}

fn unreadable(field: &str, error: impl std::error::Error + 'static) -> HandlerError {
    HandlerError::failed_because(format!("{field} cannot be read: {error}"), &error)
}

/// The resources in the list `field` of a report, each as JSON. The list is the text that the
/// probe sent, or its values in a job that an earlier build queued.
fn resources<'a>(report: &'a Value, field: &str) -> Result<Vec<Cow<'a, str>>, HandlerError> {
    let resources: Result<Vec<Cow<str>>, serde_json::Error> = match report.get(field) {
        Some(Value::String(list)) => serde_json::borrowed_from_str(list)
            .map(|each: Vec<&RawValue>| each.into_iter().map(|one| one.get().into()).collect()),
        Some(Value::Array(each)) => each
            .iter()
            .map(|one| serde_json::to_string(one).map(Cow::Owned))
            .collect(),
        _ => Ok(Vec::new()),
    };
    resources.map_err(|error| unreadable(field, error))
}

/// The list `field` of a report, decoded as an agent's export of it is, one resource after the
/// other: as values, each takes many times its length. And how many bytes they are.
pub(super) fn decoded<T: Default>(
    report: &Value,
    field: &str,
    decode: fn(&[u8]) -> Result<T, CodecError>,
    add: fn(&mut T, T),
) -> Result<(T, u64), HandlerError> {
    let (mut all, mut bytes) = (T::default(), 0_u64);
    for resource in resources(report, field)? {
        let export = format!(r#"{{"{field}":[{resource}]}}"#);
        bytes = bytes.saturating_add(u64::try_from(export.len()).unwrap_or(u64::MAX));
        let one = decode(export.as_bytes()).map_err(|error| unreadable(field, error))?;
        add(&mut all, one);
    }
    Ok((all, bytes))
}

/// The pools that `metrics` are of, each once, with the name that the probe read for it.
pub(super) fn reported_pools(metrics: &OtlpMetricsRequest) -> Vec<ReportedXcpNgPool> {
    let mut pools: BTreeMap<String, Option<String>> = BTreeMap::new();
    for readings in &metrics.resource_metrics {
        let Some(resource) = &readings.resource else {
            continue;
        };
        let Some(id) = pool_identifier(&resource.attributes) else {
            continue;
        };
        // One without a name goes by its identifier.
        let name = text(&resource.attributes, XCP_NG_POOL_NAME_ATTRIBUTE)
            .map(str::trim)
            .filter(|name| !name.is_empty() && normalize_pool_identifier(name) != id)
            .map(str::to_string);
        let known = pools.entry(id).or_default();
        if known.is_none() {
            *known = name;
        }
    }
    pools
        .into_iter()
        .map(|(pool_identifier, reported_name)| ReportedXcpNgPool {
            pool_identifier,
            reported_name,
        })
        .collect()
}

/// Leaves of `readings` only the points that say that a series has ended. `false` when it holds
/// none.
pub(super) fn only_ends_of_series(readings: &mut ResourceMetrics) -> bool {
    for scope in &mut readings.scope_metrics {
        scope.metrics.retain_mut(|metric| match &mut metric.data {
            OtlpMetricData::Gauge(points)
            | OtlpMetricData::Sum {
                data_points: points,
                ..
            } => {
                points.retain(|point| point.flags & 1 == 1 && point.value.is_none());
                !points.is_empty()
            }
            _ => false,
        });
    }
    readings
        .scope_metrics
        .retain(|scope| !scope.metrics.is_empty());
    !readings.scope_metrics.is_empty()
}

/// What the resources that a probe read are called in OneUptime.
pub(super) enum Names {
    /// A host's name, and the operating system it is known to run, for readings that do not say.
    Host {
        name: String,
        os_type: Option<String>,
    },
    /// The attribute that names a vCenter or a cloud, and its name.
    One(&'static str, String),
    /// The arrays of one platform, by the identifier their readings hold in `attribute`.
    StorageArrays {
        platform: String,
        attribute: &'static str,
        by_identifier: HashMap<String, String>,
    },
    /// The pools that an XCP-ng connection reads, by their identifiers, and the connection's own
    /// name when it is a Xen Orchestra.
    XcpNgPools {
        read_by_it: HashSet<String>,
        xen_orchestra: Option<String>,
    },
}

impl Names {
    /// The names of the storage arrays that `readings` are of.
    pub(super) async fn of_storage_arrays(
        pool: &sqlx::PgPool,
        project_id: Uuid,
        platform: String,
        readings: &OtlpMetricsRequest,
    ) -> Result<Self, sqlx::Error> {
        let known = ARRAY_IDENTIFIERS.iter().find(|(name, _)| *name == platform);
        let attribute = known.map_or("", |(_, attribute)| *attribute);
        let resources = readings.resource_metrics.iter();
        let identifiers: BTreeSet<String> = resources
            .filter_map(|of| array_identifier(&of.resource.as_ref()?.attributes, attribute))
            .collect();
        let named: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT DISTINCT ON ("systemId") "systemId", "name"
               FROM "StorageArray"
               WHERE "projectId" = $1 AND "storageSystem" = $2 AND "systemId" = ANY($3)
                 AND "deletedAt" IS NULL
               ORDER BY "systemId", "createdAt""#,
        )
        .bind(project_id)
        .bind(&platform)
        .bind(Vec::from_iter(identifiers))
        .fetch_all(pool)
        .await?;
        Ok(Self::StorageArrays {
            platform,
            attribute,
            by_identifier: named.into_iter().collect(),
        })
    }

    /// Puts the name on a resource, in place of what the probe called it. `false` for one whose
    /// readings are not stored: an array that does not say which one it is, or a pool that the
    /// connection does not read.
    pub(super) fn put_on(&self, resource: &mut Option<OtlpResource>) -> bool {
        let attributes = &mut resource.get_or_insert_default().attributes;
        match self {
            Self::Host { name, os_type } => {
                let says = attributes
                    .iter()
                    .any(|attribute| attribute.key == "os.type");
                let mut names = vec![("host.name", name.as_str())];
                let os_type = os_type.as_deref().filter(|_| !says);
                names.extend(os_type.map(|os_type| ("os.type", os_type)));
                rename(attributes, LEFT_OUT_OF_A_HOST, &names);
            }
            Self::One(attribute, name) => rename(attributes, LEFT_OUT, &[(*attribute, name)]),
            Self::StorageArrays {
                platform,
                attribute,
                by_identifier,
            } => {
                let Some(identifier) = array_identifier(attributes, attribute) else {
                    return false;
                };
                // One that is not known yet goes by its own identifier.
                let name = by_identifier.get(&identifier).unwrap_or(&identifier);
                let names = [
                    ("storage.array.name", name.as_str()),
                    ("storage.system", platform),
                ];
                rename(attributes, LEFT_OUT, &names);
            }
            Self::XcpNgPools {
                read_by_it,
                xen_orchestra,
            } => {
                let read = pool_identifier(attributes).filter(|id| read_by_it.contains(id));
                if read.is_none() {
                    return false;
                }
                let names = xen_orchestra
                    .as_deref()
                    .map(|name| (XEN_ORCHESTRA_NAME_ATTRIBUTE, name));
                rename(attributes, LEFT_OUT_OF_A_POOL, names.as_slice());
            }
        }
        true
    }
}

/// Puts `names` in place of what was sent under them, and leaves out what starts with one of
/// `left_out`.
fn rename(attributes: &mut Vec<KeyValue>, left_out: &[&str], names: &[(&str, &str)]) {
    attributes.retain(|attribute| {
        let key = attribute.key.as_str();
        !names.iter().any(|(name, _)| *name == key)
            && !left_out.iter().any(|start| key.starts_with(start))
    });
    attributes.extend(names.iter().map(|(key, name)| KeyValue {
        key: (*key).to_string(),
        value: AnyValue::String((*name).to_string()),
    }));
}

/// The attribute `name`, if it is a text.
fn text<'a>(attributes: &'a [KeyValue], name: &str) -> Option<&'a str> {
    match &attributes.iter().find(|sent| sent.key == name)?.value {
        AnyValue::String(text) => Some(text),
        _ => None,
    }
}

/// The identifier of a pool, which is the same however its letters' case is written.
fn pool_identifier(attributes: &[KeyValue]) -> Option<String> {
    let id = normalize_pool_identifier(text(attributes, XCP_NG_POOL_ID_ATTRIBUTE)?);
    (!id.is_empty()).then_some(id)
}

/// The identifier of an array, as its vendor writes it on the chassis.
fn array_identifier(attributes: &[KeyValue], attribute: &str) -> Option<String> {
    let sent = text(attributes, attribute)?.trim();
    let is_one = sent.len() <= MAX_ARRAY_IDENTIFIER
        && sent.starts_with(|first: char| first.is_ascii_alphanumeric())
        && sent
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    is_one.then(|| sent.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_telemetry::otlp_codec::decode_metrics_json;

    /// Its job gives up its place meanwhile.
    #[tokio::test(start_paused = true)]
    async fn a_large_report_that_finds_no_memory_in_time_comes_again(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let report = json!({ "resourceMetrics": "a".repeat(1024 * 1024) });
        let budget = decode_budget::global();
        let others = budget.acquire(budget.max_bytes(), None).await?;
        let refused = room_for(&report).await;
        assert!(matches!(refused, Err(HandlerError::NotItsTurn { .. })));
        drop(others);
        let _room = room_for(&report).await?;
        assert_eq!(budget.in_flight_bytes(), 12 * 1024 * 1024);
        Ok(())
    }

    /// Readings of a pool, as a probe reports them.
    fn of_pool(attributes: &[(&str, &str)], points: Value) -> Value {
        let attributes: Vec<Value> = attributes
            .iter()
            .map(|(key, text)| json!({ "key": key, "value": { "stringValue": text } }))
            .collect();
        json!({
            "resource": { "attributes": attributes },
            "scopeMetrics": [{
                "metrics": [
                    { "name": "xcp_host_status", "gauge": { "dataPoints": points } },
                    { "name": "xcp_host_other", "gauge": { "dataPoints": [{ "asInt": "1" }] } }
                ]
            }]
        })
    }

    fn metrics_of(report: &[Value]) -> Result<OtlpMetricsRequest, HandlerError> {
        let report = json!({ "resourceMetrics": report });
        let (metrics, _) = decoded(
            &report,
            "resourceMetrics",
            decode_metrics_json,
            |all, one| {
                all.resource_metrics.extend(one.resource_metrics);
            },
        )?;
        Ok(metrics)
    }

    #[test]
    fn a_pool_is_reported_once_with_the_name_that_it_has() -> Result<(), HandlerError> {
        let point = || json!([{ "asDouble": 1.5 }]);
        let metrics = metrics_of(&[
            of_pool(&[("xcp_ng.pool.id", "POOL-A")], point()),
            of_pool(
                &[
                    ("xcp_ng.pool.id", " pool-a"),
                    ("xcp_ng.pool.name", " Prod "),
                ],
                point(),
            ),
            of_pool(
                &[("xcp_ng.pool.id", "pool-b"), ("xcp_ng.pool.name", "POOL-B")],
                point(),
            ),
            of_pool(&[("xcp_ng.pool.name", "Nobody's")], point()),
        ])?;
        let pool = |id: &str, name: Option<&str>| ReportedXcpNgPool {
            pool_identifier: id.to_string(),
            reported_name: name.map(str::to_string),
        };
        assert_eq!(
            reported_pools(&metrics),
            [pool("pool-a", Some("Prod")), pool("pool-b", None)]
        );
        Ok(())
    }

    #[test]
    fn a_connection_stores_its_own_pools_under_its_own_name() -> Result<(), HandlerError> {
        let sent = [
            of_pool(
                &[
                    ("xcp_ng.pool.id", "POOL-A"),
                    ("xcp_ng.pool.name", "Prod"),
                    ("xen_orchestra.name", "another"),
                    ("oneuptime.agent.version", "1.0"),
                    ("service.name", "another"),
                ],
                json!([{ "asDouble": 1.0 }, { "flags": 1 }]),
            ),
            of_pool(&[("xcp_ng.pool.id", "pool-b")], json!([{ "flags": 1 }])),
            of_pool(&[], json!([{ "flags": 1 }])),
        ];
        let named = |xen_orchestra: Option<&str>| -> Result<OtlpMetricsRequest, HandlerError> {
            let names = Names::XcpNgPools {
                read_by_it: HashSet::from(["pool-a".to_string()]),
                xen_orchestra: xen_orchestra.map(str::to_string),
            };
            let mut metrics = metrics_of(&sent)?;
            metrics
                .resource_metrics
                .retain_mut(|readings| names.put_on(&mut readings.resource));
            Ok(metrics)
        };
        let attributes = |metrics: &OtlpMetricsRequest| -> Vec<(String, AnyValue)> {
            let resources = metrics.resource_metrics.iter();
            resources
                .filter_map(|readings| readings.resource.clone())
                .flat_map(|resource| resource.attributes)
                .map(|attribute| (attribute.key, attribute.value))
                .collect()
        };
        let attribute =
            |key: &str, text: &str| (key.to_string(), AnyValue::String(text.to_string()));
        let pool = [
            attribute("xcp_ng.pool.id", "POOL-A"),
            attribute("xcp_ng.pool.name", "Prod"),
        ];

        let by_hosts = named(None)?;
        assert_eq!(attributes(&by_hosts), pool);
        let mut metrics = named(Some("Paris"))?;
        assert_eq!(
            attributes(&metrics),
            [&pool[..], &[attribute("xen_orchestra.name", "Paris")]].concat()
        );

        // Of a collection that failed, only that its series have ended.
        metrics.resource_metrics.retain_mut(only_ends_of_series);
        let left: Vec<_> = metrics
            .resource_metrics
            .iter()
            .flat_map(|readings| &readings.scope_metrics)
            .flat_map(|scope| &scope.metrics)
            .map(|metric| (metric.name.as_str(), metric.data.number_points().len()))
            .collect();
        assert_eq!(left, [("xcp_host_status", 1)]);
        let mut others = metrics_of(&[of_pool(&[], json!([{ "asInt": "1", "flags": 1 }]))])?;
        others.resource_metrics.retain_mut(only_ends_of_series);
        assert!(others.resource_metrics.is_empty());
        Ok(())
    }
}
