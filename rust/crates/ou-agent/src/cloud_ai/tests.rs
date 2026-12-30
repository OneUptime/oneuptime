//! The Cloud AI agent's executor, against a fake of each cloud that records every request.

mod coverage;

use super::http::{CloudHttpRequest, CloudHttpResponse, CloudTransport, CloudTransportFuture};
use super::run::CloudRuntime;
use super::*;
use crate::resource_ai::{evaluate_resource_argv, GuardedCommand, PrepareGuard, ResourceAiConfig};
use ou_resource_policy::{tokenize_resource_command, AiResourceType};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A fake cloud: every request it was sent, and what it answers each with.
struct FakeCloud {
    sent: Arc<Mutex<Vec<CloudHttpRequest>>>,
    runtime: CloudRuntime,
}

fn answer(status: u16, body: &str, headers: &[(&str, &str)]) -> CloudHttpResponse {
    CloudHttpResponse {
        status,
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect::<BTreeMap<_, _>>(),
        body: body.to_string(),
        truncated: false,
    }
}

fn fake_cloud(
    answers: impl Fn(&CloudHttpRequest) -> CloudHttpResponse + Send + Sync + 'static,
) -> FakeCloud {
    let sent: Arc<Mutex<Vec<CloudHttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&sent);
    let answers = Arc::new(answers);
    let transport: CloudTransport =
        Arc::new(move |request: CloudHttpRequest| -> CloudTransportFuture {
            recorded.lock().push(request.clone());
            let answer = answers(&request);
            Box::pin(async move { Ok(answer) })
        });
    FakeCloud {
        sent,
        runtime: CloudRuntime {
            transport,
            // 2015-08-30T12:36:00Z, so a signature is the same every run.
            now_ms: Arc::new(|| 1_440_938_160_000),
            sleep: Arc::new(|_| Box::pin(async {})),
            user_agent: "oneuptime-resource-ai-agent/test".to_string(),
            stop: StopRequest::never(),
        },
    }
}

fn guarded(resource_type: AiResourceType, command: &str) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(command)?;
    let policy = evaluate_resource_argv(resource_type, &argv);
    Ok(GuardedCommand {
        resource_type,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 30_000,
    })
}

fn config(resource_type: AiResourceType, identifier: &str, env: &EnvSource) -> ResourceAiConfig {
    let mut config = ResourceAiConfig::from_env(env, Some(resource_type));
    config.resource_identifier = identifier.to_string();
    config
}

const STS_IDENTITY: &str = "<GetCallerIdentityResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><GetCallerIdentityResult><Arn>arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgent/task</Arn><UserId>AROA:task</UserId><Account>123456789012</Account></GetCallerIdentityResult></GetCallerIdentityResponse>";

const STS_ASSUMED: &str = "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIAWRITE</AccessKeyId><SecretAccessKey>write-secret</SecretAccessKey><SessionToken>write-token</SessionToken><Expiration>2015-08-30T12:51:00Z</Expiration></Credentials><AssumedRoleUser><Arn>arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgentWrite/oneuptime-ai-whoami-1</Arn></AssumedRoleUser></AssumeRoleResult></AssumeRoleResponse>";

fn body_of(request: &CloudHttpRequest) -> &str {
    request.body.as_deref().unwrap_or_default()
}

#[tokio::test]
async fn test_connection_on_aws_asks_sts_who_the_agent_is_and_whether_its_write_role_can_be_assumed(
) -> TestResult {
    let env = EnvSource::from_pairs([
        ("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE"),
        (
            "AWS_SECRET_ACCESS_KEY",
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        ),
        (
            "ONEUPTIME_AI_AWS_WRITE_ROLE_ARN",
            "arn:aws:iam::123456789012:role/OneUptimeAiAgentWrite",
        ),
    ]);
    let cloud = fake_cloud(|request| {
        if body_of(request).contains("Action=AssumeRole") {
            answer(200, STS_ASSUMED, &[("content-type", "text/xml")])
        } else {
            answer(200, STS_IDENTITY, &[("content-type", "text/xml")])
        }
    });
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    assert_eq!(result.exit_code, 0);
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(
        lines.first(),
        Some(&"oneuptime-write-path: {\"state\":\"usable\"}")
    );
    assert_eq!(lines.get(1), Some(&"Cloud: AWS"));
    assert!(lines.contains(&"Account: 123456789012"), "{lines:?}");
    assert!(lines.contains(&"Signed in as: arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgent/task (the access key in AWS_ACCESS_KEY_ID)"), "{lines:?}");
    assert!(lines.iter().any(|line| line.starts_with("Write role: arn:aws:iam::123456789012:role/OneUptimeAiAgentWrite, assumed for each change") && line.contains("(the agent can assume it, as arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgentWrite/oneuptime-ai-whoami-1)")), "{lines:?}");
    assert!(
        lines.contains(
            &"Changes: not allowed: the agent is read-only (ONEUPTIME_AI_ALLOW_WRITES is not set)"
        ),
        "{lines:?}"
    );
    assert!(!result.stdout.contains("write-secret") && !result.stdout.contains("EXAMPLEKEY"));

    // Exactly two calls, both to STS's global endpoint, signed, and the write role's session may
    // do nothing.
    let sent = cloud.sent.lock().clone();
    assert_eq!(sent.len(), 2, "{sent:?}");
    for request in &sent {
        assert_eq!(request.url, "https://sts.amazonaws.com/");
        assert!(request
            .header("Authorization")
            .is_some_and(|value| value.starts_with(
                "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/sts/aws4_request"
            )));
        assert_eq!(request.header("X-Amz-Date"), Some("20150830T123600Z"));
        assert_eq!(request.header("Accept"), Some("application/xml"));
    }
    assert_eq!(
        body_of(&sent[0]),
        "Action=GetCallerIdentity&Version=2011-06-15"
    );
    let assume = body_of(&sent[1]);
    assert!(assume.starts_with("Action=AssumeRole&Version=2011-06-15&RoleArn=arn%3Aaws%3Aiam%3A%3A123456789012%3Arole%2FOneUptimeAiAgentWrite&RoleSessionName=oneuptime-ai-whoami-"), "{assume}");
    assert!(assume.contains("&DurationSeconds=900&Policy=%7B%22Version%22%3A%222012-10-17%22%2C%22Statement%22%3A%5B%7B%22Sid%22%3A%22OneUptimeAiNothing%22%2C%22Effect%22%3A%22Deny%22"), "{assume}");
    Ok(())
}

#[tokio::test]
async fn test_connection_on_aws_says_when_every_change_would_fail() -> TestResult {
    // Credentials of another account and no write role: unusable.
    let env = EnvSource::from_pairs([
        (
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            "/v2/credentials/abc",
        ),
        ("AWS_REGION", "eu-west-1"),
    ]);
    let cloud = fake_cloud(|request| {
        if request.url.starts_with("http://169.254.170.2/") {
            answer(
                200,
                "{\"AccessKeyId\":\"ASIATASK\",\"SecretAccessKey\":\"task-secret\",\"Token\":\"task-token\",\"Expiration\":\"2015-08-30T18:00:00Z\",\"RoleArn\":\"arn:aws:iam::210987654321:role/Agent\"}",
                &[],
            )
        } else {
            answer(
                200,
                &STS_IDENTITY.replace("123456789012", "210987654321"),
                &[],
            )
        }
    });
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    assert!(result.stdout.starts_with(
        "oneuptime-write-path: {\"state\":\"unusable\",\"problem\":\"another-account\"}\n"
    ));
    assert!(result.stdout.contains("Warning: these credentials are for account 210987654321, not 123456789012, so every change is refused."));
    let sent = cloud.sent.lock().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].url, "http://169.254.170.2/v2/credentials/abc");
    assert_eq!(sent[1].url, "https://sts.eu-west-1.amazonaws.com/");
    assert!(sent[1].header("X-Amz-Security-Token") == Some("task-token"));

    // STS refusing the credentials: nothing ran, and the message says so (through the output
    // redactor, which reads "AWS_ACCESS_KEY_ID: they" as a credential, as Node's did).
    let refusing = fake_cloud(|_| {
        answer(
            403,
            "<ErrorResponse><Error><Code>InvalidClientTokenId</Code><Message>The security token included in the request is invalid.</Message></Error></ErrorResponse>",
            &[],
        )
    });
    let env = EnvSource::from_pairs([
        ("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE"),
        ("AWS_SECRET_ACCESS_KEY", "s"),
    ]);
    let failed = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        refusing.runtime.clone(),
    )
    .await;
    assert!(!failed.success);
    assert_eq!(failed.exit_code, -1);
    assert!(failed.stdout.is_empty());
    assert_eq!(
        failed.error.as_deref(),
        Some("The agent could not ask AWS who the agent is (STS GetCallerIdentity), so nothing was changed: AWS refused sts:GetCallerIdentity (HTTP 403 InvalidClientTokenId): The security token included in the request is invalid. AWS did not accept the credentials of the access key in AWS_ACCESS_KEY_ID: [redacted] may have expired, or the agent's clock may be off.")
    );

    // No credentials at all: never a request.
    let none = fake_cloud(|_| answer(500, "", &[]));
    let env = EnvSource::new();
    let failed = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(AiResourceType::AwsAccount, "cloud whoami")?,
        none.runtime.clone(),
    )
    .await;
    assert!(failed
        .error
        .as_deref()
        .is_some_and(|error| error.contains("The agent has no AWS credentials to sign with")));
    assert!(none.sent.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn test_connection_on_azure_reads_the_subscription_and_signs_in_as_the_write_identity(
) -> TestResult {
    let token = |oid: &str| {
        use base64::Engine as _;
        format!(
            "h.{}.s",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(format!("{{\"oid\":\"{oid}\"}}"))
        )
    };
    let own = token("11111111-1111-1111-1111-111111111111");
    let write = token("22222222-2222-2222-2222-222222222222");
    let subscription = "00000000-0000-4000-8000-000000000001";
    let identity = format!("/subscriptions/{subscription}/resourceGroups/OneUptime-AI-Agent/providers/Microsoft.ManagedIdentity/userAssignedIdentities/oneuptime-ai-agent-write");
    let env = EnvSource::from_pairs([("ONEUPTIME_AI_AZURE_WRITE_IDENTITY", identity.as_str())]);
    let (own_answer, write_answer) = (own.clone(), write.clone());
    let cloud = fake_cloud(move |request| {
        if request.url.starts_with("http://169.254.169.254/") {
            let token = if request.url.contains("msi_res_id=") {
                &write_answer
            } else {
                &own_answer
            };
            answer(
                200,
                &format!("{{\"access_token\":\"{token}\",\"expires_in\":\"3599\"}}"),
                &[],
            )
        } else {
            answer(
                200,
                "{\"subscriptionId\":\"00000000-0000-4000-8000-000000000001\",\"displayName\":\"Production\",\"state\":\"Enabled\"}",
                &[],
            )
        }
    });
    let result = execute_with(
        &config(AiResourceType::AzureSubscription, subscription, &env),
        &env,
        &guarded(AiResourceType::AzureSubscription, "cloud whoami")?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(
        lines.first(),
        Some(&"oneuptime-write-path: {\"state\":\"usable\"}")
    );
    assert!(
        lines.contains(&"Subscription: 00000000-0000-4000-8000-000000000001 (Production), Enabled"),
        "{lines:?}"
    );
    assert!(lines.contains(
        &"Signed in as: the managed identity of the machine it runs on (IMDS), system-assigned"
    ));
    assert!(lines.contains(&"Write identity: oneuptime-ai-agent-write (resource group oneuptime-ai-agent), which the agent signs in as for each change (the agent can sign in as it, as object id 22222222-2222-2222-2222-222222222222)"), "{lines:?}");
    assert!(!result.stdout.contains(&own) && !result.stdout.contains(&write));
    let sent = cloud.sent.lock().clone();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(
        sent[0].url,
        "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource=https%3A%2F%2Fmanagement.azure.com%2F"
    );
    assert_eq!(sent[0].header("Metadata"), Some("true"));
    assert_eq!(
        sent[1].url,
        "https://management.azure.com/subscriptions/00000000-0000-4000-8000-000000000001?api-version=2022-12-01"
    );
    assert_eq!(
        sent[1].header("Authorization"),
        Some(format!("Bearer {own}").as_str())
    );
    assert!(sent[2].url.contains("&msi_res_id=%2Fsubscriptions%2F00000000-0000-4000-8000-000000000001%2FresourceGroups%2FOneUptime-AI-Agent%2F"));
    Ok(())
}

#[tokio::test]
async fn test_connection_on_google_cloud_reads_the_metadata_server_and_asks_iam_about_the_write_account(
) -> TestResult {
    let env = EnvSource::from_pairs([(
        "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
        "oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com",
    )]);
    let google = [("metadata-flavor", "Google")];
    let cloud = fake_cloud(move |request| {
        let path = request
            .url
            .rsplit("/computeMetadata/v1/")
            .next()
            .unwrap_or_default();
        match path {
            "instance/service-accounts/default/token" => answer(
                200,
                "{\"access_token\":\"ya29.own\",\"expires_in\":3599}",
                &google,
            ),
            "instance/service-accounts/default/email" => answer(
                200,
                "oneuptime-ai-agent@prod-project.iam.gserviceaccount.com",
                &google,
            ),
            "project/numeric-project-id" => answer(200, "123456789012", &google),
            "project/project-id" => answer(200, "prod-project", &google),
            _ => answer(
                200,
                "{\"permissions\":[\"iam.serviceAccounts.getAccessToken\"]}",
                &[],
            ),
        }
    });
    let result = execute_with(
        &config(AiResourceType::GoogleCloudProject, "prod-project", &env),
        &env,
        &guarded(AiResourceType::GoogleCloudProject, "cloud whoami")?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(
        lines.first(),
        Some(&"oneuptime-write-path: {\"state\":\"usable\"}")
    );
    assert!(
        lines.contains(&"Project: prod-project (number 123456789012)"),
        "{lines:?}"
    );
    assert!(lines.contains(&"Signed in as: the service account oneuptime-ai-agent@prod-project.iam.gserviceaccount.com"));
    assert!(lines.contains(&"Write service account: oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com, whose token the agent asks for each change, for 15 minutes (the agent may ask for one: the agent's own account holds iam.serviceAccounts.getAccessToken on it)"), "{lines:?}");
    let sent = cloud.sent.lock().clone();
    assert_eq!(sent.len(), 5, "{sent:?}");
    assert!(sent
        .iter()
        .take(4)
        .all(|request| request.header("Metadata-Flavor") == Some("Google")));
    assert_eq!(
        sent[4].url,
        "https://iam.googleapis.com/v1/projects/-/serviceAccounts/oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com:testIamPermissions"
    );
    assert_eq!(sent[4].header("Authorization"), Some("Bearer ya29.own"));

    // What answers without Google's header is not believed.
    let impostor = fake_cloud(|_| answer(200, "{\"access_token\":\"x\"}", &[]));
    let failed = execute_with(
        &config(AiResourceType::GoogleCloudProject, "prod-project", &env),
        &env,
        &guarded(AiResourceType::GoogleCloudProject, "cloud whoami")?,
        impostor.runtime.clone(),
    )
    .await;
    assert!(!failed.success);
    assert!(
        failed
            .error
            .as_deref()
            .is_some_and(|error| error.contains("is not Google's metadata server")),
        "{failed:?}"
    );
    assert_eq!(impostor.sent.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_cloud_agent_sends_nothing_for_a_read_which_runs_on_oneuptime() -> TestResult {
    for (resource_type, identifier, commands) in [
        (
            AiResourceType::AwsAccount,
            "123456789012",
            vec!["cloud describe arn:aws:ecs:us-east-1:123456789012:service/prod/web"],
        ),
        (
            AiResourceType::AzureSubscription,
            "00000000-0000-4000-8000-000000000001",
            vec![
                "cloud read-logs /subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/prod/providers/Microsoft.Web/sites/web",
            ],
        ),
        (
            AiResourceType::GoogleCloudProject,
            "prod-project",
            vec![
                "cloud quota-usage //run.googleapis.com/projects/prod-project/locations/us-central1/services/web",
            ],
        ),
    ] {
        let env = EnvSource::from_pairs([("ONEUPTIME_AI_ALLOW_WRITES", "true")]);
        let cloud = fake_cloud(|_| answer(200, "{}", &[]));
        for command in commands {
            let result = execute_with(
                &config(resource_type, identifier, &env),
                &env,
                &guarded(resource_type, command)?,
                cloud.runtime.clone(),
            )
            .await;
            let error = result.error.clone().unwrap_or_default();
            assert!(!result.success && result.stdout.is_empty(), "{command}: {result:?}");
            assert!(error.starts_with("Refused by the Cloud AI agent: "), "{command}: {error}");
            assert!(
                error.contains("runs on OneUptime through the account's read-only connection")
                    || error.contains("it does not carry the calls that make cloud"),
                "{command}: {error}"
            );
        }
        assert!(cloud.sent.lock().is_empty(), "{resource_type:?}: {:?}", cloud.sent.lock());
    }
    Ok(())
}

const ECS_SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";

/// A fake AWS account with one ECS service, `web` in cluster `prod`, running 2 tasks of
/// `web:41`, scalable between 1 and 6. `update` says what UpdateService answers.
fn fake_aws(update: (u16, &'static str)) -> FakeCloud {
    fake_cloud(move |request| {
        let target = request.header("X-Amz-Target").unwrap_or_default();
        let body = body_of(request);
        if body.contains("Action=GetCallerIdentity") {
            return answer(200, STS_IDENTITY, &[]);
        }
        if body.contains("Action=AssumeRole") {
            return answer(200, STS_ASSUMED, &[]);
        }
        match target {
            "AmazonEC2ContainerServiceV20141113.DescribeServices" => answer(
                200,
                "{\"services\":[{\"serviceName\":\"web\",\"serviceArn\":\"arn:aws:ecs:us-east-1:123456789012:service/prod/web\",\"status\":\"ACTIVE\",\"desiredCount\":2,\"runningCount\":2,\"taskDefinition\":\"arn:aws:ecs:us-east-1:123456789012:task-definition/web:41\",\"tags\":[{\"key\":\"team\",\"value\":\"ops\"}]}],\"failures\":[]}",
                &[],
            ),
            "AnyScaleFrontendService.DescribeScalableTargets" => answer(
                200,
                "{\"ScalableTargets\":[{\"ResourceId\":\"service/prod/web\",\"MinCapacity\":1,\"MaxCapacity\":6}]}",
                &[],
            ),
            "AmazonEC2ContainerServiceV20141113.UpdateService" => answer(update.0, update.1, &[]),
            _ => answer(404, "{\"__type\":\"UnknownOperationException\"}", &[]),
        }
    })
}

fn writable_aws_env(extra: &[(&'static str, &'static str)]) -> EnvSource {
    let mut pairs = vec![
        ("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE"),
        (
            "AWS_SECRET_ACCESS_KEY",
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        ),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
    ];
    pairs.extend_from_slice(extra);
    EnvSource::from_pairs(pairs)
}

fn targets_of(sent: &[CloudHttpRequest]) -> Vec<String> {
    sent.iter()
        .map(|request| {
            request
                .header("X-Amz-Target")
                .map(str::to_string)
                .unwrap_or_else(|| {
                    body_of(request)
                        .split('&')
                        .next()
                        .unwrap_or_default()
                        .to_string()
                })
        })
        .collect()
}

#[tokio::test]
async fn an_aws_change_reads_what_it_replaces_makes_its_one_call_and_says_how_to_undo_it(
) -> TestResult {
    let env = writable_aws_env(&[]);
    let cloud = fake_aws((
        200,
        "{\"service\":{\"deployments\":[{\"id\":\"ecs-svc/1\",\"status\":\"PRIMARY\"}]}}",
    ));
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(
            AiResourceType::AwsAccount,
            &format!("cloud scale-out {ECS_SERVICE} --count 4"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    assert_eq!(result.exit_code, 0);
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(
        lines.first(),
        Some(&"oneuptime-replaced-value: {\"count\":\"2\"}")
    );
    assert!(
        lines.contains(
            &"ECS service web in cluster prod: desired count 2 \u{2192} 4 (it runs 2 now)."
        ),
        "{lines:?}"
    );
    assert!(lines.contains(&"API call: ecs:UpdateService with desiredCount (desiredCount=4), in us-east-1, as arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgent/task (the agent's own credentials, as ONEUPTIME_AI_AWS_WRITE_ROLE_ARN is not set)."), "{lines:?}");
    assert_eq!(lines.last(), Some(&"To undo it: cloud scale-in arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 2"));
    let sent = cloud.sent.lock().clone();
    assert_eq!(
        targets_of(&sent),
        [
            "Action=GetCallerIdentity",
            "AmazonEC2ContainerServiceV20141113.DescribeServices",
            "AnyScaleFrontendService.DescribeScalableTargets",
            "AmazonEC2ContainerServiceV20141113.UpdateService",
        ]
    );
    let update = sent.last().map(body_of).unwrap_or_default();
    let update: serde_json::Value = serde_json::from_str(update)?;
    assert_eq!(
        update,
        serde_json::json!({"cluster": "prod", "service": "web", "desiredCount": 4})
    );
    assert_eq!(
        sent.last().map(|request| request.url.as_str()),
        Some("https://ecs.us-east-1.amazonaws.com/")
    );

    // Out of bounds: refused before the change call.
    let cloud = fake_aws((200, "{}"));
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(
            AiResourceType::AwsAccount,
            &format!("cloud scale-out {ECS_SERVICE} --count 9"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(!result.success && result.stdout.is_empty());
    assert_eq!(
        result.error.as_deref(),
        Some("Refused by the Cloud AI agent: --count 9 is above 6, the most the ECS service may run (the maximum of its scalable target in Application Auto Scaling), so nothing was changed.")
    );
    assert!(!targets_of(&cloud.sent.lock())
        .iter()
        .any(|target| target.ends_with("UpdateService")));

    // An error answer to the change call: it ran, exit code 1, and the value it would have
    // replaced is kept.
    let cloud = fake_aws((
        400,
        "{\"__type\":\"InvalidParameterException\",\"message\":\"nope\"}",
    ));
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(
            AiResourceType::AwsAccount,
            &format!("cloud scale-out {ECS_SERVICE} --count 3"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(!result.success);
    assert_eq!(result.exit_code, 1);
    assert!(result.stdout.starts_with("oneuptime-replaced-value: {\"count\":\"2\"}\nAWS refused ecs:UpdateService (HTTP 400 InvalidParameterException): nope."), "{}", result.stdout);
    assert_eq!(
        result.error.as_deref(),
        Some("Exit code 1: AWS refused ecs:UpdateService (HTTP 400 InvalidParameterException): nope.")
    );
    Ok(())
}

#[tokio::test]
async fn an_aws_dry_run_makes_the_reads_of_its_change_and_never_its_call() -> TestResult {
    let role = "arn:aws:iam::123456789012:role/OneUptimeAiAgentWrite";
    let env = writable_aws_env(&[("ONEUPTIME_AI_AWS_WRITE_ROLE_ARN", role)]);
    let cloud = fake_aws((200, "{}"));
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(
            AiResourceType::AwsAccount,
            &format!("cloud dry-run roll-back-service {ECS_SERVICE} --to web:40"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    // The family's revisions are listed by ListTaskDefinitions, which this fake does not know:
    // the dry run cannot finish, and says so.
    assert!(!result.success, "{result:?}");
    assert!(result.error.as_deref().is_some_and(|error| error.starts_with("The dry run of cloud roll-back-service arn:aws:ecs:us-east-1:123456789012:service/prod/web --to web:40 could not be finished, and nothing was changed: ")), "{result:?}");

    let cloud = fake_aws((200, "{}"));
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(
            AiResourceType::AwsAccount,
            &format!("cloud dry-run scale-in {ECS_SERVICE} --count 1"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "oneuptime-dry-run: {\"verdict\":\"would-run\"}",
            "oneuptime-replaced-value: {\"count\":\"2\"}",
            "Dry run: nothing was changed. cloud scale-in arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 1 would run, replacing count 2.",
            "It would make ecs:UpdateService with desiredCount, and nothing else.",
            "To undo it: cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 2",
        ]
    );
    let sent = cloud.sent.lock().clone();
    assert_eq!(
        targets_of(&sent),
        [
            "Action=AssumeRole",
            "AmazonEC2ContainerServiceV20141113.DescribeServices",
            "AnyScaleFrontendService.DescribeScalableTargets",
        ]
    );
    // Its session of the write role only reads.
    let assume = sent.first().map(body_of).unwrap_or_default();
    assert!(
        assume.contains("RoleSessionName=oneuptime-ai-dry-run-scale-in-"),
        "{assume}"
    );
    assert!(
        !assume.contains("ecs%3AUpdateService") && assume.contains("ecs%3ADescribeServices"),
        "{assume}"
    );
    assert!(!assume.contains("OneUptimeAiChange"), "{assume}");

    // A read-only agent's dry run of a change: the verdict says it would be refused, and nothing
    // is sent.
    let env = EnvSource::from_pairs([
        ("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE"),
        ("AWS_SECRET_ACCESS_KEY", "s"),
    ]);
    let cloud = fake_aws((200, "{}"));
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(
            AiResourceType::AwsAccount,
            &format!("cloud dry-run restart-service {ECS_SERVICE}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    assert!(result.stdout.starts_with("oneuptime-dry-run: {\"verdict\":\"would-be-refused\"}\nDry run: nothing was changed. cloud restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/web would be refused: \"cloud restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/web\" changes the AWS account, and this agent is read-only (ONEUPTIME_AI_ALLOW_WRITES is not set)."), "{}", result.stdout);
    assert!(cloud.sent.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_aws_change_runs_as_a_session_of_the_write_role_that_may_change_its_resource_alone(
) -> TestResult {
    let role = "arn:aws:iam::123456789012:role/OneUptimeAiAgentWrite";
    let env = writable_aws_env(&[("ONEUPTIME_AI_AWS_WRITE_ROLE_ARN", role)]);
    let cloud = fake_aws((200, "{\"service\":{}}"));
    let result = execute_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        &guarded(
            AiResourceType::AwsAccount,
            &format!("cloud restart-service {ECS_SERVICE}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    assert!(result.stdout.starts_with("oneuptime-replaced-value: {}\nStarted a new deployment of the ECS service web in cluster prod: its tasks (desired count 2) are replaced, on the task definition it runs now, web:41."), "{}", result.stdout);
    assert!(result
        .stdout
        .ends_with("Nothing to undo: the same version runs again."));
    let sent = cloud.sent.lock().clone();
    let assume = sent.first().map(body_of).unwrap_or_default();
    let policy = assume
        .split('&')
        .find_map(|pair| pair.strip_prefix("Policy="))
        .unwrap_or_default();
    let policy = percent_encoding::percent_decode_str(policy)
        .decode_utf8()?
        .to_string();
    let policy: serde_json::Value = serde_json::from_str(&policy)?;
    assert_eq!(
        policy["Statement"][0],
        serde_json::json!({"Sid": "OneUptimeAiChange", "Effect": "Allow", "Action": ["ecs:UpdateService"], "Resource": [ECS_SERVICE]})
    );
    assert_eq!(
        policy["Statement"][1],
        serde_json::json!({"Sid": "OneUptimeAiRead", "Effect": "Allow", "Action": ["ecs:DescribeServices"], "Resource": "*"})
    );
    // Every call after the session's is signed with the session's credentials.
    for request in sent.iter().skip(1) {
        assert!(request
            .header("Authorization")
            .is_some_and(|value| value.starts_with("AWS4-HMAC-SHA256 Credential=ASIAWRITE/")));
        assert_eq!(request.header("X-Amz-Security-Token"), Some("write-token"));
    }
    Ok(())
}

#[test]
fn a_cloud_agent_never_changes_what_its_setup_command_made() -> TestResult {
    let env = writable_aws_env(&[]);
    let cfg = config(AiResourceType::AwsAccount, "123456789012", &env);
    let protected = protected_targets(&cfg, &env);
    let own = guarded(
        AiResourceType::AwsAccount,
        "cloud restart-service arn:aws:ecs:us-east-1:123456789012:service/oneuptime-ai-agent/oneuptime-ai-agent",
    )?;
    let refusal = PrepareGuard::describe_write_refusal(
        &cfg,
        &own.policy,
        &protected,
        AiResourceType::AwsAccount,
    );
    assert!(refusal.as_deref().is_some_and(|refusal| refusal.contains("which the Cloud AI agent protects (arn:aws*:ecs:*:123456789012:service/oneuptime-ai-agent/*)")), "{refusal:?}");
    let other = guarded(
        AiResourceType::AwsAccount,
        &format!("cloud restart-service {ECS_SERVICE}"),
    )?;
    assert_eq!(
        PrepareGuard::describe_write_refusal(
            &cfg,
            &other.policy,
            &protected,
            AiResourceType::AwsAccount
        ),
        None
    );
    // The change's own settings: one the agent may not make, and a resource of another account.
    let narrowed = EnvSource::from_pairs([("ONEUPTIME_AI_CLOUD_OPERATIONS", "scale-out")]);
    assert!(prepare_refusal(&cfg, &narrowed, &other).is_some_and(|refusal| refusal.contains("cloud restart-service is not one of the changes this agent may make (ONEUPTIME_AI_CLOUD_OPERATIONS=scale-out)")));
    let elsewhere = guarded(
        AiResourceType::AwsAccount,
        "cloud restart-service arn:aws:ecs:us-east-1:210987654321:service/prod/web",
    )?;
    assert_eq!(
        prepare_refusal(&cfg, &env, &elsewhere).as_deref(),
        Some("Refused by the Cloud AI agent: arn:aws:ecs:us-east-1:210987654321:service/prod/web is in AWS account 210987654321, and this agent acts in account 123456789012 only.")
    );
    Ok(())
}

const AZURE_SUBSCRIPTION: &str = "00000000-0000-4000-8000-000000000001";
const AZURE_VM: &str = "/subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/vm-1";

/// A fake Azure: IMDS hands a token of the identity asked for, ARM answers the VM `vm-1`
/// (running), takes its deallocate as an operation, and answers the operation with `operation`.
fn fake_azure(operation: &'static str, poll_url: &'static str) -> FakeCloud {
    fake_cloud(move |request| {
        if request.url.starts_with("http://169.254.169.254/") {
            let token = if request.url.contains("msi_res_id=") {
                "write.token.w"
            } else {
                "own.token.o"
            };
            return answer(
                200,
                &format!("{{\"access_token\":\"{token}\",\"expires_in\":\"3599\"}}"),
                &[],
            );
        }
        let path = request.url.split('?').next().unwrap_or_default();
        match (request.method, path) {
            (http::CloudHttpMethod::Get, "https://management.azure.com/subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/vm-1") => answer(
                200,
                "{\"name\":\"vm-1\",\"tags\":{\"team\":\"ops\"},\"properties\":{\"instanceView\":{\"statuses\":[{\"code\":\"ProvisioningState/succeeded\"},{\"code\":\"PowerState/running\"}]}}}",
                &[],
            ),
            (http::CloudHttpMethod::Post, _) => answer(
                202,
                "",
                &[("azure-asyncoperation", poll_url), ("retry-after", "1")],
            ),
            (http::CloudHttpMethod::Get, _) => answer(200, operation, &[]),
            _ => answer(404, "{}", &[]),
        }
    })
}

#[tokio::test]
async fn an_azure_change_follows_its_operation_to_the_end_and_says_how_to_undo_it() -> TestResult {
    let env = EnvSource::from_pairs([("ONEUPTIME_AI_ALLOW_WRITES", "true")]);
    let poll = "https://management.azure.com/subscriptions/00000000-0000-4000-8000-000000000001/providers/Microsoft.Compute/locations/eastus/operations/op-1?api-version=2024-07-01";
    let cloud = fake_azure("{\"status\":\"Succeeded\"}", poll);
    let result = execute_with(
        &config(AiResourceType::AzureSubscription, AZURE_SUBSCRIPTION, &env),
        &env,
        &guarded(
            AiResourceType::AzureSubscription,
            &format!("cloud stop-instance {AZURE_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "oneuptime-replaced-value: {\"state\":\"running\"}",
            "Virtual machine vm-1 (resource group prod): running \u{2192} deallocated (deallocated: its compute is released and no longer billed).",
            "API call: Microsoft.Compute/virtualMachines deallocate (POST deallocate), as the managed identity of the machine it runs on (IMDS), system-assigned.",
            "Azure carried the change out (its operation succeeded).",
            "To undo it: cloud start-instance /subscriptions/00000000-0000-4000-8000-000000000001/resourcegroups/prod/providers/microsoft.compute/virtualmachines/vm-1",
        ]
    );
    let sent = cloud.sent.lock().clone();
    let calls: Vec<String> = sent
        .iter()
        .map(|request| {
            format!(
                "{} {}",
                request.method.as_str(),
                request.url.split('?').next().unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            "GET http://169.254.169.254/metadata/identity/oauth2/token".to_string(),
            format!("GET https://management.azure.com{AZURE_VM}"),
            format!("POST https://management.azure.com{AZURE_VM}/deallocate"),
            "GET https://management.azure.com/subscriptions/00000000-0000-4000-8000-000000000001/providers/Microsoft.Compute/locations/eastus/operations/op-1".to_string(),
        ]
    );
    assert!(
        sent[1]
            .url
            .ends_with("?api-version=2024-07-01&%24expand=instanceView"),
        "{}",
        sent[1].url
    );
    assert_eq!(sent[2].header("Authorization"), Some("Bearer own.token.o"));

    // The operation failed: the change ran, and did not work.
    let cloud = fake_azure(
        "{\"status\":\"Failed\",\"error\":{\"message\":\"the VM is locked\"}}",
        poll,
    );
    let failed = execute_with(
        &config(AiResourceType::AzureSubscription, AZURE_SUBSCRIPTION, &env),
        &env,
        &guarded(
            AiResourceType::AzureSubscription,
            &format!("cloud reboot-instance {AZURE_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(!failed.success);
    assert_eq!(failed.exit_code, 1);
    assert_eq!(
        failed.error.as_deref(),
        Some(
            "Exit code 1: Azure accepted the change, then its operation failed: the VM is locked."
        )
    );
    assert!(
        failed.stdout.starts_with("oneuptime-replaced-value: {}\n"),
        "{}",
        failed.stdout
    );

    // An operation URL that is not Azure Resource Manager is never followed.
    let cloud = fake_azure(
        "{\"status\":\"Succeeded\"}",
        "https://203.0.113.9/operations/op-1",
    );
    let result = execute_with(
        &config(AiResourceType::AzureSubscription, AZURE_SUBSCRIPTION, &env),
        &env,
        &guarded(
            AiResourceType::AzureSubscription,
            &format!("cloud reboot-instance {AZURE_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    assert!(result.stdout.contains("Azure accepted the change; the agent could not follow it (Azure pointed the agent at https://203.0.113.9, which is not Azure Resource Manager, so the agent did not follow it.)."), "{}", result.stdout);
    assert!(!cloud
        .sent
        .lock()
        .iter()
        .any(|request| request.url.contains("203.0.113.9")));
    Ok(())
}

#[tokio::test]
async fn an_azure_change_runs_as_the_write_identity_and_its_dry_run_as_the_agents_own() -> TestResult
{
    let identity = format!("/subscriptions/{AZURE_SUBSCRIPTION}/resourceGroups/oneuptime-ai-agent/providers/Microsoft.ManagedIdentity/userAssignedIdentities/oneuptime-ai-agent-write");
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
        ("ONEUPTIME_AI_AZURE_WRITE_IDENTITY", identity.as_str()),
    ]);
    let poll = "https://management.azure.com/operations/op-2";
    let cloud = fake_azure("{\"status\":\"Succeeded\"}", poll);
    let result = execute_with(
        &config(AiResourceType::AzureSubscription, AZURE_SUBSCRIPTION, &env),
        &env,
        &guarded(
            AiResourceType::AzureSubscription,
            &format!("cloud reboot-instance {AZURE_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    assert!(
        result
            .stdout
            .contains("as the write identity oneuptime-ai-agent-write, signed in for this change."),
        "{}",
        result.stdout
    );
    let sent = cloud.sent.lock().clone();
    assert!(sent[0].url.contains("&msi_res_id="), "{}", sent[0].url);
    assert!(sent
        .iter()
        .skip(1)
        .all(|request| request.header("Authorization") == Some("Bearer write.token.w")));

    let cloud = fake_azure("{\"status\":\"Succeeded\"}", poll);
    let dry = execute_with(
        &config(AiResourceType::AzureSubscription, AZURE_SUBSCRIPTION, &env),
        &env,
        &guarded(
            AiResourceType::AzureSubscription,
            &format!("cloud dry-run start-instance {AZURE_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(dry.success, "{dry:?}");
    assert!(dry.stdout.starts_with("oneuptime-dry-run: {\"verdict\":\"would-be-refused\"}\nDry run: nothing was changed. cloud start-instance /subscriptions/00000000-0000-4000-8000-000000000001/resourcegroups/prod/providers/microsoft.compute/virtualmachines/vm-1 would be refused: the virtual machine vm-1 is running, and cloud start-instance needs it deallocated or stopped."), "{}", dry.stdout);
    let sent = cloud.sent.lock().clone();
    // Its own identity's token, a read, and no change call.
    assert!(!sent
        .iter()
        .any(|request| request.url.contains("msi_res_id=")));
    assert!(!sent
        .iter()
        .any(|request| request.method == http::CloudHttpMethod::Post));
    Ok(())
}

const GCP_VM: &str =
    "//compute.googleapis.com/projects/prod-project/zones/us-central1-a/instances/web-1";

/// A fake Google Cloud: the metadata server, IAM's token of the write account, and the VM
/// `web-1` (RUNNING), whose stop starts the operation `stop` and whose poll answers `done`.
fn fake_gcp(stop: &'static str, done: &'static str) -> FakeCloud {
    fake_cloud(move |request| {
        let google = [("metadata-flavor", "Google")];
        if let Some(path) = request
            .url
            .strip_prefix("http://metadata.google.internal/computeMetadata/v1/")
        {
            return match path {
                "instance/service-accounts/default/token" => answer(
                    200,
                    "{\"access_token\":\"ya29.own\",\"expires_in\":3599}",
                    &google,
                ),
                "instance/service-accounts/default/email" => answer(
                    200,
                    "oneuptime-ai-agent@prod-project.iam.gserviceaccount.com",
                    &google,
                ),
                "project/numeric-project-id" => answer(200, "123456789012", &google),
                "project/project-id" => answer(200, "prod-project", &google),
                _ => answer(404, "", &google),
            };
        }
        if request.url.contains(":generateAccessToken") {
            return answer(
                200,
                "{\"accessToken\":\"ya29.write\",\"expireTime\":\"2015-08-30T12:51:00Z\"}",
                &[],
            );
        }
        let path = request.url.split('?').next().unwrap_or_default();
        match (request.method, path) {
            (http::CloudHttpMethod::Get, "https://compute.googleapis.com/compute/v1/projects/prod-project/zones/us-central1-a/instances/web-1") => {
                answer(200, "{\"name\":\"web-1\",\"status\":\"RUNNING\",\"labels\":{\"team\":\"ops\"}}", &[])
            }
            (http::CloudHttpMethod::Post, _) => answer(200, stop, &[]),
            (http::CloudHttpMethod::Get, _) => answer(200, done, &[]),
            _ => answer(404, "{}", &[]),
        }
    })
}

#[tokio::test]
async fn a_google_cloud_change_runs_as_the_write_account_and_follows_its_operation() -> TestResult {
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
        (
            "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
            "oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com",
        ),
    ]);
    let cloud = fake_gcp(
        "{\"name\":\"op-1\",\"status\":\"RUNNING\",\"selfLink\":\"https://203.0.113.9/op-1\"}",
        "{\"name\":\"op-1\",\"status\":\"DONE\"}",
    );
    let result = execute_with(
        &config(AiResourceType::GoogleCloudProject, "prod-project", &env),
        &env,
        &guarded(
            AiResourceType::GoogleCloudProject,
            &format!("cloud stop-instance {GCP_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(result.success, "{result:?}");
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(
        lines,
        [
            "oneuptime-replaced-value: {\"state\":\"running\"}",
            "VM web-1 (zone us-central1-a): RUNNING \u{2192} TERMINATED.",
            "API call: compute.instances.stop (POST stop), as the write service account oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com, with a token for this change alone.",
            "Google Cloud carried the change out (operation op-1).",
            "To undo it: cloud start-instance //compute.googleapis.com/projects/prod-project/zones/us-central1-a/instances/web-1",
        ]
    );
    let sent = cloud.sent.lock().clone();
    let urls: Vec<&str> = sent.iter().map(|request| request.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token",
            "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/email",
            "https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com:generateAccessToken",
            "https://compute.googleapis.com/compute/v1/projects/prod-project/zones/us-central1-a/instances/web-1",
            "https://compute.googleapis.com/compute/v1/projects/prod-project/zones/us-central1-a/instances/web-1/stop",
            // Built from the operation's name, never its selfLink.
            "https://compute.googleapis.com/compute/v1/projects/prod-project/zones/us-central1-a/operations/op-1",
        ]
    );
    assert_eq!(sent[2].header("Authorization"), Some("Bearer ya29.own"));
    assert!(sent
        .iter()
        .skip(3)
        .all(|request| request.header("Authorization") == Some("Bearer ya29.write")));

    // The operation failed: the change ran, and did not work.
    let cloud = fake_gcp(
        "{\"name\":\"op-2\",\"status\":\"DONE\",\"error\":{\"errors\":[{\"message\":\"quota exceeded\"}]}}",
        "{}",
    );
    let failed = execute_with(
        &config(AiResourceType::GoogleCloudProject, "prod-project", &env),
        &env,
        &guarded(
            AiResourceType::GoogleCloudProject,
            &format!("cloud reboot-instance {GCP_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert_eq!(failed.exit_code, 1);
    assert_eq!(
        failed.error.as_deref(),
        Some("Exit code 1: Google Cloud accepted the change, then its operation op-2 failed: quota exceeded.")
    );

    // A dry run reads as the agent's own account and never asks for the write account's token.
    let cloud = fake_gcp("{}", "{}");
    let dry = execute_with(
        &config(AiResourceType::GoogleCloudProject, "prod-project", &env),
        &env,
        &guarded(
            AiResourceType::GoogleCloudProject,
            &format!("cloud dry-run reboot-instance {GCP_VM}"),
        )?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(dry.success, "{dry:?}");
    assert!(dry.stdout.starts_with("oneuptime-dry-run: {\"verdict\":\"would-run\"}\noneuptime-replaced-value: {}\nDry run: nothing was changed. cloud reboot-instance //compute.googleapis.com/projects/prod-project/zones/us-central1-a/instances/web-1 would run."), "{}", dry.stdout);
    let sent = cloud.sent.lock().clone();
    assert!(!sent
        .iter()
        .any(|request| request.url.contains(":generateAccessToken")));
    assert!(!sent
        .iter()
        .any(|request| request.method == http::CloudHttpMethod::Post));
    Ok(())
}

/// Enable AI was turned off for the account while the agent read what its change would replace.
#[tokio::test]
async fn a_change_that_was_not_sent_yet_is_not_sent_once_oneuptime_wants_it_stopped() -> TestResult
{
    let env = writable_aws_env(&[]);
    let stop = tokio::sync::watch::Sender::new(Some("AI is off for this account.".to_string()));
    let count_of_changes = |cloud: &FakeCloud| {
        let sent = targets_of(&cloud.sent.lock());
        let is_change = |target: &&String| target.ends_with("UpdateService");
        sent.iter().filter(is_change).count()
    };
    let cloud = fake_aws((200, "{}"));
    let runtime = CloudRuntime {
        stop: StopRequest::of(&stop),
        ..cloud.runtime.clone()
    };
    let config = config(AiResourceType::AwsAccount, "123456789012", &env);
    let change = format!("cloud scale-out {ECS_SERVICE} --count 4");
    let change = guarded(AiResourceType::AwsAccount, &change)?;
    let result = execute_with(&config, &env, &change, runtime.clone()).await;
    assert!(!result.success);
    assert_eq!((result.exit_code, result.stdout.as_str()), (-1, ""));
    assert_eq!(
        result.error.as_deref(),
        Some("The change was not sent, so nothing was changed: AI is off for this account.")
    );
    assert_eq!(count_of_changes(&cloud), 0);

    // A command that changes nothing goes on to its end.
    let dry_run = format!("cloud dry-run scale-out {ECS_SERVICE} --count 4");
    let dry_run = guarded(AiResourceType::AwsAccount, &dry_run)?;
    let result = execute_with(&config, &env, &dry_run, runtime).await;
    assert!(result.success, "{result:?}");
    assert_eq!(count_of_changes(&cloud), 0);
    Ok(())
}

/// The same, after the change was sent: it is Google Cloud's now, and the agent says so.
#[tokio::test]
async fn a_change_that_was_sent_is_told_as_sent_once_oneuptime_wants_it_stopped() -> TestResult {
    let env = EnvSource::from_pairs([("ONEUPTIME_AI_ALLOW_WRITES", "true")]);
    let running = "{\"name\":\"op-1\",\"status\":\"RUNNING\"}";
    let cloud = fake_gcp(running, running);
    let stop = Arc::new(tokio::sync::watch::Sender::new(None));
    let (transport, asks) = (Arc::clone(&cloud.runtime.transport), Arc::clone(&stop));
    let runtime = CloudRuntime {
        stop: StopRequest::of(&stop),
        transport: Arc::new(move |request: CloudHttpRequest| -> CloudTransportFuture {
            if request.method == http::CloudHttpMethod::Post {
                asks.send_replace(Some("AI is off for this project.".to_string()));
            }
            transport(request)
        }),
        ..cloud.runtime.clone()
    };
    let result = execute_with(
        &config(AiResourceType::GoogleCloudProject, "prod-project", &env),
        &env,
        &guarded(
            AiResourceType::GoogleCloudProject,
            &format!("cloud stop-instance {GCP_VM}"),
        )?,
        runtime,
    )
    .await;
    assert!(result.success, "{result:?}");
    let still = "Google Cloud accepted the change and was still carrying it out when the agent stopped waiting (operation op-1, RUNNING).";
    assert!(result.stdout.contains(still), "{}", result.stdout);
    let sent = cloud.sent.lock();
    assert!(!sent
        .iter()
        .any(|request| request.url.contains("/operations/")));
    Ok(())
}
