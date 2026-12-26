//! What a probe read, as the project's ingest takes it. The server says which host, vCenter,
//! array or cloud it is of: whatever the probe sent under those names is left out.

use super::*;
use ou_telemetry::otlp_codec::{AnyValue, CodecError, KeyValue, OtlpMetricsRequest, OtlpResource};
use std::collections::{BTreeSet, HashMap};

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

/// The list `field` of a report, decoded as an agent's export of it is, and its length in bytes.
pub(super) fn decoded<T: Default>(
    report: &Value,
    field: &str,
    decode: fn(&[u8]) -> Result<T, CodecError>,
) -> Result<(T, u64), HandlerError> {
    let Some(sent) = report.get(field).filter(|sent| !sent.is_null()) else {
        return Ok((T::default(), 0));
    };
    let unreadable =
        |error: String| HandlerError::Failed(format!("{field} cannot be read: {error}"));
    let json = serde_json::to_vec(&HashMap::from([(field, sent)]))
        .map_err(|error| unreadable(error.to_string()))?;
    let request = decode(&json).map_err(|error| unreadable(error.to_string()))?;
    Ok((request, u64::try_from(json.len()).unwrap_or(u64::MAX)))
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
