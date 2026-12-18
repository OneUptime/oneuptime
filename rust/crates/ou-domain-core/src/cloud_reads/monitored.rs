//! Which cloud resource a CloudWatch series is about, as the metrics ingest files a datapoint of
//! it (Node's `Types/Cloud/CloudMonitoredResource.ts`, the CloudWatch shape the read writes):
//! the namespace and dimensions on the datapoint, the account and the Region on the resource.
//!
//! So the resources a read links to its connection are exactly the ones its metrics land on:
//! the same identity (`identityKey`), the same attributes that select its metrics
//! (`telemetryAttributes`), and the provider's own id where the series names it completely (an
//! ARN), else a readable stand-in ("AWS/AmazonMQ Broker=orders"). A row's identifier is a hash
//! of the identity ([`identifier_of`]), and a new row is named by the first free one of
//! [`name_candidates`].

use super::aws_catalog::{self, ArnContext, AwsResourceRule};
use crate::cloud_tags::catalog::type_label;
use ou_model_hooks::js;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The provider of every resource a CloudWatch series names.
pub const AWS_PROVIDER: &str = "aws";

/// The source a read's series are in: CloudWatch's OpenTelemetry 1.0 shape
/// (`CloudMonitoringSource.AwsCloudWatch`).
pub const AWS_CLOUDWATCH_SOURCE: &str = "aws_cloudwatch";

/// The stored keys the read's datapoints carry (`AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE`, ...).
pub const NAMESPACE_ATTRIBUTE: &str = "Namespace";
/// A dimension's stored key is this and its name.
pub const DIMENSION_PREFIX: &str = "Dimensions.";
/// The account, on the resource.
pub const ACCOUNT_ID_ATTRIBUTE: &str = "resource.cloud.account.id";
/// The Region, on the resource.
pub const REGION_ATTRIBUTE: &str = "resource.cloud.region";

/// The longest value read as part of an identity (`CLOUD_MONITORED_RESOURCE_MAX_VALUE_LENGTH`).
const MAX_VALUE_LENGTH: usize = 1024;

/// The `CloudResource.name` column's width (`CLOUD_RESOURCE_NAME_MAX_LENGTH`).
pub const NAME_MAX_LENGTH: usize = 100;

/// The fewest characters of the provider's name a qualified candidate keeps.
const MIN_NAME_ROOM: usize = 12;

/// A cloud resource a series is about (`CloudMonitoredResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudMonitoredResource {
    /// "aws".
    pub provider: String,
    /// Which receiver shape it was read from.
    pub source: String,
    /// The provider's type, as the catalog spells it.
    pub resource_type: String,
    /// What the provider calls it.
    pub name: String,
    /// Its ARN, or a readable stand-in where the series does not name it completely.
    pub provider_resource_id: String,
    /// The account; empty when not known.
    pub account_id: String,
    /// The Region; empty when not known.
    pub region: String,
    /// Empty for AWS.
    pub resource_group: String,
    /// The canonical identity: the same resource always has the same key.
    pub identity_key: String,
    /// The stored attributes, values as sent, that select its metrics.
    pub telemetry_attributes: BTreeMap<String, String>,
}

/// A value read as text, trimmed as JavaScript trims it.
fn read_text(value: &str) -> &str {
    js::trim(value)
}

fn is_usable(value: &str) -> bool {
    let length = js::length(value);
    length > 0 && length <= MAX_VALUE_LENGTH
}

/// The first rule of the namespace whose identity dimensions are all on the series, whose
/// required values it holds and whose excluded dimensions it does not carry
/// (`findAwsCloudWatchRule`).
pub fn find_rule(
    namespace: &str,
    dimensions: &BTreeMap<String, String>,
) -> Option<&'static AwsResourceRule> {
    aws_catalog::rules_for_namespace(namespace)
        .into_iter()
        .find(|rule| {
            let has_identity = rule
                .identity_dimensions
                .iter()
                .all(|name| dimensions.get(name).is_some_and(|value| is_usable(value)));
            let has_required_values =
                rule.required_dimension_values
                    .iter()
                    .all(|(name, value)| {
                        dimensions.get(name).map_or(String::new(), |held| {
                            js::trim(held).to_lowercase()
                        }) == value.to_lowercase()
                    });
            let is_excluded = rule
                .excluded_dimensions
                .iter()
                .any(|name| dimensions.get(name).is_some_and(|value| !value.is_empty()));
            has_identity && has_required_values && !is_excluded
        })
}

/// The resource's ARN, when the rule spells one and the scope's parts are known
/// (`getAwsArn`).
fn arn_of(
    rule: &AwsResourceRule,
    dimensions: &BTreeMap<String, String>,
    account_id: &str,
    region: &str,
) -> Option<String> {
    rule.arn.as_ref()?;
    let scope = rule.arn_scope.as_deref().unwrap_or("account-regional");
    let needs_region = matches!(scope, "account-regional" | "regional");
    let needs_account = matches!(scope, "account-regional" | "account-global");
    if (needs_region && region.is_empty()) || (needs_account && account_id.is_empty()) {
        return None;
    }
    rule.arn_of(
        dimensions,
        ArnContext {
            partition: aws_catalog::partition_for_region(region),
            region,
            account_id,
        },
    )
    .filter(|arn| !arn.is_empty() && arn.starts_with("arn:"))
}

/// The resource one series of a read is about, from its namespace, its dimensions (name and
/// value, as CloudWatch listed them), and the account and Region it was read in - the
/// resource the ingest files its datapoints under (`resolveAwsCloudWatchResource` on the
/// stored row). None for a series of no rule, or one naming no single resource.
pub fn resolve_series(
    namespace: &str,
    dimensions: &[(String, String)],
    account_id: &str,
    region: &str,
) -> Option<CloudMonitoredResource> {
    let namespace = read_text(namespace);
    if !is_usable(namespace) {
        return None;
    }
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in dimensions {
        let value = read_text(value);
        if !value.is_empty() {
            values.insert(name.clone(), value.to_string());
        }
    }
    let account_id = read_text(account_id);
    let region = read_text(region);
    let rule = find_rule(namespace, &values)?;
    let identity_pairs: Vec<String> = rule
        .identity_dimensions
        .iter()
        .map(|name| format!("{name}={}", values.get(name).map_or("", String::as_str)))
        .collect();

    let mut telemetry_attributes = BTreeMap::new();
    telemetry_attributes.insert(NAMESPACE_ATTRIBUTE.to_string(), namespace.to_string());
    for name in rule
        .identity_dimensions
        .iter()
        .chain(rule.required_dimension_values.keys())
    {
        if let Some(value) = values.get(name) {
            telemetry_attributes.insert(format!("{DIMENSION_PREFIX}{name}"), value.clone());
        }
    }
    if !account_id.is_empty() {
        telemetry_attributes.insert(ACCOUNT_ID_ATTRIBUTE.to_string(), account_id.to_string());
    }
    if !region.is_empty() {
        telemetry_attributes.insert(REGION_ATTRIBUTE.to_string(), region.to_string());
    }

    let name = js::trim(&rule.name_of(&values)).to_string();
    let provider_resource_id = arn_of(rule, &values, account_id, region)
        .unwrap_or_else(|| format!("{} {}", rule.namespace, identity_pairs.join(" ")));
    let identity_key = [
        AWS_PROVIDER.to_string(),
        account_id.to_string(),
        region.to_string(),
        rule.resource_type.clone(),
    ]
    .into_iter()
    .chain(identity_pairs.iter().cloned())
    .collect::<Vec<_>>()
    .join("|")
    .to_lowercase();

    Some(CloudMonitoredResource {
        provider: AWS_PROVIDER.to_string(),
        source: AWS_CLOUDWATCH_SOURCE.to_string(),
        resource_type: rule.resource_type.clone(),
        name: if name.is_empty() {
            identity_pairs.join(" ")
        } else {
            name
        },
        provider_resource_id,
        account_id: account_id.to_string(),
        region: region.to_string(),
        resource_group: String::new(),
        identity_key,
        telemetry_attributes,
    })
}

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// `CloudResource.resourceIdentifier` for a resource: its provider and a hash of its identity,
/// "aws:3f9a0c..." (`buildCloudMonitoredResourceIdentifier`).
pub fn identifier_of(resource: &CloudMonitoredResource) -> String {
    let hash = sha256_hex(&resource.identity_key);
    format!("{}:{}", resource.provider, hash.get(..40).unwrap_or(&hash))
}

/// Whether an id is the provider's own for a resource rather than a stand-in
/// (`isCloudProviderOwnResourceId`).
pub fn is_provider_own_id(provider: &str, id: &str) -> bool {
    if id.is_empty() || id.contains(' ') {
        return false;
    }
    match provider {
        "aws" => id.starts_with("arn:"),
        "azure" => id.to_lowercase().starts_with("/subscriptions/"),
        "gcp" => id.starts_with("//"),
        _ => false,
    }
}

/// A name cut to `max_length` UTF-16 units, an ellipsis in place of what is cut (`clampName`).
fn clamp_name(value: &str, max_length: usize) -> String {
    let trimmed = js::trim(value);
    if js::length(trimmed) <= max_length {
        return trimmed.to_string();
    }
    let kept = js::slice(trimmed, max_length.saturating_sub(1)).trim_end_matches(js::is_space);
    format!("{kept}…")
}

/// The names a new resource is given, in the order they are tried: the provider's name, then
/// with its type, its resource group or Region, its account, and last a short hash of its
/// identity, which is unique (`getCloudMonitoredResourceNameCandidates`). Each fits the
/// column.
pub fn name_candidates(resource: &CloudMonitoredResource) -> Vec<String> {
    let type_label = type_label(&resource.provider, &resource.resource_type);
    let trimmed_name = js::trim(&resource.name);
    let base = if !trimmed_name.is_empty() {
        trimmed_name.to_string()
    } else if !type_label.is_empty() {
        type_label.clone()
    } else {
        resource.provider_resource_id.clone()
    };
    let place = if resource.resource_group.is_empty() {
        resource.region.clone()
    } else {
        resource.resource_group.clone()
    };
    let hash = sha256_hex(&resource.identity_key)
        .get(..8)
        .unwrap_or_default()
        .to_string();
    let qualifier_sets: [Vec<&str>; 5] = [
        Vec::new(),
        vec![type_label.as_str()],
        vec![type_label.as_str(), place.as_str()],
        vec![
            type_label.as_str(),
            place.as_str(),
            resource.account_id.as_str(),
        ],
        vec![hash.as_str()],
    ];
    let mut candidates: Vec<String> = Vec::new();
    for qualifiers in qualifier_sets {
        let present: Vec<&str> = qualifiers
            .iter()
            .copied()
            .filter(|qualifier| !js::trim(qualifier).is_empty())
            .collect();
        if !qualifiers.is_empty() && present.is_empty() {
            continue;
        }
        let suffix = if present.is_empty() {
            String::new()
        } else {
            format!(" ({})", present.join(", "))
        };
        let Some(room) = NAME_MAX_LENGTH.checked_sub(js::length(&suffix)) else {
            continue;
        };
        if room < MIN_NAME_ROOM {
            continue;
        }
        let name = format!("{}{suffix}", clamp_name(&base, room));
        if !js::trim(&name).is_empty() && !candidates.contains(&name) {
            candidates.push(name);
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn an_instance_is_filed_by_its_id_under_its_arn() {
        let resource = resolve_series(
            "AWS/EC2",
            &series(&[("InstanceId", " i-0abc ")]),
            "210987654321",
            "eu-west-1",
        );
        assert_eq!(
            resource.as_ref().map(|resource| (
                resource.resource_type.as_str(),
                resource.name.as_str(),
                resource.provider_resource_id.as_str(),
                resource.identity_key.as_str()
            )),
            Some((
                "AWS::EC2::Instance",
                "i-0abc",
                "arn:aws:ec2:eu-west-1:210987654321:instance/i-0abc",
                "aws|210987654321|eu-west-1|aws::ec2::instance|instanceid=i-0abc"
            ))
        );
        // A series of an instance's Auto Scaling group with the instance is the instance's.
        let resource = resolve_series(
            "AWS/EC2",
            &series(&[("AutoScalingGroupName", "web"), ("InstanceId", "i-1")]),
            "210987654321",
            "eu-west-1",
        );
        assert_eq!(
            resource.map(|resource| resource.resource_type),
            Some("AWS::EC2::Instance".to_string())
        );
        // An account-wide total names no resource.
        assert_eq!(
            resolve_series("AWS/EC2", &series(&[]), "210987654321", "eu-west-1"),
            None
        );
    }

    #[test]
    fn a_long_name_is_cut_to_the_column_with_an_ellipsis() {
        assert_eq!(clamp_name("  orders  ", 20), "orders");
        assert_eq!(clamp_name("abcdefghij", 5), "abcd…");
        assert_eq!(clamp_name("abc  defgh", 6), "abc…");
    }
}
