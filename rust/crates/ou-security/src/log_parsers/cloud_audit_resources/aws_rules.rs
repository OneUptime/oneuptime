//! Cloud catalog AWS ARN construction rules for CloudTrail resource extraction.

use super::*;

// ---------------------------------------------------------------------------
// The cloud catalog's AWS rules (CloudResourceCatalog.ts)
// ---------------------------------------------------------------------------

/// Where an ARN of a rule is: in an account and a Region, or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArnScope {
    AccountRegional,
    Regional,
    AccountGlobal,
    Global,
}

/// What a rule's ARN is built from.
pub(super) struct ArnContext<'a> {
    pub(super) partition: &'static str,
    pub(super) region: &'a str,
    pub(super) account_id: &'a str,
    pub(super) dimensions: &'a [(String, String)],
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
pub(super) struct AwsRule {
    pub(super) namespace: &'static str,
    pub(super) resource_type: &'static str,
    pub(super) identity_dimensions: &'static [&'static str],
    pub(super) required_dimension_values: &'static [(&'static str, &'static str)],
    pub(super) excluded_dimensions: &'static [&'static str],
    pub(super) arn_scope: ArnScope,
    pub(super) get_arn: Option<fn(&ArnContext<'_>) -> Option<String>>,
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
pub(super) const AWS_RULES: &[AwsRule] = &[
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
