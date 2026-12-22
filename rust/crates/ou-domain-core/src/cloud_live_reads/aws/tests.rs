use super::super::InventoryRow;
use super::*;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::any;
use axum::Router;
use ou_resource_policy::cloud_catalog::parse_cloud_command;
use ou_resource_policy::tokenize_resource_command;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

fn aws_target(cmd: &str, inventory: Option<InventoryRow>) -> Result<LiveReadTarget, String> {
    let tokens = tokenize_resource_command(cmd).map_err(|e| format!("tokenize: {e:?}"))?;
    let parsed = parse_cloud_command(CloudProvider::Aws, &tokens)
        .map_err(|e| format!("parse {cmd}: {e:?}"))?;
    let resource = parsed
        .resource
        .clone()
        .ok_or_else(|| format!("missing resource in {cmd}"))?;
    Ok(LiveReadTarget {
        command: parsed,
        resource,
        account_id: "123456789012".to_string(),
        inventory,
    })
}

#[test]
fn a_filter_is_one_quoted_term_of_the_characters_a_search_may_hold() {
    assert_eq!(
        to_aws_filter_pattern("pool exhausted"),
        "\"pool exhausted\""
    );
    assert_eq!(to_aws_filter_pattern(" a\"b\\c{d} "), "\"abcd\"");
    assert_eq!(
        aws_operation_of("ec2.amazonaws.com", "RunInstances"),
        "ec2:RunInstances"
    );
    assert!(is_aws_change_noise("STS.amazonaws.com", "AssumeRole"));
    assert!(is_aws_change_noise("ec2.amazonaws.com", "CreateTags"));
    assert!(!is_aws_change_noise("ecs.amazonaws.com", "UpdateService"));
    assert!(is_aws_region_name("us-east-1"));
    assert!(is_aws_region_name("us-gov-west-1"));
    assert!(!is_aws_region_name("us-east"));
    assert!(!is_aws_region_name("US-east-1"));
    assert!(is_log_group_name("/aws/lambda/checkout"));
    assert!(!is_log_group_name("/aws/lambda/check out"));
    assert!(is_hidden_property("taskDefinition.Environment.DB"));
    assert!(!is_hidden_property("instanceType"));
    assert_eq!(quota_service_codes("autoscaling"), vec!["ec2"]);
    assert_eq!(quota_service_codes("ecs"), vec!["ecs", "fargate"]);
    assert_eq!(quota_service_codes("dynamodb"), vec!["dynamodb"]);
    assert_eq!(
        last_segment("arn:aws:ecs:us-east-1:1:task-definition/web:42"),
        "web:42"
    );
    assert_eq!(
        aws_host("sqs", "cn-north-1"),
        "sqs.cn-north-1.amazonaws.com.cn"
    );
    assert_eq!(read_number(Some(&json!("42.5"))), Some(42.5));
    assert_eq!(read_number(Some(&json!(""))), None);
    assert!(read_aws_timestamp(Some(&json!(1_700_000_000))).is_finite());
    assert!(read_aws_timestamp(Some(&json!("2026-11-16T00:00:00Z"))).is_finite());
    assert!(read_aws_timestamp(None).is_nan());
    assert!(parse_json_text(Some(&json!("not-json")), 100).is_empty());
    assert!(parse_json_text(Some(&json!("{\"a\":1}")), 2).is_empty());
}

#[test]
fn a_not_found_answer_is_said_with_its_code() {
    let recognise = not_found_in("ECS cluster prod in us-east-1".to_string());
    let gone = CloudError {
        message: "x".to_string(),
        kind: FailureKind::Other,
        status: Some(400),
        body: r#"{"__type":"ClusterNotFoundException","message":"Cluster not found."}"#.to_string(),
    };
    assert_eq!(
        recognise(&gone).as_deref(),
        Some("AWS has no ECS cluster prod in us-east-1 (ClusterNotFoundException): it may have been deleted or renamed since OneUptime listed it.")
    );
    let throttled = CloudError {
        body: r#"{"__type":"ThrottlingException"}"#.to_string(),
        ..gone
    };
    assert_eq!(recognise(&throttled), None);
}

#[test]
fn the_newest_events_are_kept_once_each_newest_first() {
    let event = |time_ms: f64, id: &str, message: &str| AwsLogEvent {
        time_ms,
        group: "g".to_string(),
        stream: "s".to_string(),
        message: message.to_string(),
        id: id.to_string(),
    };
    let kept = AwsLiveRead::newest(
        vec![
            event(1.0, "a", "one"),
            event(3.0, "c", "three"),
            event(3.0, "c", "three again"),
            event(2.0, "", "two"),
            event(2.0, "", "two"),
        ],
        3,
    );
    let said: Vec<&str> = kept.iter().map(|event| event.message.as_str()).collect();
    assert_eq!(said, vec!["three", "two", "one"]);
    let weights = json!({"10": 0.1, "2": 0.25, "x": 0.5});
    let empty = Map::new();
    let keys: Vec<&str> = js_keys(weights.as_object().unwrap_or(&empty))
        .into_iter()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, vec!["2", "10", "x"]);
}

#[tokio::test]
async fn aws_live_reads_cover_all_describes_events_health_quotas_and_logs(
) -> Result<(), Box<dyn std::error::Error>> {
    let log_calls = Arc::new(AtomicUsize::new(0));
    let log_calls_srv = Arc::clone(&log_calls);

    let app = Router::new()
        .route(
            "/aws/{service}/{region}/{*rest}",
            any(
                move |Path((service, _region, rest)): Path<(String, String, String)>,
                      headers: HeaderMap,
                      body: Bytes| {
                    let log_calls_srv = Arc::clone(&log_calls_srv);
                    async move {
                        let target = headers
                            .get("x-amz-target")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        let body_str = String::from_utf8_lossy(&body).to_string();
                        handle_aws_stub(&service, &rest, target, &body_str, &log_calls_srv)
                    }
                },
            ),
        )
        .route(
            "/aws/{service}/{region}/",
            any(
                move |Path((service, _region)): Path<(String, String)>,
                      headers: HeaderMap,
                      body: Bytes| {
                    let log_calls_srv = Arc::clone(&log_calls);
                    async move {
                        let target = headers
                            .get("x-amz-target")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        let body_str = String::from_utf8_lossy(&body).to_string();
                        handle_aws_stub(&service, "", target, &body_str, &log_calls_srv)
                    }
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let keys = AwsKeys {
        access_key_id: "AKIAEXAMPLE123456789".to_string(),
        secret_access_key: "secret-example-value".to_string(),
        session_token: Some("tok-123".to_string()),
    };
    let clouds = Clouds::local(&format!("http://{addr}"), keys.clone())?;
    let at = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
    let budget = || ReadBudget::new(50, Duration::from_secs(20));
    let ok = |r: Result<String, LiveReadFailure>| r.map_err(|e| format!("{e:?}"));

    // 1. Describe ECS service
    let ecs_arn = "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout";
    let ecs_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {ecs_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(ecs_out.contains("ECS service"), "{ecs_out}");
    assert!(
        ecs_out.contains("deployment circuit breaker: on, rolls back"),
        "{ecs_out}"
    );
    assert!(ecs_out.contains("failed tasks 2"), "{ecs_out}");

    // 2. Describe EC2 instance (with status checks + scheduled events)
    let ec2_arn = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc123456789def0";
    let ec2_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {ec2_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(ec2_out.contains("EC2 instance"), "{ec2_out}");
    assert!(ec2_out.contains("attached EBS"), "{ec2_out}");
    assert!(ec2_out.contains("instance-reboot"), "{ec2_out}");

    // 3. Describe RDS instance
    let rds_arn = "arn:aws:rds:us-east-1:123456789012:db:orders-db";
    let rds_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {rds_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(rds_out.contains("RDS instance"), "{rds_out}");
    assert!(rds_out.contains("grows to 500 GiB"), "{rds_out}");
    assert!(rds_out.contains("not normal"), "{rds_out}");

    // 4. Describe Aurora cluster
    let cluster_arn = "arn:aws:rds:us-east-1:123456789012:cluster:orders-aurora";
    let cluster_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {cluster_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(cluster_out.contains("Aurora cluster"), "{cluster_out}");
    assert!(
        cluster_out.contains("Serverless v2 capacity: 0.5 to 16 ACUs"),
        "{cluster_out}"
    );
    assert!(cluster_out.contains("promotion tier 1"), "{cluster_out}");

    // 5. Describe Auto Scaling group
    let asg_arn = "arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee:autoScalingGroupName/web-asg";
    let asg_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {asg_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(asg_out.contains("Auto Scaling group"), "{asg_out}");
    assert!(asg_out.contains("protected from scale-in"), "{asg_out}");
    assert!(asg_out.contains("Launch"), "{asg_out}");

    // 6. Describe Lambda function & alias & version ARN
    let lambda_fn_arn = "arn:aws:lambda:us-east-1:123456789012:function:pay-worker";
    let lambda_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {lambda_fn_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(lambda_out.contains("Lambda function"), "{lambda_out}");
    assert!(
        lambda_out.contains("reserved concurrency: 50"),
        "{lambda_out}"
    );

    let lambda_alias_arn = "arn:aws:lambda:us-east-1:123456789012:function:pay-worker:live";
    let alias_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {lambda_alias_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(alias_out.contains("Lambda alias"), "{alias_out}");
    assert!(
        alias_out.contains("alias also routes: 10% to version 7"),
        "{alias_out}"
    );

    let lambda_ver_arn = "arn:aws:lambda:us-east-1:123456789012:function:pay-worker:7";
    let ver_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {lambda_ver_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(ver_out.contains("Lambda function"), "{ver_out}");

    // 7. Describe SQS queue
    let sqs_arn = "arn:aws:sqs:us-east-1:123456789012:jobs.fifo";
    let sqs_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {sqs_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(sqs_out.contains("SQS queue"), "{sqs_out}");
    assert!(sqs_out.contains("content-based deduplication"), "{sqs_out}");
    assert!(sqs_out.contains("after 5 receives"), "{sqs_out}");
    assert!(sqs_out.contains("a KMS key"), "{sqs_out}");

    // 8. Describe ELB Target Group & Load Balancer
    let tg_arn =
        "arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/api-tg/1234567890abcdef";
    let tg_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {tg_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(tg_out.contains("target group"), "{tg_out}");
    assert!(tg_out.contains("expects 200-299"), "{tg_out}");

    let lb_arn = "arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/app/api-lb/1234567890abcdef";
    let lb_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {lb_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(lb_out.contains("load balancer"), "{lb_out}");
    assert!(lb_out.contains("us-east-1a (subnet-1)"), "{lb_out}");

    // 9. Describe stored copy fallback (and refusal when no inventory)
    let bucket_arn = "arn:aws:s3:::acme-prod-bucket";
    let mut props = Map::new();
    props.insert("versioning".to_string(), json!("Enabled"));
    props.insert("environment.SECRET_KEY".to_string(), json!("do-not-show"));
    let mut tags = Map::new();
    tags.insert("team".to_string(), json!("platform"));
    let stored_out = ok(read(
        &clouds,
        &keys,
        &aws_target(
            &format!("cloud describe {bucket_arn}"),
            Some(InventoryRow {
                name: "acme-prod-bucket".to_string(),
                resource_type: "AWS::S3::Bucket".to_string(),
                region: "us-east-1".to_string(),
                properties: props,
                tags,
                inventoried_at: Some(at),
            }),
        )?,
        &budget(),
        at,
    )
    .await)?;
    assert!(stored_out.contains("NOT LIVE"), "{stored_out}");
    assert!(stored_out.contains("versioning"), "{stored_out}");
    assert!(!stored_out.contains("do-not-show"), "{stored_out}");
    let no_inv = read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud describe {bucket_arn}"), None)?,
        &budget(),
        at,
    )
    .await;
    assert!(matches!(no_inv, Err(LiveReadFailure::Refused(_))));

    // 10. recent-events: ECS, RDS, ASG, and CloudTrail fallback
    let ecs_ev = ok(read(
        &clouds,
        &keys,
        &aws_target(
            &format!("cloud recent-events {ecs_arn} --hours 6 --limit 10"),
            None,
        )?,
        &budget(),
        at,
    )
    .await)?;
    assert!(ecs_ev.contains("ECS DescribeServices"), "{ecs_ev}");
    assert!(ecs_ev.contains("steady state"), "{ecs_ev}");

    let rds_ev = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud recent-events {rds_arn} --hours 6"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(rds_ev.contains("RDS DescribeEvents"), "{rds_ev}");
    assert!(rds_ev.contains("Automated backup finished"), "{rds_ev}");

    let asg_ev = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud recent-events {asg_arn} --hours 6"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(asg_ev.contains("DescribeScalingActivities"), "{asg_ev}");
    assert!(asg_ev.contains("Launching a new EC2 instance"), "{asg_ev}");

    let trail_ev = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud recent-events {ec2_arn} --hours 6"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(trail_ev.contains("CloudTrail LookupEvents"), "{trail_ev}");
    assert!(
        trail_ev.contains("ec2:StopInstances by alice, failed: DryRunOperation"),
        "{trail_ev}"
    );
    assert!(!trail_ev.contains("DescribeInstances"), "{trail_ev}");

    // 11. target-health: target group & load balancer
    let tg_health = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud target-health {tg_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(
        tg_health.contains("2 targets: healthy 1, unhealthy 1"),
        "{tg_health}"
    );

    let lb_health = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud target-health {lb_arn}"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(lb_health.contains("target group api-tg"), "{lb_health}");

    // 12. quota-usage: ECS (covers ecs + fargate + CloudWatch GetMetricData + unreported quota)
    let quota_out = ok(read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud quota-usage {ecs_arn} --limit 10"), None)?,
        &budget(),
        at,
    )
    .await)?;
    assert!(
        quota_out.contains("CloudWatch GetMetricData"),
        "{quota_out}"
    );
    assert!(quota_out.contains("Fargate On-Demand vCPU"), "{quota_out}");
    assert!(quota_out.contains("usage not reported"), "{quota_out}");

    // 13. read-logs: Lambda, ECS, RDS, log group ARN (with multi-page window narrowing & filter)
    let lambda_logs = ok(read(
        &clouds,
        &keys,
        &aws_target(
            &format!("cloud read-logs {lambda_fn_arn} --minutes 15 --limit 5 --filter timeout"),
            None,
        )?,
        &budget(),
        at,
    )
    .await)?;
    assert!(
        lambda_logs.contains("CloudWatch Logs FilterLogEvents"),
        "{lambda_logs}"
    );
    assert!(
        lambda_logs.contains("containing \"timeout\""),
        "{lambda_logs}"
    );
    assert!(
        lambda_logs.contains("payment gateway timeout"),
        "{lambda_logs}"
    );

    let ecs_logs = ok(read(
        &clouds,
        &keys,
        &aws_target(
            &format!("cloud read-logs {ecs_arn} --minutes 10 --limit 5"),
            None,
        )?,
        &budget(),
        at,
    )
    .await)?;
    assert!(ecs_logs.contains("/ecs/checkout"), "{ecs_logs}");

    let rds_logs = ok(read(
        &clouds,
        &keys,
        &aws_target(
            &format!("cloud read-logs {rds_arn} --minutes 10 --limit 5"),
            None,
        )?,
        &budget(),
        at,
    )
    .await)?;
    assert!(
        rds_logs.contains("/aws/rds/instance/orders-db/error"),
        "{rds_logs}"
    );

    let lg_arn = "arn:aws:logs:us-east-1:123456789012:log-group:/app/custom-svc";
    let lg_logs = ok(read(
        &clouds,
        &keys,
        &aws_target(
            &format!("cloud read-logs {lg_arn} --minutes 5 --limit 5"),
            None,
        )?,
        &budget(),
        at,
    )
    .await)?;
    assert!(lg_logs.contains("/app/custom-svc"), "{lg_logs}");

    // Refused read-logs on unsupported kind (EC2 instance)
    let ec2_logs = read(
        &clouds,
        &keys,
        &aws_target(&format!("cloud read-logs {ec2_arn}"), None)?,
        &budget(),
        at,
    )
    .await;
    assert!(matches!(ec2_logs, Err(LiveReadFailure::Refused(_))));

    // NotFound handling (missing ECS service)
    let missing_ecs = read(
        &clouds,
        &keys,
        &aws_target(
            "cloud describe arn:aws:ecs:us-east-1:123456789012:service/prod/missing",
            None,
        )?,
        &budget(),
        at,
    )
    .await;
    assert!(matches!(missing_ecs, Err(LiveReadFailure::NotFound(_))));

    Ok(())
}

fn handle_aws_stub(
    service: &str,
    rest: &str,
    target: &str,
    body: &str,
    log_calls: &AtomicUsize,
) -> (StatusCode, String) {
    match service {
        "ecs" if target.ends_with("DescribeServices") => {
            if body.contains("\"missing\"") {
                return (
                    StatusCode::OK,
                    json!({"services": [], "failures": [{"arn": "missing", "reason": "MISSING"}]}).to_string(),
                );
            }
            (
                StatusCode::OK,
                json!({
                    "services": [{
                        "serviceName": "checkout",
                        "status": "ACTIVE",
                        "desiredCount": 4,
                        "runningCount": 3,
                        "pendingCount": 1,
                        "taskDefinition": "arn:aws:ecs:us-east-1:123456789012:task-definition/checkout:42",
                        "capacityProviderStrategy": [{"capacityProvider": "FARGATE", "weight": 1}],
                        "platformVersion": "1.4.0",
                        "schedulingStrategy": "REPLICA",
                        "healthCheckGracePeriodSeconds": 60,
                        "deploymentConfiguration": {
                            "deploymentCircuitBreaker": {"enable": true, "rollback": true}
                        },
                        "loadBalancers": [{
                            "targetGroupArn": "arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/api-tg/1234567890abcdef",
                            "containerName": "web",
                            "containerPort": 8080
                        }],
                        "deployments": [{
                            "id": "ecs-svc/1",
                            "status": "PRIMARY",
                            "taskDefinition": "arn:aws:ecs:us-east-1:123456789012:task-definition/checkout:42",
                            "desiredCount": 4,
                            "runningCount": 3,
                            "pendingCount": 1,
                            "failedTasks": 2,
                            "rolloutState": "IN_PROGRESS",
                            "rolloutStateReason": "ECS deployment in progress",
                            "createdAt": 1794828000,
                            "updatedAt": 1794830000
                        }],
                        "events": [{
                            "createdAt": 1794830100,
                            "message": "(service checkout) has reached a steady state."
                        }]
                    }]
                })
                .to_string(),
            )
        }
        "ecs" if target.ends_with("DescribeTaskDefinition") => (
            StatusCode::OK,
            json!({
                "taskDefinition": {
                    "containerDefinitions": [{
                        "name": "web",
                        "logConfiguration": {
                            "logDriver": "awslogs",
                            "options": {
                                "awslogs-group": "/ecs/checkout",
                                "awslogs-region": "us-east-1"
                            }
                        }
                    }]
                }
            })
            .to_string(),
        ),
        "ec2" if body.contains("Action=DescribeInstances") => (
            StatusCode::OK,
            r#"<DescribeInstancesResponse><reservationSet><item><instancesSet><item>
                <instanceId>i-0abc123456789def0</instanceId>
                <instanceState><name>running</name></instanceState>
                <stateReason><message>Server.Ok</message></stateReason>
                <reason>User initiated</reason>
                <instanceType>m6i.large</instanceType>
                <placement><availabilityZone>us-east-1a</availabilityZone></placement>
                <launchTime>2026-11-15T10:00:00Z</launchTime>
                <instanceLifecycle>spot</instanceLifecycle>
                <privateIpAddress>10.0.1.5</privateIpAddress>
                <ipAddress>54.1.2.3</ipAddress>
                <imageId>ami-12345</imageId>
                <platformDetails>Linux/UNIX</platformDetails>
                <architecture>x86_64</architecture>
                <vpcId>vpc-1</vpcId>
                <subnetId>subnet-1</subnetId>
                <monitoring><state>enabled</state></monitoring>
                <tagSet><item><key>Name</key><value>web-01</value></item></tagSet>
            </item></instancesSet></item></reservationSet></DescribeInstancesResponse>"#
                .to_string(),
        ),
        "ec2" if body.contains("Action=DescribeInstanceStatus") => (
            StatusCode::OK,
            r#"<DescribeInstanceStatusResponse><instanceStatusSet><item>
                <instanceId>i-0abc123456789def0</instanceId>
                <systemStatus><status>ok</status><details><item><name>reachability</name><status>passed</status></item></details></systemStatus>
                <instanceStatus><status>impaired</status><details><item><name>reachability</name><status>failed</status><impairedSince>2026-11-16T11:30:00Z</impairedSince></item></details></instanceStatus>
                <attachedEbsStatus><status>ok</status></attachedEbsStatus>
                <eventsSet><item><code>instance-reboot</code><description>Scheduled reboot</description><notBefore>2026-11-20T00:00:00Z</notBefore></item></eventsSet>
            </item></instanceStatusSet></DescribeInstanceStatusResponse>"#
                .to_string(),
        ),
        "rds" if body.contains("Action=DescribeDBInstances") => (
            StatusCode::OK,
            r#"<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance>
                <DBInstanceIdentifier>orders-db</DBInstanceIdentifier>
                <DBInstanceStatus>available</DBInstanceStatus>
                <DBInstanceClass>db.r6g.large</DBInstanceClass>
                <Engine>postgres</Engine><EngineVersion>16.4</EngineVersion>
                <MultiAZ>true</MultiAZ>
                <AvailabilityZone>us-east-1a</AvailabilityZone>
                <SecondaryAvailabilityZone>us-east-1b</SecondaryAvailabilityZone>
                <Endpoint><Address>orders.rds.internal</Address><Port>5432</Port></Endpoint>
                <AllocatedStorage>100</AllocatedStorage><StorageType>gp3</StorageType><Iops>3000</Iops><MaxAllocatedStorage>500</MaxAllocatedStorage>
                <ReadReplicaDBInstanceIdentifiers><ReadReplicaDBInstanceIdentifier>orders-ro-1</ReadReplicaDBInstanceIdentifier></ReadReplicaDBInstanceIdentifiers>
                <StatusInfos><DBInstanceStatusInfo><StatusType>read replication</StatusType><Normal>false</Normal><Status>error</Status><Message>Lagging</Message></DBInstanceStatusInfo></StatusInfos>
                <PendingModifiedValues><DBInstanceClass>db.r6g.xlarge</DBInstanceClass></PendingModifiedValues>
                <InstanceCreateTime>2026-01-01T00:00:00Z</InstanceCreateTime>
                <LatestRestorableTime>2026-11-16T11:55:00Z</LatestRestorableTime>
                <PreferredMaintenanceWindow>sun:03:00-sun:04:00</PreferredMaintenanceWindow>
                <DeletionProtection>true</DeletionProtection>
            </DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>"#
                .to_string(),
        ),
        "rds" if body.contains("Action=DescribeDBClusters") => (
            StatusCode::OK,
            r#"<DescribeDBClustersResponse><DescribeDBClustersResult><DBClusters><DBCluster>
                <DBClusterIdentifier>orders-aurora</DBClusterIdentifier>
                <Status>available</Status>
                <Engine>aurora-postgresql</Engine><EngineVersion>16.4</EngineVersion><EngineMode>provisioned</EngineMode>
                <MultiAZ>true</MultiAZ>
                <Endpoint>orders-w.cluster.internal</Endpoint><ReaderEndpoint>orders-r.cluster.internal</ReaderEndpoint><Port>5432</Port>
                <DBClusterMembers><DBClusterMember><DBInstanceIdentifier>orders-1</DBInstanceIdentifier><IsClusterWriter>true</IsClusterWriter><PromotionTier>1</PromotionTier></DBClusterMember></DBClusterMembers>
                <ServerlessV2ScalingConfiguration><MinCapacity>0.5</MinCapacity><MaxCapacity>16</MaxCapacity></ServerlessV2ScalingConfiguration>
                <AvailabilityZones><AvailabilityZone>us-east-1a</AvailabilityZone></AvailabilityZones>
                <PendingModifiedValues><EngineVersion>16.5</EngineVersion></PendingModifiedValues>
                <ClusterCreateTime>2026-01-01T00:00:00Z</ClusterCreateTime>
                <LatestRestorableTime>2026-11-16T11:50:00Z</LatestRestorableTime>
            </DBCluster></DBClusters></DescribeDBClustersResult></DescribeDBClustersResponse>"#
                .to_string(),
        ),
        "rds" if body.contains("Action=DescribeEvents") => (
            StatusCode::OK,
            r#"<DescribeEventsResponse><DescribeEventsResult><Events><Event>
                <Date>2026-11-16T11:00:00Z</Date>
                <EventCategories><EventCategory>backup</EventCategory></EventCategories>
                <Message>Automated backup finished</Message>
            </Event></Events></DescribeEventsResult></DescribeEventsResponse>"#
                .to_string(),
        ),
        "autoscaling" if body.contains("Action=DescribeAutoScalingGroups") => (
            StatusCode::OK,
            r#"<DescribeAutoScalingGroupsResponse><DescribeAutoScalingGroupsResult><AutoScalingGroups><member>
                <AutoScalingGroupName>web-asg</AutoScalingGroupName>
                <DesiredCapacity>2</DesiredCapacity><MinSize>1</MinSize><MaxSize>6</MaxSize>
                <HealthCheckType>ELB</HealthCheckType><HealthCheckGracePeriod>300</HealthCheckGracePeriod>
                <LaunchTemplate><LaunchTemplateName>web-lt</LaunchTemplateName><Version>$Latest</Version></LaunchTemplate>
                <AvailabilityZones><member>us-east-1a</member></AvailabilityZones>
                <TargetGroupARNs><member>arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/api-tg/1234567890abcdef</member></TargetGroupARNs>
                <Instances><member><InstanceId>i-1</InstanceId><AvailabilityZone>us-east-1a</AvailabilityZone><LifecycleState>InService</LifecycleState><HealthStatus>Healthy</HealthStatus><ProtectedFromScaleIn>true</ProtectedFromScaleIn></member></Instances>
                <SuspendedProcesses><member><ProcessName>Launch</ProcessName><SuspensionReason>Maintenance</SuspensionReason></member></SuspendedProcesses>
                <CreatedTime>2026-01-01T00:00:00Z</CreatedTime>
            </member></AutoScalingGroups></DescribeAutoScalingGroupsResult></DescribeAutoScalingGroupsResponse>"#
                .to_string(),
        ),
        "autoscaling" if body.contains("Action=DescribeScalingActivities") => (
            StatusCode::OK,
            r#"<DescribeScalingActivitiesResponse><DescribeScalingActivitiesResult><Activities><member>
                <StartTime>2026-11-16T11:15:00Z</StartTime>
                <StatusCode>Successful</StatusCode>
                <Description>Launching a new EC2 instance: i-2</Description>
                <StatusMessage>Done</StatusMessage>
                <Cause>Capacity increased</Cause>
            </member></Activities></DescribeScalingActivitiesResult></DescribeScalingActivitiesResponse>"#
                .to_string(),
        ),
        "lambda" if rest.contains("/aliases/") => (
            StatusCode::OK,
            json!({
                "FunctionVersion": "6",
                "Description": "Production canary",
                "RoutingConfig": {"AdditionalVersionWeights": {"7": 0.1}}
            })
            .to_string(),
        ),
        "lambda" if rest.contains("/concurrency") => (
            StatusCode::OK,
            json!({"ReservedConcurrentExecutions": 50}).to_string(),
        ),
        "lambda" => (
            StatusCode::OK,
            json!({
                "State": "Active",
                "StateReason": "Ready",
                "StateReasonCode": "Idle",
                "LastUpdateStatus": "Successful",
                "LastUpdateStatusReason": "Deployed",
                "Runtime": "nodejs20.x",
                "Handler": "index.handler",
                "Version": "7",
                "LastModified": "2026-11-16T10:00:00.000+0000",
                "MemorySize": 512,
                "Timeout": 30,
                "EphemeralStorage": {"Size": 1024},
                "Architectures": ["arm64"],
                "CodeSize": 4096,
                "Layers": [{"Arn": "arn:aws:lambda:us-east-1:123456789012:layer:base:1"}],
                "LoggingConfig": {"LogGroup": "/aws/lambda/pay-worker", "LogFormat": "JSON"},
                "VpcConfig": {"VpcId": "vpc-1", "SubnetIds": ["subnet-1", "subnet-2"]},
                "DeadLetterConfig": {"TargetArn": "arn:aws:sqs:us-east-1:123456789012:dlq"},
                "TracingConfig": {"Mode": "Active"}
            })
            .to_string(),
        ),
        "sqs" => (
            StatusCode::OK,
            json!({
                "Attributes": {
                    "ApproximateNumberOfMessages": "12",
                    "ApproximateNumberOfMessagesNotVisible": "3",
                    "ApproximateNumberOfMessagesDelayed": "1",
                    "VisibilityTimeout": "60",
                    "MessageRetentionPeriod": "345600",
                    "DelaySeconds": "0",
                    "ReceiveMessageWaitTimeSeconds": "20",
                    "MaximumMessageSize": "262144",
                    "FifoQueue": "true",
                    "ContentBasedDeduplication": "true",
                    "RedrivePolicy": "{\"deadLetterTargetArn\":\"arn:aws:sqs:us-east-1:123456789012:jobs-dlq.fifo\",\"maxReceiveCount\":5}",
                    "RedriveAllowPolicy": "{\"redrivePermission\":\"byQueue\",\"sourceQueueArns\":[\"arn:aws:sqs:us-east-1:123456789012:upstream\"]}",
                    "KmsMasterKeyId": "alias/aws/sqs",
                    "CreatedTimestamp": "1700000000",
                    "LastModifiedTimestamp": "1794830000"
                }
            })
            .to_string(),
        ),
        "elasticloadbalancing" if body.contains("Action=DescribeTargetGroups") => (
            StatusCode::OK,
            r#"<DescribeTargetGroupsResponse><DescribeTargetGroupsResult><TargetGroups><member>
                <TargetGroupArn>arn:aws:elasticloadbalancing:us-east-1:123456789012:targetgroup/api-tg/1234567890abcdef</TargetGroupArn>
                <TargetGroupName>api-tg</TargetGroupName>
                <Protocol>HTTP</Protocol><Port>8080</Port><ProtocolVersion>HTTP1</ProtocolVersion>
                <TargetType>ip</TargetType><VpcId>vpc-1</VpcId>
                <HealthCheckEnabled>true</HealthCheckEnabled>
                <HealthCheckProtocol>HTTP</HealthCheckProtocol><HealthCheckPort>traffic-port</HealthCheckPort>
                <HealthCheckPath>/healthz</HealthCheckPath>
                <HealthCheckIntervalSeconds>15</HealthCheckIntervalSeconds>
                <HealthCheckTimeoutSeconds>5</HealthCheckTimeoutSeconds>
                <HealthyThresholdCount>2</HealthyThresholdCount><UnhealthyThresholdCount>3</UnhealthyThresholdCount>
                <Matcher><HttpCode>200-299</HttpCode></Matcher>
                <LoadBalancerArns><member>arn:aws:elasticloadbalancing:us-east-1:123456789012:loadbalancer/app/api-lb/1234567890abcdef</member></LoadBalancerArns>
            </member></TargetGroups></DescribeTargetGroupsResult></DescribeTargetGroupsResponse>"#
                .to_string(),
        ),
        "elasticloadbalancing" if body.contains("Action=DescribeLoadBalancers") => (
            StatusCode::OK,
            r#"<DescribeLoadBalancersResponse><DescribeLoadBalancersResult><LoadBalancers><member>
                <LoadBalancerName>api-lb</LoadBalancerName>
                <Type>application</Type><Scheme>internet-facing</Scheme>
                <State><Code>active</Code><Reason>Healthy</Reason></State>
                <DNSName>api-lb-123.us-east-1.elb.amazonaws.com</DNSName>
                <VpcId>vpc-1</VpcId><IpAddressType>ipv4</IpAddressType>
                <AvailabilityZones><member><ZoneName>us-east-1a</ZoneName><SubnetId>subnet-1</SubnetId></member></AvailabilityZones>
                <CreatedTime>2026-01-01T00:00:00Z</CreatedTime>
            </member></LoadBalancers></DescribeLoadBalancersResult></DescribeLoadBalancersResponse>"#
                .to_string(),
        ),
        "elasticloadbalancing" if body.contains("Action=DescribeTargetHealth") => (
            StatusCode::OK,
            r#"<DescribeTargetHealthResponse><DescribeTargetHealthResult><TargetHealthDescriptions>
                <member><Target><Id>10.0.1.10</Id><Port>8080</Port><AvailabilityZone>us-east-1a</AvailabilityZone></Target><TargetHealth><State>healthy</State></TargetHealth></member>
                <member><Target><Id>10.0.1.11</Id><Port>8080</Port><AvailabilityZone>us-east-1b</AvailabilityZone></Target><TargetHealth><State>unhealthy</State><Reason>Target.FailedHealthChecks</Reason><Description>503 returned</Description></TargetHealth></member>
            </TargetHealthDescriptions></DescribeTargetHealthResult></DescribeTargetHealthResponse>"#
                .to_string(),
        ),
        "cloudtrail" => (
            StatusCode::OK,
            json!({
                "Events": [
                    {
                        "EventId": "ev-1",
                        "EventName": "StopInstances",
                        "EventSource": "ec2.amazonaws.com",
                        "EventTime": 1794830000,
                        "Username": "alice",
                        "CloudTrailEvent": "{\"readOnly\":false,\"errorCode\":\"DryRunOperation\"}"
                    },
                    {
                        "EventId": "ev-2",
                        "EventName": "DescribeInstances",
                        "EventSource": "ec2.amazonaws.com",
                        "EventTime": 1794829000,
                        "Username": "bob",
                        "CloudTrailEvent": "{\"readOnly\":true}"
                    }
                ]
            })
            .to_string(),
        ),
        "servicequotas" => {
            if body.contains("\"fargate\"") {
                (
                    StatusCode::OK,
                    json!({
                        "Quotas": [{
                            "ServiceCode": "fargate",
                            "QuotaCode": "L-3032A538",
                            "QuotaName": "Fargate On-Demand vCPU resource count",
                            "Value": 100.0,
                            "Unit": "None",
                            "UsageMetric": {
                                "MetricNamespace": "AWS/Usage",
                                "MetricName": "ResourceCount",
                                "MetricDimensions": {"Class": "None", "Resource": "vCPU", "Service": "Fargate", "Type": "Resource"}
                            }
                        }]
                    })
                    .to_string(),
                )
            } else {
                (
                    StatusCode::OK,
                    json!({
                        "Quotas": [{
                            "ServiceCode": "ecs",
                            "QuotaCode": "L-9EF96962",
                            "QuotaName": "Services per cluster",
                            "Value": 5000.0,
                            "Unit": "Count"
                        }]
                    })
                    .to_string(),
                )
            }
        }
        "monitoring" => (
            StatusCode::OK,
            r#"<GetMetricDataResponse><GetMetricDataResult><MetricDataResults><member>
                <Id>q1</Id><Values><member>42.0</member></Values><StatusCode>Complete</StatusCode>
            </member></MetricDataResults></GetMetricDataResult></GetMetricDataResponse>"#
                .to_string(),
        ),
        "logs" if target.ends_with("DescribeLogGroups") => (
            StatusCode::OK,
            json!({
                "logGroups": [
                    {"logGroupName": "/aws/rds/instance/orders-db/error"},
                    {"logGroupName": "/aws/rds/instance/orders-db/upgrade"}
                ]
            })
            .to_string(),
        ),
        "logs" if target.ends_with("FilterLogEvents") => {
            let n = log_calls.fetch_add(1, AtomicOrdering::SeqCst);
            if n == 0 {
                // First call returns nextToken to exercise read_newest_pages density window narrowing
                (
                    StatusCode::OK,
                    json!({
                        "events": [{
                            "timestamp": 1794830000000i64,
                            "logStreamName": "2026/11/16/[$LATEST]abc",
                            "message": "early payment gateway timeout",
                            "eventId": "lg-1"
                        }],
                        "nextToken": "more-1"
                    })
                    .to_string(),
                )
            } else {
                (
                    StatusCode::OK,
                    json!({
                        "events": [{
                            "timestamp": 1794830350000i64,
                            "logStreamName": "2026/11/16/[$LATEST]abc",
                            "message": "newest payment gateway timeout",
                            "eventId": format!("lg-new-{n}")
                        }]
                    })
                    .to_string(),
                )
            }
        }
        _ => (StatusCode::BAD_REQUEST, format!("unexpected {service}/{rest}/{target}")),
    }
}
