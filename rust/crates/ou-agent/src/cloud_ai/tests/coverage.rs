//! Comprehensive mock-transport and local-HTTP coverage tests for AWS, GCP, and Azure
//! cloud change executors, credential providers, error formatting, and `cloud_transport`.

use super::super::aws::{
    assume_aws_write_role, aws_json, aws_query, aws_rest, describe_credential_source, AwsCaller,
    AwsCredentials, AwsEndpoint, AwsQuery, AwsRest,
};
use super::super::aws_change::{
    parse_sqs_queue_url, parse_task_definition_arn, read_aws_tag_list, read_aws_xml_tags,
};
use super::super::azure::{arm_request, own_token as azure_own_token, ArmClient, ArmRequest};
use super::super::gcp::{
    can_act_as_service_account, generate_gcp_write_token, own_token as gcp_own_token,
    project_id as gcp_project_id, project_number as gcp_project_number, region as gcp_region,
    service_account_email as gcp_sa_email,
};
use super::super::gcp_change::short_revision_name;
use super::super::http::{
    cloud_transport, is_platform_host, read_integer, CloudHttpMethod, CloudHttpRequest,
    CloudHttpResponse, CloudTransport, CloudTransportError, CloudTransportFailureKind,
    CloudTransportFuture,
};
use super::super::posture::{probe_posture, probe_posture_with};
use super::super::run::{
    bounds_of, send_within, tokio_sleep, CloudApiError, CloudCommandRun, CloudError, CloudRuntime,
    CloudSend,
};
use super::super::settings::parse_cloud_agent_settings;
use super::super::xml::parse_xml;
use super::super::*;
use crate::resource_ai::{evaluate_resource_argv, GuardedCommand, ResourceAiConfig};
use base64::Engine;
use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{parse_cloud_command, CloudProvider};
use ou_resource_policy::{tokenize_resource_command, AiResourceType, ResourceCommandTier};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const AWS_ACCT: &str = "123456789012";
const AZURE_SUB: &str = "00000000-0000-4000-8000-000000000001";
const GCP_PROJ: &str = "prod-project";

const STS_OK: &str = "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:sts::123456789012:assumed-role/Agent/t</Arn><UserId>AROA:t</UserId><Account>123456789012</Account></GetCallerIdentityResult></GetCallerIdentityResponse>";
const STS_ASSUME_OK: &str = "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAW</AccessKeyId><SecretAccessKey>sec</SecretAccessKey><SessionToken>tok</SessionToken><Expiration>2015-08-30T12:51:00Z</Expiration></Credentials><AssumedRoleUser><Arn>arn:aws:sts::123456789012:assumed-role/Write/sess</Arn></AssumedRoleUser></AssumeRoleResult></AssumeRoleResponse>";
const STS_ASSUME_OTHER_ACCT: &str = "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAW</AccessKeyId><SecretAccessKey>sec</SecretAccessKey><SessionToken>tok</SessionToken><Expiration>2015-08-30T12:51:00Z</Expiration></Credentials><AssumedRoleUser><Arn>arn:aws:sts::999999999999:assumed-role/Write/sess</Arn></AssumedRoleUser></AssumeRoleResult></AssumeRoleResponse>";

fn ok(body: &str) -> CloudHttpResponse {
    CloudHttpResponse {
        status: 200,
        headers: BTreeMap::new(),
        body: body.to_string(),
        truncated: false,
    }
}

fn resp(status: u16, body: &str, headers: &[(&str, &str)]) -> CloudHttpResponse {
    CloudHttpResponse {
        status,
        headers: headers
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        body: body.to_string(),
        truncated: false,
    }
}

fn runtime_fn(
    handler: impl Fn(&CloudHttpRequest) -> Result<CloudHttpResponse, CloudTransportError>
        + Send
        + Sync
        + 'static,
) -> (CloudRuntime, Arc<Mutex<Vec<CloudHttpRequest>>>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let sent_ref = Arc::clone(&sent);
    let handler = Arc::new(handler);
    let transport: CloudTransport =
        Arc::new(move |req: CloudHttpRequest| -> CloudTransportFuture {
            sent_ref.lock().push(req.clone());
            let out = handler(&req);
            Box::pin(async move { out })
        });
    (
        CloudRuntime {
            transport,
            now_ms: Arc::new(|| 1_440_938_160_000),
            sleep: Arc::new(|_| Box::pin(async {})),
            user_agent: "oneuptime-resource-ai-agent/test".to_string(),
            stop: StopRequest::never(),
        },
        sent,
    )
}

fn mk_guarded(rt: AiResourceType, cmd: &str) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(cmd)?;
    let policy = evaluate_resource_argv(rt, &argv);
    Ok(GuardedCommand {
        resource_type: rt,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 30_000,
    })
}

fn mk_cfg(rt: AiResourceType, id: &str, env: &EnvSource) -> ResourceAiConfig {
    let mut cfg = ResourceAiConfig::from_env(env, Some(rt));
    cfg.resource_identifier = id.to_string();
    cfg
}

fn aws_env(extra: &[(&str, &str)]) -> EnvSource {
    let mut pairs: Vec<(&str, &str)> = vec![
        ("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE"),
        ("AWS_SECRET_ACCESS_KEY", "secret-key-example"),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
    ];
    pairs.extend_from_slice(extra);
    EnvSource::from_pairs(pairs)
}

fn azure_env(extra: &[(&str, &str)]) -> EnvSource {
    let mut pairs: Vec<(&str, &str)> = vec![("ONEUPTIME_AI_ALLOW_WRITES", "true")];
    pairs.extend_from_slice(extra);
    EnvSource::from_pairs(pairs)
}

fn gcp_env(extra: &[(&str, &str)]) -> EnvSource {
    let mut pairs: Vec<(&str, &str)> = vec![("ONEUPTIME_AI_ALLOW_WRITES", "true")];
    pairs.extend_from_slice(extra);
    EnvSource::from_pairs(pairs)
}

fn body_str(req: &CloudHttpRequest) -> &str {
    req.body.as_deref().unwrap_or_default()
}

fn gcp_metadata_reply(req: &CloudHttpRequest) -> Option<CloudHttpResponse> {
    if !req.url.contains("/computeMetadata/v1/") {
        return None;
    }
    let google = [("metadata-flavor", "Google")];
    let path = req
        .url
        .rsplit("/computeMetadata/v1/")
        .next()
        .unwrap_or_default();
    let res = match path {
        "instance/service-accounts/default/token" => resp(
            200,
            r#"{"access_token":"ya29.own","expires_in":3599}"#,
            &google,
        ),
        "instance/service-accounts/default/email" => {
            resp(200, "agent@prod-project.iam.gserviceaccount.com", &google)
        }
        "project/project-id" => resp(200, GCP_PROJ, &google),
        "project/numeric-project-id" => resp(200, "123456789012", &google),
        _ => resp(404, "not found", &google),
    };
    Some(res)
}

// =================================================================================================
// AWS change catalog: ECS, ASG, EC2, RDS instance/cluster, Lambda, SQS, App Runner, Beanstalk
// =================================================================================================

#[tokio::test]
async fn aws_ecs_changes_and_refusals() -> TestResult {
    let ecs_arn = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";

    // Helper functions edge cases
    assert_eq!(parse_task_definition_arn(":41"), None);
    assert_eq!(
        parse_task_definition_arn("arn:aws:ecs:us-east-1:1:task-definition/web:41"),
        Some(("web".to_string(), 41))
    );
    assert_eq!(
        parse_sqs_queue_url("https://sqs.us-east-1.amazonaws.com/123456789012/orders.fifo"),
        Some((AWS_ACCT.to_string(), "orders.fifo".to_string()))
    );
    assert_eq!(
        parse_sqs_queue_url("http://sqs.us-east-1.amazonaws.com/123456789012/orders"),
        None
    );
    let tags = read_aws_tag_list(Some(&json!([
        "skip",
        {"Key": "", "Value": "ignored"},
        {"Key": "Env", "Value": "prod"},
        {"key": "team", "value": "ops"}
    ])));
    assert_eq!(tags.get("Env").map(String::as_str), Some("prod"));
    assert_eq!(tags.get("team").map(String::as_str), Some("ops"));
    let xml = parse_xml(
        "<Tags><Tag><Key>k</Key><Value>v</Value></Tag><Tag><key>k2</key><value>v2</value></Tag></Tags>",
    )
    .ok_or("xml")?;
    let xtags = read_aws_xml_tags(Some(&xml));
    assert_eq!(xtags.get("k").map(String::as_str), Some("v"));
    assert_eq!(xtags.get("k2").map(String::as_str), Some("v2"));

    // 1. Restart ECS service with write role + PRIMARY deployment ID
    let env_role = aws_env(&[(
        "ONEUPTIME_AI_AWS_WRITE_ROLE_ARN",
        "arn:aws:iam::123456789012:role/WriteRole",
    )]);
    let (rt, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=AssumeRole") {
            return Ok(ok(STS_ASSUME_OK));
        }
        match req.header("X-Amz-Target").unwrap_or_default() {
            "AmazonEC2ContainerServiceV20141113.DescribeServices" => Ok(ok(
                r#"{"services":[{"serviceName":"web","status":"ACTIVE","desiredCount":2,"runningCount":2,"taskDefinition":"arn:aws:ecs:us-east-1:123456789012:task-definition/web:41","tags":[]}]}"#,
            )),
            "AmazonEC2ContainerServiceV20141113.UpdateService" => Ok(ok(
                r#"{"service":{"deployments":[{"status":"PRIMARY","id":"ecs-svc/12345"}]}}"#,
            )),
            _ => Ok(resp(404, "{}", &[])),
        }
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env_role),
        &env_role,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud restart-service {ecs_arn}"),
        )?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(
        res.stdout.contains("Deployment: ecs-svc/12345."),
        "{}",
        res.stdout
    );

    // 2. Write role in wrong account -> refused
    let (rt_wrong, _) = runtime_fn(|_| Ok(ok(STS_ASSUME_OTHER_ACCT)));
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env_role),
        &env_role,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud restart-service {ecs_arn}"),
        )?,
        rt_wrong,
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("999999999999"));

    // 3. Base creds in wrong account -> refused
    let env = aws_env(&[]);
    let (rt_bad_base, _) = runtime_fn(|_| Ok(ok(&STS_OK.replace(AWS_ACCT, "999999999999"))));
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud restart-service {ecs_arn}"),
        )?,
        rt_bad_base,
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("999999999999"));

    // 4. ECS missing service (with failure reason) & non-ACTIVE status
    for (desc_body, expected) in [
        (
            r#"{"services":[],"failures":[{"reason":"MISSING"}]}"#,
            "MISSING",
        ),
        (
            r#"{"services":[{"serviceName":"web","status":"DRAINING"}]}"#,
            "DRAINING",
        ),
        (
            r#"{"services":[{"serviceName":"web","status":""}]}"#,
            "not active",
        ),
    ] {
        let desc_body = desc_body.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if body_str(req).contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            Ok(ok(&desc_body))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(
                AiResourceType::AwsAccount,
                &format!("cloud restart-service {ecs_arn}"),
            )?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} not in {:?}",
            res.error
        );
    }

    // 5. Scale ECS without Application Auto Scaling target
    let (rt, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        match req.header("X-Amz-Target").unwrap_or_default() {
            "AmazonEC2ContainerServiceV20141113.DescribeServices" => Ok(ok(
                r#"{"services":[{"serviceName":"web","status":"ACTIVE","desiredCount":2,"runningCount":2,"taskDefinition":"arn:aws:ecs:us-east-1:123456789012:task-definition/web:41"}]}"#,
            )),
            "AnyScaleFrontendService.DescribeScalableTargets" => {
                Ok(ok(r#"{"ScalableTargets":[]}"#))
            }
            "AmazonEC2ContainerServiceV20141113.UpdateService" => Ok(ok("{}")),
            _ => Ok(resp(404, "{}", &[])),
        }
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud scale-out {ecs_arn} --count 4"),
        )?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");

    // 6. Roll back ECS service: automatic across 2 pages (filtering web-worker), explicit --to, and refusals
    let page_calls = Arc::new(AtomicUsize::new(0));
    let pc = Arc::clone(&page_calls);
    let (rt, _) = runtime_fn(move |req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        match req.header("X-Amz-Target").unwrap_or_default() {
            "AmazonEC2ContainerServiceV20141113.DescribeServices" => Ok(ok(
                r#"{"services":[{"serviceName":"web","status":"ACTIVE","desiredCount":2,"runningCount":2,"taskDefinition":"arn:aws:ecs:us-east-1:123456789012:task-definition/web:41"}]}"#,
            )),
            "AmazonEC2ContainerServiceV20141113.ListTaskDefinitions" => {
                if body_str(req).contains("nextToken") {
                    Ok(ok(
                        r#"{"taskDefinitionArns":["arn:aws:ecs:us-east-1:123456789012:task-definition/web:39","arn:aws:ecs:us-east-1:123456789012:task-definition/web-worker:40"]}"#,
                    ))
                } else {
                    pc.fetch_add(1, Ordering::SeqCst);
                    Ok(ok(
                        r#"{"taskDefinitionArns":["arn:aws:ecs:us-east-1:123456789012:task-definition/web:41"],"nextToken":"p2"}"#,
                    ))
                }
            }
            "AmazonEC2ContainerServiceV20141113.UpdateService" => Ok(ok(
                r#"{"service":{"deployments":[{"status":"PRIMARY","id":"dep-rb"}]}}"#,
            )),
            _ => Ok(resp(404, "{}", &[])),
        }
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud roll-back-service {ecs_arn}"),
        )?,
        rt.clone(),
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(
        res.stdout.contains("web:41 -> web:39") || res.stdout.contains("web:39"),
        "{}",
        res.stdout
    );
    assert!(res.stdout.contains("Deployment: dep-rb."), "{}", res.stdout);

    // Explicit --to (valid, wrong family, already current, not ACTIVE)
    for (flag, expect_ok, snippet) in [
        ("--to web:39", true, "web:39"),
        ("--to 39", true, "web:39"),
        (
            "--to other:39",
            false,
            "not a revision of the service's own task definition family",
        ),
        ("--to web:41", false, "already runs web:41"),
        ("--to web:12", false, "not an ACTIVE revision"),
    ] {
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(
                AiResourceType::AwsAccount,
                &format!("cloud roll-back-service {ecs_arn} {flag}"),
            )?,
            rt.clone(),
        )
        .await;
        assert_eq!(res.success, expect_ok, "{flag}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(snippet), "{flag}: {hay}");
    }

    // No earlier revision & unreadable taskDefinition
    for (td, revs, expected) in [
        (
            "arn:aws:ecs:us-east-1:123456789012:task-definition/web:41",
            r#"{"taskDefinitionArns":["arn:aws:ecs:us-east-1:123456789012:task-definition/web:41"]}"#,
            "no ACTIVE revision before",
        ),
        ("", "{}", "cannot read (none)"),
    ] {
        let td = td.to_string();
        let revs = revs.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if body_str(req).contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            match req.header("X-Amz-Target").unwrap_or_default() {
                "AmazonEC2ContainerServiceV20141113.DescribeServices" => Ok(ok(&format!(
                    r#"{{"services":[{{"serviceName":"web","status":"ACTIVE","desiredCount":2,"runningCount":2,"taskDefinition":"{td}"}}]}}"#
                ))),
                "AmazonEC2ContainerServiceV20141113.ListTaskDefinitions" => Ok(ok(&revs)),
                _ => Ok(resp(404, "{}", &[])),
            }
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(
                AiResourceType::AwsAccount,
                &format!("cloud roll-back-service {ecs_arn}"),
            )?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(res.error.as_deref().unwrap_or_default().contains(expected));
    }
    Ok(())
}

#[tokio::test]
async fn aws_asg_ec2_rds_and_cluster_changes() -> TestResult {
    let env = aws_env(&[]);
    let asg_arn = "arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:00000000-0000-0000-0000-000000000001:autoScalingGroupName/web-asg";

    // --- Auto Scaling Group: happy path + missing + ARN mismatch + Status deleting + missing sizes ---
    let (rt, _) = runtime_fn(move |req| {
        let b = body_str(req);
        if b.contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        if b.contains("Action=DescribeAutoScalingGroups") {
            return Ok(ok(&format!(
                "<DescribeAutoScalingGroupsResponse><DescribeAutoScalingGroupsResult><AutoScalingGroups><member><AutoScalingGroupName>web-asg</AutoScalingGroupName><AutoScalingGroupARN>{asg_arn}</AutoScalingGroupARN><DesiredCapacity>2</DesiredCapacity><MinSize>1</MinSize><MaxSize>6</MaxSize><Tags><member><Key>env</Key><Value>prod</Value></member></Tags></member></AutoScalingGroups></DescribeAutoScalingGroupsResult></DescribeAutoScalingGroupsResponse>"
            )));
        }
        Ok(ok("<SetDesiredCapacityResponse/>"))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud scale-out {asg_arn} --count 4"),
        )?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("DesiredCapacity=4"));

    for (xml, expected) in [
        ("<DescribeAutoScalingGroupsResponse><DescribeAutoScalingGroupsResult><AutoScalingGroups/></DescribeAutoScalingGroupsResult></DescribeAutoScalingGroupsResponse>", "no Auto Scaling group web-asg"),
        ("<DescribeAutoScalingGroupsResponse><DescribeAutoScalingGroupsResult><AutoScalingGroups><member><AutoScalingGroupName>web-asg</AutoScalingGroupName><AutoScalingGroupARN>arn:aws:autoscaling:us-east-1:123456789012:autoScalingGroup:other:autoScalingGroupName/web-asg</AutoScalingGroupARN></member></AutoScalingGroups></DescribeAutoScalingGroupsResult></DescribeAutoScalingGroupsResponse>", "deleted and created again"),
        (&format!("<DescribeAutoScalingGroupsResponse><DescribeAutoScalingGroupsResult><AutoScalingGroups><member><AutoScalingGroupName>web-asg</AutoScalingGroupName><AutoScalingGroupARN>{asg_arn}</AutoScalingGroupARN><Status>Delete in progress</Status></member></AutoScalingGroups></DescribeAutoScalingGroupsResult></DescribeAutoScalingGroupsResponse>"), "Delete in progress"),
        (&format!("<DescribeAutoScalingGroupsResponse><DescribeAutoScalingGroupsResult><AutoScalingGroups><member><AutoScalingGroupName>web-asg</AutoScalingGroupName><AutoScalingGroupARN>{asg_arn}</AutoScalingGroupARN></member></AutoScalingGroups></DescribeAutoScalingGroupsResult></DescribeAutoScalingGroupsResponse>"), "without its sizes"),
    ] {
        let xml = xml.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if body_str(req).contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            Ok(ok(&xml))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(AiResourceType::AwsAccount, &format!("cloud scale-out {asg_arn} --count 4"))?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(res.error.as_deref().unwrap_or_default().contains(expected), "{expected} vs {:?}", res.error);
    }

    // --- EC2 instance: start, stop, reboot, missing, wrong state, unknown state ---
    let ec2_arn = "arn:aws:ec2:us-east-1:123456789012:instance/i-00000000000000001";
    for (op, state, cur_xml, expect_ok, expected) in [
        ("start-instance", "stopped", "<StartInstancesResponse><instancesSet><item><currentState><name>pending</name></currentState></item></instancesSet></StartInstancesResponse>", true, "pending"),
        ("stop-instance", "running", "<StopInstancesResponse/>", true, "stopping"),
        ("reboot-instance", "running", "<RebootInstancesResponse/>", true, "rebooting"),
        ("start-instance", "running", "<StartInstancesResponse/>", false, "needs it stopped"),
        ("stop-instance", "", "<StopInstancesResponse/>", false, "in an unknown state"),
    ] {
        let state_val = state.to_string();
        let cur_xml = cur_xml.to_string();
        let (rt, _) = runtime_fn(move |req| {
            let b = body_str(req);
            if b.contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            if b.contains("Action=DescribeInstances") {
                return Ok(ok(&format!(
                    "<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-00000000000000001</instanceId><instanceState><name>{state_val}</name></instanceState><tagSet><item><key>Name</key><value>app</value></item></tagSet></item></instancesSet></item></reservationSet></DescribeInstancesResponse>"
                )));
            }
            Ok(ok(&cur_xml))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(AiResourceType::AwsAccount, &format!("cloud {op} {ec2_arn}"))?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{op}/{state}: {res:?}");
        let hay = if expect_ok { res.stdout } else { res.error.unwrap_or_default() };
        assert!(hay.contains(expected), "{op}: {hay}");
    }
    // Missing EC2 instance
    let (rt, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        Ok(ok(
            "<DescribeInstancesResponse><reservationSet/></DescribeInstancesResponse>",
        ))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud reboot-instance {ec2_arn}"),
        )?,
        rt,
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("no EC2 instance"));

    // --- RDS Instance: start, reboot, failover (Multi-AZ), missing, cluster member, non-MultiAZ, wrong status ---
    let rds_arn = "arn:aws:rds:us-east-1:123456789012:db:orders-db";
    for (op, db_xml, expect_ok, expected) in [
        ("start-instance", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBInstanceStatus>stopped</DBInstanceStatus><TagList/></DBInstance>", true, "starting"),
        ("reboot-instance", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><MultiAZ>false</MultiAZ></DBInstance>", true, "without failover"),
        ("fail-over-database", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><MultiAZ>true</MultiAZ><AvailabilityZone>us-east-1a</AvailabilityZone><SecondaryAvailabilityZone>us-east-1b</SecondaryAvailabilityZone></DBInstance>", true, "in us-east-1b"),
        ("fail-over-database", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><MultiAZ>true</MultiAZ></DBInstance>", true, "its Availability Zone"),
        ("fail-over-database", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus><MultiAZ>false</MultiAZ></DBInstance>", false, "not Multi-AZ"),
        ("start-instance", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBInstanceStatus>available</DBInstanceStatus></DBInstance>", false, "needs it stopped"),
        ("reboot-instance", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBInstanceStatus></DBInstanceStatus></DBInstance>", false, "in an unknown state"),
        ("fail-over-database", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBClusterIdentifier>cl-1</DBClusterIdentifier></DBInstance>", false, "fail the cluster over"),
        ("start-instance", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBClusterIdentifier>cl-1</DBClusterIdentifier></DBInstance>", false, "start the cluster"),
        ("reboot-instance", "<DBInstance><DBInstanceIdentifier>orders-db</DBInstanceIdentifier><DBClusterIdentifier>cl-1</DBClusterIdentifier></DBInstance>", false, "part of its cluster"),
        ("reboot-instance", "", false, "no RDS instance orders-db"),
    ] {
        let db_xml = db_xml.to_string();
        let (rt, _) = runtime_fn(move |req| {
            let b = body_str(req);
            if b.contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            if b.contains("Action=DescribeDBInstances") {
                return Ok(ok(&format!("<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances>{db_xml}</DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>")));
            }
            Ok(ok("<OkResponse/>"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(AiResourceType::AwsAccount, &format!("cloud {op} {rds_arn}"))?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{op}: {res:?}");
        let hay = if expect_ok { res.stdout } else { res.error.unwrap_or_default() };
        assert!(hay.contains(expected), "{op}: {hay}");
    }

    // --- RDS Cluster failover: with writer+reader, without writer, no reader, non-available, missing ---
    let cl_arn = "arn:aws:rds:us-east-1:123456789012:cluster:orders-cluster";
    for (cl_xml, expect_ok, expected) in [
        ("<DBCluster><DBClusterIdentifier>orders-cluster</DBClusterIdentifier><Status>available</Status><DBClusterMembers><DBClusterMember><DBInstanceIdentifier>w-1</DBInstanceIdentifier><IsClusterWriter>true</IsClusterWriter></DBClusterMember><DBClusterMember><DBInstanceIdentifier>r-1</DBInstanceIdentifier><IsClusterWriter>false</IsClusterWriter></DBClusterMember></DBClusterMembers></DBCluster>", true, "w-1"),
        ("<DBCluster><DBClusterIdentifier>orders-cluster</DBClusterIdentifier><Status>available</Status><DBClusterMembers><DBClusterMember><DBInstanceIdentifier>r-1</DBInstanceIdentifier><IsClusterWriter>false</IsClusterWriter></DBClusterMember></DBClusterMembers></DBCluster>", true, "r-1"),
        ("<DBCluster><DBClusterIdentifier>orders-cluster</DBClusterIdentifier><Status>available</Status><DBClusterMembers><DBClusterMember><DBInstanceIdentifier>w-1</DBInstanceIdentifier><IsClusterWriter>true</IsClusterWriter></DBClusterMember></DBClusterMembers></DBCluster>", false, "no reader instance"),
        ("<DBCluster><DBClusterIdentifier>orders-cluster</DBClusterIdentifier><Status></Status></DBCluster>", false, "in an unknown state"),
        ("", false, "no RDS cluster orders-cluster"),
    ] {
        let cl_xml = cl_xml.to_string();
        let (rt, _) = runtime_fn(move |req| {
            let b = body_str(req);
            if b.contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            if b.contains("Action=DescribeDBClusters") {
                return Ok(ok(&format!("<DescribeDBClustersResponse><DescribeDBClustersResult><DBClusters>{cl_xml}</DBClusters></DescribeDBClustersResult></DescribeDBClustersResponse>")));
            }
            Ok(ok("<FailoverDBClusterResponse/>"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(AiResourceType::AwsAccount, &format!("cloud fail-over-database {cl_arn}"))?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{res:?}");
        let hay = if expect_ok { res.stdout } else { res.error.unwrap_or_default() };
        assert!(hay.contains(expected), "{hay}");
    }
    Ok(())
}

#[tokio::test]
async fn aws_lambda_sqs_apprunner_and_beanstalk_changes() -> TestResult {
    let env = aws_env(&[]);
    let env_tagged = aws_env(&[("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "managed=yes")]);

    // --- Lambda concurrency: set number, delete (--value none), required tag, current=0 refusal, already-equal ---
    let fn_arn = "arn:aws:lambda:us-east-1:123456789012:function:worker";
    let (rt, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        if req.url.contains("/tags/") {
            return Ok(ok(r#"{"Tags":{"managed":"yes"}}"#));
        }
        if req.method == CloudHttpMethod::Get && req.url.ends_with("/concurrency") {
            return Ok(ok(r#"{"ReservedConcurrentExecutions":10}"#));
        }
        Ok(ok(r#"{"ReservedConcurrentExecutions":20}"#))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env_tagged),
        &env_tagged,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud set-concurrency {fn_arn} --value 20"),
        )?,
        rt.clone(),
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("ReservedConcurrentExecutions=20"));

    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud set-concurrency {fn_arn} --value none"),
        )?,
        rt.clone(),
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("DeleteFunctionConcurrency"));

    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud set-concurrency {fn_arn} --value 10"),
        )?,
        rt,
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("already 10"));

    // Current concurrency = 0 refusal
    let (rt_zero, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        Ok(ok(r#"{"ReservedConcurrentExecutions":0}"#))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud set-concurrency {fn_arn} --value 5"),
        )?,
        rt_zero,
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("stops it on purpose"));

    // --- Lambda alias rollback: auto + traffic weights + pagination + --to valid/invalid/missing/already + $LATEST + incomplete ---
    let alias_arn = "arn:aws:lambda:us-east-1:123456789012:function:worker:live";
    let (rt, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        if req.url.contains("/aliases/live") && req.method == CloudHttpMethod::Get {
            return Ok(ok(
                r#"{"FunctionVersion":"7","RevisionId":"rev-1","RoutingConfig":{"AdditionalVersionWeights":{"8":0.1}}}"#,
            ));
        }
        if req.url.contains("/versions") {
            if req.url.contains("Marker=p2") {
                return Ok(ok(r#"{"Versions":[{"Version":"6"},{"Version":"7"}]}"#));
            }
            return Ok(ok(
                r#"{"Versions":[{"Version":"$LATEST"},{"Version":"5"}],"NextMarker":"p2"}"#,
            ));
        }
        Ok(ok(r#"{"FunctionVersion":"6"}"#))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud roll-back-service {alias_arn}"),
        )?,
        rt.clone(),
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("8 at 10%"), "{}", res.stdout);

    for (flag, expect_ok, expected) in [
        ("--to worker:5", true, "FunctionVersion=5"),
        ("--to 5", true, "FunctionVersion=5"),
        ("--to other:5", false, "not a published version"),
        ("--to 7", false, "already points at version 7"),
        ("--to 99", false, "has no version 99"),
    ] {
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(
                AiResourceType::AwsAccount,
                &format!("cloud roll-back-service {alias_arn} {flag}"),
            )?,
            rt.clone(),
        )
        .await;
        assert_eq!(res.success, expect_ok, "{flag}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{flag}: {hay}");
    }

    // $LATEST refusal & no-earlier-version refusal & truncated pagination refusal
    for (alias_json, vers_json, expected) in [
        (
            r#"{"FunctionVersion":"$LATEST"}"#,
            r#"{"Versions":[]}"#,
            "name the version to move to with --to",
        ),
        (
            r#"{"FunctionVersion":"5"}"#,
            r#"{"Versions":[{"Version":"5"}]}"#,
            "no published version before 5",
        ),
        (
            r#"{"FunctionVersion":"99"}"#,
            r#"{"Versions":[{"Version":"1"}],"NextMarker":"more"}"#,
            "more versions than the agent reads",
        ),
    ] {
        let alias_json = alias_json.to_string();
        let vers_json = vers_json.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if body_str(req).contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            if req.url.contains("/aliases/") {
                return Ok(ok(&alias_json));
            }
            Ok(ok(&vers_json))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(
                AiResourceType::AwsAccount,
                &format!("cloud roll-back-service {alias_arn}"),
            )?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // --- SQS redrive: single source + required tag, multi-source paginated, 0 messages, no sources, >10 sources, foreign account ---
    let sqs_arn = "arn:aws:sqs:us-east-1:123456789012:orders-dlq";
    let (rt, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        match req.header("X-Amz-Target").unwrap_or_default() {
            "AmazonSQS.ListQueueTags" => Ok(ok(r#"{"Tags":{"managed":"yes"}}"#)),
            "AmazonSQS.GetQueueAttributes" => {
                Ok(ok(r#"{"Attributes":{"ApproximateNumberOfMessages":"42"}}"#))
            }
            "AmazonSQS.ListDeadLetterSourceQueues" => Ok(ok(
                r#"{"queueUrls":["https://sqs.us-east-1.amazonaws.com/123456789012/orders"]}"#,
            )),
            "AmazonSQS.StartMessageMoveTask" => Ok(ok(r#"{"TaskHandle":"task-handle-1"}"#)),
            _ => Ok(resp(404, "{}", &[])),
        }
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env_tagged),
        &env_tagged,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud redrive-queue {sqs_arn}"),
        )?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("Move task: task-handle-1"));

    // Multi-source paginated SQS redrive
    let (rt_multi, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        match req.header("X-Amz-Target").unwrap_or_default() {
            "AmazonSQS.GetQueueAttributes" => {
                Ok(ok(r#"{"Attributes":{"ApproximateNumberOfMessages":"5"}}"#))
            }
            "AmazonSQS.ListDeadLetterSourceQueues" => {
                if body_str(req).contains("NextToken") {
                    Ok(ok(
                        r#"{"QueueUrls":["https://sqs.us-east-1.amazonaws.com/123456789012/q2"]}"#,
                    ))
                } else {
                    Ok(ok(
                        r#"{"queueUrls":["https://sqs.us-east-1.amazonaws.com/123456789012/q1"],"NextToken":"p2"}"#,
                    ))
                }
            }
            "AmazonSQS.StartMessageMoveTask" => Ok(ok("{}")),
            _ => Ok(resp(404, "{}", &[])),
        }
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud redrive-queue {sqs_arn}"),
        )?,
        rt_multi,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("the queues they came from"));

    // SQS refusals: 0 messages, no sources, >10 sources, foreign account
    let eleven: Vec<String> = (0..11)
        .map(|i| format!("https://sqs.us-east-1.amazonaws.com/123456789012/q{i}"))
        .collect();
    let eleven_json = json!({ "queueUrls": eleven }).to_string();
    for (msgs, sources_json, expected) in [
        ("0", "{}", "holds no messages"),
        ("5", r#"{"queueUrls":[]}"#, "no queue's dead-letter queue"),
        ("5", eleven_json.as_str(), "more than 10 queues"),
        (
            "5",
            r#"{"queueUrls":["https://sqs.us-east-1.amazonaws.com/999999999999/other"]}"#,
            "not one of this account's",
        ),
    ] {
        let msgs = msgs.to_string();
        let sources_json = sources_json.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if body_str(req).contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            match req.header("X-Amz-Target").unwrap_or_default() {
                "AmazonSQS.GetQueueAttributes" => Ok(ok(&format!(
                    r#"{{"Attributes":{{"ApproximateNumberOfMessages":"{msgs}"}}}}"#
                ))),
                "AmazonSQS.ListDeadLetterSourceQueues" => Ok(ok(&sources_json)),
                _ => Ok(resp(404, "{}", &[])),
            }
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(
                AiResourceType::AwsAccount,
                &format!("cloud redrive-queue {sqs_arn}"),
            )?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // --- App Runner: image repo + required tag, code repo + branch, no-source, missing, non-RUNNING, auto-deploy off ---
    let ar_arn =
        "arn:aws:apprunner:us-east-1:123456789012:service/api-svc/00000000000000000000000000000001";
    for (svc_json, use_tag, expect_ok, expected) in [
        (
            format!(
                r#"{{"Service":{{"ServiceArn":"{ar_arn}","Status":"RUNNING","SourceConfiguration":{{"AutoDeploymentsEnabled":true,"ImageRepository":{{"ImageIdentifier":"ecr/api:1"}}}}}}}}"#
            ),
            true,
            true,
            "Operation: op-ar-1.",
        ),
        (
            format!(
                r#"{{"Service":{{"ServiceArn":"{ar_arn}","Status":"RUNNING","SourceConfiguration":{{"AutoDeploymentsEnabled":true,"CodeRepository":{{"RepositoryUrl":"https://github.com/org/api","SourceCodeVersion":{{"Value":"main"}}}}}}}}}}"#
            ),
            false,
            true,
            "https://github.com/org/api (main)",
        ),
        (
            format!(
                r#"{{"Service":{{"ServiceArn":"{ar_arn}","Status":"RUNNING","SourceConfiguration":{{"AutoDeploymentsEnabled":true}}}}}}"#
            ),
            false,
            true,
            "redeploying its source",
        ),
        (
            r#"{"Service":{}}"#.to_string(),
            false,
            false,
            "App Runner has no service",
        ),
        (
            format!(
                r#"{{"Service":{{"ServiceArn":"{ar_arn}","Status":"PAUSED","SourceConfiguration":{{"AutoDeploymentsEnabled":true}}}}}}"#
            ),
            false,
            false,
            "needs it RUNNING",
        ),
        (
            format!(
                r#"{{"Service":{{"ServiceArn":"{ar_arn}","Status":"RUNNING","SourceConfiguration":{{"AutoDeploymentsEnabled":false}}}}}}"#
            ),
            false,
            false,
            "automatic deployments are off",
        ),
    ] {
        let e = if use_tag {
            env_tagged.clone()
        } else {
            env.clone()
        };
        let (rt, _) = runtime_fn(move |req| {
            if body_str(req).contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            match req.header("X-Amz-Target").unwrap_or_default() {
                "AppRunner.DescribeService" => Ok(ok(&svc_json)),
                "AppRunner.ListTagsForResource" => {
                    Ok(ok(r#"{"Tags":[{"Key":"managed","Value":"yes"}]}"#))
                }
                "AppRunner.StartDeployment" => Ok(ok(r#"{"OperationId":"op-ar-1"}"#)),
                _ => Ok(resp(404, "{}", &[])),
            }
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &e),
            &e,
            &mk_guarded(
                AiResourceType::AwsAccount,
                &format!("cloud restart-service {ar_arn}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{expected}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{expected}: {hay}");
    }

    // --- Elastic Beanstalk: happy + required tag, missing, ARN mismatch, non-Ready ---
    let eb_arn = "arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/myapp/prod-env";
    for (env_xml, use_tag, expect_ok, expected) in [
        (format!("<member><ApplicationName>myapp</ApplicationName><EnvironmentName>prod-env</EnvironmentName><EnvironmentArn>{eb_arn}</EnvironmentArn><Status>Ready</Status><VersionLabel>v1.2</VersionLabel></member>"), true, true, "v1.2"),
        ("<member><ApplicationName>myapp</ApplicationName><EnvironmentName>prod-env</EnvironmentName><EnvironmentArn>arn:aws:elasticbeanstalk:us-east-1:123456789012:environment/myapp/other</EnvironmentArn><Status>Ready</Status></member>".to_string(), false, false, "is not the one"),
        (format!("<member><ApplicationName>myapp</ApplicationName><EnvironmentName>prod-env</EnvironmentName><EnvironmentArn>{eb_arn}</EnvironmentArn><Status>Updating</Status></member>"), false, false, "needs it Ready"),
        (String::new(), false, false, "no Elastic Beanstalk environment"),
    ] {
        let e = if use_tag { env_tagged.clone() } else { env.clone() };
        let (rt, _) = runtime_fn(move |req| {
            let b = body_str(req);
            if b.contains("Action=GetCallerIdentity") {
                return Ok(ok(STS_OK));
            }
            if b.contains("Action=DescribeEnvironments") {
                return Ok(ok(&format!("<DescribeEnvironmentsResponse><DescribeEnvironmentsResult><Environments>{env_xml}</Environments></DescribeEnvironmentsResult></DescribeEnvironmentsResponse>")));
            }
            if b.contains("Action=ListTagsForResource") {
                return Ok(ok("<ListTagsForResourceResponse><ListTagsForResourceResult><ResourceTags><member><Key>managed</Key><Value>yes</Value></member></ResourceTags></ListTagsForResourceResult></ListTagsForResourceResponse>"));
            }
            Ok(ok("<RestartAppServerResponse/>"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &e),
            &e,
            &mk_guarded(AiResourceType::AwsAccount, &format!("cloud restart-service {eb_arn}"))?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{expected}: {res:?}");
        let hay = if expect_ok { res.stdout } else { res.error.unwrap_or_default() };
        assert!(hay.contains(expected), "{expected}: {hay}");
    }

    // Verify 403 AccessDenied formats missing_permission cleanly
    let (rt_denied, _) = runtime_fn(|req| {
        if body_str(req).contains("Action=GetCallerIdentity") {
            return Ok(ok(STS_OK));
        }
        Ok(resp(
            403,
            r#"{"__type":"AccessDeniedException","message":"no perm"}"#,
            &[],
        ))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
        &env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            &format!("cloud restart-service {ar_arn}"),
        )?,
        rt_denied,
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("lacks apprunner:DescribeService"));
    Ok(())
}

// =================================================================================================
// GCP change catalog: Compute VM, MIG, Cloud Run, App Engine, Cloud SQL + verify_gcp_project + follow
// =================================================================================================

#[tokio::test]
async fn gcp_all_changes_follow_and_project_verification() -> TestResult {
    assert_eq!(
        short_revision_name("projects/p/locations/l/services/s/revisions/s-00042-abc"),
        "s-00042-abc"
    );
    let env = gcp_env(&[]);
    let env_write_sa = gcp_env(&[(
        "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
        "writer@prod-project.iam.gserviceaccount.com",
    )]);

    // 1. Compute Engine VM: start, stop, reboot, wrong state, unknown state + write SA + follow polling
    let vm = "//compute.googleapis.com/projects/prod-project/zones/us-central1-a/instances/web-1";
    let poll_n = Arc::new(AtomicUsize::new(0));
    let pn = Arc::clone(&poll_n);
    let (rt, _) = runtime_fn(move |req| {
        if let Some(m) = gcp_metadata_reply(req) {
            return Ok(m);
        }
        if req.url.contains(":generateAccessToken") {
            return Ok(ok(
                r#"{"accessToken":"ya29.write","expireTime":"2099-01-01T00:00:00Z"}"#,
            ));
        }
        if req.method == CloudHttpMethod::Get && req.url.ends_with("/instances/web-1") {
            return Ok(ok(r#"{"status":"TERMINATED","labels":{"env":"prod"}}"#));
        }
        if req.method == CloudHttpMethod::Post && req.url.ends_with("/start") {
            return Ok(ok(r#"{"name":"op-start-1","status":"RUNNING"}"#));
        }
        if req.url.contains("/operations/op-start-1") {
            if pn.fetch_add(1, Ordering::SeqCst) == 0 {
                return Ok(ok(r#"{"name":"op-start-1","status":"RUNNING"}"#));
            }
            return Ok(ok(r#"{"name":"op-start-1","status":"DONE"}"#));
        }
        Ok(resp(404, "{}", &[]))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env_write_sa),
        &env_write_sa,
        &mk_guarded(
            AiResourceType::GoogleCloudProject,
            &format!("cloud start-instance {vm}"),
        )?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("operation op-start-1"));

    // Compute VM stop, reboot, wrong status, HTTP 302/401/403/500/transport errors, follow error/still-running
    for (op, status, expect_ok, expected) in [
        ("stop-instance", "RUNNING", true, "TERMINATED"),
        ("reboot-instance", "RUNNING", true, "hard restart"),
        (
            "start-instance",
            "RUNNING",
            false,
            "needs it stopped (TERMINATED)",
        ),
        ("stop-instance", "", false, "in an unknown state"),
    ] {
        let status = status.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(m) = gcp_metadata_reply(req) {
                return Ok(m);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&format!(r#"{{"status":"{status}"}}"#)));
            }
            Ok(ok(r#"{"name":"op-1","status":"DONE"}"#))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(
                AiResourceType::GoogleCloudProject,
                &format!("cloud {op} {vm}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{op}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{op}: {hay}");
    }

    // GCP API error shapes: 302 redirect, 401 token rejected, 403 PERMISSION_DENIED, 500, transport err
    for (reply, expected) in [
        (
            Ok(resp(302, "", &[("location", "https://evil.example")])),
            "redirect (HTTP 302)",
        ),
        (
            Ok(resp(
                401,
                r#"{"error":{"status":"UNAUTHENTICATED","message":"bad"}}"#,
                &[],
            )),
            "did not accept the token",
        ),
        (
            Ok(resp(
                403,
                r#"{"error":{"status":"PERMISSION_DENIED","message":"denied"}}"#,
                &[],
            )),
            "lacks compute.instances.get",
        ),
        (
            Ok(resp(500, r#"{"error":{"message":"boom"}}"#, &[])),
            "HTTP 500",
        ),
        (
            Err(CloudTransportError::new(
                CloudTransportFailureKind::Reset,
                "reset",
            )),
            "reset",
        ),
    ] {
        let (rt, _) = runtime_fn(move |req| {
            if let Some(m) = gcp_metadata_reply(req) {
                return Ok(m);
            }
            reply.clone()
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(
                AiResourceType::GoogleCloudProject,
                &format!("cloud reboot-instance {vm}"),
            )?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // Follow: operation error (nested errors[]), poll failure mid-flight, still running past MAX_CLOUD_POLLS
    for (op_resp, poll_resp, expect_ok, expected) in [
        (
            r#"{"name":"op-err","status":"DONE","error":{"errors":[{"message":"quota"}]}}"#,
            Ok(ok("{}")),
            false,
            "quota",
        ),
        (
            r#"{"name":"op-mid","status":"RUNNING"}"#,
            Ok(resp(500, r#"{"error":{"message":"poll500"}}"#, &[])),
            true,
            "could not follow it",
        ),
        (
            r#"{"name":"op-slow","status":"RUNNING"}"#,
            Ok(ok(r#"{"name":"op-slow","status":"RUNNING"}"#)),
            true,
            "still carrying it out",
        ),
    ] {
        let op_resp = op_resp.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(m) = gcp_metadata_reply(req) {
                return Ok(m);
            }
            if req.method == CloudHttpMethod::Get && req.url.ends_with("/instances/web-1") {
                return Ok(ok(r#"{"status":"RUNNING"}"#));
            }
            if req.method == CloudHttpMethod::Post {
                return Ok(ok(&op_resp));
            }
            poll_resp.clone()
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(
                AiResourceType::GoogleCloudProject,
                &format!("cloud reboot-instance {vm}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{expected}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{expected}: {hay}");
    }

    // Project number matching + mismatch via verify_gcp_project
    let vm_num =
        "//compute.googleapis.com/projects/123456789012/zones/us-central1-a/instances/web-1";
    let (rt, _) = runtime_fn(|req| {
        if let Some(m) = gcp_metadata_reply(req) {
            return Ok(m);
        }
        if req.method == CloudHttpMethod::Get {
            return Ok(ok(r#"{"status":"RUNNING"}"#));
        }
        Ok(ok(r#"{"name":"op-num","status":"DONE"}"#))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
        &env,
        &mk_guarded(
            AiResourceType::GoogleCloudProject,
            &format!("cloud reboot-instance {vm_num}"),
        )?,
        rt.clone(),
    )
    .await;
    assert!(res.success, "{res:?}");

    let vm_other =
        "//compute.googleapis.com/projects/999999999999/zones/us-central1-a/instances/web-1";
    let res = execute_with(
        &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
        &env,
        &mk_guarded(
            AiResourceType::GoogleCloudProject,
            &format!("cloud reboot-instance {vm_other}"),
        )?,
        rt,
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("999999999999"));

    // 2. Managed Instance Group: zonal + regional + autoscaler refusal + missing targetSize
    let mig_z = "//compute.googleapis.com/projects/prod-project/zones/us-central1-a/instanceGroupManagers/web-mig";
    let mig_r = "//compute.googleapis.com/projects/prod-project/regions/us-central1/instanceGroupManagers/web-mig";
    for (id, body, expect_ok, expected) in [
        (mig_z, r#"{"targetSize":2}"#, true, "zone us-central1-a"),
        (mig_r, r#"{"targetSize":2}"#, true, "region us-central1"),
        (
            mig_z,
            r#"{"targetSize":2,"status":{"autoscaler":"as-1"}}"#,
            false,
            "sized by its autoscaler",
        ),
        (mig_z, r#"{}"#, false, "without its target size"),
    ] {
        let body = body.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(m) = gcp_metadata_reply(req) {
                return Ok(m);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&body));
            }
            Ok(ok(r#"{"name":"op-mig","status":"DONE"}"#))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(
                AiResourceType::GoogleCloudProject,
                &format!("cloud scale-out {id} --count 4"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{expected}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{expected}: {hay}");
    }

    // 3. Cloud Run: scale-out, MANUAL refusal, set-concurrency (num + none + pinned + already), roll-back (auto + paginated + --to)
    let cr = "//run.googleapis.com/projects/prod-project/locations/us-central1/services/api";
    let (rt, _) = runtime_fn(|req| {
        if let Some(m) = gcp_metadata_reply(req) {
            return Ok(m);
        }
        if req.method == CloudHttpMethod::Get && req.url.contains("/revisions") {
            if req.url.contains("pageToken=p2") {
                return Ok(ok(
                    r#"{"revisions":[{"name":"projects/prod-project/locations/us-central1/services/api/revisions/api-00001","createTime":"2026-01-01T00:00:00Z"}]}"#,
                ));
            }
            return Ok(ok(
                r#"{"revisions":[{"name":"projects/prod-project/locations/us-central1/services/api/revisions/api-00002","createTime":"2026-01-02T00:00:00Z"}],"nextPageToken":"p2"}"#,
            ));
        }
        if req.method == CloudHttpMethod::Get {
            return Ok(ok(
                r#"{"labels":{"env":"prod"},"scaling":{"minInstanceCount":1},"template":{"scaling":{"maxInstanceCount":10}},"traffic":[{"type":"TRAFFIC_TARGET_ALLOCATION_TYPE_REVISION","revision":"api-00002","percent":100}],"trafficStatuses":[{"type":"TRAFFIC_TARGET_ALLOCATION_TYPE_LATEST","percent":100}],"latestReadyRevision":"projects/prod-project/locations/us-central1/services/api/revisions/api-00002"}"#,
            ));
        }
        Ok(ok(
            r#"{"name":"projects/prod-project/locations/us-central1/operations/op-cr","done":true}"#,
        ))
    });
    for (cmd, expect_ok, expected) in [
        (
            format!("cloud scale-out {cr} --count 2"),
            true,
            "minInstanceCount=2",
        ),
        (
            format!("cloud set-concurrency {cr} --value 20"),
            true,
            "named revision",
        ),
        (
            format!("cloud set-concurrency {cr} --value none"),
            true,
            "cleared",
        ),
        (
            format!("cloud set-concurrency {cr} --value 10"),
            false,
            "already 10",
        ),
        (
            format!("cloud roll-back-service {cr}"),
            true,
            "api-00001=100%",
        ),
        (
            format!("cloud roll-back-service {cr} --to api-00001"),
            true,
            "api-00001=100%",
        ),
        (
            format!("cloud roll-back-service {cr} --to api-00002"),
            false,
            "already sends its traffic",
        ),
        (
            format!("cloud roll-back-service {cr} --to api-99999"),
            false,
            "not a revision",
        ),
    ] {
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(AiResourceType::GoogleCloudProject, &cmd)?,
            rt.clone(),
        )
        .await;
        assert_eq!(res.success, expect_ok, "{cmd}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{cmd}: {hay}");
    }
    // Cloud Run MANUAL scaling refusal + no serving revision + no older revision
    for (cmd, svc_json, expected) in [
        (
            format!("cloud scale-out {cr} --count 2"),
            r#"{"scaling":{"scalingMode":"MANUAL"}}"#,
            "manual scaling",
        ),
        (
            format!("cloud roll-back-service {cr}"),
            r#"{}"#,
            "no revision of the Cloud Run service",
        ),
        (
            format!("cloud roll-back-service {cr}"),
            r#"{"latestReadyRevision":"api-00001","trafficStatuses":[{"type":"TRAFFIC_TARGET_ALLOCATION_TYPE_REVISION","revision":"api-00001","percent":100}]}"#,
            "no revision older than",
        ),
    ] {
        let svc_json = svc_json.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(m) = gcp_metadata_reply(req) {
                return Ok(m);
            }
            if req.url.contains("/revisions") {
                return Ok(ok(
                    r#"{"revisions":[{"name":"api-00001","createTime":"2026-01-01T00:00:00Z"}]}"#,
                ));
            }
            Ok(ok(&svc_json))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(AiResourceType::GoogleCloudProject, &cmd)?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // 4. App Engine: rollback (auto + paginated + --to valid/missing/current/stopped + 0 serving + split) & scale-out (manual vs auto)
    let ae = "//appengine.googleapis.com/apps/prod-project/services/default";
    let (rt, _) = runtime_fn(|req| {
        if let Some(m) = gcp_metadata_reply(req) {
            return Ok(m);
        }
        if req.method == CloudHttpMethod::Get && req.url.contains("/versions/v2") {
            return Ok(ok(r#"{"id":"v2","manualScaling":{"instances":2}}"#));
        }
        if req.method == CloudHttpMethod::Get && req.url.contains("/versions") {
            if req.url.contains("pageToken=p2") {
                return Ok(ok(
                    r#"{"versions":[{"id":"v0","servingStatus":"STOPPED","createTime":"2025-12-01T00:00:00Z"}]}"#,
                ));
            }
            return Ok(ok(
                r#"{"versions":[{"id":"v2","servingStatus":"SERVING","createTime":"2026-01-02T00:00:00Z"},{"id":"v1","servingStatus":"SERVING","createTime":"2026-01-01T00:00:00Z"}],"nextPageToken":"p2"}"#,
            ));
        }
        if req.method == CloudHttpMethod::Get {
            return Ok(ok(r#"{"split":{"allocations":{"v2":1.0}}}"#));
        }
        Ok(ok(
            r#"{"name":"apps/prod-project/operations/op-ae","done":true}"#,
        ))
    });
    for (cmd, expect_ok, expected) in [
        (format!("cloud roll-back-service {ae}"), true, "v1=1"),
        (
            format!("cloud roll-back-service {ae} --to v1"),
            true,
            "v1=1",
        ),
        (
            format!("cloud roll-back-service {ae} --to v2"),
            false,
            "already sends its traffic",
        ),
        (
            format!("cloud roll-back-service {ae} --to v0"),
            false,
            "is stopped",
        ),
        (
            format!("cloud roll-back-service {ae} --to nope"),
            false,
            "not a version",
        ),
        (
            format!("cloud scale-out {ae} --count 4"),
            true,
            "manualScaling.instances",
        ),
    ] {
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(AiResourceType::GoogleCloudProject, &cmd)?,
            rt.clone(),
        )
        .await;
        assert_eq!(res.success, expect_ok, "{cmd}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{cmd}: {hay}");
    }
    // App Engine refusals: 0 serving, split traffic, automatic scaling, no older serving version
    for (cmd, svc_json, ver_json, expected) in [
        (
            format!("cloud roll-back-service {ae}"),
            r#"{"split":{"allocations":{}}}"#,
            "{}",
            "no version of the App Engine service",
        ),
        (
            format!("cloud roll-back-service {ae}"),
            r#"{"split":{"allocations":{"v1":0.5,"v2":0.5}}}"#,
            "{}",
            "splits its traffic",
        ),
        (
            format!("cloud scale-out {ae} --count 4"),
            r#"{"split":{"allocations":{"v2":1}}}"#,
            r#"{"id":"v2"}"#,
            "scales on its own",
        ),
        (
            format!("cloud roll-back-service {ae}"),
            r#"{"split":{"allocations":{"v2":1}}}"#,
            r#"{"versions":[{"id":"v2","servingStatus":"SERVING","createTime":"2026-01-01T00:00:00Z"}]}"#,
            "no serving version older",
        ),
    ] {
        let svc_json = svc_json.to_string();
        let ver_json = ver_json.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(m) = gcp_metadata_reply(req) {
                return Ok(m);
            }
            if req.url.contains("/versions") {
                return Ok(ok(&ver_json));
            }
            Ok(ok(&svc_json))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(AiResourceType::GoogleCloudProject, &cmd)?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // 5. Cloud SQL: restart, failover (REGIONAL + settingsVersion), stopped (NEVER), non-RUNNABLE, ZONAL refusal
    let sql = "//cloudsql.googleapis.com/projects/prod-project/instances/pg-main";
    for (op, body, expect_ok, expected) in [
        (
            "reboot-instance",
            r#"{"state":"RUNNABLE","settings":{"activationPolicy":"ALWAYS"}}"#,
            true,
            "POST restart",
        ),
        (
            "fail-over-database",
            r#"{"state":"RUNNABLE","gceZone":"us-central1-a","secondaryGceZone":"us-central1-b","settings":{"availabilityType":"REGIONAL","settingsVersion":"42"}}"#,
            true,
            "in us-central1-b",
        ),
        (
            "reboot-instance",
            r#"{"state":"RUNNABLE","settings":{"activationPolicy":"NEVER"}}"#,
            false,
            "is stopped",
        ),
        (
            "reboot-instance",
            r#"{"state":""}"#,
            false,
            "in an unknown state",
        ),
        (
            "fail-over-database",
            r#"{"state":"RUNNABLE","settings":{"availabilityType":"ZONAL"}}"#,
            false,
            "not highly available",
        ),
    ] {
        let body = body.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(m) = gcp_metadata_reply(req) {
                return Ok(m);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&body));
            }
            Ok(ok(r#"{"name":"op-sql","status":"DONE"}"#))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(
                AiResourceType::GoogleCloudProject,
                &format!("cloud {op} {sql}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{op}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{op}: {hay}");
    }
    Ok(())
}

// =================================================================================================
// Azure change catalog: App Service, Slot Swap, Container App, ACI, VM, Plan/VMSS, Flex DB, SQL FG
// =================================================================================================

#[tokio::test]
async fn azure_all_changes_and_long_running_operations() -> TestResult {
    let env = azure_env(&[]);
    let env_tagged = azure_env(&[("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "managed=yes")]);
    let base = format!("/subscriptions/{AZURE_SUB}/resourceGroups/rg/providers");

    let az_token = |req: &CloudHttpRequest| -> Option<CloudHttpResponse> {
        if req.url.starts_with("http://169.254.169.254/") {
            return Some(ok(r#"{"access_token":"tok.az","expires_in":"3599"}"#));
        }
        None
    };

    // 1. App Service restart: sync 200, 202 w/o headers, 202 Location -> 200, 202 AsyncOp -> Succeeded / Failed / poll err / still running, Stopped refusal
    let site = format!("{base}/Microsoft.Web/sites/web");
    for (post_resp, poll_resp, expect_ok, expected) in [
        (
            resp(200, "{}", &[]),
            ok("{}"),
            true,
            "Azure carried the change out.",
        ),
        (
            resp(202, "{}", &[]),
            ok("{}"),
            true,
            "carries it out in the background",
        ),
        (
            resp(
                202,
                "{}",
                &[
                    ("location", "https://management.azure.com/ops/loc1"),
                    ("retry-after", "1"),
                ],
            ),
            ok("{}"),
            true,
            "Azure carried the change out.",
        ),
        (
            resp(
                202,
                "{}",
                &[(
                    "azure-asyncoperation",
                    "https://management.azure.com/ops/a1",
                )],
            ),
            ok(r#"{"status":"Succeeded"}"#),
            true,
            "operation succeeded",
        ),
        (
            resp(
                202,
                "{}",
                &[(
                    "azure-asyncoperation",
                    "https://management.azure.com/ops/a2",
                )],
            ),
            ok(r#"{"status":"Failed","error":{"message":"bad worker"}}"#),
            false,
            "bad worker",
        ),
        (
            resp(
                202,
                "{}",
                &[(
                    "azure-asyncoperation",
                    "https://management.azure.com/ops/a3",
                )],
            ),
            resp(500, r#"{"error":{"message":"boom"}}"#, &[]),
            true,
            "could not follow it",
        ),
        (
            resp(
                202,
                "{}",
                &[(
                    "azure-asyncoperation",
                    "https://management.azure.com/ops/a4",
                )],
            ),
            ok(r#"{"status":"InProgress"}"#),
            true,
            "still carrying it out",
        ),
    ] {
        let (rt, _) = runtime_fn(move |req| {
            if let Some(t) = az_token(req) {
                return Ok(t);
            }
            if req.url.contains("/ops/") {
                return Ok(poll_resp.clone());
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(
                    r#"{"properties":{"state":"Running"},"tags":{"managed":"yes"}}"#,
                ));
            }
            Ok(post_resp.clone())
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(
                AiResourceType::AzureSubscription,
                &format!("cloud restart-service {site}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{expected}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{expected}: {hay}");
    }
    // App Service stopped refusal
    let (rt, _) = runtime_fn(move |req| {
        if let Some(t) = az_token(req) {
            return Ok(t);
        }
        Ok(ok(r#"{"properties":{"state":"Stopped"}}"#))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
        &env,
        &mk_guarded(
            AiResourceType::AzureSubscription,
            &format!("cloud restart-service {site}"),
        )?,
        rt,
    )
    .await;
    assert!(!res.success);
    assert!(res.error.as_deref().unwrap_or_default().contains("Stopped"));

    // 2. App Service slot swap (with required tag)
    let (rt, _) = runtime_fn(move |req| {
        if let Some(t) = az_token(req) {
            return Ok(t);
        }
        if req.method == CloudHttpMethod::Get {
            return Ok(ok(r#"{"tags":{"managed":"yes"}}"#));
        }
        Ok(resp(200, "{}", &[]))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env_tagged),
        &env_tagged,
        &mk_guarded(
            AiResourceType::AzureSubscription,
            &format!("cloud roll-back-service {site} --slot staging"),
        )?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("targetSlot=staging"));

    // 3. Container App restart (+ missing ready revision) & rollback (paginated + --to + refusals)
    let capp = format!("{base}/Microsoft.App/containerApps/api");
    let (rt, _) = runtime_fn(move |req| {
        if let Some(t) = az_token(req) {
            return Ok(t);
        }
        if req.method == CloudHttpMethod::Get && req.url.contains("revisions-page-2") {
            return Ok(ok(
                r#"{"value":[{"name":"api--v0","properties":{"createdTime":"2025-12-01T00:00:00Z","active":false,"trafficWeight":0}}]}"#,
            ));
        }
        if req.method == CloudHttpMethod::Get && req.url.contains("/revisions") {
            return Ok(ok(
                r#"{"value":[{"name":"api--v2","properties":{"createdTime":"2026-01-02T00:00:00Z","active":true,"trafficWeight":100}},{"name":"api--v1","properties":{"createdTime":"2026-01-01T00:00:00Z","active":true,"trafficWeight":0}}],"nextLink":"https://management.azure.com/revisions-page-2"}"#,
            ));
        }
        if req.method == CloudHttpMethod::Get {
            return Ok(ok(
                r#"{"properties":{"latestReadyRevisionName":"api--v2","configuration":{"activeRevisionsMode":"Multiple","ingress":{}}}}"#,
            ));
        }
        Ok(ok("{}"))
    });
    for (cmd, expect_ok, expected) in [
        (
            format!("cloud restart-service {capp}"),
            true,
            "revision api--v2",
        ),
        (
            format!("cloud roll-back-service {capp}"),
            true,
            "traffic api--v1=100",
        ),
        (
            format!("cloud roll-back-service {capp} --to api--v1"),
            true,
            "traffic api--v1=100",
        ),
        (
            format!("cloud roll-back-service {capp} --to api--v2"),
            false,
            "already sends its traffic",
        ),
        (
            format!("cloud roll-back-service {capp} --to api--v0"),
            false,
            "is inactive",
        ),
        (
            format!("cloud roll-back-service {capp} --to nope"),
            false,
            "not a revision",
        ),
    ] {
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(AiResourceType::AzureSubscription, &cmd)?,
            rt.clone(),
        )
        .await;
        assert_eq!(res.success, expect_ok, "{cmd}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{cmd}: {hay}");
    }
    // Container App refusals: no ready revision, Single revision mode, no ingress, no traffic, no older
    for (cmd, app_json, revs_json, expected) in [
        (
            format!("cloud restart-service {capp}"),
            r#"{"properties":{}}"#,
            "{}",
            "no ready revision",
        ),
        (
            format!("cloud roll-back-service {capp}"),
            r#"{"properties":{"configuration":{"activeRevisionsMode":"Single","ingress":{}}}}"#,
            "{}",
            "single revision mode",
        ),
        (
            format!("cloud roll-back-service {capp}"),
            r#"{"properties":{"configuration":{"activeRevisionsMode":"Multiple"}}}"#,
            "{}",
            "has no ingress",
        ),
        (
            format!("cloud roll-back-service {capp}"),
            r#"{"properties":{"configuration":{"activeRevisionsMode":"Multiple","ingress":{}}}}"#,
            r#"{"value":[]}"#,
            "receives traffic",
        ),
        (
            format!("cloud roll-back-service {capp}"),
            r#"{"properties":{"configuration":{"activeRevisionsMode":"Multiple","ingress":{}}}}"#,
            r#"{"value":[{"name":"api--v1","properties":{"createdTime":"2026-01-01T00:00:00Z","active":true,"trafficWeight":100}}]}"#,
            "no revision older",
        ),
    ] {
        let app_json = app_json.to_string();
        let revs_json = revs_json.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(t) = az_token(req) {
                return Ok(t);
            }
            if req.url.contains("/revisions") {
                return Ok(ok(&revs_json));
            }
            Ok(ok(&app_json))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(AiResourceType::AzureSubscription, &cmd)?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // 4. Container Group: restart, start, stop, wrong state, unknown state
    let cg = format!("{base}/Microsoft.ContainerInstance/containerGroups/workers");
    for (op, state, expect_ok, expected) in [
        (
            "restart-service",
            "Running",
            true,
            "restarting its containers",
        ),
        ("start-instance", "Stopped", true, "POST start"),
        ("stop-instance", "Running", true, "no longer billed"),
        ("start-instance", "Running", false, "needs it stopped"),
        ("stop-instance", "", false, "in an unknown state"),
    ] {
        let state = state.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(t) = az_token(req) {
                return Ok(t);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&format!(
                    r#"{{"properties":{{"instanceView":{{"state":"{state}"}}}}}}"#
                )));
            }
            Ok(ok("{}"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(
                AiResourceType::AzureSubscription,
                &format!("cloud {op} {cg}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{op}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{op}: {hay}");
    }

    // 5. Virtual Machine: start, stop, reboot, unknown power state
    let vm = format!("{base}/Microsoft.Compute/virtualMachines/vm-1");
    for (op, code, expect_ok, expected) in [
        (
            "start-instance",
            "PowerState/deallocated",
            true,
            "POST start",
        ),
        ("stop-instance", "PowerState/running", true, "deallocated"),
        ("reboot-instance", "PowerState/running", true, "restarting"),
        ("start-instance", "", false, "in an unknown power state"),
    ] {
        let code = code.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(t) = az_token(req) {
                return Ok(t);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&format!(
                    r#"{{"properties":{{"instanceView":{{"statuses":[{{"code":"{code}"}}]}}}}}}"#
                )));
            }
            Ok(ok("{}"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(
                AiResourceType::AzureSubscription,
                &format!("cloud {op} {vm}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{op}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{op}: {hay}");
    }

    // 6. Scale capacity: App Service Plan (with tier limit + missing sku) and VMSS
    let plan = format!("{base}/Microsoft.Web/serverfarms/plan-1");
    let vmss = format!("{base}/Microsoft.Compute/virtualMachineScaleSets/vmss-1");
    for (id, body, cmd_count, expect_ok, expected) in [
        (
            &plan,
            r#"{"sku":{"name":"P1v3","capacity":2},"properties":{"maximumNumberOfWorkers":3}}"#,
            3,
            true,
            "App Service plan",
        ),
        (
            &plan,
            r#"{"sku":{"name":"P1v3","capacity":2},"properties":{"maximumNumberOfWorkers":3}}"#,
            4,
            false,
            "pricing tier allows",
        ),
        (&plan, r#"{}"#, 3, false, "without its instance count"),
        (
            &vmss,
            r#"{"sku":{"name":"Standard_D2s_v3","capacity":2}}"#,
            4,
            true,
            "autoscale setting",
        ),
    ] {
        let body = body.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(t) = az_token(req) {
                return Ok(t);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&body));
            }
            Ok(ok("{}"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(
                AiResourceType::AzureSubscription,
                &format!("cloud scale-out {id} --count {cmd_count}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{expected}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{expected}: {hay}");
    }

    // 7. PostgreSQL & MySQL Flexible Servers (Ready + non-Ready)
    let pg = format!("{base}/Microsoft.DBforPostgreSQL/flexibleServers/pg-1");
    let my = format!("{base}/Microsoft.DBforMySQL/flexibleServers/my-1");
    for (id, state, expect_ok, expected) in [
        (&pg, "Ready", true, "PostgreSQL flexible server"),
        (&my, "Ready", true, "MySQL flexible server"),
        (&pg, "Stopped", false, "needs it Ready"),
        (&my, "", false, "in an unknown state"),
    ] {
        let state = state.to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(t) = az_token(req) {
                return Ok(t);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&format!(r#"{{"properties":{{"state":"{state}"}}}}"#)));
            }
            Ok(ok("{}"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(
                AiResourceType::AzureSubscription,
                &format!("cloud reboot-instance {id}"),
            )?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{expected}: {res:?}");
        let hay = if expect_ok {
            res.stdout
        } else {
            res.error.unwrap_or_default()
        };
        assert!(hay.contains(expected), "{expected}: {hay}");
    }

    // 8. SQL Failover Group: Secondary, Primary -> partner in sub, Primary -> foreign sub, Primary -> protected partner, unknown role
    let fg = format!("{base}/Microsoft.Sql/servers/sql-a/failoverGroups/fg-1");
    let partner = format!(
        "/subscriptions/{AZURE_SUB}/resourceGroups/rg/providers/Microsoft.Sql/servers/sql-b"
    );
    let partner_fg = format!("{partner}/failoverGroups/fg-1").to_lowercase();
    for (role, p_id, protect_partner, expect_ok, expected) in [
        ("Secondary", partner.as_str(), false, true, "from its primary server sql-b to sql-a"),
        ("Primary", partner.as_str(), false, true, "sql-b/failovergroups/fg-1"),
        ("Primary", "/subscriptions/99999999-9999-4999-8999-999999999999/resourceGroups/rg/providers/Microsoft.Sql/servers/sql-b", false, false, "not in this subscription"),
        ("Primary", partner.as_str(), true, false, "protects"),
        ("Unknown", partner.as_str(), false, false, "no replication role"),
    ] {
        let body = json!({
            "properties": {
                "replicationRole": role,
                "partnerServers": [{ "id": p_id }]
            }
        })
        .to_string();
        let (rt, _) = runtime_fn(move |req| {
            if let Some(t) = az_token(req) {
                return Ok(t);
            }
            if req.method == CloudHttpMethod::Get {
                return Ok(ok(&body));
            }
            Ok(ok("{}"))
        });
        let mut cfg = mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env);
        if protect_partner {
            cfg.protected_targets = vec![partner_fg.clone()];
        }
        let res = execute_with(
            &cfg,
            &env,
            &mk_guarded(AiResourceType::AzureSubscription, &format!("cloud fail-over-database {fg}"))?,
            rt,
        )
        .await;
        assert_eq!(res.success, expect_ok, "{role}/{expected}: {res:?}");
        let hay = if expect_ok { res.stdout } else { res.error.unwrap_or_default() };
        assert!(hay.contains(expected), "{role}: {hay}");
    }
    Ok(())
}

// =================================================================================================
// Real local TCP HTTP tests for `cloud_transport` + credential providers + error formatting
// =================================================================================================

#[tokio::test]
async fn cloud_transport_direct_http_truncation_headers_timeout_and_connect_error() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("POST /slow") {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                } else if req.starts_with("GET /redirect") {
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/other\r\nContent-Length: 0\r\n\r\n",
                        )
                        .await;
                } else if req.starts_with("PUT /big") {
                    let body = "x".repeat(512);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nX-Dup: a\r\nX-Dup: b\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await;
                }
            });
        }
    });

    let transport = cloud_transport(&EnvSource::new())?;

    // 1. PUT with body, duplicate response headers joined, body truncated at max_response_bytes
    let r = transport(CloudHttpRequest {
        method: CloudHttpMethod::Put,
        url: format!("http://{addr}/big"),
        headers: vec![("X-Test".to_string(), "1".to_string())],
        body: Some("payload".to_string()),
        timeout: Duration::from_secs(2),
        max_response_bytes: 32,
    })
    .await
    .map_err(|e| e.message)?;
    assert_eq!(r.status, 200);
    assert!(r.truncated);
    assert_eq!(r.body.len(), 32);
    assert_eq!(r.header("x-dup"), "a, b");

    // 2. Redirect is NOT followed
    let r = transport(CloudHttpRequest {
        method: CloudHttpMethod::Get,
        url: format!("http://{addr}/redirect"),
        headers: vec![],
        body: None,
        timeout: Duration::from_secs(2),
        max_response_bytes: 1024,
    })
    .await
    .map_err(|e| e.message)?;
    assert_eq!(r.status, 302);

    // 3. Timeout returns CloudTransportFailureKind::Timeout and may_have_been_sent == true
    let err = transport(CloudHttpRequest {
        method: CloudHttpMethod::Post,
        url: format!("http://{addr}/slow"),
        headers: vec![],
        body: Some(String::new()),
        timeout: Duration::from_millis(50),
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected timeout")?;
    assert_eq!(err.kind, CloudTransportFailureKind::Timeout);
    assert!(err.may_have_been_sent());

    // 4. PATCH & DELETE method arms work against server
    let r = transport(CloudHttpRequest {
        method: CloudHttpMethod::Patch,
        url: format!("http://{addr}/ok"),
        headers: vec![],
        body: None,
        timeout: Duration::from_secs(2),
        max_response_bytes: 1024,
    })
    .await
    .map_err(|e| e.message)?;
    assert_eq!(r.body, "ok");

    // 5. Refused connection returns CloudTransportFailureKind::Connect
    let err = transport(CloudHttpRequest {
        method: CloudHttpMethod::Delete,
        url: "http://127.0.0.1:1/nope".to_string(),
        headers: vec![],
        body: None,
        timeout: Duration::from_secs(2),
        max_response_bytes: 1024,
    })
    .await
    .err()
    .ok_or("expected connect error")?;
    assert_eq!(err.kind, CloudTransportFailureKind::Connect);
    assert!(!err.may_have_been_sent());

    // 6. Helper edge cases: CloudHttpMethod::as_str, read_integer float/invalid, is_platform_host
    assert_eq!(CloudHttpMethod::Put.as_str(), "PUT");
    assert_eq!(CloudHttpMethod::Patch.as_str(), "PATCH");
    assert_eq!(CloudHttpMethod::Delete.as_str(), "DELETE");
    let map = json!({"f": 12.0, "frac": 12.5, "b": true})
        .as_object()
        .cloned()
        .ok_or("object")?;
    assert_eq!(read_integer(Some(&map), "f"), Some(12));
    assert_eq!(read_integer(Some(&map), "frac"), None);
    assert_eq!(read_integer(Some(&map), "b"), None);
    assert!(is_platform_host("127.0.0.1"));
    assert!(is_platform_host("[::1]"));
    assert!(is_platform_host("169.254.169.254"));
    assert!(!is_platform_host("8.8.8.8"));

    server.abort();
    Ok(())
}

#[tokio::test]
async fn cloud_credential_providers_and_api_error_helpers() -> TestResult {
    // 1. AWS credential source description & env/container validation errors
    assert_eq!(
        describe_credential_source(&EnvSource::from_pairs([(
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            "/v2/creds"
        )])),
        "the ECS task role"
    );
    assert!(describe_credential_source(&EnvSource::from_pairs([(
        "AWS_CONTAINER_CREDENTIALS_FULL_URI",
        "http://127.0.0.1/creds"
    )]))
    .contains("AWS_CONTAINER_CREDENTIALS_FULL_URI"));
    assert_eq!(
        describe_credential_source(&EnvSource::new()),
        "no credentials"
    );

    let dir = tempfile::tempdir()?;
    let tok_file = dir.path().join("auth-token");
    std::fs::write(&tok_file, "Bearer secret-tok\n")?;
    let tok_path = tok_file.display().to_string();

    // Full URI with authorization token file works end-to-end
    let full_env = EnvSource::from_pairs([
        (
            "AWS_CONTAINER_CREDENTIALS_FULL_URI",
            "http://127.0.0.1:8080/creds",
        ),
        ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", tok_path.as_str()),
    ]);
    let (rt, sent) = runtime_fn(|req| {
        if req.url.contains("127.0.0.1:8080") {
            return Ok(ok(
                r#"{"AccessKeyId":"ASIAFULL","SecretAccessKey":"s","Token":"t"}"#,
            ));
        }
        Ok(ok(STS_OK))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &full_env),
        &full_env,
        &mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert_eq!(
        sent.lock().first().and_then(|r| r.header("Authorization")),
        Some("Bearer secret-tok")
    );

    // Invalid env combinations: half-set keys, control char, bad relative URI, non-URL full URI, disallowed http host, missing token file, bad container HTTP/JSON
    let missing_file = dir.path().join("no-such-file").display().to_string();
    for (pairs, expected) in [
        (
            vec![("AWS_ACCESS_KEY_ID", "AKIAONLY")],
            "AWS_SECRET_ACCESS_KEY",
        ),
        (
            vec![("AWS_SECRET_ACCESS_KEY", "SECONLY")],
            "AWS_ACCESS_KEY_ID",
        ),
        (
            vec![
                ("AWS_ACCESS_KEY_ID", "AK\nIA"),
                ("AWS_SECRET_ACCESS_KEY", "s"),
            ],
            "control character",
        ),
        (
            vec![("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "no-leading-slash")],
            "not a path",
        ),
        (
            vec![("AWS_CONTAINER_CREDENTIALS_FULL_URI", "not a url")],
            "not a URL",
        ),
        (
            vec![("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://example.com/c")],
            "https:// URL",
        ),
        (
            vec![
                ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://127.0.0.1/c"),
                (
                    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
                    missing_file.as_str(),
                ),
            ],
            "cannot be read",
        ),
        (
            vec![
                ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://127.0.0.1/c"),
                ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "bad\r\ntok"),
            ],
            "control character",
        ),
    ] {
        let e = EnvSource::from_pairs(pairs);
        let (rt, _) = runtime_fn(|_| Ok(resp(500, r#"{"message":"fail"}"#, &[])));
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &e),
            &e,
            &mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // Container endpoint HTTP 500, missing creds fields, transport error
    for (reply, expected) in [
        (
            Ok(resp(500, r#"{"message":"denied"}"#, &[])),
            "HTTP 500: denied",
        ),
        (
            Ok(ok(r#"{"AccessKeyId":"AK"}"#)),
            "without usable credentials",
        ),
        (
            Err(CloudTransportError::new(
                CloudTransportFailureKind::Connect,
                "down",
            )),
            "did not answer",
        ),
    ] {
        let e = EnvSource::from_pairs([("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/v2/c")]);
        let (rt, _) = runtime_fn(move |_| reply.clone());
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &e),
            &e,
            &mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // 2. Azure IDENTITY_ENDPOINT + validation errors + write identity + ARM 302/401/403/500
    let az_ep_env = EnvSource::from_pairs([
        ("IDENTITY_ENDPOINT", "http://127.0.0.1:42356/msi/token"),
        ("IDENTITY_HEADER", "hdr-secret"),
        ("AZURE_CLIENT_ID", "11111111-1111-4111-8111-111111111111"),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
        ("ONEUPTIME_AI_CLOUD_OPERATIONS", "restart-service"),
        ("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "env=prod"),
    ]);
    let (rt, _) = runtime_fn(|req| {
        if req.url.starts_with("http://127.0.0.1:42356") {
            return Ok(ok(r#"{"access_token":"tok.ca","expires_in":"3599"}"#));
        }
        Ok(ok(
            r#"{"subscriptionId":"00000000-0000-4000-8000-000000000001","displayName":"Prod","state":"Enabled"}"#,
        ))
    });
    let res = execute_with(
        &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &az_ep_env),
        &az_ep_env,
        &mk_guarded(AiResourceType::AzureSubscription, "cloud whoami")?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("Container App's managed identity"));
    assert!(res.stdout.contains("Changes: allowed"));
    assert!(res.stdout.contains("Enabled changes: restart-service"));
    assert!(res.stdout.contains("Required tag: env=prod"));

    // Azure bad client id, bad IDENTITY_ENDPOINT, missing IDENTITY_HEADER, IMDS error
    for (pairs, expected) in [
        (vec![("AZURE_CLIENT_ID", "not-a-guid")], "not a client id"),
        (vec![("IDENTITY_ENDPOINT", "not a url")], "not a URL"),
        (
            vec![("IDENTITY_ENDPOINT", "http://example.com/msi")],
            "platform's identity endpoint",
        ),
        (
            vec![("IDENTITY_ENDPOINT", "http://127.0.0.1/msi")],
            "IDENTITY_HEADER",
        ),
    ] {
        let e = EnvSource::from_pairs(pairs);
        let (rt, _) = runtime_fn(|_| Ok(resp(400, r#"{"error_description":"bad"}"#, &[])));
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &e),
            &e,
            &mk_guarded(AiResourceType::AzureSubscription, "cloud whoami")?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error.as_deref().unwrap_or_default().contains(expected),
            "{expected} vs {:?}",
            res.error
        );
    }

    // 3. Direct arm_request + aws_json / aws_query / aws_rest error paths (302, 401, 403, 500, transport)
    let cmd = prepare(&mk_guarded(
        AiResourceType::AzureSubscription,
        "cloud whoami",
    )?)?;
    for (reply, expected) in [
        (Ok(resp(302, "", &[])), "redirect"),
        (
            Ok(resp(
                401,
                r#"{"error":{"code":"ExpiredAuthenticationToken","message":"exp"}}"#,
                &[],
            )),
            "did not accept",
        ),
        (
            Ok(resp(
                403,
                r#"{"error":{"code":"AuthorizationFailed","message":"no"}}"#,
                &[],
            )),
            "missing-perm-msg",
        ),
        (
            Ok(resp(
                500,
                r#"{"error":{"code":"InternalError","message":"oops"}}"#,
                &[],
            )),
            "HTTP 500",
        ),
        (
            Err(CloudTransportError::new(
                CloudTransportFailureKind::Timeout,
                "slow",
            )),
            "slow",
        ),
    ] {
        let (rt, _) = runtime_fn(move |_| reply.clone());
        let run = CloudCommandRun::new(
            rt,
            cmd.clone(),
            parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Azure),
            30_000,
            false,
        );
        let missing = |_: &str| "missing-perm-msg".to_string();
        let err = arm_request(
            &run,
            &ArmClient {
                token: "t",
                identity_name: "id",
                describe_missing_permission: &missing,
            },
            ArmRequest {
                method: CloudHttpMethod::Get,
                path: "/subscriptions/00000000-0000-4000-8000-000000000001",
                api_version: Some("2022-12-01"),
                query: &[("k", "v")],
                body: None,
                permission: "Microsoft.Resources/subscriptions/read",
            },
        )
        .await
        .err()
        .ok_or("expected arm error")?;
        assert!(err.to_string().contains(expected), "{expected} vs {err}");
    }

    // AWS json/query/rest direct error & redirect paths
    let aws_cmd = prepare(&mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?)?;
    let creds = AwsCredentials {
        access_key_id: "AK".to_string(),
        secret_access_key: "SK".to_string(),
        session_token: Some("ST".to_string()),
        source: "test".to_string(),
    };
    let missing = |p: &str| format!("no {p}");
    for (reply, expected) in [
        (Ok(resp(302, "", &[])), "redirect"),
        (
            Ok(resp(
                403,
                r#"{"__type":"AccessDeniedException","message":"no"}"#,
                &[],
            )),
            "no ecs:Test",
        ),
        (
            Ok(resp(
                400,
                r#"{"__type":"ValidationException","message":"bad"}"#,
                &[],
            )),
            "ValidationException",
        ),
        (
            Err(CloudTransportError::new(
                CloudTransportFailureKind::Reset,
                "rst",
            )),
            "rst",
        ),
    ] {
        let (rt, _) = runtime_fn(move |_| reply.clone());
        let run = CloudCommandRun::new(
            rt,
            aws_cmd.clone(),
            parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Aws),
            30_000,
            false,
        );
        let caller = AwsCaller {
            credentials: &creds,
            describe_missing_permission: &missing,
        };
        let err = aws_json(
            &run,
            &caller,
            AwsEndpoint {
                prefix: "ecs",
                region: "us-east-1",
            },
            "AmazonEC2ContainerServiceV20141113.Test",
            "1.1",
            &json!({}),
            "ecs:Test",
        )
        .await
        .err()
        .ok_or("expected aws_json error")?;
        assert!(err.to_string().contains(expected), "{expected} vs {err}");
        let err_r = aws_rest(
            &run,
            &caller,
            AwsEndpoint {
                prefix: "lambda",
                region: "us-east-1",
            },
            AwsRest {
                method: CloudHttpMethod::Get,
                segments: &["2015-03-31", "functions"],
                query: &[],
                body: None,
            },
            "ecs:Test",
        )
        .await
        .err()
        .ok_or("expected aws_rest error")?;
        assert!(
            err_r.to_string().contains(expected),
            "{expected} vs {err_r}"
        );
        let err_q = aws_query(
            &run,
            &caller,
            AwsQuery {
                signing_name: "ec2",
                region: "us-east-1",
                host: "ec2.us-east-1.amazonaws.com",
                action: "Test",
                version: "2016-11-15",
                params: vec![],
                permission: "ecs:Test",
            },
        )
        .await
        .err()
        .ok_or("expected aws_query error")?;
        assert!(!err_q.to_string().is_empty());
    }

    // 4. Dry-run refusal paths & `execute()` bad proxy refusal
    let readonly_env = EnvSource::from_pairs([
        ("AWS_ACCESS_KEY_ID", "AK"),
        ("AWS_SECRET_ACCESS_KEY", "SK"),
        ("ONEUPTIME_AI_ALLOW_WRITES", "false"),
        ("ONEUPTIME_AI_CLOUD_OPERATIONS", "scale-out"),
    ]);
    let (rt, _) = runtime_fn(|_| Ok(ok(STS_OK)));
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &readonly_env),
        &readonly_env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            "cloud dry-run restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/web",
        )?,
        rt.clone(),
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("would-be-refused"), "{}", res.stdout);

    // Dry run when operation is disabled in ONEUPTIME_AI_CLOUD_OPERATIONS
    let ops_env = aws_env(&[("ONEUPTIME_AI_CLOUD_OPERATIONS", "scale-out")]);
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &ops_env),
        &ops_env,
        &mk_guarded(
            AiResourceType::AwsAccount,
            "cloud dry-run restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/web",
        )?,
        rt,
    )
    .await;
    assert!(res.success, "{res:?}");
    assert!(res.stdout.contains("would-be-refused"), "{}", res.stdout);

    // `execute()` with invalid HTTPS_PROXY returns clean not_run error
    let bad_proxy_env = EnvSource::from_pairs([("HTTPS_PROXY", "://bad-proxy")]);
    let res = execute(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &bad_proxy_env),
        &bad_proxy_env,
        &mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        StopRequest::never(),
    )
    .await;
    assert!(!res.success);
    assert!(res
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("HTTP client"));

    // Verify CloudError Display variants for run.rs coverage
    let api_err = CloudError::Api(CloudApiError {
        status: 400,
        code: Some("Bad".to_string()),
        description: "desc".to_string(),
        is_access_denied: false,
    });
    assert_eq!(api_err.to_string(), "desc");
    assert_eq!(
        CloudError::from(CloudTransportError::new(
            CloudTransportFailureKind::Reset,
            "x"
        ))
        .to_string(),
        "x"
    );
    assert_eq!(
        CloudError::DryRunStop(BTreeMap::new()).to_string(),
        "The dry run stopped before the change's call, so nothing was sent."
    );
    assert_eq!(
        CloudError::Change {
            message: "chg".to_string(),
            answered: true,
            timed_out: false
        }
        .to_string(),
        "chg"
    );

    Ok(())
}

// =================================================================================================
// Precision coverage for cloud_ai.rs, run.rs, gcp.rs, azure.rs, aws.rs, and posture.rs
// =================================================================================================

#[tokio::test]
async fn cloud_ai_prepare_refusals_describe_failure_and_run_helpers() -> TestResult {
    // 1. `prepare()` refusals: non-cloud resource, unparseable command, catalog tier > guarded tier
    let mut non_cloud = mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?;
    non_cloud.resource_type = AiResourceType::Host;
    assert!(prepare(&non_cloud)
        .err()
        .ok_or("expected non-cloud refusal")?
        .contains("does not serve a cloud account"));

    let mut bad_cmd = mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?;
    bad_cmd.argv = vec!["cloud".to_string(), "not-a-real-op".to_string()];
    assert!(prepare(&bad_cmd)
        .err()
        .ok_or("expected bad catalog cmd")?
        .contains("cloud catalog refuses"));

    let mut downgraded = mk_guarded(
        AiResourceType::AwsAccount,
        "cloud restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/web",
    )?;
    downgraded.tier = ResourceCommandTier::Read;
    assert!(prepare(&downgraded)
        .err()
        .ok_or("expected tier mismatch")?
        .contains("in its catalog"));

    // 2. `describe_change_problem()` edge cases across AWS, Azure, and GCP
    let aws_cmd = parse_cloud_command(
        CloudProvider::Aws,
        &[
            "cloud".to_string(),
            "restart-service".to_string(),
            "arn:aws:ecs:us-east-1:123456789012:service/prod/web".to_string(),
        ],
    )?;
    let empty_ops = parse_cloud_agent_settings(
        &EnvSource::from_pairs([("ONEUPTIME_AI_CLOUD_OPERATIONS", "bogus-op")]),
        CloudProvider::Aws,
    );
    assert!(describe_change_problem(&aws_cmd, &empty_ops, AWS_ACCT)
        .ok_or("expected empty ops problem")?
        .contains("nothing it knows"));

    let bad_tag_settings = parse_cloud_agent_settings(
        &EnvSource::from_pairs([("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "=bad")]),
        CloudProvider::Aws,
    );
    assert!(describe_change_problem(&aws_cmd, &bad_tag_settings, AWS_ACCT).is_some());

    let mut no_res_cmd = aws_cmd.clone();
    no_res_cmd.resource = None;
    let default_aws = parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Aws);
    assert!(describe_change_problem(&no_res_cmd, &default_aws, AWS_ACCT)
        .ok_or("expected no resource")?
        .contains("names no resource"));

    assert!(
        describe_change_problem(&aws_cmd, &default_aws, "not-12-digits")
            .ok_or("expected bad aws account")?
            .contains("does not know which AWS account")
    );

    let mut empty_acct_cmd = aws_cmd.clone();
    if let Some(res) = empty_acct_cmd.resource.as_mut() {
        res.account_id = String::new();
    }
    assert!(
        describe_change_problem(&empty_acct_cmd, &default_aws, AWS_ACCT)
            .ok_or("expected empty resource account")?
            .contains("(none)")
    );

    let foreign_role = parse_cloud_agent_settings(
        &EnvSource::from_pairs([(
            "ONEUPTIME_AI_AWS_WRITE_ROLE_ARN",
            "arn:aws:iam::999999999999:role/OneUptimeWrite",
        )]),
        CloudProvider::Aws,
    );
    assert!(describe_change_problem(&aws_cmd, &foreign_role, AWS_ACCT)
        .ok_or("expected wrong role account")?
        .contains("account 999999999999"));

    // Azure wrong subscription & foreign write identity
    let az_cmd = parse_cloud_command(
        CloudProvider::Azure,
        &[
            "cloud".to_string(),
            "reboot-instance".to_string(),
            format!("/subscriptions/{AZURE_SUB}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm-1"),
        ],
    )?;
    let az_foreign_id = parse_cloud_agent_settings(
        &EnvSource::from_pairs([(
            "ONEUPTIME_AI_AZURE_WRITE_IDENTITY",
            "/subscriptions/99999999-9999-4999-8999-999999999999/resourceGroups/rg/providers/Microsoft.ManagedIdentity/userAssignedIdentities/w",
        )]),
        CloudProvider::Azure,
    );
    assert!(describe_change_problem(&az_cmd, &az_foreign_id, AZURE_SUB).is_some());
    let default_az = parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Azure);
    assert!(describe_change_problem(&az_cmd, &default_az, "")
        .ok_or("expected unknown sub")?
        .contains("(unknown)"));
    assert!(
        describe_change_problem(&az_cmd, &default_az, "11111111-1111-4111-8111-111111111111")
            .ok_or("expected mismatched sub")?
            .contains("acts in subscription")
    );

    // GCP write SA mismatch & empty/mismatched project
    let gcp_cmd = parse_cloud_command(
        CloudProvider::Gcp,
        &[
            "cloud".to_string(),
            "reboot-instance".to_string(),
            format!(
                "//compute.googleapis.com/projects/{GCP_PROJ}/zones/us-central1-a/instances/vm-1"
            ),
        ],
    )?;
    let gcp_foreign_sa = parse_cloud_agent_settings(
        &EnvSource::from_pairs([(
            "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
            "writer@other-project.iam.gserviceaccount.com",
        )]),
        CloudProvider::Gcp,
    );
    assert!(describe_change_problem(&gcp_cmd, &gcp_foreign_sa, GCP_PROJ)
        .ok_or("expected foreign gcp sa")?
        .contains("other-project"));
    assert!(describe_change_problem(&gcp_cmd, &gcp_foreign_sa, "")
        .ok_or("expected unknown gcp proj")?
        .contains("(unknown)"));
    let default_gcp = parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Gcp);
    assert!(describe_change_problem(&gcp_cmd, &default_gcp, "123456789012").is_none());
    assert!(describe_change_problem(&gcp_cmd, &default_gcp, "")
        .ok_or("expected unknown gcp account")?
        .contains("(unknown)"));
    assert!(
        describe_change_problem(&gcp_cmd, &default_gcp, "other-proj")
            .ok_or("expected wrong gcp proj")?
            .contains("other-proj")
    );

    // 3. `run.rs` budget exhaustion (`send`, `pause`, `tokio_sleep`, `send_within`), `change_failed`,
    // `check_required_tag`, `check_count`, `bounds_of`
    tokio_sleep()(Duration::from_millis(1)).await;
    let (rt, _) = runtime_fn(|_| Ok(ok("ok")));
    let _ = format!("{rt:?}");
    let sent = send_within(
        &rt.transport,
        CloudSend {
            method: CloudHttpMethod::Get,
            url: "https://example.invalid/ping".to_string(),
            headers: vec![],
            body: None,
        },
        Duration::from_secs(1),
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(sent.status, 200);

    let mut zero_run =
        CloudCommandRun::new(rt.clone(), aws_cmd.clone(), default_aws.clone(), 100, false);
    zero_run.deadline_ms = zero_run.runtime.now_ms() - 1;
    let err = zero_run
        .send(CloudSend {
            method: CloudHttpMethod::Get,
            url: "https://example.invalid/".to_string(),
            headers: vec![],
            body: None,
        })
        .await
        .err()
        .ok_or("expected budget exhausted")?;
    assert!(err.message.contains("time budget"));
    assert!(!zero_run.pause(10).await);

    // `change_failed` all 4 arms
    assert!(matches!(
        zero_run.change_failed(CloudError::NotRun {
            message: "already".to_string(),
            is_refusal: true,
        }),
        CloudError::NotRun {
            is_refusal: true,
            ..
        }
    ));
    assert!(matches!(
        zero_run.change_failed(CloudError::Transport(CloudTransportError::new(
            CloudTransportFailureKind::Connect,
            "refused",
        ))),
        CloudError::NotRun {
            is_refusal: false,
            ..
        }
    ));
    assert!(matches!(
        zero_run.change_failed(CloudError::Transport(CloudTransportError::new(
            CloudTransportFailureKind::Timeout,
            "timed out",
        ))),
        CloudError::Change {
            answered: false,
            timed_out: true,
            ..
        }
    ));
    assert!(matches!(
        zero_run.change_failed(CloudError::Transport(CloudTransportError::new(
            CloudTransportFailureKind::Reset,
            "reset",
        ))),
        CloudError::Change {
            answered: false,
            timed_out: false,
            ..
        }
    ));

    // `check_required_tag`: problem, None tags on AWS/GCP, missing tag
    let mut bad_tag_run =
        CloudCommandRun::new(rt.clone(), aws_cmd.clone(), bad_tag_settings, 60_000, false);
    assert!(bad_tag_run.check_required_tag(None).is_err());
    bad_tag_run.settings = parse_cloud_agent_settings(
        &EnvSource::from_pairs([("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "env=prod")]),
        CloudProvider::Aws,
    );
    assert!(bad_tag_run
        .check_required_tag(None)
        .err()
        .ok_or("expected none tags refusal")?
        .to_string()
        .contains("cannot carry one"));
    assert!(bad_tag_run
        .check_required_tag(Some(&BTreeMap::new()))
        .err()
        .ok_or("expected missing tag refusal")?
        .to_string()
        .contains("does not"));
    let gcp_tag_run = CloudCommandRun::new(
        rt.clone(),
        gcp_cmd.clone(),
        parse_cloud_agent_settings(
            &EnvSource::from_pairs([("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "env=prod")]),
            CloudProvider::Gcp,
        ),
        60_000,
        false,
    );
    assert!(gcp_tag_run
        .check_required_tag(None)
        .err()
        .ok_or("expected gcp label refusal")?
        .to_string()
        .contains("label"));

    // `check_count` for scale-out (from 0, <= current, > max) and scale-in (>= current, < min, min=0)
    let scale_out_cmd = parse_cloud_command(
        CloudProvider::Aws,
        &[
            "cloud".to_string(),
            "scale-out".to_string(),
            "arn:aws:ecs:us-east-1:123456789012:service/prod/web".to_string(),
            "--count".to_string(),
            "2".to_string(),
        ],
    )?;
    let scale_out_run = CloudCommandRun::new(
        rt.clone(),
        scale_out_cmd,
        default_aws.clone(),
        60_000,
        false,
    );
    assert!(scale_out_run
        .check_count(&bounds_of(0, "desired count", None, None, None, None))
        .is_err());
    assert!(scale_out_run
        .check_count(&bounds_of(
            2,
            "desired count",
            None,
            None,
            Some(10),
            Some("max")
        ))
        .is_err());
    assert!(scale_out_run
        .check_count(&bounds_of(
            1,
            "desired count",
            None,
            None,
            Some(1),
            Some("max")
        ))
        .is_err());

    let scale_in_cmd = parse_cloud_command(
        CloudProvider::Aws,
        &[
            "cloud".to_string(),
            "scale-in".to_string(),
            "arn:aws:ecs:us-east-1:123456789012:service/prod/web".to_string(),
            "--count".to_string(),
            "1".to_string(),
        ],
    )?;
    let scale_in_run =
        CloudCommandRun::new(rt.clone(), scale_in_cmd, default_aws.clone(), 60_000, false);
    assert!(scale_in_run
        .check_count(&bounds_of(
            1,
            "desired count",
            Some(1),
            Some("min"),
            None,
            None
        ))
        .is_err());
    assert!(scale_in_run
        .check_count(&bounds_of(
            5,
            "desired count",
            Some(2),
            Some("min"),
            None,
            None
        ))
        .is_err());
    let mut scale_in_zero = parse_cloud_command(
        CloudProvider::Aws,
        &[
            "cloud".to_string(),
            "scale-in".to_string(),
            "arn:aws:ecs:us-east-1:123456789012:service/prod/web".to_string(),
            "--count".to_string(),
            "1".to_string(),
        ],
    )?;
    scale_in_zero.flags.insert(
        "count",
        ou_resource_policy::cloud_catalog::CloudParamValue::Number(0),
    );
    let scale_in_zero_run = CloudCommandRun::new(
        rt.clone(),
        scale_in_zero,
        default_aws.clone(),
        60_000,
        false,
    );
    assert!(scale_in_zero_run
        .check_count(&bounds_of(3, "desired count", Some(0), None, None, None))
        .err()
        .ok_or("expected never 0")?
        .to_string()
        .contains("never 0"));
    // Missing --count on non-scale command
    assert!(zero_run
        .check_count(&bounds_of(2, "desired count", None, None, None, None))
        .is_err());

    // 4. `describe_failure()` timed-out / reset / unexpected failure + `finish()` truncation
    let mut cfg = mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &aws_env(&[]));
    cfg.allow_writes = false;
    cfg.allow_writes_setting = Some("false".to_string());
    cfg.writes_off_by_fixes = true;
    let env_empty_ops = aws_env(&[
        ("ONEUPTIME_AI_CLOUD_OPERATIONS", "bogus"),
        ("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "=bad"),
    ]);
    let (rt_ok, _) = runtime_fn(|_| Ok(ok(STS_OK)));
    let who = execute_with(
        &cfg,
        &env_empty_ops,
        &mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        rt_ok,
    )
    .await;
    assert!(who.success);
    assert!(who.stdout.contains("AI fixes are off"));
    assert!(who.stdout.contains("Enabled changes: none"));

    // Timeout and Reset after change_started via ECS UpdateService
    for (kind, expect_substr) in [
        (CloudTransportFailureKind::Timeout, "Killed (timeout"),
        (
            CloudTransportFailureKind::Reset,
            "failed after the change was sent",
        ),
    ] {
        let env = aws_env(&[]);
        let (rt, _) = runtime_fn(move |req| {
            if req.url.contains("sts.") {
                return Ok(ok(STS_OK));
            }
            if req
                .headers
                .iter()
                .any(|(k, v)| k == "X-Amz-Target" && v.contains("DescribeServices"))
            {
                return Ok(ok(
                    r#"{"services":[{"serviceName":"web","status":"ACTIVE","desiredCount":2,"runningCount":2,"tags":[]}]}"#,
                ));
            }
            Err(CloudTransportError::new(kind, "boom"))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(
                AiResourceType::AwsAccount,
                "cloud restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/web",
            )?,
            rt,
        )
        .await;
        assert!(!res.success);
        assert!(
            res.error
                .as_deref()
                .unwrap_or_default()
                .contains(expect_substr),
            "{expect_substr} vs {:?}",
            res.error
        );
    }

    // Large output truncation in `finish()`
    let huge_env = aws_env(&[]);
    let huge_arn = format!(
        "arn:aws:sts::123456789012:assumed-role/Agent/{}",
        "x".repeat(MAX_CLOUD_OUTPUT_BYTES + 2_000)
    );
    let huge_sts = format!(
        "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>{huge_arn}</Arn><UserId>U</UserId><Account>123456789012</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"
    );
    let (rt_big, _) = runtime_fn(move |_| Ok(ok(&huge_sts)));
    let res = execute_with(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &huge_env),
        &huge_env,
        &mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        rt_big,
    )
    .await;
    assert!(res.success);
    assert!(res.truncated);
    assert!(res.stdout.contains("[output truncated]"));

    Ok(())
}

#[tokio::test]
async fn cloud_ai_gcp_azure_aws_auth_whoami_and_posture_paths() -> TestResult {
    // 1. GCP metadata + IAM error branches (`gcp.rs`)
    let gcp_cmd = parse_cloud_command(
        CloudProvider::Gcp,
        &["cloud".to_string(), "whoami".to_string()],
    )?;
    let default_gcp = parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Gcp);

    // Transport error, non-Google header, 404, 500, truncated/empty responses
    for (res_fn, expect) in [
        (
            Box::new(|| {
                Err(CloudTransportError::new(
                    CloudTransportFailureKind::Connect,
                    "down",
                ))
            })
                as Box<dyn Fn() -> Result<CloudHttpResponse, CloudTransportError> + Send + Sync>,
            "did not answer",
        ),
        (
            Box::new(|| Ok(resp(200, "ok", &[]))),
            "not Google's metadata server",
        ),
        (
            Box::new(|| Ok(resp(404, "", &[("metadata-flavor", "Google")]))),
            "no service account attached",
        ),
        (
            Box::new(|| Ok(resp(500, "", &[("metadata-flavor", "Google")]))),
            "HTTP 500",
        ),
    ] {
        let (rt, _) = runtime_fn(move |_| res_fn());
        let run = CloudCommandRun::new(rt, gcp_cmd.clone(), default_gcp.clone(), 60_000, false);
        let err = gcp_own_token(&run).await.err().ok_or("expected meta err")?;
        assert!(err.to_string().contains(expect), "{expect} vs {err}");
    }

    // Truncated/invalid token, project-id, project-number, email, region
    let (rt_bad_vals, _) = runtime_fn(|req| {
        if req.url.ends_with("/token") {
            return Ok(resp(200, "{}", &[("metadata-flavor", "Google")]));
        }
        if req.url.ends_with("/region") {
            return Ok(resp(
                200,
                "projects/123/regions/us-central1",
                &[("metadata-flavor", "Google")],
            ));
        }
        Ok(CloudHttpResponse {
            status: 200,
            headers: BTreeMap::from([("metadata-flavor".to_string(), "Google".to_string())]),
            body: "INVALID".to_string(),
            truncated: req.url.ends_with("/email"),
        })
    });
    let bad_run = CloudCommandRun::new(
        rt_bad_vals,
        gcp_cmd.clone(),
        default_gcp.clone(),
        60_000,
        false,
    );
    assert!(gcp_own_token(&bad_run).await.is_err());
    assert!(gcp_project_id(&bad_run).await.is_err());
    assert!(gcp_project_number(&bad_run).await.is_err());
    assert!(gcp_sa_email(&bad_run).await.is_err());
    assert_eq!(gcp_region(&bad_run).await.as_deref(), Some("us-central1"));

    // Invalid region string
    let (rt_bad_reg, _) =
        runtime_fn(|_| Ok(resp(200, "notaregion", &[("metadata-flavor", "Google")])));
    let reg_run = CloudCommandRun::new(
        rt_bad_reg,
        gcp_cmd.clone(),
        default_gcp.clone(),
        60_000,
        false,
    );
    assert_eq!(gcp_region(&reg_run).await, None);

    // `generate_gcp_write_token` + `can_act_as_service_account` error arms
    for (status, body, expect) in [
        (403, r#"{"error":{"message":"denied"}}"#, "HTTP 403: denied"),
        (404, "{}", "does not exist"),
        (200, "{}", "without a token"),
        (500, "not-json", "HTTP 500: HTTP 500"),
    ] {
        let body = body.to_string();
        let (rt, _) = runtime_fn(move |_| Ok(resp(status, &body, &[])));
        let run = CloudCommandRun::new(rt, gcp_cmd.clone(), default_gcp.clone(), 60_000, false);
        let err = generate_gcp_write_token(&run, "tok", "w@p.iam.gserviceaccount.com")
            .await
            .err()
            .ok_or("expected write token err")?;
        assert!(err.to_string().contains(expect), "{expect} vs {err}");
    }
    let (rt_iam_down, _) = runtime_fn(|_| {
        Err(CloudTransportError::new(
            CloudTransportFailureKind::Connect,
            "offline",
        ))
    });
    let down_run = CloudCommandRun::new(
        rt_iam_down,
        gcp_cmd.clone(),
        default_gcp.clone(),
        60_000,
        false,
    );
    assert!(
        generate_gcp_write_token(&down_run, "tok", "w@p.iam.gserviceaccount.com")
            .await
            .is_err()
    );
    assert!(
        !can_act_as_service_account(&down_run, "tok", "w@p.iam.gserviceaccount.com")
            .await
            .0
    );

    let (rt_iam_500, _) = runtime_fn(|_| Ok(resp(500, r#"{"error":{"message":"boom"}}"#, &[])));
    let err_run = CloudCommandRun::new(
        rt_iam_500,
        gcp_cmd.clone(),
        default_gcp.clone(),
        60_000,
        false,
    );
    let (ok_act, msg_act) =
        can_act_as_service_account(&err_run, "tok", "w@p.iam.gserviceaccount.com").await;
    assert!(!ok_act && msg_act.contains("HTTP 500: boom"));

    let (rt_iam_empty, _) = runtime_fn(|_| Ok(ok(r#"{"permissions":[]}"#)));
    let empty_run = CloudCommandRun::new(
        rt_iam_empty,
        gcp_cmd.clone(),
        default_gcp.clone(),
        60_000,
        false,
    );
    let (ok_act, msg_act) =
        can_act_as_service_account(&empty_run, "tok", "w@p.iam.gserviceaccount.com").await;
    assert!(!ok_act && msg_act.contains("lacks"));

    // GCP `whoami` variants: different runs_in project, bad write SA setting, no write SA, foreign write SA, cannot sign in
    for (extra, expect) in [
        (&[][..], "Write service account: none"),
        (
            &[("ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT", "not-an-email")][..],
            "Write service account:",
        ),
        (
            &[(
                "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
                "writer-sa@other-proj.iam.gserviceaccount.com",
            )][..],
            "service account of project other-proj",
        ),
        (
            &[(
                "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
                "writer-sa@prod-project.iam.gserviceaccount.com",
            )][..],
            "may NOT ask for one",
        ),
    ] {
        let env = EnvSource::from_pairs(extra.iter().copied());
        let (rt, _) = runtime_fn(|req| {
            if req.url.ends_with("/token") {
                return Ok(resp(
                    200,
                    r#"{"access_token":"t"}"#,
                    &[("metadata-flavor", "Google")],
                ));
            }
            if req.url.ends_with("/email") {
                return Ok(resp(
                    200,
                    "a@host-proj.iam.gserviceaccount.com",
                    &[("metadata-flavor", "Google")],
                ));
            }
            if req.url.ends_with("/numeric-project-id") {
                return Ok(resp(200, "123456", &[("metadata-flavor", "Google")]));
            }
            if req.url.ends_with("/project-id") {
                return Ok(resp(200, "host-proj", &[("metadata-flavor", "Google")]));
            }
            Ok(ok(r#"{"permissions":[]}"#))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::GoogleCloudProject, GCP_PROJ, &env),
            &env,
            &mk_guarded(AiResourceType::GoogleCloudProject, "cloud whoami")?,
            rt,
        )
        .await;
        assert!(res.success, "{res:?}");
        assert!(res.stdout.contains("Runs in: project host-proj"));
        assert!(res.stdout.contains(expect), "{expect} vs {}", res.stdout);
    }

    // 2. Azure `request_managed_identity_token` + `whoami` variants (`azure.rs`)
    let az_cmd = parse_cloud_command(
        CloudProvider::Azure,
        &["cloud".to_string(), "whoami".to_string()],
    )?;
    let default_az = parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Azure);
    let (rt_az_err, _) = runtime_fn(|_| {
        Err(CloudTransportError::new(
            CloudTransportFailureKind::Connect,
            "unreachable",
        ))
    });
    let az_err_run =
        CloudCommandRun::new(rt_az_err, az_cmd.clone(), default_az.clone(), 60_000, false);
    assert!(azure_own_token(&az_err_run, &EnvSource::new())
        .await
        .err()
        .ok_or("expected imds err")?
        .to_string()
        .contains("Instance Metadata Service"));
    let ep_env = EnvSource::from_pairs([
        (
            "IDENTITY_ENDPOINT",
            "http://127.0.0.1:8080/token?existing=1",
        ),
        ("IDENTITY_HEADER", "sec"),
        ("AZURE_CLIENT_ID", "00000000-0000-4000-8000-0000000000aa"),
    ]);
    assert!(azure_own_token(&az_err_run, &ep_env)
        .await
        .err()
        .ok_or("expected endpoint err")?
        .to_string()
        .contains("managed identity endpoint did not answer"));

    // Non-200 IMDS with error_description / message / error / empty
    for (body, expect) in [
        (r#"{"error_description":"bad cred"}"#, "bad cred"),
        (r#"{"message":"no id"}"#, "no id"),
        (r#"{"error":"invalid_request"}"#, "invalid_request"),
        ("{}", "HTTP 400"),
    ] {
        let body = body.to_string();
        let (rt, _) = runtime_fn(move |_| Ok(resp(400, &body, &[])));
        let run = CloudCommandRun::new(rt, az_cmd.clone(), default_az.clone(), 60_000, false);
        let err = azure_own_token(&run, &ep_env)
            .await
            .err()
            .ok_or("expected 400 err")?;
        assert!(err.to_string().contains(expect), "{expect} vs {err}");
        assert!(err.to_string().contains("AZURE_CLIENT_ID"));
    }

    // Azure `whoami` variants: bad write identity, foreign write identity, write identity ok with oid mismatch & same-as-own, write identity fail
    let oid_same = "11111111-1111-4111-8111-111111111111";
    let jwt_payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(format!(r#"{{"oid":"{oid_same}"}}"#));
    let jwt_tok = format!("h.{jwt_payload}.s");
    let az_write_id = format!(
        "/subscriptions/{AZURE_SUB}/resourceGroups/rg/providers/Microsoft.ManagedIdentity/userAssignedIdentities/writer"
    );
    for (extra, fail_write, expect) in [
        (&[("ONEUPTIME_AI_AZURE_WRITE_IDENTITY", "bad-id")][..], false, "Write identity:"),
        (
            &[(
                "ONEUPTIME_AI_AZURE_WRITE_IDENTITY",
                "/subscriptions/99999999-9999-4999-8999-999999999999/resourceGroups/rg/providers/Microsoft.ManagedIdentity/userAssignedIdentities/w",
            )][..],
            false,
            "Write identity:",
        ),
        (
            &[
                ("ONEUPTIME_AI_AZURE_WRITE_IDENTITY", az_write_id.as_str()),
                (
                    "ONEUPTIME_AI_AZURE_WRITE_PRINCIPAL_ID",
                    "22222222-2222-4222-8222-222222222222",
                ),
            ][..],
            false,
            "is the agent's own identity as well",
        ),
        (
            &[("ONEUPTIME_AI_AZURE_WRITE_IDENTITY", az_write_id.as_str())][..],
            true,
            "can NOT sign in as it",
        ),
    ] {
        let env = EnvSource::from_pairs(extra.iter().copied());
        let jwt_tok = jwt_tok.clone();
        let (rt, _) = runtime_fn(move |req| {
            if req.url.contains("169.254.169.254") {
                if fail_write && req.url.contains("msi_res_id=") {
                    return Ok(resp(400, r#"{"error_description":"not attached"}"#, &[]));
                }
                return Ok(ok(&format!(r#"{{"access_token":"{jwt_tok}"}}"#)));
            }
            Ok(ok(r#"{"displayName":"Prod","state":"Enabled"}"#))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AzureSubscription, AZURE_SUB, &env),
            &env,
            &mk_guarded(AiResourceType::AzureSubscription, "cloud whoami")?,
            rt,
        )
        .await;
        assert!(res.success, "{res:?}");
        assert!(res.stdout.contains(expect), "{expect} vs {}", res.stdout);
    }

    // 3. AWS `whoami` variants + `aws_query` non-XML & truncated XML + `assume_aws_write_role` missing creds
    let aws_cmd = parse_cloud_command(
        CloudProvider::Aws,
        &["cloud".to_string(), "whoami".to_string()],
    )?;
    let default_aws = parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Aws);
    let (rt_html, _) = runtime_fn(|_| {
        Ok(resp(
            200,
            "not xml at all",
            &[("content-type", "text/html")],
        ))
    });
    let html_run =
        CloudCommandRun::new(rt_html, aws_cmd.clone(), default_aws.clone(), 60_000, false);
    let creds = AwsCredentials {
        access_key_id: "AK".to_string(),
        secret_access_key: "SK".to_string(),
        session_token: None,
        source: "env".to_string(),
    };
    let missing_perm = |p: &str| format!("missing {p}");
    let caller = AwsCaller {
        credentials: &creds,
        describe_missing_permission: &missing_perm,
    };
    let _ = format!("{caller:?}");
    let err_xml = aws_query(
        &html_run,
        &caller,
        AwsQuery {
            signing_name: "sts",
            region: "us-east-1",
            host: "sts.us-east-1.amazonaws.com",
            action: "GetCallerIdentity",
            version: "2011-06-15",
            params: vec![],
            permission: "sts:GetCallerIdentity",
        },
    )
    .await
    .err()
    .ok_or("expected non-xml")?;
    assert!(err_xml.to_string().contains("text/html"));

    let (rt_empty_assume, _) = runtime_fn(|_| {
        Ok(ok(
            "<AssumeRoleResponse><AssumeRoleResult/></AssumeRoleResponse>",
        ))
    });
    let assume_run = CloudCommandRun::new(rt_empty_assume, aws_cmd, default_aws, 60_000, false);
    assert!(assume_aws_write_role(
        &assume_run,
        &creds,
        "arn:aws:iam::123456789012:role/W",
        "s",
        "{}",
        None
    )
    .await
    .err()
    .ok_or("expected empty creds")?
    .to_string()
    .contains("without credentials"));

    for (extra, expect) in [
        (
            &[("ONEUPTIME_AI_AWS_WRITE_ROLE_ARN", "bad-arn")][..],
            "Write role:",
        ),
        (
            &[(
                "ONEUPTIME_AI_AWS_WRITE_ROLE_ARN",
                "arn:aws:iam::999999999999:role/W",
            )][..],
            "role of account 999999999999",
        ),
        (
            &[(
                "ONEUPTIME_AI_AWS_WRITE_ROLE_ARN",
                "arn:aws:iam::123456789012:role/W",
            )][..],
            "could NOT assume it",
        ),
    ] {
        let env = aws_env(extra);
        let (rt, _) = runtime_fn(|req| {
            if req
                .body
                .as_deref()
                .unwrap_or_default()
                .contains("Action=AssumeRole")
            {
                return Ok(resp(403, "<ErrorResponse><Error><Code>AccessDenied</Code><Message>no</Message></Error></ErrorResponse>", &[]));
            }
            Ok(ok(STS_OK))
        });
        let res = execute_with(
            &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &env),
            &env,
            &mk_guarded(AiResourceType::AwsAccount, "cloud whoami")?,
            rt,
        )
        .await;
        assert!(res.success, "{res:?}");
        assert!(res.stdout.contains(expect), "{expect} vs {}", res.stdout);
    }

    // 4. `posture.rs` probes: bad proxy, non-cloud config, Azure failure & host, GCP K_SERVICE + region
    let bad_proxy = EnvSource::from_pairs([("HTTPS_PROXY", "://bad")]);
    let p = probe_posture(
        &mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &bad_proxy),
        &bad_proxy,
    )
    .await;
    assert!(!p.reachable);
    let mut non_cloud_cfg = mk_cfg(AiResourceType::AwsAccount, AWS_ACCT, &bad_proxy);
    non_cloud_cfg.resource_type = Some(AiResourceType::Host);
    let (rt_noop, _) = runtime_fn(|_| Ok(ok("{}")));
    let p_nc = probe_posture_with(&non_cloud_cfg, &EnvSource::new(), rt_noop.clone()).await;
    assert!(!p_nc.reachable);

    // Azure posture failure + azure_host + write identity elsewhere
    let az_posture_env = EnvSource::from_pairs([
        ("CONTAINER_APP_NAME", "ou-agent"),
        (
            "ONEUPTIME_AI_AZURE_WRITE_IDENTITY",
            "/subscriptions/99999999-9999-4999-8999-999999999999/resourceGroups/rg/providers/Microsoft.ManagedIdentity/userAssignedIdentities/w",
        ),
    ]);
    let (rt_az_fail, _) = runtime_fn(|_| Ok(resp(500, "{}", &[])));
    let p_az = probe_posture_with(
        &mk_cfg(
            AiResourceType::AzureSubscription,
            AZURE_SUB,
            &az_posture_env,
        ),
        &az_posture_env,
        rt_az_fail,
    )
    .await;
    assert!(!p_az.reachable);
    assert!(p_az
        .reach_error
        .as_deref()
        .unwrap_or_default()
        .contains("could not read its subscription"));

    // GCP posture with K_SERVICE + region + write SA
    let gcp_posture_env = EnvSource::from_pairs([
        ("K_SERVICE", "ou-cloud-agent"),
        (
            "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
            "writer@prod-project.iam.gserviceaccount.com",
        ),
    ]);
    let (rt_gcp_ok, _) = runtime_fn(|req| {
        if req.url.ends_with("/token") {
            return Ok(resp(
                200,
                r#"{"access_token":"t"}"#,
                &[("metadata-flavor", "Google")],
            ));
        }
        if req.url.ends_with("/project-id") {
            return Ok(resp(200, GCP_PROJ, &[("metadata-flavor", "Google")]));
        }
        if req.url.ends_with("/numeric-project-id") {
            return Ok(resp(200, "123456", &[("metadata-flavor", "Google")]));
        }
        if req.url.ends_with("/email") {
            return Ok(resp(
                200,
                "a@prod-project.iam.gserviceaccount.com",
                &[("metadata-flavor", "Google")],
            ));
        }
        if req.url.ends_with("/region") {
            return Ok(resp(
                200,
                "projects/123456/regions/us-east1",
                &[("metadata-flavor", "Google")],
            ));
        }
        Ok(ok("{}"))
    });
    let p_gcp = probe_posture_with(
        &mk_cfg(
            AiResourceType::GoogleCloudProject,
            GCP_PROJ,
            &gcp_posture_env,
        ),
        &gcp_posture_env,
        rt_gcp_ok,
    )
    .await;
    assert!(p_gcp.reachable, "{p_gcp:?}");
    assert!(p_gcp
        .protected_targets
        .iter()
        .any(|t| t.contains("ou-cloud-agent")));

    Ok(())
}

#[tokio::test]
async fn describe_failure_unexpected_errors_and_write_identity_token_failures() -> TestResult {
    // 1. Unexpected CloudError variant before and after change_started.
    let guarded = mk_guarded(
        AiResourceType::AwsAccount,
        "cloud reboot-instance arn:aws:ec2:us-east-1:123456789012:instance/i-0123456789abcdef0",
    )?;
    let cmd = prepare(&guarded)?;
    let settings = parse_cloud_agent_settings(&EnvSource::new(), CloudProvider::Aws);
    let (rt, _) = runtime_fn(|_| Ok(ok("{}")));
    let mut run = CloudCommandRun::new(rt, cmd, settings, 30_000, false);
    let unexpected = CloudError::Api(CloudApiError {
        status: 500,
        code: Some("InternalFailure".to_string()),
        description: "unexpected upstream fault".to_string(),
        is_access_denied: false,
    });

    let before = describe_failure(&guarded, &run, &unexpected);
    assert!(!before.success);
    assert_eq!(before.exit_code, -1);
    assert!(before.stdout.is_empty());
    assert!(before
        .error
        .as_deref()
        .is_some_and(|e| e.contains("failed while running")));

    run.change_started = true;
    run.replaced = Some(BTreeMap::from([(
        "state".to_string(),
        "running".to_string(),
    )]));
    let after = describe_failure(&guarded, &run, &unexpected);
    assert!(!after.success);
    assert_eq!(after.exit_code, -1);
    assert!(after
        .stdout
        .contains("The change may have been carried out"));

    // 2. AzureChange::new when write identity token acquisition fails.
    let az_write_id = format!(
        "/subscriptions/{AZURE_SUB}/resourceGroups/rg/providers/Microsoft.ManagedIdentity/userAssignedIdentities/writer-mi"
    );
    let az_env = EnvSource::from_pairs([
        ("ONEUPTIME_AI_CLOUD_OPERATIONS", "reboot-instance"),
        ("ONEUPTIME_AI_AZURE_WRITE_IDENTITY", az_write_id.as_str()),
    ]);
    let az_cmd = parse_cloud_command(
        CloudProvider::Azure,
        &[
            "cloud".to_string(),
            "reboot-instance".to_string(),
            format!(
                "/subscriptions/{AZURE_SUB}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm-1"
            ),
        ],
    )?;
    let az_settings = parse_cloud_agent_settings(&az_env, CloudProvider::Azure);
    let (rt_az_fail, _) = runtime_fn(|_| {
        Ok(resp(
            400,
            r#"{"error_description":"identity not assigned"}"#,
            &[],
        ))
    });
    let mut az_run = CloudCommandRun::new(rt_az_fail, az_cmd, az_settings, 30_000, false);
    let check_target = |_: &str| None;
    let az_err = azure_change::AzureChange::new(&mut az_run, &az_env, AZURE_SUB, &check_target)
        .await
        .err()
        .ok_or("expected azure write identity token failure")?;
    assert!(
        az_err
            .to_string()
            .contains("to sign in as the write identity writer-mi"),
        "unexpected azure error: {az_err}"
    );

    // 3. GcpChange::new when generate_gcp_write_token fails.
    let gcp_writer = "writer@prod-project.iam.gserviceaccount.com";
    let gcp_env = EnvSource::from_pairs([
        ("ONEUPTIME_AI_CLOUD_OPERATIONS", "reboot-instance"),
        ("ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT", gcp_writer),
    ]);
    let gcp_cmd = parse_cloud_command(
        CloudProvider::Gcp,
        &[
            "cloud".to_string(),
            "reboot-instance".to_string(),
            format!(
                "//compute.googleapis.com/projects/{GCP_PROJ}/zones/us-central1-a/instances/vm-1"
            ),
        ],
    )?;
    let gcp_settings = parse_cloud_agent_settings(&gcp_env, CloudProvider::Gcp);
    let (rt_gcp_fail, _) = runtime_fn(|req| {
        if let Some(meta) = gcp_metadata_reply(req) {
            return Ok(meta);
        }
        Ok(resp(
            403,
            r#"{"error":{"status":"PERMISSION_DENIED","message":"caller lacks tokenCreator"}}"#,
            &[],
        ))
    });
    let mut gcp_run = CloudCommandRun::new(rt_gcp_fail, gcp_cmd, gcp_settings, 30_000, false);
    let gcp_err = gcp_change::GcpChange::new(&mut gcp_run, GCP_PROJ)
        .await
        .err()
        .ok_or("expected gcp write token failure")?;
    assert!(
        gcp_err
            .to_string()
            .contains("to sign in as the write service account"),
        "unexpected gcp error: {gcp_err}"
    );
    Ok(())
}
