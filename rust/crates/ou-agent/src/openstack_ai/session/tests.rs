//! What a cloud is sent and what the agent keeps of it (Node's `OpenStackExecutor.test.ts`, "what
//! is sent, exactly", "the login" and "pieces").

use super::super::fake_cloud::{
    answer, assert_no_secret, connection, header, logged_in, nova_versions, service, settings,
    silence, token, FakeCloud, Reply, AUTH_URL, CREDENTIAL_ID, CREDENTIAL_SECRET, NOVA_ROOT,
};
use super::*;
use crate::resource_ai::ResourceCommandExecutionResult;
use crate::test_support::serve_https;
use axum::extract::OriginalUri;
use axum::routing::{get, post};
use axum::{Json, Router};
use http::{HeaderMap, StatusCode};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const COMPUTE_SERVICES: &str = "openstack compute service list";
const REGIONS: &str = "openstack region list";
/// The headers that name a version, one for each way to write it.
const VERSION_HEADERS: [&str; 3] = [
    "OpenStack-API-Version",
    "X-OpenStack-Nova-API-Version",
    "X-OpenStack-Manila-API-Version",
];

fn healthy() -> FakeCloud {
    FakeCloud::new(|_| None)
}

/// A cloud whose logins get this answer.
fn that_logs_in(reply: &Reply) -> FakeCloud {
    let reply = reply.clone();
    FakeCloud::new(move |request| (request.method == Method::POST).then(|| reply.clone()))
}

/// A cloud whose Nova says it speaks this at its root.
fn whose_nova_says(reply: Reply) -> FakeCloud {
    FakeCloud::new(move |request| (request.path == NOVA_ROOT).then(|| reply.clone()))
}

/// Which versions the last call to the cloud named.
fn versions_named(cloud: &FakeCloud) -> [Option<String>; 3] {
    let calls = cloud.calls();
    VERSION_HEADERS.map(|name| header(calls.last()?, name).map(str::to_string))
}

/// `command` never ran: no exit code and no output, and why.
fn why_it_never_ran(result: &ResourceCommandExecutionResult) -> String {
    assert_no_secret(result);
    let why = result.error.clone().unwrap_or_default();
    let expected = ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(why.clone()),
    };
    assert_eq!(*result, expected);
    why
}

#[tokio::test]
async fn the_secret_goes_to_keystone_and_nowhere_else() -> TestResult {
    let cloud = healthy();
    let result = cloud.run(&settings(&[]), COMPUTE_SERVICES).await?;
    assert!(result.success, "{result:?}");
    let login = &cloud.logins()[0];
    assert_eq!(login.host, "cloud.example");
    let body: Value = serde_json::from_str(login.body.as_deref().unwrap_or_default())?;
    let expected = json!({ "auth": { "identity": {
        "methods": ["application_credential"],
        "application_credential": { "id": CREDENTIAL_ID, "secret": CREDENTIAL_SECRET },
    } } });
    assert_eq!(body, expected);
    assert_eq!(cloud.logins().len(), 1);
    // Nova's versions, without a token, and the call.
    let others: Vec<DirectRequest> = cloud.requests().into_iter().skip(1).collect();
    let paths: Vec<&str> = others.iter().map(|sent| sent.path.as_str()).collect();
    assert_eq!(paths, [NOVA_ROOT, "/compute/v2.1/os-services"]);
    let tokens = others.iter().map(|sent| header(sent, "X-Auth-Token"));
    assert_eq!(tokens.collect::<Vec<_>>(), [None, Some("token-1")]);
    for sent in &others {
        assert_eq!((&sent.method, &sent.body), (&Method::GET, &None));
        let shown = format!("{:?} {}", sent.headers, sent.path);
        assert!(!shown.contains(CREDENTIAL_SECRET), "{shown}");
    }
    for sent in cloud.requests() {
        assert_eq!(
            header(&sent, "User-Agent"),
            Some("oneuptime-resource-ai-agent/test")
        );
        assert_eq!(sent.max_response_bytes, MAX_OPENSTACK_RESPONSE_BYTES);
        assert!(!sent.timeout.is_zero() && sent.timeout <= LOGIN_LIMIT);
    }
    Ok(())
}

#[test]
fn a_project_and_its_domains_are_named_by_id_where_that_is_known() {
    let some = |text: &str| Some(text.to_string());
    let mut credential = OpenStackCredential::Password {
        username: "monitoring".to_string(),
        password: "a password".to_string(),
        user_domain_name: None,
        user_domain_id: some("default"),
        project_name: some("demo"),
        project_id: some("1234"),
        project_domain_name: some("Projects"),
        project_domain_id: None,
    };
    let body = build_keystone_auth_body(&credential);
    let user =
        json!({ "name": "monitoring", "password": "a password", "domain": { "id": "default" } });
    assert_eq!(body["auth"]["identity"]["password"]["user"], user);
    assert_eq!(
        body["auth"]["scope"],
        json!({ "project": { "id": "1234" } })
    );
    if let OpenStackCredential::Password {
        user_domain_id,
        project_id,
        ..
    } = &mut credential
    {
        (*user_domain_id, *project_id) = (None, None);
    }
    let body = build_keystone_auth_body(&credential);
    let domain = &body["auth"]["identity"]["password"]["user"]["domain"];
    assert_eq!(domain, &json!({ "name": "Default" }));
    let scope = json!({ "project": { "name": "demo", "domain": { "name": "Projects" } } });
    assert_eq!(body["auth"]["scope"], scope);
}

/// The newest version both speak, asked once for each address. A Nova that does not say is
/// asked for none, which every Nova answers.
#[tokio::test]
async fn nova_is_asked_in_the_newest_version_it_speaks() -> TestResult {
    let speaks =
        |newest: &str, oldest: &str| answer(200, &nova_versions(newest, oldest).to_string());
    let choices = (
        Duration::ZERO,
        Ok(crate::direct_http::DirectResponse {
            status: 300,
            body: nova_versions("2.104", "2.1").to_string(),
            ..Default::default()
        }),
    );
    for (says, expected) in [
        (speaks("2.104", "2.1"), Some("2.90")),
        (choices, Some("2.90")),
        (speaks("2.90", "2.1"), Some("2.90")),
        // Wallaby, and a Nova newer than the agent.
        (speaks("2.88", "2.1"), Some("2.88")),
        (speaks("2.200", "2.95"), Some("2.95")),
        (speaks("", ""), None),
        (answer(200, "{}"), None),
        (answer(200, "<html/>"), None),
        (answer(503, "{}"), None),
        (
            silence(FailureKind::Connect, Some("ECONNREFUSED"), "refused"),
            None,
        ),
    ] {
        let shown = format!("{says:?}");
        let cloud = whose_nova_says(says);
        let result = cloud.run(&settings(&[]), COMPUTE_SERVICES).await?;
        assert!(result.success, "{shown}: {result:?}");
        let named = versions_named(&cloud);
        let expected = [
            expected.map(|version| format!("compute {version}")),
            expected.map(str::to_string),
            None,
        ];
        assert_eq!(named, expected, "{shown}");
    }
    Ok(())
}

#[tokio::test]
async fn what_nova_speaks_is_asked_once_and_again_while_it_does_not_say() -> TestResult {
    let asked = |cloud: &FakeCloud| {
        let sent = cloud.requests();
        sent.iter().filter(|sent| sent.path == NOVA_ROOT).count()
    };
    let cloud = healthy();
    for command in [
        COMPUTE_SERVICES,
        "openstack hypervisor list",
        COMPUTE_SERVICES,
    ] {
        cloud.run(&settings(&[]), command).await?;
    }
    assert_eq!(asked(&cloud), 1);
    let cloud = whose_nova_says(answer(503, ""));
    for _ in 0..2 {
        cloud.run(&settings(&[]), COMPUTE_SERVICES).await?;
    }
    assert_eq!(asked(&cloud), 2);
    Ok(())
}

/// What disables a compute service with a reason came with one version, and is made in it.
#[tokio::test]
async fn a_change_that_needs_a_version_of_its_own_keeps_it() -> TestResult {
    let cloud = healthy();
    let env = settings(&[
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
            "write-id",
        ),
        (
            "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
            "write-secret",
        ),
    ]);
    let change = "openstack compute service set --enable compute-01 nova-compute";
    let result = cloud.run(&env, change).await?;
    assert!(result.success, "{result:?}");
    let version = super::super::OPENSTACK_SERVICE_ACTION_MICROVERSION;
    let expected = [
        Some(format!("compute {version}")),
        Some(version.to_string()),
        None,
    ];
    assert_eq!(versions_named(&cloud), expected);
    assert_eq!(
        cloud.calls().last().map(|sent| sent.method.clone()),
        Some(Method::PUT)
    );
    Ok(())
}

/// Each service is told in its own words: Manila takes the number alone, in a header of its own.
#[tokio::test]
async fn the_other_services_are_asked_for_their_versions_in_their_own_words() -> TestResult {
    let cloud = healthy();
    let some = |text: &str| Some(text.to_string());
    for (command, expected) in [
        (
            "openstack volume service list",
            [some("volume 3.50"), None, None],
        ),
        (
            "openstack resource provider list",
            [some("placement 1.14"), None, None],
        ),
        ("openstack share list", [None, None, some("2.65")]),
        ("openstack share service list", [None, None, some("2.65")]),
        ("openstack network agent list", [None, None, None]),
        (REGIONS, [None, None, None]),
    ] {
        let result = cloud.run(&settings(&[]), command).await?;
        assert!(result.success, "{command}: {result:?}");
        assert_eq!(versions_named(&cloud), expected, "{command}");
    }
    Ok(())
}

#[tokio::test]
async fn one_login_serves_many_commands_until_its_token_ends() -> TestResult {
    let lasts = |time: TimeDelta| (Utc::now() + time).to_rfc3339();
    for (expires_at, expected) in [
        (lasts(TimeDelta::hours(1)), 1),
        (lasts(TimeDelta::seconds(90)), 1),
        // About to end, and ended.
        (lasts(TimeDelta::seconds(30)), 3),
        (lasts(TimeDelta::hours(-1)), 3),
        // One that does not say is kept until a service refuses it.
        ("not a time".to_string(), 1),
    ] {
        let mut until = token();
        until["expires_at"] = json!(expires_at);
        let cloud = that_logs_in(&logged_in("token-1", &until)?);
        for command in [COMPUTE_SERVICES, REGIONS, "openstack network agent list"] {
            let result = cloud.run(&settings(&[]), command).await?;
            assert!(result.success, "{expires_at}: {result:?}");
        }
        assert_eq!(cloud.logins().len(), expected, "{expires_at}");
        assert_eq!(cloud.calls().len(), 3);
    }
    Ok(())
}

/// A token is its credential's: another secret under the same id logs in for itself.
#[tokio::test]
async fn a_kept_token_is_only_used_for_the_login_it_came_from() -> TestResult {
    let cloud = FakeCloud::new(|request| {
        let body = request.body.as_deref().unwrap_or_default();
        body.contains("a wrong one").then(|| answer(401, "{}"))
    });
    cloud.run(&settings(&[]), REGIONS).await?;
    let wrong = settings(&[(
        "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
        "a wrong one",
    )]);
    let refused = cloud.run(&wrong, REGIONS).await?;
    assert!(why_it_never_ran(&refused).contains("refused the credential"));
    let other = settings(&[("OPENSTACK_AUTH_URL", "https://other.example/identity/v3")]);
    cloud.run(&other, REGIONS).await?;
    let hosts: Vec<String> = cloud.logins().into_iter().map(|sent| sent.host).collect();
    assert_eq!(hosts, ["cloud.example", "cloud.example", "other.example"]);
    Ok(())
}

/// A cloud that answers its list of regions with a 401 to every token of `refused`.
fn that_refuses(refused: &'static [&'static str]) -> FakeCloud {
    FakeCloud::new(move |request| {
        let is_refused = header(request, "X-Auth-Token").is_some_and(|id| refused.contains(&id));
        (is_refused && request.path.contains("/regions")).then(|| answer(401, "{}"))
    })
}

#[tokio::test]
async fn a_401_to_a_kept_token_is_one_more_login_and_one_more_try() -> TestResult {
    // The token has ended.
    let cloud = that_refuses(&["token-1"]);
    for (command, logins) in [("openstack service list", 1), (REGIONS, 2), (REGIONS, 2)] {
        let result = cloud.run(&settings(&[]), command).await?;
        assert!(result.success, "{result:?}");
        assert_eq!(cloud.logins().len(), logins);
    }
    assert_eq!(cloud.calls().len(), 4);

    // The credential may not call this, whatever its token.
    let cloud = that_refuses(&["token-1", "token-2"]);
    cloud.run(&settings(&[]), "openstack service list").await?;
    let result = cloud.run(&settings(&[]), REGIONS).await?;
    assert_eq!((result.success, result.exit_code), (false, 1));
    assert_eq!((cloud.logins().len(), cloud.calls().len()), (2, 3));

    // A new token that is refused was not an old one.
    let cloud = that_refuses(&["token-1"]);
    let result = cloud.run(&settings(&[]), REGIONS).await?;
    assert_eq!((result.success, result.exit_code), (false, 1));
    assert_eq!((cloud.logins().len(), cloud.calls().len()), (1, 1));
    Ok(())
}

#[tokio::test]
async fn a_command_is_answered_by_the_region_and_the_interface_it_is_for() -> TestResult {
    let endpoints = [
        ("RegionTwo", "internal", "https://internal-two.example/net"),
        ("RegionTwo", "public", "https://two.example/net/v2.0/"),
        ("RegionOne", "public", "https://one.example/net"),
    ];
    let catalog = json!([service("network", &endpoints)]);
    let two_regions = logged_in("token-1", &json!({ "catalog": catalog }))?;
    let cloud = that_logs_in(&two_regions);
    let asked = |cloud: &FakeCloud| {
        let sent = cloud.calls().pop();
        sent.map(|sent| (sent.host, sent.path.split('?').next().map(str::to_string)))
    };
    let agents = Some("/net/v2.0/agents".to_string());
    let list = "openstack network agent list";
    let in_two = format!("{list} --os-region-name RegionTwo");
    let region = [("ONEUPTIME_AI_OPENSTACK_REGION", "RegionTwo")];
    let internal = [
        ("ONEUPTIME_AI_OPENSTACK_REGION", "RegionTwo"),
        ("ONEUPTIME_AI_OPENSTACK_INTERFACE", "internal"),
    ];
    for (more, command, host) in [
        (&[][..], list, "one.example"),
        (&[], in_two.as_str(), "two.example"),
        (&region, list, "two.example"),
        (&internal, list, "internal-two.example"),
    ] {
        let result = cloud.run(&settings(more), command).await?;
        assert!(result.success, "{command}: {result:?}");
        assert_eq!(asked(&cloud), Some((host.to_string(), agents.clone())));
    }
    let calls = cloud.calls().len();
    let nowhere = format!("{list} --os-region-name Nowhere");
    let internal = [("ONEUPTIME_AI_OPENSTACK_INTERFACE", "internal")];
    for (more, command, expected) in [
        (&[][..], nowhere.as_str(), "The cloud's catalog has no public endpoint for Neutron in region Nowhere. Regions in the catalog: RegionOne, RegionTwo. Name another with --os-region-name."),
        (&internal, list, "The cloud's catalog has no internal endpoint for Neutron in region RegionOne."),
        (&[], REGIONS, "The cloud's catalog has no public endpoint for Keystone in region RegionOne."),
    ] {
        let result = cloud.run(&settings(more), command).await?;
        let why = why_it_never_ran(&result);
        assert!(why.starts_with(expected), "{why}");
    }
    assert_eq!(cloud.calls().len(), calls);
    Ok(())
}

#[test]
fn a_catalog_is_read_in_each_of_its_shapes() -> TestResult {
    let endpoint = |url: &str| json!({ "url": url, "interface": "public" });
    let of = |service_type: &str, url: &str| json!({ "type": service_type, "endpoints": [endpoint(url)] });
    let read =
        |catalog: Value| KeystoneToken::read("id".to_string(), &json!({ "catalog": catalog }));
    let cloud = healthy();
    let of_no_region = connection(&[])?;
    let session = CloudSession::new(&cloud.runtime, &of_no_region)?;

    // Cinder is block-storage first, then the name it had before.
    let both = read(json!([
        of("volumev3", "https://old/v3"),
        of("block-storage", "https://new/v3")
    ]));
    let volume = OpenStackApiService::Volume;
    assert_eq!(
        session.locate(&both, volume),
        Ok("https://new/v3".to_string())
    );
    let old = read(json!([of("volumev3", "https://old/v3")]));
    assert_eq!(
        session.locate(&old, volume),
        Ok("https://old/v3".to_string())
    );

    // What is missing in it is passed over, and `region` is an older name of `region_id`.
    let holes = read(json!([
        null,
        { "type": "compute", "endpoints": "nope" },
        { "type": "network", "endpoints": [
            null,
            { "interface": "public" },
            { "url": "https://n", "interface": "public", "region": "R" },
        ] },
    ]));
    assert_eq!(holes.regions().into_iter().collect::<Vec<_>>(), ["R"]);
    let network = OpenStackApiService::Network;
    assert_eq!(
        session.locate(&holes, network),
        Ok("https://n/v2.0".to_string())
    );
    let compute = session.locate(&holes, OpenStackApiService::Compute).err();
    assert!(compute.is_some_and(|why| why.contains("no public endpoint for Nova in region R")));
    Ok(())
}

#[tokio::test]
async fn a_service_that_is_not_on_the_web_is_sent_nothing() -> TestResult {
    let catalog = json!([service(
        "identity",
        &[("R", "public", "ftp://cloud.example/identity")]
    )]);
    let cloud = that_logs_in(&logged_in("token-1", &json!({ "catalog": catalog }))?);
    let result = cloud.run(&settings(&[]), REGIONS).await?;
    assert_eq!(why_it_never_ran(&result), "The cloud's catalog names Keystone at a URL that is not http or https, so the agent sends it nothing.");
    assert_eq!(cloud.calls().len(), 0);
    Ok(())
}

/// Whatever stands in Keystone's way, nothing else is sent, and the command never ran.
#[tokio::test]
async fn a_login_that_fails_says_why() -> TestResult {
    let source = "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID";
    let not_keystone = format!("{AUTH_URL} is not Keystone: it answered a login without a token. Use the auth_url the cloud's clouds.yaml or openrc says.");
    let said = |status: u16, message: &str| {
        answer(
            status,
            &json!({ "error": { "message": message } }).to_string(),
        )
    };
    let route = "The agent needs a route to Keystone and to each service's endpoint.";
    let cases = [
        (said(401, "x"), format!("Keystone at {AUTH_URL} refused the credential in {source}. It is wrong, it has expired or been deleted, or its account lost its role on the project.")),
        (said(403, "not you"), format!("Keystone at {AUTH_URL} would not log in the credential in {source}, and would not give it a token. It said \"not you\".")),
        (said(503, "db"), format!("Keystone at {AUTH_URL} answered the login with HTTP 503: db. The agent reads nothing else of the cloud without a token.")),
        (answer(302, ""), format!("Keystone at {AUTH_URL} answered the login with a redirect (HTTP 302), which the agent never follows. Use the auth_url the cloud's clouds.yaml or openrc says.")),
        (answer(201, "<html/>"), not_keystone.clone()),
        (answer(201, "{\"token\":{\"catalog\":[]}}"), not_keystone),
        (logged_in("token-1", &json!({ "catalog": [] }))?, "This credential's token has an empty catalog, so the agent does not know where Keystone answers. A token scoped to a project lists the services: give the credential a project.".to_string()),
        (silence(FailureKind::Connect, Some("ECONNREFUSED"), "refused"), format!("Could not connect for the login to Keystone at {AUTH_URL}: nothing is listening there (connection refused). {route}")),
        (silence(FailureKind::Timeout, None, "no answer"), format!("Killed (timeout 30000ms): no answer for the login to Keystone at {AUTH_URL} in time.")),
    ];
    for (reply, expected) in cases {
        let cloud = that_logs_in(&reply);
        // The command has more time than a login may take.
        let result = cloud.run_within(&settings(&[]), REGIONS, 60_000).await?;
        assert_eq!(why_it_never_ran(&result), expected);
        assert_eq!((cloud.logins().len(), cloud.calls().len()), (1, 0));
    }
    Ok(())
}

/// A call that never reached its service never ran. One that went out did, and its output says
/// what became of it.
#[tokio::test]
async fn a_call_without_an_answer_says_whether_it_was_sent() -> TestResult {
    let what = "Keystone's GET /regions";
    let route = "The agent needs a route to Keystone and to each service's endpoint.";
    let own_ca = "A cloud with its own certificate authority needs its CA: cacert in clouds.yaml (install.sh writes it), or ONEUPTIME_AI_OPENSTACK_CA_FILE.";
    let cases = [
        (FailureKind::Connect, Some("ECONNREFUSED"), format!("Could not connect for {what}: nothing is listening there (connection refused). {route}")),
        (FailureKind::Connect, Some("ENOTFOUND"), format!("Could not connect for {what}: the name \"cloud.example\" does not resolve (ENOTFOUND). {route}")),
        (FailureKind::Connect, Some("EHOSTUNREACH"), format!("Could not connect for {what}: there is no route to it (EHOSTUNREACH). {route}")),
        (FailureKind::ConnectTimeout, None, format!("Could not connect for {what}: words of the transport. {route}")),
        (FailureKind::Tls, Some("DEPTH_ZERO_SELF_SIGNED_CERT"), format!("The TLS handshake for {what} failed (DEPTH_ZERO_SELF_SIGNED_CERT): words of the transport. {own_ca}")),
        (FailureKind::Tls, Some("ERR_TLS_CERT_ALTNAME_INVALID"), format!("The TLS handshake for {what} failed (ERR_TLS_CERT_ALTNAME_INVALID): words of the transport. It is asked as cloud.example, and clouds.yaml and the cloud's catalog have to name an address that the certificate lists.")),
        (FailureKind::Timeout, None, format!("Killed (timeout 30000ms): no answer for {what} in time.")),
        (FailureKind::Reset, Some("ECONNRESET"), format!("The connection closed before {what} was answered (ECONNRESET).")),
    ];
    for (kind, code, expected) in cases {
        let cloud = FakeCloud::new(move |request| {
            let is_call = request.path.contains("/regions");
            is_call.then(|| silence(kind, code, "words of the transport"))
        });
        let result = cloud.run(&settings(&[]), REGIONS).await?;
        let was_sent = matches!(kind, FailureKind::Timeout | FailureKind::Reset);
        if was_sent {
            assert_eq!(
                (result.exit_code, result.stderr.as_str()),
                (-1, expected.as_str())
            );
            assert_eq!(result.error, Some(expected));
        } else {
            assert_eq!(why_it_never_ran(&result), expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_address_of_the_agents_own_container_is_named_as_one() -> TestResult {
    let refused = silence(FailureKind::Connect, Some("ECONNREFUSED"), "refused");
    let cloud = that_logs_in(&refused);
    let env = settings(&[("OPENSTACK_AUTH_URL", "http://localhost:5000")]);
    let why = why_it_never_ran(&cloud.run(&env, REGIONS).await?);
    assert!(
        why.ends_with(" localhost is, inside the agent's container, the container itself."),
        "{why}"
    );
    Ok(())
}

/// A Nova that hangs at its root is asked without a version, and a command whose time is over
/// before its own call goes out sends nothing any more.
#[tokio::test(start_paused = true)]
async fn nova_does_not_take_a_commands_time_with_its_versions() -> TestResult {
    let hangs = || whose_nova_says((Duration::from_secs(60), Ok(Default::default())));
    let cloud = hangs();
    let started = Instant::now();
    let result = cloud.run(&settings(&[]), COMPUTE_SERVICES).await?;
    assert!(result.success, "{result:?}");
    assert_eq!(started.elapsed().as_secs(), VERSION_LIMIT.as_secs());
    assert_eq!(versions_named(&cloud), [None, None, None]);

    let cloud = hangs();
    let result = cloud
        .run_within(&settings(&[]), COMPUTE_SERVICES, 3_000)
        .await?;
    assert_eq!(why_it_never_ran(&result), "Killed (timeout 3000ms): no time was left for Nova's GET /os-services, so the agent did not send it.");
    assert_eq!(cloud.calls().len(), 0);
    Ok(())
}

#[tokio::test]
async fn what_a_command_names_is_encoded() -> TestResult {
    let cloud = healthy();
    let command = "openstack port list --host compute-01 --limit 5";
    cloud.run(&settings(&[]), command).await?;
    let sent = cloud.calls().pop().ok_or("no call")?;
    assert_eq!(
        sent.path,
        "/networking/v2.0/ports?binding%3Ahost_id=compute-01&limit=5"
    );
    Ok(())
}

/// Everything over the network: a cloud with an authority of its own, which `clouds.yaml` names
/// beside a `verify: false`.
#[tokio::test]
async fn a_cloud_is_read_over_https_with_the_authority_clouds_yaml_names() -> TestResult {
    let log_in = |headers: HeaderMap| async move {
        let host = headers.get("host").and_then(|host| host.to_str().ok());
        let url = format!("https://{}/compute/v2.1", host.unwrap_or_default());
        let catalog = json!([service("compute", &[("RegionOne", "public", &url)])]);
        (
            StatusCode::CREATED,
            [("x-subject-token", "token-1")],
            Json(json!({ "token": { "catalog": catalog } })),
        )
    };
    let hypervisors = |uri: OriginalUri, headers: HeaderMap| async move {
        let sent = |name: &str| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string()
        };
        let seen = format!(
            "{} in {}",
            sent("x-auth-token").replace("token", "kept"),
            sent("openstack-api-version")
        );
        Json(json!({ "hypervisors": [{ "hypervisor_hostname": seen, "state": uri.path() }] }))
    };
    let app = Router::new()
        .route("/identity/v3/auth/tokens", post(log_in))
        .route(
            "/compute/",
            get(|| async { Json(nova_versions("2.79", "2.1")) }),
        )
        .route("/compute/v2.1/os-hypervisors/detail", get(hypervisors));
    let (port, certificate) = serve_https(app).await?;
    let (_, anothers) = serve_https(Router::new()).await?;
    let dir = tempfile::tempdir()?;
    let run = |authority: String| {
        let (clouds, ca_file) = (dir.path().join("clouds.yaml"), dir.path().join("ca.pem"));
        let shown = ca_file.display().to_string();
        let text = format!("clouds:\n  a:\n    verify: false\n    cacert: {shown}\n    auth:\n      auth_url: https://127.0.0.1:{port}/identity\n      application_credential_id: id\n      application_credential_secret: {CREDENTIAL_SECRET}\n");
        async move {
            std::fs::write(&ca_file, authority)?;
            std::fs::write(&clouds, text)?;
            let clouds = clouds.to_string_lossy().into_owned();
            let env = EnvSource::from_pairs([("OS_CLIENT_CONFIG_FILE", clouds.as_str())]);
            let config = ResourceAiConfig::from_env(&env, Some(AiResourceType::OpenStackCloud));
            let command = super::super::fake_cloud::guarded("openstack hypervisor list", 10_000)?;
            let result =
                super::super::execute_openstack_guarded_command(&config, &env, &command).await;
            Ok::<_, Box<dyn std::error::Error>>((result, shown))
        }
    };
    let (refused, ca_file) = run(anothers).await?;
    let why = why_it_never_ran(&refused);
    assert!(why.starts_with(&format!("The TLS handshake for the login to Keystone at https://127.0.0.1:{port}/identity/v3 failed")), "{why}");
    assert!(
        why.ends_with(&format!(
            "The certificate does not chain to the CA file {ca_file}."
        )),
        "{why}"
    );
    let (read, _) = run(certificate).await?;
    assert!(read.success, "{read:?}");
    assert!(read.stdout.contains("kept-1 in compute 2.79"), "{read:?}");
    Ok(())
}
