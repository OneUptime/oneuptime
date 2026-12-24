//! What a probe read, as the project's ingest takes it. The server says which host, vCenter,
//! array or cloud it is of: whatever the probe sent under those names is left out.

use super::*;
use ou_config::js_json;
use ou_model_hooks::xcp_ng_events::XcpNgProbeMetricsPayload;
use ou_runtime::job_places::WaitsOutside;
use ou_telemetry::decode_budget::{self, DecodeByteLease};
use ou_telemetry::otlp_codec::{
    decode_metrics_json, AnyValue, CodecError, KeyValue, OtlpMetricsRequest, OtlpResource,
};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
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

fn unreadable(field: &str, error: impl std::fmt::Display) -> HandlerError {
    HandlerError::Failed(format!("{field} cannot be read: {error}"))
}

/// The resources in the list `field` of a report, each as JSON. The list is the text that the
/// probe sent, or its values in a job that an earlier build queued.
pub(super) fn resources<'a>(
    report: &'a Value,
    field: &str,
) -> Result<Vec<Cow<'a, str>>, HandlerError> {
    let resources: Result<Vec<Cow<str>>, serde_json::Error> = match report.get(field) {
        Some(Value::String(list)) => serde_json::from_str(list)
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

/// What each of `resources` says of itself, without its readings.
pub(super) fn without_readings(resources: &[Cow<str>]) -> Vec<Value> {
    #[derive(Deserialize)]
    struct Named {
        #[serde(default)]
        resource: Value,
    }
    let named = resources.iter().map(|one| js_json::from_str::<Named>(one));
    named
        .flatten()
        .map(|named| json!({ "resource": named.resource }))
        .collect()
}

/// The readings that `prepare` leaves of each of `resources`, decoded as [`decoded`] does it, and
/// how many bytes they are.
pub(super) fn decoded_of_xcp_ng(
    resources: &[Cow<str>],
    prepare: impl Fn(&[Value]) -> XcpNgProbeMetricsPayload,
) -> Result<(OtlpMetricsRequest, u64), HandlerError> {
    const FIELD: &str = "resourceMetrics";
    let (mut all, mut bytes) = (OtlpMetricsRequest::default(), 0_u64);
    for resource in resources {
        let resource: Value =
            js_json::from_str(resource).map_err(|error| unreadable(FIELD, error))?;
        let left = prepare(&[resource]).resource_metrics;
        if left.is_empty() {
            continue;
        }
        let export = serde_json::to_vec(&HashMap::from([(FIELD, left)]))
            .map_err(|error| unreadable(FIELD, error))?;
        bytes = bytes.saturating_add(u64::try_from(export.len()).unwrap_or(u64::MAX));
        let one = decode_metrics_json(&export).map_err(|error| unreadable(FIELD, error))?;
        all.resource_metrics.extend(one.resource_metrics);
    }
    Ok((all, bytes))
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

    /// Puts the name on a resource, in place of what the probe called it. `false` for an array
    /// that does not say which one it is: its readings are not stored.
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

/// The identifier of an array, as its vendor writes it on the chassis.
fn array_identifier(attributes: &[KeyValue], attribute: &str) -> Option<String> {
    let sent = attributes.iter().find(|sent| sent.key == attribute)?;
    let AnyValue::String(sent) = &sent.value else {
        return None;
    };
    let sent = sent.trim();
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
}
