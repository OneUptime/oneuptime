//! What the Docker, Podman and Docker Swarm agents see of their engine, and what they say when it
//! does not do what they asked (Node's `DockerExecutor.test.ts`: `probePosture` and `run: what
//! the operator should change`).

use super::engine::DOCKER_PROGRAM;
use super::executor_tests::{agent, container, Engine, DOCKER, OWN_ID, PODMAN, SWARM};
use super::look::{EngineInfo, EngineLook, EngineVersion};
use super::{ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES, ONEUPTIME_OTHER_AGENT_CONTAINER_NAMES};
use crate::posture::RawProbe;
use crate::test_support::LogCapture;
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;
use serde_json::{json, Map, Value};
use std::error::Error;
use std::time::Duration;

type TestResult = Result<(), Box<dyn Error>>;

/// Settings of the agent, by name.
type Settings<'a> = &'a [(&'a str, &'a str)];

const DOCKER_SOCKET: &str = "unix:///var/run/docker.sock";
const PODMAN_SOCKET: &str = "unix:///run/podman/podman.sock";

/// What the docker CLI says when nothing listens at the engine's socket.
const NO_DAEMON: &str = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n";

/// What `docker version` prints when the engine does not answer.
fn client_only() -> String {
    json!({ "Client": { "Version": "29.1.3", "ApiVersion": "1.52" }, "Server": null }).to_string()
}

fn docker_version() -> String {
    json!({
        "Client": { "Version": "29.1.3", "ApiVersion": "1.52" },
        "Server": {
            "Platform": { "Name": "Docker Engine - Community" },
            "Components": [
                { "Name": "Engine", "Version": "29.4.3" },
                { "Name": "containerd", "Version": "v2.1.4" },
            ],
            "Version": "29.4.3",
            "ApiVersion": "1.52",
        },
    })
    .to_string()
}

fn podman_version() -> String {
    json!({
        "Client": { "Version": "29.1.3", "ApiVersion": "1.41" },
        "Server": {
            "Platform": { "Name": "linux/amd64/fedora-40" },
            "Components": [
                { "Name": "Podman Engine", "Version": "5.2.1" },
                { "Name": "Conmon", "Version": "conmon version 2.1.12" },
            ],
            "Version": "5.2.1",
            "ApiVersion": "1.41",
        },
    })
    .to_string()
}

fn info(swarm: &Value, security_options: &[&str]) -> String {
    json!({
        "ID": "b7c1",
        "ServerVersion": "29.4.3",
        "Swarm": swarm,
        "SecurityOptions": security_options,
    })
    .to_string()
}

fn in_swarm(state: &str, is_in_control: bool) -> Value {
    json!({ "NodeID": "", "LocalNodeState": state, "ControlAvailable": is_in_control, "Error": "" })
}

/// An engine that answers, as Docker outside a swarm does.
fn healthy() -> Result<Engine, Box<dyn Error>> {
    let engine = Engine::new(&[container(OWN_ID, "my-ai-agent", json!({}))])?;
    engine.says("version", &docker_version(), "", 0)?;
    let options = ["name=seccomp,profile=builtin", "name=cgroupns"];
    let info = info(&in_swarm("inactive", false), &options);
    engine.says("info", &info, "", 0)?;
    Ok(engine)
}

/// The looks of an agent of this kind at `engine`.
fn looks(engine: &Engine, kind: AiResourceType, env: Settings<'_>) -> EngineLook {
    let env = EnvSource::from_pairs(env.iter().copied());
    EngineLook::of(engine.executor(kind, &env), &[], Duration::from_secs(10))
}

fn details(look: &RawProbe) -> Value {
    Value::Object(look.details.iter().cloned().collect::<Map<_, _>>())
}

fn names(lists: &[&[&str]]) -> Vec<String> {
    let names = lists.iter().flat_map(|names| names.iter());
    names.map(|name| (*name).to_string()).collect()
}

fn oneuptimes_agents() -> Vec<String> {
    names(&[
        ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES,
        ONEUPTIME_OTHER_AGENT_CONTAINER_NAMES,
    ])
}

fn reason(look: &RawProbe) -> &str {
    look.reach_error.as_deref().unwrap_or_default()
}

// ---- The look ---------------------------------------------------------------------------------

#[tokio::test]
async fn a_docker_engine_is_reached_and_says_what_it_is() -> TestResult {
    let engine = healthy()?;
    let settings = [
        ("ONEUPTIME_SERVICE_TOKEN", "k"),
        ("DOCKER_API_VERSION", "1.44"),
    ];
    let look = looks(&engine, DOCKER, &settings).take().await;
    assert_eq!(
        (look.reachable, look.reach_error.as_deref()),
        (true, None),
        "{look:?}"
    );
    assert_eq!(look.tool_version.as_deref(), Some("29.4.3"));
    assert_eq!(
        details(&look),
        json!({
            "dockerHost": DOCKER_SOCKET,
            "engine": "docker",
            "apiVersion": "1.52",
            "swarmRole": "inactive",
            "rootless": false,
        })
    );
    assert_eq!(look.protected_targets, oneuptimes_agents());

    // Outside a container it asks these two and nothing else, with nothing of its own
    // environment but the engine's address and version.
    let mut calls = engine.calls();
    calls.sort();
    assert_eq!(calls, ["info --format json", "version --format json"]);
    let environment = std::fs::read_to_string(engine.binary().with_file_name("env"))?;
    let names = environment.lines().filter_map(|line| line.split_once('='));
    let mut names: Vec<&str> = names.map(|(name, _)| name).collect();
    // The shell's own.
    names.retain(|name| !["PWD", "OLDPWD", "SHLVL", "_"].contains(name));
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "DOCKER_API_VERSION",
            "DOCKER_CLI_HINTS",
            "DOCKER_CONFIG",
            "DOCKER_HOST",
            "HOME",
            "NO_COLOR",
            "PATH",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn podman_is_reached_and_says_what_it_is() -> TestResult {
    let engine = healthy()?;
    engine.says("version", &podman_version(), "", 0)?;
    let options = ["name=seccomp,profile=default", "name=rootless"];
    let info = info(&in_swarm("inactive", false), &options);
    engine.says("info", &info, "", 0)?;
    let look = looks(&engine, PODMAN, &[]).take().await;
    assert!(look.reachable, "{look:?}");
    assert_eq!(look.tool_version.as_deref(), Some("5.2.1"));
    assert_eq!(
        details(&look),
        json!({
            "dockerHost": PODMAN_SOCKET,
            "engine": "podman",
            "apiVersion": "1.41",
            "swarmRole": "inactive",
            "rootless": true,
        })
    );
    Ok(())
}

#[tokio::test]
async fn another_engine_than_the_agent_is_made_for_is_said_once() -> TestResult {
    let logs = LogCapture::start()?;
    let engine = healthy()?;
    engine.says("version", &podman_version(), "", 0)?;
    let looks = looks(&engine, DOCKER, &[]);
    assert!(looks.take().await.reachable);
    assert!(looks.take().await.reachable);
    let said = "The engine at unix:///var/run/docker.sock is Podman, but this agent serves a Docker host. Check ONEUPTIME_AI_AGENT_RESOURCE_TYPE and DOCKER_HOST.";
    let text = logs.text()?;
    assert_eq!(text.matches(said).count(), 1, "{text}");
    Ok(())
}

#[tokio::test]
async fn a_swarm_agent_works_on_a_manager_only() -> TestResult {
    let in_error = json!({
        "LocalNodeState": "error",
        "ControlAvailable": false,
        "Error": "manager stopped: Authorization: Bearer abcdef0123456789abcdef",
    });
    let rows = [
        (in_swarm("active", true), "manager", ""),
        (in_swarm("active", false), "worker", "This Docker engine is a swarm worker, and swarm commands (docker node ls, docker service ...) only work on a manager. Run the Docker Swarm AI agent on a manager node, next to the collector."),
        (in_swarm("inactive", false), "inactive", "This Docker engine is not part of a swarm. Run the Docker Swarm AI agent on a manager node of the swarm it serves."),
        (in_swarm("locked", false), "inactive", "The swarm is locked on this manager (autolock is on): unlock it with docker swarm unlock, and the Docker Swarm AI agent can reach it again."),
        (in_error, "inactive", "This engine's swarm membership is \"error\": manager stopped: Authorization: [redacted]"),
    ];
    for (swarm, role, expected) in rows {
        let engine = healthy()?;
        engine.says("info", &info(&swarm, &[]), "", 0)?;
        let look = looks(&engine, SWARM, &[]).take().await;
        assert_eq!(details(&look)["swarmRole"], role);
        assert_eq!(look.tool_version.as_deref(), Some("29.4.3"));
        assert_eq!(look.reachable, expected.is_empty(), "{look:?}");
        let reason = reason(&look);
        assert!(reason.starts_with(expected), "{reason}");
        assert!(!reason.contains("abcdef0123456789"), "{reason}");
        // For the agent of a host the part in a swarm is a fact, not a fault.
        let host = looks(&engine, DOCKER, &[]).take().await;
        assert!(host.reachable, "{host:?}");
        assert_eq!(details(&host)["swarmRole"], role);
    }
    Ok(())
}

#[tokio::test]
async fn an_engine_that_is_not_reached_says_why_and_what_to_change() -> TestResult {
    let engine = healthy()?;
    engine.says("version", &client_only(), NO_DAEMON, 1)?;
    engine.says("info", "", NO_DAEMON, 1)?;
    let look = looks(&engine, DOCKER, &[]).take().await;
    assert_eq!(
        look,
        RawProbe {
            tool_version: None,
            reachable: false,
            reach_error: Some("The agent cannot reach the Docker engine at unix:///var/run/docker.sock (docker version: Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?). The AI agent cannot reach the Docker engine at unix:///var/run/docker.sock: mount the socket into the AI agent container (-v /var/run/docker.sock:/var/run/docker.sock:ro, as the collector does) and check that the Docker daemon is running.".to_string()),
            details: vec![("dockerHost".to_string(), json!(DOCKER_SOCKET))],
            protected_targets: oneuptimes_agents(),
        }
    );

    let secret = "unexpected answer, Authorization: Bearer abcdef0123456789abcdef\n";
    engine.says("version", "", secret, 1)?;
    let look = looks(&engine, DOCKER, &[]).take().await;
    let said = reason(&look);
    assert!(said.contains("Authorization: [redacted]"), "{said}");
    assert!(!said.contains("abcdef0123456789"), "{said}");

    for (printed, why) in [
        ("hello".to_string(), "its output is not JSON"),
        (client_only(), "it printed no Server section"),
    ] {
        engine.says("version", &printed, "", 0)?;
        let look = looks(&engine, DOCKER, &[]).take().await;
        assert_eq!(reason(&look), format!("docker version answered, but not with the engine's version ({why}). Check that {DOCKER_SOCKET} is a Docker engine."));
        assert_eq!(look.tool_version, None);
    }

    // An address it cannot use: nothing runs, and no login of it is shown.
    engine.calls();
    let address = [("DOCKER_HOST", "tcp://admin:pw@10.0.0.5:2376/path")];
    let look = looks(&engine, DOCKER, &address).take().await;
    let said = reason(&look);
    assert!(
        said.starts_with(
            "DOCKER_HOST=\"tcp://10.0.0.5:2376/path\" is not an engine address this agent can use"
        ),
        "{said}"
    );
    assert_eq!(
        details(&look),
        json!({ "dockerHost": "tcp://10.0.0.5:2376/path" })
    );
    assert_eq!(engine.calls(), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_program_that_is_missing_or_an_engine_that_is_silent_is_not_reached() -> TestResult {
    let engine = healthy()?;
    let missing = engine.binary().with_file_name("no-docker");
    let missing = missing.display().to_string();
    let look = looks(&engine, DOCKER, &[]).starting(&missing).take().await;
    assert!(!look.reachable);
    assert_eq!(reason(&look), format!("docker is not installed here ({missing} was not found). Use the oneuptime/resource-ai-agent image, which includes it."));

    engine.write("says/version/hangs", "")?;
    engine.write("says/info/hangs", "")?;
    let short = Duration::from_millis(200);
    for (address, expected) in [
        (DOCKER_SOCKET, "docker version did not answer within 200ms: the Docker engine at unix:///var/run/docker.sock never answered: check that the daemon is running and not hung."),
        ("tcp://10.0.0.5:2375", "docker version did not answer within 200ms: the Docker engine at tcp://10.0.0.5:2375 never answered: check that it is up and that the network lets the agent reach it."),
    ] {
        let env = EnvSource::from_pairs([("DOCKER_HOST", address)]);
        let looks = EngineLook::of(engine.executor(DOCKER, &env), &[], short);
        assert_eq!(reason(&looks.take().await), expected);
    }
    Ok(())
}

/// `docker info` fails where `docker version` does not: only a swarm agent needs its answer.
#[tokio::test]
async fn a_swarm_agent_that_cannot_tell_its_part_is_not_at_work() -> TestResult {
    let engine = healthy()?;
    engine.says("info", "", "Error: something odd\n", 1)?;
    let look = looks(&engine, DOCKER, &[]).take().await;
    assert!(look.reachable, "{look:?}");
    assert_eq!(
        details(&look),
        json!({ "dockerHost": DOCKER_SOCKET, "engine": "docker", "apiVersion": "1.52" })
    );
    let look = looks(&engine, SWARM, &[]).take().await;
    assert!(!look.reachable);
    assert_eq!(reason(&look), "The agent could not read this engine's swarm state, so it cannot tell whether it runs on a manager: The agent cannot reach the Docker engine at unix:///var/run/docker.sock (docker info: Error: something odd).");
    Ok(())
}

#[tokio::test]
async fn the_agents_own_container_is_reported_by_every_name_once_the_engine_names_it() -> TestResult
{
    let swarm_agent = container(
        OWN_ID,
        "ops_oneuptime-docker-swarm-ai-agent.1.x7",
        json!({
            "com.docker.swarm.service.name": "ops_oneuptime-docker-swarm-ai-agent",
            "com.docker.stack.namespace": "ops",
        }),
    );
    let engine = Engine::new(&[swarm_agent])?;
    engine.agent_runs_in_a_container()?;
    engine.says("version", &docker_version(), "", 0)?;
    let info = info(&in_swarm("active", true), &[]);
    engine.says("info", &info, "", 0)?;
    let env = EnvSource::new();
    let configured = ["db-*".to_string()];
    let looks = EngineLook::of(
        engine.executor(SWARM, &env),
        &configured,
        Duration::from_secs(10),
    );

    // Until the engine names it, its id is what the agent knows.
    let fails = format!("container.fails/{OWN_ID}");
    engine.write(&fails, "context deadline exceeded\n")?;
    let first = looks.take().await.protected_targets;
    assert_eq!(first.first().map(String::as_str), Some(OWN_ID));
    assert!(!first.iter().any(|target| target.starts_with("ops_")));
    std::fs::remove_file(engine.binary().with_file_name(&fails))?;

    let named = looks.take().await.protected_targets;
    assert_eq!(
        named[..3],
        [
            OWN_ID,
            "ops_oneuptime-docker-swarm-ai-agent.1.x7",
            "ops_oneuptime-docker-swarm-ai-agent",
        ]
    );
    for target in [
        "ops_oneuptime-docker-swarm-inventory",
        "oneuptime-docker-swarm-agent",
        "db-*",
    ] {
        assert!(
            named.iter().any(|entry| entry == target),
            "{target}: {named:?}"
        );
    }

    // Once named it is not asked for again, and stays known when the engine is gone.
    engine.calls();
    assert_eq!(looks.take().await.protected_targets, named);
    engine.says("version", "", NO_DAEMON, 1)?;
    let look = looks.take().await;
    assert!(!look.reachable);
    assert_eq!(look.protected_targets, named);
    let asked = engine.calls();
    assert!(
        !asked.iter().any(|call| call.contains("inspect")),
        "{asked:?}"
    );
    Ok(())
}

#[test]
fn what_the_engine_says_of_itself_is_read() {
    let platform_only =
        json!({ "Server": { "Platform": { "Name": "Podman Engine" }, "Version": "4.9.3" } });
    let read = EngineVersion::read;
    assert_eq!(
        read(&docker_version()),
        Ok(EngineVersion {
            version: Some("29.4.3".to_string()),
            api_version: Some("1.52".to_string()),
            is_podman: false,
        })
    );
    assert_eq!(
        read(&platform_only.to_string()),
        Ok(EngineVersion {
            version: Some("4.9.3".to_string()),
            api_version: None,
            is_podman: true,
        })
    );
    for text in ["not json", "[]", ""] {
        assert_eq!(read(text), Err("its output is not JSON"), "{text}");
    }

    let role = |swarm: &Value| EngineInfo::read(&info(swarm, &[])).map(|info| info.swarm_role);
    assert_eq!(role(&in_swarm("active", true)), Some("manager"));
    assert_eq!(role(&in_swarm("active", false)), Some("worker"));
    assert_eq!(role(&in_swarm("pending", true)), Some("inactive"));
    let rootless = info(
        &in_swarm("inactive", false),
        &["name=seccomp,profile=builtin,name=rootless"],
    );
    let rootless = EngineInfo::read(&rootless).and_then(|info| info.is_rootless);
    assert_eq!(rootless, Some(true));
    assert_eq!(
        EngineInfo::read(r#"{"ServerErrors":["Cannot connect",5]}"#),
        Some(EngineInfo {
            swarm_state: String::new(),
            swarm_role: "inactive",
            swarm_error: None,
            is_rootless: None,
        })
    );
    assert_eq!(EngineInfo::read("{"), None);
}

// ---- What a failed command says ---------------------------------------------------------------

/// The error of a read that ends like this on an engine of this kind.
async fn error_of(
    kind: AiResourceType,
    env: Settings<'_>,
    stderr: &str,
) -> Result<String, Box<dyn Error>> {
    let engine = Engine::new(&[])?;
    engine.says("ps", "", stderr, 1)?;
    engine.says("node", "", stderr, 1)?;
    let read = if kind == SWARM {
        "docker node ls"
    } else {
        "docker ps"
    };
    let guarded = engine.guard(&agent(kind, &[]), read)?;
    let env = EnvSource::from_pairs(env.iter().copied());
    let result = engine.executor(kind, &env).run(&guarded).await;
    assert!(!result.success);
    assert_eq!(result.exit_code, 1);
    Ok(result.error.ok_or("no error")?)
}

#[tokio::test]
async fn a_command_the_engine_did_not_take_says_what_to_change() -> TestResult {
    let as_root = "The AI agent may not open the Docker engine socket (unix:///var/run/docker.sock): run the AI agent container as root (user: \"0:0\" in docker-compose.yml, --user 0:0 with docker run), as the collector does, because the socket is root-owned.";
    let mount = "The AI agent cannot reach the Docker engine at unix:///var/run/docker.sock: mount the socket into the AI agent container (-v /var/run/docker.sock:/var/run/docker.sock:ro, as the collector does) and check that the Docker daemon is running.";
    let rows: [(AiResourceType, Settings<'_>, &str, &str); 11] = [
        (DOCKER, &[], "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock: Get \"http://%2Fvar%2Frun%2Fdocker.sock/v1.52/containers/json\": dial unix /var/run/docker.sock: connect: permission denied", as_root),
        (DOCKER, &[], "permission denied while trying to connect to the docker API at unix:///var/run/docker.sock", as_root),
        (DOCKER, &[], NO_DAEMON, mount),
        (DOCKER, &[], "failed to connect to the docker API at unix:///var/run/docker.sock; check if the path is correct and if the daemon is running: dial unix /var/run/docker.sock: connect: no such file or directory", mount),
        (PODMAN, &[], "Cannot connect to the Docker daemon at unix:///run/podman/podman.sock. Is the docker daemon running?", "The AI agent cannot reach the Podman engine at unix:///run/podman/podman.sock: mount the socket into the AI agent container (-v /run/podman/podman.sock:/run/podman/podman.sock:ro, as the collector does) and check that the Podman API socket is enabled (sudo systemctl enable --now podman.socket)."),
        (DOCKER, &[("DOCKER_HOST", "tcp://10.0.0.5:2375")], "Cannot connect to the Docker daemon at tcp://10.0.0.5:2375. Is the docker daemon running?", "The AI agent cannot reach the Docker engine at tcp://10.0.0.5:2375: check that the engine listens there and that the network lets the agent reach it (or mount the engine socket and leave DOCKER_HOST unset)."),
        (PODMAN, &[("DOCKER_API_VERSION", "1.47")], "Error response from daemon: client version 1.47 is too new. Maximum supported API version is 1.41", "The Podman engine speaks Docker API 1.41 at most, and DOCKER_API_VERSION=1.47 on the AI agent asks for 1.47: set DOCKER_API_VERSION=1.41 on the AI agent, or leave it empty so the docker CLI negotiates the version itself."),
        (DOCKER, &[("DOCKER_API_VERSION", "1.24")], "Error response from daemon: client version 1.24 is too old. Minimum supported API version is 1.44, please upgrade your client to a newer version", "The Docker engine needs Docker API 1.44 or newer, and DOCKER_API_VERSION=1.24 on the AI agent asks for 1.24: set DOCKER_API_VERSION=1.44 on the AI agent, or leave it empty so the docker CLI negotiates the version itself."),
        (DOCKER, &[], "client version 1.52 is too new. Maximum supported API version is 1.43", "The Docker engine speaks Docker API 1.43 at most, and the docker CLI asked for 1.52: set DOCKER_API_VERSION=1.43 on the AI agent."),
        (SWARM, &[], "Error response from daemon: This node is not a swarm manager. Worker nodes can't be used to view or modify cluster state. Please run this command on a manager node or promote the current node to a manager.", "This engine is a swarm worker, and swarm commands only work on a manager: run the Docker Swarm AI agent on a manager node, next to the collector."),
        (SWARM, &[], "Error response from daemon: This node is not part of a swarm", "This engine is not part of a swarm: run the Docker Swarm AI agent on a manager node of the swarm it serves."),
    ];
    for (kind, env, stderr, advice) in rows {
        let error = error_of(kind, env, stderr).await?;
        let said = error.strip_suffix(advice).unwrap_or_default();
        assert!(
            said.starts_with("Exit code 1: "),
            "{error:?} for {stderr:?}"
        );
        assert!(said.ends_with(". ") || said.ends_with("? "), "{error:?}");
    }
    // What is wrong with the command itself is said by the engine alone.
    for stderr in [
        "Error response from daemon: No such container: web-9",
        "Error: No such object: web-9",
        "Error response from daemon: Cannot restart container web-1: tried to kill container, but did not receive an exit event",
    ] {
        let error = error_of(DOCKER, &[], stderr).await?;
        assert_eq!(error, format!("Exit code 1: {stderr}"));
    }
    assert_eq!(error_of(DOCKER, &[], "").await?, "Exit code 1");
    Ok(())
}

/// A read that is cut off says what the engine's silence means; a change, that the engine may
/// still carry it out, whether something was printed or not.
#[tokio::test]
async fn a_command_that_is_cut_off_says_what_that_means() -> TestResult {
    let engine = Engine::new(&[container("cafe0000beef", "web-1", json!({}))])?;
    let config = agent(DOCKER, &[]);
    let executor = engine.executor(DOCKER, &EnvSource::new());
    for command in ["ps", "restart"] {
        engine.says(command, "", "", 0)?;
        engine.write(&format!("says/{command}/hangs"), "")?;
    }
    for (command, expected) in [
        ("docker ps", "Killed (timeout 1000ms): docker produced no output at all, so the Docker engine at unix:///var/run/docker.sock never answered: check that the daemon is running and not hung."),
        ("docker restart web-1", "Killed (timeout 1000ms): the Docker engine goes on with a change it was asked for when the command line is gone, so it may still be carried out. Check docker container inspect web-1 before running it again."),
    ] {
        let mut guarded = engine.guard(&config, command)?;
        guarded.timeout_in_ms = 1_000;
        assert_eq!(guarded.program, DOCKER_PROGRAM);
        let result = executor.run(&guarded).await;
        assert_eq!(result.error.as_deref(), Some(expected));
        assert_eq!((result.success, result.exit_code), (false, -1));
    }
    Ok(())
}
