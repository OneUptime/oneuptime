//! Live PostgreSQL tests of an AWS connection's inventory (`CloudConnection:Read`, #14927),
//! against a fake AWS - STS, Cloud Control, IAM and an empty CloudWatch - as Node's
//! `AwsCloudConnector.readInventory`, `AwsInventory.ts` and `syncInventory` kept it:
//! - every half hour the read lists every type of the catalog through Cloud Control, page by
//!   page, in each Region it reads and the partition's home Region, and keeps each resource as a
//!   Cloud Resource linked to the connection - named by its Name tag - with its tags, properties,
//!   relationships and endpoints; a VPC and a security group, which publish no metrics, too;
//! - a load balancer sends traffic to the instances of its target groups;
//! - the account is kept named by its alias, listed in full in the Regions read;
//! - a type the role may not list is said once, with what to do (but one listed quietly when
//!   refused); a Region the account has not opted in to is said; a type with nothing to list
//!   in a Region is listed in full there;
//! - an account and its resources belong to the connection that found them, and to another that
//!   reads the account once that one does not;
//! - a resource gone from a type listed in full in its Region is archived; one of a Region the
//!   listing did not read is not;
//! - a connection that names no Regions goes on with one in which it holds resources, though
//!   nothing in it reports a metric.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::discovery::cloud_account_reads::account_reads_of;
use ou_testkit::or_skip;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-reads-aws-inventory-test-secret";
const ACCOUNT: &str = "123456789012";
const REGION: &str = "eu-west-1";
const CLOSED_REGION: &str = "ap-east-1";
const INSTANCE: &str = "i-0abc123def4567890";
const LOAD_BALANCER: &str =
    "arn:aws:elasticloadbalancing:eu-west-1:123456789012:loadbalancer/app/web/50dc6c495c0c9188";
const TARGET_GROUP: &str =
    "arn:aws:elasticloadbalancing:eu-west-1:123456789012:targetgroup/web/abc";
const NETWORK_LOAD_BALANCER: &str =
    "arn:aws:elasticloadbalancing:eu-west-1:123456789012:loadbalancer/net/edge/60dc";
const TCP_TARGET_GROUP: &str =
    "arn:aws:elasticloadbalancing:eu-west-1:123456789012:targetgroup/tcp/def";

#[derive(Default)]
struct FakeAws {
    /// Each Cloud Control listing asked: its Region and type.
    listings: Mutex<Vec<(String, String)>>,
    /// Each call of a service's own API: its service, Region and action (or REST path).
    calls: Mutex<Vec<(String, String, String)>>,
    /// The target groups whose attributes were asked.
    attributes_asked: Mutex<Vec<String>>,
    /// The instance is no longer listed.
    instance_gone: Mutex<bool>,
    /// The instance runs, and CloudWatch has a metric of it.
    instance_reports: Mutex<bool>,
}

/// The services the inventory asks for the types they list themselves, and the reads of what a
/// load balancer passes on.
const SERVICES: [&str; 10] = [
    "elasticloadbalancing",
    "ec2",
    "eks",
    "wafv2",
    "network-firewall",
    "globalaccelerator",
    "cognito-idp",
    "appsync",
    "api.sagemaker",
    "elasticbeanstalk",
];

fn xml_response(body: String) -> Response {
    (StatusCode::OK, [("content-type", "text/xml")], body).into_response()
}

/// A form body's field, decoded.
fn form_field(body: &str, name: &str) -> String {
    body.split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| {
            percent_encoding::percent_decode_str(&value.replace('+', " "))
                .decode_utf8_lossy()
                .to_string()
        })
        .unwrap_or_default()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn described(identifier: &str, properties: Value) -> Value {
    json!({ "Identifier": identifier, "Properties": properties.to_string() })
}

impl FakeAws {
    /// What Cloud Control lists of a type in a Region, a page at a time.
    fn listing(&self, region: &str, type_name: &str, token: &str) -> Response {
        let empty = json!({ "ResourceDescriptions": [] });
        if region == CLOSED_REGION {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "UnrecognizedClientException", "message": "The security token included in the request is invalid." }),
            );
        }
        if region != REGION {
            return json_response(StatusCode::OK, empty);
        }
        match type_name {
            "AWS::EC2::Instance" if token.is_empty() => {
                let mut descriptions = Vec::new();
                if !*self.instance_gone.lock() {
                    descriptions.push(described(
                        INSTANCE,
                        json!({ "InstanceType": "t3.micro", "SubnetId": "subnet-1", "VpcId": "vpc-1",
                                "SecurityGroupIds": ["sg-1"], "PrivateIpAddress": "10.0.1.5",
                                "Tags": [{ "Key": "Name", "Value": "web-1" }, { "Key": "env", "Value": "prod" }],
                                "UserData": "c2VjcmV0" }),
                    ));
                }
                json_response(
                    StatusCode::OK,
                    json!({ "ResourceDescriptions": descriptions, "NextToken": "page-2" }),
                )
            }
            "AWS::EC2::Instance" => json_response(StatusCode::OK, empty),
            "AWS::EC2::VPC" => json_response(
                StatusCode::OK,
                json!({ "ResourceDescriptions": [described("vpc-1", json!({ "CidrBlock": "10.0.0.0/16" }))] }),
            ),
            "AWS::EC2::SecurityGroup" => json_response(
                StatusCode::OK,
                json!({ "ResourceDescriptions": [described("sg-1", json!({
                    "GroupName": "web", "VpcId": "vpc-1",
                    "SecurityGroupIngress": [{ "IpProtocol": "tcp", "FromPort": 443, "ToPort": 443, "CidrIp": "0.0.0.0/0" }],
                }))] }),
            ),
            "AWS::ElasticLoadBalancingV2::LoadBalancer" => json_response(
                StatusCode::OK,
                json!({ "ResourceDescriptions": [
                    described(LOAD_BALANCER, json!({
                        "Type": "application", "LoadBalancerName": "web", "DNSName": "web-1.eu-west-1.elb.amazonaws.com",
                        "Subnets": ["subnet-1"],
                    })),
                    described(NETWORK_LOAD_BALANCER, json!({
                        "Type": "network", "LoadBalancerName": "edge", "DNSName": "edge-1.elb.eu-west-1.amazonaws.com",
                        "Subnets": ["subnet-1"],
                    })),
                ] }),
            ),
            "AWS::ElasticLoadBalancingV2::TargetGroup" => json_response(
                StatusCode::OK,
                json!({ "ResourceDescriptions": [
                    described(TARGET_GROUP, json!({
                        "TargetType": "instance", "LoadBalancerArns": [LOAD_BALANCER], "Targets": [{ "Id": INSTANCE }],
                    })),
                    described(TCP_TARGET_GROUP, json!({
                        "Protocol": "TCP", "TargetType": "ip", "LoadBalancerArns": [NETWORK_LOAD_BALANCER],
                    })),
                ] }),
            ),
            "AWS::EC2::Subnet" => json_response(
                StatusCode::OK,
                json!({ "ResourceDescriptions": [described("subnet-1", json!({
                    "SubnetId": "subnet-1", "VpcId": "vpc-1", "CidrBlock": "10.0.1.0/24",
                }))] }),
            ),
            "AWS::EC2::NatGateway" => json_response(
                StatusCode::OK,
                json!({ "ResourceDescriptions": [described("nat-1", json!({
                    "NatGatewayId": "nat-1", "SubnetId": "subnet-1", "VpcId": "vpc-1", "ConnectivityType": "public",
                }))] }),
            ),
            // The role may not list functions, nor (quietly) Elastic IPs.
            "AWS::Lambda::Function" | "AWS::EC2::EIP" => json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "AccessDeniedException", "message": "User is not authorized to perform: lambda:ListFunctions" }),
            ),
            // Not offered in the Region: nothing to list.
            "AWS::AppRunner::Service" => json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "UnsupportedActionException", "message": "Resource type AWS::AppRunner::Service does not support LIST action" }),
            ),
            _ => json_response(StatusCode::OK, empty),
        }
    }
}

impl FakeAws {
    /// What a service's own API answers (classic load balancers, EKS, the interfaces and NAT
    /// gateways of EC2, a target group's attributes); every other service has nothing.
    fn service_answer(&self, service: &str, region: &str, action: &str, body: &str) -> Response {
        if region == CLOSED_REGION {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "UnrecognizedClientException", "message": "The security token included in the request is invalid." }),
            );
        }
        let here = region == REGION;
        match (service, action) {
            ("elasticloadbalancing", "DescribeLoadBalancers") if here => xml_response(format!(
                "<DescribeLoadBalancersResponse><DescribeLoadBalancersResult><LoadBalancerDescriptions><member>\
                 <LoadBalancerName>classic-web</LoadBalancerName><DNSName>classic-web-1.eu-west-1.elb.amazonaws.com</DNSName>\
                 <Scheme>internet-facing</Scheme><VPCId>vpc-1</VPCId><Subnets><member>subnet-1</member></Subnets>\
                 <Instances><member><InstanceId>{INSTANCE}</InstanceId></member></Instances>\
                 </member></LoadBalancerDescriptions></DescribeLoadBalancersResult></DescribeLoadBalancersResponse>"
            )),
            ("elasticloadbalancing", "DescribeTargetGroupAttributes") => {
                self.attributes_asked
                    .lock()
                    .push(form_field(body, "TargetGroupArn"));
                xml_response(
                    "<DescribeTargetGroupAttributesResponse><DescribeTargetGroupAttributesResult><Attributes>\
                     <member><Key>preserve_client_ip.enabled</Key><Value>false</Value></member>\
                     </Attributes></DescribeTargetGroupAttributesResult></DescribeTargetGroupAttributesResponse>"
                        .to_string(),
                )
            }
            ("ec2", "DescribeNetworkInterfaces") if here => xml_response(
                "<DescribeNetworkInterfacesResponse><networkInterfaceSet>\
                 <item><description>ELB app/web/50dc6c495c0c9188</description><requesterManaged>true</requesterManaged>\
                 <subnetId>subnet-1</subnetId><privateIpAddress>10.0.1.10</privateIpAddress></item>\
                 <item><description>ELB net/edge/60dc</description><requesterManaged>true</requesterManaged>\
                 <subnetId>subnet-1</subnetId><privateIpAddress>10.0.1.30</privateIpAddress></item>\
                 </networkInterfaceSet></DescribeNetworkInterfacesResponse>"
                    .to_string(),
            ),
            ("ec2", "DescribeNatGateways") if here => xml_response(
                "<DescribeNatGatewaysResponse><natGatewaySet><item><natGatewayId>nat-1</natGatewayId>\
                 <natGatewayAddressSet><item><publicIp>203.0.113.9</publicIp><status>succeeded</status></item>\
                 </natGatewayAddressSet></item></natGatewaySet></DescribeNatGatewaysResponse>"
                    .to_string(),
            ),
            ("eks", "clusters") if here => {
                json_response(StatusCode::OK, json!({ "clusters": ["prod"] }))
            }
            ("eks", "clusters/prod") => json_response(
                StatusCode::OK,
                json!({ "cluster": {
                    "name": "prod", "arn": format!("arn:aws:eks:{REGION}:{ACCOUNT}:cluster/prod"),
                    "version": "1.30", "status": "ACTIVE", "endpoint": "https://ABC.gr7.eu-west-1.eks.amazonaws.com",
                    "resourcesVpcConfig": { "vpcId": "vpc-1", "subnetIds": ["subnet-1"] },
                } }),
            ),
            // SageMaker's role was set up before its endpoints were listed: quietly refused.
            ("api.sagemaker", _) => json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "AccessDeniedException", "message": "User is not authorized to perform: sagemaker:ListEndpoints" }),
            ),
            (_, action) if action.contains('.') || service == "eks" || service == "appsync" => {
                json_response(StatusCode::OK, json!({}))
            }
            _ => xml_response(format!("<{action}Response/>")),
        }
    }
}

async fn handle(
    State(fake): State<Arc<FakeAws>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let target = headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let text = String::from_utf8_lossy(&body).to_string();
    let request: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if path.starts_with("/aws/sts/") && text.contains("GetCallerIdentity") {
        return (
            StatusCode::OK,
            [("content-type", "text/xml")],
            format!("<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::{ACCOUNT}:user/reader</Arn><UserId>AIDAREADER</UserId><Account>{ACCOUNT}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"),
        )
            .into_response();
    }
    if path.starts_with("/aws/iam/") && text.contains("ListAccountAliases") {
        return (
            StatusCode::OK,
            [("content-type", "text/xml")],
            "<ListAccountAliasesResponse><ListAccountAliasesResult><AccountAliases><member>acme-prod</member></AccountAliases><IsTruncated>false</IsTruncated></ListAccountAliasesResult></ListAccountAliasesResponse>".to_string(),
        )
            .into_response();
    }
    if let Some(region) = path
        .strip_prefix("/aws/cloudcontrolapi/")
        .map(|rest| rest.trim_end_matches('/').to_string())
    {
        if target == "CloudApiService.ListResources" {
            let type_name = request["TypeName"].as_str().unwrap_or_default().to_string();
            fake.listings
                .lock()
                .push((region.clone(), type_name.clone()));
            return fake.listing(
                &region,
                &type_name,
                request["NextToken"].as_str().unwrap_or_default(),
            );
        }
    }
    let mut parts = path.trim_start_matches("/aws/").splitn(3, '/');
    let service = parts.next().unwrap_or_default().to_string();
    let region = parts.next().unwrap_or_default().to_string();
    let rest = parts.next().unwrap_or_default().to_string();
    if SERVICES.contains(&service.as_str()) {
        let action = if target.is_empty() {
            Some(form_field(&text, "Action"))
                .filter(|action| !action.is_empty())
                .unwrap_or_else(|| rest.clone())
        } else {
            target.clone()
        };
        fake.calls
            .lock()
            .push((service.clone(), region.clone(), action.clone()));
        return fake.service_answer(&service, &region, &action, &text);
    }
    // CloudWatch has nothing, but while the instance reports: the resources are the inventory's.
    if path.starts_with("/aws/monitoring/") {
        let its_cpu = path == format!("/aws/monitoring/{REGION}/")
            && request["Namespace"] == "AWS/EC2"
            && request["MetricName"] == "CPUUtilization";
        let metrics = if its_cpu && *fake.instance_reports.lock() {
            json!([{
                "Namespace": "AWS/EC2",
                "MetricName": "CPUUtilization",
                "Dimensions": [{ "Name": "InstanceId", "Value": INSTANCE }],
            }])
        } else {
            json!([])
        };
        return json_response(
            StatusCode::OK,
            json!({ "Metrics": metrics, "MetricDataResults": [] }),
        );
    }
    if path.starts_with("/aws/tagging/") {
        return json_response(StatusCode::OK, json!({ "ResourceTagMappingList": [] }));
    }
    StatusCode::NOT_FOUND.into_response()
}

#[derive(Debug, Default)]
struct RecordingIngest;

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(1)
    }

    async fn import_logs(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
    }

    async fn admit(&self, _: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

struct World {
    pool: PgPool,
    fake: Arc<FakeAws>,
    reading: CloudReading,
    project_id: Uuid,
    connection_id: Uuid,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

async fn world(pool: PgPool, now: DateTime<Utc>) -> Result<World, AnyError> {
    let fake = Arc::new(FakeAws::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Inventory', $2)"#,
    )
    .bind(project_id)
    .bind(format!("inventory-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>);
    let reading = CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIASERVER".to_string(),
                secret_access_key: "server-secret".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    };
    let connection_id = Uuid::new_v4();
    let state = json!({ "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4,
                        "savingsReadAt": iso(now - Duration::hours(1)) });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Production AWS', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({
        "authMethod": "aws-access-key",
        "accessKeyId": "AKIAREADER",
        "regions": format!("{REGION},{CLOSED_REGION}"),
    }))
    .bind(ou_crypto::encrypt(
        &json!({ "secretAccessKey": "reader-secret" }).to_string(),
        SECRET,
    ))
    .bind(state)
    .execute(&pool)
    .await?;
    Ok(World {
        pool,
        fake,
        reading,
        project_id,
        connection_id,
    })
}

struct Pulled {
    last_error: Option<String>,
    summary: Value,
    state: Value,
}

impl World {
    async fn read(&self, now: DateTime<Utc>) -> Result<Pulled, AnyError> {
        self.read_of(self.connection_id, now).await
    }

    async fn read_of(&self, connection_id: Uuid, now: DateTime<Utc>) -> Result<Pulled, AnyError> {
        let ran = read_single_cloud_connection(
            &self.pool,
            connection_id,
            SECRET,
            Some(&self.reading),
            now,
        )
        .await?;
        assert!(ran, "the connection is read");
        let row = sqlx::query(
            r#"SELECT "lastError", "lastPullResult", "pullState" FROM "CloudConnection"
               WHERE "_id" = $1"#,
        )
        .bind(connection_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(Pulled {
            last_error: row.try_get("lastError")?,
            summary: row
                .try_get::<Option<Value>, _>("lastPullResult")?
                .unwrap_or(Value::Null),
            state: row
                .try_get::<Option<Value>, _>("pullState")?
                .unwrap_or(Value::Null),
        })
    }

    /// The connections the account and its resources belong to.
    async fn holders(&self) -> Result<Vec<Uuid>, AnyError> {
        let holders = sqlx::query_scalar(
            r#"SELECT "cloudConnectionId" FROM "CloudResource" WHERE "projectId" = $1
               UNION SELECT "cloudConnectionId" FROM "CloudAccount" WHERE "projectId" = $1"#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(holders)
    }

    /// A kept resource's name, type, tags, properties, relationships, endpoints and whether it
    /// is archived, by its id in AWS.
    async fn kept(
        &self,
        provider_id: &str,
    ) -> Result<(String, String, Value, Value, Value, Value, bool), AnyError> {
        let row = sqlx::query(
            r#"SELECT "name", COALESCE("cloudResourceType", '') AS "type", "cloudTags",
                      "cloudProperties", "cloudRelationships", "cloudEndpoints",
                      COALESCE("isArchived", FALSE) AS "archived"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "providerResourceId" = $3"#,
        )
        .bind(self.project_id)
        .bind(self.connection_id)
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| format!("{provider_id} is not kept"))?;
        let json_of = |column: &str| -> Result<Value, sqlx::Error> {
            Ok(row
                .try_get::<Option<Value>, _>(column)?
                .unwrap_or(Value::Null))
        };
        Ok((
            row.try_get("name")?,
            row.try_get("type")?,
            json_of("cloudTags")?,
            json_of("cloudProperties")?,
            json_of("cloudRelationships")?,
            json_of("cloudEndpoints")?,
            row.try_get("archived")?,
        ))
    }
}

fn has(relationships: &Value, kind: &str, target: &str) -> bool {
    relationships.as_array().is_some_and(|relationships| {
        relationships
            .iter()
            .any(|relationship| relationship["kind"] == kind && relationship["target"] == target)
    })
}

#[tokio::test]
async fn an_inventory_keeps_every_resource_of_the_regions_it_reads() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(
        pulled.state["inventoryListedAt"],
        iso(now),
        "{}",
        pulled.state
    );

    // The Regions named, and the partition's home Region for the global types.
    let listings = w.fake.listings.lock().clone();
    assert!(listings
        .iter()
        .any(|(region, type_name)| region == "us-east-1"
            && type_name == "AWS::CloudFront::Distribution"));
    assert!(!listings.iter().any(
        |(region, type_name)| region == REGION && type_name == "AWS::CloudFront::Distribution"
    ));
    // The instance's second page was asked.
    assert_eq!(
        listings
            .iter()
            .filter(|(region, type_name)| region == REGION && type_name == "AWS::EC2::Instance")
            .count(),
        2
    );

    let instance_arn = format!("arn:aws:ec2:{REGION}:{ACCOUNT}:instance/{INSTANCE}");
    let (name, resource_type, tags, properties, relationships, endpoints, _) =
        w.kept(&instance_arn).await?;
    assert_eq!(name, "web-1");
    assert_eq!(resource_type, "AWS::EC2::Instance");
    assert_eq!(tags, json!({ "Name": "web-1", "env": "prod" }));
    // Never its user data.
    assert_eq!(
        properties,
        json!({ "InstanceType": "t3.micro", "SubnetId": "subnet-1", "VpcId": "vpc-1",
                "SecurityGroupIds": ["sg-1"], "PrivateIpAddress": "10.0.1.5" })
    );
    assert!(has(&relationships, "runs-in", "subnet-1"));
    assert!(has(&relationships, "protected-by", "sg-1"));
    assert_eq!(endpoints, json!(["10.0.1.5"]));

    let (vpc_name, vpc_type, ..) = w
        .kept(&format!("arn:aws:ec2:{REGION}:{ACCOUNT}:vpc/vpc-1"))
        .await?;
    assert_eq!(
        (vpc_name.as_str(), vpc_type.as_str()),
        ("vpc-1", "AWS::EC2::VPC")
    );
    let (group_name, _, _, group, ..) = w
        .kept(&format!(
            "arn:aws:ec2:{REGION}:{ACCOUNT}:security-group/sg-1"
        ))
        .await?;
    assert_eq!(group_name, "web");
    assert_eq!(group["inbound"], json!(["tcp:443 from 0.0.0.0/0"]));
    // The load balancer sends to the instance of its target group, and reaches its targets
    // from the addresses of its interfaces.
    let (_, _, _, balancer_properties, balancer, ..) = w.kept(LOAD_BALANCER).await?;
    assert!(has(&balancer, "routes-to", &instance_arn), "{balancer}");
    assert_eq!(
        balancer_properties["InterfaceAddresses"],
        json!(["10.0.1.10"])
    );
    assert_eq!(balancer_properties["InterfacesRead"], json!(true));
    // The Network Load Balancer's TCP target group drops the client's address: read from its
    // attributes, which Cloud Control does not list.
    let (_, _, _, edge, ..) = w.kept(NETWORK_LOAD_BALANCER).await?;
    assert_eq!(edge["ClientIpPreservation"], "Off", "{edge}");
    assert_eq!(edge["TargetGroupsWithoutClientIp"], json!(["tcp"]));
    assert_eq!(edge["SubnetCidrBlocks"], json!(["10.0.1.0/24"]));
    assert_eq!(edge["InterfaceAddresses"], json!(["10.0.1.30"]));
    assert_eq!(
        w.fake.attributes_asked.lock().clone(),
        vec![TCP_TARGET_GROUP.to_string()],
        "only the group that can drop the client's address is asked"
    );
    // Elastic IPs were refused: the NAT gateway's address is DescribeNatGateways'.
    let (_, _, _, nat, _, nat_endpoints, _) = w
        .kept(&format!("arn:aws:ec2:{REGION}:{ACCOUNT}:natgateway/nat-1"))
        .await?;
    assert_eq!(nat["PublicIps"], json!(["203.0.113.9"]));
    assert_eq!(nat_endpoints, json!(["203.0.113.9"]));

    // Listed by their services' own APIs: a classic load balancer and an EKS cluster.
    let (classic_name, classic_type, _, _, classic, classic_endpoints, _) = w
        .kept(&format!(
            "arn:aws:elasticloadbalancing:{REGION}:{ACCOUNT}:loadbalancer/classic-web"
        ))
        .await?;
    assert_eq!(
        (classic_name.as_str(), classic_type.as_str()),
        ("classic-web", "AWS::ElasticLoadBalancing::LoadBalancer")
    );
    assert!(has(&classic, "routes-to", &instance_arn), "{classic}");
    assert_eq!(
        classic_endpoints,
        json!(["classic-web-1.eu-west-1.elb.amazonaws.com"])
    );
    let (_, eks_type, _, eks, eks_relationships, ..) = w
        .kept(&format!("arn:aws:eks:{REGION}:{ACCOUNT}:cluster/prod"))
        .await?;
    assert_eq!(eks_type, "AWS::EKS::Cluster");
    assert_eq!(eks["Version"], "1.30", "{eks}");
    assert!(
        has(&eks_relationships, "runs-in", "subnet-1"),
        "{eks_relationships}"
    );
    // The interfaces are listed only where a load balancer is.
    let calls = w.fake.calls.lock().clone();
    let interface_regions: Vec<&str> = calls
        .iter()
        .filter(|(_, _, action)| action == "DescribeNetworkInterfaces")
        .map(|(_, region, _)| region.as_str())
        .collect();
    assert_eq!(interface_regions, vec![REGION], "{calls:?}");
    // Every service listing of the Region, and of the home Region for Global Accelerator and
    // CloudFront's web ACLs.
    for service in [
        "wafv2",
        "network-firewall",
        "cognito-idp",
        "appsync",
        "elasticbeanstalk",
    ] {
        assert!(
            calls
                .iter()
                .any(|(called, region, _)| called == service && region == REGION),
            "{service} in {REGION}: {calls:?}"
        );
    }
    assert!(
        calls
            .iter()
            .any(|(called, region, _)| called == "globalaccelerator" && region == "us-west-2"),
        "{calls:?}"
    );

    let warnings = pulled.summary["warnings"].to_string();
    assert!(
        warnings.contains(
            "The role may not list AWS::Lambda::Function. Run the setup command again to allow it."
        ),
        "{warnings}"
    );
    assert!(!warnings.contains("AWS::EC2::EIP"), "{warnings}");
    assert!(!warnings.contains("SageMaker"), "{warnings}");
    assert!(!warnings.contains("Could not list AWS::"), "{warnings}");
    assert!(
        warnings.contains(&format!(
            "Could not list the resources in {CLOSED_REGION}: the Region is not enabled for the account."
        )),
        "{warnings}"
    );

    // For the clean-up (#18849) the account was read and listed, but for what the role may not
    // list, said or not.
    let told = account_reads_of(pulled.state.as_object().ok_or("no read state")?);
    let told = told.get(ACCOUNT).ok_or("nothing is known of the account")?;
    assert_eq!((told.read_at, told.listed_at), (Some(now), Some(now)));
    for refused in [
        "aws::lambda::function",
        "aws::sagemaker::endpoint",
        "aws::ec2::eip",
    ] {
        let not_listed = &told.types_not_listed;
        assert!(not_listed.iter().any(|name| name == refused), "{told:?}");
    }
    let listed = |name: &str| !told.types_not_listed.iter().any(|kept| kept == name);
    assert!(listed("aws::ec2::instance"), "{told:?}");

    // The account is named by its alias, and listed in full now.
    let account = sqlx::query(
        r#"SELECT "providerAccountName", "inventoryListedAt" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "accountId" = $2"#,
    )
    .bind(w.project_id)
    .bind(ACCOUNT)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(
        account
            .try_get::<Option<String>, _>("providerAccountName")?
            .as_deref(),
        Some("acme-prod")
    );
    assert_eq!(
        account.try_get::<Option<DateTime<Utc>>, _>("inventoryListedAt")?,
        Some(now)
    );
    Ok(())
}

#[tokio::test]
async fn a_resource_gone_from_a_type_listed_in_full_in_its_region_is_archived() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    // An instance of a Region the listing never reads, linked to the connection.
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudResourceType", "providerResourceId",
               "cloudRegion", "cloudAccountId", "cloudConnectionId", "version")
           VALUES ($1, 'far-away', 'far-away', 'aws:far', 'resource', 'aws', 'AWS::EC2::Instance',
                   'arn:aws:ec2:sa-east-1:123456789012:instance/i-far', 'sa-east-1', $2, $3, 1)"#,
    )
    .bind(w.project_id)
    .bind(ACCOUNT)
    .bind(w.connection_id)
    .execute(&w.pool)
    .await?;
    *w.fake.instance_gone.lock() = true;
    let pulled = w.read(now + Duration::minutes(31)).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    let instance_arn = format!("arn:aws:ec2:{REGION}:{ACCOUNT}:instance/{INSTANCE}");
    let (.., archived) = w.kept(&instance_arn).await?;
    assert!(archived, "gone from a type listed in full in its Region");
    let (.., far_archived) = w
        .kept("arn:aws:ec2:sa-east-1:123456789012:instance/i-far")
        .await?;
    assert!(
        !far_archived,
        "a Region the listing did not read says nothing"
    );
    // Functions were refused: not listed in full, so none would be taken for gone.
    assert_eq!(pulled.summary["archivedResources"], 1, "{}", pulled.summary);

    // Somebody restores it, to look something up: the next listing leaves it there.
    sqlx::query(
        r#"UPDATE "CloudResource" SET "isArchived" = FALSE WHERE "providerResourceId" = $1"#,
    )
    .bind(&instance_arn)
    .execute(&w.pool)
    .await?;
    let pulled = w.read(now + Duration::minutes(62)).await?;
    assert_eq!(pulled.summary["archivedResources"], 0, "{}", pulled.summary);
    let (.., archived) = w.kept(&instance_arn).await?;
    assert!(!archived);
    Ok(())
}

/// Everything in a Region is stopped, and nothing in it reports a metric. The connection, which
/// looks for its Regions itself, holds resources there: the Region is listed as before, and what
/// starts again is found within the hour (#19358).
#[tokio::test]
async fn a_region_that_reports_no_metrics_any_more_is_still_in_use() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    sqlx::query(r#"UPDATE "CloudConnection" SET "config" = "config" - 'regions' WHERE "_id" = $1"#)
        .bind(w.connection_id)
        .execute(&w.pool)
        .await?;
    let was_listed = |region: &str| {
        let mut listings = w.fake.listings.lock();
        let was_listed = listings.iter().any(|(listed, _)| listed == region);
        listings.clear();
        was_listed
    };

    // Every Region is looked through, and none has a metric.
    was_listed(REGION);
    let pulled = w.read(now + Duration::minutes(31)).await?;
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(pulled.state["activePairs"], json!([]), "{}", pulled.state);
    assert!(was_listed(REGION), "{}", pulled.state);
    assert_eq!(pulled.summary["archivedResources"], 0, "{}", pulled.summary);

    // The instance is deleted: the listing says so.
    *w.fake.instance_gone.lock() = true;
    let pulled = w.read(now + Duration::minutes(62)).await?;
    assert_eq!(pulled.summary["archivedResources"], 1, "{}", pulled.summary);

    // It is there again and runs: the hourly look through the Regions in use finds its metrics.
    *w.fake.instance_gone.lock() = false;
    *w.fake.instance_reports.lock() = true;
    let pulled = w.read(now + Duration::minutes(120)).await?;
    assert_eq!(
        pulled.state["activePairs"],
        json!([format!("{REGION}|AWS/EC2")]),
        "{}",
        pulled.state
    );
    Ok(())
}

/// Two connections read the account, and it stays with the one that found it. That one is turned
/// off: the account goes over to the other with everything in it, and what the other lists is
/// kept (#19379). What people added for one of its resources goes along, and what they added for
/// every resource of a type stays (#19997).
#[tokio::test]
async fn an_account_goes_over_to_the_connection_that_still_reads_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    let second = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           SELECT $2, 1, "projectId", 'All of AWS', "provider", "config", "secrets", TRUE,
                  "pullState" - 'accountReads' - 'inventoryListedAt' - 'inventoryAt'
           FROM "CloudConnection" WHERE "_id" = $1"#,
    )
    .bind(w.connection_id)
    .bind(second)
    .execute(&w.pool)
    .await?;
    for minutes in [31, 62] {
        w.read_of(second, now + Duration::minutes(minutes)).await?;
        assert_eq!(w.holders().await?, [w.connection_id]);
    }

    let instance: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CloudResource"
           WHERE "projectId" = $1 AND "providerResourceId" LIKE '%' || $2"#,
    )
    .bind(w.project_id)
    .bind(INSTANCE)
    .fetch_one(&w.pool)
    .await?;
    let added = |scope: &str, metric: &str| {
        json!({
            "provider": "aws", "scope": scope, "resourceType": "AWS::EC2::Instance",
            "cloudResourceId": (scope == "resource").then(|| instance.to_string()),
            "accountId": ACCOUNT, "region": REGION,
            "dimensions": [{ "name": "InstanceId", "value": INSTANCE }],
            "namespace": "AWS/EC2", "name": metric, "aggregation": "Average", "unit": "Count",
        })
    };
    let metrics = [
        added("type", "DiskReadOps"),
        added("resource", "CPUCreditBalance"),
    ];
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "isEnabled" = FALSE, "addedMetrics" = $2 WHERE "_id" = $1"#,
    )
    .bind(w.connection_id)
    .bind(json!({ "metrics": metrics }))
    .execute(&w.pool)
    .await?;
    *w.fake.instance_gone.lock() = true;
    let pulled = w.read_of(second, now + Duration::minutes(93)).await?;
    assert_eq!(w.holders().await?, [second]);
    for (connection, metric) in [
        (w.connection_id, "DiskReadOps"),
        (second, "CPUCreditBalance"),
    ] {
        let list: Value =
            sqlx::query_scalar(r#"SELECT "addedMetrics" FROM "CloudConnection" WHERE "_id" = $1"#)
                .bind(connection)
                .fetch_one(&w.pool)
                .await?;
        assert_eq!(list["metrics"].as_array().map(Vec::len), Some(1), "{list}");
        assert_eq!(list["metrics"][0]["name"], metric, "{list}");
    }
    assert_eq!(pulled.last_error, None, "{}", pulled.summary);
    assert_eq!(pulled.summary["archivedResources"], 1, "{}", pulled.summary);
    Ok(())
}
