//! Connections to AWS Security Hub that sign in to an IAM role, or as this server: on whose word
//! they may, what a test says of each step, and that a project never comes in where another can.
//! STS is a fake one, whose roles trust as their policies say; Security Hub lets in the keys it
//! handed out, and the server's own.

use crate::common::{
    api_key_headers, member_headers, outsider_headers, platform_parts, router, send, send_json,
};
use crate::support::{add_project, minutes_ago, server, text, Server, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_config::EnvSource;
use ou_domain_core::cloud_savings::aws::external_id_for_project;
use ou_domain_core::cloud_savings::aws::fake_sts::{FakeSts, RoleTrust, StsAsked};
use ou_domain_core::cloud_savings::clouds::{AwsIdentity, Clouds};
use ou_domain_platform::security_connections::run::{RunOptions, RunType};
use ou_domain_platform::security_connections::run_executor::RunRequest;
use ou_domain_platform::security_connections::SecurityConnections;
use ou_notifications::aws_credentials::{
    AwsChainOptions, AwsDefaultCredentialChain, AwsEnvironment,
};
use ou_notifications::aws_sts::{AwsCredentials, AwsStsClient};
use ou_security_connectors::testing::{answer, FakeApi};
use ou_security_connectors::{iso, HttpRequest};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// Settings a server is started with, each with its value.
type Settings<'a> = &'a [(&'a str, &'a str)];

const ALLOWED: (&str, &str) = (
    "SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY",
    "true",
);
const ROLE: &str = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub";
const KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
const KEY_SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
const POD_KEY_ID: &str = "ASIAPODIDENTITY00001";
const POD_SECRET: &str = "pod-secret-never-told";
const POD_TOKEN: &str = "pod-session-token-never-told";

const STEPS: [(&str, &str); 4] = [
    ("authentication", "Authenticate with AWS"),
    ("role-sign-in", "Sign in to the IAM role"),
    ("read-permission", "Read findings"),
    ("detections-available", "Findings available to import"),
];

/// The server's own identity: its pod's role, whose session the chain found.
fn pod() -> AwsStsClient {
    AwsStsClient::with_override(
        "http://127.0.0.1:9",
        AwsCredentials {
            access_key_id: POD_KEY_ID.to_string(),
            secret_access_key: POD_SECRET.to_string(),
            session_token: Some(POD_TOKEN.to_string()),
            expires_at: None,
        },
    )
}

/// A server with nothing its credentials could come from.
fn no_identity() -> AwsStsClient {
    let nothing = [("AWS_EC2_METADATA_DISABLED", "true")];
    let mut sts = AwsStsClient::default();
    sts.chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(
            nothing
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .into(),
        ),
        // Whoever runs this test may have a `~/.aws` of their own.
        home_directory: Some("/nowhere".to_string()),
        ..AwsChainOptions::default()
    }));
    sts
}

fn finding(id: &str) -> Value {
    json!({
        "Id": format!("arn:aws:guardduty:us-east-1:123456789012:detector/d4b0/finding/{id}"),
        "AwsAccountId": "123456789012",
        "CreatedAt": iso(minutes_ago(30)),
        "FirstObservedAt": iso(minutes_ago(40)),
        "Severity": { "Label": "MEDIUM" },
        "Title": format!("SSH brute force against i-{id}."),
    })
}

/// The key a request was signed with.
fn signer(request: &HttpRequest) -> String {
    let signed = request.header_value("authorization").unwrap_or_default();
    let id = signed.split("Credential=").nth(1).unwrap_or_default();
    id.split('/').next().unwrap_or_default().to_string()
}

/// The keys the requests to Security Hub were signed with, without those that follow one another.
fn signers(hub: &FakeApi) -> Vec<String> {
    let mut signers: Vec<String> = hub.requests().iter().map(signer).collect();
    signers.dedup();
    signers
}

/// A Security Hub with one finding, for whoever asks.
fn hub() -> Arc<FakeApi> {
    FakeApi::new(|_, _| Ok(answer(200, &json!({ "Findings": [finding("a1")] }))))
}

/// A server whose settings are `env`, that signs in to AWS as `identity`, and its connections to
/// `hub`.
struct Aws {
    server: Server,
    sts: FakeSts,
    hub: Arc<FakeApi>,
    connections: SecurityConnections,
}

fn environment(pairs: Settings<'_>) -> Arc<EnvSource> {
    Arc::new(EnvSource::from_pairs(pairs.iter().copied()))
}

impl Aws {
    async fn over(server: Server, env: Settings<'_>, identity: AwsStsClient) -> TestResult<Self> {
        let (sts, hub, env) = (FakeSts::start().await?, hub(), environment(env));
        let clouds = Clouds::local_as(
            sts.base(),
            AwsIdentity::Server(Arc::clone(&env), Arc::new(identity)),
        )?
        .with_cache(Arc::clone(&server.deps.cache));
        let connections = SecurityConnections::new(server.deps.clone().with_env(env))
            .with_transport(hub.clone())
            .with_clouds(clouds);
        Ok(Self {
            server,
            sts,
            hub,
            connections,
        })
    }

    fn routes(&self) -> Router {
        let (state, _) = platform_parts();
        router(Arc::new(
            state.with_security_connections(self.connections.clone()),
        ))
    }

    /// The report of a test that `project` asks for.
    async fn test(&self, project: Uuid, body: &Value) -> TestResult<Value> {
        let (user, project) = (Uuid::new_v4().to_string(), project.to_string());
        let headers = member_headers(&user, &project, "SecurityAdmin");
        let uri = "/api/security-event-connection/test";
        let response = send_json(&self.routes(), Method::POST, uri, &headers, body).await?;
        let report = response.json()?;
        assert_eq!(response.status, StatusCode::OK, "{report}");
        Ok(report)
    }

    /// The steps a test of settings that are not saved says of AWS.
    async fn steps(&self, project: Uuid, config: Value, secrets: Value) -> TestResult<Vec<Step>> {
        let body = json!({ "provider": "aws-security-hub", "config": config, "secrets": secrets });
        let report = self.test(project, &body).await?;
        for secret in [KEY_SECRET, POD_SECRET, POD_TOKEN, "role-session"] {
            assert!(!report.to_string().contains(secret), "{report}");
        }
        Ok(steps_of(&report))
    }

    /// Polls the connection of `project` now: the run it left.
    async fn poll(&self, project: Uuid, connection: Uuid) -> TestResult<Value> {
        let run = self
            .connections
            .enqueue(RunRequest {
                project_id: project,
                connection_id: connection,
                options: RunOptions {
                    run_type: RunType::Poll,
                    ..RunOptions::POLL
                },
                requested_by: None,
                is_scheduled: false,
            })
            .await
            .map_err(|refusal| refusal.to_string())?;
        self.connections.execute_run(run).await?;
        let runs = self.server.runs(connection).await?;
        Ok(runs.last().cloned().unwrap_or_default())
    }

    /// The sign-ins to roles STS was asked for, without the checks of the roles.
    fn sign_ins(&self) -> Vec<StsAsked> {
        let asked = self.sts.asked().into_iter();
        asked
            .filter(|asked| asked.action == "AssumeRole" && !asked.is_check)
            .collect()
    }
}

/// A step of a test: its key, how it went, and what it says.
#[derive(Debug, Clone, PartialEq)]
struct Step {
    key: String,
    status: String,
    message: String,
    remediation: String,
}

fn steps_of(report: &Value) -> Vec<Step> {
    let checks = report["checks"].as_array().into_iter().flatten();
    checks
        .filter(|check| STEPS.iter().any(|(key, _)| *key == text(check, "key")))
        .map(|check| {
            let named = STEPS.iter().find(|(key, _)| *key == text(check, "key"));
            assert_eq!(named.map(|(_, name)| *name), Some(text(check, "name")));
            Step {
                key: text(check, "key").to_string(),
                status: text(check, "status").to_string(),
                message: text(check, "message").to_string(),
                remediation: text(check, "remediation").to_string(),
            }
        })
        .collect()
}

/// The steps by their keys' first words and how they went.
fn outcome(steps: &[Step]) -> Vec<(&str, &str)> {
    steps
        .iter()
        .map(|step| (step.key.as_str(), step.status.as_str()))
        .collect()
}

/// The step that failed.
fn failed(steps: &[Step]) -> Step {
    let empty = Step {
        key: "none failed".to_string(),
        status: String::new(),
        message: String::new(),
        remediation: String::new(),
    };
    let mut failed = steps.iter().filter(|step| step.status == "fail");
    let first = failed.next().cloned().unwrap_or(empty);
    assert_eq!(failed.count(), 0, "{steps:?}");
    first
}

fn as_the_server() -> Value {
    json!({ "region": "eu-central-1", "authMethod": "server-identity" })
}

fn as_the_server_to(role: &str) -> Value {
    json!({ "region": "eu-central-1", "authMethod": "server-identity", "roleArn": role })
}

fn with_a_key_to(role: &str) -> Value {
    json!({ "region": "eu-central-1", "accessKeyId": KEY_ID, "roleArn": role })
}

fn the_key() -> Value {
    json!({ "secretAccessKey": KEY_SECRET })
}

fn external_id(project: Uuid) -> String {
    external_id_for_project(&project.to_string())
}

const WITHOUT_A_ROLE: [(&str, &str); 3] = [
    ("authentication", "pass"),
    ("read-permission", "pass"),
    ("detections-available", "pass"),
];
const WITH_A_ROLE: [(&str, &str); 4] = [
    ("authentication", "pass"),
    ("role-sign-in", "pass"),
    ("read-permission", "pass"),
    ("detections-available", "pass"),
];
const NOT_SIGNED_IN: [(&str, &str); 3] = [
    ("authentication", "fail"),
    ("read-permission", "skip"),
    ("detections-available", "skip"),
];
const NOT_LET_IN: [(&str, &str); 4] = [
    ("authentication", "pass"),
    ("role-sign-in", "fail"),
    ("read-permission", "skip"),
    ("detections-available", "skip"),
];

#[tokio::test]
async fn a_connection_signs_in_as_the_server_only_where_whoever_runs_it_lets_it() -> TestResult {
    let mut server = ou_testkit::or_skip!(server().await?);
    let told = "This OneUptime does not let connections sign in as its own AWS identity.";
    let ask = "Sign in with an access key, or ask whoever runs this OneUptime to set SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY=true and restart it.";
    let cloud = "Sign in with an access key, which can sign in to an IAM role.";
    // Not set, turned off, or not a yes; and never on OneUptime Cloud, whatever it says.
    let refused: [(Settings<'_>, bool, &str); 6] = [
        (&[], false, ask),
        (&[(ALLOWED.0, "false")], false, ask),
        (&[(ALLOWED.0, "")], false, ask),
        // An identity to sign in with is no leave to use it.
        (
            &[
                ("CLOUD_CONNECT_AWS_ACCESS_KEY_ID", "AKIACONNECT0000000001"),
                ("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY", "connect-secret"),
            ],
            false,
            ask,
        ),
        (&[ALLOWED], true, cloud),
        (&[ALLOWED, ("BILLING_ENABLED", "true")], false, cloud),
    ];
    for (env, is_billing, instead) in refused {
        server.deps = server.deps.clone().with_billing_enabled(is_billing);
        let aws = Aws::over(server, env, pod()).await?;
        let project = aws.server.project;
        aws.sts
            .trust(ROLE, RoleTrust::ExternalId(external_id(project)));
        for config in [as_the_server(), as_the_server_to(ROLE)] {
            let has_role = config.get("roleArn").is_some();
            let steps = aws.steps(project, config, json!({})).await?;
            let mut expected = NOT_SIGNED_IN.to_vec();
            if has_role {
                expected.insert(1, ("role-sign-in", "skip"));
            }
            assert_eq!(outcome(&steps), expected, "{env:?}");
            let step = failed(&steps);
            assert_eq!(
                (step.message.as_str(), step.remediation.as_str()),
                (told, instead)
            );
        }
        // An access key signs in to a role all the same.
        let steps = aws.steps(project, with_a_key_to(ROLE), the_key()).await?;
        assert_eq!(outcome(&steps), WITH_A_ROLE, "{env:?} {steps:?}");
        // The server's identity asked for nothing.
        assert!(aws
            .sts
            .asked()
            .iter()
            .all(|asked| asked.access_key_id == KEY_ID));
        assert!(signers(&aws.hub)
            .iter()
            .all(|key| key.starts_with("ASIAROLESESSION")));
        server = aws.server;
    }
    Ok(())
}

#[tokio::test]
async fn an_allowed_server_signs_in_as_itself_or_to_a_role() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let aws = Aws::over(server, &[ALLOWED], pod()).await?;
    let project = aws.server.project;

    let steps = aws.steps(project, as_the_server(), json!({})).await?;
    assert_eq!(outcome(&steps), WITHOUT_A_ROLE, "{steps:?}");
    assert_eq!(steps[0].message, "Security Hub in eu-central-1 accepted the request signed with this server's own AWS identity.");
    assert_eq!(signers(&aws.hub), [POD_KEY_ID]);
    assert!(aws.sts.asked().is_empty());

    aws.sts
        .trust(ROLE, RoleTrust::ExternalId(external_id(project)));
    let steps = aws
        .steps(project, as_the_server_to(ROLE), json!({}))
        .await?;
    assert_eq!(outcome(&steps), WITH_A_ROLE, "{steps:?}");
    assert_eq!(
        steps[0].message,
        "AWS accepted this server's own AWS identity."
    );
    assert_eq!(steps[1].message, format!("Signed in to {ROLE}."));
    assert_eq!(signers(&aws.hub), [POD_KEY_ID, "ASIAROLESESSION0001"]);

    // First it was seen to refuse an external id that is nobody's, for a session that may do
    // nothing; STS is asked in its partition's home Region.
    let asked = aws.sts.asked();
    let [check, sign_in] = asked.as_slice() else {
        return Err(format!("{asked:?}").into());
    };
    assert!(check.is_check && check.external_id != external_id(project));
    assert!(!sign_in.is_check);
    assert_eq!(sign_in.external_id, external_id(project));
    assert_eq!(
        (check.access_key_id.as_str(), sign_in.access_key_id.as_str()),
        (POD_KEY_ID, POD_KEY_ID)
    );
    assert_eq!(
        (check.region.as_str(), sign_in.region.as_str()),
        ("us-east-1", "us-east-1")
    );
    Ok(())
}

/// The confused deputy: the server's identity is one for all projects, so what keeps a project
/// out of another's AWS account is the external id, which is the server's to give.
#[tokio::test]
async fn a_project_is_not_let_in_to_a_role_that_trusts_another_projects_external_id() -> TestResult
{
    let server = ou_testkit::or_skip!(server().await?);
    let theirs = server.project;
    let other = add_project(&server.pool).await?;
    let aws = Aws::over(server, &[ALLOWED], pod()).await?;
    assert_ne!(external_id(theirs), external_id(other));
    aws.sts
        .trust(ROLE, RoleTrust::ExternalId(external_id(theirs)));

    let let_in = aws.steps(theirs, as_the_server_to(ROLE), json!({})).await?;
    assert_eq!(outcome(&let_in), WITH_A_ROLE, "{let_in:?}");
    let read = aws.hub.requests().len();

    // The other project knows the ARN. It is told its own external id, never theirs, nor what
    // AWS said, which names the server's identity.
    let steps = aws.steps(other, as_the_server_to(ROLE), json!({})).await?;
    assert_eq!(outcome(&steps), NOT_LET_IN, "{steps:?}");
    let step = failed(&steps);
    assert_eq!(
        step.message,
        "AWS did not let OneUptime sign in to the role."
    );
    assert!(step.remediation.contains(&external_id(other)), "{step:?}");
    let said = format!("{steps:?}");
    for hidden in [&external_id(theirs), POD_KEY_ID, "210987654321"] {
        assert!(!said.contains(hidden), "{said}");
    }

    // No setting names an external id: one that is sent is refused, not left out in silence.
    let chosen = json!({
        "region": "eu-central-1", "authMethod": "server-identity", "roleArn": ROLE,
        "externalId": external_id(theirs)
    });
    let (user, project) = (Uuid::new_v4().to_string(), other.to_string());
    let refused = send_json(
        &aws.routes(),
        Method::POST,
        "/api/security-event-connection/test",
        &member_headers(&user, &project, "SecurityAdmin"),
        &json!({ "provider": "aws-security-hub", "config": chosen, "secrets": {} }),
    )
    .await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        text(&refused.json()?, "error"),
        "Configuration contains an unknown setting \"externalId\" for AWS Security Hub."
    );

    // A role that lets anybody in is used by nobody.
    aws.sts.trust(ROLE, RoleTrust::AnyExternalId);
    for project in [theirs, other] {
        let steps = aws
            .steps(project, as_the_server_to(ROLE), json!({}))
            .await?;
        assert_eq!(outcome(&steps), NOT_LET_IN, "{steps:?}");
        let step = failed(&steps);
        assert!(
            step.message.contains("any project on this server"),
            "{step:?}"
        );
        assert!(step.remediation.contains(&external_id(project)), "{step:?}");
    }
    assert_eq!(aws.hub.requests().len(), read);
    Ok(())
}

#[tokio::test]
async fn a_test_names_the_step_that_failed_and_what_to_change() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let project = server.project;
    let aws = Aws::over(server, &[ALLOWED], pod()).await?;

    // The role is not there, or does not trust the key's account.
    let steps = aws.steps(project, with_a_key_to(ROLE), the_key()).await?;
    assert_eq!(outcome(&steps), NOT_LET_IN, "{steps:?}");
    let step = failed(&steps);
    assert!(
        step.message.ends_with(&format!(
            "is not authorized to perform: sts:AssumeRole on resource: {ROLE}"
        )),
        "{step:?}"
    );
    // This STS calls a user by the key's ID, which is told to nobody.
    assert!(!step.message.contains(KEY_ID), "{step:?}");
    assert!(step.remediation.contains("sts:AssumeRole"), "{step:?}");
    assert!(step.remediation.contains(&external_id(project)), "{step:?}");

    // The key is not one AWS knows.
    aws.sts
        .trust(ROLE, RoleTrust::ExternalId(external_id(project)));
    aws.sts.refuse_key(KEY_ID, "InvalidClientTokenId");
    let steps = aws.steps(project, with_a_key_to(ROLE), the_key()).await?;
    let expected = [
        ("authentication", "fail"),
        ("role-sign-in", "skip"),
        ("read-permission", "skip"),
        ("detections-available", "skip"),
    ];
    assert_eq!(outcome(&steps), expected, "{steps:?}");
    let step = failed(&steps);
    assert!(
        step.message
            .starts_with("AWS did not accept the access key: "),
        "{step:?}"
    );

    // Nor the server's own: that is for whoever runs it.
    aws.sts.refuse_key(POD_KEY_ID, "ExpiredToken");
    let steps = aws
        .steps(project, as_the_server_to(ROLE), json!({}))
        .await?;
    assert_eq!(outcome(&steps), expected, "{steps:?}");
    let step = failed(&steps);
    assert_eq!(
        step.message,
        "AWS did not accept this server's own AWS credentials."
    );
    assert!(
        step.remediation
            .starts_with("Ask whoever runs this OneUptime"),
        "{step:?}"
    );
    assert!(aws.hub.requests().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_server_without_an_identity_says_that_whoever_runs_it_can_give_it_one() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let project = server.project;
    let aws = Aws::over(server, &[ALLOWED], no_identity()).await?;
    aws.sts
        .trust(ROLE, RoleTrust::ExternalId(external_id(project)));
    for config in [as_the_server(), as_the_server_to(ROLE)] {
        let step = failed(&aws.steps(project, config, json!({})).await?);
        assert_eq!(step.key, "authentication");
        assert_eq!(
            step.message,
            "This server has no AWS credentials of its own that work."
        );
        assert!(step
            .remediation
            .contains("IAM role for its pod or its instance"));
    }
    assert!(aws.sts.asked().is_empty() && aws.hub.requests().is_empty());
    Ok(())
}

/// Cloud > Connect's key is there to sign in to customers' roles and may do nothing else: it signs
/// in to a role, and never reads the account it is of.
#[tokio::test]
async fn the_cloud_connect_key_signs_in_to_roles_and_reads_nothing_itself() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let project = server.project;
    let connect = "AKIACLOUDCONNECT0001";
    let env = [
        ALLOWED,
        ("CLOUD_CONNECT_AWS_ACCESS_KEY_ID", connect),
        ("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY", "connect-secret"),
    ];
    let aws = Aws::over(server, &env, pod()).await?;
    aws.sts
        .trust(ROLE, RoleTrust::ExternalId(external_id(project)));
    aws.steps(project, as_the_server(), json!({})).await?;
    aws.steps(project, as_the_server_to(ROLE), json!({}))
        .await?;
    assert_eq!(signers(&aws.hub), [POD_KEY_ID, "ASIAROLESESSION0001"]);
    assert!(aws
        .sts
        .asked()
        .iter()
        .all(|asked| asked.access_key_id == connect));
    Ok(())
}

#[tokio::test]
async fn polls_go_on_with_a_session_of_their_own_connection_until_it_ends() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let project = server.project;
    let aws = Aws::over(server, &[ALLOWED], pod()).await?;
    aws.sts
        .trust(ROLE, RoleTrust::ExternalId(external_id(project)));
    let to_the_role = || async {
        let config = as_the_server_to(ROLE);
        aws.server
            .connect("aws-security-hub", config, json!({}))
            .await
    };
    let (first, second) = (to_the_role().await?, to_the_role().await?);

    for connection in [first, first, second, second, first] {
        let run = aws.poll(project, connection).await?;
        assert_eq!(text(&run, "status"), "success", "{run}");
    }
    // One session each, asked for with the project's external id and named after the connection.
    let sign_ins = aws.sign_ins();
    assert_eq!(sign_ins.len(), 2, "{sign_ins:?}");
    assert_ne!(sign_ins[0].session_name, sign_ins[1].session_name);
    assert!(sign_ins
        .iter()
        .all(|asked| asked.external_id == external_id(project)));
    assert_eq!(
        signers(&aws.hub),
        [
            "ASIAROLESESSION0001",
            "ASIAROLESESSION0002",
            "ASIAROLESESSION0001"
        ]
    );
    // The role was checked once for each: what one connection found lets no other in.
    let checks = aws
        .sts
        .asked()
        .iter()
        .filter(|asked| asked.is_check)
        .count();
    assert_eq!(checks, 2);

    // The same finding, which each poll read, is one event of each connection.
    let row = aws.server.connection(first).await?;
    assert_eq!(row["lastError"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_session_about_to_end_is_not_used_for_another_poll() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let project = server.project;
    let aws = Aws::over(server, &[ALLOWED], pod()).await?;
    aws.sts
        .trust(ROLE, RoleTrust::ExternalId(external_id(project)));
    let connection = aws
        .server
        .connect("aws-security-hub", as_the_server_to(ROLE), json!({}))
        .await?;
    aws.sts.end_sessions_at(Utc::now() + Duration::minutes(4));
    for _ in 0..2 {
        let run = aws.poll(project, connection).await?;
        assert_eq!(text(&run, "status"), "success", "{run}");
    }
    assert_eq!(
        signers(&aws.hub),
        ["ASIAROLESESSION0001", "ASIAROLESESSION0002"]
    );
    Ok(())
}

/// A connection saved while it was allowed does not outlive that.
#[tokio::test]
async fn turning_the_setting_off_ends_what_was_saved_before() -> TestResult {
    let server = ou_testkit::or_skip!(server().await?);
    let project = server.project;
    let connection = server
        .connect("aws-security-hub", as_the_server(), json!({}))
        .await?;
    let allowed = Aws::over(server, &[ALLOWED], pod()).await?;
    let run = allowed.poll(project, connection).await?;
    assert_eq!(text(&run, "status"), "success", "{run}");

    let off = Aws::over(allowed.server, &[(ALLOWED.0, "false")], pod()).await?;
    let run = off.poll(project, connection).await?;
    let told = "This OneUptime does not let connections sign in as its own AWS identity.";
    assert_eq!(
        (text(&run, "status"), text(&run, "error")),
        ("failed", told)
    );
    // A run keeps what stopped it under the name of the step that failed.
    let mut checks = run["result"]["checks"].as_array().into_iter().flatten();
    let failure = checks
        .find(|check| text(check, "key") == "failure")
        .ok_or("the run keeps no failure")?;
    assert_eq!(text(failure, "name"), "Authenticate with AWS");
    assert!(
        text(failure, "remediation").contains(ALLOWED.0),
        "{failure}"
    );
    let row = off.server.connection(connection).await?;
    assert_eq!(text(&row, "lastError"), told);
    assert!(off.hub.requests().is_empty());
    Ok(())
}

const ROLE_SETUP: &str = "/api/security-event-connection/aws-role-setup";

#[tokio::test]
async fn a_form_is_told_what_a_role_of_its_project_has_to_trust() -> TestResult {
    let mut server = ou_testkit::or_skip!(server().await?);
    let project = server.project;
    let other = add_project(&server.pool).await?;
    let user = Uuid::new_v4().to_string();
    let principal = "arn:aws:iam::210987654321:root";
    let cases: [(Settings<'_>, bool, bool); 3] = [
        (&[ALLOWED], false, true),
        (&[], false, false),
        (&[ALLOWED], true, false),
    ];
    for (env, is_billing, is_allowed) in cases {
        server.deps = server.deps.clone().with_billing_enabled(is_billing);
        let aws = Aws::over(server, env, pod()).await?;
        for asking in [project, other] {
            let asking_text = asking.to_string();
            let headers = member_headers(&user, &asking_text, "SecurityAdmin");
            let response = send(&aws.routes(), Method::GET, ROLE_SETUP, &headers, None).await?;
            assert_eq!(response.status, StatusCode::OK);
            let mut expected = json!({
                "isServerIdentityAllowed": is_allowed,
                "externalId": external_id(asking),
            });
            if is_allowed {
                expected["trustedPrincipalArn"] = principal.into();
            }
            assert_eq!(response.json()?, expected);
        }
        // Who the server is, is not asked where nobody may sign in as it.
        assert_eq!(aws.sts.asked().is_empty(), !is_allowed);
        server = aws.server;
    }

    // Allowed, but nobody at AWS knows the server: no principal to trust.
    server.deps = server.deps.clone().with_billing_enabled(false);
    let aws = Aws::over(server, &[ALLOWED], no_identity()).await?;
    let project_text = project.to_string();
    let headers = member_headers(&user, &project_text, "ProjectOwner");
    let response = send(&aws.routes(), Method::GET, ROLE_SETUP, &headers, None).await?;
    assert_eq!(
        response.json()?,
        json!({ "isServerIdentityAllowed": true, "externalId": external_id(project) })
    );

    // Asked by who may set a connection up, for their own project.
    let refused = [
        (Vec::new(), StatusCode::UNAUTHORIZED),
        (
            member_headers(&user, &project_text, "SecurityViewer"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            outsider_headers(&user, &project_text),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            api_key_headers(&project_text),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ];
    for (headers, status) in refused {
        let response = send(&aws.routes(), Method::GET, ROLE_SETUP, &headers, None).await?;
        assert_eq!(response.status, status, "{headers:?}");
        let said = response.json()?.to_string();
        assert!(!said.contains(&external_id(project)), "{said}");
    }
    Ok(())
}
