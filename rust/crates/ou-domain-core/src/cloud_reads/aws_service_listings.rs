//! The resources some AWS services list themselves, for the inventory (Node's
//! `AwsServiceListings.ts`, `AwsClassicLoadBalancers.ts`, `AwsEksClusters.ts` and
//! `AwsBeanstalkEnvironments.ts`): Cloud Control lists none of them with the name their metrics
//! give them, or not at all. Each is handed on as Cloud Control would list it: an identifier, and
//! the properties the inventory keeps.
//!
//! - WAF: `ListWebACLs` (JSON 1.1), REGIONAL in each Region and CLOUDFRONT in US East
//!   (N. Virginia), then `GetWebACL` for each: its metrics name it by its metric name.
//! - Network Firewall: `ListFirewalls` (JSON 1.0).
//! - Global Accelerator: `ListAccelerators` (JSON 1.1), in US West (Oregon) alone.
//! - Cognito: `ListUserPools` (JSON 1.1), at most 60 a page.
//! - AppSync: `GET /v1/apis` (REST), at most 25 a page.
//! - SageMaker: `ListEndpoints` (JSON 1.1), at `api.sagemaker`.
//! - Classic load balancers: Elastic Load Balancing's `DescribeLoadBalancers` (query API).
//! - EKS: `GET /clusters` and `GET /clusters/{name}` (REST).
//! - Elastic Beanstalk: `DescribeEnvironments` (query API).
//!
//! Each is a free read of configuration the connection's role holds from its setup command; a
//! role set up before is refused, and the inventory goes on without the type, without a warning.

use super::aws_inventory_catalog::{
    partition_of, ListedResource, Lister, GLOBAL_ACCELERATOR_REGION,
};
use crate::cloud_costs::aws::{read_rest, send_json, send_json_to, JsonCall};
use crate::cloud_costs::records::{ReadBudget, ReadError};
use crate::cloud_savings::aws::{read_query, AwsKeys};
use crate::cloud_savings::cloud::{CloudError, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use crate::cloud_savings::xml::{decoded, read_children, read_tag, read_tags};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Pages of one type in one Region at most (`AWS_SERVICE_LISTING_MAX_PAGES`).
pub const SERVICE_LISTING_MAX_PAGES: usize = 20;
/// The Region a CloudFront distribution's web ACLs are listed and measured in.
const WAF_CLOUDFRONT_REGION: &str = "us-east-1";
/// `ELASTIC_LOAD_BALANCING_API_VERSION`.
const ELASTIC_LOAD_BALANCING_API_VERSION: &str = "2012-06-01";
/// Pages of classic load balancers of one Region at most: 8,000.
const CLASSIC_MAX_PAGES: usize = 20;
/// Pages of EKS cluster names of one Region at most (`AWS_EKS_MAX_PAGES`).
const EKS_MAX_PAGES: usize = 5;
/// Clusters described in one Region at most; past it the listing is not complete.
const EKS_MAX_CLUSTERS_PER_REGION: usize = 100;

/// One listing (`AwsCloudControlListing`).
#[derive(Debug, Default)]
pub struct ServiceListing {
    pub resources: Vec<ListedResource>,
    pub complete: bool,
}

/// The properties named that a listing answered, as text, number or boolean (`pick`).
fn pick(item: &Value, names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .filter_map(|name| {
            let value = item.get(*name)?;
            matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
                .then(|| ((*name).to_string(), value.clone()))
        })
        .collect()
}

fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// Every page of one JSON-protocol list (`listPages`): `read` takes each answer's items.
#[allow(clippy::too_many_arguments)]
async fn list_pages(
    clouds: &Clouds,
    keys: &AwsKeys,
    budget: &ReadBudget,
    call: JsonCall<'_>,
    body: Value,
    token_field: &str,
    read: impl Fn(&Value) -> Vec<ListedResource>,
) -> Result<ServiceListing, ReadError> {
    let mut listing = ServiceListing::default();
    let mut token = String::new();
    for _ in 0..SERVICE_LISTING_MAX_PAGES {
        let mut page = body.clone();
        if !token.is_empty() {
            page[token_field] = Value::from(token.as_str());
        }
        let answer = send_json(clouds, keys, call, &page, budget).await?;
        listing.resources.extend(read(&answer));
        let next = text(answer.get(token_field));
        if next.is_empty() || next == token {
            listing.complete = true;
            return Ok(listing);
        }
        token = next;
    }
    Ok(listing)
}

fn items<'a>(answer: &'a Value, key: &str) -> &'a [Value] {
    answer
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn listed(identifier: String, properties: Map<String, Value>) -> ListedResource {
    ListedResource {
        identifier,
        properties: Value::Object(properties),
    }
}

/// A Region's web ACLs, and in US East (N. Virginia) a CloudFront distribution's too, each
/// with the metric name its metrics carry (`listWafWebAcls`).
async fn waf_web_acls(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let mut scopes = vec!["REGIONAL"];
    // CloudFront's web ACLs are the commercial partition's, in US East (N. Virginia).
    if region == WAF_CLOUDFRONT_REGION && partition_of(region) == "aws" {
        scopes.push("CLOUDFRONT");
    }
    let mut result = ServiceListing {
        complete: true,
        ..ServiceListing::default()
    };
    for scope in scopes {
        let step = format!("WAF web ACLs request ({scope}) in {region}");
        let call = JsonCall {
            service: "wafv2",
            region,
            target: "AWSWAF_20190729.ListWebACLs",
            step: &step,
            json_version: "1.1",
            provider_title: "AWS WAF",
        };
        let listing = list_pages(
            clouds,
            keys,
            budget,
            call,
            json!({ "Scope": scope, "Limit": 100 }),
            "NextMarker",
            |answer| {
                items(answer, "WebACLs")
                    .iter()
                    .filter_map(|acl| {
                        let arn = text(acl.get("ARN"));
                        if arn.is_empty() {
                            return None;
                        }
                        let mut properties = pick(acl, &["Name", "Id", "ARN", "Description"]);
                        properties.insert("Scope".to_string(), Value::from(scope));
                        Some(listed(arn, properties))
                    })
                    .collect()
            },
        )
        .await?;
        result.complete = result.complete && listing.complete;
        for acl in listing.resources {
            let name = text(acl.properties.get("Name"));
            let id = text(acl.properties.get("Id"));
            if name.is_empty() || id.is_empty() {
                continue;
            }
            // Its metric name: what its metrics call it, which need not be its name.
            let step = format!("WAF web ACL request in {region}");
            let call = JsonCall {
                service: "wafv2",
                region,
                target: "AWSWAF_20190729.GetWebACL",
                step: &step,
                json_version: "1.1",
                provider_title: "AWS WAF",
            };
            let answer = send_json(
                clouds,
                keys,
                call,
                &json!({ "Name": name, "Scope": scope, "Id": id }),
                budget,
            )
            .await?;
            let web_acl = answer.get("WebACL").cloned().unwrap_or_else(|| json!({}));
            let metric_name = text(
                web_acl
                    .get("VisibilityConfig")
                    .and_then(|config| config.get("MetricName")),
            );
            let mut properties = acl.properties.as_object().cloned().unwrap_or_default();
            if !metric_name.is_empty() {
                properties.insert("MetricName".to_string(), Value::from(metric_name));
            }
            properties.extend(pick(&web_acl, &["Capacity", "ManagedByFirewallManager"]));
            result.resources.push(listed(acl.identifier, properties));
        }
    }
    Ok(result)
}

/// `listNetworkFirewalls`.
async fn network_firewalls(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let step = format!("Network Firewall firewalls request in {region}");
    let call = JsonCall {
        service: "network-firewall",
        region,
        target: "NetworkFirewall_20201112.ListFirewalls",
        step: &step,
        json_version: "1.0",
        provider_title: "AWS Network Firewall",
    };
    list_pages(
        clouds,
        keys,
        budget,
        call,
        json!({ "MaxResults": 100 }),
        "NextToken",
        |answer| {
            items(answer, "Firewalls")
                .iter()
                .filter_map(|firewall| {
                    let arn = text(firewall.get("FirewallArn"));
                    (!arn.is_empty() && !text(firewall.get("FirewallName")).is_empty()).then(|| {
                        listed(
                            arn,
                            pick(
                                firewall,
                                &["FirewallName", "FirewallArn", "TransitGatewayAttachmentId"],
                            ),
                        )
                    })
                })
                .collect()
        },
    )
    .await
}

/// Every accelerator of the account, from US West (Oregon), whatever Region the inventory lists
/// it from (`listGlobalAccelerators`).
async fn global_accelerators(
    clouds: &Clouds,
    keys: &AwsKeys,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let step = format!("Global Accelerator accelerators request in {GLOBAL_ACCELERATOR_REGION}");
    let call = JsonCall {
        service: "globalaccelerator",
        region: GLOBAL_ACCELERATOR_REGION,
        target: "GlobalAccelerator_V20180706.ListAccelerators",
        step: &step,
        json_version: "1.1",
        provider_title: "AWS Global Accelerator",
    };
    list_pages(
        clouds,
        keys,
        budget,
        call,
        json!({ "MaxResults": 100 }),
        "NextToken",
        |answer| {
            items(answer, "Accelerators")
                .iter()
                .filter_map(|accelerator| {
                    let arn = text(accelerator.get("AcceleratorArn"));
                    (!arn.is_empty()).then(|| {
                        listed(
                            arn,
                            pick(
                                accelerator,
                                &[
                                    "AcceleratorArn",
                                    "Name",
                                    "Status",
                                    "Enabled",
                                    "IpAddressType",
                                    "DnsName",
                                    "DualStackDnsName",
                                ],
                            ),
                        )
                    })
                })
                .collect()
        },
    )
    .await
}

/// `listCognitoUserPools`: MaxResults is required, and at most 60.
async fn cognito_user_pools(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let step = format!("Cognito user pools request in {region}");
    let call = JsonCall {
        service: "cognito-idp",
        region,
        target: "AWSCognitoIdentityProviderService.ListUserPools",
        step: &step,
        json_version: "1.1",
        provider_title: "Amazon Cognito",
    };
    list_pages(
        clouds,
        keys,
        budget,
        call,
        json!({ "MaxResults": 60 }),
        "NextToken",
        |answer| {
            items(answer, "UserPools")
                .iter()
                .filter_map(|pool| {
                    let id = text(pool.get("Id"));
                    (!id.is_empty()).then(|| listed(id, pick(pool, &["Id", "Name", "Status"])))
                })
                .collect()
        },
    )
    .await
}

/// `listSageMakerEndpoints`: SageMaker's API answers at `api.sagemaker`, its runtime at
/// `runtime.sagemaker`.
async fn sagemaker_endpoints(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let step = format!("SageMaker endpoints request in {region}");
    let call = JsonCall {
        service: "sagemaker",
        region,
        target: "SageMaker.ListEndpoints",
        step: &step,
        json_version: "1.1",
        provider_title: "Amazon SageMaker",
    };
    // Signed for "sagemaker", sent to its API's own host.
    let url = clouds.endpoints.aws("api.sagemaker", region);
    let mut listing = ServiceListing::default();
    let mut token = String::new();
    for _ in 0..SERVICE_LISTING_MAX_PAGES {
        let mut body = json!({ "MaxResults": 100 });
        if !token.is_empty() {
            body["NextToken"] = Value::from(token.as_str());
        }
        let answer = send_json_to(clouds, keys, &url, call, &body, budget).await?;
        listing
            .resources
            .extend(items(&answer, "Endpoints").iter().filter_map(|endpoint| {
                let arn = text(endpoint.get("EndpointArn"));
                (!arn.is_empty() && !text(endpoint.get("EndpointName")).is_empty()).then(|| {
                    listed(
                        arn,
                        pick(endpoint, &["EndpointName", "EndpointArn", "EndpointStatus"]),
                    )
                })
            }));
        let next = text(answer.get("NextToken"));
        if next.is_empty() || next == token {
            listing.complete = true;
            return Ok(listing);
        }
        token = next;
    }
    Ok(listing)
}

/// `listAppSyncApis`: `GET /v1/apis`, at most 25 a page.
async fn appsync_apis(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let step = format!("AppSync GraphQL APIs request in {region}");
    let mut listing = ServiceListing::default();
    let mut token = String::new();
    for _ in 0..SERVICE_LISTING_MAX_PAGES {
        let mut query = vec![("maxResults", "25".to_string())];
        if !token.is_empty() {
            query.push(("nextToken", token.clone()));
        }
        let answer = read_rest(
            clouds,
            keys,
            "appsync",
            region,
            "/v1/apis",
            &query,
            &step,
            "AWS AppSync",
            budget,
        )
        .await?;
        for api in items(&answer, "graphqlApis") {
            let arn = text(api.get("arn"));
            let api_id = text(api.get("apiId"));
            if arn.is_empty() || api_id.is_empty() {
                continue;
            }
            let mut properties = pick(api, &["name", "apiId", "arn", "apiType", "visibility"]);
            let url = text(api.get("uris").and_then(|uris| uris.get("GRAPHQL")));
            if !url.is_empty() {
                properties.insert("GraphQLUrl".to_string(), Value::from(url));
            }
            listing.resources.push(listed(arn, properties));
        }
        let next = text(answer.get("nextToken"));
        if next.is_empty() || next == token {
            listing.complete = true;
            return Ok(listing);
        }
        token = next;
    }
    Ok(listing)
}

fn texts_of(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(Value::from)
        .collect()
}

/// DescribeCluster's `cluster` as a listed resource; none without its name (`readEksCluster`).
pub fn read_eks_cluster(cluster: &Value) -> Option<ListedResource> {
    let name = text(cluster.get("name"));
    if name.is_empty() {
        return None;
    }
    let object = |key: &str| {
        cluster
            .get(key)
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}))
    };
    let vpc = object("resourcesVpcConfig");
    let network = object("kubernetesNetworkConfig");
    let mut properties = Map::new();
    properties.insert("Name".to_string(), Value::from(name.as_str()));
    for (from, to) in [
        ("arn", "Arn"),
        ("version", "Version"),
        ("status", "Status"),
        ("endpoint", "Endpoint"),
        ("platformVersion", "PlatformVersion"),
    ] {
        let value = text(cluster.get(from));
        if !value.is_empty() {
            properties.insert(to.to_string(), Value::from(value));
        }
    }
    let mut vpc_config = Map::new();
    vpc_config.insert(
        "SubnetIds".to_string(),
        Value::Array(texts_of(vpc.get("subnetIds"))),
    );
    vpc_config.insert(
        "SecurityGroupIds".to_string(),
        Value::Array(texts_of(vpc.get("securityGroupIds"))),
    );
    for (from, to) in [
        ("vpcId", "VpcId"),
        ("clusterSecurityGroupId", "ClusterSecurityGroupId"),
    ] {
        let value = text(vpc.get(from));
        if !value.is_empty() {
            vpc_config.insert(to.to_string(), Value::from(value));
        }
    }
    for (from, to) in [
        ("endpointPublicAccess", "EndpointPublicAccess"),
        ("endpointPrivateAccess", "EndpointPrivateAccess"),
    ] {
        if let Some(flag) = vpc.get(from).and_then(Value::as_bool) {
            vpc_config.insert(to.to_string(), Value::Bool(flag));
        }
    }
    properties.insert("ResourcesVpcConfig".to_string(), Value::Object(vpc_config));
    let mut network_config = Map::new();
    for (from, to) in [
        ("serviceIpv4Cidr", "ServiceIpv4Cidr"),
        ("ipFamily", "IpFamily"),
    ] {
        let value = text(network.get(from));
        if !value.is_empty() {
            network_config.insert(to.to_string(), Value::from(value));
        }
    }
    if !network_config.is_empty() {
        properties.insert(
            "KubernetesNetworkConfig".to_string(),
            Value::Object(network_config),
        );
    }
    let tags = object("tags");
    if tags.as_object().is_some_and(|tags| !tags.is_empty()) {
        properties.insert("Tags".to_string(), tags);
    }
    Some(listed(name, properties))
}

/// `listEksClusters`: the Region's cluster names, five pages at most, then each described - a
/// hundred at most; past that the listing is not complete.
async fn eks_clusters(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let mut names: Vec<String> = Vec::new();
    let mut token = String::new();
    let mut complete = false;
    let step = format!("EKS clusters request in {region}");
    for _ in 0..EKS_MAX_PAGES {
        let mut query = vec![("maxResults", "100".to_string())];
        if !token.is_empty() {
            query.push(("nextToken", token.clone()));
        }
        let answer = read_rest(
            clouds,
            keys,
            "eks",
            region,
            "/clusters",
            &query,
            &step,
            "Amazon EKS",
            budget,
        )
        .await?;
        for name in texts_of(answer.get("clusters"))
            .iter()
            .filter_map(Value::as_str)
        {
            if !names.iter().any(|known| known == name) {
                names.push(name.to_string());
            }
        }
        let next = text(answer.get("nextToken"));
        if next.is_empty() || next == token {
            complete = true;
            break;
        }
        token = next;
    }
    if names.len() > EKS_MAX_CLUSTERS_PER_REGION {
        complete = false;
    }
    let mut listing = ServiceListing {
        complete,
        ..ServiceListing::default()
    };
    for name in names.iter().take(EKS_MAX_CLUSTERS_PER_REGION) {
        let step = format!("EKS cluster {name} request in {region}");
        let path = format!(
            "/clusters/{}",
            percent_encoding::utf8_percent_encode(name, crate::cloud_savings::cloud::URI_COMPONENT)
        );
        let answer = read_rest(
            clouds,
            keys,
            "eks",
            region,
            &path,
            &[],
            &step,
            "Amazon EKS",
            budget,
        )
        .await?;
        if let Some(cluster) = read_eks_cluster(answer.get("cluster").unwrap_or(&Value::Null)) {
            listing.resources.push(cluster);
        }
    }
    Ok(listing)
}

/// The text at a slash path of an element's own children ("HealthCheck/Target"), as Node's
/// `xmlText` reads it: "" when a step is not there.
fn xml_text(element: &str, path: &str) -> String {
    let mut current = element.to_string();
    let steps: Vec<&str> = path.split('/').collect();
    for (index, step) in steps.iter().enumerate() {
        let Some(child) = read_children(&current, step).into_iter().next() else {
            return String::new();
        };
        if index == steps.len() - 1 {
            return decoded(&child);
        }
        current = child;
    }
    String::new()
}

/// The `<member>`s of a list child of an element (`xmlList(element, "Subnets")`).
fn xml_members(element: &str, path: &str) -> Vec<String> {
    let mut current = element.to_string();
    for step in path.split('/').filter(|step| !step.is_empty()) {
        match read_children(&current, step).into_iter().next() {
            Some(child) => current = child,
            None => return Vec::new(),
        }
    }
    read_children(&current, "member")
}

fn xml_texts(element: &str, path: &str) -> Vec<Value> {
    xml_members(element, path)
        .iter()
        .map(|member| decoded(member))
        .filter(|text| !text.is_empty())
        .map(Value::from)
        .collect()
}

/// One `<member>` of DescribeLoadBalancers as a listed resource; none without its name
/// (`readClassicLoadBalancer`).
pub fn read_classic_load_balancer(member: &str) -> Option<ListedResource> {
    let name = xml_text(member, "LoadBalancerName");
    if name.is_empty() {
        return None;
    }
    let mut properties = Map::new();
    properties.insert("LoadBalancerName".to_string(), Value::from(name.as_str()));
    for field in [
        "DNSName",
        "Scheme",
        "CanonicalHostedZoneName",
        "CreatedTime",
    ] {
        let value = xml_text(member, field);
        if !value.is_empty() {
            properties.insert(field.to_string(), Value::from(value));
        }
    }
    let vpc = xml_text(member, "VPCId");
    if !vpc.is_empty() {
        properties.insert("VpcId".to_string(), Value::from(vpc));
    }
    let health_check = xml_text(member, "HealthCheck/Target");
    if !health_check.is_empty() {
        properties.insert("HealthCheck".to_string(), json!({ "Target": health_check }));
    }
    properties.insert(
        "Subnets".to_string(),
        Value::Array(xml_texts(member, "Subnets")),
    );
    properties.insert(
        "SecurityGroups".to_string(),
        Value::Array(xml_texts(member, "SecurityGroups")),
    );
    properties.insert(
        "AvailabilityZones".to_string(),
        Value::Array(xml_texts(member, "AvailabilityZones")),
    );
    properties.insert(
        "Instances".to_string(),
        Value::Array(
            xml_members(member, "Instances")
                .iter()
                .map(|instance| xml_text(instance, "InstanceId"))
                .filter(|id| !id.is_empty())
                .map(Value::from)
                .collect(),
        ),
    );
    // "HTTP:80 -> HTTP:8080", as the console lists a listener.
    properties.insert(
        "Listeners".to_string(),
        Value::Array(
            xml_members(member, "ListenerDescriptions")
                .iter()
                .filter_map(|description| {
                    let protocol = xml_text(description, "Listener/Protocol");
                    let port = xml_text(description, "Listener/LoadBalancerPort");
                    let instance_protocol = xml_text(description, "Listener/InstanceProtocol");
                    let instance_port = xml_text(description, "Listener/InstancePort");
                    if protocol.is_empty() || port.is_empty() {
                        return None;
                    }
                    Some(Value::from(if instance_port.is_empty() {
                        format!("{protocol}:{port}")
                    } else {
                        let instance_protocol = if instance_protocol.is_empty() {
                            protocol.as_str()
                        } else {
                            instance_protocol.as_str()
                        };
                        format!("{protocol}:{port} -> {instance_protocol}:{instance_port}")
                    }))
                })
                .collect(),
        ),
    );
    Some(listed(name, properties))
}

/// `listClassicLoadBalancers`: DescribeLoadBalancers, 400 a page, 20 pages at most.
async fn classic_load_balancers(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let step = format!("classic load balancers request in {region}");
    let url = clouds.endpoints.aws("elasticloadbalancing", region);
    let mut listing = ServiceListing::default();
    let mut marker = String::new();
    for _ in 0..CLASSIC_MAX_PAGES {
        let mut fields = vec![
            ("Action", "DescribeLoadBalancers".to_string()),
            ("Version", ELASTIC_LOAD_BALANCING_API_VERSION.to_string()),
            ("PageSize", "400".to_string()),
        ];
        if !marker.is_empty() {
            fields.push(("Marker", marker.clone()));
        }
        let answer = read_query(
            clouds,
            keys,
            &url,
            "elasticloadbalancing",
            region,
            &step,
            &fields,
            budget,
        )
        .await?;
        let descriptions = read_tags(&answer, "LoadBalancerDescriptions")
            .into_iter()
            .next()
            .unwrap_or_default();
        listing.resources.extend(
            read_children(&descriptions, "member")
                .iter()
                .filter_map(|member| read_classic_load_balancer(member)),
        );
        let next = read_tag(&answer, "NextMarker");
        if next.is_empty() || next == marker {
            listing.complete = true;
            return Ok(listing);
        }
        marker = next;
    }
    Ok(listing)
}

/// What an Elastic Beanstalk environment says of itself, kept by the inventory.
const BEANSTALK_PROPERTIES: [&str; 12] = [
    "EnvironmentName",
    "EnvironmentId",
    "ApplicationName",
    "EnvironmentArn",
    "VersionLabel",
    "Status",
    "Health",
    "HealthStatus",
    "SolutionStackName",
    "PlatformArn",
    "CNAME",
    "EndpointURL",
];

/// One `<member>` of DescribeEnvironments as a listed resource; none without its ARN
/// (`readBeanstalkEnvironment`).
pub fn read_beanstalk_environment(member: &str) -> Option<ListedResource> {
    let arn = xml_text(member, "EnvironmentArn");
    if arn.is_empty() {
        return None;
    }
    let mut properties = Map::new();
    for name in BEANSTALK_PROPERTIES {
        let value = xml_text(member, name);
        if !value.is_empty() {
            properties.insert(name.to_string(), Value::from(value));
        }
    }
    let tier = xml_text(member, "Tier/Name");
    if !tier.is_empty() {
        properties.insert("Tier".to_string(), json!({ "Name": tier }));
    }
    Some(listed(arn, properties))
}

/// `listBeanstalkEnvironments`: DescribeEnvironments, 1,000 a page, 20 pages at most.
async fn beanstalk_environments(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    let step = format!("Elastic Beanstalk environments request in {region}");
    let url = clouds.endpoints.aws("elasticbeanstalk", region);
    let mut listing = ServiceListing::default();
    let mut token = String::new();
    for _ in 0..SERVICE_LISTING_MAX_PAGES {
        let mut fields = vec![
            ("Action", "DescribeEnvironments".to_string()),
            ("Version", "2010-12-01".to_string()),
            ("IncludeDeleted", "false".to_string()),
            ("MaxRecords", "1000".to_string()),
        ];
        if !token.is_empty() {
            fields.push(("NextToken", token.clone()));
        }
        let answer = read_query(
            clouds,
            keys,
            &url,
            "elasticbeanstalk",
            region,
            &step,
            &fields,
            budget,
        )
        .await?;
        let environments = read_tags(&answer, "Environments")
            .into_iter()
            .next()
            .unwrap_or_default();
        listing.resources.extend(
            read_children(&environments, "member")
                .iter()
                .filter_map(|member| read_beanstalk_environment(member)),
        );
        let result = read_tags(&answer, "DescribeEnvironmentsResult")
            .into_iter()
            .next()
            .unwrap_or_default();
        let next = xml_text(&result, "NextToken");
        if next.is_empty() || next == token {
            listing.complete = true;
            return Ok(listing);
        }
        token = next;
    }
    Ok(listing)
}

/// A type its service lists itself (`AwsInventoryType.lister`).
pub async fn list_with(
    lister: Lister,
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<ServiceListing, ReadError> {
    match lister {
        Lister::ClassicLoadBalancers => classic_load_balancers(clouds, keys, region, budget).await,
        Lister::EksClusters => eks_clusters(clouds, keys, region, budget).await,
        Lister::WafWebAcls => waf_web_acls(clouds, keys, region, budget).await,
        Lister::NetworkFirewalls => network_firewalls(clouds, keys, region, budget).await,
        Lister::GlobalAccelerators => global_accelerators(clouds, keys, budget).await,
        Lister::CognitoUserPools => cognito_user_pools(clouds, keys, region, budget).await,
        Lister::AppSyncApis => appsync_apis(clouds, keys, region, budget).await,
        Lister::SageMakerEndpoints => sagemaker_endpoints(clouds, keys, region, budget).await,
        Lister::BeanstalkEnvironments => beanstalk_environments(clouds, keys, region, budget).await,
    }
}

// ---------------------------------------------------------------------------------------------
// What a load balancer passes on (#11389, #11492, #11495), for Security Events
// ---------------------------------------------------------------------------------------------

/// The attribute that says whether a target group keeps the client's address.
pub const PRESERVE_CLIENT_IP_ATTRIBUTE: &str = "preserve_client_ip.enabled";
/// The most target groups one Region's read asks about
/// (`AWS_TARGET_GROUP_ATTRIBUTES_READ_PER_REGION`).
const TARGET_GROUP_ATTRIBUTES_PER_REGION: usize = 100;
/// Pages of one Region's load balancer interfaces at most: 10,000.
const LOAD_BALANCER_INTERFACE_MAX_PAGES: usize = 10;
/// What every Elastic Load Balancing interface's description starts with.
const INTERFACE_PREFIX: &str = "ELB ";
/// `EC2_API_VERSION`.
const EC2_API_VERSION: &str = "2016-11-15";

fn trimmed(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// Whether a target group's client IP preservation can be off (`canTargetGroupDropClientIp`):
/// a TCP or TLS one of instances or IP addresses, behind a Network Load Balancer.
pub fn can_target_group_drop_client_ip(group: &ListedResource) -> bool {
    let protocol = trimmed(group.properties.get("Protocol")).to_uppercase();
    let target_type = Some(trimmed(group.properties.get("TargetType")).to_lowercase())
        .filter(|kind| !kind.is_empty())
        .unwrap_or_else(|| "instance".to_string());
    if !["TCP", "TLS"].contains(&protocol.as_str())
        || !["instance", "ip"].contains(&target_type.as_str())
    {
        return false;
    }
    group
        .properties
        .get("LoadBalancerArns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|arn| arn.to_lowercase().contains(":loadbalancer/net/"))
}

/// Each TCP or TLS target group's attributes behind a Network Load Balancer, read into
/// `TargetGroupAttributes` (`addTargetGroupAttributes`): Cloud Control lists none of them. A
/// hundred a Region at most; one the role may not read is left without them.
pub async fn add_target_group_attributes(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    groups: &mut [ListedResource],
    budget: &ReadBudget,
) -> Result<bool, CloudError> {
    let url = clouds.endpoints.aws("elasticloadbalancing", region);
    let step = format!("target group attributes request in {region}");
    let mut asked = 0;
    for group in groups.iter_mut() {
        if !can_target_group_drop_client_ip(group) {
            continue;
        }
        if asked >= TARGET_GROUP_ATTRIBUTES_PER_REGION {
            break;
        }
        let arn = Some(trimmed(group.properties.get("TargetGroupArn")))
            .filter(|arn| !arn.is_empty())
            .unwrap_or_else(|| group.identifier.trim().to_string());
        if arn.is_empty() {
            continue;
        }
        asked += 1;
        let fields = [
            ("Action", "DescribeTargetGroupAttributes".to_string()),
            ("Version", "2015-12-01".to_string()),
            ("TargetGroupArn", arn),
        ];
        match read_query(
            clouds,
            keys,
            &url,
            "elasticloadbalancing",
            region,
            &step,
            &fields,
            budget,
        )
        .await
        {
            Ok(answer) => {
                let attributes = read_tags(&answer, "Attributes")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let read: Vec<Value> = read_children(&attributes, "member")
                    .iter()
                    .filter_map(|member| {
                        let key = xml_text(member, "Key");
                        (!key.is_empty())
                            .then(|| json!({ "Key": key, "Value": xml_text(member, "Value") }))
                    })
                    .collect();
                if let Value::Object(properties) = &mut group.properties {
                    properties.insert("TargetGroupAttributes".to_string(), Value::Array(read));
                }
            }
            Err(ReadError::BudgetSpent) => return Ok(true),
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                return Err(error)
            }
            // One the role may not read: left without them, its load balancer not known to keep it.
            Err(ReadError::Cloud(_)) => {}
        }
    }
    Ok(false)
}

/// One load balancer's network interface (`AwsLoadBalancerInterface`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadBalancerInterface {
    /// Whose: an ELBv2's ARN after ":loadbalancer/", a Classic one's name, lower-cased.
    pub load_balancer: String,
    /// The subnet it is in.
    pub subnet_id: String,
    /// Its private IPv4 and IPv6 addresses, each once.
    pub addresses: Vec<String>,
}

/// A Region's load balancers' interfaces, and whether every page was read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterfaceListing {
    pub interfaces: Vec<LoadBalancerInterface>,
    pub is_read: bool,
}

/// The load balancer an interface's description names (`readLoadBalancerOfInterface`).
pub fn load_balancer_of_interface(description: &str) -> String {
    let Some(owner) = description.trim().strip_prefix(INTERFACE_PREFIX) else {
        return String::new();
    };
    let owner = owner.trim().to_lowercase();
    if owner.is_empty() || owner.starts_with("gwy/") {
        return String::new();
    }
    if owner.starts_with("app/") || owner.starts_with("net/") {
        return if owner.split('/').count() == 3 {
            owner
        } else {
            String::new()
        };
    }
    // A Classic Load Balancer's name holds letters, digits and hyphens only.
    if owner
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        owner
    } else {
        String::new()
    }
}

/// An ELBv2's interfaces' key: its ARN after ":loadbalancer/", lower-cased
/// (`getElbV2InterfaceKey`).
pub fn elb_v2_interface_key(arn: &str) -> String {
    let lowered = arn.to_lowercase();
    lowered
        .find(":loadbalancer/")
        .map(|index| lowered[index + ":loadbalancer/".len()..].trim().to_string())
        .unwrap_or_default()
}

fn read_interface(item: &str) -> Option<LoadBalancerInterface> {
    let load_balancer = load_balancer_of_interface(&xml_text(item, "description"));
    // Never one an AWS service does not manage: anyone can describe their own "ELB app/...".
    if load_balancer.is_empty() || xml_text(item, "requesterManaged").to_lowercase() != "true" {
        return None;
    }
    let mut addresses: Vec<String> = Vec::new();
    let mut add = |address: String| {
        if !address.is_empty() && !addresses.contains(&address) {
            addresses.push(address);
        }
    };
    add(xml_text(item, "privateIpAddress"));
    for address in read_children(
        &read_children(item, "privateIpAddressesSet")
            .into_iter()
            .next()
            .unwrap_or_default(),
        "item",
    ) {
        add(xml_text(&address, "privateIpAddress"));
    }
    for address in read_children(
        &read_children(item, "ipv6AddressesSet")
            .into_iter()
            .next()
            .unwrap_or_default(),
        "item",
    ) {
        add(xml_text(&address, "ipv6Address"));
    }
    Some(LoadBalancerInterface {
        load_balancer,
        subnet_id: xml_text(item, "subnetId"),
        addresses,
    })
}

/// One page of DescribeNetworkInterfaces: its load balancers' interfaces, and the answer's own
/// next token, never an item's (`readLoadBalancerInterfacesAnswer`).
pub fn read_interfaces_answer(text: &str) -> (Vec<LoadBalancerInterface>, String) {
    let root = read_children(text, "DescribeNetworkInterfacesResponse")
        .into_iter()
        .next()
        .unwrap_or_default();
    let set = read_children(&root, "networkInterfaceSet")
        .into_iter()
        .next()
        .unwrap_or_default();
    let interfaces = read_children(&set, "item")
        .iter()
        .filter_map(|item| read_interface(item))
        .collect();
    let next = read_children(&root, "nextToken")
        .into_iter()
        .next()
        .map(|token| decoded(&token))
        .unwrap_or_default();
    (interfaces, next)
}

/// The interfaces the Region's load balancers reach their targets from
/// (`listLoadBalancerInterfaces`): EC2's DescribeNetworkInterfaces of the ones Elastic Load
/// Balancing manages, ten pages at most. A listing that fails part way gives what it read.
pub async fn list_load_balancer_interfaces(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<InterfaceListing, CloudError> {
    let url = clouds.endpoints.aws("ec2", region);
    let step = format!("load balancer network interfaces request in {region}");
    let mut listing = InterfaceListing::default();
    let mut token = String::new();
    for _ in 0..LOAD_BALANCER_INTERFACE_MAX_PAGES {
        let mut fields = vec![
            ("Action", "DescribeNetworkInterfaces".to_string()),
            ("Version", EC2_API_VERSION.to_string()),
            ("Filter.1.Name", "description".to_string()),
            ("Filter.1.Value.1", format!("{INTERFACE_PREFIX}*")),
            ("Filter.2.Name", "requester-managed".to_string()),
            ("Filter.2.Value.1", "true".to_string()),
            ("MaxResults", "1000".to_string()),
        ];
        if !token.is_empty() {
            fields.push(("NextToken", token.clone()));
        }
        let answer =
            match read_query(clouds, keys, &url, "ec2", region, &step, &fields, budget).await {
                Ok(answer) => answer,
                Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                    return Err(error)
                }
                Err(_) => return Ok(listing),
            };
        let (interfaces, next) = read_interfaces_answer(&answer);
        listing.interfaces.extend(interfaces);
        if next.is_empty() || next == token {
            listing.is_read = true;
            return Ok(listing);
        }
        token = next;
    }
    Ok(listing)
}

/// One page of DescribeNatGateways: each gateway's public addresses but the failed ones, and the
/// answer's own next token (`readNatGatewayAddressesAnswer`).
pub fn read_nat_gateways_answer(text: &str) -> (Vec<(String, Vec<String>)>, String) {
    let root = read_children(text, "DescribeNatGatewaysResponse")
        .into_iter()
        .next()
        .unwrap_or_default();
    let set = read_children(&root, "natGatewaySet")
        .into_iter()
        .next()
        .unwrap_or_default();
    let mut gateways: Vec<(String, Vec<String>)> = Vec::new();
    for item in read_children(&set, "item") {
        let id = xml_text(&item, "natGatewayId");
        if id.is_empty() {
            continue;
        }
        let mut addresses: Vec<String> = Vec::new();
        let address_set = read_children(&item, "natGatewayAddressSet")
            .into_iter()
            .next()
            .unwrap_or_default();
        for address in read_children(&address_set, "item") {
            if xml_text(&address, "status").to_lowercase() == "failed" {
                continue;
            }
            let ip = xml_text(&address, "publicIp");
            if !ip.is_empty() && !addresses.contains(&ip) {
                addresses.push(ip);
            }
        }
        if !addresses.is_empty() {
            match gateways.iter_mut().find(|(known, _)| *known == id) {
                Some((_, known)) => known.extend(addresses),
                None => gateways.push((id, addresses)),
            }
        }
    }
    let next = read_children(&root, "nextToken")
        .into_iter()
        .next()
        .map(|token| decoded(&token))
        .unwrap_or_default();
    (gateways, next)
}

/// Each NAT gateway's public addresses from EC2's DescribeNatGateways, for when Elastic IPs
/// could not be listed (`listNatGatewayPublicIps`): an address that failed is none.
pub async fn list_nat_gateway_public_ips(
    clouds: &Clouds,
    keys: &AwsKeys,
    region: &str,
    budget: &ReadBudget,
) -> Result<HashMap<String, Vec<String>>, CloudError> {
    let url = clouds.endpoints.aws("ec2", region);
    let step = format!("NAT gateway addresses request in {region}");
    let mut by_gateway: HashMap<String, Vec<String>> = HashMap::new();
    let mut token = String::new();
    for _ in 0..10 {
        let mut fields = vec![
            ("Action", "DescribeNatGateways".to_string()),
            ("Version", EC2_API_VERSION.to_string()),
            ("MaxResults", "1000".to_string()),
        ];
        if !token.is_empty() {
            fields.push(("NextToken", token.clone()));
        }
        let answer =
            match read_query(clouds, keys, &url, "ec2", region, &step, &fields, budget).await {
                Ok(answer) => answer,
                Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                    return Err(error)
                }
                Err(_) => break,
            };
        let (page, next) = read_nat_gateways_answer(&answer);
        for (id, ips) in page {
            let addresses = by_gateway.entry(id).or_default();
            for ip in ips {
                if !addresses.contains(&ip) {
                    addresses.push(ip);
                }
            }
        }
        if next.is_empty() || next == token {
            break;
        }
        token = next;
    }
    Ok(by_gateway)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Path;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::any;
    use axum::Router;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What Node's `AwsClassicLoadBalancers.ts`, `AwsBeanstalkEnvironments.ts`,
    /// `AwsEksClusters.ts`, `AwsLoadBalancerInterfaces.ts`, `AwsNatGatewayAddresses.ts` and
    /// `AwsTargetGroupAttributes.ts` read of these answers (at `9d77202ce4e`, by a script run
    /// against them).
    const NODE: &str = include_str!("fixtures/node_aws_service_listings.json");

    fn listed_json(listed: Option<ListedResource>) -> Value {
        listed.map_or(
            Value::Null,
            |listed| json!({ "identifier": listed.identifier, "properties": listed.properties }),
        )
    }

    #[test]
    fn the_services_own_lists_are_read_as_node_read_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let classic_xml = node["classicXml"].as_str().unwrap_or_default();
        let descriptions = read_tags(classic_xml, "LoadBalancerDescriptions")
            .into_iter()
            .next()
            .unwrap_or_default();
        let classic: Vec<Value> = read_children(&descriptions, "member")
            .iter()
            .map(|member| listed_json(read_classic_load_balancer(member)))
            .collect();
        assert_eq!(Value::Array(classic), node["classic"]);
        let bean_xml = node["beanXml"].as_str().unwrap_or_default();
        let environments = read_tags(bean_xml, "Environments")
            .into_iter()
            .next()
            .unwrap_or_default();
        let beanstalk: Vec<Value> = read_children(&environments, "member")
            .iter()
            .map(|member| listed_json(read_beanstalk_environment(member)))
            .collect();
        assert_eq!(Value::Array(beanstalk), node["beanstalk"]);
        let cluster = json!({
            "name": "prod", "arn": "arn:aws:eks:eu-west-1:123456789012:cluster/prod", "version": "1.30",
            "status": "ACTIVE", "endpoint": "https://ABC.gr7.eu-west-1.eks.amazonaws.com", "platformVersion": "eks.5",
            "resourcesVpcConfig": { "vpcId": "vpc-1", "subnetIds": ["subnet-1", " ", "subnet-2"], "securityGroupIds": ["sg-1"],
                "clusterSecurityGroupId": "sg-9", "endpointPublicAccess": true, "endpointPrivateAccess": false },
            "kubernetesNetworkConfig": { "serviceIpv4Cidr": "172.20.0.0/16", "ipFamily": "ipv4" },
            "tags": { "env": "prod" },
        });
        assert_eq!(listed_json(read_eks_cluster(&cluster)), node["eks"]);
        Ok(())
    }

    #[test]
    fn the_load_balancers_interfaces_and_nat_addresses_are_read_as_node_read_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let (interfaces, next) =
            read_interfaces_answer(node["ifaceXml"].as_str().unwrap_or_default());
        let read: Vec<Value> = interfaces
            .iter()
            .map(|interface| {
                json!({ "loadBalancer": interface.load_balancer, "subnetId": interface.subnet_id,
                        "addresses": interface.addresses })
            })
            .collect();
        assert_eq!(
            json!({ "interfaces": read, "nextToken": next }),
            node["interfaces"]
        );
        for case in node["interfaceOwners"].as_array().ok_or("no owners")? {
            assert_eq!(
                load_balancer_of_interface(case[0].as_str().unwrap_or_default()),
                case[1].as_str().unwrap_or_default()
            );
        }
        let (gateways, _) = read_nat_gateways_answer(node["natXml"].as_str().unwrap_or_default());
        let gateways: Map<String, Value> = gateways
            .into_iter()
            .map(|(id, ips)| (id, json!(ips)))
            .collect();
        assert_eq!(Value::Object(gateways), node["nat"]);
        Ok(())
    }

    #[test]
    fn a_target_group_drops_or_keeps_the_client_ip_as_node_said() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let groups = node["groupsListed"].as_array().ok_or("no groups")?;
        for (group, expected) in groups
            .iter()
            .zip(node["groups"].as_array().ok_or("no answers")?)
        {
            let listed = ListedResource {
                identifier: group["identifier"].as_str().unwrap_or_default().to_string(),
                properties: group["properties"].clone(),
            };
            assert_eq!(json!(can_target_group_drop_client_ip(&listed)), expected[1]);
            assert_eq!(
                json!(super::super::aws_inventory_catalog::target_group_keeps_client_ip(&listed)),
                expected[2]
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn all_nine_service_listers_target_groups_interfaces_and_nat_ips_work_against_local_axum(
    ) -> TestResult {
        let app = Router::new().route(
            "/{*rest}",
            any(
                |Path(rest): Path<String>, headers: HeaderMap, body: String| async move {
                    let target = headers
                        .get("x-amz-target")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if target == "AWSWAF_20190729.ListWebACLs" {
                        return (
                            StatusCode::OK,
                            json!({
                                "WebACLs": [{
                                    "Name": "edge-acl",
                                    "Id": "acl-1",
                                    "ARN": "arn:aws:wafv2:us-east-1:123456789012:regional/webacl/edge-acl/acl-1",
                                    "Description": "main"
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if target == "AWSWAF_20190729.GetWebACL" {
                        return (
                            StatusCode::OK,
                            json!({
                                "WebACL": {
                                    "VisibilityConfig": { "MetricName": "edgeMetric" },
                                    "Capacity": 50,
                                    "ManagedByFirewallManager": false
                                }
                            })
                            .to_string(),
                        );
                    }
                    if target == "NetworkFirewall_20201112.ListFirewalls" {
                        return (
                            StatusCode::OK,
                            json!({
                                "Firewalls": [{
                                    "FirewallName": "fw-1",
                                    "FirewallArn": "arn:aws:network-firewall:us-east-1:123456789012:firewall/fw-1"
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if target == "GlobalAccelerator_V20180706.ListAccelerators" {
                        return (
                            StatusCode::OK,
                            json!({
                                "Accelerators": [{
                                    "AcceleratorArn": "arn:aws:globalaccelerator::123456789012:accelerator/acc-1",
                                    "Name": "acc-1",
                                    "Status": "DEPLOYED",
                                    "Enabled": true
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if target == "AWSCognitoIdentityProviderService.ListUserPools" {
                        return (
                            StatusCode::OK,
                            json!({ "UserPools": [{ "Id": "us-east-1_abc", "Name": "users" }] })
                                .to_string(),
                        );
                    }
                    if target == "SageMaker.ListEndpoints" {
                        return (
                            StatusCode::OK,
                            json!({
                                "Endpoints": [{
                                    "EndpointArn": "arn:aws:sagemaker:us-east-1:123456789012:endpoint/ep-1",
                                    "EndpointName": "ep-1",
                                    "EndpointStatus": "InService"
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if rest.contains("v1/apis") {
                        return (
                            StatusCode::OK,
                            json!({
                                "graphqlApis": [{
                                    "arn": "arn:aws:appsync:us-east-1:123456789012:apis/api-1",
                                    "apiId": "api-1",
                                    "name": "gql",
                                    "uris": { "GRAPHQL": "https://gql.example/graphql" }
                                }]
                            })
                            .to_string(),
                        );
                    }
                    if rest.ends_with("/clusters") || rest == "clusters" {
                        return (StatusCode::OK, json!({ "clusters": ["prod-eks"] }).to_string());
                    }
                    if rest.contains("clusters/prod-eks") {
                        return (
                            StatusCode::OK,
                            json!({
                                "cluster": {
                                    "name": "prod-eks",
                                    "arn": "arn:aws:eks:us-east-1:123456789012:cluster/prod-eks",
                                    "status": "ACTIVE"
                                }
                            })
                            .to_string(),
                        );
                    }
                    if body.contains("Action=DescribeLoadBalancers") {
                        return (
                            StatusCode::OK,
                            "<DescribeLoadBalancersResponse><DescribeLoadBalancersResult><LoadBalancerDescriptions><member><LoadBalancerName>classic-1</LoadBalancerName><DNSName>c1.elb.amazonaws.com</DNSName></member></LoadBalancerDescriptions></DescribeLoadBalancersResult></DescribeLoadBalancersResponse>".to_string(),
                        );
                    }
                    if body.contains("Action=DescribeEnvironments") {
                        return (
                            StatusCode::OK,
                            "<DescribeEnvironmentsResponse><DescribeEnvironmentsResult><Environments><member><EnvironmentArn>arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/app/env1</EnvironmentArn><EnvironmentName>env1</EnvironmentName><Tier><Name>WebServer</Name></Tier></member></Environments></DescribeEnvironmentsResult></DescribeEnvironmentsResponse>".to_string(),
                        );
                    }
                    if body.contains("Action=DescribeTargetGroupAttributes") {
                        return (
                            StatusCode::OK,
                            "<DescribeTargetGroupAttributesResponse><DescribeTargetGroupAttributesResult><Attributes><member><Key>preserve_client_ip.enabled</Key><Value>true</Value></member></Attributes></DescribeTargetGroupAttributesResult></DescribeTargetGroupAttributesResponse>".to_string(),
                        );
                    }
                    if body.contains("Action=DescribeNetworkInterfaces") {
                        return (
                            StatusCode::OK,
                            "<DescribeNetworkInterfacesResponse><networkInterfaceSet><item><description>ELB app/my-alb/1234</description><requesterManaged>true</requesterManaged><subnetId>subnet-1</subnetId><privateIpAddress>10.0.1.5</privateIpAddress></item></networkInterfaceSet></DescribeNetworkInterfacesResponse>".to_string(),
                        );
                    }
                    if body.contains("Action=DescribeNatGateways") {
                        return (
                            StatusCode::OK,
                            "<DescribeNatGatewaysResponse><natGatewaySet><item><natGatewayId>nat-1</natGatewayId><natGatewayAddressSet><item><status>succeeded</status><publicIp>198.51.100.9</publicIp></item><item><status>failed</status><publicIp>198.51.100.10</publicIp></item></natGatewayAddressSet></item></natGatewaySet></DescribeNatGatewaysResponse>".to_string(),
                        );
                    }
                    (StatusCode::OK, "{}".to_string())
                },
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE".to_string(),
            secret_access_key: "SECRETEXAMPLE".to_string(),
            session_token: None,
        };
        let clouds = Clouds::local(&base, keys.clone())?;
        let budget = ReadBudget::new(100, std::time::Duration::from_secs(10));

        for lister in [
            Lister::ClassicLoadBalancers,
            Lister::EksClusters,
            Lister::WafWebAcls,
            Lister::NetworkFirewalls,
            Lister::GlobalAccelerators,
            Lister::CognitoUserPools,
            Lister::AppSyncApis,
            Lister::SageMakerEndpoints,
            Lister::BeanstalkEnvironments,
        ] {
            let res = list_with(lister, &clouds, &keys, "us-east-1", &budget)
                .await
                .map_err(|e| format!("{lister:?}: {e:?}"))?;
            assert!(res.complete, "{lister:?}");
            assert!(!res.resources.is_empty(), "{lister:?}");
        }

        // add_target_group_attributes
        let mut groups = vec![ListedResource {
            identifier: "arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/tg1/123"
                .to_string(),
            properties: json!({
                "Protocol": "TCP",
                "TargetType": "ip",
                "LoadBalancerArns": ["arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/net/nlb/123"]
            }),
        }];
        let spent = add_target_group_attributes(&clouds, &keys, "us-east-1", &mut groups, &budget)
            .await
            .map_err(|e| e.message)?;
        assert!(!spent);
        assert!(groups[0].properties.get("TargetGroupAttributes").is_some());

        // list_load_balancer_interfaces + list_nat_gateway_public_ips + elb_v2_interface_key
        assert_eq!(
            elb_v2_interface_key(
                "arn:aws:elasticloadbalancing:us-east-1:123:loadbalancer/app/my-alb/1234"
            ),
            "app/my-alb/1234"
        );
        let ifaces = list_load_balancer_interfaces(&clouds, &keys, "us-east-1", &budget)
            .await
            .map_err(|e| e.message)?;
        assert!(ifaces.is_read);
        assert_eq!(ifaces.interfaces.len(), 1);
        assert_eq!(ifaces.interfaces[0].addresses, vec!["10.0.1.5".to_string()]);

        let nats = list_nat_gateway_public_ips(&clouds, &keys, "us-east-1", &budget)
            .await
            .map_err(|e| e.message)?;
        assert_eq!(nats.get("nat-1"), Some(&vec!["198.51.100.9".to_string()]));
        Ok(())
    }
}
