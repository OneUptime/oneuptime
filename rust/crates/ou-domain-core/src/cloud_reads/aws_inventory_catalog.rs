//! What an AWS account's inventory lists, and how each resource becomes one Cloud Resource
//! (Node's `Aws/AwsInventoryCatalog.ts`).
//!
//! The inventory lists these CloudFormation types through Cloud Control in every Region the
//! account uses. Each listed resource is given the identity its CloudWatch metrics give it - the
//! namespace and identity dimensions of the catalog's rule, run through the metrics ingest's own
//! resolver - so an EC2 instance the inventory lists and the instance whose CPU the metrics read
//! are one row, whichever came first. A type with no CloudWatch metrics (a VPC) gets an identity
//! of the same shape from its id.
//!
//! Each type names the properties it keeps - never a path that can hold a secret: no Lambda
//! environment, no instance user data - its relationships and its endpoints.
//!
//! S3 buckets are not listed here: Cloud Control lists every bucket of the account in every
//! Region without saying where each lives, and a bucket's identity is its Region's. Their daily
//! storage metrics find them.

use super::inventory::{
    bound_relationships, normalize_endpoints, normalize_tags, pick_properties, read_path,
    InventoryItem, Relationship, RelationshipKind,
};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_telemetry::pipelines::trim_js;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// One resource a listing named (`AwsListedResource`).
#[derive(Debug, Clone, PartialEq)]
pub struct ListedResource {
    /// The type's primary identifier: an instance id, an ARN, a queue URL.
    pub identifier: String,
    /// What CloudFormation describes the resource by; `{}` when unreadable.
    pub properties: Value,
}

/// Where a listing is (`AwsInventoryContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsContext {
    /// The account.
    pub account_id: String,
    /// The Region.
    pub region: String,
}

/// How a type is listed when Cloud Control does not list it with what names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lister {
    /// Elastic Load Balancing's DescribeLoadBalancers (`listClassicLoadBalancers`).
    ClassicLoadBalancers,
    /// EKS's ListClusters and DescribeCluster (`listEksClusters`).
    EksClusters,
    /// WAF's ListWebACLs and GetWebACL (`listWafWebAcls`).
    WafWebAcls,
    /// Network Firewall's ListFirewalls (`listNetworkFirewalls`).
    NetworkFirewalls,
    /// Global Accelerator's ListAccelerators (`listGlobalAccelerators`).
    GlobalAccelerators,
    /// Cognito's ListUserPools (`listCognitoUserPools`).
    CognitoUserPools,
    /// AppSync's `GET /v1/apis` (`listAppSyncApis`).
    AppSyncApis,
    /// SageMaker's ListEndpoints (`listSageMakerEndpoints`).
    SageMakerEndpoints,
    /// Elastic Beanstalk's DescribeEnvironments (`listBeanstalkEnvironments`).
    BeanstalkEnvironments,
}

type Dimensions = fn(&ListedResource, &AwsContext) -> Option<Vec<(&'static str, String)>>;
/// Properties worked out from what was listed.
type Derived = fn(&ListedResource) -> Map<String, Value>;
/// A type's relationships.
type Relationships = fn(&ListedResource, &AwsContext) -> Vec<Relationship>;
/// A type's endpoints.
type Endpoints = fn(&ListedResource, &AwsContext) -> Vec<Value>;
/// A namespace of a listed resource's metrics.
type Namespace = fn(&ListedResource) -> &'static str;
/// The parent's ResourceModel of a type listed inside another.
type ParentModel = fn(&ListedResource) -> Option<Value>;

/// A type with no metrics: its id, the dimension it is named under ("VpcId") and its ARN.
#[derive(Debug, Clone, Copy)]
pub struct InventoryId {
    dimension: &'static str,
    /// The id, when it is not what Cloud Control lists it by.
    id: Option<fn(&ListedResource) -> String>,
    arn: fn(&str, &AwsContext) -> String,
}

/// One type the inventory lists (`AwsInventoryType`).
#[derive(Debug, Clone, Copy)]
pub struct AwsType {
    /// The CloudFormation type.
    pub type_name: &'static str,
    /// Listed once, in the partition's home Region, rather than in every Region.
    pub is_global: bool,
    /// The Region a global type's resources and their metrics live in, when not the one it is
    /// listed from.
    pub metrics_region: Option<&'static str>,
    /// The CloudWatch namespace and identity dimensions its resources share.
    metrics: Option<(Namespace, Dimensions)>,
    inventory_id: Option<InventoryId>,
    name: Option<fn(&ListedResource) -> String>,
    properties: &'static [&'static str],
    derived: Option<Derived>,
    relationships: Option<Relationships>,
    endpoints: Option<Endpoints>,
    /// Listed inside each resource of another type: its type, and the parent's ResourceModel.
    pub parent: Option<(&'static str, ParentModel)>,
    /// Listed for the relationships it gives others, never a row of its own.
    pub is_plumbing: bool,
    /// Listed by the service's own API rather than Cloud Control.
    pub lister: Option<Lister>,
    /// A refusal to list it is no warning, and nothing of it is archived.
    pub quiet_when_refused: bool,
}

const NO_TYPE: AwsType = AwsType {
    type_name: "",
    is_global: false,
    metrics_region: None,
    metrics: None,
    inventory_id: None,
    name: None,
    properties: &[],
    derived: None,
    relationships: None,
    endpoints: None,
    parent: None,
    is_plumbing: false,
    lister: None,
    quiet_when_refused: false,
};

pub const SUBNET: &str = "AWS::EC2::Subnet";
pub const VPC: &str = "AWS::EC2::VPC";
pub const SECURITY_GROUP: &str = "AWS::EC2::SecurityGroup";
const INSTANCE: &str = "AWS::EC2::Instance";
pub const EKS_CLUSTER: &str = "AWS::EKS::Cluster";
pub const ELASTIC_IP: &str = "AWS::EC2::EIP";
pub const NAT_GATEWAY: &str = "AWS::EC2::NatGateway";
pub const TARGET_GROUP: &str = "AWS::ElasticLoadBalancingV2::TargetGroup";
pub const ELBV2_LOAD_BALANCER: &str = "AWS::ElasticLoadBalancingV2::LoadBalancer";
pub const CLASSIC_LOAD_BALANCER: &str = "AWS::ElasticLoadBalancing::LoadBalancer";
/// The one Region Global Accelerator's API and metrics are in (`GLOBAL_ACCELERATOR_REGION`).
pub const GLOBAL_ACCELERATOR_REGION: &str = "us-west-2";
const ALLOCATION_ID_PREFIX: &str = "eipalloc-";

/// Text at a dotted path, "" when it is not text (`textAt`).
pub fn text_at(source: &Value, path: &str) -> String {
    match read_path(source, path) {
        Some(Value::String(text)) => trim_js(text).to_string(),
        Some(Value::Number(number)) => super::inventory::js_number_text(number),
        _ => String::new(),
    }
}

/// Every text value of a list (or a single value) at a dotted path (`textsAt`).
pub fn texts_at(source: &Value, path: &str) -> Vec<String> {
    let value = read_path(source, path);
    let values: Vec<&Value> = match value {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
        None => Vec::new(),
    };
    values
        .into_iter()
        .filter_map(Value::as_str)
        .map(|item| trim_js(item).to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

/// `arn:aws:ecs:us-east-1:123:cluster/orders` -> `orders` (`arnResourceName`).
pub fn arn_resource_name(arn: &str) -> String {
    let cut = arn.rfind('/').into_iter().chain(arn.rfind(':')).max();
    match cut {
        Some(cut) if cut < arn.len() - 1 => arn[cut + 1..].to_string(),
        _ => arn.to_string(),
    }
}

/// `getAwsPartitionForRegion`.
pub fn partition_of(region: &str) -> &'static str {
    let region = trim_js(region).to_lowercase();
    if region.starts_with("cn-") {
        "aws-cn"
    } else if region.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    }
}

fn arn_of(context: &AwsContext, service: &str, resource: &str) -> String {
    format!(
        "arn:{}:{service}:{}:{}:{resource}",
        partition_of(&context.region),
        context.region,
        context.account_id
    )
}

fn relations(
    kind: RelationshipKind,
    targets: Vec<String>,
    target_type: Option<&str>,
) -> Vec<Relationship> {
    targets
        .into_iter()
        .map(|target| Relationship::new(kind, target, target_type))
        .collect()
}

fn in_subnets(properties: &Value, path: &str) -> Vec<Relationship> {
    relations(
        RelationshipKind::RunsIn,
        texts_at(properties, path),
        Some(SUBNET),
    )
}

fn guarded_by(properties: &Value, path: &str) -> Vec<Relationship> {
    relations(
        RelationshipKind::ProtectedBy,
        texts_at(properties, path),
        Some(SECURITY_GROUP),
    )
}

fn in_vpc(properties: &Value) -> Vec<Relationship> {
    relations(
        RelationshipKind::RunsIn,
        texts_at(properties, "VpcId"),
        Some(VPC),
    )
}

/// An Elastic IP's address and allocation, from its properties first, else from the
/// identifier Cloud Control lists it by ("203.0.113.25|eipalloc-0abc").
fn elastic_ip_parts(listed: &ListedResource) -> (String, String) {
    let parts: Vec<String> = listed
        .identifier
        .split('|')
        .map(|part| trim_js(part).to_string())
        .collect();
    let public_ip = Some(text_at(&listed.properties, "PublicIp"))
        .filter(|ip| !ip.is_empty())
        .or_else(|| {
            parts
                .iter()
                .find(|part| !part.is_empty() && !part.starts_with(ALLOCATION_ID_PREFIX))
                .cloned()
        })
        .unwrap_or_default();
    let allocation_id = Some(text_at(&listed.properties, "AllocationId"))
        .filter(|id| !id.is_empty())
        .or_else(|| {
            parts
                .iter()
                .find(|part| part.starts_with(ALLOCATION_ID_PREFIX))
                .cloned()
        })
        .unwrap_or_default();
    (public_ip, allocation_id)
}

/// `getElasticIpAddress`.
pub fn elastic_ip_address(listed: &ListedResource) -> String {
    elastic_ip_parts(listed).0
}

/// An Elastic IP's allocation id, else its address (`getElasticIpAllocationId`).
pub fn elastic_ip_allocation_id(listed: &ListedResource) -> String {
    let (public_ip, allocation_id) = elastic_ip_parts(listed);
    if allocation_id.is_empty() {
        public_ip
    } else {
        allocation_id
    }
}

/// The Elastic IPs a NAT gateway sends its traffic from, by allocation
/// (`getNatGatewayAllocationIds`).
pub fn nat_gateway_allocation_ids(properties: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut add = |more: Vec<String>| {
        for id in more {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    };
    add(texts_at(properties, "AllocationId"));
    add(texts_at(properties, "SecondaryAllocationIds"));
    if let Some(Value::Array(zones)) = properties.get("AvailabilityZoneAddresses") {
        for zone in zones.iter().filter(|zone| zone.is_object()) {
            add(texts_at(zone, "AllocationIds"));
        }
    }
    ids
}

const EKS_CLUSTER_NAME_TAGS: [&str; 2] = ["eks:cluster-name", "aws:eks:cluster-name"];
const KUBERNETES_CLUSTER_TAG_PREFIX: &str = "kubernetes.io/cluster/";

/// The EKS cluster an instance or an Auto Scaling group is a node of, from the tags EKS gives
/// a node group's (`getEksClusterOfNode`): one name, or none when the tags name none or disagree.
pub fn eks_cluster_of_node(tags: &BTreeMap<String, String>, context: &AwsContext) -> String {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        let name = trim_js(name);
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    };
    for key in EKS_CLUSTER_NAME_TAGS {
        if let Some(name) = tags.get(key).filter(|name| !name.is_empty()) {
            add(name);
        }
    }
    for (key, value) in tags {
        let value = trim_js(value).to_lowercase();
        if let Some(name) = key.strip_prefix(KUBERNETES_CLUSTER_TAG_PREFIX) {
            if value == "owned" || value == "shared" {
                add(name);
            }
        }
    }
    match names.as_slice() {
        [name] => arn_of(context, "eks", &format!("cluster/{name}")),
        _ => String::new(),
    }
}

fn part_of_eks_cluster(listed: &ListedResource, context: &AwsContext) -> Vec<Relationship> {
    let cluster = eks_cluster_of_node(&normalize_tags(listed.properties.get("Tags")), context);
    if cluster.is_empty() {
        Vec::new()
    } else {
        vec![Relationship::new(
            RelationshipKind::PartOf,
            cluster,
            Some(EKS_CLUSTER),
        )]
    }
}

/// A security group's rules, one line each, as the console reads them
/// (`securityGroupRules`): "tcp:443 from 0.0.0.0/0", "all from sg-0abc".
pub fn security_group_rules(rules: Option<&Value>, peer: &str) -> Vec<String> {
    let prefix = if peer == "from" {
        "Source"
    } else {
        "Destination"
    };
    let mut lines = Vec::new();
    for rule in rules.and_then(Value::as_array).into_iter().flatten() {
        if !rule.is_object() {
            continue;
        }
        let raw_protocol = text_at(rule, "IpProtocol").to_lowercase();
        let protocol = if raw_protocol == "-1" || raw_protocol.is_empty() {
            "all".to_string()
        } else {
            raw_protocol
        };
        let from = text_at(rule, "FromPort");
        let to = text_at(rule, "ToPort");
        let mut ports = String::new();
        if protocol != "all" && !from.is_empty() && from != "-1" {
            ports = if !to.is_empty() && to != from {
                format!("{from}-{to}")
            } else {
                from.clone()
            };
        }
        let mut peers: Vec<String> = Vec::new();
        for value in [
            text_at(rule, "CidrIp"),
            text_at(rule, "CidrIpv6"),
            text_at(rule, &format!("{prefix}SecurityGroupId")),
            text_at(rule, &format!("{prefix}PrefixListId")),
        ] {
            if !value.is_empty() && !peers.contains(&value) {
                peers.push(value);
            }
        }
        let what = if ports.is_empty() {
            protocol
        } else {
            format!("{protocol}:{ports}")
        };
        lines.push(if peers.is_empty() {
            what
        } else {
            format!("{what} {peer} {}", peers.join(", "))
        });
    }
    lines
}

/// `subnet-a,subnet-b` or a list: the subnets either way (`splitIds`).
fn split_ids(values: Vec<String>) -> Vec<String> {
    values
        .iter()
        .flat_map(|value| value.split(','))
        .map(|value| trim_js(value).to_string())
        .filter(|value| !value.is_empty())
        .collect()
}

/// An SQS queue URL's last segment is its name (`queueNameOf`).
fn queue_name_of(listed: &ListedResource) -> String {
    let name = text_at(&listed.properties, "QueueName");
    if !name.is_empty() {
        return name;
    }
    arn_resource_name(listed.identifier.trim_end_matches('/'))
}

/// A redrive policy, an object or a JSON document in a string (`deadLetterTargetOf`).
fn dead_letter_target_of(properties: &Value) -> String {
    match properties.get("RedrivePolicy") {
        Some(policy @ Value::Object(_)) => text_at(policy, "deadLetterTargetArn"),
        Some(Value::String(raw)) if trim_js(raw).starts_with('{') => {
            serde_json::from_str::<Value>(raw)
                .ok()
                .filter(Value::is_object)
                .map(|parsed| text_at(&parsed, "deadLetterTargetArn"))
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// The namespace of a load balancer's metrics, by its type (`elbV2Namespace`).
fn elb_v2_namespace(listed: &ListedResource) -> &'static str {
    match text_at(&listed.properties, "Type").to_lowercase().as_str() {
        "network" => "AWS/NetworkELB",
        "gateway" => "AWS/GatewayELB",
        _ => "AWS/ApplicationELB",
    }
}

/// `arn:...:loadbalancer/app/checkout/50dc...` -> `app/checkout/50dc...` (`elbV2Dimension`).
pub fn elb_v2_dimension(arn: &str) -> String {
    let marker = ":loadbalancer/";
    arn.find(marker)
        .map(|index| arn[index + marker.len()..].to_string())
        .unwrap_or_default()
}

/// The 32 hex digits an App Runner service's ARN ends in, or "" (`getAppRunnerServiceId`).
pub fn app_runner_service_id(value: &str) -> String {
    let id = trim_js(value.rsplit('/').next().unwrap_or_default());
    if id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        id.to_string()
    } else {
        String::new()
    }
}

/// An accelerator's id, the end of its ARN (`getGlobalAcceleratorId`).
pub fn global_accelerator_id(arn: &str) -> String {
    let marker = ":accelerator/";
    match arn.find(marker) {
        Some(index) => {
            let id = trim_js(&arn[index + marker.len()..]);
            if !id.is_empty() && !id.contains('/') {
                id.to_string()
            } else {
                String::new()
            }
        }
        None => String::new(),
    }
}

fn property(listed: &ListedResource, key: &str) -> Value {
    listed.properties.get(key).cloned().unwrap_or(Value::Null)
}

fn at(listed: &ListedResource, path: &str) -> Value {
    read_path(&listed.properties, path)
        .cloned()
        .unwrap_or(Value::Null)
}

fn one(name: &'static str, value: String) -> Option<Vec<(&'static str, String)>> {
    Some(vec![(name, value)])
}

fn named(name: &'static str, value: String) -> Option<Vec<(&'static str, String)>> {
    (!value.is_empty()).then(|| vec![(name, value)])
}

macro_rules! namespace {
    ($ns:literal) => {{
        fn namespace(_: &ListedResource) -> &'static str {
            $ns
        }
        namespace as Namespace
    }};
}

macro_rules! by_identifier {
    ($dim:literal) => {{
        fn dimensions(
            listed: &ListedResource,
            _: &AwsContext,
        ) -> Option<Vec<(&'static str, String)>> {
            one($dim, listed.identifier.clone())
        }
        dimensions as Dimensions
    }};
}

macro_rules! text_of {
    ($path:literal) => {{
        fn name(listed: &ListedResource) -> String {
            text_at(&listed.properties, $path)
        }
        name as fn(&ListedResource) -> String
    }};
}

fn instance_relationships(listed: &ListedResource, context: &AwsContext) -> Vec<Relationship> {
    let mut relationships = in_subnets(&listed.properties, "SubnetId");
    relationships.extend(relations(
        RelationshipKind::RunsIn,
        texts_at(&listed.properties, "VpcId"),
        Some(VPC),
    ));
    relationships.extend(guarded_by(&listed.properties, "SecurityGroupIds"));
    // A node of an EKS cluster's node group.
    relationships.extend(part_of_eks_cluster(listed, context));
    relationships
}

fn instance_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    [
        "PublicDnsName",
        "PublicIp",
        "PrivateDnsName",
        "PrivateIpAddress",
    ]
    .iter()
    .map(|key| property(listed, key))
    .collect()
}

fn vpc_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    in_vpc(&listed.properties)
}

fn security_group_derived(listed: &ListedResource) -> Map<String, Value> {
    let mut derived = Map::new();
    derived.insert(
        "inbound".to_string(),
        json!(security_group_rules(
            listed.properties.get("SecurityGroupIngress"),
            "from"
        )),
    );
    derived.insert(
        "outbound".to_string(),
        json!(security_group_rules(
            listed.properties.get("SecurityGroupEgress"),
            "to"
        )),
    );
    derived
}

fn elastic_ip_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![Value::from(elastic_ip_address(listed))]
}

fn nat_gateway_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    in_subnets(&listed.properties, "SubnetId")
}

fn auto_scaling_relationships(listed: &ListedResource, context: &AwsContext) -> Vec<Relationship> {
    let mut relationships = relations(
        RelationshipKind::RunsIn,
        split_ids(texts_at(&listed.properties, "VPCZoneIdentifier")),
        Some(SUBNET),
    );
    // An EKS node group's Auto Scaling group.
    relationships.extend(part_of_eks_cluster(listed, context));
    relationships
}

fn elb_v2_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    named("LoadBalancer", elb_v2_dimension(&listed.identifier))
}

fn elb_v2_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    let mut relationships = in_subnets(&listed.properties, "Subnets");
    relationships.extend(guarded_by(&listed.properties, "SecurityGroups"));
    relationships
}

fn dns_name_endpoint(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![property(listed, "DNSName")]
}

fn classic_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    named("LoadBalancerName", listed.identifier.clone())
}

fn classic_relationships(listed: &ListedResource, context: &AwsContext) -> Vec<Relationship> {
    let mut relationships = in_subnets(&listed.properties, "Subnets");
    relationships.extend(relations(
        RelationshipKind::RunsIn,
        texts_at(&listed.properties, "VpcId"),
        Some(VPC),
    ));
    relationships.extend(guarded_by(&listed.properties, "SecurityGroups"));
    relationships.extend(relations(
        RelationshipKind::RoutesTo,
        texts_at(&listed.properties, "Instances")
            .iter()
            .map(|id| arn_of(context, "ec2", &format!("instance/{id}")))
            .collect(),
        Some(INSTANCE),
    ));
    relationships
}

fn ecs_cluster_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    let name = Some(text_at(&listed.properties, "ClusterName"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| arn_resource_name(&listed.identifier));
    named("ClusterName", name)
}

fn ecs_service_parent(parent: &ListedResource) -> Option<Value> {
    let arn = text_at(&parent.properties, "Arn");
    (!arn.is_empty()).then(|| json!({ "Cluster": arn }))
}

fn ecs_service_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    let cluster = arn_resource_name(&text_at(&listed.properties, "Cluster"));
    let service = Some(text_at(&listed.properties, "ServiceName"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| arn_resource_name(&text_at(&listed.properties, "ServiceArn")));
    (!cluster.is_empty() && !service.is_empty())
        .then(|| vec![("ClusterName", cluster), ("ServiceName", service)])
}

fn ecs_service_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    let mut relationships = relations(
        RelationshipKind::PartOf,
        texts_at(&listed.properties, "Cluster"),
        Some("AWS::ECS::Cluster"),
    );
    relationships.extend(in_subnets(
        &listed.properties,
        "NetworkConfiguration.AwsvpcConfiguration.Subnets",
    ));
    relationships.extend(guarded_by(
        &listed.properties,
        "NetworkConfiguration.AwsvpcConfiguration.SecurityGroups",
    ));
    relationships
}

fn eks_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    let mut relationships = in_subnets(&listed.properties, "ResourcesVpcConfig.SubnetIds");
    relationships.extend(relations(
        RelationshipKind::RunsIn,
        texts_at(&listed.properties, "ResourcesVpcConfig.VpcId"),
        Some(VPC),
    ));
    relationships.extend(guarded_by(
        &listed.properties,
        "ResourcesVpcConfig.SecurityGroupIds",
    ));
    relationships.extend(guarded_by(
        &listed.properties,
        "ResourcesVpcConfig.ClusterSecurityGroupId",
    ));
    relationships
}

fn endpoint_property(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![property(listed, "Endpoint")]
}

fn lambda_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    let mut relationships = in_subnets(&listed.properties, "VpcConfig.SubnetIds");
    relationships.extend(guarded_by(&listed.properties, "VpcConfig.SecurityGroupIds"));
    relationships
}

fn rds_instance_relationships(listed: &ListedResource, context: &AwsContext) -> Vec<Relationship> {
    let cluster = text_at(&listed.properties, "DBClusterIdentifier");
    let mut relationships = Vec::new();
    if !cluster.is_empty() {
        relationships.extend(relations(
            RelationshipKind::PartOf,
            vec![arn_of(context, "rds", &format!("cluster:{cluster}"))],
            Some("AWS::RDS::DBCluster"),
        ));
    }
    relationships.extend(relations(
        RelationshipKind::ProtectedBy,
        texts_at(&listed.properties, "VPCSecurityGroups"),
        Some(SECURITY_GROUP),
    ));
    relationships
}

fn rds_instance_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![at(listed, "Endpoint.Address")]
}

fn rds_cluster_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    guarded_by(&listed.properties, "VpcSecurityGroupIds")
}

fn rds_cluster_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![
        at(listed, "Endpoint.Address"),
        at(listed, "ReadEndpoint.Address"),
    ]
}

fn security_groups_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    guarded_by(&listed.properties, "SecurityGroupIds")
}

fn cache_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![
        at(listed, "PrimaryEndPoint.Address"),
        at(listed, "ConfigurationEndPoint.Address"),
        at(listed, "ReaderEndPoint.Address"),
    ]
}

fn queue_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    named("QueueName", queue_name_of(listed))
}

fn queue_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    let target = dead_letter_target_of(&listed.properties);
    if target.is_empty() {
        Vec::new()
    } else {
        relations(
            RelationshipKind::DeadLettersTo,
            vec![target],
            Some("AWS::SQS::Queue"),
        )
    }
}

fn topic_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    let name = Some(text_at(&listed.properties, "TopicName"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| arn_resource_name(&listed.identifier));
    named("TopicName", name)
}

fn topic_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    let Some(Value::Array(subscriptions)) = listed.properties.get("Subscription") else {
        return Vec::new();
    };
    // Only subscribers that are AWS resources: a queue, a function.
    relations(
        RelationshipKind::RoutesTo,
        subscriptions
            .iter()
            .filter(|subscription| subscription.is_object())
            .map(|subscription| text_at(subscription, "Endpoint"))
            .filter(|endpoint| endpoint.starts_with("arn:"))
            .collect(),
        None,
    )
}

fn state_machine_name(listed: &ListedResource) -> String {
    Some(text_at(&listed.properties, "StateMachineName"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| arn_resource_name(&listed.identifier))
}

fn rest_api_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    // REST APIs report their metrics under their name, not their id.
    named("ApiName", text_at(&listed.properties, "Name"))
}

fn rest_api_endpoints(listed: &ListedResource, context: &AwsContext) -> Vec<Value> {
    vec![Value::from(format!(
        "{}.execute-api.{}.amazonaws.com",
        listed.identifier, context.region
    ))]
}

fn api_endpoint(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![property(listed, "ApiEndpoint")]
}

fn distribution_relationships(listed: &ListedResource, _: &AwsContext) -> Vec<Relationship> {
    let origins: Vec<String> = match read_path(&listed.properties, "DistributionConfig.Origins") {
        Some(Value::Array(origins)) => origins
            .iter()
            .filter(|origin| origin.is_object())
            .map(|origin| text_at(origin, "DomainName"))
            .filter(|host| !host.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    let mut relationships = relations(RelationshipKind::RoutesTo, origins, None);
    relationships.extend(relations(
        RelationshipKind::ProtectedBy,
        texts_at(&listed.properties, "DistributionConfig.WebACLId"),
        Some("AWS::WAFv2::WebACL"),
    ));
    relationships
}

fn distribution_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    let mut endpoints = vec![property(listed, "DomainName")];
    endpoints.extend(
        texts_at(&listed.properties, "DistributionConfig.Aliases")
            .into_iter()
            .map(Value::from),
    );
    endpoints
}

fn domain_endpoint(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![property(listed, "DomainEndpoint")]
}

fn app_runner_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    let name = text_at(&listed.properties, "ServiceName");
    let arn = Some(text_at(&listed.properties, "ServiceArn"))
        .filter(|arn| !arn.is_empty())
        .unwrap_or_else(|| listed.identifier.clone());
    let service_id = Some(app_runner_service_id(&arn))
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| app_runner_service_id(&text_at(&listed.properties, "ServiceId")));
    if name.is_empty() {
        return None;
    }
    Some(if service_id.is_empty() {
        vec![("ServiceName", name)]
    } else {
        vec![("ServiceName", name), ("ServiceID", service_id)]
    })
}

fn service_url(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![property(listed, "ServiceUrl")]
}

fn web_acl_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    // Its metrics name it by its metric name, and its own total is its series whose Rule is ALL.
    let metric_name = Some(text_at(&listed.properties, "MetricName"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| text_at(&listed.properties, "Name"));
    (!metric_name.is_empty()).then(|| vec![("WebACL", metric_name), ("Rule", "ALL".to_string())])
}

fn firewall_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    named("FirewallName", text_at(&listed.properties, "FirewallName"))
}

fn accelerator_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    named("Accelerator", global_accelerator_id(&listed.identifier))
}

fn accelerator_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![
        property(listed, "DnsName"),
        property(listed, "DualStackDnsName"),
    ]
}

fn graphql_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    named("GraphQLAPIId", text_at(&listed.properties, "apiId"))
}

fn graphql_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![property(listed, "GraphQLUrl")]
}

fn sagemaker_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    // Its name as it was made: its ARN spells it in lower case.
    named("EndpointName", text_at(&listed.properties, "EndpointName"))
}

fn beanstalk_dimensions(
    listed: &ListedResource,
    _: &AwsContext,
) -> Option<Vec<(&'static str, String)>> {
    let name = text_at(&listed.properties, "EnvironmentName");
    let application = text_at(&listed.properties, "ApplicationName");
    if name.is_empty() {
        return None;
    }
    Some(if application.is_empty() {
        vec![("EnvironmentName", name)]
    } else {
        vec![("EnvironmentName", name), ("ApplicationName", application)]
    })
}

fn beanstalk_endpoints(listed: &ListedResource, _: &AwsContext) -> Vec<Value> {
    vec![property(listed, "CNAME"), property(listed, "EndpointURL")]
}

fn vpc_arn(id: &str, context: &AwsContext) -> String {
    arn_of(context, "ec2", &format!("vpc/{id}"))
}
fn subnet_arn(id: &str, context: &AwsContext) -> String {
    arn_of(context, "ec2", &format!("subnet/{id}"))
}
fn security_group_arn(id: &str, context: &AwsContext) -> String {
    arn_of(context, "ec2", &format!("security-group/{id}"))
}
fn elastic_ip_arn(id: &str, context: &AwsContext) -> String {
    arn_of(context, "ec2", &format!("elastic-ip/{id}"))
}
fn eks_arn(id: &str, context: &AwsContext) -> String {
    arn_of(context, "eks", &format!("cluster/{id}"))
}

/// `AWS_INVENTORY_TYPES`, in Node's order: a type listed inside another comes after it, and
/// Elastic IPs come before the NAT gateways whose addresses they are.
pub static AWS_INVENTORY_TYPES: std::sync::LazyLock<Vec<AwsType>> =
    std::sync::LazyLock::new(|| {
        vec![
            AwsType {
                type_name: INSTANCE,
                metrics: Some((namespace!("AWS/EC2"), by_identifier!("InstanceId"))),
                properties: &[
                    "InstanceType",
                    "State.Name",
                    "AvailabilityZone",
                    "ImageId",
                    "Platform",
                    "VpcId",
                    "SubnetId",
                    "PrivateIpAddress",
                    "PublicIp",
                    "PrivateDnsName",
                    "PublicDnsName",
                    "Monitoring",
                    "SecurityGroupIds",
                ],
                relationships: Some(instance_relationships),
                endpoints: Some(instance_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::EC2::Volume",
                metrics: Some((namespace!("AWS/EBS"), by_identifier!("VolumeId"))),
                properties: &[
                    "Size",
                    "VolumeType",
                    "Iops",
                    "Throughput",
                    "AvailabilityZone",
                    "Encrypted",
                ],
                ..NO_TYPE
            },
            AwsType {
                type_name: VPC,
                inventory_id: Some(InventoryId {
                    dimension: "VpcId",
                    id: None,
                    arn: vpc_arn,
                }),
                properties: &["CidrBlock", "InstanceTenancy", "EnableDnsSupport"],
                ..NO_TYPE
            },
            // A subnet and a security group publish no metrics: each is identified by its id. A
            // role set up before they were listed may not read them: it reads everything else.
            AwsType {
                type_name: SUBNET,
                inventory_id: Some(InventoryId {
                    dimension: "SubnetId",
                    id: None,
                    arn: subnet_arn,
                }),
                properties: &[
                    "CidrBlock",
                    "Ipv6CidrBlocks",
                    "AvailabilityZone",
                    "AvailabilityZoneId",
                    "MapPublicIpOnLaunch",
                    "VpcId",
                ],
                relationships: Some(vpc_relationships),
                quiet_when_refused: true,
                ..NO_TYPE
            },
            AwsType {
                type_name: SECURITY_GROUP,
                inventory_id: Some(InventoryId {
                    dimension: "GroupId",
                    id: None,
                    arn: security_group_arn,
                }),
                name: Some(text_of!("GroupName")),
                properties: &[
                    "GroupName",
                    "GroupDescription",
                    "VpcId",
                    "inbound",
                    "outbound",
                ],
                derived: Some(security_group_derived),
                relationships: Some(vpc_relationships),
                quiet_when_refused: true,
                ..NO_TYPE
            },
            // An Elastic IP: the project's own traffic comes from it, so the blocklist never blocks
            // it. Listed before NAT gateways, whose public addresses are their Elastic IPs.
            AwsType {
                type_name: ELASTIC_IP,
                inventory_id: Some(InventoryId {
                    dimension: "AllocationId",
                    id: Some(elastic_ip_allocation_id),
                    arn: elastic_ip_arn,
                }),
                name: Some(elastic_ip_address),
                properties: &[
                    "PublicIp",
                    "AllocationId",
                    "Domain",
                    "InstanceId",
                    "NetworkBorderGroup",
                    "PublicIpv4Pool",
                ],
                endpoints: Some(elastic_ip_endpoints),
                quiet_when_refused: true,
                ..NO_TYPE
            },
            AwsType {
                type_name: NAT_GATEWAY,
                metrics: Some((namespace!("AWS/NATGateway"), by_identifier!("NatGatewayId"))),
                properties: &[
                    "ConnectivityType",
                    "SubnetId",
                    "VpcId",
                    "AllocationId",
                    "SecondaryAllocationIds",
                    "PublicIps",
                ],
                relationships: Some(nat_gateway_relationships),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::AutoScaling::AutoScalingGroup",
                metrics: Some((
                    namespace!("AWS/AutoScaling"),
                    by_identifier!("AutoScalingGroupName"),
                )),
                properties: &[
                    "MinSize",
                    "MaxSize",
                    "DesiredCapacity",
                    "HealthCheckType",
                    "HealthCheckGracePeriod",
                    "AvailabilityZones",
                    "LaunchTemplate.LaunchTemplateName",
                    "LaunchTemplate.Version",
                    "TargetGroupARNs",
                ],
                relationships: Some(auto_scaling_relationships),
                ..NO_TYPE
            },
            AwsType {
                type_name: ELBV2_LOAD_BALANCER,
                metrics: Some((elb_v2_namespace, elb_v2_dimensions)),
                name: Some(text_of!("LoadBalancerName")),
                properties: &[
                    "Type",
                    "Scheme",
                    "DNSName",
                    "IpAddressType",
                    "LoadBalancerName",
                    "SecurityGroups",
                    "Subnets",
                ],
                relationships: Some(elb_v2_relationships),
                endpoints: Some(dns_name_endpoint),
                ..NO_TYPE
            },
            AwsType {
                type_name: TARGET_GROUP,
                is_plumbing: true,
                ..NO_TYPE
            },
            // A classic load balancer: listed by Elastic Load Balancing's own API.
            AwsType {
                type_name: CLASSIC_LOAD_BALANCER,
                lister: Some(Lister::ClassicLoadBalancers),
                metrics: Some((namespace!("AWS/ELB"), classic_dimensions)),
                name: Some(text_of!("LoadBalancerName")),
                properties: &[
                    "Scheme",
                    "DNSName",
                    "VpcId",
                    "AvailabilityZones",
                    "Subnets",
                    "SecurityGroups",
                    "Listeners",
                    "HealthCheck.Target",
                ],
                relationships: Some(classic_relationships),
                endpoints: Some(dns_name_endpoint),
                quiet_when_refused: true,
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::ECS::Cluster",
                metrics: Some((namespace!("AWS/ECS"), ecs_cluster_dimensions)),
                properties: &["ClusterName", "Arn", "CapacityProviders"],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::ECS::Service",
                parent: Some(("AWS::ECS::Cluster", ecs_service_parent)),
                metrics: Some((namespace!("AWS/ECS"), ecs_service_dimensions)),
                name: Some(text_of!("ServiceName")),
                properties: &[
                    "ServiceName",
                    "ServiceArn",
                    "Cluster",
                    "DesiredCount",
                    "LaunchType",
                    "SchedulingStrategy",
                    "TaskDefinition",
                    "PlatformVersion",
                    "DeploymentConfiguration.MinimumHealthyPercent",
                    "DeploymentConfiguration.MaximumPercent",
                ],
                relationships: Some(ecs_service_relationships),
                ..NO_TYPE
            },
            // An EKS cluster: listed by EKS's own API, listed only, as a GKE cluster is.
            AwsType {
                type_name: EKS_CLUSTER,
                lister: Some(Lister::EksClusters),
                inventory_id: Some(InventoryId {
                    dimension: "ClusterName",
                    id: None,
                    arn: eks_arn,
                }),
                properties: &[
                    "Version",
                    "Status",
                    "PlatformVersion",
                    "Endpoint",
                    "ResourcesVpcConfig.VpcId",
                    "ResourcesVpcConfig.SubnetIds",
                    "ResourcesVpcConfig.SecurityGroupIds",
                    "ResourcesVpcConfig.ClusterSecurityGroupId",
                    "ResourcesVpcConfig.EndpointPublicAccess",
                    "ResourcesVpcConfig.EndpointPrivateAccess",
                    "KubernetesNetworkConfig.ServiceIpv4Cidr",
                    "KubernetesNetworkConfig.IpFamily",
                ],
                relationships: Some(eks_relationships),
                endpoints: Some(endpoint_property),
                quiet_when_refused: true,
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::Lambda::Function",
                metrics: Some((namespace!("AWS/Lambda"), by_identifier!("FunctionName"))),
                // Never Environment or Code: either can hold a secret.
                properties: &[
                    "Arn",
                    "Runtime",
                    "MemorySize",
                    "Timeout",
                    "Handler",
                    "Architectures",
                    "PackageType",
                    "EphemeralStorage.Size",
                    "VpcConfig.SubnetIds",
                    "VpcConfig.SecurityGroupIds",
                ],
                relationships: Some(lambda_relationships),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::RDS::DBInstance",
                metrics: Some((
                    namespace!("AWS/RDS"),
                    by_identifier!("DBInstanceIdentifier"),
                )),
                // Never MasterUserPassword or a connection string; the parameter group's name only.
                properties: &[
                    "DBInstanceClass",
                    "Engine",
                    "EngineVersion",
                    "DBParameterGroupName",
                    "MultiAZ",
                    "AllocatedStorage",
                    "StorageType",
                    "Iops",
                    "StorageEncrypted",
                    "Endpoint.Address",
                    "Endpoint.Port",
                    "DBClusterIdentifier",
                    "DBSubnetGroupName",
                    "AvailabilityZone",
                    "PubliclyAccessible",
                    "DeletionProtection",
                    "BackupRetentionPeriod",
                    "DBInstanceArn",
                ],
                relationships: Some(rds_instance_relationships),
                endpoints: Some(rds_instance_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::RDS::DBCluster",
                metrics: Some((namespace!("AWS/RDS"), by_identifier!("DBClusterIdentifier"))),
                properties: &[
                    "Engine",
                    "EngineVersion",
                    "EngineMode",
                    "Endpoint.Address",
                    "Endpoint.Port",
                    "ReadEndpoint.Address",
                    "DBSubnetGroupName",
                    "StorageEncrypted",
                    "DeletionProtection",
                    "ServerlessV2ScalingConfiguration.MinCapacity",
                    "ServerlessV2ScalingConfiguration.MaxCapacity",
                    "DBClusterArn",
                ],
                relationships: Some(rds_cluster_relationships),
                endpoints: Some(rds_cluster_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::ElastiCache::ReplicationGroup",
                metrics: Some((
                    namespace!("AWS/ElastiCache"),
                    by_identifier!("ReplicationGroupId"),
                )),
                // Never AuthToken.
                properties: &[
                    "CacheNodeType",
                    "Engine",
                    "EngineVersion",
                    "NumCacheClusters",
                    "NumNodeGroups",
                    "AutomaticFailoverEnabled",
                    "MultiAZEnabled",
                    "TransitEncryptionEnabled",
                    "AtRestEncryptionEnabled",
                    "PrimaryEndPoint.Address",
                    "ConfigurationEndPoint.Address",
                    "ReaderEndPoint.Address",
                ],
                relationships: Some(security_groups_relationships),
                endpoints: Some(cache_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::SQS::Queue",
                metrics: Some((namespace!("AWS/SQS"), queue_dimensions)),
                name: Some(queue_name_of),
                properties: &[
                    "Arn",
                    "FifoQueue",
                    "VisibilityTimeout",
                    "MessageRetentionPeriod",
                    "DelaySeconds",
                    "MaximumMessageSize",
                    "SqsManagedSseEnabled",
                ],
                relationships: Some(queue_relationships),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::SNS::Topic",
                metrics: Some((namespace!("AWS/SNS"), topic_dimensions)),
                properties: &["TopicName", "TopicArn", "FifoTopic"],
                relationships: Some(topic_relationships),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::DynamoDB::Table",
                metrics: Some((namespace!("AWS/DynamoDB"), by_identifier!("TableName"))),
                properties: &[
                    "Arn",
                    "BillingMode",
                    "TableClass",
                    "ProvisionedThroughput.ReadCapacityUnits",
                    "ProvisionedThroughput.WriteCapacityUnits",
                    "StreamSpecification.StreamViewType",
                    "PointInTimeRecoverySpecification.PointInTimeRecoveryEnabled",
                    "DeletionProtectionEnabled",
                ],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::Kinesis::Stream",
                metrics: Some((namespace!("AWS/Kinesis"), by_identifier!("StreamName"))),
                properties: &[
                    "Arn",
                    "ShardCount",
                    "RetentionPeriodHours",
                    "StreamModeDetails.StreamMode",
                ],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::StepFunctions::StateMachine",
                metrics: Some((namespace!("AWS/States"), by_identifier!("StateMachineArn"))),
                name: Some(state_machine_name),
                properties: &["StateMachineName", "StateMachineType"],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::ApiGateway::RestApi",
                metrics: Some((namespace!("AWS/ApiGateway"), rest_api_dimensions)),
                properties: &["Name", "RestApiId", "EndpointConfiguration.Types"],
                endpoints: Some(rest_api_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::ApiGatewayV2::Api",
                metrics: Some((namespace!("AWS/ApiGateway"), by_identifier!("ApiId"))),
                name: Some(text_of!("Name")),
                properties: &["Name", "ProtocolType", "ApiEndpoint"],
                endpoints: Some(api_endpoint),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::CloudFront::Distribution",
                is_global: true,
                metrics: Some((
                    namespace!("AWS/CloudFront"),
                    by_identifier!("DistributionId"),
                )),
                properties: &[
                    "DomainName",
                    "DistributionConfig.Aliases",
                    "DistributionConfig.Enabled",
                    "DistributionConfig.PriceClass",
                    "DistributionConfig.HttpVersion",
                ],
                relationships: Some(distribution_relationships),
                endpoints: Some(distribution_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::EFS::FileSystem",
                metrics: Some((namespace!("AWS/EFS"), by_identifier!("FileSystemId"))),
                properties: &["PerformanceMode", "ThroughputMode", "Encrypted", "Arn"],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::OpenSearchService::Domain",
                metrics: Some((namespace!("AWS/ES"), by_identifier!("DomainName"))),
                properties: &[
                    "EngineVersion",
                    "ClusterConfig.InstanceType",
                    "ClusterConfig.InstanceCount",
                    "DomainEndpoint",
                    "Arn",
                ],
                endpoints: Some(domain_endpoint),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::AppRunner::Service",
                metrics: Some((namespace!("AWS/AppRunner"), app_runner_dimensions)),
                name: Some(text_of!("ServiceName")),
                properties: &["ServiceName", "ServiceUrl", "Status"],
                endpoints: Some(service_url),
                ..NO_TYPE
            },
            // Listed by each service's own API, so they are on the account's page before they
            // report a metric. A role that may not list them yet lists everything else.
            AwsType {
                type_name: "AWS::WAFv2::WebACL",
                lister: Some(Lister::WafWebAcls),
                quiet_when_refused: true,
                metrics: Some((namespace!("AWS/WAFV2"), web_acl_dimensions)),
                name: Some(text_of!("Name")),
                properties: &[
                    "Name",
                    "Id",
                    "Scope",
                    "MetricName",
                    "Description",
                    "Capacity",
                    "ManagedByFirewallManager",
                ],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::NetworkFirewall::Firewall",
                lister: Some(Lister::NetworkFirewalls),
                quiet_when_refused: true,
                metrics: Some((namespace!("AWS/NetworkFirewall"), firewall_dimensions)),
                name: Some(text_of!("FirewallName")),
                properties: &["FirewallName", "TransitGatewayAttachmentId"],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::GlobalAccelerator::Accelerator",
                is_global: true,
                metrics_region: Some(GLOBAL_ACCELERATOR_REGION),
                lister: Some(Lister::GlobalAccelerators),
                quiet_when_refused: true,
                metrics: Some((namespace!("AWS/GlobalAccelerator"), accelerator_dimensions)),
                name: Some(text_of!("Name")),
                properties: &[
                    "Name",
                    "Status",
                    "Enabled",
                    "IpAddressType",
                    "DnsName",
                    "DualStackDnsName",
                ],
                endpoints: Some(accelerator_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::Cognito::UserPool",
                lister: Some(Lister::CognitoUserPools),
                quiet_when_refused: true,
                metrics: Some((namespace!("AWS/Cognito"), by_identifier!("UserPool"))),
                name: Some(text_of!("Name")),
                properties: &["Name", "Status"],
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::AppSync::GraphQLApi",
                lister: Some(Lister::AppSyncApis),
                quiet_when_refused: true,
                metrics: Some((namespace!("AWS/AppSync"), graphql_dimensions)),
                name: Some(text_of!("name")),
                properties: &["name", "apiType", "visibility", "GraphQLUrl"],
                endpoints: Some(graphql_endpoints),
                ..NO_TYPE
            },
            AwsType {
                type_name: "AWS::SageMaker::Endpoint",
                lister: Some(Lister::SageMakerEndpoints),
                quiet_when_refused: true,
                metrics: Some((namespace!("AWS/SageMaker"), sagemaker_dimensions)),
                name: Some(text_of!("EndpointName")),
                properties: &["EndpointName", "EndpointStatus"],
                ..NO_TYPE
            },
            // Listed by Elastic Beanstalk itself: Cloud Control knows an environment by its name
            // alone, and its ARN holds its application's.
            AwsType {
                type_name: "AWS::ElasticBeanstalk::Environment",
                lister: Some(Lister::BeanstalkEnvironments),
                quiet_when_refused: true,
                metrics: Some((namespace!("AWS/ElasticBeanstalk"), beanstalk_dimensions)),
                name: Some(text_of!("EnvironmentName")),
                properties: &[
                    "ApplicationName",
                    "EnvironmentId",
                    "VersionLabel",
                    "Status",
                    "Health",
                    "HealthStatus",
                    "Tier.Name",
                    "SolutionStackName",
                    "PlatformArn",
                ],
                endpoints: Some(beanstalk_endpoints),
                ..NO_TYPE
            },
        ]
    });

/// A type by its CloudFormation name (`getAwsInventoryType`).
pub fn inventory_type(type_name: &str) -> Option<&'static AwsType> {
    AWS_INVENTORY_TYPES
        .iter()
        .find(|candidate| candidate.type_name == type_name)
}

/// Whether a type is listed only for the edges it gives others.
pub fn is_plumbing(type_name: &str) -> bool {
    inventory_type(type_name).is_some_and(|candidate| candidate.is_plumbing)
}

/// The identity of a listed resource (`getAwsInventoryIdentity`): the one its metrics would
/// give it, through the ingest's resolver; or, for a type with no metrics, one of the same shape
/// from its id. None when what was listed names no resource.
pub fn identity_of(
    candidate: &AwsType,
    listed: &ListedResource,
    context: &AwsContext,
) -> Option<MonitoredResource> {
    if let Some((namespace, dimensions)) = candidate.metrics {
        let dimensions = dimensions(listed, context)?;
        let namespace = namespace(listed);
        let mut attributes: BTreeMap<String, String> = BTreeMap::new();
        attributes.insert("Namespace".to_string(), namespace.to_string());
        attributes.insert(
            "resource.cloud.account.id".to_string(),
            context.account_id.clone(),
        );
        attributes.insert("resource.cloud.region".to_string(), context.region.clone());
        for (name, value) in dimensions {
            attributes.insert(format!("Dimensions.{name}"), value);
        }
        let resolved =
            MonitoredResource::of(&format!("amazonaws.com/{namespace}/Inventory"), &attributes)?;
        // A rule of another type answering (EC2's group aggregate) is not this resource.
        return (resolved.resource_type == candidate.type_name).then_some(resolved);
    }
    let inventory_id = candidate.inventory_id?;
    let id = match inventory_id.id {
        Some(id) => id(listed),
        None => listed.identifier.clone(),
    };
    let id = trim_js(&id).to_string();
    if id.is_empty() {
        return None;
    }
    let pair = format!("{}={id}", inventory_id.dimension);
    Some(MonitoredResource::listed(
        "aws",
        candidate.type_name,
        &id,
        &(inventory_id.arn)(&id, context),
        &context.account_id,
        &context.region,
        &[
            "aws",
            context.account_id.as_str(),
            context.region.as_str(),
            candidate.type_name,
            pair.as_str(),
        ]
        .join("|"),
        Map::new(),
    ))
}

/// One listed resource as an inventory item (`buildAwsInventoryItem`), or none when it names no
/// resource. Its name is its Name tag, else its type's own name for it.
pub fn build_item(
    candidate: &AwsType,
    listed: &ListedResource,
    context: &AwsContext,
) -> Option<InventoryItem> {
    if candidate.is_plumbing {
        return None;
    }
    let resource = identity_of(candidate, listed, context)?;
    let tags = normalize_tags(listed.properties.get("Tags"));
    let display_name = tags
        .get("Name")
        .filter(|name| !name.is_empty())
        .cloned()
        .or_else(|| {
            candidate
                .name
                .map(|name| trim_js(&name(listed)).to_string())
        })
        .filter(|name| !name.is_empty());
    let mut source = listed.properties.clone();
    if let (Some(derived), Value::Object(fields)) = (candidate.derived, &mut source) {
        fields.extend(derived(listed));
    }
    Some(InventoryItem {
        resource,
        display_name,
        tags,
        properties: pick_properties(&source, candidate.properties),
        relationships: bound_relationships(
            &candidate
                .relationships
                .map(|relationships| relationships(listed, context))
                .unwrap_or_default(),
        ),
        endpoints: normalize_endpoints(
            candidate
                .endpoints
                .map(|endpoints| endpoints(listed, context))
                .unwrap_or_default()
                .iter()
                .map(Some),
        ),
    })
}

fn add_relationships(item: &mut InventoryItem, more: Vec<Relationship>) {
    let mut all = std::mem::take(&mut item.relationships);
    all.extend(more);
    item.relationships = bound_relationships(&all);
}

/// A NAT gateway's public addresses (`addAwsNatGatewayAddresses`): the Elastic IPs its
/// allocations name, or - when Elastic IPs could not be listed - DescribeNatGateways'. Kept as
/// its endpoints and its PublicIps so the blocklist refuses to block one.
pub fn add_nat_gateway_addresses(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    elastic_ips: &[ListedResource],
    public_ips_by_nat_gateway: Option<&HashMap<String, Vec<String>>>,
) {
    let address_by_allocation: HashMap<String, String> = elastic_ips
        .iter()
        .filter_map(|elastic_ip| {
            let allocation = elastic_ip_allocation_id(elastic_ip);
            let address = elastic_ip_address(elastic_ip);
            (!allocation.is_empty() && !address.is_empty()).then_some((allocation, address))
        })
        .collect();
    let has_fallback = public_ips_by_nat_gateway.is_some_and(|ips| !ips.is_empty());
    if address_by_allocation.is_empty() && !has_fallback {
        return;
    }
    for (index, item) in items.iter_mut().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        if item.resource.resource_type != NAT_GATEWAY {
            continue;
        }
        let mut addresses: Vec<String> = Vec::new();
        for address in nat_gateway_allocation_ids(&resource.properties)
            .iter()
            .filter_map(|allocation| address_by_allocation.get(allocation))
        {
            if !addresses.contains(address) {
                addresses.push(address.clone());
            }
        }
        let nat_gateway_id = Some(text_at(&resource.properties, "NatGatewayId"))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| resource.identifier.clone());
        for address in public_ips_by_nat_gateway
            .and_then(|ips| ips.get(&nat_gateway_id))
            .into_iter()
            .flatten()
        {
            if !addresses.contains(address) {
                addresses.push(address.clone());
            }
        }
        if addresses.is_empty() {
            continue;
        }
        let mut endpoints: Vec<Value> = item
            .endpoints
            .iter()
            .map(|host| Value::from(host.as_str()))
            .collect();
        endpoints.extend(
            addresses
                .iter()
                .map(|address| Value::from(address.as_str())),
        );
        item.endpoints = normalize_endpoints(endpoints.iter().map(Some));
        item.properties
            .insert("PublicIps".to_string(), json!(addresses));
    }
}

/// What a load balancer sends to, from its target groups (`addAwsLoadBalancerEdges`): a target
/// group names its load balancers and, for instance and Lambda targets, the targets; an ECS
/// service and an Auto Scaling group name the target groups they are registered in. The edges
/// are written on the load balancer.
pub fn add_load_balancer_edges(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    target_groups: &[ListedResource],
    context: &AwsContext,
) {
    let mut load_balancers_by_group: HashMap<String, Vec<String>> = HashMap::new();
    let mut targets_by_group: Vec<(String, Vec<String>)> = Vec::new();
    for group in target_groups {
        let arn = Some(text_at(&group.properties, "TargetGroupArn"))
            .filter(|arn| !arn.is_empty())
            .unwrap_or_else(|| group.identifier.clone())
            .to_lowercase();
        load_balancers_by_group
            .insert(arn.clone(), texts_at(&group.properties, "LoadBalancerArns"));
        let target_type = text_at(&group.properties, "TargetType").to_lowercase();
        if let Some(Value::Array(targets)) = group.properties.get("Targets") {
            if target_type == "instance" || target_type == "lambda" {
                let ids: Vec<String> = targets
                    .iter()
                    .map(|target| {
                        if target.is_object() {
                            text_at(target, "Id")
                        } else {
                            String::new()
                        }
                    })
                    .filter(|id| !id.is_empty())
                    .map(|id| {
                        if id.starts_with("arn:") {
                            id
                        } else {
                            arn_of(context, "ec2", &format!("instance/{id}"))
                        }
                    })
                    .collect();
                match targets_by_group.iter_mut().find(|(known, _)| *known == arn) {
                    Some((_, known)) => *known = ids,
                    None => targets_by_group.push((arn, ids)),
                }
            }
        }
    }
    let load_balancers: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.resource.resource_type == ELBV2_LOAD_BALANCER)
        .map(|(index, item)| (item.resource.provider_resource_id.to_lowercase(), index))
        .collect();
    let mut edges: Vec<(usize, String)> = Vec::new();
    let mut add_edge = |load_balancer_arn: &str, target: &str| {
        if let Some(index) = load_balancers.get(&load_balancer_arn.to_lowercase()) {
            if !target.is_empty() {
                edges.push((*index, target.to_string()));
            }
        }
    };
    // Instance and Lambda targets.
    for (group, targets) in &targets_by_group {
        for load_balancer in load_balancers_by_group.get(group).into_iter().flatten() {
            for target in targets {
                add_edge(load_balancer, target);
            }
        }
    }
    // ECS services and Auto Scaling groups registered in a target group.
    for (index, item) in items.iter().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        let groups: Vec<String> = match item.resource.resource_type.as_str() {
            "AWS::ECS::Service" => match resource.properties.get("LoadBalancers") {
                Some(Value::Array(entries)) => entries
                    .iter()
                    .map(|entry| {
                        if entry.is_object() {
                            text_at(entry, "TargetGroupArn")
                        } else {
                            String::new()
                        }
                    })
                    .collect(),
                _ => Vec::new(),
            },
            "AWS::AutoScaling::AutoScalingGroup" => {
                texts_at(&resource.properties, "TargetGroupARNs")
            }
            _ => Vec::new(),
        };
        for group in groups {
            for load_balancer in load_balancers_by_group
                .get(&group.to_lowercase())
                .into_iter()
                .flatten()
            {
                add_edge(load_balancer, &item.resource.provider_resource_id);
            }
        }
    }
    for (index, target) in edges {
        add_relationships(
            &mut items[index],
            vec![Relationship::new(RelationshipKind::RoutesTo, target, None)],
        );
    }
}

/// The interfaces' facts on a load balancer (`AWS_LOAD_BALANCER_INTERFACE_PROPERTIES`).
pub const INTERFACE_ADDRESSES: &str = "InterfaceAddresses";
pub const INTERFACE_SUBNETS: &str = "InterfaceSubnets";
pub const INTERFACES_READ: &str = "InterfacesRead";
/// What a Network or Classic Load Balancer passes on (`AWS_PASS_ON_PROPERTIES`).
pub const CLIENT_IP_PRESERVATION: &str = "ClientIpPreservation";
pub const TARGET_GROUPS_WITHOUT_CLIENT_IP: &str = "TargetGroupsWithoutClientIp";
pub const SUBNET_CIDR_BLOCKS: &str = "SubnetCidrBlocks";
pub const UNREAD_SUBNETS: &str = "UnreadSubnets";

/// Whether a listed target group keeps the client's own address on the connection
/// (`doesAwsTargetGroupKeepClientIp`): always for one that cannot drop it; for a TCP or TLS one,
/// what `preserve_client_ip.enabled` says, else its default (instances keep it); none when its
/// attributes were not read.
pub fn target_group_keeps_client_ip(group: &ListedResource) -> Option<bool> {
    if !super::aws_service_listings::can_target_group_drop_client_ip(group) {
        return Some(true);
    }
    let Some(Value::Array(attributes)) = group.properties.get("TargetGroupAttributes") else {
        return None;
    };
    for attribute in attributes.iter().filter(|attribute| attribute.is_object()) {
        if text_at(attribute, "Key") == super::aws_service_listings::PRESERVE_CLIENT_IP_ATTRIBUTE {
            return Some(text_at(attribute, "Value").to_lowercase() == "true");
        }
    }
    let target_type = text_at(&group.properties, "TargetType").to_lowercase();
    Some(target_type.is_empty() || target_type == "instance")
}

/// A target group's name: its own, else what its ARN names (`targetGroupName`).
fn target_group_name(group: &ListedResource) -> String {
    let name = Some(text_at(&group.properties, "TargetGroupName"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| text_at(&group.properties, "Name"));
    if !name.is_empty() {
        return name;
    }
    let arn = Some(text_at(&group.properties, "TargetGroupArn"))
        .filter(|arn| !arn.is_empty())
        .unwrap_or_else(|| group.identifier.clone());
    let parts: Vec<&str> = arn.split('/').collect();
    if parts.len() >= 3 {
        parts[parts.len() - 2].to_string()
    } else {
        arn
    }
}

/// The interfaces a load balancer reaches its targets from, kept on it for Security Events
/// (`addAwsLoadBalancerInterfaceFacts`): their addresses, their subnets, and whether the
/// listing was whole.
pub fn add_load_balancer_interface_facts(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    listing: &super::aws_service_listings::InterfaceListing,
) {
    let mut by_load_balancer: HashMap<
        &str,
        Vec<&super::aws_service_listings::LoadBalancerInterface>,
    > = HashMap::new();
    for interface in &listing.interfaces {
        by_load_balancer
            .entry(interface.load_balancer.as_str())
            .or_default()
            .push(interface);
    }
    for (index, item) in items.iter_mut().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        let key = match item.resource.resource_type.as_str() {
            ELBV2_LOAD_BALANCER => super::aws_service_listings::elb_v2_interface_key(
                &item.resource.provider_resource_id,
            ),
            CLASSIC_LOAD_BALANCER => Some(text_at(&resource.properties, "LoadBalancerName"))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| resource.identifier.clone())
                .trim()
                .to_lowercase(),
            _ => String::new(),
        };
        if key.is_empty() {
            continue;
        }
        let found = by_load_balancer
            .get(key.as_str())
            .map_or(&[][..], Vec::as_slice);
        let mut addresses: Vec<String> = Vec::new();
        let mut subnets: Vec<String> = Vec::new();
        for interface in found {
            for address in &interface.addresses {
                if !addresses.contains(address) {
                    addresses.push(address.clone());
                }
            }
            if !interface.subnet_id.is_empty() && !subnets.contains(&interface.subnet_id) {
                subnets.push(interface.subnet_id.clone());
            }
        }
        item.properties
            .insert(INTERFACE_ADDRESSES.to_string(), json!(addresses));
        item.properties
            .insert(INTERFACE_SUBNETS.to_string(), json!(subnets));
        item.properties
            .insert(INTERFACES_READ.to_string(), Value::Bool(listing.is_read));
    }
}

/// Whether a Network or Classic Load Balancer passes on what a client wrote from its own
/// addresses, and its subnets' ranges (`addAwsPassOnLoadBalancerFacts`).
pub fn add_pass_on_load_balancer_facts(
    items: &mut [InventoryItem],
    listed: &[Option<&ListedResource>],
    target_groups: &[ListedResource],
    are_target_groups_listed: bool,
    subnets: &[ListedResource],
) {
    let mut subnet_ranges: HashMap<String, Vec<String>> = HashMap::new();
    for subnet in subnets {
        let id = Some(text_at(&subnet.properties, "SubnetId"))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| subnet.identifier.clone())
            .to_lowercase();
        if !id.is_empty() {
            let mut ranges = texts_at(&subnet.properties, "CidrBlock");
            ranges.extend(texts_at(&subnet.properties, "Ipv6CidrBlocks"));
            subnet_ranges.insert(id, ranges);
        }
    }
    for (index, item) in items.iter_mut().enumerate() {
        let Some(resource) = listed.get(index).copied().flatten() else {
            continue;
        };
        let resource_type = item.resource.resource_type.as_str();
        if resource_type != ELBV2_LOAD_BALANCER && resource_type != CLASSIC_LOAD_BALANCER {
            continue;
        }
        let declared = text_at(&resource.properties, "Type").to_lowercase();
        let is_network = resource_type == ELBV2_LOAD_BALANCER
            && (declared == "network"
                || (declared.is_empty()
                    && item
                        .resource
                        .provider_resource_id
                        .to_lowercase()
                        .contains(":loadbalancer/net/")));
        if resource_type == ELBV2_LOAD_BALANCER && !is_network {
            continue;
        }
        let mut ranges: Vec<String> = Vec::new();
        let mut unread: Vec<String> = Vec::new();
        for subnet in texts_at(&resource.properties, "Subnets") {
            match subnet_ranges
                .get(&subnet.to_lowercase())
                .filter(|found| !found.is_empty())
            {
                Some(found) => ranges.extend(found.iter().cloned()),
                None => unread.push(subnet),
            }
        }
        let mut unique_ranges: Vec<String> = Vec::new();
        for range in ranges {
            if !unique_ranges.contains(&range) {
                unique_ranges.push(range);
            }
        }
        item.properties
            .insert(SUBNET_CIDR_BLOCKS.to_string(), json!(unique_ranges));
        if !unread.is_empty() {
            item.properties
                .insert(UNREAD_SUBNETS.to_string(), json!(unread));
        }
        if is_network {
            let arn = item.resource.provider_resource_id.to_lowercase();
            let mut without: Vec<String> = Vec::new();
            let mut is_unknown = !are_target_groups_listed;
            for group in target_groups.iter().filter(|group| {
                texts_at(&group.properties, "LoadBalancerArns")
                    .iter()
                    .any(|load_balancer| load_balancer.to_lowercase() == arn)
            }) {
                match target_group_keeps_client_ip(group) {
                    None => is_unknown = true,
                    Some(false) => without.push(target_group_name(group)),
                    Some(true) => {}
                }
            }
            let preservation = if !without.is_empty() {
                "Off"
            } else if is_unknown {
                "Unknown"
            } else {
                "On"
            };
            item.properties.insert(
                CLIENT_IP_PRESERVATION.to_string(),
                Value::from(preservation),
            );
            if !without.is_empty() {
                item.properties
                    .insert(TARGET_GROUPS_WITHOUT_CLIENT_IP.to_string(), json!(without));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What Node's `AwsInventoryCatalog.ts` made of Cloud Control listings (at `9d77202ce4e`, by a
    /// script run against it): each sample of every type as an item, and the Region's items once
    /// the load balancers' and NAT gateways' edges were drawn.
    const NODE: &str = include_str!("fixtures/node_aws_inventory.json");

    fn listed_of(value: &Value) -> ListedResource {
        ListedResource {
            identifier: value["identifier"].as_str().unwrap_or_default().to_string(),
            properties: value["properties"].clone(),
        }
    }

    fn item_json(item: &InventoryItem) -> Value {
        json!({
            "resource": {
                "provider": item.resource.provider,
                "resourceType": item.resource.resource_type,
                "name": item.resource.name,
                "providerResourceId": item.resource.provider_resource_id,
                "accountId": item.resource.account_id,
                "region": item.resource.region,
                "resourceGroup": item.resource.resource_group,
                "identifier": item.resource.identifier(),
            },
            "displayName": item.display_name,
            "tags": item.tags,
            "properties": item.properties,
            "relationships": item.relationships.iter().map(Relationship::to_json).collect::<Vec<_>>(),
            "endpoints": item.endpoints,
            "fingerprint": item.fingerprint(),
        })
    }

    #[test]
    fn every_listed_resource_becomes_the_item_node_made_of_it() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let account_id = node["accountId"].as_str().unwrap_or_default().to_string();
        let region = node["region"].as_str().unwrap_or_default().to_string();
        let cases = node["cases"].as_array().ok_or("no cases")?;
        assert_eq!(AWS_INVENTORY_TYPES.len(), 36);
        for case in cases {
            let type_name = case["type"].as_str().unwrap_or_default();
            let candidate = inventory_type(type_name).ok_or(type_name.to_string())?;
            let context = AwsContext {
                account_id: account_id.clone(),
                region: candidate
                    .metrics_region
                    .map_or_else(|| region.clone(), str::to_string),
            };
            let made = build_item(candidate, &listed_of(&case["listed"]), &context);
            assert_eq!(
                made.as_ref().map_or(Value::Null, item_json),
                case["item"],
                "{type_name}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_regions_edges_are_drawn_as_node_drew_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let context = AwsContext {
            account_id: node["accountId"].as_str().unwrap_or_default().to_string(),
            region: node["region"].as_str().unwrap_or_default().to_string(),
        };
        let mut items = Vec::new();
        let mut sources: Vec<ListedResource> = Vec::new();
        let mut elastic_ips = Vec::new();
        for case in node["cases"].as_array().ok_or("no cases")? {
            let type_name = case["type"].as_str().unwrap_or_default();
            let candidate = inventory_type(type_name).ok_or(type_name.to_string())?;
            let listed = listed_of(&case["listed"]);
            if type_name == ELASTIC_IP {
                elastic_ips.push(listed.clone());
            }
            if candidate.lister.is_some() || candidate.metrics_region.is_some() {
                continue;
            }
            if let Some(item) = build_item(candidate, &listed, &context) {
                items.push(item);
                sources.push(listed);
            }
        }
        let target_groups = vec![ListedResource {
            identifier: "arn:aws:elasticloadbalancing:eu-west-1:123456789012:targetgroup/web/abc"
                .to_string(),
            properties: json!({
                "TargetType": "instance",
                "LoadBalancerArns": ["arn:aws:elasticloadbalancing:eu-west-1:123456789012:loadbalancer/app/web/50dc6c495c0c9188"],
                "Targets": [{ "Id": "i-0abc" }, { "Id": "arn:aws:lambda:eu-west-1:123456789012:function:resize" }],
            }),
        }];
        let listed: Vec<Option<&ListedResource>> = sources.iter().map(Some).collect();
        add_load_balancer_edges(&mut items, &listed, &target_groups, &context);
        add_nat_gateway_addresses(&mut items, &listed, &elastic_ips, None);
        let edged: Vec<Value> = items
            .iter()
            .map(|item| {
                json!({
                    "providerResourceId": item.resource.provider_resource_id,
                    "relationships": item.relationships.iter().map(Relationship::to_json).collect::<Vec<_>>(),
                    "endpoints": item.endpoints,
                    "properties": item.properties,
                })
            })
            .collect();
        assert_eq!(Value::Array(edged), node["edged"]);
        assert_eq!(
            json!(security_group_rules(
                node["cases"]
                    .as_array()
                    .and_then(|cases| cases.iter().find(|case| case["type"] == SECURITY_GROUP))
                    .and_then(|case| case["listed"]["properties"].get("SecurityGroupIngress")),
                "from"
            )),
            node["securityGroupRules"]
        );
        Ok(())
    }

    #[test]
    fn a_load_balancers_interfaces_and_what_it_passes_on_are_kept_as_node_kept_them() -> TestResult
    {
        let node: Value =
            serde_json::from_str(include_str!("fixtures/node_aws_service_listings.json"))?;
        let context = AwsContext {
            account_id: "123456789012".to_string(),
            region: "eu-west-1".to_string(),
        };
        let mut items = Vec::new();
        let mut sources = Vec::new();
        for entry in node["lbs"].as_array().ok_or("no load balancers")? {
            let candidate =
                inventory_type(entry["type"].as_str().unwrap_or_default()).ok_or("no type")?;
            let listed = listed_of(&entry["listed"]);
            items.push(build_item(candidate, &listed, &context).ok_or("no item")?);
            sources.push(listed);
        }
        let interfaces = super::super::aws_service_listings::InterfaceListing {
            interfaces: node["interfaceListing"]["interfaces"]
                .as_array()
                .into_iter()
                .flatten()
                .map(
                    |interface| super::super::aws_service_listings::LoadBalancerInterface {
                        load_balancer: interface["loadBalancer"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                        subnet_id: interface["subnetId"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                        addresses: interface["addresses"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect(),
                    },
                )
                .collect(),
            is_read: true,
        };
        let groups: Vec<ListedResource> = node["groupsListed"]
            .as_array()
            .into_iter()
            .flatten()
            .map(listed_of)
            .collect();
        let subnets: Vec<ListedResource> = node["subnets"]
            .as_array()
            .into_iter()
            .flatten()
            .map(listed_of)
            .collect();
        let listed: Vec<Option<&ListedResource>> = sources.iter().map(Some).collect();
        add_load_balancer_interface_facts(&mut items, &listed, &interfaces);
        add_pass_on_load_balancer_facts(&mut items, &listed, &groups, true, &subnets);
        let facts: Vec<Value> = items
            .iter()
            .map(|item| json!({ "providerResourceId": item.resource.provider_resource_id, "properties": item.properties }))
            .collect();
        assert_eq!(Value::Array(facts), node["facts"]);
        Ok(())
    }
}
