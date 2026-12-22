//! Live PostgreSQL tests of a live read of an AWS account (Node's `CloudLiveRead` and
//! `AwsLiveRead`), against a fake AWS - STS, the Query protocol services (EC2, RDS, Auto
//! Scaling, ELB), the JSON protocol services (ECS, SQS, CloudTrail, Service Quotas, CloudWatch,
//! CloudWatch Logs) and Lambda's REST API - that records every call: what each read asks of AWS,
//! signed with which key, what it answers the model with, what never reaches the answer, and
//! what it refuses before AWS is asked anything.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::cloud_live_reads::{
    run, LiveReadDeps, LiveReadOutcome, LiveReadRequest, CLOUD_LIVE_READ_MAX_DURATION,
    CLOUD_LIVE_READ_MAX_REQUESTS,
};
use ou_domain_core::cloud_savings::aws::{external_id_for_project, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_resource_policy::types::AiResourceType;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-live-reads-aws-test-secret";
const ACCOUNT: &str = "123456789012";
const OTHER_ACCOUNT: &str = "210987654321";
const KEY_ID: &str = "AKIAEXAMPLELIVEREAD1";
const KEY_SECRET: &str = "live-read-secret-access-key-0123456789";
const SESSION_SECRET: &str = "session-secret-access-key-for-the-role";
const SESSION_TOKEN: &str = "session-token-for-the-role-0123456789";
const ECS: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
const EC2: &str = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234def567890";
const RDS: &str = "arn:aws:rds:us-east-1:123456789012:db:orders-db";
const ASG: &str = "arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e:autoScalingGroupName/web-asg";
const LAMBDA_ALIAS: &str = "arn:aws:lambda:us-east-1:123456789012:function:checkout:live";
const SQS: &str = "arn:aws:sqs:us-east-1:123456789012:orders";
const LOAD_BALANCER: &str =
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/app/web-lb/0123456789abcdef";
const TARGET_GROUP: &str =
    "arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/web-tg/0123456789abcdef";
const TABLE: &str = "arn:aws:dynamodb:us-east-1:123456789012:table/orders";

/// One call AWS was asked.
#[derive(Debug, Clone)]
struct Asked {
    method: String,
    /// "/aws/<service>/<region>/..." as the fake answers it.
    path: String,
    query: String,
    /// The Query protocol's action, or the JSON protocol's target.
    operation: String,
    /// The form fields of a Query protocol call.
    fields: HashMap<String, String>,
    /// The JSON body of a JSON protocol call.
    body: Value,
    authorization: String,
}

#[derive(Default)]
struct FakeAws {
    asked: Mutex<Vec<Asked>>,
    /// The project's external id: the only one the role trusts.
    external_id: Mutex<String>,
    /// The roles signed in to.
    assumed: Mutex<Vec<String>>,
    /// EC2 refuses DescribeInstanceStatus.
    refuse_instance_status: Mutex<bool>,
    /// ECS answers DescribeServices as AccessDeniedException.
    refuse_ecs: Mutex<bool>,
    /// ECS has no such cluster.
    no_cluster: Mutex<bool>,
}

fn xml(status: StatusCode, body: &str) -> Response {
    (status, [("content-type", "text/xml")], body.to_string()).into_response()
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn form_fields(body: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn describe_services() -> Value {
    json!({"services": [{
        "serviceName": "web",
        "status": "ACTIVE",
        "desiredCount": 4, "runningCount": 3, "pendingCount": 1,
        "taskDefinition": "arn:aws:ecs:us-east-1:123456789012:task-definition/web:42",
        "launchType": "FARGATE",
        "platformVersion": "1.4.0",
        "schedulingStrategy": "REPLICA",
        "deploymentConfiguration": {"deploymentCircuitBreaker": {"enable": true, "rollback": true}},
        "healthCheckGracePeriodSeconds": 60,
        "loadBalancers": [{"targetGroupArn": TARGET_GROUP, "containerName": "web", "containerPort": 8080}],
        "deployments": [{"id": "ecs-svc/1234", "status": "PRIMARY", "taskDefinition": "arn:aws:ecs:us-east-1:123456789012:task-definition/web:42", "desiredCount": 4, "runningCount": 3, "pendingCount": 1, "failedTasks": 2, "rolloutState": "IN_PROGRESS", "rolloutStateReason": "ECS deployment ecs-svc/1234 in progress.", "createdAt": 1797586800.5}],
        "events": [
            {"createdAt": 1797583200, "message": "(service web) has reached a steady state."},
            {"createdAt": 1797586860, "message": "(service web) has started 1 tasks."},
            {"createdAt": "not a time", "message": "skipped"}
        ]
    }], "failures": []})
}

async fn handle(
    State(fake): State<Arc<FakeAws>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let query = uri.query().unwrap_or_default().to_string();
    let text = String::from_utf8_lossy(&body).to_string();
    let target = headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let fields = if target.is_empty() {
        form_fields(&text)
    } else {
        HashMap::new()
    };
    if path.starts_with("/aws/sts/") {
        let role = fields.get("RoleArn").cloned().unwrap_or_default();
        if fields.get("ExternalId") != Some(&*fake.external_id.lock()) {
            return xml(
                StatusCode::FORBIDDEN,
                "<ErrorResponse><Error><Type>Sender</Type><Code>AccessDenied</Code><Message>not authorized to perform: sts:AssumeRole</Message></Error></ErrorResponse>",
            );
        }
        fake.assumed.lock().push(role);
        return xml(
            StatusCode::OK,
            &format!("<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIASESSION</AccessKeyId><SecretAccessKey>{SESSION_SECRET}</SecretAccessKey><SessionToken>{SESSION_TOKEN}</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"),
        );
    }
    let operation = if target.is_empty() {
        fields.get("Action").cloned().unwrap_or_default()
    } else {
        target.clone()
    };
    fake.asked.lock().push(Asked {
        method: method.to_string(),
        path: path.clone(),
        query: query.clone(),
        operation: operation.clone(),
        fields: fields.clone(),
        body: serde_json::from_str(&text).unwrap_or(Value::Null),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string(),
    });
    match operation.as_str() {
        "AmazonEC2ContainerServiceV20141113.DescribeServices" => {
            if *fake.refuse_ecs.lock() {
                return reply(
                    StatusCode::BAD_REQUEST,
                    json!({"__type": "AccessDeniedException", "message": "User is not authorized to perform: ecs:DescribeServices"}),
                );
            }
            if *fake.no_cluster.lock() {
                return reply(
                    StatusCode::BAD_REQUEST,
                    json!({"__type": "ClusterNotFoundException", "message": "Cluster not found."}),
                );
            }
            reply(StatusCode::OK, describe_services())
        }
        "AmazonEC2ContainerServiceV20141113.DescribeTaskDefinition" => reply(
            StatusCode::OK,
            json!({"taskDefinition": {"containerDefinitions": [
                {"name": "web", "environment": [{"name": "DB_PASSWORD", "value": "hunter2-task"}], "logConfiguration": {"logDriver": "awslogs", "options": {"awslogs-group": "/ecs/web", "awslogs-region": "us-east-1"}}},
                {"name": "sidecar", "logConfiguration": {"logDriver": "awslogs", "options": {"awslogs-group": "/ecs/web"}}},
                {"name": "fluent", "logConfiguration": {"logDriver": "awsfirelens", "options": {}}}
            ]}}),
        ),
        "Logs_20140328.FilterLogEvents" => reply(
            StatusCode::OK,
            json!({"events": [
                {"timestamp": 1797586790001i64, "logStreamName": "ecs/web/abc", "message": "panic: pool exhausted\nat main.go:42", "eventId": "e1"},
                {"timestamp": 1797586795250i64, "logStreamName": "ecs/web/abc", "message": "GET /checkout 503", "eventId": "e2"}
            ]}),
        ),
        "DescribeInstances" => xml(
            StatusCode::OK,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<DescribeInstancesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/">
  <reservationSet><item><instancesSet><item>
    <instanceId>i-0abc1234def567890</instanceId>
    <instanceState><code>16</code><name>running</name></instanceState>
    <reason></reason>
    <instanceType>m6i.large</instanceType>
    <placement><availabilityZone>us-east-1a</availabilityZone></placement>
    <launchTime>2026-12-18T08:00:00.000Z</launchTime>
    <privateIpAddress>10.0.1.12</privateIpAddress>
    <imageId>ami-0123456789abcdef0</imageId>
    <platformDetails>Linux/UNIX</platformDetails>
    <architecture>x86_64</architecture>
    <vpcId>vpc-0abc</vpcId>
    <subnetId>subnet-0abc</subnetId>
    <monitoring><state>disabled</state></monitoring>
    <userData>c2VjcmV0LWJvb3Qtc2NyaXB0</userData>
    <tagSet><item><key>Name</key><value>web &amp; api</value></item><item><key>team</key><value>shop</value></item></tagSet>
  </item></instancesSet></item></reservationSet>
</DescribeInstancesResponse>"#,
        ),
        "DescribeInstanceStatus" => {
            if *fake.refuse_instance_status.lock() {
                return xml(
                    StatusCode::FORBIDDEN,
                    "<Response><Errors><Error><Code>UnauthorizedOperation</Code><Message>You are not authorized to perform this operation.</Message></Error></Errors></Response>",
                );
            }
            xml(
                StatusCode::OK,
                r#"<DescribeInstanceStatusResponse><instanceStatusSet><item>
  <instanceId>i-0abc1234def567890</instanceId>
  <systemStatus><status>ok</status><details><item><name>reachability</name><status>passed</status></item></details></systemStatus>
  <instanceStatus><status>impaired</status><details><item><name>reachability</name><status>failed</status><impairedSince>2026-12-18T09:00:00.000Z</impairedSince></item></details></instanceStatus>
  <eventsSet><item><code>system-reboot</code><description>Scheduled reboot</description><notBefore>2026-12-20T02:00:00.000Z</notBefore></item></eventsSet>
</item></instanceStatusSet></DescribeInstanceStatusResponse>"#,
            )
        }
        "DescribeDBInstances" => xml(
            StatusCode::OK,
            r#"<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance>
  <DBInstanceIdentifier>orders-db</DBInstanceIdentifier>
  <DBInstanceStatus>available</DBInstanceStatus>
  <DBInstanceClass>db.r6g.large</DBInstanceClass>
  <Engine>postgres</Engine><EngineVersion>16.4</EngineVersion>
  <MultiAZ>true</MultiAZ>
  <AvailabilityZone>us-east-1a</AvailabilityZone>
  <Endpoint><Address>orders-db.abc.us-east-1.rds.amazonaws.com</Address><Port>5432</Port></Endpoint>
  <StorageType>gp3</StorageType><AllocatedStorage>100</AllocatedStorage><MaxAllocatedStorage>500</MaxAllocatedStorage>
  <MasterUsername>postgres</MasterUsername>
  <PendingModifiedValues><DBInstanceClass>db.r6g.xlarge</DBInstanceClass></PendingModifiedValues>
  <StatusInfos><DBInstanceStatusInfo><StatusType>read replication</StatusType><Status>error</Status><Normal>false</Normal><Message>lagging</Message></DBInstanceStatusInfo></StatusInfos>
  <DeletionProtection>true</DeletionProtection>
</DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>"#,
        ),
        "DescribeEvents" => {
            if !fields.contains_key("Marker") {
                xml(
                    StatusCode::OK,
                    r#"<DescribeEventsResponse><DescribeEventsResult><Marker>page-2</Marker><Events>
  <Event><Date>2026-12-18T09:10:00.000Z</Date><Message>DB instance restarted</Message><EventCategories><EventCategory>availability</EventCategory></EventCategories></Event>
</Events></DescribeEventsResult></DescribeEventsResponse>"#,
                )
            } else {
                xml(
                    StatusCode::OK,
                    r#"<DescribeEventsResponse><DescribeEventsResult><Events>
  <Event><Date>2026-12-18T09:40:00.000Z</Date><Message>Finished applying modification to DB instance class</Message><EventCategories/></Event>
</Events></DescribeEventsResult></DescribeEventsResponse>"#,
                )
            }
        }
        "DescribeAutoScalingGroups" => xml(
            StatusCode::OK,
            r#"<DescribeAutoScalingGroupsResponse><DescribeAutoScalingGroupsResult><AutoScalingGroups><member>
  <AutoScalingGroupName>web-asg</AutoScalingGroupName>
  <DesiredCapacity>3</DesiredCapacity><MinSize>2</MinSize><MaxSize>6</MaxSize>
  <HealthCheckType>ELB</HealthCheckType><HealthCheckGracePeriod>300</HealthCheckGracePeriod>
  <LaunchTemplate><LaunchTemplateName>web</LaunchTemplateName><Version>$Latest</Version></LaunchTemplate>
  <AvailabilityZones><member>us-east-1a</member><member>us-east-1b</member></AvailabilityZones>
  <Instances><member><InstanceId>i-0aaa</InstanceId><AvailabilityZone>us-east-1a</AvailabilityZone><LifecycleState>InService</LifecycleState><HealthStatus>Healthy</HealthStatus><ProtectedFromScaleIn>true</ProtectedFromScaleIn></member></Instances>
  <SuspendedProcesses><member><ProcessName>AZRebalance</ProcessName><SuspensionReason>User suspended</SuspensionReason></member></SuspendedProcesses>
  <CreatedTime>2026-01-02T03:04:05.000Z</CreatedTime>
</member></AutoScalingGroups></DescribeAutoScalingGroupsResult></DescribeAutoScalingGroupsResponse>"#,
        ),
        "AmazonSQS.GetQueueAttributes" => reply(
            StatusCode::OK,
            json!({"Attributes": {
                "ApproximateNumberOfMessages": "1200",
                "ApproximateNumberOfMessagesNotVisible": "15",
                "VisibilityTimeout": "30",
                "MessageRetentionPeriod": "345600",
                "DelaySeconds": "0",
                "MaximumMessageSize": "262144",
                "RedrivePolicy": "{\"deadLetterTargetArn\":\"arn:aws:sqs:us-east-1:123456789012:orders-dlq\",\"maxReceiveCount\":5}",
                "SqsManagedSseEnabled": "true",
                "CreatedTimestamp": "1766000000",
                "Policy": "{\"Statement\":[{\"Principal\":\"*\",\"Sid\":\"never-read-policy\"}]}"
            }}),
        ),
        "com.amazonaws.cloudtrail.v20131101.CloudTrail_20131101.LookupEvents" => {
            let looked_up = fake
                .asked
                .lock()
                .last()
                .map(|asked| asked.body["LookupAttributes"][0]["AttributeValue"].clone())
                .unwrap_or(Value::Null);
            if looked_up == json!(TABLE) {
                return reply(StatusCode::OK, json!({"Events": []}));
            }
            reply(
                StatusCode::OK,
                json!({"Events": [
                    {"EventId": "t1", "EventName": "UpdateTable", "EventSource": "dynamodb.amazonaws.com", "EventTime": 1797586000, "Username": "deploy-bot", "CloudTrailEvent": "{\"readOnly\":false,\"errorCode\":\"ValidationException\",\"requestParameters\":{\"secret\":\"never-read-request\"}}"},
                    {"EventId": "t2", "EventName": "DescribeTable", "EventSource": "dynamodb.amazonaws.com", "EventTime": 1797586100, "CloudTrailEvent": "{\"readOnly\":true}"},
                    {"EventId": "t3", "EventName": "AssumeRole", "EventSource": "sts.amazonaws.com", "EventTime": 1797586200},
                    {"EventId": "t1", "EventName": "UpdateTable", "EventSource": "dynamodb.amazonaws.com", "EventTime": 1797586000},
                    {"EventId": "t4", "EventName": "UpdateContinuousBackups", "EventSource": "dynamodb.amazonaws.com", "EventTime": 1797585000, "Username": "ops", "CloudTrailEvent": "{\"readOnly\":false}"}
                ]}),
            )
        }
        "DescribeTargetGroups" => xml(
            StatusCode::OK,
            &format!(
                r#"<DescribeTargetGroupsResponse><DescribeTargetGroupsResult><TargetGroups><member>
  <TargetGroupArn>{TARGET_GROUP}</TargetGroupArn><TargetGroupName>web-tg</TargetGroupName><Protocol>HTTP</Protocol><Port>8080</Port>
</member></TargetGroups></DescribeTargetGroupsResult></DescribeTargetGroupsResponse>"#
            ),
        ),
        "DescribeTargetHealth" => xml(
            StatusCode::OK,
            r#"<DescribeTargetHealthResponse><DescribeTargetHealthResult><TargetHealthDescriptions>
  <member><Target><Id>10.0.1.12</Id><Port>8080</Port><AvailabilityZone>us-east-1a</AvailabilityZone></Target><TargetHealth><State>unhealthy</State><Reason>Target.ResponseCodeMismatch</Reason><Description>Health checks failed with these codes: [503]</Description></TargetHealth></member>
  <member><Target><Id>10.0.2.7</Id><Port>8080</Port></Target><TargetHealth><State>healthy</State></TargetHealth></member>
</TargetHealthDescriptions></DescribeTargetHealthResult></DescribeTargetHealthResponse>"#,
        ),
        "ServiceQuotasV20190624.ListServiceQuotas" => reply(
            StatusCode::OK,
            json!({"Quotas": [
                {"ServiceCode": "ec2", "QuotaCode": "L-1216C47A", "QuotaName": "Running On-Demand Standard instances", "Value": 64.0, "Unit": "None",
                 "UsageMetric": {"MetricNamespace": "AWS/Usage", "MetricName": "ResourceCount", "MetricDimensions": {"Type": "Resource", "Service": "EC2", "Resource": "vCPU", "Class": "Standard/OnDemand"}}},
                {"ServiceCode": "ec2", "QuotaCode": "L-0263D0A3", "QuotaName": "EC2-VPC Elastic IPs", "Value": 5.0, "Unit": "None"},
                {"ServiceCode": "ec2", "QuotaCode": "L-NOVALUE", "QuotaName": "No value"}
            ]}),
        ),
        "GraniteServiceVersion20100801.GetMetricData" => reply(
            StatusCode::OK,
            json!({"MetricDataResults": [{"Id": "q0", "Timestamps": [1797586500, 1797586800], "Values": [40.0, 48.0]}]}),
        ),
        _ if path.starts_with("/aws/lambda/") => {
            if path.ends_with("/configuration") {
                return reply(
                    StatusCode::OK,
                    json!({
                        "FunctionName": "checkout", "Version": "3", "Runtime": "nodejs20.x", "Handler": "index.handler",
                        "State": "Active", "LastUpdateStatus": "Successful", "LastModified": "2026-12-18T08:30:00.000+0000",
                        "MemorySize": 512, "Timeout": 15, "EphemeralStorage": {"Size": 512}, "Architectures": ["arm64"], "CodeSize": 2048,
                        "Environment": {"Variables": {"DB_PASSWORD": "hunter2-lambda"}},
                        "LoggingConfig": {"LogGroup": "/aws/lambda/checkout", "LogFormat": "JSON"},
                        "TracingConfig": {"Mode": "Active"}
                    }),
                );
            }
            if path.ends_with("/aliases/live") {
                return reply(
                    StatusCode::OK,
                    json!({"Name": "live", "FunctionVersion": "3", "Description": "production", "RoutingConfig": {"AdditionalVersionWeights": {"4": 0.1}}}),
                );
            }
            if path.ends_with("/concurrency") {
                return reply(StatusCode::OK, json!({"ReservedConcurrentExecutions": 50}));
            }
            reply(
                StatusCode::NOT_FOUND,
                json!({"Type": "User", "Message": "Function not found"}),
            )
        }
        _ => reply(
            StatusCode::BAD_REQUEST,
            json!({"__type": "UnknownOperationException"}),
        ),
    }
}

struct World {
    fake: Arc<FakeAws>,
    deps: LiveReadDeps,
    pool: PgPool,
    project_id: Uuid,
    account_id: Uuid,
}

/// A project with an AWS account read by a connection with `config` (and the access key's
/// secret), whose last read reached `reached`.
async fn world(pool: PgPool, config: Value, reached: &str) -> Result<World, AnyError> {
    let fake = Arc::new(FakeAws::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let project_id = Uuid::new_v4();
    *fake.external_id.lock() = external_id_for_project(&project_id.to_string());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Live', $2)"#,
    )
    .bind(project_id)
    .bind(format!("live-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let connection_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Shop on AWS', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(config)
    .bind(ou_crypto::encrypt(
        &json!({"secretAccessKey": KEY_SECRET}).to_string(),
        SECRET,
    ))
    .bind(json!({"accounts": [reached], "organizationAccounts": [{"id": OTHER_ACCOUNT, "name": "Member"}]}))
    .execute(&pool)
    .await?;
    let account_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId",
               "cloudConnectionId", "isAiLogReadEnabled")
           VALUES ($1, 1, $2, 'Shop', 'aws', $3, $4, FALSE)"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(ACCOUNT)
    .bind(connection_id)
    .execute(&pool)
    .await?;
    let deps = LiveReadDeps {
        pool: pool.clone(),
        clouds: Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIASERVERIDENTITY01".to_string(),
                secret_access_key: "server-identity-secret".to_string(),
                session_token: None,
            },
        )?,
        cache: None,
        encryption_secret: SECRET.to_string(),
        previous_encryption_secret: None,
        redact_generic: Arc::new(|text: &str| (text.to_string(), 0)),
        max_requests: CLOUD_LIVE_READ_MAX_REQUESTS,
        max_duration: CLOUD_LIVE_READ_MAX_DURATION,
    };
    Ok(World {
        fake,
        deps,
        pool,
        project_id,
        account_id,
    })
}

fn access_key() -> Value {
    json!({"authMethod": "aws-access-key", "accessKeyId": KEY_ID, "regions": "us-east-1"})
}

impl World {
    async fn read(&self, command: &str) -> LiveReadOutcome {
        run(
            &self.deps,
            &LiveReadRequest {
                project_id: self.project_id,
                resource_type: AiResourceType::AwsAccount,
                cloud_account_id: self.account_id,
                command: command.to_string(),
            },
        )
        .await
    }

    fn asked(&self) -> Vec<Asked> {
        self.fake.asked.lock().clone()
    }

    fn operations(&self) -> Vec<String> {
        self.asked()
            .into_iter()
            .map(|asked| asked.operation)
            .collect()
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

fn assert_has(text: &str, expected: &[&str]) {
    for line in expected {
        assert!(text.contains(line), "no {line:?} in:\n{text}");
    }
}

#[tokio::test]
async fn an_ecs_service_is_described_and_its_events_read_signed_with_the_access_key() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let outcome = world.read(&format!("cloud describe {ECS}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(text.starts_with("Live from AWS at "), "{text}");
    assert!(
        first_line(text).ends_with(&format!("(ECS DescribeServices): ECS service {ECS}")),
        "{text}"
    );
    assert_has(
        text,
        &[
            "status: ACTIVE",
            "tasks: desired 4, running 3, pending 1",
            "task definition: arn:aws:ecs:us-east-1:123456789012:task-definition/web:42",
            "launch type: FARGATE",
            "platform version: 1.4.0",
            "scheduling: REPLICA",
            "deployment circuit breaker: on, rolls back a failed deployment",
            "health check grace period: 60s",
            &format!("load balancers (1):\n- {TARGET_GROUP} to container web:8080"),
            "deployments (1):\n- PRIMARY ecs-svc/1234: task definition web:42, desired 4, running 3, pending 1, failed tasks 2, rollout IN_PROGRESS (ECS deployment ecs-svc/1234 in progress.), created 2026-12-18T09:40:00Z",
            "newest events (2):\n- 2026-12-18T09:41:00Z (service web) has started 1 tasks.\n- 2026-12-18T08:40:00Z (service web) has reached a steady state.",
        ],
    );
    let asked = world.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path, "/aws/ecs/us-east-1/");
    assert_eq!(
        asked[0].operation,
        "AmazonEC2ContainerServiceV20141113.DescribeServices"
    );
    assert_eq!(
        asked[0].body,
        json!({"cluster": "prod", "services": ["web"]})
    );
    assert!(
        asked[0]
            .authorization
            .contains(&format!("Credential={KEY_ID}/"))
            && asked[0]
                .authorization
                .contains("/us-east-1/ecs/aws4_request"),
        "{}",
        asked[0].authorization
    );
    // A refused permission names the action; a missing cluster is said as such.
    *world.fake.refuse_ecs.lock() = true;
    let refused = world.read(&format!("cloud describe {ECS}")).await;
    assert!(!refused.ok);
    let said = refused.error_message.unwrap_or_default();
    assert!(said.starts_with("AWS refused the read: the account's cloud connection may not call ecs:DescribeServices, which this read needs. Run the AWS connection's setup command again: it adds the read permissions OneUptime AI's live reads use."), "{said}");
    *world.fake.refuse_ecs.lock() = false;
    *world.fake.no_cluster.lock() = true;
    let missing = world
        .read(&format!("cloud recent-events {ECS} --hours 2"))
        .await;
    assert_eq!(
        missing.error_message.as_deref(),
        Some("AWS has no ECS cluster prod in us-east-1 (ClusterNotFoundException): it may have been deleted or renamed since OneUptime listed it.")
    );
    Ok(())
}

#[tokio::test]
async fn an_ec2_instance_is_read_with_its_status_checks_and_never_its_user_data() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let outcome = world.read(&format!("cloud describe {EC2}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).ends_with(&format!(
        "(EC2 DescribeInstances, DescribeInstanceStatus): EC2 instance {EC2}"
    )));
    assert_has(
        text,
        &[
            "name: web & api",
            "state: running",
            "instance type: m6i.large",
            "availability zone: us-east-1a",
            "launched: 2026-12-18T08:00:00Z",
            "private IP: 10.0.1.12",
            "platform: Linux/UNIX",
            "detailed monitoring: disabled",
            "status checks: system ok, instance impaired (reachability failed since 2026-12-18T09:00:00Z)",
            "scheduled events (1):\n- system-reboot: Scheduled reboot, not before 2026-12-20T02:00:00Z",
            "tags (2):\n- Name: web & api\n- team: shop",
        ],
    );
    assert!(
        !text.contains("c2VjcmV0") && !text.contains("state changed"),
        "{text}"
    );
    let asked = world.asked();
    assert_eq!(
        asked[0].fields,
        HashMap::from([
            ("Action".to_string(), "DescribeInstances".to_string()),
            ("Version".to_string(), "2016-11-15".to_string()),
            (
                "InstanceId.1".to_string(),
                "i-0abc1234def567890".to_string()
            ),
        ])
    );
    assert_eq!(
        asked[1]
            .fields
            .get("IncludeAllInstances")
            .map(String::as_str),
        Some("true")
    );
    // Status checks the role may not read: the rest still answers, with a note.
    *world.fake.refuse_instance_status.lock() = true;
    let outcome = world.read(&format!("cloud describe {EC2}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert!(first_line(&outcome.output).contains("(EC2 DescribeInstances): EC2 instance"));
    assert!(outcome.output.contains("note: Status checks not read: the connection may not call ec2:DescribeInstanceStatus. Run the AWS connection's setup command again: it adds the read permissions OneUptime AI's live reads use."), "{}", outcome.output);
    Ok(())
}

#[tokio::test]
async fn an_rds_instance_its_events_and_an_auto_scaling_group_are_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let outcome = world.read(&format!("cloud describe {RDS}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert_has(
        &outcome.output,
        &[
            "status: available",
            "class: db.r6g.large",
            "engine: postgres 16.4",
            "Multi-AZ: true",
            "endpoint: orders-db.abc.us-east-1.rds.amazonaws.com:5432",
            "storage: gp3 100 GiB, grows to 500 GiB",
            "status details (1):\n- read replication: error (not normal) - lagging",
            "pending changes (1):\n- DBInstanceClass: db.r6g.xlarge",
            "deletion protection: true",
        ],
    );
    assert!(!outcome.output.contains("MasterUsername"));
    let outcome = world
        .read(&format!("cloud recent-events {RDS} --hours 3"))
        .await;
    assert!(outcome.ok, "{outcome:?}");
    assert!(first_line(&outcome.output).ends_with(&format!(
        "(RDS DescribeEvents): RDS events of RDS instance {RDS} in the last 3 hours, newest first"
    )));
    assert!(outcome.output.contains("events (2):\n- 2026-12-18T09:40:00Z Finished applying modification to DB instance class\n- 2026-12-18T09:10:00Z [availability] DB instance restarted"), "{}", outcome.output);
    let pages: Vec<Asked> = world
        .asked()
        .into_iter()
        .filter(|asked| asked.operation == "DescribeEvents")
        .collect();
    assert_eq!(pages.len(), 2);
    assert_eq!(
        pages[0].fields.get("SourceType").map(String::as_str),
        Some("db-instance")
    );
    assert_eq!(
        pages[0].fields.get("SourceIdentifier").map(String::as_str),
        Some("orders-db")
    );
    assert_eq!(
        pages[0].fields.get("MaxRecords").map(String::as_str),
        Some("100")
    );
    assert!(pages[0]
        .fields
        .get("StartTime")
        .is_some_and(|start| start.ends_with('Z')));
    assert_eq!(
        pages[1].fields.get("Marker").map(String::as_str),
        Some("page-2")
    );

    let outcome = world.read(&format!("cloud describe {ASG}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert_has(
        &outcome.output,
        &[
            "capacity: desired 3, minimum 2, maximum 6",
            "health check: ELB, grace period 300s",
            "launch template: web version $Latest",
            "availability zones (2):\n- us-east-1a\n- us-east-1b",
            "instances (1):\n- i-0aaa (us-east-1a): InService, Healthy, protected from scale-in",
            "suspended processes (1):\n- AZRebalance (User suspended)",
            "created: 2026-01-02T03:04:05Z",
        ],
    );
    let asked = world.asked();
    let group = asked.last().ok_or("no Auto Scaling call")?;
    assert_eq!(group.path, "/aws/autoscaling/us-east-1/");
    assert_eq!(
        group
            .fields
            .get("AutoScalingGroupNames.member.1")
            .map(String::as_str),
        Some("web-asg")
    );
    Ok(())
}

#[tokio::test]
async fn a_lambda_alias_is_read_with_its_routing_and_concurrency_never_its_environment(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let outcome = world.read(&format!("cloud describe {LAMBDA_ALIAS}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).ends_with(&format!(
        "(Lambda GetFunctionConfiguration, GetAlias, GetFunctionConcurrency): Lambda alias {LAMBDA_ALIAS}"
    )), "{text}");
    assert_has(
        text,
        &[
            "alias points to version: 3",
            "alias also routes: 10% to version 4",
            "alias description: production",
            "state: Active",
            "last update: Successful",
            "runtime: nodejs20.x",
            "handler: index.handler",
            "last modified: 2026-12-18T08:30:00Z",
            "memory: 512 MB",
            "timeout: 15s",
            "architectures: arm64",
            "code size: 2048 bytes",
            "log group: /aws/lambda/checkout (JSON)",
            "tracing: Active",
            "reserved concurrency: 50",
        ],
    );
    assert!(
        !text.contains("hunter2") && !text.contains("DB_PASSWORD"),
        "{text}"
    );
    let asked = world.asked();
    let paths: Vec<(String, String, String)> = asked
        .iter()
        .map(|asked| {
            (
                asked.method.clone(),
                asked.path.clone(),
                asked.query.clone(),
            )
        })
        .collect();
    assert_eq!(
        paths,
        vec![
            (
                "GET".to_string(),
                "/aws/lambda/us-east-1/2015-03-31/functions/checkout/configuration".to_string(),
                "Qualifier=live".to_string()
            ),
            (
                "GET".to_string(),
                "/aws/lambda/us-east-1/2015-03-31/functions/checkout/aliases/live".to_string(),
                String::new()
            ),
            (
                "GET".to_string(),
                "/aws/lambda/us-east-1/2019-09-30/functions/checkout/concurrency".to_string(),
                String::new()
            ),
        ]
    );
    assert!(asked[0]
        .authorization
        .contains("/us-east-1/lambda/aws4_request"));
    Ok(())
}

#[tokio::test]
async fn an_sqs_queue_reads_its_attributes_never_its_policy() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let outcome = world.read(&format!("cloud describe {SQS}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert_has(
        &outcome.output,
        &[
            "messages: visible 1200, in flight 15, delayed 0",
            "visibility timeout: 30s",
            "retention: 345600s",
            "delivery delay: 0s",
            "largest message: 262144 bytes",
            "dead-letter queue: arn:aws:sqs:us-east-1:123456789012:orders-dlq after 5 receives",
            "encryption: SQS-managed",
            "created: 2025-12-17T19:33:20Z",
        ],
    );
    assert!(!outcome.output.contains("never-read-policy"));
    let asked = world.asked();
    assert_eq!(asked[0].operation, "AmazonSQS.GetQueueAttributes");
    assert_eq!(
        asked[0].body,
        json!({"QueueUrl": "https://sqs.us-east-1.amazonaws.com/123456789012/orders", "AttributeNames": ["All"]})
    );
    Ok(())
}

#[tokio::test]
async fn recent_events_of_any_other_resource_are_its_cloudtrail_changes_by_arn_then_name(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let outcome = world.read(&format!("cloud recent-events {TABLE}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).ends_with(&format!(
        "(CloudTrail LookupEvents): what was done to {TABLE} in the last 6 hours (CloudTrail management events naming orders), newest first"
    )), "{text}");
    assert!(text.contains("events (2):\n- 2026-12-18T09:26:40Z dynamodb:UpdateTable by deploy-bot, failed: ValidationException\n- 2026-12-18T09:10:00Z dynamodb:UpdateContinuousBackups by ops"), "{text}");
    assert!(
        !text.contains("never-read-request")
            && !text.contains("DescribeTable")
            && !text.contains("AssumeRole")
    );
    let lookups: Vec<Value> = world.asked().into_iter().map(|asked| asked.body).collect();
    assert_eq!(lookups.len(), 2);
    assert_eq!(
        lookups[0]["LookupAttributes"],
        json!([{"AttributeKey": "ResourceName", "AttributeValue": TABLE}])
    );
    assert_eq!(
        lookups[1]["LookupAttributes"][0]["AttributeValue"],
        json!("orders")
    );
    assert_eq!(lookups[0]["MaxResults"], json!(50));
    let (start, end) = (
        lookups[0]["StartTime"].as_i64().unwrap_or_default(),
        lookups[0]["EndTime"].as_i64().unwrap_or_default(),
    );
    assert!(
        (6 * 3600..=6 * 3600 + 1).contains(&(end - start)),
        "{start} {end}"
    );
    Ok(())
}

#[tokio::test]
async fn target_health_and_quota_usage_are_read_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let outcome = world
        .read(&format!("cloud target-health {LOAD_BALANCER}"))
        .await;
    assert!(outcome.ok, "{outcome:?}");
    assert!(outcome.output.contains("target group web-tg (HTTP 8080; healthy 1, unhealthy 1) (2):\n- 10.0.1.12:8080 (us-east-1a): unhealthy - Target.ResponseCodeMismatch: Health checks failed with these codes: [503]\n- 10.0.2.7:8080: healthy"), "{}", outcome.output);
    let asked = world.asked();
    assert_eq!(
        asked[0].fields.get("LoadBalancerArn").map(String::as_str),
        Some(LOAD_BALANCER)
    );
    assert_eq!(
        asked[1].fields.get("TargetGroupArn").map(String::as_str),
        Some(TARGET_GROUP)
    );
    let outcome = world
        .read(&format!("cloud target-health {TARGET_GROUP}"))
        .await;
    assert!(outcome.ok, "{outcome:?}");
    assert!(outcome
        .output
        .contains("summary: 2 targets: healthy 1, unhealthy 1"));

    let outcome = world.read(&format!("cloud quota-usage {ASG}")).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).ends_with(&format!(
        "(Service Quotas ListServiceQuotas, CloudWatch GetMetricData): the ec2 service quotas in us-east-1, for Auto Scaling group {ASG}, highest usage first"
    )), "{text}");
    assert!(text.contains("quotas (2):\n- Running On-Demand Standard instances (ec2 L-1216C47A): 48 of 64 (75%)\n- EC2-VPC Elastic IPs (ec2 L-0263D0A3): limit 5, usage not reported"), "{text}");
    let asked = world.asked();
    let list = asked
        .iter()
        .find(|asked| asked.operation.ends_with("ListServiceQuotas"))
        .ok_or("no quota listing")?;
    assert_eq!(list.body, json!({"ServiceCode": "ec2", "MaxResults": 100}));
    let data = asked
        .iter()
        .find(|asked| asked.operation.ends_with("GetMetricData"))
        .ok_or("no usage read")?;
    assert_eq!(data.path, "/aws/monitoring/us-east-1/");
    assert_eq!(
        data.body["MetricDataQueries"][0]["MetricStat"],
        json!({"Metric": {"Namespace": "AWS/Usage", "MetricName": "ResourceCount", "Dimensions": [
            {"Name": "Class", "Value": "Standard/OnDemand"}, {"Name": "Resource", "Value": "vCPU"},
            {"Name": "Service", "Value": "EC2"}, {"Name": "Type", "Value": "Resource"}
        ]}, "Period": 300, "Stat": "Maximum"})
    );
    Ok(())
}

#[tokio::test]
async fn read_logs_read_an_ecs_services_awslogs_group_once_ai_may_read_the_accounts_logs(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let command = format!("cloud read-logs {ECS} --minutes 15 --filter pool");
    let refused = world.read(&command).await;
    assert!(!refused.ok);
    assert!(world.asked().is_empty());
    sqlx::query(r#"UPDATE "CloudAccount" SET "isAiLogReadEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(world.account_id)
        .execute(&world.pool)
        .await?;
    let outcome = world.read(&command).await;
    assert!(outcome.ok, "{outcome:?}");
    let text = &outcome.output;
    assert!(first_line(text).ends_with(&format!(
        "(CloudWatch Logs FilterLogEvents): log lines of ECS service {ECS} from /ecs/web, the last 15 minutes, containing \"pool\", newest first"
    )), "{text}");
    assert!(text.contains("lines (2):\n- 2026-12-18T09:39:55.250Z [ecs/web/abc] GET /checkout 503\n- 2026-12-18T09:39:50.001Z [ecs/web/abc] panic: pool exhausted ⏎ at main.go:42"), "{text}");
    assert!(!text.contains("hunter2"));
    assert_eq!(
        world.operations(),
        vec![
            "AmazonEC2ContainerServiceV20141113.DescribeServices",
            "AmazonEC2ContainerServiceV20141113.DescribeTaskDefinition",
            "Logs_20140328.FilterLogEvents",
        ]
    );
    let asked = world.asked();
    assert_eq!(
        asked[1].body,
        json!({"taskDefinition": "arn:aws:ecs:us-east-1:123456789012:task-definition/web:42"})
    );
    let filter = &asked[2].body;
    assert_eq!(filter["logGroupName"], json!("/ecs/web"));
    assert_eq!(filter["filterPattern"], json!("\"pool\""));
    assert_eq!(filter["limit"], json!(10000));
    let span = filter["endTime"].as_i64().unwrap_or_default()
        - filter["startTime"].as_i64().unwrap_or_default();
    assert_eq!(span, 15 * 60 * 1000);
    Ok(())
}

#[tokio::test]
async fn a_resource_with_no_live_describe_is_the_stored_copy_said_to_be_not_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let world = world(pool, access_key(), ACCOUNT).await?;
    let refused = world.read(&format!("cloud describe {TABLE}")).await;
    assert!(refused.error_message.is_some_and(|said| said.starts_with("cloud describe reads ECS services, EC2 instances, RDS instances and Aurora clusters, Auto Scaling groups, Lambda functions and aliases, SQS queues, target groups and load balancers live on AWS, and OneUptime holds no stored copy of")));
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudProvider",
               "cloudAccountId", "providerResourceId", "cloudResourceType", "cloudRegion",
               "cloudProperties", "cloudTags", "inventoriedAt", "isArchived")
           VALUES ($1, 1, $2, 'orders', $7, $4, 'aws', $3, $4, 'AWS::DynamoDB::Table', 'us-east-1', $5, $6,
                   '2026-12-18T09:00:00Z', FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(world.project_id)
    .bind(ACCOUNT)
    .bind(TABLE)
    .bind(json!({"BillingMode": "PAY_PER_REQUEST", "StreamSpecification.ApiKeyRotation": "hidden-by-path"}))
    .bind(json!({"team": "orders"}))
    .bind(format!("orders-{}", Uuid::new_v4().simple()))
    .execute(&world.pool)
    .await?;
    let outcome = world.read(&format!("cloud describe {TABLE}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert!(outcome.output.starts_with(&format!("NOT LIVE: OneUptime's stored copy of {TABLE} (AWS::DynamoDB::Table), as the account's inventory listed it at 2026-12-18T09:00:00Z.")), "{}", outcome.output);
    assert_has(
        &outcome.output,
        &[
            "name: orders",
            "region: us-east-1",
            "properties (1):\n- BillingMode: PAY_PER_REQUEST",
            "tags (1):\n- team: orders",
        ],
    );
    assert!(!outcome.output.contains("hidden-by-path"));
    assert!(world.asked().is_empty(), "a stored copy asks AWS nothing");
    Ok(())
}

#[tokio::test]
async fn a_role_is_signed_in_to_and_an_account_it_does_not_read_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    // An access key whose last read reached another account.
    let elsewhere = world(pool.clone(), access_key(), OTHER_ACCOUNT).await?;
    let outcome = elsewhere.read(&format!("cloud describe {ECS}")).await;
    assert_eq!(
        outcome.error_message.as_deref(),
        Some("The account's cloud connection reads AWS account 210987654321, not 123456789012, so 123456789012 is not read live through it.")
    );
    assert!(elsewhere.asked().is_empty());
    // An organization whose last listing does not name the account.
    let organization = world(
        pool.clone(),
        json!({"authMethod": "aws-role", "roleArn": format!("arn:aws:iam::{OTHER_ACCOUNT}:role/OneUptimeReader"), "readScope": "organization", "regions": "us-east-1"}),
        OTHER_ACCOUNT,
    )
    .await?;
    let outcome = organization.read(&format!("cloud describe {ECS}")).await;
    assert_eq!(
        outcome.error_message.as_deref(),
        Some("The account's cloud connection reads an AWS Organization, and 123456789012 is not one of the accounts it last listed, so it is not read through it.")
    );
    assert!(organization.fake.assumed.lock().is_empty());
    // A role in the account: signed in to with the project's external id, and every call
    // signed with its session.
    let role = format!("arn:aws:iam::{ACCOUNT}:role/OneUptimeReader");
    let world = world(
        pool,
        json!({"authMethod": "aws-role", "roleArn": role, "regions": "us-east-1"}),
        ACCOUNT,
    )
    .await?;
    let outcome = world.read(&format!("cloud describe {ECS}")).await;
    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(*world.fake.assumed.lock(), vec![role]);
    let asked = world.asked();
    assert!(
        asked[0].authorization.contains("Credential=ASIASESSION/"),
        "{}",
        asked[0].authorization
    );
    *world.fake.refuse_ecs.lock() = true;
    let refused = world.read(&format!("cloud describe {ECS}")).await;
    let said = refused.error_message.unwrap_or_default();
    assert!(
        !said.contains(SESSION_SECRET) && !said.contains(SESSION_TOKEN),
        "{said}"
    );
    Ok(())
}
