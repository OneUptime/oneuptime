//! What the agent tells OneUptime of its cloud (Node's `OpenStackExecutor.test.ts`, "the look").

use super::super::fake_cloud::{
    answer, assert_no_secret, logged_in, service, settings, token, FakeCloud, Reply, AUTH_URL,
    CREDENTIAL_ID, NOVA_ROOT,
};
use super::*;
use crate::direct_http::Trust;
use http::Method;
use ou_resource_policy::AiResourceType;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MAY_WRITE: (&str, &str) = ("ONEUPTIME_AI_ALLOW_WRITES", "true");
const WRITE_ID: (&str, &str) = (
    "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
    "write-id",
);
const WRITE_SECRET: (&str, &str) = (
    "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
    "write-secret",
);

/// What the look at `cloud` with the settings `env` says. No secret is in it.
async fn look_at(cloud: &FakeCloud, env: &EnvSource) -> RawProbe {
    let config = ResourceAiConfig::from_env(env, Some(AiResourceType::OpenStackCloud));
    let probe = look(&config, env, &cloud.runtime).await;
    assert_no_secret(&probe);
    probe
}

fn detail<'p>(probe: &'p RawProbe, name: &str) -> Option<&'p Value> {
    let found = probe.details.iter().find(|(known, _)| known == name);
    found.map(|(_, value)| value)
}

/// A cloud whose Keystone answers every login so.
fn that_logs_in(reply: Reply) -> FakeCloud {
    FakeCloud::new(move |request| (request.method == Method::POST).then(|| reply.clone()))
}

#[tokio::test]
async fn the_look_says_where_the_cloud_is_and_what_it_speaks() {
    let cloud = FakeCloud::new(|_| None);
    let probe = look_at(&cloud, &settings(&[])).await;
    let details = vec![
        ("authUrl", json!(AUTH_URL)),
        ("credentialKind", json!("applicationCredential")),
        ("credentialSource", json!(AI_OPENSTACK_CREDENTIAL_ID_ENV)),
        ("agentCredentialConfigured", json!(true)),
        ("endpointInterface", json!("public")),
        ("tlsVerified", json!(true)),
        ("region", json!("RegionOne")),
        ("regions", json!("RegionOne")),
        ("projectName", json!("monitoring")),
        ("hasAccessRules", json!(false)),
    ];
    let expected = RawProbe {
        tool_version: Some("2.104".to_string()),
        reachable: true,
        ..seen(details)
    };
    assert_eq!(probe, expected);
    // The login, and Nova's versions: each has a time of its own.
    let limits: Vec<Duration> = cloud.requests().iter().map(|sent| sent.timeout).collect();
    assert_eq!(limits.len(), 2);
    assert!(limits.iter().all(|limit| *limit <= LOOK_STEP_LIMIT));
}

#[tokio::test]
async fn the_look_says_that_clouds_yaml_is_what_the_agent_logs_in_with() -> TestResult {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("clouds.yaml");
    std::fs::write(&file, format!("clouds:\n  a:\n    verify: false\n    region_name: RegionTwo\n    auth:\n      auth_url: {AUTH_URL}\n      username: monitoring\n      password: a password\n"))?;
    let env = EnvSource::from_pairs([("OS_CLIENT_CONFIG_FILE", file.to_string_lossy())]);
    let url = "https://cloud.example/compute";
    let endpoints = [("RegionTwo", "public", url), ("RegionOne", "public", url)];
    let mut of_rules = token();
    of_rules["catalog"] = json!([service("compute", &endpoints)]);
    of_rules["application_credential"] = json!({ "access_rules": [{ "path": "/v2.1/servers" }] });
    let cloud = that_logs_in(logged_in("token-1", &of_rules)?);
    let probe = look_at(&cloud, &env).await;
    for (name, expected) in [
        ("credentialKind", json!("password")),
        ("credentialSource", json!("clouds.yaml")),
        ("agentCredentialConfigured", json!(false)),
        ("tlsVerified", json!(false)),
        ("region", json!("RegionTwo")),
        ("regions", json!("RegionOne,RegionTwo")),
        ("hasAccessRules", json!(true)),
    ] {
        assert_eq!(detail(&probe, name), Some(&expected), "{name}");
    }
    Ok(())
}

/// The cloud whose Nova is down is the one that needs the agent most.
#[tokio::test]
async fn a_cloud_whose_nova_is_down_is_reachable() -> TestResult {
    let down = FakeCloud::new(|request| (request.path == NOVA_ROOT).then(|| answer(503, "")));
    let probe = look_at(&down, &settings(&[])).await;
    assert_eq!((probe.reachable, probe.tool_version), (true, None));

    let network = [("RegionOne", "public", "https://cloud.example/networking")];
    let of_network = json!({ "catalog": [service("network", &network)] });
    let without = that_logs_in(logged_in("token-1", &of_network)?);
    let probe = look_at(&without, &settings(&[])).await;
    assert_eq!(
        detail(&probe, "computeEndpoint"),
        Some(&json!("not in the catalog"))
    );
    assert_eq!((probe.reachable, probe.tool_version), (true, None));
    assert_eq!(without.requests().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_cloud_that_is_not_reachable_says_why() {
    let no_file = EnvSource::from_pairs([("OS_CLIENT_CONFIG_FILE", "/nonexistent/clouds.yaml")]);
    let no_authority = settings(&[("ONEUPTIME_AI_OPENSTACK_CA_FILE", "/nonexistent/ca.pem")]);
    for (env, expected, sent) in [
        (settings(&[]), format!("Keystone at {AUTH_URL} refused the credential in {AI_OPENSTACK_CREDENTIAL_ID_ENV}. It is wrong, "), 1),
        (no_file, "The agent cannot read /nonexistent/clouds.yaml (ENOENT).".to_string(), 0),
        (no_authority, "Could not read the CA file /nonexistent/ca.pem (ENOENT).".to_string(), 0),
    ] {
        let cloud = that_logs_in(answer(401, "{}"));
        let probe = look_at(&cloud, &env).await;
        assert_eq!((probe.reachable, probe.tool_version.as_ref()), (false, None));
        let why = probe.reach_error.as_deref().unwrap_or_default();
        assert!(why.starts_with(&expected), "{why}");
        assert_eq!(cloud.requests().len(), sent, "{why}");
    }
}

/// The agent gives a look up after a while: one that ends by itself says what is wrong.
#[tokio::test(start_paused = true)]
async fn a_keystone_that_says_nothing_ends_the_look_with_a_reason() {
    let cloud = that_logs_in((Duration::from_secs(60), Ok(Default::default())));
    let probe = look_at(&cloud, &settings(&[])).await;
    let expected = format!(
        "Killed (timeout 5000ms): no answer for the login to Keystone at {AUTH_URL} in time."
    );
    assert_eq!(probe.reach_error, Some(expected));
}

#[tokio::test]
async fn an_agent_that_may_make_changes_says_whether_its_credential_for_them_works() {
    let refuses_writes = || {
        FakeCloud::new(|request| {
            let body = request.body.as_deref().unwrap_or_default();
            body.contains("write-id").then(|| answer(401, "{}"))
        })
    };
    let healthy = || FakeCloud::new(|_| None);
    let refused = format!(
        "Keystone at {AUTH_URL} refused the credential in {}. It is wrong, ",
        WRITE_ID.0
    );
    let the_same = format!("{} names the credential the agent reads with (", WRITE_ID.0);
    let read_id = (WRITE_ID.0, CREDENTIAL_ID);
    for (cloud, settings_of, expected) in [
        (healthy(), &[MAY_WRITE, WRITE_ID, WRITE_SECRET][..], Ok(())),
        (
            refuses_writes(),
            &[MAY_WRITE, WRITE_ID, WRITE_SECRET],
            Err(refused),
        ),
        (
            healthy(),
            &[MAY_WRITE, read_id, WRITE_SECRET],
            Err(the_same),
        ),
    ] {
        let probe = look_at(&cloud, &settings(settings_of)).await;
        assert!(probe.reachable, "{probe:?}");
        let works = detail(&probe, "writeCredentialWorks");
        assert_eq!(works, Some(&json!(expected.is_ok())), "{probe:?}");
        let problem = detail(&probe, "writeCredentialProblem").and_then(Value::as_str);
        match expected {
            Ok(()) => assert_eq!(problem, None),
            Err(why) => assert!(
                problem.is_some_and(|said| said.starts_with(&why)),
                "{probe:?}"
            ),
        }
    }
    // One that may not is not asked.
    let cloud = healthy();
    let probe = look_at(&cloud, &settings(&[WRITE_ID, WRITE_SECRET])).await;
    assert_eq!(detail(&probe, "writeCredentialWorks"), None);
    assert_eq!(cloud.logins().len(), 1);
}

#[tokio::test]
async fn the_authority_that_is_named_is_the_one_every_request_is_checked_with() -> TestResult {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("ca.pem");
    std::fs::write(&file, "the authority")?;
    let path = file.to_string_lossy().into_owned();
    let env = settings(&[("ONEUPTIME_AI_OPENSTACK_CA_FILE", path.as_str())]);
    let cloud = FakeCloud::new(|_| None);
    assert!(look_at(&cloud, &env).await.reachable);
    cloud.run(&env, "openstack server list").await?;
    let sent = cloud.requests();
    let only = Trust::Only("the authority".to_string());
    assert!(sent.len() > 2 && sent.iter().all(|sent| sent.trust == only));
    Ok(())
}
