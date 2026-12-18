//! What a read of an AWS account reads from CloudWatch, and which resource each series it reads
//! is about (Node's `Types/Cloud/CloudKeyMetrics.ts`, AWS part, and the CloudWatch rules of
//! `Types/Cloud/CloudResourceCatalog.ts`).
//!
//! Per namespace, its key metrics: the one statistic read (GetMetricData is charged per metric
//! and statistic), the period, and the series it is read from. A namespace's first metric (or
//! its probe metrics) is the one a sweep asks whether the namespace has resources in a Region.
//!
//! Per namespace, its resource rules, tried in order: the dimensions that identify a resource,
//! those that make a series another resource's, the values a series must hold, and how the
//! resource is named and what its ARN is.
//!
//! Both are `aws_catalog.json`, written from the TypeScript the Dashboard reads by
//! `Scripts/RustCodegen/GenerateCloudReadCatalog.js`. A rule's name and ARN are templates of its
//! dimensions there, but for the few the TypeScript takes apart, which [`custom_name`] and
//! [`custom_arn`] spell out; the script also writes the series a test holds the resolver to.

use ou_model_hooks::js;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// The period most key metrics are read at, in seconds (`AWS_DEFAULT_PERIOD_SECONDS`).
pub const DEFAULT_PERIOD_SECONDS: i64 = 300;

/// The Regions a connection reads when it names none (`AWS_ALL_COMMERCIAL_REGIONS`): every
/// commercial Region, those every account has and those an account opts in to. A Region the
/// account has not opted in to answers as an unknown credential and is skipped.
pub const ALL_COMMERCIAL_REGIONS: [&str; 34] = [
    "us-east-1",
    "us-east-2",
    "us-west-1",
    "us-west-2",
    "ca-central-1",
    "sa-east-1",
    "eu-west-1",
    "eu-west-2",
    "eu-west-3",
    "eu-central-1",
    "eu-north-1",
    "ap-south-1",
    "ap-northeast-1",
    "ap-northeast-2",
    "ap-northeast-3",
    "ap-southeast-1",
    "ap-southeast-2",
    "af-south-1",
    "ap-east-1",
    "ap-east-2",
    "ap-south-2",
    "ap-southeast-3",
    "ap-southeast-4",
    "ap-southeast-5",
    "ap-southeast-6",
    "ap-southeast-7",
    "ca-west-1",
    "eu-central-2",
    "eu-south-1",
    "eu-south-2",
    "il-central-1",
    "me-central-1",
    "me-south-1",
    "mx-central-1",
];

/// One key metric of a namespace (`AwsKeyMetric`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsKeyMetric {
    /// CloudWatch's name for it.
    pub metric_name: String,
    /// The one statistic it is read with ("Average", "Sum", "Maximum", "Minimum",
    /// "SampleCount").
    pub statistic: String,
    /// CloudWatch's unit, as the stored metric carries it.
    pub unit: String,
    /// What it is about, for a resource's Metrics card.
    pub group: String,
    /// Seconds per datapoint, and how often it is read: each period has a cursor of its own.
    pub period_seconds: i64,
    /// The first stream template whose filters carry it; none for a metric no stream writes.
    pub streamed_since: Option<i64>,
    /// Only the series whose named dimensions hold one of these values, or do not carry the
    /// dimension, are this metric's.
    #[serde(default)]
    pub only_dimension_values: BTreeMap<String, Vec<String>>,
    /// Only some resources report it, and this is the condition.
    #[serde(default)]
    pub only_when: Option<String>,
    /// Only resources of these types report it.
    #[serde(default)]
    pub only_types: Option<Vec<String>>,
}

/// A namespace's key metrics (`AwsNamespaceKeyMetrics`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsNamespaceKeyMetrics {
    /// The namespace, as CloudWatch spells it: "AWS/EC2".
    pub namespace: String,
    /// Read only in this Region (CloudFront and Route 53 health checks publish to us-east-1).
    #[serde(default)]
    pub only_region: Option<String>,
    /// Listed without `RecentlyActive`: every series of the last two weeks, for a namespace
    /// whose metrics are published a few times a day.
    #[serde(default)]
    pub is_listed_when_quiet: bool,
    /// The metrics a sweep asks for, in turn, when its first metric is not one every resource
    /// of it reports.
    #[serde(default)]
    pub probe_metric_names: Vec<String>,
    /// Its key metrics, in order.
    pub metrics: Vec<AwsKeyMetric>,
}

/// How a rule spells a resource's name or ARN: a template of its parts, or a function of its
/// own ([`custom_name`], [`custom_arn`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spelling {
    /// `{partition}`, `{region}`, `{account}` and `{dim:<Name>}` put in place.
    #[serde(default)]
    pub template: Option<String>,
    /// For an ARN: the dimensions without which there is none.
    #[serde(default)]
    pub needs: Vec<String>,
    /// The TypeScript does more than put values in place.
    #[serde(default)]
    pub custom: bool,
}

/// Which resource a CloudWatch series is about (`AwsCloudWatchResourceRule`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsResourceRule {
    /// The CloudWatch namespace.
    pub namespace: String,
    /// The resource type it files the series under.
    #[serde(rename = "type")]
    pub resource_type: String,
    /// Every one must be on the series for it to be this resource's.
    pub identity_dimensions: Vec<String>,
    /// The rule does not apply to a series carrying any of these.
    #[serde(default)]
    pub excluded_dimensions: Vec<String>,
    /// It applies only to a series whose these dimensions hold exactly these values, whatever
    /// their case.
    #[serde(default)]
    pub required_dimension_values: BTreeMap<String, String>,
    /// What the ARN needs besides the dimensions: "regional", "global", "account-global", or
    /// the Region and the account.
    #[serde(default)]
    pub arn_scope: Option<String>,
    /// Its name; the first identity dimension's value without one.
    #[serde(default)]
    pub name: Option<Spelling>,
    /// Its ARN; none without one.
    #[serde(default)]
    pub arn: Option<Spelling>,
}

/// What an ARN is made of besides the dimensions (`AwsArnContext`).
#[derive(Debug, Clone, Copy)]
pub struct ArnContext<'a> {
    /// "aws", "aws-cn" or "aws-us-gov".
    pub partition: &'a str,
    /// The series' Region.
    pub region: &'a str,
    /// The series' account.
    pub account_id: &'a str,
}

impl AwsResourceRule {
    /// The resource's name, from its dimensions (`getName`, or the first identity dimension's
    /// value). Not trimmed.
    pub fn name_of(&self, dimensions: &BTreeMap<String, String>) -> String {
        match &self.name {
            Some(Spelling { custom: true, .. }) => custom_name(self, dimensions),
            Some(Spelling {
                template: Some(template),
                ..
            }) => fill(template, dimensions, None),
            _ => self
                .identity_dimensions
                .first()
                .and_then(|name| dimensions.get(name))
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// The resource's ARN from its dimensions and `context` (`getArn`): none without a way to
    /// spell one, or without a dimension it needs. The caller checks the scope's parts are
    /// known.
    pub fn arn_of(
        &self,
        dimensions: &BTreeMap<String, String>,
        context: ArnContext<'_>,
    ) -> Option<String> {
        let spelling = self.arn.as_ref()?;
        if spelling.custom {
            return custom_arn(self, dimensions, context);
        }
        let template = spelling.template.as_deref()?;
        let missing = spelling
            .needs
            .iter()
            .any(|name| dimensions.get(name).is_none_or(String::is_empty));
        if missing {
            return None;
        }
        Some(fill(template, dimensions, Some(context)))
    }
}

/// A template with its parts put in place; a dimension the series lacks is empty, as the
/// TypeScript's `dimension()` reads it.
fn fill(
    template: &str,
    dimensions: &BTreeMap<String, String>,
    context: Option<ArnContext<'_>>,
) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        let value = match (name, context) {
            ("partition", Some(context)) => context.partition,
            ("region", Some(context)) => context.region,
            ("account", Some(context)) => context.account_id,
            _ => name
                .strip_prefix("dim:")
                .and_then(|dimension| dimensions.get(dimension))
                .map_or("", String::as_str),
        };
        out.push_str(value);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// `app/checkout/50dc6c495c0c9188` → `checkout` (`elbV2Name`).
fn elb_v2_name(value: &str) -> String {
    let parts: Vec<&str> = value.split('/').collect();
    match parts.as_slice() {
        [_, name, _] if !name.is_empty() => (*name).to_string(),
        _ => value.to_string(),
    }
}

/// `arn:aws:states:us-east-1:123456789012:stateMachine:Orders` → `Orders` (`arnTail`).
fn arn_tail(value: &str) -> String {
    let cut = value.rfind(':').max(value.rfind('/'));
    match cut {
        Some(cut) if cut < value.len() - 1 => value[cut + 1..].to_string(),
        _ => value.to_string(),
    }
}

fn dimension<'a>(dimensions: &'a BTreeMap<String, String>, name: &str) -> &'a str {
    dimensions.get(name).map_or("", String::as_str)
}

/// The names the TypeScript takes apart: a load balancer's from its `app/<name>/<id>`, a state
/// machine's and a certificate's from their ARN.
pub fn custom_name(rule: &AwsResourceRule, dimensions: &BTreeMap<String, String>) -> String {
    match rule.resource_type.as_str() {
        "AWS::ElasticLoadBalancingV2::LoadBalancer" => {
            elb_v2_name(dimension(dimensions, "LoadBalancer"))
        }
        "AWS::StepFunctions::StateMachine" => arn_tail(dimension(dimensions, "StateMachineArn")),
        "AWS::CertificateManager::Certificate" => arn_tail(dimension(dimensions, "CertificateArn")),
        _ => rule
            .identity_dimensions
            .first()
            .map(|name| dimension(dimensions, name).to_string())
            .unwrap_or_default(),
    }
}

/// The ARNs the TypeScript spells another way: a SageMaker endpoint's name in lower case.
pub fn custom_arn(
    rule: &AwsResourceRule,
    dimensions: &BTreeMap<String, String>,
    context: ArnContext<'_>,
) -> Option<String> {
    match rule.resource_type.as_str() {
        "AWS::SageMaker::Endpoint" => Some(format!(
            "arn:{}:sagemaker:{}:{}:endpoint/{}",
            context.partition,
            context.region,
            context.account_id,
            dimension(dimensions, "EndpointName").to_lowercase()
        )),
        _ => None,
    }
}

/// "aws-cn" for a China Region, "aws-us-gov" for GovCloud, else "aws"
/// (`getAwsPartitionForRegion`).
pub fn partition_for_region(region: &str) -> &'static str {
    let value = js::trim(region).to_lowercase();
    if value.starts_with("cn-") {
        "aws-cn"
    } else if value.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    key_metrics: Vec<AwsNamespaceKeyMetrics>,
    resource_rules: Vec<AwsResourceRule>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("aws_catalog.json")).unwrap_or_else(|error| {
        tracing::error!("The AWS read catalog could not be read: {error}");
        Catalog::default()
    })
});

/// Every namespace a read reads, in order (`AWS_KEY_METRICS`).
pub fn key_metrics() -> &'static [AwsNamespaceKeyMetrics] {
    &CATALOG.key_metrics
}

/// Every resource rule, in order (`AWS_CLOUDWATCH_RESOURCE_RULES`).
pub fn resource_rules() -> &'static [AwsResourceRule] {
    &CATALOG.resource_rules
}

/// A namespace's key metrics, whatever its case (`getAwsKeyMetrics`).
pub fn namespace_key_metrics(namespace: &str) -> Option<&'static AwsNamespaceKeyMetrics> {
    let wanted = js::trim(namespace).to_lowercase();
    key_metrics()
        .iter()
        .find(|entry| entry.namespace.to_lowercase() == wanted)
}

/// The metrics a sweep asks for, in order, whether the namespace has resources in a Region:
/// its probe metrics, else its first metric (`getAwsProbeMetricNames`).
pub fn probe_metric_names(entry: &AwsNamespaceKeyMetrics) -> Vec<&str> {
    if entry.probe_metric_names.is_empty() {
        entry
            .metrics
            .first()
            .map(|metric| vec![metric.metric_name.as_str()])
            .unwrap_or_default()
    } else {
        entry
            .probe_metric_names
            .iter()
            .map(String::as_str)
            .collect()
    }
}

/// The stored name of a CloudWatch metric, as the receivers write it
/// (`getAwsStoredMetricName`): "amazonaws.com/AWS/EC2/CPUUtilization".
pub fn stored_metric_name(namespace: &str, metric_name: &str) -> String {
    format!("amazonaws.com/{namespace}/{metric_name}")
}

/// A namespace's key metric by its name, whatever its case (`getAwsKeyMetric`).
pub fn key_metric(namespace: &str, metric_name: &str) -> Option<&'static AwsKeyMetric> {
    let wanted = js::trim(metric_name).to_lowercase();
    namespace_key_metrics(namespace)?
        .metrics
        .iter()
        .find(|metric| metric.metric_name.to_lowercase() == wanted)
}

/// Whether a series of the metric, on these dimensions, is one it is read from
/// (`isAwsKeyMetricSeries`): each whose named dimensions are missing or hold one of their
/// values.
pub fn is_key_metric_series(metric: &AwsKeyMetric, dimensions: &BTreeMap<String, String>) -> bool {
    metric.only_dimension_values.iter().all(|(name, values)| {
        dimensions
            .get(name)
            .filter(|value| !value.is_empty())
            .is_none_or(|value| values.contains(value))
    })
}

/// The rules of a namespace, in the order they are tried (`getAwsCloudWatchRulesForNamespace`).
pub fn rules_for_namespace(namespace: &str) -> Vec<&'static AwsResourceRule> {
    let wanted = js::trim(namespace).to_lowercase();
    resource_rules()
        .iter()
        .filter(|rule| rule.namespace.to_lowercase() == wanted)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dimensions(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn the_catalog_holds_every_namespace_and_rule() {
        assert!(key_metrics().len() >= 40, "{}", key_metrics().len());
        assert!(resource_rules().len() >= 50, "{}", resource_rules().len());
        let ec2 = namespace_key_metrics("aws/ec2");
        assert_eq!(
            ec2.and_then(|entry| entry.metrics.first())
                .map(|metric| (metric.metric_name.as_str(), metric.statistic.as_str())),
            Some(("CPUUtilization", "Average"))
        );
        assert_eq!(
            key_metric("AWS/EC2", "cpuutilization").map(|metric| metric.period_seconds),
            Some(DEFAULT_PERIOD_SECONDS)
        );
        // Every period a key metric is read at is one a window knows.
        for entry in key_metrics() {
            for metric in &entry.metrics {
                assert!(
                    [300, 3600, 86400].contains(&metric.period_seconds),
                    "{} {}",
                    entry.namespace,
                    metric.metric_name
                );
            }
        }
    }

    #[test]
    fn a_sweep_asks_the_probe_metrics_in_turn() {
        let mq = namespace_key_metrics("AWS/AmazonMQ");
        assert_eq!(
            mq.map(probe_metric_names),
            Some(vec!["CpuUtilization", "SystemCpuUtilization"])
        );
        let ec2 = namespace_key_metrics("AWS/EC2");
        assert_eq!(ec2.map(probe_metric_names), Some(vec!["CPUUtilization"]));
    }

    #[test]
    fn a_series_is_a_metrics_only_where_its_named_dimensions_allow() {
        let metric = AwsKeyMetric {
            metric_name: "ReceivedPackets".to_string(),
            statistic: "Sum".to_string(),
            unit: "Count".to_string(),
            group: "Network".to_string(),
            period_seconds: 300,
            streamed_since: Some(2),
            only_dimension_values: BTreeMap::from([(
                "Engine".to_string(),
                vec!["Stateless".to_string(), "System".to_string()],
            )]),
            only_when: None,
            only_types: None,
        };
        assert!(is_key_metric_series(&metric, &dimensions(&[])));
        assert!(is_key_metric_series(
            &metric,
            &dimensions(&[("Engine", "System")])
        ));
        assert!(is_key_metric_series(
            &metric,
            &dimensions(&[("Engine", "")])
        ));
        assert!(!is_key_metric_series(
            &metric,
            &dimensions(&[("Engine", "Firewall")])
        ));
    }

    #[test]
    fn names_and_arns_the_typescript_takes_apart() {
        assert_eq!(elb_v2_name("app/checkout/50dc6c495c0c9188"), "checkout");
        assert_eq!(elb_v2_name("checkout"), "checkout");
        assert_eq!(elb_v2_name("app//50dc"), "app//50dc");
        assert_eq!(
            arn_tail("arn:aws:states:us-east-1:123456789012:stateMachine:Orders"),
            "Orders"
        );
        assert_eq!(arn_tail("orders/"), "orders/");
        assert_eq!(arn_tail("plain"), "plain");
        assert_eq!(partition_for_region(" CN-north-1"), "aws-cn");
        assert_eq!(partition_for_region("us-gov-west-1"), "aws-us-gov");
        assert_eq!(partition_for_region("eu-west-1"), "aws");
    }

    #[test]
    fn a_template_puts_each_part_in_place() {
        let context = ArnContext {
            partition: "aws",
            region: "eu-west-1",
            account_id: "210987654321",
        };
        assert_eq!(
            fill(
                "arn:{partition}:ec2:{region}:{account}:instance/{dim:InstanceId}",
                &dimensions(&[("InstanceId", "i-1")]),
                Some(context)
            ),
            "arn:aws:ec2:eu-west-1:210987654321:instance/i-1"
        );
        assert_eq!(
            fill(
                "{dim:ServiceName} ({dim:ClusterName})",
                &dimensions(&[]),
                None
            ),
            " ()"
        );
    }
}
