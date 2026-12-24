//! The Cloud AI agent's look at its cloud, against a fake of each cloud that records every
//! request. What a look finds is kept per place the agent runs, so each test runs in a place of
//! its own (its own ECS task, Cloud Run service or client id).

use super::*;
use crate::ai_agent::jobs::StopRequest;
use crate::cloud_ai::http::{
    CloudHttpRequest, CloudHttpResponse, CloudTransport, CloudTransportFuture,
};
use crate::cloud_ai::identity::ask_account;
use crate::resource_ai::job_tests::{fix_job, told_of_job};
use crate::resource_ai::{evaluate_resource_argv, GuardedCommand, PrepareGuard};
use base64::Engine as _;
use ou_resource_policy::{tokenize_resource_command, AiResourceType};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct FakeCloud {
    sent: Arc<Mutex<Vec<CloudHttpRequest>>>,
    runtime: CloudRuntime,
}

impl FakeCloud {
    fn sent(&self) -> Vec<CloudHttpRequest> {
        self.sent.lock().clone()
    }

    fn urls(&self) -> Vec<String> {
        self.sent().into_iter().map(|request| request.url).collect()
    }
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
            now_ms: Arc::new(|| 1_440_938_160_000),
            sleep: Arc::new(|_| Box::pin(async {})),
            user_agent: "oneuptime-resource-ai-agent/test".to_string(),
            stop: StopRequest::never(),
        },
    }
}

fn config(resource_type: AiResourceType, identifier: &str, env: &EnvSource) -> ResourceAiConfig {
    let mut config = ResourceAiConfig::from_env(env, Some(resource_type));
    config.resource_identifier = identifier.to_string();
    config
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

fn details_of(probe: &RawProbe) -> Map<String, Value> {
    probe.details.iter().cloned().collect()
}

fn every_operation(provider: CloudProvider) -> String {
    let settings = parse_cloud_agent_settings(&EnvSource::new(), provider);
    join_within(&settings.enabled_operations)
}

const STS_IDENTITY: &str = "<GetCallerIdentityResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><GetCallerIdentityResult><Arn>arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgentTask/task</Arn><UserId>AROA:task</UserId><Account>123456789012</Account></GetCallerIdentityResult></GetCallerIdentityResponse>";

fn aws_env(task: &str, extra: &[(&str, &str)]) -> EnvSource {
    let mut pairs: Vec<(String, String)> = vec![
        ("AWS_ACCESS_KEY_ID".to_string(), format!("AKID{task}")),
        (
            "AWS_SECRET_ACCESS_KEY".to_string(),
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_string(),
        ),
        (
            ECS_CONTAINER_METADATA_URI_V4_ENV.to_string(),
            format!("http://169.254.170.2/v4/{task}/"),
        ),
    ];
    pairs.extend(
        extra
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string())),
    );
    EnvSource::from_pairs(pairs)
}

fn fake_aws(task: serde_json::Value) -> FakeCloud {
    let task = task.to_string();
    fake_cloud(move |request| {
        if request.url.ends_with("/task") {
            answer(200, &task, &[("content-type", "application/json")])
        } else {
            answer(200, STS_IDENTITY, &[("content-type", "text/xml")])
        }
    })
}

#[tokio::test]
async fn an_aws_agents_look_asks_sts_who_it_is_and_finds_its_own_ecs_service_which_it_then_never_changes(
) -> TestResult {
    // Changes allowed, so what is refused is refused for its target alone.
    let env = aws_env(
        "posture-aws-own-service",
        &[("ONEUPTIME_AI_ALLOW_WRITES", "true")],
    );
    let cfg = config(AiResourceType::AwsAccount, "123456789012", &env);
    let cloud = fake_aws(json!({
        "Cluster": "arn:aws:ecs:eu-west-1:123456789012:cluster/agents",
        "TaskARN": "arn:aws:ecs:eu-west-1:123456789012:task/agents/0123456789abcdef",
        "ServiceName": "ai-agent"
    }));
    let probe = probe_posture_with(&cfg, &env, cloud.runtime.clone()).await;
    assert!(probe.reachable, "{probe:?}");
    assert_eq!(probe.reach_error, None);
    assert_eq!(probe.tool_version.as_deref(), Some("AWS"));
    assert_eq!(
        details_of(&probe),
        json!({
            "cloudProvider": "aws",
            "cloudAccountId": "123456789012",
            "enabledOperations": every_operation(CloudProvider::Aws),
            "requiredTag": null,
            "awsPrincipalArn": "arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgentTask/task",
            // No AWS_REGION: the task's.
            "awsRegion": "eu-west-1"
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    );
    // The task's metadata, then STS in the task's Region, each call within the look's own budget.
    let sent = cloud.sent();
    assert_eq!(
        cloud.urls(),
        vec![
            "http://169.254.170.2/v4/posture-aws-own-service/task".to_string(),
            "https://sts.eu-west-1.amazonaws.com/".to_string()
        ]
    );
    assert!(sent
        .iter()
        .all(|request| request.timeout <= Duration::from_millis(CLOUD_PROBE_CALL_TIMEOUT_MS)));
    let own = "arn:aws:ecs:eu-west-1:123456789012:service/agents/ai-agent";
    assert!(
        probe.protected_targets.iter().any(|target| target == own),
        "{:?}",
        probe.protected_targets
    );
    // What the look found is what every change is checked with.
    let protected = protected_targets(&cfg, &env);
    let restart = guarded(
        AiResourceType::AwsAccount,
        &format!("cloud restart-service {own}"),
    )?;
    let refusal = PrepareGuard::describe_write_refusal(
        &cfg,
        &restart.policy,
        &protected,
        AiResourceType::AwsAccount,
    );
    assert!(
        refusal
            .as_deref()
            .is_some_and(|refusal| refusal.contains("which the Cloud AI agent protects")),
        "{refusal:?}"
    );
    let other = guarded(
        AiResourceType::AwsAccount,
        "cloud restart-service arn:aws:ecs:eu-west-1:123456789012:service/agents/web",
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
    // The task is asked once, and who the credentials are once per set of them.
    let again = probe_posture_with(&cfg, &env, cloud.runtime.clone()).await;
    assert!(again.reachable);
    assert_eq!(cloud.sent().len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_aws_agent_whose_credentials_are_of_another_account_says_it_can_change_nothing_there(
) -> TestResult {
    let env = aws_env("posture-aws-other-account", &[("AWS_REGION", "us-east-1")]);
    let cloud = fake_aws(json!({}));
    let probe = probe_posture_with(
        &config(AiResourceType::AwsAccount, "210987654321", &env),
        &env,
        cloud.runtime.clone(),
    )
    .await;
    assert!(!probe.reachable);
    assert_eq!(probe.reach_error.as_deref(), Some("The agent's AWS credentials are for account 123456789012, but it serves account 210987654321: it can change nothing there. Run it in account 210987654321, or set ONEUPTIME_AI_AWS_WRITE_ROLE_ARN to a role of that account."));
    let details = details_of(&probe);
    assert_eq!(
        details.get("awsPrincipalArn"),
        Some(&json!(
            "arn:aws:sts::123456789012:assumed-role/OneUptimeAiAgentTask/task"
        ))
    );
    assert_eq!(details.get("awsRegion"), Some(&json!("us-east-1")));
    // A task that names no service of its cluster protects nothing more.
    assert!(!probe
        .protected_targets
        .iter()
        .any(|target| target.contains(":service/") && !target.contains("oneuptime-ai-agent")));
    // STS that does not answer: why, with where the credentials came from.
    let env = aws_env("posture-aws-no-sts", &[]);
    let down = fake_cloud(|request| {
        if request.url.ends_with("/task") {
            answer(404, "", &[])
        } else {
            answer(
                403,
                "<ErrorResponse><Error><Code>InvalidClientTokenId</Code><Message>The security token included in the request is invalid.</Message></Error></ErrorResponse>",
                &[],
            )
        }
    });
    let probe = probe_posture_with(
        &config(AiResourceType::AwsAccount, "123456789012", &env),
        &env,
        down.runtime.clone(),
    )
    .await;
    assert!(!probe.reachable);
    let said = probe.reach_error.clone().unwrap_or_default();
    assert!(
        said.starts_with(&format!(
            "The AWS Cloud AI agent could not ask AWS who it is (STS GetCallerIdentity with {}): ",
            describe_credential_source(&env)
        )),
        "{said}"
    );
    assert_eq!(
        details_of(&probe).get("awsPrincipalArn"),
        Some(&Value::Null)
    );
    Ok(())
}

fn azure_token(oid: &str) -> String {
    format!(
        "h.{}.s",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{{\"oid\":\"{oid}\"}}"))
    )
}

#[tokio::test]
async fn an_azure_agents_look_reads_its_subscription_and_names_both_of_its_identities() -> TestResult
{
    let subscription = "00000000-0000-4000-8000-0000000000a1";
    let identity = format!("/subscriptions/{subscription}/resourceGroups/oneuptime-ai-agent/providers/Microsoft.ManagedIdentity/userAssignedIdentities/oneuptime-ai-agent-write-posture");
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_AI_AZURE_WRITE_IDENTITY", identity.as_str()),
        (
            "ONEUPTIME_AI_AZURE_WRITE_PRINCIPAL_ID",
            "33333333-3333-3333-3333-333333333333",
        ),
        ("AZURE_CLIENT_ID", "0b0b0b0b-a201-4000-8000-00000000a201"),
        ("CONTAINER_APP_NAME", "ouai"),
    ]);
    let (own, write) = (
        azure_token("11111111-1111-1111-1111-111111111111"),
        azure_token("22222222-2222-2222-2222-222222222222"),
    );
    let cloud = fake_cloud(move |request| {
        if request.url.starts_with("http://169.254.169.254/") {
            let token = if request.url.contains("msi_res_id=") {
                &write
            } else {
                &own
            };
            answer(
                200,
                &format!("{{\"access_token\":\"{token}\",\"expires_in\":\"3599\"}}"),
                &[],
            )
        } else {
            answer(
                200,
                "{\"subscriptionId\":\"00000000-0000-4000-8000-0000000000a1\",\"displayName\":\"Production\",\"state\":\"Enabled\"}",
                &[],
            )
        }
    });
    let cfg = config(AiResourceType::AzureSubscription, subscription, &env);
    let probe = probe_posture_with(&cfg, &env, cloud.runtime.clone()).await;
    assert!(probe.reachable, "{probe:?}");
    assert_eq!(
        probe.tool_version.as_deref(),
        Some("Azure Resource Manager")
    );
    let details = details_of(&probe);
    assert_eq!(
        details.get("azureSubscriptionName"),
        Some(&json!("Production"))
    );
    assert_eq!(
        details.get("azureSubscriptionState"),
        Some(&json!("Enabled"))
    );
    assert_eq!(
        details.get("azureIdentity"),
        Some(&json!("the managed identity of the machine it runs on (IMDS), user-assigned (client id 0b0b0b0b-a201-4000-8000-00000000a201, AZURE_CLIENT_ID)"))
    );
    assert_eq!(details.get("azureHost"), Some(&json!("container-apps")));
    assert_eq!(
        details.get("azurePrincipalId"),
        Some(&json!("11111111-1111-1111-1111-111111111111"))
    );
    assert_eq!(details.get("azureWriteIdentity"), Some(&json!(identity)));
    // Before the agent was given a token of its write identity: what its setup command read.
    assert_eq!(
        details.get("azureWritePrincipalId"),
        Some(&json!("33333333-3333-3333-3333-333333333333"))
    );
    // The look never asks for a token of the write identity itself.
    assert!(!cloud.urls().iter().any(|url| url.contains("msi_res_id=")));
    // Test connection signs in as the write identity: from then on, what Azure said of it.
    let whoami = super::super::execute_with(
        &cfg,
        &env,
        &guarded(AiResourceType::AzureSubscription, "cloud whoami")?,
        cloud.runtime.clone(),
    )
    .await;
    assert!(whoami.success, "{whoami:?}");
    let probe = probe_posture_with(&cfg, &env, cloud.runtime.clone()).await;
    assert_eq!(
        details_of(&probe).get("azureWritePrincipalId"),
        Some(&json!("22222222-2222-2222-2222-222222222222"))
    );
    // An agent that does not know its subscription says so.
    let unknown = probe_posture_with(
        &config(AiResourceType::AzureSubscription, "", &env),
        &env,
        cloud.runtime.clone(),
    )
    .await;
    assert!(!unknown.reachable);
    assert_eq!(unknown.reach_error.as_deref(), Some("The Azure Cloud AI agent does not know which subscription it serves: set AZURE_SUBSCRIPTION_ID."));
    assert_eq!(
        details_of(&unknown).get("cloudAccountId"),
        Some(&Value::Null)
    );
    Ok(())
}

fn fake_google(email: (u16, &'static str)) -> FakeCloud {
    let google = [("metadata-flavor", "Google")];
    fake_cloud(move |request| {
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
            "instance/service-accounts/default/email" => answer(email.0, email.1, &google),
            "project/numeric-project-id" => answer(200, "123456789012", &google),
            "project/project-id" => answer(200, "prod-project", &google),
            "instance/region" => answer(200, "projects/123456789012/regions/europe-west1", &google),
            _ => answer(404, "", &google),
        }
    })
}

/// A project goes by its id and by its number, and the metadata server says which number it has.
#[tokio::test]
async fn a_google_cloud_agent_never_changes_its_own_service_under_either_name_of_its_project(
) -> TestResult {
    let env = EnvSource::from_pairs([
        (K_SERVICE_ENV, "ai-agent-by-any-name"),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
    ]);
    let cfg = config(AiResourceType::GoogleCloudProject, "prod-project", &env);
    let cloud = fake_google((
        200,
        "oneuptime-ai-agent@prod-project.iam.gserviceaccount.com",
    ));
    let probe = probe_posture_with(&cfg, &env, cloud.runtime.clone()).await;
    assert!(probe.reachable, "{probe:?}");
    for project in ["prod-project", "123456789012"] {
        let own = format!("//run.googleapis.com/projects/{project}/locations/europe-west1/services/ai-agent-by-any-name");
        let protects = format!("would change {own}, which the Cloud AI agent protects");
        let change = fix_job(&cfg, &format!("cloud scale-out {own} --count 2"))?;
        let told = told_of_job(&cfg, &env, &change, None).await?;
        let refusal = told.error_message.unwrap_or_default();
        assert!(refusal.contains(&protects), "{refusal}");
        let dry_run = fix_job(&cfg, &format!("cloud dry-run scale-out {own} --count 2"))?;
        let verdict = told_of_job(&cfg, &env, &dry_run, None).await?.output;
        assert!(verdict.contains("would-be-refused"), "{verdict}");
        assert!(verdict.contains(&protects), "{verdict}");
    }
    Ok(())
}

#[tokio::test]
async fn a_google_cloud_agents_look_reads_the_metadata_server_and_finds_its_own_cloud_run_service(
) -> TestResult {
    let env = EnvSource::from_pairs([
        (K_SERVICE_ENV, "ai-agent-posture"),
        (
            "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT",
            "oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com",
        ),
        ("ONEUPTIME_AI_CLOUD_REQUIRED_TAG", "oneuptime-ai"),
    ]);
    let cloud = fake_google((
        200,
        "oneuptime-ai-agent@prod-project.iam.gserviceaccount.com",
    ));
    let cfg = config(AiResourceType::GoogleCloudProject, "prod-project", &env);
    let probe = probe_posture_with(&cfg, &env, cloud.runtime.clone()).await;
    assert!(probe.reachable, "{probe:?}");
    assert_eq!(probe.tool_version.as_deref(), Some("Google Cloud"));
    let details = details_of(&probe);
    assert_eq!(
        details.get("gcpProjectNumber"),
        Some(&json!("123456789012"))
    );
    assert_eq!(
        details.get("gcpServiceAccount"),
        Some(&json!(
            "oneuptime-ai-agent@prod-project.iam.gserviceaccount.com"
        ))
    );
    assert_eq!(
        details.get("gcpWriteServiceAccount"),
        Some(&json!(
            "oneuptime-ai-agent-write@prod-project.iam.gserviceaccount.com"
        ))
    );
    assert_eq!(details.get("gcpHost"), Some(&json!("cloud-run")));
    // A setting the agent could not read, said once the cloud answers.
    let problem = parse_cloud_agent_settings(&env, CloudProvider::Gcp)
        .required_tag_problem
        .unwrap_or_default();
    assert!(
        problem.contains("ONEUPTIME_AI_CLOUD_REQUIRED_TAG"),
        "{problem}"
    );
    assert_eq!(
        details.get("settingsProblem"),
        Some(&json!(ou_resource_policy::core::utf16_prefix(
            &problem,
            MAX_POSTURE_STRING_LENGTH
        )))
    );
    // Its own service by every name the project goes by, and what its setup command made under
    // the project's number too.
    for target in [
        "//run.googleapis.com/projects/prod-project/locations/europe-west1/services/ai-agent-posture",
        "//run.googleapis.com/projects/123456789012/locations/europe-west1/services/ai-agent-posture",
        "//run.googleapis.com/projects/123456789012/locations/*/services/oneuptime-ai-agent",
    ] {
        assert!(
            protected_targets(&cfg, &env).iter().any(|known| known == target),
            "{target}: {:?}",
            protected_targets(&cfg, &env)
        );
        assert!(probe.protected_targets.iter().any(|known| known == target));
    }
    // A metadata server that does not name the account: why, and what it did say.
    let env = EnvSource::from_pairs([(K_SERVICE_ENV, "ai-agent-posture-no-account")]);
    let cloud = fake_google((404, ""));
    let probe = probe_posture_with(
        &config(AiResourceType::GoogleCloudProject, "prod-project", &env),
        &env,
        cloud.runtime.clone(),
    )
    .await;
    assert!(!probe.reachable);
    assert_eq!(probe.reach_error.as_deref(), Some("The Google Cloud AI agent could not read its identity from the metadata server: the metadata server answered instance/service-accounts/default/email with HTTP 404: the agent has no service account attached"));
    let details = details_of(&probe);
    assert_eq!(
        details.get("gcpProjectNumber"),
        Some(&json!("123456789012"))
    );
    assert_eq!(details.get("gcpServiceAccount"), Some(&Value::Null));
    // No settings problem is said while the cloud does not answer.
    assert_eq!(details.get("settingsProblem"), None);
    Ok(())
}

#[tokio::test]
async fn an_agent_whose_settings_name_no_account_asks_its_cloud_which_one_it_is_in() {
    let ask = |provider, env: &EnvSource, cloud: &FakeCloud| {
        let (env, runtime) = (env.clone(), cloud.runtime.clone());
        async move { ask_account(provider, &env, runtime).await }
    };
    let account = |id: &str| Ok(id.to_string());

    // Amazon: the account its credentials are of, asked in the Region its task runs in.
    let env = aws_env("identity-aws", &[]);
    let cloud = fake_aws(json!({
        "TaskARN": "arn:aws:ecs:eu-west-1:123456789012:task/agents/0123456789abcdef"
    }));
    let asked = ask(CloudProvider::Aws, &env, &cloud).await;
    assert_eq!(asked, account("123456789012"));
    let urls = cloud.urls();
    assert_eq!(
        urls.last().map(String::as_str),
        Some("https://sts.eu-west-1.amazonaws.com/")
    );

    // Azure: the one subscription its managed identity can read, and none of several.
    let env = EnvSource::from_pairs([("AZURE_CLIENT_ID", "0b0b0b0b-a201-4000-8000-00000000a202")]);
    let own = azure_token("11111111-1111-1111-1111-111111111111");
    let azure = |ids: &'static [&'static str]| {
        let own = own.clone();
        fake_cloud(move |request| {
            if request.url.starts_with("http://169.254.169.254/") {
                let token = json!({ "access_token": own, "expires_in": "3599" });
                return answer(200, &token.to_string(), &[]);
            }
            let read: Vec<_> = ids
                .iter()
                .map(|id| json!({ "subscriptionId": id }))
                .collect();
            answer(200, &json!({ "value": read }).to_string(), &[])
        })
    };
    let one = azure(&["0000000A-0000-4000-8000-0000000000A1"]);
    assert_eq!(
        ask(CloudProvider::Azure, &env, &one).await,
        account("0000000a-0000-4000-8000-0000000000a1")
    );
    let urls = one.urls();
    let url = urls.last().map(String::as_str).unwrap_or_default();
    assert!(
        url.starts_with("https://management.azure.com/subscriptions?"),
        "{url}"
    );
    let two = azure(&[
        "0000000a-0000-4000-8000-0000000000a1",
        "0000000b-0000-4000-8000-0000000000b2",
    ]);
    let cannot_tell = |count: &str| {
        Err(format!("the agent's managed identity can read {count} subscriptions, so it cannot tell which one it serves. Set AZURE_SUBSCRIPTION_ID."))
    };
    let asked = ask(CloudProvider::Azure, &env, &two).await;
    assert_eq!(asked, cannot_tell("2"));
    let asked = ask(CloudProvider::Azure, &env, &azure(&[])).await;
    assert_eq!(asked, cannot_tell("0"));

    // Google Cloud: the project of the metadata server.
    let env = EnvSource::from_pairs([(K_SERVICE_ENV, "ai-agent-identity")]);
    let cloud = fake_google((200, "agent@prod-project.iam.gserviceaccount.com"));
    let asked = ask(CloudProvider::Gcp, &env, &cloud).await;
    assert_eq!(asked, account("prod-project"));

    // A cloud that does not answer names no account, and nothing stands in for it.
    let down = fake_cloud(|_| answer(503, "", &[]));
    for provider in CloudProvider::ALL {
        let env = aws_env("identity-down", &[("HOSTNAME", "box-1")]);
        let asked = ask(provider, &env, &down).await;
        assert!(asked.is_err(), "{provider:?}: {asked:?}");
    }
}

#[test]
fn the_posture_names_operations_within_its_limit_and_cloud_run_services_as_cloud_run_does() {
    let long: Vec<String> = (0..40)
        .map(|index| format!("operation-{index:02}"))
        .collect();
    let names: Vec<&str> = long.iter().map(String::as_str).collect();
    let joined = join_within(&names);
    assert!(joined.len() <= MAX_POSTURE_STRING_LENGTH);
    // 19 of them, with their commas, are 246 characters; a 20th would be 259.
    assert!(joined.ends_with(",operation-18"), "{joined}");
    for (name, valid) in [
        ("a", true),
        ("ai-agent", true),
        ("ai-agent-", false),
        ("Ai-agent", false),
        ("1agent", false),
        (&"a".repeat(49), true),
        (&"a".repeat(50), false),
    ] {
        assert_eq!(is_run_service_name(name), valid, "{name}");
    }
}
