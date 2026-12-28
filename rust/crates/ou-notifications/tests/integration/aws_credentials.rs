//! The server's own AWS credentials, found where every AWS SDK finds them (Node's
//! `AwsDefaultCredentialChain`), and `GET /server-aws-identity`, which says which identity they
//! are: each source read from files and from local servers in STS's, the container agents' and
//! the instance metadata service's place.
use crate::router_support::{get_with_headers, router};
use crate::support::{Answer, FakeServer, TestResult};
use async_trait::async_trait;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use ou_notifications::aws_credentials::{
    AwsChainOptions, AwsCredentialSource, AwsDefaultCredentialChain, AwsEnvironment,
    NO_AWS_CREDENTIALS_MESSAGE,
};
use ou_notifications::router::admin_email::{
    RequestSession, RequestSessions, MASTER_ADMIN_ONLY_MESSAGE,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::server_aws_identity::ServerAwsIdentityCheck;
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

const ROLE_ARN: &str = "arn:aws:iam::111122223333:role/oneuptime";

/// A chain over `variables` alone, at a time the test moves.
struct Chain {
    chain: Arc<AwsDefaultCredentialChain>,
    now: Arc<Mutex<DateTime<Utc>>>,
}

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.with_timezone(&Utc))
        .unwrap_or_default()
}

fn chain(variables: &[(&str, &str)], sts: Option<&FakeServer>, writable: bool) -> Chain {
    let now = Arc::new(Mutex::new(at("2026-12-17T12:00:00Z")));
    let clock = Arc::clone(&now);
    let env: BTreeMap<String, String> = variables
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .chain([("PATH".to_string(), "/usr/bin:/bin".to_string())])
        .collect();
    let chain = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(env),
        now: Arc::new(move || *clock.lock()),
        can_write_file: Arc::new(move |_| writable),
        home_directory: Some("/nonexistent-home".to_string()),
        sts_origin: sts.map(|server| server.base.clone()),
        ..AwsChainOptions::default()
    });
    Chain {
        chain: Arc::new(chain),
        now,
    }
}

fn write(dir: &Path, name: &str, text: &str) -> Result<String, std::io::Error> {
    let path = dir.join(name);
    std::fs::write(&path, text)?;
    Ok(path.to_string_lossy().into_owned())
}

async fn problem(chain: &AwsDefaultCredentialChain) -> String {
    match chain.credentials(Some("eu-west-1")).await {
        Ok(credentials) => format!("credentials from {:?}", credentials.source),
        Err(error) => error.message,
    }
}

#[tokio::test]
async fn keys_in_the_environment_come_first_and_both_are_needed() -> TestResult {
    let both = chain(
        &[
            ("AWS_ACCESS_KEY_ID", " AKIAENV "),
            ("AWS_SECRET_ACCESS_KEY", "env-secret"),
            ("AWS_SESSION_TOKEN", "env-token"),
            ("AWS_PROFILE", "ignored"),
        ],
        None,
        false,
    );
    let found = both.chain.credentials(None).await?;
    assert_eq!(found.access_key_id, "AKIAENV");
    assert_eq!(found.session_token.as_deref(), Some("env-token"));
    assert_eq!(found.source, AwsCredentialSource::Environment);
    let one = chain(&[("AWS_SECRET_ACCESS_KEY", "env-secret")], None, false);
    assert_eq!(
        problem(&one.chain).await,
        "AWS_SECRET_ACCESS_KEY is set on this server, but AWS_ACCESS_KEY_ID is not. Set both, or neither to use the server's IAM role."
    );
    // Nothing set up and the metadata service turned off: no source at all.
    let none = chain(&[("AWS_EC2_METADATA_DISABLED", "TRUE")], None, false);
    assert_eq!(none.chain.source(), None);
    assert_eq!(problem(&none.chain).await, NO_AWS_CREDENTIALS_MESSAGE);
    Ok(())
}

#[tokio::test]
async fn a_profile_s_keys_or_credential_process_are_read_from_the_files() -> TestResult {
    let dir = tempfile::tempdir()?;
    let credentials = write(
        dir.path(),
        "credentials",
        "[default]\naws_access_key_id = AKIADEFAULT\naws_secret_access_key = d\n\n[oneuptime]\naws_access_key_id=AKIAPROFILE\naws_secret_access_key = p ; a comment\n",
    )?;
    let named = chain(
        &[
            ("AWS_PROFILE", "oneuptime"),
            ("AWS_SHARED_CREDENTIALS_FILE", &credentials),
        ],
        None,
        false,
    );
    let found = named.chain.credentials(None).await?;
    assert_eq!(
        (
            found.access_key_id.as_str(),
            found.secret_access_key.as_str()
        ),
        ("AKIAPROFILE", "p")
    );
    assert_eq!(found.source, AwsCredentialSource::Profile);

    let missing = chain(
        &[
            ("AWS_PROFILE", "elsewhere"),
            ("AWS_SHARED_CREDENTIALS_FILE", &credentials),
        ],
        None,
        false,
    );
    assert_eq!(
        problem(&missing.chain).await,
        format!("The AWS profile elsewhere is in neither /nonexistent-home/.aws/config nor {credentials}. Add it to one of them, or set AWS_PROFILE to a profile that is there.")
    );
    let gone = dir.path().join("gone").to_string_lossy().into_owned();
    let unread = chain(&[("AWS_CONFIG_FILE", &gone)], None, false);
    assert_eq!(
        problem(&unread.chain).await,
        format!("AWS_CONFIG_FILE names {gone}, which could not be read: ENOENT: no such file or directory, open '{gone}'. Mount the file there, where OneUptime can read it.")
    );

    // A credential_process: its program run from a file the server cannot change.
    let program = write(
        dir.path(),
        "signing-helper",
        "#!/bin/sh\nprintf '{\"Version\": 1, \"AccessKeyId\": \"ASIAPROCESS\", \"SecretAccessKey\": \"s\", \"SessionToken\": \"t\", \"Expiration\": \"2026-12-17T13:00:00Z\"}'\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    }
    let config = write(
        dir.path(),
        "config",
        &format!("[profile anywhere]\ncredential_process = {program} --profile x\n"),
    )?;
    let process = |writable: bool| {
        chain(
            &[("AWS_PROFILE", "anywhere"), ("AWS_CONFIG_FILE", &config)],
            None,
            writable,
        )
    };
    let found = process(false).chain.credentials(None).await?;
    assert_eq!(found.access_key_id, "ASIAPROCESS");
    assert_eq!(found.expires_at, Some(at("2026-12-17T13:00:00Z")));
    assert_eq!(
        problem(&process(true).chain).await,
        format!("OneUptime runs a credential_process only from a file it cannot change, and it can change {config}. Mount the file read-only: end its Docker Compose volume with :ro (a Kubernetes ConfigMap or Secret volume is read-only already).")
    );
    // A program that prints another version of the answer: a file, as the shell would take the
    // quotes off a JSON printed by a command line.
    let version_2 = write(
        dir.path(),
        "version-2",
        "#!/bin/sh\nprintf '{\"Version\": 2}'\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&version_2, std::fs::Permissions::from_mode(0o755))?;
    }
    for (line, said) in [
        (
            "signing-helper".to_string(),
            "names its program without its full path. Write the full path, such as /usr/local/bin/aws_signing_helper.".to_string(),
        ),
        (
            "/bin/sh -c 'exit 4'".to_string(),
            "The credential_process program /bin/sh of the AWS profile anywhere exited with code 4. Run it in the server's container to see why: OneUptime never reads what it writes to stderr.".to_string(),
        ),
        (
            version_2.clone(),
            format!("The credential_process program {version_2} of the AWS profile anywhere printed Version 2, and OneUptime reads Version 1."),
        ),
    ] {
        let file = write(
            dir.path(),
            "config-2",
            &format!("[profile anywhere]\ncredential_process = {line}\n"),
        )?;
        let other = chain(
            &[("AWS_PROFILE", "anywhere"), ("AWS_CONFIG_FILE", &file)],
            None,
            false,
        );
        let message = problem(&other.chain).await;
        assert!(message.ends_with(&said), "{line}: {message}");
    }
    // A profile that signs in another way says so.
    let sso = write(
        dir.path(),
        "config-3",
        "[profile sso]\nsso_session = mine\n",
    )?;
    let other = chain(
        &[("AWS_PROFILE", "sso"), ("AWS_CONFIG_FILE", &sso)],
        None,
        false,
    );
    assert_eq!(
        problem(&other.chain).await,
        "The AWS profile sso signs in with sso_session, which OneUptime does not read from a profile. Give the profile a credential_process, or aws_access_key_id and aws_secret_access_key."
    );
    Ok(())
}

#[tokio::test]
async fn a_web_identity_token_is_traded_at_sts_and_never_shown() -> TestResult {
    let dir = tempfile::tempdir()?;
    let token = write(dir.path(), "token", "eyJ.web-identity-token.sig\n")?;
    let sts = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "AssumeRoleWithWebIdentityResponse": { "AssumeRoleWithWebIdentityResult": { "Credentials": {
            "AccessKeyId": "ASIAWEB", "SecretAccessKey": "web-secret", "SessionToken": "web-token", "Expiration": 1_797_512_400
        } } } }),
    )])
    .await?;
    let web = chain(
        &[
            ("AWS_ROLE_ARN", ROLE_ARN),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", &token),
        ],
        Some(&sts),
        false,
    );
    let found = web.chain.credentials(Some("eu-west-1")).await?;
    assert_eq!(found.access_key_id, "ASIAWEB");
    assert_eq!(found.source, AwsCredentialSource::WebIdentity);
    let asked = sts.requests();
    assert_eq!(asked.len(), 1);
    let request = asked.first().ok_or("STS was not asked")?;
    assert_eq!(request.form_field("Action"), "AssumeRoleWithWebIdentity");
    assert_eq!(request.form_field("RoleArn"), ROLE_ARN);
    assert_eq!(
        request.form_field("WebIdentityToken"),
        "eyJ.web-identity-token.sig"
    );
    assert!(request
        .form_field("RoleSessionName")
        .starts_with("oneuptime-"));
    assert_eq!(request.header("accept"), "application/json");
    // Asked again only once they near their end.
    web.chain.credentials(None).await?;
    assert_eq!(sts.requests().len(), 1);
    *web.now.lock() = at("2026-12-17T13:56:00Z");
    web.chain.credentials(None).await?;
    assert_eq!(sts.requests().len(), 2);

    let refusing = FakeServer::start(vec![Answer::new(
        403,
        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized: eyJ.web-identity-token.sig</Message></Error></ErrorResponse>",
    )])
    .await?;
    let refused = chain(
        &[
            ("AWS_ROLE_ARN", ROLE_ARN),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", &token),
        ],
        Some(&refusing),
        false,
    );
    assert_eq!(
        problem(&refused.chain).await,
        format!("AWS STS did not let this server assume the role {ROLE_ARN} (HTTP 403 AccessDenied). Check that the role's trust policy allows sts:AssumeRoleWithWebIdentity for this cluster's OIDC provider and OneUptime's service account. AWS STS said: Not authorized: [redacted].")
    );
    // A refusal that would come again is remembered for ten seconds, then asked again.
    problem(&refused.chain).await;
    assert_eq!(refusing.requests().len(), 1);
    *refused.now.lock() = at("2026-12-17T12:00:11Z");
    problem(&refused.chain).await;
    assert_eq!(refusing.requests().len(), 2);

    let gone = dir.path().join("rotated").to_string_lossy().into_owned();
    let unread = chain(
        &[
            ("AWS_ROLE_ARN", ROLE_ARN),
            ("AWS_WEB_IDENTITY_TOKEN_FILE", &gone),
        ],
        Some(&sts),
        false,
    );
    let error = unread
        .chain
        .credentials(None)
        .await
        .err()
        .ok_or("no error")?;
    assert!(error.is_retryable);
    assert_eq!(
        error.message,
        format!("The web identity token at {gone} could not be read: ENOENT: no such file or directory, open '{gone}'.")
    );
    Ok(())
}

#[tokio::test]
async fn a_container_agent_is_asked_with_its_token_file() -> TestResult {
    let dir = tempfile::tempdir()?;
    let token = write(dir.path(), "eks-token", "pod-identity-token\n")?;
    let agent = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "AccessKeyId": "ASIAPOD", "SecretAccessKey": "pod-secret", "Token": "pod-session", "Expiration": "2026-12-17T18:00:00Z" }),
    )])
    .await?;
    let full_uri = format!("{}/v1/credentials", agent.base);
    let pod = chain(
        &[
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", &full_uri),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", &token),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "not-this-one"),
        ],
        None,
        false,
    );
    let found = pod.chain.credentials(None).await?;
    assert_eq!(found.access_key_id, "ASIAPOD");
    assert_eq!(found.session_token.as_deref(), Some("pod-session"));
    let asked = agent.requests();
    let request = asked.first().ok_or("the agent was not asked")?;
    assert_eq!(request.path, "/v1/credentials");
    assert_eq!(request.header("authorization"), "pod-identity-token");
    assert_eq!(pod.chain.container_agent(), Some("other"));

    for (uri, allowed) in [
        ("http://credentials.example.com/v1", false),
        ("https://user:pass@credentials.example.com/v1", false),
    ] {
        let elsewhere = chain(&[("AWS_CONTAINER_CREDENTIALS_FULL_URI", uri)], None, false);
        assert_eq!(
            problem(&elsewhere.chain).await
                == "AWS_CONTAINER_CREDENTIALS_FULL_URI must be an https address, or http to a loopback address or the ECS or EKS Pod Identity agent (169.254.170.2, 169.254.170.23).",
            !allowed,
            "{uri}"
        );
    }
    let relative = chain(
        &[("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "v2/credentials")],
        None,
        false,
    );
    assert_eq!(
        problem(&relative.chain).await,
        "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI is not a path on Amazon ECS's credentials endpoint. Leave it as Amazon ECS sets it."
    );

    let refusing = FakeServer::start(vec![Answer::new(
        403,
        "token pod-identity-token is not valid",
    )])
    .await?;
    let refused_uri = format!("{}/v1/credentials", refusing.base);
    let refused = chain(
        &[
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", &refused_uri),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", &token),
        ],
        None,
        false,
    );
    let host = refusing.base.trim_start_matches("http://").to_string();
    assert_eq!(
        problem(&refused.chain).await,
        format!("The container credentials endpoint ({host}) refused to give this server credentials (HTTP 403). It said: token [redacted] is not valid.")
    );
    Ok(())
}

#[tokio::test]
async fn the_instance_profile_is_read_with_an_imdsv2_session() -> TestResult {
    let metadata = FakeServer::start(vec![
        Answer::new(200, "imds-session-token"),
        Answer::new(200, "oneuptime-node\n"),
        Answer::json(
            200,
            &json!({ "Code": "Success", "AccessKeyId": "ASIAEC2", "SecretAccessKey": "ec2-secret", "Token": "ec2-token", "Expiration": "2026-12-17T18:00:00Z" }),
        ),
    ])
    .await?;
    let instance = chain(
        &[("AWS_EC2_METADATA_SERVICE_ENDPOINT", &metadata.base)],
        None,
        false,
    );
    assert_eq!(
        instance.chain.source(),
        Some(AwsCredentialSource::InstanceProfile)
    );
    let found = instance.chain.credentials(None).await?;
    assert_eq!(found.access_key_id, "ASIAEC2");
    let asked = metadata.requests();
    let paths: Vec<(String, String)> = asked
        .iter()
        .map(|request| (request.method.to_string(), request.path.clone()))
        .collect();
    assert_eq!(
        paths,
        [
            ("PUT".to_string(), "/latest/api/token".to_string()),
            (
                "GET".to_string(),
                "/latest/meta-data/iam/security-credentials/".to_string()
            ),
            (
                "GET".to_string(),
                "/latest/meta-data/iam/security-credentials/oneuptime-node".to_string()
            ),
        ]
    );
    assert_eq!(
        asked.first().map(|request| request
            .header("x-aws-ec2-metadata-token-ttl-seconds")
            .to_string()),
        Some("21600".to_string())
    );
    assert!(asked
        .iter()
        .skip(1)
        .all(|request| request.header("x-aws-ec2-metadata-token") == "imds-session-token"));

    let no_role = FakeServer::start(vec![Answer::new(200, "token"), Answer::new(404, "")]).await?;
    let without = chain(
        &[("AWS_EC2_METADATA_SERVICE_ENDPOINT", &no_role.base)],
        None,
        false,
    );
    assert_eq!(
        problem(&without.chain).await,
        "This EC2 instance has no IAM role. Attach an instance profile to it, or give the server an IAM role another way."
    );
    let bad = chain(
        &[("AWS_EC2_METADATA_SERVICE_ENDPOINT", "file:///etc/passwd")],
        None,
        false,
    );
    assert_eq!(
        problem(&bad.chain).await,
        "AWS_EC2_METADATA_SERVICE_ENDPOINT is not an http or https address, such as http://169.254.169.254."
    );
    Ok(())
}

#[tokio::test]
async fn callers_that_ask_together_share_one_fetch() -> TestResult {
    let fetch = || {
        [
            Answer::new(200, "imds-session-token"),
            Answer::new(200, "oneuptime-node"),
            Answer::json(
                200,
                &json!({ "AccessKeyId": "ASIAEC2", "SecretAccessKey": "ec2-secret", "Token": "ec2-token", "Expiration": "2026-12-17T18:00:00Z" }),
            ),
        ]
    };
    let metadata = FakeServer::start(fetch().into_iter().chain(fetch()).collect()).await?;
    let instance = chain(
        &[("AWS_EC2_METADATA_SERVICE_ENDPOINT", &metadata.base)],
        None,
        false,
    );
    let (first, second, third) = tokio::join!(
        instance.chain.credentials(None),
        instance.chain.credentials(None),
        instance.chain.credentials(None)
    );
    assert_eq!(first?.access_key_id, "ASIAEC2");
    assert_eq!(second?.access_key_id, "ASIAEC2");
    assert_eq!(third?.access_key_id, "ASIAEC2");
    assert_eq!(metadata.requests().len(), 3);
    // AWS no longer takes others that were fetched before: these stay.
    assert!(instance.chain.forget("ASIAEARLIER"));
    instance.chain.credentials(None).await?;
    assert_eq!(metadata.requests().len(), 3);
    // Forgotten when AWS no longer takes them.
    assert!(instance.chain.forget("ASIAEC2"));
    instance.chain.credentials(None).await?;
    assert_eq!(metadata.requests().len(), 6);
    Ok(())
}

/// Every request's session is the one it is told to be.
#[derive(Debug)]
struct Sessions(RequestSession);

#[async_trait]
impl RequestSessions for Sessions {
    async fn read(&self, _headers: &HeaderMap) -> Result<RequestSession, (ExceptionCode, String)> {
        Ok(self.0)
    }
}

fn identity_router(session: RequestSession, check: ServerAwsIdentityCheck) -> axum::Router {
    router(NotificationRouterState {
        request_sessions: Some(Arc::new(Sessions(session))),
        server_aws_identity: check,
        ..NotificationRouterState::default()
    })
}

#[tokio::test]
async fn a_master_admin_sees_which_identity_the_server_signs_in_as() -> TestResult {
    let sts = FakeServer::start(vec![Answer::new(
        200,
        "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:sts::111122223333:assumed-role/oneuptime/i-1</Arn><UserId>AROA:i-1</UserId><Account>111122223333</Account></GetCallerIdentityResult></GetCallerIdentityResponse>",
    )])
    .await?;
    let keys = chain(
        &[
            ("AWS_ACCESS_KEY_ID", "AKIAENV"),
            ("AWS_SECRET_ACCESS_KEY", "env-secret"),
        ],
        None,
        false,
    );
    let admin = RequestSession::User {
        is_master_admin: true,
    };
    let app = identity_router(
        admin,
        ServerAwsIdentityCheck::new(Arc::clone(&keys.chain), Some(sts.base.clone())),
    );
    for path in [
        "/server-aws-identity?region=eu-west-1",
        "/api/notification/server-aws-identity",
    ] {
        let reply = get_with_headers(&app, path, &[]).await?;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert_eq!(
            reply.json()?,
            json!({
                "isSignedIn": true,
                "arn": "arn:aws:sts::111122223333:assumed-role/oneuptime/i-1",
                "account": "111122223333",
                "via": "environment",
            })
        );
    }
    let asked = sts.requests();
    let request = asked.first().ok_or("STS was not asked")?;
    assert_eq!(request.form_field("Action"), "GetCallerIdentity");
    assert!(request
        .header("authorization")
        .contains("/eu-west-1/sts/aws4_request"));

    // AWS no longer takes the keys: said, and the chain asked again next time.
    let refusing = FakeServer::start(vec![Answer::new(
        403,
        "<ErrorResponse><Error><Code>InvalidClientTokenId</Code><Message>The security token included in the request is invalid.</Message></Error></ErrorResponse>",
    )])
    .await?;
    let app = identity_router(
        admin,
        ServerAwsIdentityCheck::new(Arc::clone(&keys.chain), Some(refusing.base.clone())),
    );
    let reply = get_with_headers(&app, "/server-aws-identity", &[]).await?;
    assert_eq!(
        reply.json()?,
        json!({
            "isSignedIn": false,
            "via": "environment",
            "problem": "AWS did not say which identity this server signs in as. AWS sign-in check failed with HTTP 403: InvalidClientTokenId: The security token included in the request is invalid.",
        })
    );

    // No credentials: the chain's words, and no source.
    let none = chain(&[("AWS_EC2_METADATA_DISABLED", "true")], None, false);
    let app = identity_router(
        admin,
        ServerAwsIdentityCheck::new(Arc::clone(&none.chain), Some(sts.base.clone())),
    );
    let reply = get_with_headers(&app, "/server-aws-identity", &[]).await?;
    assert_eq!(
        reply.json()?,
        json!({ "isSignedIn": false, "problem": NO_AWS_CREDENTIALS_MESSAGE })
    );

    // Only a master admin asks.
    let app = identity_router(
        RequestSession::User {
            is_master_admin: false,
        },
        ServerAwsIdentityCheck::new(Arc::clone(&keys.chain), Some(sts.base.clone())),
    );
    let reply = get_with_headers(&app, "/server-aws-identity", &[]).await?;
    // Node's NotAuthorizedException is a 422.
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply.json()?["message"], MASTER_ADMIN_ONLY_MESSAGE);
    assert_eq!(sts.requests().len(), 2);
    Ok(())
}
