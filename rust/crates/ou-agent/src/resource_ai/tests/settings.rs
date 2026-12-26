//! What an agent makes of its settings: which resource they name, what it says of the ones that
//! are missing or wrong, and what its log and `/status` say of it once it runs.

use super::super::agent::run_resource_ai_loop;
use super::super::settings::{problems_of, shared_name_warning, NamedSettings};
use super::super::*;
use super::{loop_ctx, start_loop_fake, wait_until};
use crate::test_support::LogCapture;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Where every problem says to set what is missing.
const WHERE: &str =
    "in the .env file the AI agent shares with the collector (or the agent container's environment)";

const ADDRESS: (&str, &str) = ("ONEUPTIME_URL", "https://oneuptime.example.com/");
const KEY: (&str, &str) = ("ONEUPTIME_INGESTION_KEY", "k");

/// The setting that says which kind of resource the agent serves.
fn serves(kind: AiResourceType) -> (&'static str, &'static str) {
    ("ONEUPTIME_AI_AGENT_RESOURCE_TYPE", kind.info().agent_alias)
}

/// What the agent makes of `settings`, and what keeps it from starting with them.
fn read(settings: &[(&str, &str)]) -> (ResourceAiConfig, Vec<String>) {
    let env = EnvSource::from_pairs(settings.iter().copied());
    let config = ResourceAiConfig::from_env(&env, None);
    let problems = problems_of(&config, &env);
    (config, problems)
}

#[test]
fn an_agent_nobody_set_up_says_what_to_set() {
    let (config, problems) = read(&[("ONEUPTIME_URL", " ")]);
    assert_eq!(
        problems,
        [
            format!("ONEUPTIME_URL is not set. Set it {WHERE} to your OneUptime address, e.g. https://oneuptime.com."),
            format!("None of ONEUPTIME_AI_AGENT_KEY, ONEUPTIME_INGESTION_KEY, ONEUPTIME_TELEMETRY_INGESTION_KEY, ONEUPTIME_API_KEY, ONEUPTIME_SERVICE_TOKEN is set. Set one of them {WHERE} to the telemetry ingestion key the collector uses (a Cloud AI agent's setup command sets ONEUPTIME_AI_AGENT_KEY to its account's own key)."),
            "ONEUPTIME_AI_AGENT_RESOURCE_TYPE is not set. Set it to the kind of resource this agent serves: docker, podman, docker-swarm, proxmox, vmware, ceph, database, host, aws, azure, gcp, openstack, xcp-ng.".to_string(),
        ]
    );
    // An address nobody set is never made up: the key would go there.
    assert_eq!(config.oneuptime_url, "");
}

#[test]
fn a_resource_is_named_by_the_settings_of_its_own_kind_only() {
    for kind in AiResourceType::ALL {
        let info = kind.info();
        let mut settings = vec![ADDRESS, KEY, serves(kind), ("HOSTNAME", "3f2a9c1b7d4e")];
        for other in AiResourceType::ALL.iter().filter(|other| **other != kind) {
            let names = other.info().identity_env_vars.iter();
            settings.extend(names.map(|name| (*name, "another-1")));
        }
        let (names, noun) = (info.identity_env_vars.join(" / "), info.sentence_name);
        let expected = match kind {
            AiResourceType::DatabaseServer => vec![
                format!("DATABASE_SYSTEM is not set. Set it {WHERE} to the database engine (postgresql, mysql, redis, mongodb, ...), or set DATABASE_SERVER_ID to the database's id in OneUptime."),
                format!("DATABASE_SERVER_ADDRESS is not set. Set it {WHERE} to the host name your applications use for this database, or set DATABASE_SERVER_ID to the database's id in OneUptime."),
            ],
            // These say themselves which one they are, once the agent runs.
            AiResourceType::Host
            | AiResourceType::XcpNgPool
            | AiResourceType::AwsAccount
            | AiResourceType::AzureSubscription
            | AiResourceType::GoogleCloudProject => Vec::new(),
            _ => vec![format!("{names} is not set. Set it {WHERE} to the name the {noun}'s collector reports (or set ONEUPTIME_AI_AGENT_RESOURCE_NAME), so the agent serves the same {noun} in OneUptime.")],
        };
        let (config, problems) = read(&settings);
        assert_eq!(config.resource_identifier, "", "{kind:?}");
        assert_eq!(problems, expected, "{kind:?}");
    }

    let docker = [ADDRESS, KEY, serves(AiResourceType::DockerHost)];
    let own = ("DOCKER_HOST_NAME", "docker-1");
    let given = ("ONEUPTIME_AI_AGENT_RESOURCE_NAME", "docker-2");
    for (names, name) in [(vec![own], "docker-1"), (vec![own, given], "docker-2")] {
        let (config, problems) = read(&[docker.to_vec(), names].concat());
        assert_eq!(config.resource_identifier, name);
        assert_eq!(config.agent_id, format!("ou-resource-ai-{name}"));
        assert_eq!(problems, Vec::<String>::new());
    }
}

#[test]
fn a_database_is_named_by_its_engine_and_address_or_by_its_id() {
    let engine = ("DATABASE_SYSTEM", "postgresql");
    let address = ("DATABASE_SERVER_ADDRESS", "orders.example.com");
    let id = ("DATABASE_SERVER_ID", "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d");
    let missing = |settings: &[(&str, &str)]| {
        let database = [ADDRESS, KEY, serves(AiResourceType::DatabaseServer)];
        let (_, problems) = read(&[&database[..], settings].concat());
        let first_word = |problem: &String| problem.split(' ').next().map(str::to_string);
        problems.iter().filter_map(first_word).collect::<Vec<_>>()
    };
    assert_eq!(missing(&[engine]), ["DATABASE_SERVER_ADDRESS"]);
    assert_eq!(missing(&[address]), ["DATABASE_SYSTEM"]);
    assert_eq!(missing(&[engine, address]), Vec::<String>::new());
    assert_eq!(missing(&[id]), Vec::<String>::new());
}

#[test]
fn a_setting_that_is_wrong_is_said_as_it_is_written() {
    let docker = [KEY, serves(AiResourceType::DockerHost)];
    let name = ("DOCKER_HOST_NAME", "docker-1");
    for (address, shown) in [
        ("oneuptime.example.com", "oneuptime.example.com"),
        (
            "htps://oneuptime.example.com",
            "htps://oneuptime.example.com",
        ),
        // Never with a login somebody wrote into it.
        ("me:secret@oneuptime.example.com", "oneuptime.example.com"),
        (
            "htps://me:secret@oneuptime.example.com",
            "htps://oneuptime.example.com",
        ),
    ] {
        let (_, problems) = read(&[docker[0], docker[1], name, ("ONEUPTIME_URL", address)]);
        let expected = format!("ONEUPTIME_URL=\"{shown}\" is not an http(s) URL. Set it {WHERE} to your OneUptime address, e.g. https://oneuptime.com.");
        assert_eq!(problems, [expected]);
    }
    let long = "d".repeat(257);
    let (_, problems) = read(&[
        ADDRESS,
        docker[0],
        docker[1],
        ("DOCKER_HOST_NAME", long.as_str()),
    ]);
    assert_eq!(problems, ["The Docker host identity from DOCKER_HOST_NAME is 257 characters long; OneUptime accepts at most 256."]);

    // A kind that is misspelled is never taken for the one the agent has when none is set.
    let env = EnvSource::from_pairs([ADDRESS, KEY, ("RESOURCE_TYPE", "dokcer")]);
    let config = ResourceAiConfig::from_env(&env, Some(AiResourceType::Host));
    assert_eq!(config.resource_type, None);
    assert_eq!(problems_of(&config, &env), ["RESOURCE_TYPE=\"dokcer\" is not a resource type this agent knows. Set it to one of: docker, podman, docker-swarm, proxmox, vmware, ceph, database, host, aws, azure, gcp, openstack, xcp-ng."]);
}

#[test]
fn a_name_its_collector_gives_everyone_is_warned_about() {
    let warning = |kind, setting: &str, name: &str| {
        let env = EnvSource::from_pairs([(setting, name)]);
        let config = ResourceAiConfig::from_env(&env, Some(kind));
        shared_name_warning(&config, &NamedSettings::of(&env, Some(kind)).identity)
    };
    let docker = AiResourceType::DockerHost;
    assert_eq!(
        warning(docker, "DOCKER_HOST_NAME", "docker-host").as_deref(),
        Some("This Docker host is named \"docker-host\", the collector's default (DOCKER_HOST_NAME). Every Docker host installed with the default reports into the same OneUptime resource, so commands for it could reach any of them. Set DOCKER_HOST_NAME to a name unique to this Docker host on both the collector and the AI agent.")
    );
    assert_eq!(warning(docker, "DOCKER_HOST_NAME", "docker-1"), None);
    // Another kind's default is a name like any other.
    assert_eq!(warning(docker, "DOCKER_HOST_NAME", "podman-host"), None);
    let ceph = AiResourceType::CephCluster;
    assert!(warning(ceph, "RESOURCE_IDENTIFIER", "Ceph")
        .is_some_and(|said| said.contains("the collector's default (RESOURCE_IDENTIFIER)")));
}

/// Fixes on an OpenStack cloud wait for a mode somebody chose, so the page never shows the
/// agent's default as one.
#[test]
fn an_openstack_agent_that_names_no_fix_mode_says_that_fixes_are_off() {
    let ai_settings = |setting: (&str, &str)| {
        let cloud = [
            serves(AiResourceType::OpenStackCloud),
            ("OPENSTACK_CLOUD_NAME", "private-1"),
            ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
            setting,
        ];
        let posture = read(&cloud).0.build_posture(&[]);
        (
            posture["aiSettings"].clone(),
            posture["allowWrites"].clone(),
        )
    };
    let (settings, allow_writes) = ai_settings(("ONEUPTIME_AI_INVESTIGATION", "true"));
    assert_eq!(settings["investigation"], true);
    assert_eq!(settings["fixes"], "Disabled");
    assert_eq!(settings["isConfigured"], true);
    assert_eq!(allow_writes, false);
    let (settings, _) = ai_settings(("ONEUPTIME_AI_FIXES", "ask-for-approval"));
    assert_eq!(settings["fixes"], "RequireApproval");
}

/// What else is warned about, and when, is in `govc_ai::failures`.
#[tokio::test]
async fn a_vmware_agent_warns_in_its_log_as_it_starts() -> TestResult {
    let logs = LogCapture::start()?;
    let (base, one_uptime) = start_loop_fake(false).await?;
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", base.as_str()),
        KEY,
        serves(AiResourceType::VMwareVCenter),
        ("VMWARE_VCENTER_NAME", "vcenter-prod"),
        ("VCENTER_ENDPOINT", "https://admin:pw-in-address@10.0.0.5"),
        ("VCENTER_USERNAME", "reader@vsphere.local"),
        ("VCENTER_PASSWORD", "read-pass"),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
        ("ONEUPTIME_AI_PROTECTED_TARGETS", "/DC/vm/*"),
    ]);
    let config = ResourceAiConfig::from_env(&env, None);
    let (stop, stopped) = watch::channel(false);
    let ctx = loop_ctx(env)?;
    let agent = tokio::spawn(run_resource_ai_loop("resource-ai", config, ctx, stopped));
    wait_until(|| !one_uptime.lock().register_bodies.is_empty()).await?;
    stop.send(true)?;
    agent.await??;

    let text = logs.text()?;
    for said in [
        "VCENTER_ENDPOINT contains a user name or password.",
        "VCENTER_ENDPOINT reaches vCenter by its IP address (10.0.0.5)",
        "ONEUPTIME_AI_PROTECTED_TARGETS entry \"/DC/vm/*\" is read by the object's own name",
    ] {
        assert_eq!(text.matches(said).count(), 1, "{said}: {text}");
    }
    assert!(!text.contains("pw-in-address"), "{text}");
    Ok(())
}

#[tokio::test]
async fn an_agent_with_a_setting_missing_stays_up_and_sends_nothing() -> TestResult {
    let logs = LogCapture::start()?;
    let (base, one_uptime) = start_loop_fake(false).await?;
    let docker = serves(AiResourceType::DockerHost);
    let env = EnvSource::from_pairs([("ONEUPTIME_URL", base.as_str()), KEY, docker]);
    let config = ResourceAiConfig::from_env(&env, None);
    let ctx = loop_ctx(env)?;
    let health = Arc::clone(&ctx.health);
    let (stop, stopped) = watch::channel(false);
    let agent = tokio::spawn(run_resource_ai_loop("resource-ai", config, ctx, stopped));
    wait_until(|| health.snapshot().phase == "misconfigured").await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!agent.is_finished());

    let problem = format!("DOCKER_HOST_NAME is not set. Set it {WHERE} to the name the Docker host's collector reports (or set ONEUPTIME_AI_AGENT_RESOURCE_NAME), so the agent serves the same Docker host in OneUptime.");
    let status = serde_json::to_value(health.snapshot())?;
    assert_eq!(status["healthy"], true, "{status}");
    assert_eq!(status["ready"], false, "{status}");
    assert_eq!(status["registered"], false, "{status}");
    assert_eq!(status["resourceType"], "DockerHost", "{status}");
    assert_eq!(status["configProblems"], json!([problem]), "{status}");
    stop.send(true)?;
    agent.await??;

    let text = logs.text()?;
    for said in [
        "Starting the Docker AI agent",
        problem.as_str(),
        "The Docker AI agent cannot start until the settings above are fixed. It stays up (so the container does not restart in a loop) but does nothing.",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    let seen = one_uptime.lock();
    assert_eq!(seen.register_bodies, Vec::<Value>::new());
    assert_eq!((seen.claims, seen.disconnects), (0, 0));
    assert_eq!(seen.other_requests, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn the_log_and_the_status_say_what_an_agent_that_runs_may_do() -> TestResult {
    let logs = LogCapture::start()?;
    let (base, one_uptime) = start_loop_fake(false).await?;
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", base.as_str()),
        KEY,
        serves(AiResourceType::DockerHost),
        ("DOCKER_HOST_NAME", "docker-host"),
        ("DOCKER_HOST", "ssh://docker-1.example.com"),
        ("ONEUPTIME_AI_ALLOW_WRITES", "true"),
        ("ONEUPTIME_AI_WRITE_TARGETS", "web-*"),
        ("ONEUPTIME_AI_PROTECTED_TARGETS", "db-*"),
    ]);
    let mut config = ResourceAiConfig::from_env(&env, None);
    config.heartbeat_interval = Duration::from_millis(20);
    config.claim_wait_seconds = 1;
    let ctx = loop_ctx(env)?;
    let health = Arc::clone(&ctx.health);
    let (stop, stopped) = watch::channel(false);
    let agent = tokio::spawn(run_resource_ai_loop("resource-ai", config, ctx, stopped));
    wait_until(|| !one_uptime.lock().heartbeat_postures.is_empty()).await?;
    wait_until(|| {
        let status = health.snapshot().ai_agent;
        status.is_some_and(|status| status.last_heartbeat_at.is_some())
    })
    .await?;

    let status = serde_json::to_value(health.snapshot())?;
    let unreachable =
        "DOCKER_HOST=\"ssh://docker-1.example.com\" is not an engine address this agent can use";
    let reach_error = status["reachError"].as_str().unwrap_or_default();
    assert!(reach_error.starts_with(unreachable), "{status}");
    for (name, expected) in [
        ("phase", json!("connected")),
        ("registered", json!(true)),
        ("apiMissing", json!(false)),
        ("resourceType", json!("DockerHost")),
        ("resourceIdentifier", json!("docker-host")),
        ("configProblems", json!([])),
        ("lastError", Value::Null),
        ("allowWrites", json!(true)),
        ("writeTargets", json!(["web-*"])),
        ("reachable", json!(false)),
        ("aiInvestigation", json!(true)),
        ("aiFixes", json!("ask-for-approval")),
        ("aiSettingsConfigured", json!(false)),
    ] {
        assert_eq!(status[name], expected, "{name}: {status}");
    }
    let protected = status["protectedTargets"].as_array();
    assert!(protected.is_some_and(|targets| targets.contains(&json!("db-*"))));
    for name in ["agentVersion", "lastRegisteredAt", "lastHeartbeatAt"] {
        assert!(status[name].is_string(), "{name}: {status}");
    }
    assert!(!status.to_string().contains("agentKey"), "{status}");
    stop.send(true)?;
    agent.await??;

    let text = logs.text()?;
    for said in [
        "Starting the Docker AI agent",
        "This Docker host is named \"docker-host\", the collector's default (DOCKER_HOST_NAME).",
        "Docker host access",
        "writes=web-*",
        "What OneUptime AI may do on this Docker host",
        "so the settings chosen on this Docker host's AI agent page are kept",
        "The agent cannot reach this Docker host right now, so its commands will fail: DOCKER_HOST=",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    Ok(())
}
