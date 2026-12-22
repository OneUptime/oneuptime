//! The cloud platforms a workload can say it runs on (Node's `Types/Cloud/CloudPlatform`,
//! `CloudInstanceIdentity` and `CloudAppIdentity`): which ones are an App Platforms
//! environment and which a serverless function, what an environment is found by and called,
//! and the app, revision and instance a resource is of.

use crate::inventory::clamp_text;
use crate::inventory::snapshot::text_label;
use crate::otlp_codec::KeyValue;
use crate::pipelines::trim_js;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// A managed platform (`ManagedCloudPlatformDescriptor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedPlatform {
    /// `cloud.platform`.
    pub platform: &'static str,
    /// Its cloud: `aws`, `gcp` or `azure`.
    pub provider: &'static str,
    /// What an environment of it is called: "AWS ECS".
    pub label: &'static str,
    /// What a sentence calls it: "AWS ECS / Fargate".
    pub product_name: &'static str,
    /// The attributes that name an app on it, the first one said wins.
    pub app_attributes: &'static [&'static str],
    /// The attributes that tell two apps of one name apart.
    pub app_group_attributes: &'static [&'static str],
    /// The attributes that name the revision an app runs.
    pub revision_attributes: &'static [&'static str],
}

const DEPLOYMENT_ENVIRONMENT: &[&str] = &["deployment.environment.name", "deployment.environment"];

/// `MANAGED_CLOUD_PLATFORMS`.
pub const MANAGED_PLATFORMS: [ManagedPlatform; 8] = [
    ManagedPlatform {
        platform: "aws_ecs",
        provider: "aws",
        label: "AWS ECS",
        product_name: "AWS ECS / Fargate",
        app_attributes: &["aws.ecs.task.family", "service.name"],
        app_group_attributes: &["aws.ecs.cluster.arn"],
        revision_attributes: &[
            "aws.ecs.task.revision",
            "service.version",
            "container.image.tag",
        ],
    },
    ManagedPlatform {
        platform: "aws_elastic_beanstalk",
        provider: "aws",
        label: "AWS Elastic Beanstalk",
        product_name: "AWS Elastic Beanstalk",
        app_attributes: &["service.name"],
        app_group_attributes: DEPLOYMENT_ENVIRONMENT,
        revision_attributes: &["service.version"],
    },
    ManagedPlatform {
        platform: "aws_app_runner",
        provider: "aws",
        label: "AWS App Runner",
        product_name: "AWS App Runner",
        app_attributes: &["service.name"],
        app_group_attributes: &[],
        revision_attributes: &["service.version", "container.image.tag"],
    },
    ManagedPlatform {
        platform: "gcp_cloud_run",
        provider: "gcp",
        label: "GCP Cloud Run",
        product_name: "Google Cloud Run",
        app_attributes: &["faas.name", "service.name"],
        app_group_attributes: &[],
        revision_attributes: &["faas.version", "service.version"],
    },
    ManagedPlatform {
        platform: "gcp_app_engine",
        provider: "gcp",
        label: "GCP App Engine",
        product_name: "Google App Engine",
        app_attributes: &["faas.name", "service.name"],
        app_group_attributes: &[],
        revision_attributes: &["faas.version", "service.version"],
    },
    ManagedPlatform {
        platform: "azure_container_apps",
        provider: "azure",
        label: "Azure Container Apps",
        product_name: "Azure Container Apps",
        app_attributes: &["service.name"],
        app_group_attributes: &[],
        revision_attributes: &["service.version", "container.image.tag"],
    },
    ManagedPlatform {
        platform: "azure_container_instances",
        provider: "azure",
        label: "Azure Container Instances",
        product_name: "Azure Container Instances",
        app_attributes: &["service.name"],
        app_group_attributes: &[],
        revision_attributes: &["service.version", "container.image.tag"],
    },
    ManagedPlatform {
        platform: "azure_app_service",
        provider: "azure",
        label: "Azure App Service",
        product_name: "Azure App Service",
        app_attributes: &["service.name"],
        app_group_attributes: DEPLOYMENT_ENVIRONMENT,
        revision_attributes: &["service.version"],
    },
];

/// `FAAS_CLOUD_PLATFORM_VALUES`.
const FAAS_PLATFORMS: [&str; 5] = [
    "aws_lambda",
    "gcp_cloud_functions",
    "azure_functions",
    "tencent_cloud_scf",
    "alibaba_cloud_fc",
];

/// `getManagedCloudPlatformDescriptor`.
pub fn managed_platform(platform: &str) -> Option<&'static ManagedPlatform> {
    MANAGED_PLATFORMS
        .iter()
        .find(|managed| managed.platform == platform)
}

/// `isFaasCloudPlatform`: a platform that runs functions.
pub fn is_faas_platform(platform: &str) -> bool {
    FAAS_PLATFORMS.contains(&platform)
}

/// `normalizeCloudPlatform`: the platform by its one name; Azure's Node detector writes
/// some with a dot.
pub fn normalize_platform(platform: &str) -> &str {
    match trim_js(platform) {
        "azure.container_apps" => "azure_container_apps",
        "azure.container_instances" => "azure_container_instances",
        "azure.app_service" => "azure_app_service",
        "azure.functions" => "azure_functions",
        "azure.vm" => "azure_vm",
        "azure.aks" => "azure_aks",
        other => other,
    }
}

/// A resource's `cloud.platform` by its one name.
pub fn platform_of(attributes: &[KeyValue]) -> Option<&str> {
    text_label(attributes, "cloud.platform").map(normalize_platform)
}

/// `getCloudProviderLabel`.
pub fn provider_label(provider: &str) -> &str {
    match provider {
        "aws" => "AWS",
        "gcp" => "Google Cloud",
        "azure" => "Azure",
        other => other,
    }
}

/// An App Platforms environment: a platform, an account and a region, whatever runs there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudEnvironment {
    /// The platform.
    pub platform: &'static ManagedPlatform,
    /// `cloud.provider`, else the platform's.
    pub provider: String,
    /// `cloud.account.id`.
    pub account_id: Option<String>,
    /// `cloud.region`.
    pub region: Option<String>,
}

impl CloudEnvironment {
    /// The environment a resource runs in; none on a platform that is not managed: a
    /// machine is a host, and a Kubernetes cluster itself.
    pub fn of(attributes: &[KeyValue]) -> Option<Self> {
        let platform = managed_platform(platform_of(attributes)?)?;
        let text = |key: &str| text_label(attributes, key).map(str::to_string);
        Some(Self {
            platform,
            provider: text("cloud.provider").unwrap_or_else(|| platform.provider.to_string()),
            account_id: text("cloud.account.id"),
            region: text("cloud.region"),
        })
    }

    /// `buildCloudEnvironmentKey`: what finds it. An account or a region nobody said keeps
    /// its place, empty.
    pub fn key(&self) -> String {
        format!(
            "{}|{}|{}",
            self.platform.platform,
            self.account_id.as_deref().unwrap_or_default(),
            self.region.as_deref().unwrap_or_default()
        )
    }

    /// `buildCloudEnvironmentName`: "AWS ECS · us-east-1 · 123456789012".
    pub fn name(&self) -> String {
        [
            Some(self.platform.label),
            self.region.as_deref(),
            self.account_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

/// `isCloudConnectionDeliveredResource`: what a cloud connection read or streamed itself,
/// and not a running workload's own telemetry.
fn is_delivered_by_a_connection(attributes: &[KeyValue]) -> bool {
    text_label(attributes, "oneuptime.cloud.connection.id").is_some()
}

/// `shortenEcsTaskArn`: a task's or a cluster's own name, off the end of its ARN.
fn shorten_ecs_arn(value: &str) -> &str {
    if !value.starts_with("arn:") {
        return value;
    }
    value
        .rsplit_once('/')
        .map(|(_, name)| name)
        .filter(|name| !name.is_empty())
        .unwrap_or(value)
}

/// `resolveCloudInstanceName`: the task, replica or instance a resource's telemetry is of;
/// none for what a cloud connection delivered, which is no running instance's.
pub fn instance_name(attributes: &[KeyValue]) -> Option<String> {
    if is_delivered_by_a_connection(attributes) {
        return None;
    }
    [
        "aws.ecs.task.id",
        "aws.ecs.task.arn",
        "faas.instance",
        "azure.container_app.instance.id",
        "azure.app_service.instance.id",
        "service.instance.id",
        "container.id",
        "host.id",
        "host.name",
    ]
    .into_iter()
    .find_map(|key| {
        let value = text_label(attributes, key)?;
        Some(if key == "aws.ecs.task.arn" {
            shorten_ecs_arn(value).to_string()
        } else {
            value.to_string()
        })
    })
}

/// `CLOUD_APP_FIELD_MAX_LENGTH`.
const FIELD_MAX_LENGTH: usize = 100;
/// `CLOUD_APP_IMAGE_MAX_LENGTH`.
const IMAGE_MAX_LENGTH: usize = 500;
/// `CLOUD_APP_ATTRIBUTE_VALUE_MAX_LENGTH`.
const ATTRIBUTE_VALUE_MAX_LENGTH: usize = 1000;
/// `CLOUD_APP_PROVIDER_RESOURCE_ID_MAX_LENGTH`.
const PROVIDER_RESOURCE_ID_MAX_LENGTH: usize = 1024;

fn length(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `isTrackableVersion`: a version that tells one deploy from the next.
pub fn is_trackable_version(version: &str) -> bool {
    let version = trim_js(version);
    !version.is_empty()
        && length(version) <= 200
        && ![
            "unknown",
            "undefined",
            "null",
            "none",
            "n/a",
            "latest",
            "dev",
            "development",
            "local",
            "snapshot",
            "0.0.0",
        ]
        .contains(&version.to_lowercase().as_str())
}

/// An SDK's name for a service nobody named is no app's.
fn is_unknown_service_name(name: &str) -> bool {
    name.to_lowercase().starts_with("unknown_service")
}

/// The app a resource runs, and its revision (`CloudAppIdentity`).
#[derive(Debug, Clone, PartialEq)]
pub struct CloudAppIdentity {
    /// `name`.
    pub name: String,
    /// `groupName`: an ECS cluster, an Elastic Beanstalk environment, a deployment slot.
    pub group_name: Option<String>,
    /// `telemetryAttributes`: what filters the app's telemetry.
    pub telemetry_attributes: Map<String, Value>,
    /// `appKey`: what finds the app in its environment.
    pub app_key: String,
    /// `serviceName`.
    pub service_name: Option<String>,
    /// `revision`.
    pub revision: Option<String>,
    /// `revisionAttribute`.
    pub revision_attribute: Option<&'static str>,
    /// `serviceVersion`.
    pub service_version: Option<String>,
    /// `image`.
    pub image: Option<String>,
    /// `providerResourceId`.
    pub provider_resource_id: Option<String>,
}

/// `buildCloudAppKey`.
fn app_key(name_attribute: &str, name: &str, group: Option<(&str, &str)>) -> String {
    let (group_attribute, group_name) = group.unwrap_or_default();
    let parts = json!([name_attribute, name, group_attribute, group_name]).to_string();
    let digest = hex::encode(Sha256::digest(parts.as_bytes()));
    digest[..40].to_string()
}

/// `resolveCloudAppIdentity`: none when the resource names no app of its platform, or is
/// what a cloud connection delivered.
pub fn app_identity(
    platform: &ManagedPlatform,
    attributes: &[KeyValue],
) -> Option<CloudAppIdentity> {
    if is_delivered_by_a_connection(attributes) {
        return None;
    }
    let first = |keys: &'static [&'static str], accepts: &dyn Fn(&str, &str) -> bool| {
        keys.iter().find_map(|key| {
            let value = text_label(attributes, key)?;
            accepts(key, value).then_some((*key, value))
        })
    };
    let is_revision =
        |_: &str, value: &str| is_trackable_version(value) && length(value) <= FIELD_MAX_LENGTH;
    let (name_attribute, raw_name) = first(platform.app_attributes, &|key, value| {
        key != "service.name" || !is_unknown_service_name(value)
    })?;
    let group = first(platform.app_group_attributes, &|_, _| true);
    let mut telemetry_attributes = Map::new();
    for (key, value) in [Some((name_attribute, raw_name)), group]
        .into_iter()
        .flatten()
    {
        if length(value) <= ATTRIBUTE_VALUE_MAX_LENGTH {
            telemetry_attributes.insert(key.to_string(), Value::String(value.to_string()));
        }
    }
    let revision = first(platform.revision_attributes, &is_revision);
    Some(CloudAppIdentity {
        name: clamp_text(raw_name, FIELD_MAX_LENGTH),
        group_name: group.map(|(key, value)| {
            let value = if key == "aws.ecs.cluster.arn" {
                shorten_ecs_arn(value)
            } else {
                value
            };
            clamp_text(value, FIELD_MAX_LENGTH)
        }),
        telemetry_attributes,
        app_key: app_key(name_attribute, raw_name, group),
        service_name: text_label(attributes, "service.name")
            .filter(|name| !is_unknown_service_name(name))
            .map(|name| clamp_text(name, FIELD_MAX_LENGTH)),
        revision: revision.map(|(_, value)| value.to_string()),
        revision_attribute: revision.map(|(key, _)| key),
        service_version: text_label(attributes, "service.version")
            .filter(|version| is_revision("", version))
            .map(str::to_string),
        image: text_label(attributes, "container.image.name").map(|name| {
            let image = match text_label(attributes, "container.image.tag") {
                Some(tag) => format!("{name}:{tag}"),
                None => name.to_string(),
            };
            clamp_text(&image, IMAGE_MAX_LENGTH)
        }),
        provider_resource_id: text_label(attributes, "cloud.resource_id")
            .filter(|id| length(id) <= PROVIDER_RESOURCE_ID_MAX_LENGTH)
            .map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::AnyValue;

    fn attributes(pairs: &[(&str, &str)]) -> Vec<KeyValue> {
        pairs
            .iter()
            .map(|(key, value)| KeyValue {
                key: (*key).to_string(),
                value: AnyValue::String((*value).to_string()),
            })
            .collect()
    }

    #[test]
    fn an_environment_is_a_platform_an_account_and_a_region() -> Result<(), String> {
        let ecs = CloudEnvironment::of(&attributes(&[
            ("cloud.platform", "aws_ecs"),
            ("cloud.account.id", "123456789012"),
            ("cloud.region", "us-east-1"),
            ("service.name", "checkout"),
        ]))
        .ok_or("ECS")?;
        assert_eq!(ecs.key(), "aws_ecs|123456789012|us-east-1");
        assert_eq!(ecs.name(), "AWS ECS · us-east-1 · 123456789012");
        assert_eq!(ecs.provider, "aws");
        // Azure's Node detector writes its platforms with a dot, and no account or region.
        let container_apps =
            CloudEnvironment::of(&attributes(&[("cloud.platform", "azure.container_apps")]))
                .ok_or("Container Apps")?;
        assert_eq!(container_apps.key(), "azure_container_apps||");
        assert_eq!(container_apps.name(), "Azure Container Apps");
        assert_eq!(container_apps.provider, "azure");
        for platform in ["aws_ec2", "aws_lambda", "gcp_kubernetes_engine", "AWS_ECS"] {
            assert_eq!(
                CloudEnvironment::of(&attributes(&[("cloud.platform", platform)])),
                None,
                "{platform}"
            );
        }
        Ok(())
    }

    #[test]
    fn an_app_is_named_as_its_platform_names_it() -> Result<(), String> {
        let ecs = managed_platform("aws_ecs").ok_or("ECS")?;
        let resource = attributes(&[
            ("aws.ecs.task.family", "checkout"),
            ("aws.ecs.task.revision", "42"),
            (
                "aws.ecs.cluster.arn",
                "arn:aws:ecs:us-east-1:123456789012:cluster/production",
            ),
            ("service.name", "checkout-api"),
            ("service.version", "2.3.1"),
            ("container.image.name", "registry.example.com/checkout"),
            ("container.image.tag", "2.3.1"),
            (
                "cloud.resource_id",
                "arn:aws:ecs:us-east-1:123456789012:task/1",
            ),
        ]);
        let app = app_identity(ecs, &resource).ok_or("the app")?;
        assert_eq!(app.name, "checkout");
        assert_eq!(app.group_name.as_deref(), Some("production"));
        assert_eq!(app.service_name.as_deref(), Some("checkout-api"));
        assert_eq!(app.revision.as_deref(), Some("42"));
        assert_eq!(app.revision_attribute, Some("aws.ecs.task.revision"));
        assert_eq!(app.service_version.as_deref(), Some("2.3.1"));
        assert_eq!(
            app.image.as_deref(),
            Some("registry.example.com/checkout:2.3.1")
        );
        assert_eq!(
            Value::Object(app.telemetry_attributes),
            json!({
                "aws.ecs.task.family": "checkout",
                "aws.ecs.cluster.arn": "arn:aws:ecs:us-east-1:123456789012:cluster/production",
            })
        );
        // What Node's `buildCloudAppKey` makes of the same app.
        assert_eq!(app.app_key, "60ba695aa5104f908dff2af5649e660372949869");
        let elsewhere = attributes(&[
            ("aws.ecs.task.family", "checkout"),
            (
                "aws.ecs.cluster.arn",
                "arn:aws:ecs:us-east-1:123456789012:cluster/staging",
            ),
        ]);
        let other = app_identity(ecs, &elsewhere).ok_or("the other app")?;
        assert_ne!(other.app_key, app.app_key);
        Ok(())
    }

    #[test]
    fn a_service_nobody_named_and_what_a_connection_delivered_are_no_apps() -> Result<(), String> {
        let app_runner = managed_platform("aws_app_runner").ok_or("App Runner")?;
        assert_eq!(
            app_identity(
                app_runner,
                &attributes(&[("service.name", "unknown_service:node")])
            ),
            None
        );
        let delivered = attributes(&[
            ("service.name", "checkout"),
            ("oneuptime.cloud.connection.id", "c-1"),
            ("host.name", "ip-10-0-0-1"),
        ]);
        assert_eq!(app_identity(app_runner, &delivered), None);
        assert_eq!(instance_name(&delivered), None);
        // A version that tells no deploy from the next is no revision.
        let latest = attributes(&[("service.name", "checkout"), ("service.version", "latest")]);
        let app = app_identity(app_runner, &latest).ok_or("the app")?;
        assert_eq!(app.revision, None);
        assert_eq!(app.service_version, None);
        Ok(())
    }

    #[test]
    fn an_instance_is_the_task_the_replica_or_the_machine() {
        assert_eq!(
            instance_name(&attributes(&[
                ("service.instance.id", "pod-1"),
                (
                    "aws.ecs.task.arn",
                    "arn:aws:ecs:us-east-1:123456789012:task/production/0f1e2d3c",
                ),
            ]))
            .as_deref(),
            Some("0f1e2d3c")
        );
        assert_eq!(
            instance_name(&attributes(&[("faas.instance", "0087244a")])).as_deref(),
            Some("0087244a")
        );
        assert_eq!(instance_name(&attributes(&[("service.name", "x")])), None);
    }
}
