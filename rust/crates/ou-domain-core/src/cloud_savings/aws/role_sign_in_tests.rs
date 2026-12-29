//! The one sign-in to a customer's IAM role, against a fake STS that lets in as a role's trust
//! policy says: whose external id is given, when the role is checked first, and which session is
//! used again.

use super::super::clouds::AwsIdentity;
use super::fake_sts::{FakeSts, RoleTrust};
use super::*;
use ou_config::EnvSource;
use ou_notifications::aws_credentials::{
    AwsChainOptions, AwsDefaultCredentialChain, AwsEnvironment, NO_AWS_CREDENTIALS_MESSAGE,
};
use ou_notifications::aws_sts::{AwsCredentials, AwsStsClient};
use std::collections::BTreeMap;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ROLE: &str = "arn:aws:iam::123456789012:role/OneUptimeSecurityHub";
const REGION: &str = "us-east-1";
const PROJECT: &str = "0c8e5c1e-1f0d-4f8f-9a35-1c2a5d2f7e10";
const OTHER_PROJECT: &str = "7d0f3b52-6f4a-4a0e-8f0b-9b8f4f1f2c33";
const CONNECTION: &str = "3f1d6c2a-0f7e-4f1a-8a77-5d2b8e6c9a01";

const FRESH: AssumeRoleOptions = AssumeRoleOptions {
    no_cache: true,
    keeps_verdict: false,
};
const FRESH_AND_KEPT: AssumeRoleOptions = AssumeRoleOptions {
    no_cache: true,
    keeps_verdict: true,
};

fn server_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIASERVERKEYEXAMPLE".to_string(),
        secret_access_key: "server-secret-access-key-0000".to_string(),
        session_token: None,
    }
}

fn own_key(secret: &str) -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIAPROJECTKEYEXAMPL".to_string(),
        secret_access_key: secret.to_string(),
        session_token: None,
    }
}

fn as_this_oneuptime<'a>(project_id: &'a str, connection_id: &'a str) -> RoleSignIn<'a> {
    RoleSignIn {
        project_id,
        connection_id,
        role_arn: ROLE,
        region: REGION,
        own_key: None,
    }
}

async fn session_key(
    clouds: &Clouds,
    sign_in: &RoleSignIn<'_>,
    options: AssumeRoleOptions,
) -> Result<String, String> {
    sign_in_to_role(clouds, sign_in, options)
        .await
        .map(|session| session.keys.access_key_id)
        .map_err(|failure| format!("{failure:?}"))
}

/// The confused deputy: every project signs in as the same OneUptime, so a role is opened with the
/// external id of the project that asks, never with one it could choose.
#[tokio::test]
async fn a_role_is_opened_only_with_the_external_id_of_the_project_that_asks() -> TestResult {
    let sts = FakeSts::start().await?;
    let external_id = external_id_for_project(PROJECT);
    sts.trust(ROLE, RoleTrust::ExternalId(external_id.clone()));
    let clouds = Clouds::local(sts.base(), server_keys())?;

    let theirs = as_this_oneuptime(PROJECT, CONNECTION);
    let first = sign_in_to_role(&clouds, &theirs, AssumeRoleOptions::default())
        .await
        .map_err(|failure| format!("{failure:?}"))?;
    let (issued_at, until) = first.issued.ok_or("a new session")?;
    assert!(until > issued_at);
    let asked = sts.asked();
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|asked| {
        asked.region == REGION
            && asked.role_arn == ROLE
            && asked.access_key_id == server_keys().access_key_id
            && asked.session_name == "OneUptime-3f1d6c2a0f7e4f1a8a775d2b8e6c9a01"
    }));
    // The check gives an id that is no project's, and asks for a session that may do nothing.
    assert!(asked[0].is_check && asked[0].external_id != external_id);
    assert!(!asked[1].is_check);
    assert_eq!(asked[1].external_id, external_id);

    // Kept for this connection: nothing more is asked, of the role or of its check.
    let again = sign_in_to_role(&clouds, &theirs, AssumeRoleOptions::default())
        .await
        .map_err(|failure| format!("{failure:?}"))?;
    assert_eq!(again.keys, first.keys);
    assert!(again.issued.is_none());
    assert_eq!(sts.asked().len(), 2);

    // Another project that knows the role's ARN is let in neither by the kept session nor by AWS.
    let stranger = as_this_oneuptime(OTHER_PROJECT, CONNECTION);
    let refused = sign_in_to_role(&clouds, &stranger, AssumeRoleOptions::default()).await;
    assert!(
        matches!(&refused, Err(RoleSignInFailure::SignIn(error)) if error_code(&error.body) == TRUST_REFUSAL_CODE),
        "{refused:?}"
    );
    let last = sts.asked().pop().ok_or("asked")?;
    assert_eq!(last.external_id, external_id_for_project(OTHER_PROJECT));
    assert_eq!(sts.sessions(), 1);

    // Another connection of the same project has a session of its own.
    let another = as_this_oneuptime(PROJECT, OTHER_PROJECT);
    let key = session_key(&clouds, &another, AssumeRoleOptions::default()).await?;
    assert_ne!(key, first.keys.access_key_id);
    Ok(())
}

#[tokio::test]
async fn a_role_that_takes_any_external_id_is_never_used() -> TestResult {
    let sts = FakeSts::start().await?;
    sts.trust(ROLE, RoleTrust::AnyExternalId);
    let clouds = Clouds::local(sts.base(), server_keys())?;
    let sign_in = as_this_oneuptime(PROJECT, CONNECTION);

    // A test of what is not saved keeps nothing: the next one checks again.
    for asked in 1..=2 {
        let refused = sign_in_to_role(&clouds, &sign_in, FRESH).await;
        assert!(matches!(
            refused,
            Err(RoleSignInFailure::TakesAnyExternalId)
        ));
        assert_eq!(sts.asked().len(), asked);
    }
    // A saved connection's test is what its reads go by.
    let refused = sign_in_to_role(&clouds, &sign_in, FRESH_AND_KEPT).await;
    assert!(matches!(
        refused,
        Err(RoleSignInFailure::TakesAnyExternalId)
    ));
    for _ in 0..2 {
        let refused = sign_in_to_role(&clouds, &sign_in, AssumeRoleOptions::default()).await;
        assert!(matches!(
            refused,
            Err(RoleSignInFailure::TakesAnyExternalId)
        ));
    }
    let asked = sts.asked();
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|asked| asked.is_check));

    // Once its trust policy has the condition, a test says so, and the reads go on.
    sts.trust(
        ROLE,
        RoleTrust::ExternalId(external_id_for_project(PROJECT)),
    );
    session_key(&clouds, &sign_in, FRESH_AND_KEPT).await?;
    session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?;
    Ok(())
}

/// A project's own key opens what the project may open: no other could use it, so there is
/// nothing to check, and a role without the condition is as good.
#[tokio::test]
async fn a_projects_own_key_signs_in_to_its_role_itself() -> TestResult {
    let sts = FakeSts::start().await?;
    let clouds = Clouds::local(sts.base(), server_keys())?;
    let external_id = external_id_for_project(PROJECT);
    let key = own_key("project-secret-access-key-1");
    let sign_in = RoleSignIn {
        own_key: Some(&key),
        ..as_this_oneuptime(PROJECT, CONNECTION)
    };
    for trust in [
        RoleTrust::AnyExternalId,
        RoleTrust::ExternalId(external_id.clone()),
    ] {
        sts.trust(ROLE, trust);
        session_key(&clouds, &sign_in, FRESH).await?;
    }
    let first = session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?;
    let again = session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?;
    assert_eq!(first, again);
    let asked = sts.asked();
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|asked| {
        !asked.is_check
            && asked.external_id == external_id
            && asked.access_key_id == key.access_key_id
    }));

    // What one key got is not used with another, though its id be the same.
    let replaced = own_key("project-secret-access-key-2");
    let sign_in = RoleSignIn {
        own_key: Some(&replaced),
        ..sign_in
    };
    let renewed = session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?;
    assert_ne!(renewed, first);
    // Nor with this OneUptime's identity, which has yet to see that the role is checked.
    let as_server = as_this_oneuptime(PROJECT, CONNECTION);
    session_key(&clouds, &as_server, AssumeRoleOptions::default()).await?;
    assert!(sts.asked().iter().any(|asked| asked.is_check));

    // A refused key is its owner's: nobody else's is tried in its place.
    sts.refuse_key(&key.access_key_id, "InvalidClientTokenId");
    let before = sts.asked().len();
    let refused = sign_in_to_role(&clouds, &sign_in, FRESH).await;
    assert!(
        matches!(&refused, Err(RoleSignInFailure::SignIn(error)) if error.kind == FailureKind::Authentication),
        "{refused:?}"
    );
    assert_eq!(sts.asked().len(), before + 1);
    let printed = format!("{refused:?} {sign_in:?}");
    assert!(!printed.contains("project-secret-access-key"), "{printed}");
    Ok(())
}

#[tokio::test]
async fn a_session_is_used_until_shortly_before_it_ends_or_aws_refuses_it() -> TestResult {
    let sts = FakeSts::start().await?;
    sts.trust(
        ROLE,
        RoleTrust::ExternalId(external_id_for_project(PROJECT)),
    );
    let clouds = Clouds::local(sts.base(), server_keys())?;
    let sign_in = as_this_oneuptime(PROJECT, CONNECTION);

    // One that ends in four minutes is not used for the next read.
    sts.end_sessions_at(Utc::now() + ChronoDuration::minutes(4));
    let short = session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?;
    sts.end_sessions_at(Utc::now() + ChronoDuration::hours(1));
    let kept = session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?;
    assert_ne!(short, kept);
    assert_eq!(
        session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?,
        kept
    );
    // A test signs in anew, and leaves the kept one as it is.
    assert_ne!(session_key(&clouds, &sign_in, FRESH).await?, kept);
    assert_eq!(
        session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?,
        kept
    );

    let refused = |id: &str| AwsKeys {
        access_key_id: id.to_string(),
        secret_access_key: String::new(),
        session_token: None,
    };
    // One that was replaced since does not take the kept one with it.
    forget_role_session(&clouds, &sign_in, &refused(&short));
    assert_eq!(
        session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?,
        kept
    );
    forget_role_session(&clouds, &sign_in, &refused(&kept));
    assert_ne!(
        session_key(&clouds, &sign_in, AssumeRoleOptions::default()).await?,
        kept
    );
    // The role is checked once for all of these, and once for the test.
    let checks = sts.asked().iter().filter(|asked| asked.is_check).count();
    assert_eq!(checks, 2);
    Ok(())
}

#[tokio::test]
async fn an_answer_that_says_nothing_of_the_role_opens_nothing() -> TestResult {
    let sts = FakeSts::start().await?;
    sts.trust(
        ROLE,
        RoleTrust::ExternalId(external_id_for_project(PROJECT)),
    );
    sts.fall_silent();
    let clouds = Clouds::local(sts.base(), server_keys())?;
    let unchecked = sign_in_to_role(&clouds, &as_this_oneuptime(PROJECT, CONNECTION), FRESH).await;
    assert!(
        matches!(&unchecked, Err(RoleSignInFailure::Check(error)) if error.kind == FailureKind::Unavailable),
        "{unchecked:?}"
    );
    let key = own_key("project-secret-access-key-1");
    let sign_in = RoleSignIn {
        own_key: Some(&key),
        ..as_this_oneuptime(PROJECT, CONNECTION)
    };
    let none = sign_in_to_role(&clouds, &sign_in, FRESH).await;
    assert!(matches!(none, Err(RoleSignInFailure::NoSession)));
    Ok(())
}

/// The Cloud Connect key signs in to roles; what reads an account as this server does not get it.
#[tokio::test]
async fn the_servers_own_keys_are_never_the_cloud_connect_key() -> TestResult {
    let own = AwsCredentials {
        access_key_id: "ASIAPODIDENTITYEXAMP".to_string(),
        secret_access_key: "pod-secret".to_string(),
        session_token: Some("pod-token".to_string()),
        expires_at: None,
    };
    let env = EnvSource::from_pairs([
        ("CLOUD_CONNECT_AWS_ACCESS_KEY_ID", "AKIACONNECT"),
        ("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY", "connect-secret"),
    ]);
    let client = AwsStsClient::with_override("http://127.0.0.1:9", own);
    let identity = AwsIdentity::Server(Arc::new(env), Arc::new(client));
    let clouds = Clouds::local_as("http://127.0.0.1:9", identity)?;
    let own = clouds.aws_own_keys(REGION).await?;
    assert_eq!(own.access_key_id, "ASIAPODIDENTITYEXAMP");
    assert_eq!(own.session_token.as_deref(), Some("pod-token"));
    assert_eq!(
        clouds.aws_server_keys(REGION).await?.access_key_id,
        "AKIACONNECT"
    );
    // Keys in the environment are the only ones: refused, there are no others to ask with.
    assert!(!clouds.forget_aws_own_keys(&own));

    // A server without any says what to give it.
    let nothing = BTreeMap::from([("AWS_EC2_METADATA_DISABLED".to_string(), "true".to_string())]);
    let mut client = AwsStsClient::default();
    client.chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(nothing),
        ..AwsChainOptions::default()
    }));
    let identity = AwsIdentity::Server(Arc::new(EnvSource::new()), Arc::new(client));
    let clouds = Clouds::local_as("http://127.0.0.1:9", identity)?;
    assert_eq!(
        clouds.aws_own_keys(REGION).await.err().as_deref(),
        Some(NO_AWS_CREDENTIALS_MESSAGE)
    );
    let refused = sign_in_to_role(&clouds, &as_this_oneuptime(PROJECT, CONNECTION), FRESH).await;
    assert!(
        matches!(&refused, Err(RoleSignInFailure::NoServerIdentity(why)) if why == NO_AWS_CREDENTIALS_MESSAGE),
        "{refused:?}"
    );
    let fixed = Clouds::local("http://127.0.0.1:9", server_keys())?;
    assert_eq!(fixed.aws_own_keys(REGION).await?, server_keys());
    assert!(!fixed.forget_aws_own_keys(&server_keys()));
    Ok(())
}
