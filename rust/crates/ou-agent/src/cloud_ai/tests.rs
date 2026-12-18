//! The Cloud AI agent's executor, against a fake of each cloud that records every request.

use super::http::{CloudHttpRequest, CloudHttpResponse, CloudTransport, CloudTransportFuture};
use super::run::CloudRuntime;
use super::*;
use crate::resource_ai::{evaluate_resource_argv, GuardedCommand, ResourceAiConfig};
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
            user_agent: "oneuptime-resource-ai-agent/test".to_string(),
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
async fn a_cloud_agent_sends_nothing_for_a_read_a_dry_run_or_a_change() -> TestResult {
    for (resource_type, identifier, commands) in [
        (
            AiResourceType::AwsAccount,
            "123456789012",
            [
                "cloud describe arn:aws:ecs:us-east-1:123456789012:service/prod/web",
                "cloud dry-run restart-service arn:aws:ecs:us-east-1:123456789012:service/prod/web",
                "cloud stop-instance arn:aws:ec2:us-east-1:123456789012:instance/i-0123456789abcdef0",
            ],
        ),
        (
            AiResourceType::AzureSubscription,
            "00000000-0000-4000-8000-000000000001",
            [
                "cloud read-logs /subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/prod/providers/Microsoft.Web/sites/web",
                "cloud dry-run reboot-instance /subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/vm",
                "cloud start-instance /subscriptions/00000000-0000-4000-8000-000000000001/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/vm",
            ],
        ),
        (
            AiResourceType::GoogleCloudProject,
            "prod-project",
            [
                "cloud quota-usage //run.googleapis.com/projects/prod-project/locations/us-central1/services/web",
                "cloud dry-run scale-out //run.googleapis.com/projects/prod-project/locations/us-central1/services/web --count 3",
                "cloud fail-over-database //cloudsql.googleapis.com/projects/prod-project/instances/db",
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
