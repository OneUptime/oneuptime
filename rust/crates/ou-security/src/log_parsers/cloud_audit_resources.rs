//! The cloud resources a CloudTrail record is about, by the ARN their Cloud Resource keeps
//! (`CloudAuditResources.ts`, AWS part, #9779).
//!
//! CloudTrail lists some of them in `resources[].ARN` and names the rest in the call's own
//! parameters - a bucket by `bucketName`, an instance by its id, a function by its name - and
//! in what AWS answered. Each becomes the ARN the resource's own row got: as AWS writes it,
//! or built from a name or an id the way the cloud catalog builds it
//! (`CloudResourceCatalog.ts`'s CloudWatch rules, through `resolveCloudMonitoredResource`) or
//! the inventory builds a VPC's, a subnet's, a security group's and an EKS cluster's. A bare
//! name is never named: it becomes an ARN only with the account and Region of the record.
//! Every value was written outside OneUptime, so each walk is bounded.

use std::collections::BTreeMap;

use super::helpers::{
    get_azure_resource_id_key, is_cloud_resource_id_like, MAX_EVENT_RESOURCE_IDS,
    MAX_RESOURCE_ID_LENGTH,
};
use super::js::{js_len, js_lower, js_trim};
use super::json::{js_to_string, JsObject, JsValue};

/// The most cloud resources one record names among its observables.
pub const MAX_CLOUD_AUDIT_RESOURCE_IDS: usize = MAX_EVENT_RESOURCE_IDS;

const MAX_WALK_DEPTH: usize = 8;
const MAX_WALK_VALUES: usize = 500;
const MAX_WALK_NODES: usize = 2000;

/// `CLOUD_MONITORED_RESOURCE_MAX_VALUE_LENGTH`.
const MAX_DIMENSION_VALUE_LENGTH: usize = 1024;

// `text(value)`: a scalar as trimmed text; empty for an object or nothing.
fn text(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Null) | Some(JsValue::Array(_)) | Some(JsValue::Object(_)) => {
            String::new()
        }
        Some(scalar) => js_trim(&js_to_string(scalar)).to_owned(),
    }
}

// The ids collected for one record: each once, in order, at most the cap.
#[derive(Default)]
struct ResourceIds {
    ids: Vec<String>,
}

impl ResourceIds {
    fn add(&mut self, id: Option<String>) {
        let Some(id) = id else {
            return;
        };
        let value = js_trim(&id);

        if value.is_empty()
            || js_len(value) > MAX_RESOURCE_ID_LENGTH
            || self.ids.len() >= MAX_CLOUD_AUDIT_RESOURCE_IDS
            || !is_cloud_resource_id_like(value)
            || self.ids.iter().any(|existing| existing == value)
        {
            return;
        }

        self.ids.push(value.to_owned());
    }

    fn is_full(&self) -> bool {
        self.ids.len() >= MAX_CLOUD_AUDIT_RESOURCE_IDS
    }
}

/// Where a record was written: the account and Region a name is completed with.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CloudTrailPlace {
    /// The account.
    pub account_id: String,
    /// The Region.
    pub region: String,
}

// ---------------------------------------------------------------------------
// The cloud catalog's AWS rules (CloudResourceCatalog.ts)
// ---------------------------------------------------------------------------

/// Where an ARN of a rule is: in an account and a Region, or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArnScope {
    AccountRegional,
    Regional,
    AccountGlobal,
    Global,
}

/// What a rule's ARN is built from.
struct ArnContext<'a> {
    partition: &'static str,
    region: &'a str,
    account_id: &'a str,
    dimensions: &'a [(String, String)],
}

impl ArnContext<'_> {
    fn dimension(&self, key: &str) -> &str {
        self.dimensions
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    }

    fn arn(&self, service: &str, resource: &str) -> String {
        format!(
            "arn:{}:{service}:{}:{}:{resource}",
            self.partition, self.region, self.account_id
        )
    }
}

/// One of the catalog's CloudWatch rules: a namespace, the resource type it discovers, the
/// dimensions that name it, and how its ARN is built.
struct AwsRule {
    namespace: &'static str,
    resource_type: &'static str,
    identity_dimensions: &'static [&'static str],
    required_dimension_values: &'static [(&'static str, &'static str)],
    excluded_dimensions: &'static [&'static str],
    arn_scope: ArnScope,
    get_arn: Option<fn(&ArnContext<'_>) -> Option<String>>,
}

const fn rule(
    namespace: &'static str,
    resource_type: &'static str,
    identity_dimensions: &'static [&'static str],
    get_arn: Option<fn(&ArnContext<'_>) -> Option<String>>,
) -> AwsRule {
    AwsRule {
        namespace,
        resource_type,
        identity_dimensions,
        required_dimension_values: &[],
        excluded_dimensions: &[],
        arn_scope: ArnScope::AccountRegional,
        get_arn,
    }
}

const fn excluding(mut rule: AwsRule, excluded: &'static [&'static str]) -> AwsRule {
    rule.excluded_dimensions = excluded;
    rule
}

const fn scoped(mut rule: AwsRule, scope: ArnScope) -> AwsRule {
    rule.arn_scope = scope;
    rule
}

const fn requiring(mut rule: AwsRule, values: &'static [(&'static str, &'static str)]) -> AwsRule {
    rule.required_dimension_values = values;
    rule
}

/// The catalog's AWS rules, in its order (`AWS_CLOUDWATCH_RESOURCE_RULES`).
const AWS_RULES: &[AwsRule] = &[
    rule(
        "AWS/EC2",
        "AWS::EC2::Instance",
        &["InstanceId"],
        Some(|c| Some(c.arn("ec2", &format!("instance/{}", c.dimension("InstanceId"))))),
    ),
    excluding(
        rule(
            "AWS/EC2",
            "AWS::AutoScaling::AutoScalingGroup",
            &["AutoScalingGroupName"],
            None,
        ),
        &["InstanceId"],
    ),
    rule(
        "AWS/AutoScaling",
        "AWS::AutoScaling::AutoScalingGroup",
        &["AutoScalingGroupName"],
        None,
    ),
    rule(
        "AWS/EBS",
        "AWS::EC2::Volume",
        &["VolumeId"],
        Some(|c| Some(c.arn("ec2", &format!("volume/{}", c.dimension("VolumeId"))))),
    ),
    rule(
        "AWS/ELB",
        "AWS::ElasticLoadBalancing::LoadBalancer",
        &["LoadBalancerName"],
        Some(|c| {
            Some(c.arn(
                "elasticloadbalancing",
                &format!("loadbalancer/{}", c.dimension("LoadBalancerName")),
            ))
        }),
    ),
    rule(
        "AWS/ApplicationELB",
        "AWS::ElasticLoadBalancingV2::LoadBalancer",
        &["LoadBalancer"],
        Some(|c| {
            Some(c.arn(
                "elasticloadbalancing",
                &format!("loadbalancer/{}", c.dimension("LoadBalancer")),
            ))
        }),
    ),
    rule(
        "AWS/NetworkELB",
        "AWS::ElasticLoadBalancingV2::LoadBalancer",
        &["LoadBalancer"],
        Some(|c| {
            Some(c.arn(
                "elasticloadbalancing",
                &format!("loadbalancer/{}", c.dimension("LoadBalancer")),
            ))
        }),
    ),
    rule(
        "AWS/GatewayELB",
        "AWS::ElasticLoadBalancingV2::LoadBalancer",
        &["LoadBalancer"],
        Some(|c| {
            Some(c.arn(
                "elasticloadbalancing",
                &format!("loadbalancer/{}", c.dimension("LoadBalancer")),
            ))
        }),
    ),
    rule(
        "AWS/NATGateway",
        "AWS::EC2::NatGateway",
        &["NatGatewayId"],
        Some(|c| {
            Some(c.arn(
                "ec2",
                &format!("natgateway/{}", c.dimension("NatGatewayId")),
            ))
        }),
    ),
    rule(
        "AWS/TransitGateway",
        "AWS::EC2::TransitGateway",
        &["TransitGateway"],
        Some(|c| {
            Some(c.arn(
                "ec2",
                &format!("transit-gateway/{}", c.dimension("TransitGateway")),
            ))
        }),
    ),
    rule(
        "AWS/VPN",
        "AWS::EC2::VPNConnection",
        &["VpnId"],
        Some(|c| Some(c.arn("ec2", &format!("vpn-connection/{}", c.dimension("VpnId"))))),
    ),
    rule(
        "AWS/DX",
        "AWS::DirectConnect::Connection",
        &["ConnectionId"],
        Some(|c| {
            Some(c.arn(
                "directconnect",
                &format!("dxcon/{}", c.dimension("ConnectionId")),
            ))
        }),
    ),
    scoped(
        rule(
            "AWS/CloudFront",
            "AWS::CloudFront::Distribution",
            &["DistributionId"],
            Some(|c| {
                Some(format!(
                    "arn:{}:cloudfront::{}:distribution/{}",
                    c.partition,
                    c.account_id,
                    c.dimension("DistributionId")
                ))
            }),
        ),
        ArnScope::AccountGlobal,
    ),
    scoped(
        excluding(
            rule(
                "AWS/GlobalAccelerator",
                "AWS::GlobalAccelerator::Accelerator",
                &["Accelerator"],
                Some(|c| {
                    Some(format!(
                        "arn:{}:globalaccelerator::{}:accelerator/{}",
                        c.partition,
                        c.account_id,
                        c.dimension("Accelerator")
                    ))
                }),
            ),
            &["Listener", "EndpointGroup"],
        ),
        ArnScope::AccountGlobal,
    ),
    scoped(
        rule(
            "AWS/Route53",
            "AWS::Route53::HealthCheck",
            &["HealthCheckId"],
            Some(|c| {
                Some(format!(
                    "arn:{}:route53:::healthcheck/{}",
                    c.partition,
                    c.dimension("HealthCheckId")
                ))
            }),
        ),
        ArnScope::Global,
    ),
    rule(
        "AWS/NetworkFirewall",
        "AWS::NetworkFirewall::Firewall",
        &["FirewallName"],
        Some(|c| {
            Some(c.arn(
                "network-firewall",
                &format!("firewall/{}", c.dimension("FirewallName")),
            ))
        }),
    ),
    excluding(
        requiring(
            rule("AWS/WAFV2", "AWS::WAFv2::WebACL", &["WebACL"], None),
            &[("Rule", "ALL")],
        ),
        &["RuleGroup"],
    ),
    scoped(
        rule(
            "AWS/S3",
            "AWS::S3::Bucket",
            &["BucketName"],
            Some(|c| {
                Some(format!(
                    "arn:{}:s3:::{}",
                    c.partition,
                    c.dimension("BucketName")
                ))
            }),
        ),
        ArnScope::Global,
    ),
    rule(
        "AWS/EFS",
        "AWS::EFS::FileSystem",
        &["FileSystemId"],
        Some(|c| {
            Some(c.arn(
                "elasticfilesystem",
                &format!("file-system/{}", c.dimension("FileSystemId")),
            ))
        }),
    ),
    rule(
        "AWS/FSx",
        "AWS::FSx::FileSystem",
        &["FileSystemId"],
        Some(|c| {
            Some(c.arn(
                "fsx",
                &format!("file-system/{}", c.dimension("FileSystemId")),
            ))
        }),
    ),
    rule(
        "AWS/ECS",
        "AWS::ECS::Service",
        &["ClusterName", "ServiceName"],
        Some(|c| {
            Some(c.arn(
                "ecs",
                &format!(
                    "service/{}/{}",
                    c.dimension("ClusterName"),
                    c.dimension("ServiceName")
                ),
            ))
        }),
    ),
    excluding(
        rule(
            "AWS/ECS",
            "AWS::ECS::Cluster",
            &["ClusterName"],
            Some(|c| Some(c.arn("ecs", &format!("cluster/{}", c.dimension("ClusterName"))))),
        ),
        &["ServiceName"],
    ),
    rule(
        "AWS/AppRunner",
        "AWS::AppRunner::Service",
        &["ServiceName"],
        Some(|c| {
            let service_id = c.dimension("ServiceID");

            (!service_id.is_empty()).then(|| {
                c.arn(
                    "apprunner",
                    &format!("service/{}/{service_id}", c.dimension("ServiceName")),
                )
            })
        }),
    ),
    rule(
        "AWS/ElasticBeanstalk",
        "AWS::ElasticBeanstalk::Environment",
        &["EnvironmentName"],
        Some(|c| {
            let application = c.dimension("ApplicationName");

            (!application.is_empty()).then(|| {
                c.arn(
                    "elasticbeanstalk",
                    &format!(
                        "environment/{application}/{}",
                        c.dimension("EnvironmentName")
                    ),
                )
            })
        }),
    ),
    rule(
        "AWS/Lambda",
        "AWS::Lambda::Function",
        &["FunctionName"],
        Some(|c| {
            Some(c.arn(
                "lambda",
                &format!("function:{}", c.dimension("FunctionName")),
            ))
        }),
    ),
    scoped(
        rule(
            "AWS/States",
            "AWS::StepFunctions::StateMachine",
            &["StateMachineArn"],
            Some(|c| Some(c.dimension("StateMachineArn").to_owned())),
        ),
        ArnScope::Global,
    ),
    rule(
        "AWS/RDS",
        "AWS::RDS::DBInstance",
        &["DBInstanceIdentifier"],
        Some(|c| {
            Some(c.arn(
                "rds",
                &format!("db:{}", c.dimension("DBInstanceIdentifier")),
            ))
        }),
    ),
    excluding(
        rule(
            "AWS/RDS",
            "AWS::RDS::DBCluster",
            &["DBClusterIdentifier"],
            Some(|c| {
                Some(c.arn(
                    "rds",
                    &format!("cluster:{}", c.dimension("DBClusterIdentifier")),
                ))
            }),
        ),
        &["DBInstanceIdentifier"],
    ),
    rule(
        "AWS/DocDB",
        "AWS::DocDB::DBInstance",
        &["DBInstanceIdentifier"],
        Some(|c| {
            Some(c.arn(
                "rds",
                &format!("db:{}", c.dimension("DBInstanceIdentifier")),
            ))
        }),
    ),
    excluding(
        rule(
            "AWS/DocDB",
            "AWS::DocDB::DBCluster",
            &["DBClusterIdentifier"],
            Some(|c| {
                Some(c.arn(
                    "rds",
                    &format!("cluster:{}", c.dimension("DBClusterIdentifier")),
                ))
            }),
        ),
        &["DBInstanceIdentifier"],
    ),
    rule(
        "AWS/Neptune",
        "AWS::Neptune::DBInstance",
        &["DBInstanceIdentifier"],
        Some(|c| {
            Some(c.arn(
                "rds",
                &format!("db:{}", c.dimension("DBInstanceIdentifier")),
            ))
        }),
    ),
    excluding(
        rule(
            "AWS/Neptune",
            "AWS::Neptune::DBCluster",
            &["DBClusterIdentifier"],
            Some(|c| {
                Some(c.arn(
                    "rds",
                    &format!("cluster:{}", c.dimension("DBClusterIdentifier")),
                ))
            }),
        ),
        &["DBInstanceIdentifier"],
    ),
    rule(
        "AWS/DynamoDB",
        "AWS::DynamoDB::Table",
        &["TableName"],
        Some(|c| Some(c.arn("dynamodb", &format!("table/{}", c.dimension("TableName"))))),
    ),
    rule(
        "AWS/ElastiCache",
        "AWS::ElastiCache::CacheCluster",
        &["CacheClusterId"],
        Some(|c| {
            Some(c.arn(
                "elasticache",
                &format!("cluster:{}", c.dimension("CacheClusterId")),
            ))
        }),
    ),
    excluding(
        rule(
            "AWS/ElastiCache",
            "AWS::ElastiCache::ReplicationGroup",
            &["ReplicationGroupId"],
            Some(|c| {
                Some(c.arn(
                    "elasticache",
                    &format!("replicationgroup:{}", c.dimension("ReplicationGroupId")),
                ))
            }),
        ),
        &["CacheClusterId"],
    ),
    excluding(
        rule(
            "AWS/ElastiCache",
            "AWS::ElastiCache::ServerlessCache",
            &["clusterId"],
            Some(|c| {
                Some(c.arn(
                    "elasticache",
                    &format!("serverlesscache:{}", c.dimension("clusterId")),
                ))
            }),
        ),
        &["CacheClusterId"],
    ),
    rule(
        "AWS/MemoryDB",
        "AWS::MemoryDB::Cluster",
        &["ClusterName"],
        Some(|c| {
            Some(c.arn(
                "memorydb",
                &format!("cluster/{}", c.dimension("ClusterName")),
            ))
        }),
    ),
    rule(
        "AWS/Redshift",
        "AWS::Redshift::Cluster",
        &["ClusterIdentifier"],
        Some(|c| {
            Some(c.arn(
                "redshift",
                &format!("cluster:{}", c.dimension("ClusterIdentifier")),
            ))
        }),
    ),
    rule(
        "AWS/ES",
        "AWS::OpenSearchService::Domain",
        &["DomainName"],
        Some(|c| Some(c.arn("es", &format!("domain/{}", c.dimension("DomainName"))))),
    ),
    rule(
        "AWS/SQS",
        "AWS::SQS::Queue",
        &["QueueName"],
        Some(|c| Some(c.arn("sqs", c.dimension("QueueName")))),
    ),
    rule(
        "AWS/SNS",
        "AWS::SNS::Topic",
        &["TopicName"],
        Some(|c| Some(c.arn("sns", c.dimension("TopicName")))),
    ),
    rule(
        "AWS/Kinesis",
        "AWS::Kinesis::Stream",
        &["StreamName"],
        Some(|c| Some(c.arn("kinesis", &format!("stream/{}", c.dimension("StreamName"))))),
    ),
    rule(
        "AWS/Firehose",
        "AWS::KinesisFirehose::DeliveryStream",
        &["DeliveryStreamName"],
        Some(|c| {
            Some(c.arn(
                "firehose",
                &format!("deliverystream/{}", c.dimension("DeliveryStreamName")),
            ))
        }),
    ),
    rule("AWS/AmazonMQ", "AWS::AmazonMQ::Broker", &["Broker"], None),
    rule("AWS/Kafka", "AWS::MSK::Cluster", &["Cluster Name"], None),
    rule(
        "AWS/Events",
        "AWS::Events::Rule",
        &["RuleName"],
        Some(|c| {
            let bus = c.dimension("EventBusName");
            let rule = c.dimension("RuleName");

            Some(c.arn(
                "events",
                &if !bus.is_empty() && bus != "default" {
                    format!("rule/{bus}/{rule}")
                } else {
                    format!("rule/{rule}")
                },
            ))
        }),
    ),
    requiring(
        rule(
            "Glue",
            "AWS::Glue::Job",
            &["JobName"],
            Some(|c| Some(c.arn("glue", &format!("job/{}", c.dimension("JobName"))))),
        ),
        &[("JobRunId", "ALL")],
    ),
    rule(
        "AWS/Athena",
        "AWS::Athena::WorkGroup",
        &["WorkGroup"],
        Some(|c| Some(c.arn("athena", &format!("workgroup/{}", c.dimension("WorkGroup"))))),
    ),
    rule(
        "AWS/ApiGateway",
        "AWS::ApiGateway::RestApi",
        &["ApiName"],
        None,
    ),
    scoped(
        excluding(
            rule(
                "AWS/ApiGateway",
                "AWS::ApiGatewayV2::Api",
                &["ApiId"],
                Some(|c| {
                    Some(format!(
                        "arn:{}:apigateway:{}::/apis/{}",
                        c.partition,
                        c.region,
                        c.dimension("ApiId")
                    ))
                }),
            ),
            &["ApiName"],
        ),
        ArnScope::Regional,
    ),
    rule(
        "AWS/AppSync",
        "AWS::AppSync::GraphQLApi",
        &["GraphQLAPIId"],
        Some(|c| Some(c.arn("appsync", &format!("apis/{}", c.dimension("GraphQLAPIId"))))),
    ),
    scoped(
        rule(
            "AWS/CertificateManager",
            "AWS::CertificateManager::Certificate",
            &["CertificateArn"],
            Some(|c| Some(c.dimension("CertificateArn").to_owned())),
        ),
        ArnScope::Global,
    ),
    rule(
        "AWS/KMS",
        "AWS::KMS::Key",
        &["KeyId"],
        Some(|c| Some(c.arn("kms", &format!("key/{}", c.dimension("KeyId"))))),
    ),
    rule(
        "AWS/Cognito",
        "AWS::Cognito::UserPool",
        &["UserPool"],
        Some(|c| {
            Some(c.arn(
                "cognito-idp",
                &format!("userpool/{}", c.dimension("UserPool")),
            ))
        }),
    ),
    rule(
        "AWS/SageMaker",
        "AWS::SageMaker::Endpoint",
        &["EndpointName"],
        Some(|c| {
            Some(c.arn(
                "sagemaker",
                &format!("endpoint/{}", js_lower(c.dimension("EndpointName"))),
            ))
        }),
    ),
    rule(
        "AWS/Logs",
        "AWS::Logs::LogGroup",
        &["LogGroupName"],
        Some(|c| {
            Some(c.arn(
                "logs",
                &format!("log-group:{}", c.dimension("LogGroupName")),
            ))
        }),
    ),
];

/// `getAwsPartitionForRegion`.
pub fn get_aws_partition_for_region(region: &str) -> &'static str {
    let value = js_lower(js_trim(region));

    if value.starts_with("cn-") {
        "aws-cn"
    } else if value.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

/// `isAwsRegion`: letters-letters-digits, three or four parts.
pub fn is_aws_region(value: &str) -> bool {
    let lower = js_lower(js_trim(value));
    let parts: Vec<&str> = lower.split('-').collect();

    if parts.len() < 3 || parts.len() > 4 || js_len(value) > 25 {
        return false;
    }

    let Some((number, rest)) = parts.split_last() else {
        return false;
    };

    if number.is_empty() || number.len() > 2 || !number.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }

    rest.iter()
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase()))
}

fn is_usable(value: &str) -> bool {
    !value.is_empty() && js_len(value) <= MAX_DIMENSION_VALUE_LENGTH
}

/// `buildCatalogAwsArn`: the ARN the cloud catalog builds for a resource of this namespace
/// and these dimensions, in this account and Region - the one its Cloud Resource keeps - or
/// `None` when the catalog builds none or it is not of the type expected.
pub fn build_catalog_aws_arn(
    namespace: &str,
    dimensions: &[(String, String)],
    place: &CloudTrailPlace,
    resource_type: &str,
) -> Option<String> {
    let mut read: Vec<(String, String)> = Vec::new();

    for (name, value) in dimensions {
        let value = js_trim(value);

        if value.is_empty() {
            return None;
        }

        match read.iter_mut().find(|(existing, _)| existing == name) {
            Some(entry) => entry.1 = value.to_owned(),
            None => read.push((name.clone(), value.to_owned())),
        }
    }

    let namespace = js_trim(namespace);

    if !is_usable(namespace) {
        return None;
    }

    let value_of = |name: &str| {
        read.iter()
            .find(|(existing, _)| existing == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    };
    let lower_namespace = js_lower(namespace);
    let rule = AWS_RULES.iter().find(|rule| {
        js_lower(rule.namespace) == lower_namespace
            && rule
                .identity_dimensions
                .iter()
                .all(|name| is_usable(value_of(name)))
            && rule
                .required_dimension_values
                .iter()
                .all(|(name, value)| js_lower(js_trim(value_of(name))) == js_lower(value))
            && !rule
                .excluded_dimensions
                .iter()
                .any(|name| !value_of(name).is_empty())
    })?;

    if rule.resource_type != resource_type {
        return None;
    }

    let get_arn = rule.get_arn?;
    let region = js_trim(&place.region);
    let account_id = js_trim(&place.account_id);
    let needs_region = matches!(
        rule.arn_scope,
        ArnScope::AccountRegional | ArnScope::Regional
    );
    let needs_account = matches!(
        rule.arn_scope,
        ArnScope::AccountRegional | ArnScope::AccountGlobal
    );

    if (needs_region && region.is_empty()) || (needs_account && account_id.is_empty()) {
        return None;
    }

    let context = ArnContext {
        partition: get_aws_partition_for_region(region),
        region,
        account_id,
        dimensions: &read,
    };
    let arn = get_arn(&context)?;

    (arn.starts_with("arn:") && !arn.contains(' ')).then_some(arn)
}

/// `buildInventoryAwsArn`: the ARN of a VPC, a subnet, a security group or an EKS cluster,
/// built as the inventory builds it, in the record's account and Region.
pub fn build_inventory_aws_arn(
    service: &str,
    resource: &str,
    place: &CloudTrailPlace,
) -> Option<String> {
    let region = &place.region;
    let account_id = &place.account_id;

    if !is_aws_region(region) || account_id.len() != 12 || !is_digits(account_id) {
        return None;
    }

    Some(format!(
        "arn:{}:{service}:{region}:{account_id}:{resource}",
        get_aws_partition_for_region(region)
    ))
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `isKmsKeyId`: a UUID, or a multi-Region key's mrk- and 32 hex digits.
pub fn is_kms_key_id(value: &str) -> bool {
    if let Some(rest) = value.strip_prefix("mrk-") {
        return value.len() == 36 && is_lower_hex(rest);
    }

    value.len() == 36
        && value
            .bytes()
            .enumerate()
            .all(|(index, byte)| (byte == b'-') == matches!(index, 8 | 13 | 18 | 23))
        && is_lower_hex(&value.replace('-', ""))
}

/// `isCloudFrontDistributionId`: E and 12 to 13 capital letters and digits.
pub fn is_cloud_front_distribution_id(value: &str) -> bool {
    value.starts_with('E')
        && (13..=14).contains(&value.len())
        && value
            .bytes()
            .skip(1)
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase())
}

/// A field that names one of the catalog's resources by its name or id
/// (`CloudTrailResourceField`).
#[derive(Debug)]
pub struct CloudTrailResourceField {
    /// The service whose calls hold it.
    pub event_source: &'static str,
    /// The field's name, at any depth, in any case.
    pub field: &'static str,
    /// The CloudWatch namespace the catalog builds the ARN from.
    pub namespace: &'static str,
    /// The identity dimension.
    pub dimension: &'static str,
    /// The catalog's type of the resource.
    pub resource_type: &'static str,
    /// Only on the calls whose name holds this.
    pub event_name_includes: Option<&'static str>,
    /// The value as the ARN writes it: in lower case.
    pub is_lower_case: bool,
    /// Other dimensions, the field each is read from, and whether the ARN needs it.
    pub companions: &'static [(&'static str, &'static str, bool)],
    /// Dimensions the catalog's rule wants as they are.
    pub fixed_dimensions: &'static [(&'static str, &'static str)],
    /// Whether a value is this resource's id at all.
    pub accepts: Option<fn(&str) -> bool>,
}

const fn field(
    event_source: &'static str,
    field: &'static str,
    namespace: &'static str,
    dimension: &'static str,
    resource_type: &'static str,
) -> CloudTrailResourceField {
    CloudTrailResourceField {
        event_source,
        field,
        namespace,
        dimension,
        resource_type,
        event_name_includes: None,
        is_lower_case: false,
        companions: &[],
        fixed_dimensions: &[],
        accepts: None,
    }
}

const fn lower_case(mut entry: CloudTrailResourceField) -> CloudTrailResourceField {
    entry.is_lower_case = true;
    entry
}

const fn only_on(
    mut entry: CloudTrailResourceField,
    includes: &'static str,
) -> CloudTrailResourceField {
    entry.event_name_includes = Some(includes);
    entry
}

const fn accepting(
    mut entry: CloudTrailResourceField,
    accepts: fn(&str) -> bool,
) -> CloudTrailResourceField {
    entry.accepts = Some(accepts);
    entry
}

const fn with_companions(
    mut entry: CloudTrailResourceField,
    companions: &'static [(&'static str, &'static str, bool)],
) -> CloudTrailResourceField {
    entry.companions = companions;
    entry
}

const fn with_fixed(
    mut entry: CloudTrailResourceField,
    fixed: &'static [(&'static str, &'static str)],
) -> CloudTrailResourceField {
    entry.fixed_dimensions = fixed;
    entry
}

/// `CLOUDTRAIL_RESOURCE_FIELDS`.
pub const CLOUDTRAIL_RESOURCE_FIELDS: &[CloudTrailResourceField] = &[
    field(
        "s3.amazonaws.com",
        "bucketName",
        "AWS/S3",
        "BucketName",
        "AWS::S3::Bucket",
    ),
    lower_case(field(
        "rds.amazonaws.com",
        "dBInstanceIdentifier",
        "AWS/RDS",
        "DBInstanceIdentifier",
        "AWS::RDS::DBInstance",
    )),
    lower_case(field(
        "rds.amazonaws.com",
        "dBClusterIdentifier",
        "AWS/RDS",
        "DBClusterIdentifier",
        "AWS::RDS::DBCluster",
    )),
    field(
        "dynamodb.amazonaws.com",
        "tableName",
        "AWS/DynamoDB",
        "TableName",
        "AWS::DynamoDB::Table",
    ),
    field(
        "sqs.amazonaws.com",
        "queueName",
        "AWS/SQS",
        "QueueName",
        "AWS::SQS::Queue",
    ),
    field(
        "elasticloadbalancing.amazonaws.com",
        "loadBalancerName",
        "AWS/ELB",
        "LoadBalancerName",
        "AWS::ElasticLoadBalancing::LoadBalancer",
    ),
    field(
        "kinesis.amazonaws.com",
        "streamName",
        "AWS/Kinesis",
        "StreamName",
        "AWS::Kinesis::Stream",
    ),
    field(
        "firehose.amazonaws.com",
        "deliveryStreamName",
        "AWS/Firehose",
        "DeliveryStreamName",
        "AWS::KinesisFirehose::DeliveryStream",
    ),
    lower_case(field(
        "elasticache.amazonaws.com",
        "cacheClusterId",
        "AWS/ElastiCache",
        "CacheClusterId",
        "AWS::ElastiCache::CacheCluster",
    )),
    lower_case(field(
        "elasticache.amazonaws.com",
        "replicationGroupId",
        "AWS/ElastiCache",
        "ReplicationGroupId",
        "AWS::ElastiCache::ReplicationGroup",
    )),
    lower_case(field(
        "elasticache.amazonaws.com",
        "serverlessCacheName",
        "AWS/ElastiCache",
        "clusterId",
        "AWS::ElastiCache::ServerlessCache",
    )),
    field(
        "memorydb.amazonaws.com",
        "clusterName",
        "AWS/MemoryDB",
        "ClusterName",
        "AWS::MemoryDB::Cluster",
    ),
    lower_case(field(
        "redshift.amazonaws.com",
        "clusterIdentifier",
        "AWS/Redshift",
        "ClusterIdentifier",
        "AWS::Redshift::Cluster",
    )),
    field(
        "es.amazonaws.com",
        "domainName",
        "AWS/ES",
        "DomainName",
        "AWS::OpenSearchService::Domain",
    ),
    field(
        "ecs.amazonaws.com",
        "cluster",
        "AWS/ECS",
        "ClusterName",
        "AWS::ECS::Cluster",
    ),
    field(
        "ecs.amazonaws.com",
        "clusterName",
        "AWS/ECS",
        "ClusterName",
        "AWS::ECS::Cluster",
    ),
    with_companions(
        field(
            "ecs.amazonaws.com",
            "service",
            "AWS/ECS",
            "ServiceName",
            "AWS::ECS::Service",
        ),
        &[("ClusterName", "cluster", true)],
    ),
    accepting(
        field(
            "cloudfront.amazonaws.com",
            "distributionId",
            "AWS/CloudFront",
            "DistributionId",
            "AWS::CloudFront::Distribution",
        ),
        is_cloud_front_distribution_id,
    ),
    accepting(
        only_on(
            field(
                "cloudfront.amazonaws.com",
                "id",
                "AWS/CloudFront",
                "DistributionId",
                "AWS::CloudFront::Distribution",
            ),
            "Distribution",
        ),
        is_cloud_front_distribution_id,
    ),
    field(
        "elasticfilesystem.amazonaws.com",
        "fileSystemId",
        "AWS/EFS",
        "FileSystemId",
        "AWS::EFS::FileSystem",
    ),
    field(
        "fsx.amazonaws.com",
        "fileSystemId",
        "AWS/FSx",
        "FileSystemId",
        "AWS::FSx::FileSystem",
    ),
    field(
        "route53.amazonaws.com",
        "healthCheckId",
        "AWS/Route53",
        "HealthCheckId",
        "AWS::Route53::HealthCheck",
    ),
    field(
        "network-firewall.amazonaws.com",
        "firewallName",
        "AWS/NetworkFirewall",
        "FirewallName",
        "AWS::NetworkFirewall::Firewall",
    ),
    with_fixed(
        field(
            "glue.amazonaws.com",
            "jobName",
            "Glue",
            "JobName",
            "AWS::Glue::Job",
        ),
        &[("JobRunId", "ALL")],
    ),
    field(
        "athena.amazonaws.com",
        "workGroup",
        "AWS/Athena",
        "WorkGroup",
        "AWS::Athena::WorkGroup",
    ),
    field(
        "apigateway.amazonaws.com",
        "apiId",
        "AWS/ApiGateway",
        "ApiId",
        "AWS::ApiGatewayV2::Api",
    ),
    field(
        "appsync.amazonaws.com",
        "apiId",
        "AWS/AppSync",
        "GraphQLAPIId",
        "AWS::AppSync::GraphQLApi",
    ),
    accepting(
        field(
            "kms.amazonaws.com",
            "keyId",
            "AWS/KMS",
            "KeyId",
            "AWS::KMS::Key",
        ),
        is_kms_key_id,
    ),
    field(
        "cognito-idp.amazonaws.com",
        "userPoolId",
        "AWS/Cognito",
        "UserPool",
        "AWS::Cognito::UserPool",
    ),
    field(
        "sagemaker.amazonaws.com",
        "endpointName",
        "AWS/SageMaker",
        "EndpointName",
        "AWS::SageMaker::Endpoint",
    ),
    with_companions(
        only_on(
            field(
                "events.amazonaws.com",
                "name",
                "AWS/Events",
                "RuleName",
                "AWS::Events::Rule",
            ),
            "Rule",
        ),
        &[("EventBusName", "eventBusName", false)],
    ),
    with_companions(
        field(
            "events.amazonaws.com",
            "rule",
            "AWS/Events",
            "RuleName",
            "AWS::Events::Rule",
        ),
        &[("EventBusName", "eventBusName", false)],
    ),
    field(
        "logs.amazonaws.com",
        "logGroupName",
        "AWS/Logs",
        "LogGroupName",
        "AWS::Logs::LogGroup",
    ),
    field(
        "directconnect.amazonaws.com",
        "connectionId",
        "AWS/DX",
        "ConnectionId",
        "AWS::DirectConnect::Connection",
    ),
];

/// A resource an EC2 id names: its prefix, its type, and how its ARN is built.
#[derive(Debug)]
pub struct Ec2ResourceIdKind {
    /// The id's prefix: "i-", "sg-".
    pub prefix: &'static str,
    /// The resource's type.
    pub resource_type: &'static str,
    // Through the catalog (namespace, dimension), or as the inventory builds it (resource).
    catalog: Option<(&'static str, &'static str)>,
    inventory_resource: &'static str,
}

impl Ec2ResourceIdKind {
    /// The resource's ARN, in this place.
    pub fn arn(&self, id: &str, place: &CloudTrailPlace) -> Option<String> {
        match self.catalog {
            Some((namespace, dimension)) => build_catalog_aws_arn(
                namespace,
                &[(dimension.to_owned(), id.to_owned())],
                place,
                self.resource_type,
            ),
            None => {
                build_inventory_aws_arn("ec2", &format!("{}/{id}", self.inventory_resource), place)
            }
        }
    }
}

/// `EC2_RESOURCE_ID_KINDS`.
pub const EC2_RESOURCE_ID_KINDS: &[Ec2ResourceIdKind] = &[
    Ec2ResourceIdKind {
        prefix: "i-",
        resource_type: "AWS::EC2::Instance",
        catalog: Some(("AWS/EC2", "InstanceId")),
        inventory_resource: "",
    },
    Ec2ResourceIdKind {
        prefix: "vol-",
        resource_type: "AWS::EC2::Volume",
        catalog: Some(("AWS/EBS", "VolumeId")),
        inventory_resource: "",
    },
    Ec2ResourceIdKind {
        prefix: "nat-",
        resource_type: "AWS::EC2::NatGateway",
        catalog: Some(("AWS/NATGateway", "NatGatewayId")),
        inventory_resource: "",
    },
    Ec2ResourceIdKind {
        prefix: "tgw-",
        resource_type: "AWS::EC2::TransitGateway",
        catalog: Some(("AWS/TransitGateway", "TransitGateway")),
        inventory_resource: "",
    },
    Ec2ResourceIdKind {
        prefix: "vpn-",
        resource_type: "AWS::EC2::VPNConnection",
        catalog: Some(("AWS/VPN", "VpnId")),
        inventory_resource: "",
    },
    Ec2ResourceIdKind {
        prefix: "sg-",
        resource_type: "AWS::EC2::SecurityGroup",
        catalog: None,
        inventory_resource: "security-group",
    },
    Ec2ResourceIdKind {
        prefix: "vpc-",
        resource_type: "AWS::EC2::VPC",
        catalog: None,
        inventory_resource: "vpc",
    },
    Ec2ResourceIdKind {
        prefix: "subnet-",
        resource_type: "AWS::EC2::Subnet",
        catalog: None,
        inventory_resource: "subnet",
    },
];

/// `CLOUDTRAIL_EKS_CLUSTER_FIELDS`: by `name` on the cluster's own calls, by `clusterName`
/// on everything inside it.
const CLOUDTRAIL_EKS_CLUSTER_FIELDS: [(&str, Option<&str>); 2] =
    [("name", Some("Cluster")), ("clusterName", None)];

fn is_eks_cluster_name(value: &str) -> bool {
    if value.is_empty() || value.len() > 100 {
        return false;
    }

    value.bytes().enumerate().all(|(index, byte)| {
        byte.is_ascii_alphanumeric() || (index > 0 && (byte == b'-' || byte == b'_'))
    })
}

/// `isEc2ResourceId`: the prefix, then 8 or 17 lowercase hex digits, and nothing else.
pub fn is_ec2_resource_id(value: &str, prefix: &str) -> bool {
    let Some(rest) = value.strip_prefix(prefix) else {
        return false;
    };

    (rest.len() == 8 || rest.len() == 17) && is_lower_hex(rest)
}

// The ARN's parts: arn, partition, service, region, account and the resource.
fn split_arn(arn: &str) -> Option<Vec<&str>> {
    let mut parts: Vec<&str> = Vec::new();
    let mut start = 0;

    for (index, byte) in arn.bytes().enumerate() {
        if parts.len() >= 5 {
            break;
        }

        if byte == b':' {
            parts.push(&arn[start..index]);
            start = index + 1;
        }
    }

    if parts.len() < 5 || parts[0] != "arn" {
        return None;
    }

    let resource = &arn[start..];

    if resource.is_empty() {
        return None;
    }

    parts.push(resource);

    Some(parts)
}

fn join_arn(parts: &[&str], resource: &str) -> String {
    format!("{}:{resource}", parts[..5].join(":"))
}

fn cut_at<'a>(value: &'a str, separator: &str, from: usize) -> &'a str {
    match value.get(from..).and_then(|rest| rest.find(separator)) {
        Some(at) => &value[..from + at],
        None => value,
    }
}

/// `normalizeAwsArn`: an ARN as the resource OneUptime keeps - an S3 object as its bucket, a
/// Lambda version as its function, a DynamoDB index as its table... - `None` for a session's
/// or for what is no ARN.
pub fn normalize_aws_arn(value: &str) -> Option<String> {
    let arn = js_trim(value);

    if !is_cloud_resource_id_like(arn) || !js_lower(arn).starts_with("arn:") {
        return None;
    }

    let parts = split_arn(arn)?;
    let service = parts[2];
    let resource = parts[5];

    match service {
        "sts" => None,
        "s3" => {
            if !parts[3].is_empty() || !parts[4].is_empty() {
                return Some(arn.to_owned());
            }

            let bucket = cut_at(resource, "/", 0);

            (!bucket.is_empty()).then(|| join_arn(&parts, bucket))
        }
        "lambda" if resource.starts_with("function:") => {
            Some(join_arn(&parts, cut_at(resource, ":", "function:".len())))
        }
        "dynamodb" if resource.starts_with("table/") => {
            Some(join_arn(&parts, cut_at(resource, "/", "table/".len())))
        }
        "kinesis" if resource.starts_with("stream/") => {
            Some(join_arn(&parts, cut_at(resource, "/", "stream/".len())))
        }
        "sns" => Some(join_arn(&parts, cut_at(resource, ":", 0))),
        "logs" if resource.starts_with("log-group:") => {
            Some(join_arn(&parts, cut_at(resource, ":", "log-group:".len())))
        }
        "elasticloadbalancing" => {
            for child in ["listener/", "listener-rule/"] {
                if let Some(rest) = resource.strip_prefix(child) {
                    let pieces: Vec<&str> = rest.split('/').collect();

                    return if pieces.len() >= 3
                        && !pieces[0].is_empty()
                        && !pieces[1].is_empty()
                        && !pieces[2].is_empty()
                    {
                        Some(join_arn(
                            &parts,
                            &format!("loadbalancer/{}/{}/{}", pieces[0], pieces[1], pieces[2]),
                        ))
                    } else {
                        None
                    };
                }
            }

            Some(arn.to_owned())
        }
        _ => Some(arn.to_owned()),
    }
}

/// `readLambdaFunctionName`: a function's name from `functionName` - the name, with a version
/// or alias, the partial ARN - and the account a partial ARN names.
pub fn read_lambda_function_name(value: &str) -> Option<(String, String)> {
    let mut rest = js_trim(value);
    let mut account_id = "";

    if rest.starts_with("arn:") {
        return None;
    }

    if let Some(at) = rest.find(":function:") {
        account_id = &rest[..at];
        rest = &rest[at + ":function:".len()..];

        if account_id.len() != 12 || !is_digits(account_id) {
            return None;
        }
    }

    let name = cut_at(rest, ":", 0);

    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }

    Some((name.to_owned(), account_id.to_owned()))
}

/// `readSqsQueueUrl`: an SQS queue's URL as its name, account and Region.
pub fn read_sqs_queue_url(value: &str) -> Option<(String, String, String)> {
    let url = js_trim(value);
    let scheme = "https://";

    if !url
        .get(..scheme.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        || js_len(url) > 512
    {
        return None;
    }

    let rest = &url[scheme.len()..];
    let slash = rest.find('/')?;
    let host = js_lower(&rest[..slash]);
    let path: Vec<&str> = rest[slash + 1..]
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    if path.len() != 2 || !is_digits(path[0]) || path[0].len() != 12 {
        return None;
    }

    let region = if let Some(after) = host.strip_prefix("sqs.") {
        cut_at(after, ".", 0).to_owned()
    } else if host == "queue.amazonaws.com" {
        "us-east-1".to_owned()
    } else {
        host.strip_suffix(".queue.amazonaws.com")?.to_owned()
    };

    (!region.is_empty()).then(|| (path[1].to_owned(), path[0].to_owned(), region))
}

// A value that may be an ARN: its last part, else the value.
fn arn_tail(value: &str) -> &str {
    if !value.starts_with("arn:") {
        return value;
    }

    match (value.rfind('/'), value.rfind(':')) {
        (Some(slash), Some(colon)) => &value[slash.max(colon) + 1..],
        (Some(cut), None) | (None, Some(cut)) => &value[cut + 1..],
        (None, None) => value,
    }
}

struct WalkedValue {
    field: String,
    value: String,
}

// Every text value of a record's parameters with the field it is in, nearest first: at most
// 500 of them, 8 deep, and no more than 2000 looked at in all.
fn walk_values(root: Option<&JsValue>) -> Vec<WalkedValue> {
    let mut values: Vec<WalkedValue> = Vec::new();
    let mut queue: Vec<(&JsValue, String, usize)> = Vec::new();

    if let Some(root) = root {
        if !matches!(root, JsValue::Null) {
            queue.push((root, String::new(), 0));
        }
    }

    let mut next = 0;

    while next < queue.len() && values.len() < MAX_WALK_VALUES {
        let (value, field, depth) = (queue[next].0, queue[next].1.clone(), queue[next].2);
        next += 1;

        match value {
            JsValue::String(text) => {
                values.push(WalkedValue {
                    field,
                    value: text.clone(),
                });
                continue;
            }
            JsValue::Array(_) | JsValue::Object(_) if depth < MAX_WALK_DEPTH => {}
            _ => continue,
        }

        let children: Vec<(&JsValue, String)> = match value {
            JsValue::Array(items) => items
                .iter()
                .take(MAX_WALK_NODES)
                .map(|item| (item, field.clone()))
                .collect(),
            JsValue::Object(object) => object
                .iter()
                .take(MAX_WALK_NODES)
                .map(|(key, child)| (child, key))
                .collect(),
            _ => Vec::new(),
        };

        for (child, child_field) in children {
            if queue.len() >= MAX_WALK_NODES {
                break;
            }

            queue.push((child, child_field, depth + 1));
        }
    }

    values
}

fn companion_value(values: &[WalkedValue], field: &str) -> Option<String> {
    let lower = js_lower(field);

    values
        .iter()
        .find(|walked| js_lower(&walked.field) == lower && !js_trim(&walked.value).is_empty())
        .map(|walked| arn_tail(js_trim(&walked.value)).to_owned())
}

fn read_value_arns(
    walked: &WalkedValue,
    all: &[WalkedValue],
    event_source: &str,
    event_name: &str,
    place: &CloudTrailPlace,
) -> Vec<String> {
    let value = js_trim(&walked.value);

    if value.is_empty() || js_len(value) > MAX_RESOURCE_ID_LENGTH {
        return Vec::new();
    }

    if value.starts_with("arn:") {
        return normalize_aws_arn(value).into_iter().collect();
    }

    let mut arns: Vec<String> = Vec::new();

    for ec2 in EC2_RESOURCE_ID_KINDS {
        if is_ec2_resource_id(value, ec2.prefix) {
            if let Some(arn) = ec2.arn(value, place) {
                arns.push(arn);
            }
        }
    }

    let field = js_lower(&walked.field);

    if event_source == "eks.amazonaws.com" && is_eks_cluster_name(value) {
        for (eks_field, includes) in CLOUDTRAIL_EKS_CLUSTER_FIELDS {
            if js_lower(eks_field) == field
                && includes.is_none_or(|includes| event_name.contains(includes))
            {
                if let Some(arn) =
                    build_inventory_aws_arn("eks", &format!("cluster/{value}"), place)
                {
                    arns.push(arn);
                }
            }
        }
    }

    if event_source == "lambda.amazonaws.com" && field == "functionname" {
        if let Some((name, account_id)) = read_lambda_function_name(value) {
            let place = CloudTrailPlace {
                account_id: if account_id.is_empty() {
                    place.account_id.clone()
                } else {
                    account_id
                },
                region: place.region.clone(),
            };

            if let Some(arn) = build_catalog_aws_arn(
                "AWS/Lambda",
                &[("FunctionName".to_owned(), name)],
                &place,
                "AWS::Lambda::Function",
            ) {
                arns.push(arn);
            }
        }
    }

    if event_source == "sqs.amazonaws.com" && field == "queueurl" {
        if let Some((name, account_id, region)) = read_sqs_queue_url(value) {
            if let Some(arn) = build_catalog_aws_arn(
                "AWS/SQS",
                &[("QueueName".to_owned(), name)],
                &CloudTrailPlace { account_id, region },
                "AWS::SQS::Queue",
            ) {
                arns.push(arn);
            }
        }
    }

    for entry in CLOUDTRAIL_RESOURCE_FIELDS {
        if entry.event_source != event_source
            || js_lower(entry.field) != field
            || entry
                .event_name_includes
                .is_some_and(|includes| !event_name.contains(includes))
            || entry.accepts.is_some_and(|accepts| !accepts(value))
        {
            continue;
        }

        let mut dimensions: Vec<(String, String)> = entry
            .fixed_dimensions
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        dimensions.push((
            entry.dimension.to_owned(),
            if entry.is_lower_case {
                js_lower(value)
            } else {
                value.to_owned()
            },
        ));
        let mut is_complete = true;

        for (dimension, companion_field, is_required) in entry.companions {
            match companion_value(all, companion_field) {
                Some(companion) => dimensions.push(((*dimension).to_owned(), companion)),
                None if *is_required => is_complete = false,
                None => {}
            }
        }

        if is_complete {
            if let Some(arn) =
                build_catalog_aws_arn(entry.namespace, &dimensions, place, entry.resource_type)
            {
                arns.push(arn);
            }
        }
    }

    arns
}

/// `readCloudTrailResourceIds`: the cloud resources a CloudTrail record is about, as ARNs -
/// the ones it lists in `resources`, then the ones its call names, then the ones in what AWS
/// answered - each in the account the call was received in and its Region.
pub fn read_cloud_trail_resource_ids(record: &JsObject) -> Vec<String> {
    let mut ids = ResourceIds::default();
    let event_source = js_lower(&text(record.get("eventSource")));
    let event_name = text(record.get("eventName"));
    let user_identity = match record.get("userIdentity") {
        Some(JsValue::Object(identity)) => Some(identity),
        _ => None,
    };
    let recipient = text(record.get("recipientAccountId"));
    let place = CloudTrailPlace {
        account_id: if recipient.is_empty() {
            text(user_identity.and_then(|identity| identity.get("accountId")))
        } else {
            recipient
        },
        region: js_lower(&text(record.get("awsRegion"))),
    };

    if let Some(JsValue::Array(resources)) = record.get("resources") {
        for item in resources.iter().take(MAX_WALK_VALUES) {
            let arn = match item {
                JsValue::Object(resource) => {
                    let upper = text(resource.get("ARN"));

                    if upper.is_empty() {
                        text(resource.get("arn"))
                    } else {
                        upper
                    }
                }
                _ => String::new(),
            };

            ids.add(if arn.is_empty() {
                None
            } else {
                normalize_aws_arn(&arn)
            });
        }
    }

    for part in ["requestParameters", "responseElements"] {
        if ids.is_full() {
            break;
        }

        let walked = walk_values(record.get(part));

        for value in &walked {
            if ids.is_full() {
                break;
            }

            for arn in read_value_arns(value, &walked, &event_source, &event_name, &place) {
                ids.add(Some(arn));
            }
        }
    }

    ids.ids
}

// ---------------------------------------------------------------------------
// Azure: the Activity Log (CloudAuditResources.ts)
// ---------------------------------------------------------------------------

/// `normalizeAzureResourceId`: trimmed, without a trailing slash, in lower case; `None` for
/// anything that is not a resource ID under a subscription.
pub fn normalize_azure_resource_id(value: &str) -> Option<String> {
    get_azure_resource_id_key(value)
}

/// `getAzureTopLevelResourceId`: the resource an Azure resource ID is a part of, or an extension
/// of (the first type and name after its first `providers`); `None` when the ID is that resource
/// itself, or names none (a subscription, a resource group).
pub fn get_azure_top_level_resource_id(id: &str) -> Option<String> {
    // ["", "subscriptions", <id>, ("resourceGroups", <name>,) "providers", ...]
    let segments: Vec<&str> = id.split('/').collect();
    let providers = if segments
        .get(3)
        .is_some_and(|s| s.eq_ignore_ascii_case("resourcegroups"))
    {
        5
    } else {
        3
    };

    // providers/<namespace>/<type>/<name>
    if !segments
        .get(providers)
        .is_some_and(|s| s.eq_ignore_ascii_case("providers"))
        || segments.get(providers + 1).is_none_or(|s| s.is_empty())
        || segments.get(providers + 2).is_none_or(|s| s.is_empty())
        || segments.get(providers + 3).is_none_or(|s| s.is_empty())
    {
        return None;
    }

    let top = segments[..providers + 4].join("/");

    (top.len() < id.len()).then_some(top)
}

/// `readAzureActivityResourceIds`: the cloud resources an Activity Log record is about, as Azure
/// resource IDs in lower case: its `resourceId`, the resource that is a part of, and — for a
/// Defender for Cloud alert — the resource it was raised on, when the alert names it by its ID.
pub fn read_azure_activity_resource_ids(record: &JsObject) -> Vec<String> {
    let mut ids = ResourceIds::default();
    let properties = match record.get("properties") {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => None,
    };
    let mut candidates = vec![text(record.get("resourceId"))];
    if let Some(props) = properties {
        candidates.push(text(props.get("resourceId")));
        candidates.push(text(props.get("ResourceId")));
        candidates.push(text(props.get("compromisedEntity")));
    }

    for candidate in candidates {
        if candidate.is_empty() {
            continue;
        }
        if let Some(id) = normalize_azure_resource_id(&candidate) {
            let top = get_azure_top_level_resource_id(&id);
            ids.add(Some(id));
            ids.add(top);
        }
    }

    ids.ids
}

/// `readAzureResourceLogResourceIds`: the cloud resource an Azure resource audit log record is
/// about (`resourceId`) and the top-level resource it belongs to (storage account for blob service,
/// SQL server for database).
pub fn read_azure_resource_log_resource_ids(record: &JsObject) -> Vec<String> {
    let mut ids = ResourceIds::default();
    let raw = record.get("resourceId").or_else(|| {
        record
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("resourceId"))
            .map(|(_, v)| v)
    });
    if let Some(id) = normalize_azure_resource_id(&text(raw)) {
        let top = get_azure_top_level_resource_id(&id);
        ids.add(Some(id));
        ids.add(top);
    }
    ids.ids
}

// ---------------------------------------------------------------------------
// Google Cloud: the audit logs (CloudAuditResources.ts)
// ---------------------------------------------------------------------------

/// `isGoogleApiServiceName`: letters, digits, dots and hyphens, ending in `.googleapis.com`.
pub fn is_google_api_service_name(value: &str) -> bool {
    let suffix = ".googleapis.com";
    if !value.ends_with(suffix) || value.len() <= suffix.len() || value.len() > 253 {
        return false;
    }

    value
        .bytes()
        .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-' || b == b'.')
}

/// `normalizeGoogleResourceName`: a resource name as the API's full resource name would write it,
/// substituting project ID for project number, `locations` for GKE `zones`, and expanding Knative
/// `namespaces/<project>/services/<name>` under `run.googleapis.com`.
pub fn normalize_google_resource_name(
    service_name: &str,
    resource_name: &str,
    labels: &BTreeMap<String, String>,
) -> Option<String> {
    let mut segments: Vec<String> = resource_name
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();

    if segments.len() < 2 || segments[1] == "-" {
        return None;
    }

    let project_id = labels.get("project_id").map(String::as_str).unwrap_or("");

    // The project by its id, where the API wrote its number.
    if (segments[0] == "projects" || segments[0] == "namespaces")
        && is_digits(&segments[1])
        && !project_id.is_empty()
        && !is_digits(project_id)
    {
        segments[1] = project_id.to_owned();
    }

    if segments[0] == "projects"
        && service_name == "container.googleapis.com"
        && segments.get(2).is_some_and(|s| s == "zones")
    {
        segments[2] = "locations".to_owned();
    }

    // Knative's namespace is the project: no other API writes one.
    if segments[0] == "namespaces" {
        let location = labels.get("location").map(String::as_str).unwrap_or("");
        if service_name != "run.googleapis.com" || location.is_empty() {
            return None;
        }
        let mut out = vec![
            "projects".to_owned(),
            segments[1].clone(),
            "locations".to_owned(),
            location.to_owned(),
        ];
        out.extend(segments.into_iter().skip(2));
        return Some(out.join("/"));
    }

    Some(segments.join("/"))
}

const GOOGLE_LOCATION_COLLECTIONS: [&str; 3] = ["locations", "zones", "regions"];

/// `getGoogleTopLevelResourceName`: the resource a Google Cloud resource name is a part of
/// (a BigQuery table's dataset, a Spanner database's instance, a Cloud Storage object's bucket,
/// an App Engine version's service); `None` when the name is that resource itself or names none.
pub fn get_google_top_level_resource_name(name: &str) -> Option<String> {
    let segments: Vec<&str> = name.split('/').collect();

    if !segments
        .first()
        .is_some_and(|s| *s == "projects" || *s == "apps")
        || segments.get(1).is_none_or(|s| s.is_empty())
    {
        return None;
    }

    let mut index = 2;

    if segments
        .get(index)
        .is_some_and(|s| GOOGLE_LOCATION_COLLECTIONS.contains(s))
        && segments.get(index + 1).is_some_and(|s| !s.is_empty())
    {
        index += 2;
    } else if segments.get(index).is_some_and(|s| *s == "global") {
        index += 1;
    }

    if segments.get(index).is_none_or(|s| s.is_empty())
        || segments.get(index + 1).is_none_or(|s| s.is_empty())
    {
        return None;
    }

    let top = segments[..index + 2].join("/");

    (top.len() < name.len()).then_some(top)
}

fn read_google_labels(value: Option<&JsValue>) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::new();
    let Some(JsValue::Object(obj)) = value else {
        return labels;
    };

    for (key, val) in obj.iter().take(50) {
        let item = text(Some(val));
        if !item.is_empty() && js_len(&key) <= 256 {
            labels.insert(key, item);
        }
    }

    labels
}

struct GoogleMonitoredRule {
    resource_type: &'static str,
    identity: &'static [&'static str],
    full_name: &'static str,
}

/// `GCP_MONITORED_RESOURCE_RULES` entries that have a full resource name template.
const GOOGLE_MONITORED_RULES: &[GoogleMonitoredRule] = &[
    GoogleMonitoredRule {
        resource_type: "gce_instance",
        identity: &["project_id", "zone", "instance_id"],
        full_name: "//compute.googleapis.com/projects/{project_id}/zones/{zone}/instances/{name|instance_id}",
    },
    GoogleMonitoredRule {
        resource_type: "gcs_bucket",
        identity: &["project_id", "bucket_name"],
        full_name: "//storage.googleapis.com/projects/_/buckets/{bucket_name}",
    },
    GoogleMonitoredRule {
        resource_type: "filestore_instance",
        identity: &["project_id", "location", "instance_name"],
        full_name: "//file.googleapis.com/projects/{project_id}/locations/{location}/instances/{instance_name}",
    },
    GoogleMonitoredRule {
        resource_type: "https_lb_rule",
        identity: &["project_id", "url_map_name"],
        full_name: "//compute.googleapis.com/projects/{project_id}/global/urlMaps/{url_map_name}",
    },
    GoogleMonitoredRule {
        resource_type: "internal_http_lb_rule",
        identity: &["project_id", "region", "url_map_name"],
        full_name: "//compute.googleapis.com/projects/{project_id}/regions/{region}/urlMaps/{url_map_name}",
    },
    GoogleMonitoredRule {
        resource_type: "cloudsql_database",
        identity: &["project_id", "database_id"],
        full_name: "//cloudsql.googleapis.com/projects/{database_id:before_colon}/instances/{database_id:after_colon}",
    },
    GoogleMonitoredRule {
        resource_type: "alloydb.googleapis.com/Instance",
        identity: &["resource_container", "location", "cluster_id", "instance_id"],
        full_name: "//alloydb.googleapis.com/projects/{resource_container:project}/locations/{location}/clusters/{cluster_id}/instances/{instance_id}",
    },
    GoogleMonitoredRule {
        resource_type: "redis_instance",
        identity: &["project_id", "region", "instance_id"],
        full_name: "//redis.googleapis.com/{instance_id:path}",
    },
    GoogleMonitoredRule {
        resource_type: "spanner_instance",
        identity: &["project_id", "instance_id"],
        full_name: "//spanner.googleapis.com/projects/{project_id}/instances/{instance_id}",
    },
    GoogleMonitoredRule {
        resource_type: "bigtable_table",
        identity: &["project_id", "instance"],
        full_name: "//bigtableadmin.googleapis.com/projects/{project_id}/instances/{instance}",
    },
    GoogleMonitoredRule {
        resource_type: "bigquery_dataset",
        identity: &["project_id", "dataset_id"],
        full_name: "//bigquery.googleapis.com/projects/{project_id}/datasets/{dataset_id}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_function",
        identity: &["project_id", "region", "function_name"],
        full_name: "//cloudfunctions.googleapis.com/projects/{project_id}/locations/{region}/functions/{function_name}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_run_revision",
        identity: &["project_id", "location", "service_name"],
        full_name: "//run.googleapis.com/projects/{project_id}/locations/{location}/services/{service_name}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_run_job",
        identity: &["project_id", "location", "job_name"],
        full_name: "//run.googleapis.com/projects/{project_id}/locations/{location}/jobs/{job_name}",
    },
    GoogleMonitoredRule {
        resource_type: "gae_app",
        identity: &["project_id", "module_id"],
        full_name: "//appengine.googleapis.com/apps/{project_id}/services/{module_id}",
    },
    GoogleMonitoredRule {
        resource_type: "pubsub_topic",
        identity: &["project_id", "topic_id"],
        full_name: "//pubsub.googleapis.com/projects/{project_id}/topics/{topic_id}",
    },
    GoogleMonitoredRule {
        resource_type: "pubsub_subscription",
        identity: &["project_id", "subscription_id"],
        full_name: "//pubsub.googleapis.com/projects/{project_id}/subscriptions/{subscription_id}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_tasks_queue",
        identity: &["project_id", "location", "queue_id"],
        full_name: "//cloudtasks.googleapis.com/projects/{project_id}/locations/{location}/queues/{queue_id}",
    },
    GoogleMonitoredRule {
        resource_type: "cloud_composer_environment",
        identity: &["project_id", "location", "environment_name"],
        full_name: "//composer.googleapis.com/projects/{project_id}/locations/{location}/environments/{environment_name}",
    },
    GoogleMonitoredRule {
        resource_type: "dataproc_cluster",
        identity: &["project_id", "region", "cluster_name"],
        full_name: "//dataproc.googleapis.com/projects/{project_id}/regions/{region}/clusters/{cluster_name}",
    },
    GoogleMonitoredRule {
        resource_type: "aiplatform.googleapis.com/Endpoint",
        identity: &["resource_container", "location", "endpoint_id"],
        full_name: "//aiplatform.googleapis.com/projects/{resource_container:project}/locations/{location}/endpoints/{endpoint_id}",
    },
];

fn google_label_value(value: &str) -> String {
    let quoted = value
        .strip_prefix("string_value:")
        .map(js_trim)
        .and_then(|rest| rest.strip_prefix('"')?.strip_suffix('"'));
    let Some(quoted) = quoted else {
        return value.to_owned();
    };
    let mut plain = String::with_capacity(quoted.len());
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped) => plain.push(escaped),
                None => return value.to_owned(),
            },
            '"' => return value.to_owned(),
            other => plain.push(other),
        }
    }
    plain
}

fn fill_google_slot(slot: &str, of: &dyn Fn(&str) -> String) -> Option<String> {
    let said = |label: &str| {
        let v = of(label);
        (!v.is_empty()).then_some(v)
    };
    if let Some((label, other)) = slot.split_once('|') {
        return said(label).or_else(|| said(other));
    }
    let Some((label, part)) = slot.split_once(':') else {
        return said(slot);
    };
    let value = said(label)?;
    match part {
        "after_colon" => Some(
            value
                .rsplit_once(':')
                .map(|(_, tail)| tail)
                .filter(|tail| !tail.is_empty())
                .unwrap_or(&value)
                .to_owned(),
        ),
        "before_colon" => value
            .rsplit_once(':')
            .filter(|(project, instance)| !project.is_empty() && !instance.is_empty())
            .map(|(project, _)| project.to_owned()),
        "project" => Some(value.strip_prefix("projects/").unwrap_or(&value).to_owned()),
        "path" if value.starts_with("projects/") => Some(value),
        _ => None,
    }
}

fn fill_google_template(template: &str, of: &dyn Fn(&str) -> String) -> Option<String> {
    let mut filled = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        let (slot, after) = after.split_once('}')?;
        filled.push_str(before);
        filled.push_str(&fill_google_slot(slot, of)?);
        rest = after;
    }
    filled.push_str(rest);
    Some(filled)
}

/// `getGoogleMonitoredResourceName`: the full resource name the cloud catalog gives the monitored
/// resource an entry is filed under, or `None` for a type the catalog has no full name for.
pub fn get_google_monitored_resource_name(
    resource_type: &str,
    labels: &BTreeMap<String, String>,
) -> Option<String> {
    if resource_type.is_empty() {
        return None;
    }
    let rule = GOOGLE_MONITORED_RULES
        .iter()
        .find(|rule| rule.resource_type.eq_ignore_ascii_case(resource_type))?;
    let of = |label: &str| {
        labels
            .get(label)
            .map(|v| google_label_value(js_trim(v)))
            .unwrap_or_default()
    };
    if !rule.identity.iter().all(|label| {
        let v = of(label);
        !v.is_empty() && js_len(&v) <= MAX_DIMENSION_VALUE_LENGTH
    }) {
        return None;
    }
    let full = fill_google_template(rule.full_name, &of)?;
    (full.starts_with("//") && !full.contains(' ')).then_some(full)
}

/// `readGoogleCloudAuditResourceIds`: the cloud resources a Google Cloud audit entry is about,
/// as full resource names (`//<service>/<name>`), the resource that is a part of, and the
/// monitored resource the entry is filed under, as the catalog names it.
pub fn read_google_cloud_audit_resource_ids(entry: &JsObject, payload: &JsObject) -> Vec<String> {
    let mut ids = ResourceIds::default();
    let service_name = js_lower(&text(payload.get("serviceName")));
    let resource_name = text(payload.get("resourceName"));
    let monitored = match entry.get("resource") {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => None,
    };
    let labels = read_google_labels(monitored.and_then(|m| m.get("labels")));

    if resource_name.starts_with("//") {
        ids.add(Some(resource_name));
    } else if !resource_name.is_empty() && is_google_api_service_name(&service_name) {
        if let Some(name) = normalize_google_resource_name(&service_name, &resource_name, &labels) {
            ids.add(Some(format!("//{service_name}/{name}")));
            if let Some(top) = get_google_top_level_resource_name(&name) {
                ids.add(Some(format!("//{service_name}/{top}")));
            }
        }
    }

    let monitored_type = text(monitored.and_then(|m| m.get("type")));
    ids.add(get_google_monitored_resource_name(&monitored_type, &labels));

    ids.ids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> CloudTrailPlace {
        CloudTrailPlace {
            account_id: "111122223333".to_owned(),
            region: "us-east-1".to_owned(),
        }
    }

    #[test]
    fn every_field_of_the_table_builds_an_arn_of_its_type_through_the_catalog() {
        for entry in CLOUDTRAIL_RESOURCE_FIELDS {
            let sample = if entry.namespace == "AWS/KMS" {
                "1234abcd-12ab-34cd-56ef-1234567890ab"
            } else if entry.namespace == "AWS/CloudFront" {
                "E2QWRUHAPOMQZL"
            } else {
                "orders"
            };
            let mut dimensions: Vec<(String, String)> = entry
                .fixed_dimensions
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                .collect();
            dimensions.push((entry.dimension.to_owned(), sample.to_owned()));

            for (dimension, _, _) in entry.companions {
                dimensions.push(((*dimension).to_owned(), "prod".to_owned()));
            }

            let arn =
                build_catalog_aws_arn(entry.namespace, &dimensions, &place(), entry.resource_type);

            assert!(
                arn.is_some_and(|arn| arn.starts_with("arn:aws:")),
                "{}",
                entry.field
            );
        }
    }

    #[test]
    fn regions_are_read_as_aws_writes_them() {
        assert!(is_aws_region("us-east-1"));
        assert!(is_aws_region("us-gov-west-1"));
        assert!(!is_aws_region("useast1"));
        assert!(!is_aws_region("us-east-123"));
        assert_eq!(get_aws_partition_for_region("cn-north-1"), "aws-cn");
        assert_eq!(get_aws_partition_for_region("us-gov-west-1"), "aws-us-gov");
    }
}
