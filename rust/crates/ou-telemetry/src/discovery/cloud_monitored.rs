//! The cloud resources a cloud's own monitoring tells of - Azure Monitor, Amazon
//! CloudWatch's metric streams and Google Cloud Monitoring (Node's
//! `Types/Cloud/CloudMonitoredResource`, the collector in `CloudMonitoredResources` and
//! `CloudResourceService.findOrCreateMonitoredResource`): the resource each reading is of,
//! listed under Cloud once and seen again while its readings arrive.

use super::cloud_catalog::{CLOUDWATCH_RULES, GOOGLE_RULES, TYPE_LABELS};
use crate::inventory::container_host::{parse_id, InventoryWriteError};
use crate::inventory::heartbeat::{self, MetadataValue, CLOUD_MONITORED_RESOURCE};
use crate::inventory::short_text;
use crate::otlp_codec::MetricItemV3;
use crate::pipelines::trim_js;
use crate::service_resolution::TelemetryServiceResolver;
use ou_cache::CacheBackend;
use ou_db_pg::Slug;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgExecutor, PgPool};
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

/// `CLOUD_MONITORED_RESOURCE_MAX_RESOURCES_PER_REQUEST`.
const MAX_RESOURCES_PER_REQUEST: usize = 5_000;
/// `CLOUD_MONITORED_RESOURCE_MAX_LOOKUPS_PER_REQUEST`: what is found or made in one request;
/// the rest waits for the next.
const MAX_LOOKUPS_PER_REQUEST: usize = 200;
/// `CLOUD_MONITORED_RESOURCE_MAX_VALUE_LENGTH`.
const MAX_VALUE_LENGTH: usize = 1_024;
/// `CLOUD_RESOURCE_NAME_MAX_LENGTH`.
const NAME_MAX_LENGTH: usize = 100;
/// `MIN_NAME_ROOM`: a name is not cut shorter than this to make room for what tells it apart.
const MIN_NAME_ROOM: usize = 12;
/// How long a resource's row is remembered by its identity.
const ROW_ID_TTL: Duration = Duration::from_secs(5 * 60);
/// How long a resource the project has no room for is not looked up again.
const OVER_BUDGET_TTL: Duration = Duration::from_secs(60);

const AZURE_RESOURCE_ID: &str = "azuremonitor.resource_id";
const GOOGLE_RESOURCE_TYPE: &str = "resource.gcp.resource_type";
const CLOUDWATCH_NAMESPACE: &str = "Namespace";
const CLOUDWATCH_DIMENSION_PREFIX: &str = "Dimensions.";
const CLOUDWATCH_STREAM_NAME: &str = "resource.aws.cloudwatch.metric_stream_name";
const ACCOUNT_ID: &str = "resource.cloud.account.id";
const REGION: &str = "resource.cloud.region";
const SERVICE_NAMESPACE: &str = "resource.service.namespace";
const SERVICE_NAME: &str = "resource.service.name";

type Attributes = BTreeMap<String, String>;

/// A resource a cloud's monitoring tells of (`CloudMonitoredResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitoredResource {
    /// `aws`, `azure` or `gcp`.
    pub provider: &'static str,
    /// Its type, as its cloud names it.
    pub resource_type: String,
    /// Its name.
    pub name: String,
    /// Its own ID, or what names it where its cloud's monitoring does not say one.
    pub provider_resource_id: String,
    /// Its account, subscription or project; empty when not said.
    pub account_id: String,
    /// Its region; empty when not said.
    pub region: String,
    /// Its Azure resource group; empty for none.
    pub resource_group: String,
    /// What tells it from every other.
    identity_key: String,
    /// What filters its readings.
    pub telemetry_attributes: Map<String, Value>,
}

fn text<'a>(attributes: &'a Attributes, key: &str) -> &'a str {
    attributes.get(key).map_or("", |value| trim_js(value))
}

fn length(value: &str) -> usize {
    value.encode_utf16().count()
}

fn is_usable(value: &str) -> bool {
    !value.is_empty() && length(value) <= MAX_VALUE_LENGTH
}

fn hash(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// `getCloudResourceTypeDescriptor`: a type as the catalogue writes it, and what it is
/// called.
/// A resource type as the catalog spells it, whatever case it came in - so one type is stored
/// and filtered under one spelling; a type the catalog does not list as it came, trimmed
/// (`getCanonicalCloudResourceType`).
pub fn canonical_cloud_resource_type(provider: &str, resource_type: &str) -> String {
    catalogued_type(provider, resource_type).map_or_else(
        || trim_js(resource_type).to_string(),
        |(name, _)| name.to_string(),
    )
}

/// What a resource of this type is called: the catalog's label, or the type itself, trimmed, when
/// the catalog does not list it, so nothing is shown blank (`getCloudResourceTypeLabel`).
pub fn cloud_resource_type_label(provider: &str, resource_type: &str) -> String {
    catalogued_type(provider, resource_type).map_or_else(
        || trim_js(resource_type).to_string(),
        |(_, label)| label.to_string(),
    )
}

/// Whether the catalog lists this type of `provider`, whatever case it is spelled in
/// (`getCloudResourceTypeDescriptor` is not null).
pub fn is_catalogued_type(provider: &str, resource_type: &str) -> bool {
    catalogued_type(provider, resource_type).is_some()
}

fn catalogued_type(provider: &str, resource_type: &str) -> Option<(&'static str, &'static str)> {
    let resource_type = trim_js(resource_type);
    TYPE_LABELS
        .iter()
        .find(|(known, name, _)| *known == provider && name.eq_ignore_ascii_case(resource_type))
        .map(|(_, name, label)| (*name, *label))
}

/// Fills a rule's template with what `of` says each label is; none when a label it needs is
/// not said.
fn fill(template: &str, of: &dyn Fn(&str) -> String) -> Option<String> {
    let mut filled = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        let (slot, after) = after.split_once('}')?;
        filled.push_str(before);
        filled.push_str(&fill_slot(slot, of)?);
        rest = after;
    }
    filled.push_str(rest);
    Some(filled)
}

fn fill_slot(slot: &str, of: &dyn Fn(&str) -> String) -> Option<String> {
    let said = |label: &str| Some(of(label)).filter(|value| !value.is_empty());
    if let Some((label, other)) = slot.split_once('|') {
        return said(label).or_else(|| said(other));
    }
    let Some((label, part)) = slot.split_once(':') else {
        return said(slot);
    };
    // A rule of the default event bus says no bus.
    if part == "bus" {
        return Some(
            said(label)
                .filter(|bus| bus != "default")
                .map(|bus| format!("{bus}/"))
                .unwrap_or_default(),
        );
    }
    let value = said(label)?;
    let after_last = |separators: &[char]| {
        value
            .rsplit_once(separators)
            .map(|(_, tail)| tail)
            .filter(|tail| !tail.is_empty())
            .unwrap_or(&value)
            .to_string()
    };
    Some(match part {
        "lower" => value.to_lowercase(),
        // "app/web/50dc6c495c0c9188" is the load balancer "web".
        "balancer" => match value.split('/').collect::<Vec<_>>().as_slice() {
            [_, name, _] if !name.is_empty() => (*name).to_string(),
            _ => value,
        },
        "tail" => after_last(&[':', '/']),
        "last" => after_last(&['/']),
        "after_colon" => after_last(&[':']),
        "before_colon" => value
            .rsplit_once(':')
            .filter(|(project, instance)| !project.is_empty() && !instance.is_empty())
            .map(|(project, _)| project.to_string())?,
        "project" => value
            .strip_prefix("projects/")
            .unwrap_or(&value)
            .to_string(),
        "path" if value.starts_with("projects/") => value,
        _ => return None,
    })
}

impl MonitoredResource {
    /// `resolveCloudMonitoredResource`: the resource a stored reading is of; none when its
    /// source says no cloud's monitoring, or none of a kind OneUptime lists.
    pub fn of(metric: &str, attributes: &Attributes) -> Option<Self> {
        if !text(attributes, AZURE_RESOURCE_ID).is_empty() {
            return Self::of_azure(attributes);
        }
        if !text(attributes, GOOGLE_RESOURCE_TYPE).is_empty() {
            return Self::of_google(attributes);
        }
        let namespace = text(attributes, CLOUDWATCH_NAMESPACE);
        if !namespace.is_empty() && metric.to_lowercase().starts_with("amazonaws.com/") {
            let dimensions = attributes.iter().filter_map(|(key, value)| {
                Some((key.strip_prefix(CLOUDWATCH_DIMENSION_PREFIX)?, key, value))
            });
            return Self::of_cloudwatch(
                attributes,
                namespace,
                dimensions,
                &[(CLOUDWATCH_NAMESPACE, namespace)],
            );
        }
        if text(attributes, CLOUDWATCH_STREAM_NAME).is_empty() {
            return None;
        }
        // A metric stream in JSON: the namespace is the service, and every attribute of the
        // reading a dimension.
        let service = text(attributes, SERVICE_NAME);
        if !is_usable(service) {
            return None;
        }
        let service_namespace = text(attributes, SERVICE_NAMESPACE);
        let (namespace, said) = if service_namespace.is_empty() {
            (service.to_string(), vec![(SERVICE_NAME, service)])
        } else {
            (
                format!("{service_namespace}/{service}"),
                vec![
                    (SERVICE_NAME, service),
                    (SERVICE_NAMESPACE, service_namespace),
                ],
            )
        };
        let dimensions = attributes.iter().filter_map(|(key, value)| {
            let is_dimension = !key.starts_with("resource.") && !key.starts_with("scope.");
            let name = if key == "service.instance.id" {
                "InstanceId"
            } else {
                key
            };
            is_dimension.then_some((name, key, value))
        });
        Self::of_cloudwatch(attributes, &namespace, dimensions, &said)
    }

    /// `resolveAwsDatapoint`. `dimensions` are each a dimension's name, the attribute it is
    /// in and its value.
    fn of_cloudwatch<'a>(
        attributes: &'a Attributes,
        namespace: &str,
        dimensions: impl Iterator<Item = (&'a str, &'a String, &'a String)>,
        namespace_attributes: &[(&str, &str)],
    ) -> Option<Self> {
        if !is_usable(namespace) {
            return None;
        }
        let dimensions: BTreeMap<&str, (&str, &str)> = dimensions
            .map(|(name, key, value)| (name, (key.as_str(), trim_js(value))))
            .filter(|(_, (_, value))| !value.is_empty())
            .collect();
        let value_of = |name: &str| dimensions.get(name).map_or("", |(_, value)| *value);
        let rule = CLOUDWATCH_RULES.iter().find(|rule| {
            rule.namespace.eq_ignore_ascii_case(namespace)
                && rule.identity.iter().all(|name| is_usable(value_of(name)))
                && rule
                    .requires
                    .is_none_or(|(name, value)| value_of(name).eq_ignore_ascii_case(value))
                && !rule
                    .excludes
                    .iter()
                    .any(|name| dimensions.contains_key(name))
        })?;

        let account_id = text(attributes, ACCOUNT_ID);
        let region = text(attributes, REGION);
        let of = |slot: &str| match slot {
            "partition" => partition_of(region).to_string(),
            "region" => region.to_string(),
            "account" => account_id.to_string(),
            dimension => value_of(dimension).to_string(),
        };
        let identity: Vec<String> = rule
            .identity
            .iter()
            .map(|name| format!("{name}={}", value_of(name)))
            .collect();
        let mut telemetry_attributes: Map<String, Value> = Map::new();
        let mut filter = |key: &str, value: &str| {
            if !value.is_empty() {
                telemetry_attributes.insert(key.to_string(), Value::from(value));
            }
        };
        for (key, value) in namespace_attributes {
            filter(key, value);
        }
        for name in rule
            .identity
            .iter()
            .copied()
            .chain(rule.requires.map(|(name, _)| name))
        {
            if let Some((key, value)) = dimensions.get(name) {
                filter(key, value);
            }
        }
        filter(ACCOUNT_ID, account_id);
        filter(REGION, region);
        let name = fill(rule.name, &of)
            .map(|name| trim_js(&name).to_string())
            .filter(|name| !name.is_empty());
        Some(Self {
            provider: "aws",
            resource_type: rule.resource_type.to_string(),
            name: name.unwrap_or_else(|| identity.join(" ")),
            provider_resource_id: fill(rule.arn, &of)
                .filter(|arn| arn.starts_with("arn:"))
                .unwrap_or_else(|| format!("{} {}", rule.namespace, identity.join(" "))),
            account_id: account_id.to_string(),
            region: region.to_string(),
            resource_group: String::new(),
            identity_key: ["aws", account_id, region, rule.resource_type]
                .into_iter()
                .chain(identity.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join("|")
                .to_lowercase(),
            telemetry_attributes,
        })
    }

    /// `resolveGcpMonitoredResource`.
    fn of_google(attributes: &Attributes) -> Option<Self> {
        let resource_type = text(attributes, GOOGLE_RESOURCE_TYPE);
        let rule = GOOGLE_RULES
            .iter()
            .find(|rule| rule.resource_type.eq_ignore_ascii_case(resource_type))?;
        let of = |label: &str| google_label(text(attributes, &format!("resource.{label}")));
        if !rule.identity.iter().all(|label| is_usable(&of(label))) {
            return None;
        }
        let account = of(rule.account);
        let identity: Vec<String> = rule
            .identity
            .iter()
            .map(|label| format!("{label}={}", of(label)))
            .collect();
        let mut telemetry_attributes = Map::new();
        telemetry_attributes.insert(GOOGLE_RESOURCE_TYPE.to_string(), Value::from(resource_type));
        for label in rule.identity {
            let key = format!("resource.{label}");
            let value = Value::from(text(attributes, &key));
            telemetry_attributes.insert(key, value);
        }
        let full_name = Some(rule.full_name)
            .filter(|template| !template.is_empty())
            .and_then(|template| fill(template, &of));
        Some(Self {
            provider: "gcp",
            resource_type: rule.resource_type.to_string(),
            name: fill(rule.name, &of)
                .map(|name| trim_js(&name).to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| identity.join(" ")),
            provider_resource_id: full_name
                .unwrap_or_else(|| format!("{} {}", rule.resource_type, identity.join(" "))),
            account_id: match rule.account {
                "resource_container" => account
                    .strip_prefix("projects/")
                    .unwrap_or(&account)
                    .to_string(),
                _ => account,
            },
            region: google_region(&of(rule.location)).to_string(),
            resource_group: String::new(),
            identity_key: ["gcp", rule.resource_type]
                .into_iter()
                .chain(identity.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join("|")
                .to_lowercase(),
            telemetry_attributes,
        })
    }

    /// `resolveAzureMonitorResource`.
    fn of_azure(attributes: &Attributes) -> Option<Self> {
        let id = text(attributes, AZURE_RESOURCE_ID);
        if !is_usable(id) {
            return None;
        }
        let parsed = AzureResourceId::parse(id)?;
        let name = text(attributes, "name");
        let mut telemetry_attributes = Map::new();
        telemetry_attributes.insert(AZURE_RESOURCE_ID.to_string(), Value::from(id));
        Some(Self {
            provider: "azure",
            resource_type: catalogued_type("azure", &parsed.resource_type)
                .map_or(parsed.resource_type.clone(), |(name, _)| name.to_string()),
            name: if name.is_empty() {
                parsed.name
            } else {
                name.to_string()
            },
            provider_resource_id: id.to_string(),
            account_id: parsed.subscription_id,
            region: text(attributes, "location").to_string(),
            resource_group: if parsed.resource_group.is_empty() {
                text(attributes, "resource_group").to_string()
            } else {
                parsed.resource_group
            },
            identity_key: format!("azure|{}", id.to_lowercase()),
            telemetry_attributes,
        })
    }

    /// `buildCloudMonitoredResourceIdentifier`: what finds its row.
    pub fn identifier(&self) -> String {
        format!("{}:{}", self.provider, &hash(&self.identity_key)[..40])
    }

    /// What tells this resource apart from every other (`identityKey`).
    pub fn identity_key(&self) -> &str {
        &self.identity_key
    }

    /// `getCloudMonitoredResourceNameCandidates`: the names a new row may have, the plainest
    /// first: its name, then with its type, its place and its account, and last with what no
    /// other has.
    pub fn name_candidates(&self) -> Vec<String> {
        let label = catalogued_type(self.provider, &self.resource_type)
            .map_or_else(|| trim_js(&self.resource_type), |(_, label)| label);
        let base = [trim_js(&self.name), label, &self.provider_resource_id]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_default();
        let place = if self.resource_group.is_empty() {
            &self.region
        } else {
            &self.resource_group
        };
        let digest = hash(&self.identity_key);
        let mut candidates: Vec<String> = Vec::new();
        for qualifiers in [
            &[][..],
            &[label],
            &[label, place],
            &[label, place, &self.account_id],
            &[&digest[..8]],
        ] {
            let said: Vec<&str> = qualifiers
                .iter()
                .copied()
                .filter(|qualifier| !trim_js(qualifier).is_empty())
                .collect();
            if said.is_empty() && !qualifiers.is_empty() {
                continue;
            }
            let suffix = if said.is_empty() {
                String::new()
            } else {
                format!(" ({})", said.join(", "))
            };
            let Some(room) = NAME_MAX_LENGTH
                .checked_sub(length(&suffix))
                .filter(|room| *room >= MIN_NAME_ROOM)
            else {
                continue;
            };
            let name = format!("{}{suffix}", clamp_name(base, room));
            if !trim_js(&name).is_empty() && !candidates.contains(&name) {
                candidates.push(name);
            }
        }
        candidates
    }

    /// `isCloudProviderOwnResourceId`: whether its ID is its cloud's, and not one made of
    /// its labels.
    pub fn has_its_own_id(&self) -> bool {
        let id = &self.provider_resource_id;
        !id.contains(' ')
            && match self.provider {
                "aws" => id.starts_with("arn:"),
                "azure" => id.to_lowercase().starts_with("/subscriptions/"),
                _ => id.starts_with("//"),
            }
    }

    /// `getMonitoredResourceColumns`.
    fn columns(&self) -> Vec<(&'static str, MetadataValue)> {
        let short = |value: &str| MetadataValue::Text(short_text(value));
        let mut columns = vec![
            ("cloudProvider", short(self.provider)),
            ("cloudResourceType", short(&self.resource_type)),
            (
                "telemetryAttributes",
                MetadataValue::Json(Value::Object(self.telemetry_attributes.clone())),
            ),
        ];
        for (column, value) in [
            ("cloudRegion", &self.region),
            ("cloudAccountId", &self.account_id),
            ("cloudResourceGroup", &self.resource_group),
        ] {
            if !value.is_empty() {
                columns.push((column, short(value)));
            }
        }
        columns
    }
}

/// `clampName`.
fn clamp_name(name: &str, max: usize) -> String {
    let name = trim_js(name);
    if length(name) <= max {
        return name.to_string();
    }
    format!(
        "{}…",
        crate::inventory::clamp_text(name, max - 1).trim_end()
    )
}

/// `getAwsPartitionForRegion`.
fn partition_of(region: &str) -> &'static str {
    let region = trim_js(region).to_lowercase();
    if region.starts_with("cn-") {
        "aws-cn"
    } else if region.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

/// `readGcpLabel`: a label the receiver wrote as protobuf's text of it
/// (`string_value: "web"`) is what is in its quotes.
fn google_label(value: &str) -> String {
    let quoted = value
        .strip_prefix("string_value:")
        .map(trim_js)
        .and_then(|rest| rest.strip_prefix('"')?.strip_suffix('"'));
    let Some(quoted) = quoted else {
        return value.to_string();
    };
    let mut plain = String::with_capacity(quoted.len());
    let mut characters = quoted.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some(escaped) => plain.push(escaped),
                None => return value.to_string(),
            },
            '"' => return value.to_string(),
            other => plain.push(other),
        }
    }
    plain
}

/// `getRegionFromGcpLocation`: the region of a zone ("us-central1-a"), else the location
/// itself.
pub fn google_region(location: &str) -> &str {
    let Some((region, zone)) = location.rsplit_once('-') else {
        return location;
    };
    let is_zone = zone.len() == 1 && zone.bytes().all(|byte| byte.is_ascii_lowercase());
    let is_region = region.split_once('-').is_some_and(|(area, place)| {
        let name = place.trim_end_matches(|c: char| c.is_ascii_digit());
        let is_word =
            |word: &str| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase());
        is_word(area) && is_word(name) && name.len() < place.len()
    });
    if is_zone && is_region {
        region
    } else {
        location
    }
}

/// What a resource's ID in Azure says (`parseAzureResourceId`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureResourceId {
    /// Its subscription.
    pub subscription_id: String,
    /// Its resource group; empty for one in none.
    pub resource_group: String,
    /// Its type: "Microsoft.Sql/servers/databases".
    pub resource_type: String,
    /// Its name: "main/orders".
    pub name: String,
}

impl AzureResourceId {
    /// None for what is no such ID.
    pub fn parse(id: &str) -> Option<Self> {
        let segments: Vec<&str> = trim_js(id)
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        let subscription_id = *segments.get(1)?;
        if !segments.first()?.eq_ignore_ascii_case("subscriptions") {
            return None;
        }
        let providers = segments
            .iter()
            .enumerate()
            .skip(2)
            .filter(|(_, segment)| segment.eq_ignore_ascii_case("providers"))
            .map(|(index, _)| index)
            .next_back()?;
        let namespace = *segments.get(providers + 1)?;
        let types_and_names = segments.get(providers + 2..)?;
        if types_and_names.len() < 2 || types_and_names.len() % 2 != 0 {
            return None;
        }
        let every_other = |from: usize| -> String {
            types_and_names
                .iter()
                .copied()
                .skip(from)
                .step_by(2)
                .collect::<Vec<_>>()
                .join("/")
        };
        Some(Self {
            subscription_id: subscription_id.to_string(),
            resource_group: match segments.as_slice() {
                [_, _, label, group, ..]
                    if label.eq_ignore_ascii_case("resourcegroups") && providers > 3 =>
                {
                    (*group).to_string()
                }
                _ => String::new(),
            },
            resource_type: format!("{namespace}/{}", every_other(0)),
            name: every_other(1),
        })
    }
}

/// The resources a request's readings are of, each once (`CloudMonitoredResourceCollector`).
#[derive(Debug, Default)]
pub struct MonitoredResources {
    by_identity: BTreeMap<String, MonitoredResource>,
}

impl MonitoredResources {
    /// Reads one stored reading.
    pub fn observe(&mut self, row: &MetricItemV3) {
        if self.by_identity.len() >= MAX_RESOURCES_PER_REQUEST {
            return;
        }
        if let Some(resource) = MonitoredResource::of(&row.name, &row.attributes) {
            self.by_identity
                .entry(resource.identity_key.clone())
                .or_insert(resource);
        }
    }

    /// Whether the request told of none.
    pub fn is_empty(&self) -> bool {
        self.by_identity.is_empty()
    }
}

impl TelemetryServiceResolver {
    /// Lists each of a request's resources under Cloud, or marks it seen
    /// (`autoDiscoverCloudMonitoredResources`). Never fails: failures are logged, and the
    /// next request tries again.
    pub async fn keep_monitored_resources(&self, project_id: &str, resources: MonitoredResources) {
        let Some(pool) = self.pg_pool() else {
            return;
        };
        if resources.is_empty() {
            return;
        }
        let names = self.names_of(project_id, "CloudResource").await;
        let total = resources.by_identity.len();
        let mut lookups = 0;
        let mut failures = Vec::new();
        for resource in resources.by_identity.into_values() {
            let memo_key = format!("{names}:{}", resource.identifier());
            let remembered = self.monitored_resource_ids.get(&memo_key).await;
            let id = match remembered.ok().flatten() {
                Some(id) if id.is_empty() => continue,
                Some(id) => id,
                None if lookups >= MAX_LOOKUPS_PER_REQUEST => continue,
                None => {
                    lookups += 1;
                    let found = find_or_create(pool, project_id, &resource).await;
                    let (id, ttl) = match found {
                        Ok(Some(id)) => (id.to_string(), ROW_ID_TTL),
                        Ok(None) => (String::new(), OVER_BUDGET_TTL),
                        Err(err) => {
                            failures.push(err.to_string());
                            continue;
                        }
                    };
                    let _ = self
                        .monitored_resource_ids
                        .set(&memo_key, id.clone(), ttl)
                        .await;
                    if id.is_empty() {
                        continue;
                    }
                    id
                }
            };
            let is_due = self
                .claim_maintenance_fence("cloud-monitored-resource", &id, None)
                .await;
            if is_due && !record_sighting(pool, &id, &resource).await {
                // It may be gone: the next request looks for it again.
                let _ = self.monitored_resource_ids.delete(&memo_key).await;
            }
        }
        if let Some(first) = failures.first() {
            tracing::error!(
                "Cloud resource discovery failed for {} of {total} resource(s) in project {project_id}; they are retried on the next request. First error: {first}",
                failures.len()
            );
        }
    }
}

/// `recordMonitoredResourceSighting`: the row `id` of `resource` is seen now, with what its
/// cloud's monitoring says of it - its provider ID only where it is the cloud's own, so a row
/// a listing gave its ARN never goes back to a stand-in. Its name is never touched. `false` when
/// there was no such row to write, or another writer held it.
pub async fn record_sighting(pool: &PgPool, id: &str, resource: &MonitoredResource) -> bool {
    let mut columns = resource.columns();
    if resource.has_its_own_id() {
        columns.push((
            "providerResourceId",
            MetadataValue::Text(resource.provider_resource_id.clone()),
        ));
    }
    let said = columns
        .into_iter()
        .map(|(column, value)| (column, Some(value)))
        .collect();
    heartbeat::write_extras(pool, &CLOUD_MONITORED_RESOURCE, id, &said).await
}

/// What a cloud connection's inventory knows of a resource beyond its metrics
/// (`CloudResourceInventoryColumns`): written on the row it makes, and by every listing after.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedColumns {
    /// `cloudTags`: the tags, one flat map.
    pub tags: Value,
    /// `cloudProperties`: the properties its type keeps.
    pub properties: Value,
    /// `cloudRelationships`: what it runs in, is part of, sends traffic to.
    pub relationships: Value,
    /// `cloudEndpoints`: the hosts and addresses it answers on.
    pub endpoints: Value,
    /// `cloudInventoryFingerprint`: a hash of all of it.
    pub fingerprint: String,
}

/// A row [`find_or_create_listed`] found or made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundOrMade {
    /// Its id.
    pub id: Uuid,
    /// It was made now.
    pub created: bool,
}

impl MonitoredResource {
    /// A resource a cloud's inventory names by its own id, which its monitoring never
    /// reads (an AWS VPC, a Google Cloud network): an identity of the shape a reading's
    /// would have, `provider|account|region|type|dimension=id` and the like, made by the
    /// listing (Node's `getAwsInventoryIdentity` and `getGcpInventoryIdentity` for a type with
    /// no metrics).
    #[allow(clippy::too_many_arguments)]
    pub fn listed(
        provider: &'static str,
        resource_type: &str,
        name: &str,
        provider_resource_id: &str,
        account_id: &str,
        region: &str,
        identity_key: &str,
        telemetry_attributes: Map<String, Value>,
    ) -> Self {
        Self {
            provider,
            resource_type: resource_type.to_string(),
            name: name.to_string(),
            provider_resource_id: provider_resource_id.to_string(),
            account_id: account_id.to_string(),
            region: region.to_string(),
            resource_group: String::new(),
            identity_key: identity_key.to_lowercase(),
            telemetry_attributes,
        }
    }

    /// The same resource under another name: what its cloud calls it, where that is not
    /// what its readings say (an EC2 instance's Name tag).
    pub fn named(&self, name: &str) -> Self {
        Self {
            name: name.to_string(),
            ..self.clone()
        }
    }
}

/// `findOrCreateMonitoredResource`: the resource's row, made when there is none; none when
/// the project has as many as it may. A cloud connection's read makes its resources' rows
/// through this too, before their readings arrive.
pub async fn find_or_create(
    pool: &PgPool,
    project_id: &str,
    resource: &MonitoredResource,
) -> Result<Option<Uuid>, InventoryWriteError> {
    Ok(find_or_create_listed(pool, project_id, resource, None)
        .await?
        .map(|row| row.id))
}

/// [`find_or_create`] for a resource an inventory listed (`findOrCreateMonitoredResource`'s
/// `inventory`): what the listing knows of it is set on the row it makes, before its label
/// and owner rules run, so a rule on a tag sees the tag. Says whether it made the row.
pub async fn find_or_create_listed(
    pool: &PgPool,
    project_id: &str,
    resource: &MonitoredResource,
    listed: Option<&ListedColumns>,
) -> Result<Option<FoundOrMade>, InventoryWriteError> {
    let project = parse_id(project_id)?;
    let identifier = resource.identifier();
    if let Some(id) = find_row(pool, project, &identifier).await? {
        return Ok(Some(FoundOrMade { id, created: false }));
    }
    let budget = auto_create_budget();
    let live: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
             AND "cloudResourceKind" = 'resource'"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    if live >= budget {
        tracing::warn!(
            "Cloud resource discovery reached its budget of {budget} live resources for project {project_id}; new resources are not created until some are archived (CLOUD_RESOURCE_AUTO_CREATE_BUDGET)."
        );
        return Ok(None);
    }
    let candidates = resource.name_candidates();
    let taken: Vec<String> = sqlx::query_scalar(
        r#"SELECT LOWER(TRIM("name")) FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER(TRIM("name")) = ANY($2)"#,
    )
    .bind(project)
    .bind(
        candidates
            .iter()
            .map(|name| name.to_lowercase())
            .collect::<Vec<_>>(),
    )
    .fetch_all(pool)
    .await?;
    let Some(last) = candidates.last() else {
        return Ok(None);
    };
    let name = candidates
        .iter()
        .find(|name| !taken.contains(&name.to_lowercase()))
        .unwrap_or(last);
    let created = match create_row(pool, project, resource, &identifier, name, listed).await {
        // Another process made it first, or another resource took the name.
        Err(sqlx::Error::Database(err)) if err.is_unique_violation() => {
            match find_row(pool, project, &identifier).await? {
                Some(id) => return Ok(Some(FoundOrMade { id, created: false })),
                None => create_row(pool, project, resource, &identifier, last, listed).await,
            }
        }
        created => created,
    };
    let id = created?;
    // What `CloudResourceService.onCreateSuccess` did for a resource it made: its feed line,
    // then its project's label and owner rules, which match its tags. Neither fails the reading.
    let record = id.to_string();
    write_discovered_line_in(pool, "CloudResource", &record).await;
    apply_rules_to_discovered_resource(pool, "CloudResource", project_id, &record).await;
    Ok(Some(FoundOrMade { id, created: true }))
}

async fn find_row(
    pool: &PgPool,
    project: Uuid,
    identifier: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("resourceIdentifier") = LOWER($2)
           ORDER BY "createdAt" LIMIT 1"#,
    )
    .bind(project)
    .bind(identifier)
    .fetch_optional(pool)
    .await
}

/// `createMonitoredResourceRow`: with what a listing knows of it, when an inventory listed it
/// (`inventoriedAt` then too).
async fn create_row(
    pool: &PgPool,
    project: Uuid,
    resource: &MonitoredResource,
    identifier: &str,
    name: &str,
    listed: Option<&ListedColumns>,
) -> Result<Uuid, sqlx::Error> {
    let some = |value: &str| Some(short_text(value)).filter(|value| !value.is_empty());
    let mut transaction = pool.begin().await?;
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource"
             ("projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
              "otelCollectorStatus", "lastSeenAt", "cloudProvider", "cloudResourceType",
              "providerResourceId", "telemetryAttributes", "cloudRegion", "cloudAccountId",
              "cloudResourceGroup", "version", "createdByActorType", "cloudTags",
              "cloudProperties", "cloudRelationships", "cloudEndpoints",
              "cloudInventoryFingerprint", "inventoriedAt")
           VALUES ($1, $2, $3, $4, 'resource', 'connected', now(), $5, $6, $7, $8, $9, $10, $11,
              1, 'System', $12, $13, $14, $15, $16, CASE WHEN $17 THEN now() END)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(name)
    .bind(Slug::get_slug(name, Some(NAME_MAX_LENGTH)))
    .bind(identifier)
    .bind(resource.provider)
    .bind(short_text(&resource.resource_type))
    .bind(&resource.provider_resource_id)
    .bind(Value::Object(resource.telemetry_attributes.clone()))
    .bind(some(&resource.region))
    .bind(some(&resource.account_id))
    .bind(some(&resource.resource_group))
    .bind(listed.map(|columns| columns.tags.clone()))
    .bind(listed.map(|columns| columns.properties.clone()))
    .bind(listed.map(|columns| columns.relationships.clone()))
    .bind(listed.map(|columns| columns.endpoints.clone()))
    .bind(listed.map(|columns| columns.fingerprint.clone()))
    .bind(listed.is_some())
    .fetch_one(&mut *transaction)
    .await?;
    queue_rules_of_discovered_resource(
        &mut transaction,
        "CloudResource",
        &project.to_string(),
        &id.to_string(),
    )
    .await?;
    transaction.commit().await?;
    Ok(id)
}

/// `recordInventoryListing`: a resource an inventory listed is alive - listed is alive, so one
/// with no metrics OneUptime reads never goes "not reporting" - and what the listing knows of it
/// replaces what the last one did, with what and where it is. Its name is never touched (a
/// person may have renamed it), nor the attributes that select its metrics: metrics that
/// arrive in another shape wrote theirs. A listing is a reading, not an edit: no feed line, no
/// hooks.
pub async fn record_listing(
    executor: impl PgExecutor<'_>,
    id: Uuid,
    resource: &MonitoredResource,
    listed: &ListedColumns,
    listed_at: chrono::DateTime<chrono::Utc>,
) -> Result<(), sqlx::Error> {
    let some = |value: &str| Some(short_text(value)).filter(|value| !value.is_empty());
    sqlx::query(
        r#"UPDATE "CloudResource"
           SET "cloudProvider" = $2, "cloudResourceType" = $3, "providerResourceId" = $4,
               "cloudRegion" = COALESCE($5, "cloudRegion"),
               "cloudAccountId" = COALESCE($6, "cloudAccountId"),
               "cloudResourceGroup" = COALESCE($7, "cloudResourceGroup"),
               "cloudTags" = $8, "cloudProperties" = $9, "cloudRelationships" = $10,
               "cloudEndpoints" = $11, "cloudInventoryFingerprint" = $12,
               "inventoriedAt" = $13, "lastSeenAt" = $13, "otelCollectorStatus" = 'connected',
               "updatedAt" = now(), "version" = COALESCE("version", 0) + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(resource.provider)
    .bind(short_text(&resource.resource_type))
    .bind(&resource.provider_resource_id)
    .bind(some(&resource.region))
    .bind(some(&resource.account_id))
    .bind(some(&resource.resource_group))
    .bind(&listed.tags)
    .bind(&listed.properties)
    .bind(&listed.relationships)
    .bind(&listed.endpoints)
    .bind(&listed.fingerprint)
    .bind(listed_at)
    .execute(executor)
    .await?;
    Ok(())
}

/// Rows marked listed in one statement at most (`INVENTORY_TOUCH_BATCH_SIZE`).
const LISTED_TOUCH_BATCH_SIZE: usize = 1000;

/// `markListedUnchanged`: resources a listing said the same of as the last one did, only marked
/// listed - when, and alive (`lastSeenAt` never moves back) - a thousand rows a statement,
/// pinned to the project. How many it marked.
pub async fn mark_listed_unchanged(
    pool: &PgPool,
    project: Uuid,
    ids: &[Uuid],
    listed_at: chrono::DateTime<chrono::Utc>,
) -> Result<u64, sqlx::Error> {
    let mut marked = 0;
    for chunk in ids.chunks(LISTED_TOUCH_BATCH_SIZE) {
        marked += sqlx::query(
            r#"UPDATE "CloudResource"
               SET "inventoriedAt" = $3,
                   "lastSeenAt" = GREATEST(COALESCE("lastSeenAt", $3), $3),
                   "otelCollectorStatus" = 'connected'
               WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(chunk)
        .bind(listed_at)
        .execute(pool)
        .await?
        .rows_affected();
    }
    Ok(marked)
}

/// `getMonitoredResourceAutoCreateBudget` (`CLOUD_RESOURCE_AUTO_CREATE_BUDGET`).
fn auto_create_budget() -> i64 {
    crate::inventory::settings::current().cloud_resource_auto_create_budget
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::ScalarEntityKeys;
    use crate::service_resolution::PgTelemetryServiceStore;
    use crate::telemetry_config::TelemetryConfigVersions;
    use crate::ttl_cache::ManualClock;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::written_rows::{RowsWritten, WrittenRowsListener};
    use std::sync::Arc;

    fn metric_row(name: &str, attributes: Attributes) -> MetricItemV3 {
        MetricItemV3 {
            id: String::new(),
            created_at: String::new(),
            project_id: String::new(),
            primary_entity_id: String::new(),
            primary_entity_type: None,
            name: name.to_string(),
            aggregation_temporality: None,
            metric_point_type: None,
            time: String::new(),
            start_time: None,
            time_unix_nano: 0,
            start_time_unix_nano: None,
            attributes,
            attribute_keys: Vec::new(),
            monitor_step_id: String::new(),
            entity_keys: Vec::new(),
            scalar_entity_keys: ScalarEntityKeys::default(),
            is_monotonic: None,
            count: None,
            sum: None,
            value: None,
            min: None,
            max: None,
            bucket_counts: Vec::new(),
            explicit_bounds: Vec::new(),
            scale: None,
            zero_count: None,
            positive_offset: None,
            positive_bucket_counts: Vec::new(),
            negative_offset: None,
            negative_bucket_counts: Vec::new(),
            summary_quantiles: Vec::new(),
            summary_values: Vec::new(),
            trace_id: None,
            span_id: None,
            retention_date: String::new(),
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What Node's resolver made of readings of every kind in its catalogue
    /// (`resolveCloudMonitoredResource` at `9d77202ce4e`).
    const NODE: &str = include_str!("../../tests/fixtures/node_cloud_monitored_resources.json");

    fn strings(value: &Value) -> Attributes {
        value
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_string()))
            .collect()
    }

    #[test]
    fn every_reading_is_of_the_resource_node_said() -> TestResult {
        let cases: Vec<Value> = serde_json::from_str(NODE)?;
        assert!(cases.len() > 90);
        for case in &cases {
            let metric = case["metric"].as_str().unwrap_or_default();
            let resource = MonitoredResource::of(metric, &strings(&case["attributes"]));
            let made = resource.map_or(Value::Null, |resource| {
                serde_json::json!({
                    "provider": resource.provider,
                    "resourceType": resource.resource_type,
                    "name": resource.name,
                    "providerResourceId": resource.provider_resource_id,
                    "accountId": resource.account_id,
                    "region": resource.region,
                    "resourceGroup": resource.resource_group,
                    "telemetryAttributes": resource.telemetry_attributes,
                    "identifier": resource.identifier(),
                    "names": resource.name_candidates(),
                })
            });
            assert_eq!(made, case["resource"], "{case}");
        }
        Ok(())
    }

    #[test]
    fn a_zone_is_in_its_region() {
        for (location, region) in [
            ("us-central1-a", "us-central1"),
            ("europe-west1", "europe-west1"),
            ("us", "us"),
            ("us-a", "us-a"),
            ("", ""),
        ] {
            assert_eq!(google_region(location), region);
        }
    }

    /// A resource a cloud's monitoring tells of first is listed under Cloud with the line its
    /// feed gets, and takes its project's label and owner rules, as
    /// `CloudResourceService.onCreateSuccess` gave them to the row it made (#14664).
    #[tokio::test]
    async fn a_resource_a_clouds_monitoring_adds_is_told_and_takes_its_rules() -> TestResult {
        use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, seed, took};
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = "11111111-1111-4111-8111-111111111111";
        let row = serde_json::json!({ "_id": project, "name": "Cloud", "slug": "cloud" });
        seed(&pool, project, "Project", row).await?;
        let rules = rules_for_every_new(&pool, project, "CloudResource").await?;
        let attributes: Attributes = [(
            AZURE_RESOURCE_ID.to_string(),
            "/subscriptions/s-1/resourceGroups/rg-1/providers/Microsoft.Compute/virtualMachines/vm-1"
                .to_string(),
        )]
        .into();
        let resource = MonitoredResource::of("Percentage CPU", &attributes).ok_or("no resource")?;
        let id = find_or_create(&pool, project, &resource)
            .await?
            .ok_or("the resource was not made")?;
        assert_eq!(
            ruled(&pool, "CloudResource", &id.to_string()).await?,
            took(&rules)
        );
        let told: Vec<String> = sqlx::query_scalar(
            r#"SELECT "cloudResourceFeedEventType" FROM "CloudResourceFeed"
               WHERE "cloudResourceId" = $1 ORDER BY "postedAt""#,
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            told.first().map(String::as_str),
            Some("CloudResourceCreated")
        );
        // Found again: made once, told once.
        assert_eq!(find_or_create(&pool, project, &resource).await?, Some(id));
        let made: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "CloudResource""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(made, 1);

        // ListedColumns + record_listing + mark_listed_unchanged + record_sighting + keep_monitored_resources.
        let listed_res = MonitoredResource::listed(
            "aws",
            "AWS::EC2::VPC",
            "vpc-main",
            "arn:aws:ec2:us-east-1:123456789012:vpc/vpc-123",
            "123456789012",
            "us-east-1",
            "aws|123456789012|us-east-1|AWS::EC2::VPC|VpcId=vpc-123",
            Map::new(),
        )
        .named("VPC Main");
        assert!(listed_res.has_its_own_id());
        assert!(!listed_res.identity_key().is_empty());
        let listed_cols = ListedColumns {
            tags: serde_json::json!({ "env": "prod" }),
            properties: serde_json::json!({ "cidr": "10.0.0.0/16" }),
            relationships: serde_json::json!([]),
            endpoints: serde_json::json!([]),
            fingerprint: "fp-1".to_string(),
        };
        let created = find_or_create_listed(&pool, project, &listed_res, Some(&listed_cols))
            .await?
            .ok_or("expected listed resource")?;
        assert!(created.created);
        let now = chrono::Utc::now();
        record_listing(&pool, created.id, &listed_res, &listed_cols, now).await?;
        let marked =
            mark_listed_unchanged(&pool, Uuid::parse_str(project)?, &[created.id], now).await?;
        assert_eq!(marked, 1);
        record_sighting(&pool, &created.id.to_string(), &listed_res).await;

        let mut collector = MonitoredResources::default();
        assert!(collector.is_empty());
        collector.observe(&metric_row("Percentage CPU", attributes.clone()));
        assert!(!collector.is_empty());
        let shared = Arc::new(LocalCacheBackend::new(64));
        let versions = TelemetryConfigVersions::new(Some(shared.clone()), None, ManualClock::new());
        let versions = Arc::new(versions);
        let resolver = TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            shared,
        )
        .with_names_told_by(Arc::clone(&versions));
        resolver.keep_monitored_resources(project, collector).await;
        // Somebody deletes the machine while it is still read: the next request adds it back.
        let deleted = sqlx::query(r#"DELETE FROM "CloudResource" WHERE "_id" = $1"#)
            .bind(id)
            .execute(&pool)
            .await?;
        assert_eq!(deleted.rows_affected(), 1);
        let told = RowsWritten {
            table_name: "CloudResource",
            project_ids: vec![project.to_string()],
            columns: Vec::new(),
            are_deleted: true,
        };
        versions.rows_written(told).await;
        let mut again = MonitoredResources::default();
        again.observe(&metric_row("Percentage CPU", attributes.clone()));
        resolver.keep_monitored_resources(project, again).await;
        let added = find_or_create(&pool, project, &resource).await?;
        assert!(added.is_some_and(|added| added != id));
        let machines: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "CloudResource" WHERE "resourceIdentifier" = $1"#,
        )
        .bind(resource.identifier())
        .fetch_one(&pool)
        .await?;
        assert_eq!(machines, 1);
        // Bad project id exercises error logging without panicking.
        let mut bad_collector = MonitoredResources::default();
        bad_collector.observe(&metric_row("Percentage CPU", attributes));
        resolver
            .keep_monitored_resources("not-a-uuid", bad_collector)
            .await;
        Ok(())
    }

    #[test]
    fn cloud_monitored_helpers_cover_catalog_slots_partitions_and_google_labels() {
        assert_eq!(
            canonical_cloud_resource_type("aws", "aws::ec2::instance"),
            "AWS::EC2::Instance"
        );
        assert_eq!(canonical_cloud_resource_type("aws", " Custom "), "Custom");
        assert_eq!(
            cloud_resource_type_label("aws", "aws::ecs::service"),
            "ECS Service"
        );
        assert_eq!(cloud_resource_type_label("aws", " Custom "), "Custom");
        assert!(is_catalogued_type("aws", "AWS::EC2::Instance"));
        assert!(!is_catalogued_type("aws", "NotAType"));

        assert_eq!(partition_of("cn-north-1"), "aws-cn");
        assert_eq!(partition_of("us-gov-west-1"), "aws-us-gov");
        assert_eq!(partition_of("us-east-1"), "aws");

        assert_eq!(
            google_label(r#"string_value: "hello \"world\"""#),
            r#"hello "world""#
        );
        assert_eq!(
            google_label(r#"string_value: "bad\"#),
            r#"string_value: "bad\"#
        );
        assert_eq!(
            google_label(r#"string_value: "a"b""#),
            r#"string_value: "a"b""#
        );
        assert_eq!(google_label("plain"), "plain");

        assert!(clamp_name(&"a".repeat(20), 10).ends_with('…'));

        let vals = |k: &str| match k {
            "bus" => "default".to_string(),
            "custom_bus" => "orders".to_string(),
            "lb" => "app/web/1234".to_string(),
            "lb_plain" => "single".to_string(),
            "arn" => "arn:aws:svc:r:a:part/tail".to_string(),
            "pair" => "proj:inst".to_string(),
            "proj" => "projects/my-p".to_string(),
            _ => String::new(),
        };
        assert_eq!(fill("{bus:bus}rule", &vals).as_deref(), Some("rule"));
        assert_eq!(
            fill("{custom_bus:bus}rule", &vals).as_deref(),
            Some("orders/rule")
        );
        assert_eq!(fill("{lb:balancer}", &vals).as_deref(), Some("web"));
        assert_eq!(
            fill("{lb_plain:balancer}", &vals).as_deref(),
            Some("single")
        );
        assert_eq!(fill("{arn:tail}", &vals).as_deref(), Some("tail"));
        assert_eq!(fill("{arn:last}", &vals).as_deref(), Some("tail"));
        assert_eq!(fill("{pair:after_colon}", &vals).as_deref(), Some("inst"));
        assert_eq!(fill("{pair:before_colon}", &vals).as_deref(), Some("proj"));
        assert_eq!(fill("{proj:project}", &vals).as_deref(), Some("my-p"));
        assert_eq!(fill("{proj:path}", &vals).as_deref(), Some("projects/my-p"));
        assert_eq!(fill("{proj:unknown}", &vals), None);
        assert_eq!(fill("{missing|lb_plain}", &vals).as_deref(), Some("single"));
    }
}
