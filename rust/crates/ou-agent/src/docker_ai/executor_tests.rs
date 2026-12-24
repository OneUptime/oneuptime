//! What the Docker, Podman and Docker Swarm executors ask their engine right before a change, and
//! what they then leave alone (Node's `DockerExecutor.test.ts`). The docker CLI is a script that
//! answers `docker KIND inspect` as an engine does - by full id, by name, by a unique id prefix -
//! and writes down every call.

use super::engine::{describe_engine_host, resolve_engine_address, EngineAddress};
use super::executor::{DockerExecutor, OwnContainerReport};
use super::targets::{
    parse_own_container_inspect, parse_target_inspect, OwnContainerFacts, TargetKind,
};
use super::{DockerProcess, ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES};
use crate::resource_ai::{
    evaluate_resource_argv, handle_resource_command_job_with_env, never_ran, refusal_prefix,
    tokenize_resource_command, GuardedCommand, PrepareGuard, ResourceAiConfig,
    ResourceAiIngestClient, ResourceCommandExecutionResult, ResourceCommandJob,
    ResourceCommandJobOptions,
};
use crate::test_support::write_script;
use axum::routing::post;
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_resource_policy::{AiResourceType, ResourceCommandTier};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn Error>>;

const DOCKER: AiResourceType = AiResourceType::DockerHost;
const PODMAN: AiResourceType = AiResourceType::PodmanHost;
const SWARM: AiResourceType = AiResourceType::DockerSwarmCluster;

/// The agent's own container id, as `/proc` names it in these tests.
const OWN_ID: &str = "3f2a9c1b7d4eaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// The docker CLI of these tests; `@DIR@` is where its engine's objects are.
const DOCKER_CLI: &str = r#"#!/bin/sh
dir='@DIR@'
printf '%s\n' "$*" >> "$dir/calls"
env > "$dir/env"
if [ "$2" != inspect ]; then
  echo "ran $*"
  exit 0
fi
[ -f "$dir/hangs" ] && exec sleep 30
if [ -f "$dir/answer" ]; then
  cat "$dir/answer"
  exit 0
fi
kind=$1
shift 2
found=
for ref in "$@"; do
  if [ -f "$dir/$kind.fails/$ref" ]; then
    cat "$dir/$kind.fails/$ref" >&2
    exit 1
  fi
  file="$dir/$kind.name/$ref"
  if [ ! -f "$file" ]; then
    matches=0
    for candidate in "$dir/$kind.id/$ref"*; do
      if [ -f "$candidate" ]; then
        file=$candidate
        matches=$((matches + 1))
      fi
    done
    [ "$matches" = 1 ] || file=
  fi
  if [ -z "$file" ]; then
    printf '[%s]\n' "$found"
    echo "Error: No such $kind: $ref" >&2
    exit 1
  fi
  found="$found${found:+,}$(cat "$file")"
done
printf '[%s]\n' "$found"
"#;

/// An id that starts with `start` and is `length` characters long.
fn id(start: &str, fill: char, length: usize) -> String {
    let mut id = start.to_string();
    while id.len() < length {
        id.push(fill);
    }
    id
}

fn container(id: &str, name: &str, labels: Value) -> Value {
    json!({
        "Id": id,
        "Name": format!("/{name}"),
        "State": {"Running": true},
        "HostConfig": {"AutoRemove": false},
        "Config": {"Labels": labels, "Env": ["ONEUPTIME_SERVICE_TOKEN=secret-1"]},
    })
}

fn compose_container(id: &str, name: &str, project: &str, service: &str) -> Value {
    container(
        id,
        name,
        json!({
            "com.docker.compose.project": project,
            "com.docker.compose.service": service,
        }),
    )
}

fn service(id: &str, name: &str, mode: Value) -> Value {
    json!({"ID": id, "Spec": {"Name": name, "Mode": mode}})
}

fn node(id: &str, host_name: &str) -> Value {
    json!({"ID": id, "Spec": {}, "Description": {"Hostname": host_name}})
}

/// An engine that knows exactly the objects a test gave it, with the CLI that asks it.
struct Engine {
    dir: tempfile::TempDir,
}

impl Engine {
    fn new(containers: &[Value]) -> Result<Self, Box<dyn Error>> {
        let engine = Self {
            dir: tempfile::tempdir()?,
        };
        let script = DOCKER_CLI.replace("@DIR@", &engine.dir.path().display().to_string());
        write_script(&engine.binary(), &script)?;
        for object in containers {
            engine.knows("container", object)?;
        }
        Ok(engine)
    }

    fn binary(&self) -> PathBuf {
        self.dir.path().join("docker")
    }

    fn write(&self, file: &str, text: &str) -> std::io::Result<()> {
        let path = self.dir.path().join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)
    }

    fn knows(&self, kind: &str, object: &Value) -> TestResult {
        let text = object.to_string();
        let id = object["Id"].as_str().or(object["ID"].as_str());
        self.write(
            &format!("{kind}.id/{}", id.ok_or("an object without an id")?),
            &text,
        )?;
        let name = object["Name"]
            .as_str()
            .or(object["Spec"]["Name"].as_str())
            .or(object["Description"]["Hostname"].as_str());
        let name = name
            .ok_or("an object without a name")?
            .trim_start_matches('/');
        Ok(self.write(&format!("{kind}.name/{name}"), &text)?)
    }

    /// The agent runs in the container `OWN_ID` of some engine.
    fn agent_runs_in_a_container(&self) -> std::io::Result<()> {
        self.write(
            "proc/self/mountinfo",
            &format!("622 613 254:1 /var/lib/docker/containers/{OWN_ID}/hostname /etc/hostname rw,relatime - ext4 /dev/vda1 rw\n"),
        )
    }

    fn process(&self) -> DockerProcess {
        DockerProcess::with_proc_root(self.dir.path().join("proc"))
    }

    /// Every call the CLI got since this was last asked.
    fn calls(&self) -> Vec<String> {
        let path = self.dir.path().join("calls");
        let calls = fs::read_to_string(&path).unwrap_or_default();
        let _ = fs::remove_file(path);
        calls.lines().map(str::to_string).collect()
    }

    fn executor(&self, resource_type: AiResourceType, env: &EnvSource) -> DockerExecutor {
        DockerExecutor::new(
            resource_type,
            env,
            Some(&self.binary().display().to_string()),
        )
        .with_process(self.process(), Duration::from_secs(10))
    }

    /// The guard's check of a command with what the agent protects, as the agent asks it.
    fn guard(&self, config: &ResourceAiConfig, command: &str) -> Result<GuardedCommand, String> {
        PrepareGuard::check(
            config,
            &job(config, command)?,
            None,
            &self.process().protected_targets(&config.protected_targets),
        )
    }

    /// The command as the agent carries it out once its guard allows it.
    async fn run(
        &self,
        config: &ResourceAiConfig,
        command: &str,
    ) -> Result<ResourceCommandExecutionResult, Box<dyn Error>> {
        let guarded = self.guard(config, command)?;
        let executor = self.executor(guarded.resource_type, &EnvSource::new());
        Ok(carry_out(&executor, config, &guarded).await)
    }

    /// `command` never ran: no output, no exit code, no call but the engine's look-ups, and the
    /// reason holds each of `expected`.
    async fn refuses(
        &self,
        config: &ResourceAiConfig,
        command: &str,
        expected: &[&str],
    ) -> TestResult {
        let result = self.run(config, command).await?;
        let reason = result.error.clone().unwrap_or_default();
        assert!(!result.success, "{command}: {result:?}");
        assert_eq!(result.exit_code, -1, "{command} has no exit code");
        assert_eq!((result.stdout.as_str(), result.stderr.as_str()), ("", ""));
        for text in expected {
            assert!(reason.contains(text), "{command}: {text:?} in {reason:?}");
        }
        let calls = self.calls();
        assert!(
            calls.iter().all(|call| call.contains(" inspect ")),
            "only look-ups before {command} was refused: {calls:?}"
        );
        Ok(())
    }

    /// `command` ran, exactly as written, after these look-ups.
    async fn runs(
        &self,
        config: &ResourceAiConfig,
        command: &str,
        look_ups: &[&str],
    ) -> TestResult {
        let result = self.run(config, command).await?;
        assert!(result.success, "{command}: {result:?}");
        let words = command.trim_start_matches("docker ");
        assert_eq!(result.stdout, format!("ran {words}\n"));
        let expected: Vec<&str> = look_ups.iter().copied().chain([words]).collect();
        assert_eq!(self.calls(), expected, "{command}");
        Ok(())
    }
}

/// A command the guard allowed: the look before a change, then the command.
async fn carry_out(
    executor: &DockerExecutor,
    config: &ResourceAiConfig,
    guarded: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    if guarded.tier != ResourceCommandTier::Read {
        if let Some(refusal) = executor.refusal_before_change(config, guarded).await {
            return never_ran(format!(
                "{}: {refusal}",
                refusal_prefix(Some(guarded.resource_type))
            ));
        }
    }
    executor.run(guarded).await
}

/// A job as OneUptime queues it: the command read by the same policy, with its tier.
fn job(config: &ResourceAiConfig, command: &str) -> Result<ResourceCommandJob, String> {
    let resource_type = config.resource_type.ok_or("a config without a type")?;
    let argv = tokenize_resource_command(command)?;
    let tier = evaluate_resource_argv(resource_type, &argv).tier;
    let is_read = tier == ResourceCommandTier::Read;
    Ok(ResourceCommandJob {
        job_id: "job-1".to_string(),
        origin: if is_read {
            "AiInvestigation"
        } else {
            "AiRemediation"
        }
        .to_string(),
        timeout_in_ms: Some(30_000),
        payload: json!({
            "resourceType": resource_type.info().wire_name,
            "resourceIdentifier": config.resource_identifier,
            "program": argv.first(),
            "args": argv.get(1..),
            "tier": if tier == ResourceCommandTier::Denied { "RiskyWrite" } else { tier.as_str() },
        }),
    })
}

/// An agent of this kind that may change things, with these settings on top.
fn agent(resource_type: AiResourceType, settings: &[(&str, &str)]) -> ResourceAiConfig {
    let env = EnvSource::from_pairs(
        [("ONEUPTIME_AI_ALLOW_WRITES", "true")]
            .into_iter()
            .chain(settings.iter().copied()),
    );
    let mut config = ResourceAiConfig::from_env(&env, Some(resource_type));
    config.resource_identifier = "engine-01".to_string();
    config
}

fn collector_id() -> String {
    id("9f8e7d6c5b4a", '0', 64)
}

/// A host's containers: the collector, a database, web and two that look like the database.
fn host_containers() -> Vec<Value> {
    vec![
        container(OWN_ID, "my-ai-agent", json!({})),
        container(&collector_id(), "oneuptime-docker-agent", json!({})),
        container(&id("1234abcd5678", '1', 64), "postgres-prod", json!({})),
        container(&id("cafe0000beef", '2', 64), "web-1", json!({})),
        container(
            &id("0bad0bad0bad", '4', 64),
            "db.1.x7k2m9q1",
            json!({"com.docker.swarm.service.name": "db"}),
        ),
        container(&id("db1f00000000", '3', 64), "billing-prod", json!({})),
        container(&id("e", 'e', 64), "db-main", json!({})),
    ]
}

// ---- What a change really touches -------------------------------------------------------------

#[tokio::test]
async fn the_collector_is_protected_by_whatever_name_a_change_gives_it() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let config = agent(DOCKER, &[]);
    let collector = collector_id();
    for target in [collector.as_str(), &collector[..12], "9f8e"] {
        let command = format!("docker restart {target}");
        engine
            .refuses(
                &config,
                &command,
                &[&format!(
                    "Refused by the Docker AI agent: docker resolves {target} to the container oneuptime-docker-agent (9f8e7d6c5b4a). \"{command}\" would change oneuptime-docker-agent, which the Docker AI agent protects (oneuptime-docker-agent)"
                )],
            )
            .await?;
    }
    // By its own name the guard already refuses it, with nothing asked; and with the slash docker
    // prints before a name it is no name docker takes.
    for (command, expected) in [
        (
            "docker restart oneuptime-docker-agent",
            "would change oneuptime-docker-agent, which the Docker AI agent protects",
        ),
        (
            "docker restart /oneuptime-docker-agent",
            "is not a container name or id docker accepts",
        ),
    ] {
        let refusal = engine.guard(&config, command).err().unwrap_or_default();
        assert!(refusal.contains(expected), "{command}: {refusal}");
    }
    assert!(engine.calls().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_container_the_operator_protects_is_left_alone_whatever_the_change() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let config = agent(DOCKER, &[("ONEUPTIME_AI_PROTECTED_TARGETS", "postgres-*")]);
    for command in [
        "docker stop 1234abcd5678",
        "docker kill -s KILL 1234",
        "docker update --memory 1g 1234abcd",
        "docker restart 1234abcd5678",
        "docker pause 1234abcd5678",
    ] {
        engine
            .refuses(
                &config,
                command,
                &[
                    "to the container postgres-prod (1234abcd5678). ",
                    "would change postgres-prod, which the Docker AI agent protects (postgres-*)",
                ],
            )
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_podman_agent_asks_its_engine_too() -> TestResult {
    let engine = Engine::new(&[container(
        &collector_id(),
        "oneuptime-podman-agent",
        json!({}),
    )])?;
    engine
        .refuses(
            &agent(PODMAN, &[]),
            "docker restart 9f8e7d6c5b4a",
            &["Refused by the Podman AI agent: docker resolves 9f8e7d6c5b4a to the container oneuptime-podman-agent (9f8e7d6c5b4a)"],
        )
        .await
}

#[tokio::test]
async fn a_task_of_a_protected_swarm_service_is_protected_by_that_service() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let config = agent(DOCKER, &[("ONEUPTIME_AI_PROTECTED_TARGETS", "db")]);
    for target in ["db.1.x7k2m9q1", "0bad0bad0bad"] {
        engine
            .refuses(
                &config,
                &format!("docker restart {target}"),
                &["would change db, which the Docker AI agent protects (db)"],
            )
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_change_to_anything_else_runs_exactly_as_written() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let config = agent(DOCKER, &[]);
    engine
        .runs(
            &config,
            "docker restart -t 5 cafe0000beef",
            &["container inspect cafe0000beef"],
        )
        .await?;
    engine
        .runs(
            &config,
            "docker stop web-1 billing-prod",
            &["container inspect web-1 billing-prod"],
        )
        .await?;
    // One protected container among several: none of them is changed.
    engine
        .refuses(
            &config,
            "docker restart web-1 9f8e7d6c5b4a",
            &["docker resolves 9f8e7d6c5b4a to the container oneuptime-docker-agent"],
        )
        .await?;
    // A read changes nothing, so nothing is looked up for it.
    engine
        .runs(&config, "docker logs --tail 200 9f8e7d6c5b4a", &[])
        .await
}

#[tokio::test]
async fn what_the_engine_does_not_answer_is_not_changed() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let config = agent(DOCKER, &[]);
    engine
        .refuses(
            &config,
            "docker restart ghost-1",
            &[
                "Refused by the Docker AI agent: \"docker restart ghost-1\" changes ghost-1, and the agent could not look up which container docker resolves it to (docker container inspect: Error: No such container: ghost-1).",
                "runs no change it cannot check.",
            ],
        )
        .await?;
    engine
        .refuses(
            &config,
            "docker stop web-1 ghost-1",
            &["changes web-1, ghost-1, and the agent could not look up which containers docker resolves them to"],
        )
        .await?;
    // Anything but one object for each target, each with an id.
    for answer in [
        "not json",
        "[]",
        r#"[{"Name": "/web-1"}]"#,
        r#"{"Id": "cafe0000beef"}"#,
        r#"[{"Id": "cafe0000beef"}, {"Id": "1234abcd5678"}]"#,
    ] {
        engine.write("answer", answer)?;
        engine
            .refuses(
                &config,
                "docker restart web-1",
                &["could not look up which container docker resolves it to"],
            )
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_engine_that_never_answers_is_waited_for_no_longer_than_the_look_up_may_take(
) -> TestResult {
    let engine = Engine::new(&host_containers())?;
    engine.write("hangs", "")?;
    let config = agent(DOCKER, &[]);
    let guarded = engine.guard(&config, "docker restart web-1")?;
    let started = Instant::now();
    let impatient = engine
        .executor(DOCKER, &EnvSource::new())
        .with_process(engine.process(), Duration::from_millis(200));
    let result = carry_out(&impatient, &config, &guarded).await;
    let reason = result.error.unwrap_or_default();
    assert!(
        reason.contains("could not look up which container docker resolves it to (docker container inspect did not answer within 200ms)"),
        "{reason}"
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    // Nor is there a docker CLI everywhere.
    let without_docker =
        DockerExecutor::new(DOCKER, &EnvSource::new(), Some("/nonexistent/docker"))
            .with_process(engine.process(), Duration::from_secs(10));
    let result = carry_out(&without_docker, &config, &guarded).await;
    let reason = result.error.unwrap_or_default();
    assert!(
        reason.contains("(docker is not installed here (/nonexistent/docker was not found))"),
        "{reason}"
    );
    Ok(())
}

#[tokio::test]
async fn the_write_targets_are_held_against_what_the_engine_finds() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let config = agent(DOCKER, &[("ONEUPTIME_AI_WRITE_TARGETS", "db*")]);
    engine
        .refuses(
            &config,
            "docker restart db1",
            &["Refused by the Docker AI agent: docker resolves db1 to the container billing-prod (db1f00000000), which is outside the targets the Docker AI agent may change (ONEUPTIME_AI_WRITE_TARGETS=db*). Add it to ONEUPTIME_AI_WRITE_TARGETS on the agent and restart it, or leave this change to a human."],
        )
        .await?;
    engine
        .runs(
            &config,
            "docker restart db-main",
            &["container inspect db-main"],
        )
        .await?;
    // Outside them by its own word, the guard refuses it.
    let refusal = engine
        .guard(&config, "docker restart web-1")
        .err()
        .unwrap_or_default();
    assert!(
        refusal.contains("would change web-1, which is outside the targets the Docker AI agent may change (ONEUPTIME_AI_WRITE_TARGETS=db*)"),
        "{refusal}"
    );
    Ok(())
}

#[tokio::test]
async fn a_swarm_agent_leaves_its_own_service_and_a_protected_node_alone() -> TestResult {
    let own_service = "k3j2h1g0f9e8d7c6b5a4z3y2x";
    let protected_node = "n0d3a1b2c3d4e5f6g7h8i9j0k";
    let engine = Engine::new(&[container(
        OWN_ID,
        "ops_oneuptime-docker-swarm-ai-agent.1.x7",
        json!({
            "com.docker.swarm.service.name": "ops_oneuptime-docker-swarm-ai-agent",
            "com.docker.stack.namespace": "ops",
        }),
    )])?;
    engine.agent_runs_in_a_container()?;
    let replicated = json!({"Replicated": {"Replicas": 1}});
    for (id, name) in [
        (
            own_service.to_string(),
            "ops_oneuptime-docker-swarm-ai-agent",
        ),
        (id("a1", 'q', 25), "ops_oneuptime-docker-swarm-agent"),
        (id("b2", 'r', 25), "api"),
    ] {
        engine.knows("service", &service(&id, name, replicated.clone()))?;
    }
    let mut in_a_stack = service(&id("c3", 's', 25), "billing_api", replicated);
    in_a_stack["Spec"]["Labels"] = json!({"com.docker.stack.namespace": "billing"});
    engine.knows("service", &in_a_stack)?;
    engine.knows("node", &node(protected_node, "manager-1"))?;
    let config = agent(
        SWARM,
        &[("ONEUPTIME_AI_PROTECTED_TARGETS", "manager-*,billing")],
    );
    for (command, expected) in [
        (
            "docker service update --force k3j2h1g0f9e8".to_string(),
            "docker resolves k3j2h1g0f9e8 to the service ops_oneuptime-docker-swarm-ai-agent (k3j2h1g0f9e8). \"docker service update --force k3j2h1g0f9e8\" would change ops_oneuptime-docker-swarm-ai-agent, which the Docker Swarm AI agent protects (ops_oneuptime-docker-swarm-ai-agent)",
        ),
        (
            format!("docker service scale {own_service}=0"),
            "to the service ops_oneuptime-docker-swarm-ai-agent",
        ),
        (
            "docker service rollback a1qq".to_string(),
            "would change ops_oneuptime-docker-swarm-agent, which the Docker Swarm AI agent protects (ops_oneuptime-docker-swarm-agent)",
        ),
        // The stack its operator protects.
        (
            "docker service update --force c3ss".to_string(),
            "docker resolves c3ss to the service billing_api (c3ssssssssss). \"docker service update --force c3ss\" would change billing, which the Docker Swarm AI agent protects (billing)",
        ),
        (
            format!("docker node update --availability active {protected_node}"),
            "docker resolves n0d3a1b2c3d4e5f6g7h8i9j0k to the node manager-1 (n0d3a1b2c3d4). \"docker node update --availability active n0d3a1b2c3d4e5f6g7h8i9j0k\" would change manager-1, which the Docker Swarm AI agent protects (manager-*)",
        ),
        // By name, too: the engine says which stack the agent runs in.
        (
            "docker service update --force ops_oneuptime-docker-swarm-inventory".to_string(),
            "would change ops_oneuptime-docker-swarm-inventory, which the Docker Swarm AI agent protects (ops_oneuptime-docker-swarm-inventory)",
        ),
    ] {
        engine.refuses(&config, &command, &[expected]).await?;
    }
    let result = engine
        .run(&config, "docker service update --force b2rr")
        .await?;
    assert!(result.success, "{result:?}");
    let mut calls = engine.calls();
    assert_eq!(calls.pop().as_deref(), Some("service update --force b2rr"));
    calls.sort_unstable();
    assert_eq!(
        calls,
        vec![
            format!("container inspect {OWN_ID}"),
            "service inspect b2rr".to_string()
        ]
    );
    // One container of the manager's engine is not a swarm fix.
    let refusal = engine
        .guard(&config, "docker restart web-1")
        .err()
        .unwrap_or_default();
    assert!(
        refusal.starts_with("Refused by the Docker Swarm AI agent: docker restart is never allowed for a Docker Swarm cluster"),
        "{refusal}"
    );
    Ok(())
}

/// OneUptime agents given container names of their own (from an `.env`), and somebody's shop.
fn renamed_agents() -> Vec<Value> {
    [
        (
            "5f0a5f0a5f0a",
            "storage-fb",
            "array-fb",
            "oneuptime-storage-array-agent",
        ),
        (
            "6e1b6e1b6e1b",
            "xen-lab",
            "xo-lab",
            "oneuptime-xcp-ng-agent",
        ),
        ("7d2c7d2c7d2c", "shop-web-1", "shop", "web"),
        (
            "8a3d8a3d8a3d",
            "ceph-east",
            "ceph-east",
            "oneuptime-ceph-agent",
        ),
        (
            "8b4e8b4e8b4e",
            "ceph-east-ai",
            "ceph-east",
            "oneuptime-ceph-ai-agent",
        ),
        (
            "8c5f8c5f8c5f",
            "pve-lab-failover",
            "pve-lab",
            "pve-api-failover",
        ),
        (
            "8d608d608d60",
            "pve-lab-exporter",
            "pve-lab",
            "pve-exporter",
        ),
        (
            "8e718e718e71",
            "pve-lab-ai",
            "pve-lab",
            "oneuptime-proxmox-ai-agent",
        ),
        (
            "8f828f828f82",
            "vcenter-2",
            "vcenter-2",
            "oneuptime-vmware-agent",
        ),
        (
            "90939093909a",
            "cloud2-exporter",
            "cloud2",
            "openstack-exporter",
        ),
        (
            "91a491a491a4",
            "cloud2-quotas",
            "cloud2",
            "openstack-quota-exporter",
        ),
        (
            "92b592b592b5",
            "cloud2-db",
            "cloud2",
            "openstack-database-exporter",
        ),
        (
            "93c693c693c6",
            "cloud2-workers",
            "cloud2",
            "openstack-worker-state-exporter",
        ),
        (
            "94d794d794d7",
            "cloud2-ai",
            "cloud2",
            "oneuptime-openstack-ai-agent",
        ),
        (
            "95e895e895e8",
            "node2-logs",
            "node2",
            "oneuptime-openstack-logs",
        ),
    ]
    .iter()
    .map(|(start, name, project, service)| {
        compose_container(&id(start, '9', 64), name, project, service)
    })
    .collect()
}

#[tokio::test]
async fn an_agent_with_a_container_name_of_its_own_is_protected_by_its_compose_service(
) -> TestResult {
    let engine = Engine::new(&renamed_agents())?;
    let config = agent(DOCKER, &[]);
    for (command, shown, service, protected_by) in [
        (
            "docker restart storage-fb",
            "storage-fb (5f0a5f0a5f0a)",
            "oneuptime-storage-array-agent",
            "oneuptime-storage-array-agent",
        ),
        (
            "docker stop 5f0a5f0a",
            "storage-fb (5f0a5f0a5f0a)",
            "oneuptime-storage-array-agent",
            "oneuptime-storage-array-agent",
        ),
        (
            "docker restart xen-lab",
            "xen-lab (6e1b6e1b6e1b)",
            "oneuptime-xcp-ng-agent",
            "oneuptime-xcp-ng-agent",
        ),
        (
            "docker update --memory 1g 6e1b6e1b6e1b",
            "xen-lab (6e1b6e1b6e1b)",
            "oneuptime-xcp-ng-agent",
            "oneuptime-xcp-ng-agent",
        ),
        (
            "docker restart ceph-east",
            "ceph-east (8a3d8a3d8a3d)",
            "oneuptime-ceph-agent",
            "*oneuptime-ceph-*",
        ),
        (
            "docker restart ceph-east-ai",
            "ceph-east-ai (8b4e8b4e8b4e)",
            "oneuptime-ceph-ai-agent",
            "*oneuptime-ceph-*",
        ),
        (
            "docker restart pve-lab-failover",
            "pve-lab-failover (8c5f8c5f8c5f)",
            "pve-api-failover",
            "pve-api-failover",
        ),
        (
            "docker restart pve-lab-exporter",
            "pve-lab-exporter (8d608d608d60)",
            "pve-exporter",
            "pve-exporter",
        ),
        (
            "docker stop 8d608d60",
            "pve-lab-exporter (8d608d608d60)",
            "pve-exporter",
            "pve-exporter",
        ),
        (
            "docker restart pve-lab-ai",
            "pve-lab-ai (8e718e718e71)",
            "oneuptime-proxmox-ai-agent",
            "*oneuptime-proxmox-*",
        ),
        (
            "docker restart vcenter-2",
            "vcenter-2 (8f828f828f82)",
            "oneuptime-vmware-agent",
            "*oneuptime-vmware-*",
        ),
        (
            "docker restart cloud2-exporter",
            "cloud2-exporter (90939093909a)",
            "openstack-exporter",
            "openstack-*exporter",
        ),
        (
            "docker restart cloud2-quotas",
            "cloud2-quotas (91a491a491a4)",
            "openstack-quota-exporter",
            "openstack-*exporter",
        ),
        (
            "docker restart cloud2-db",
            "cloud2-db (92b592b592b5)",
            "openstack-database-exporter",
            "openstack-*exporter",
        ),
        (
            "docker restart cloud2-workers",
            "cloud2-workers (93c693c693c6)",
            "openstack-worker-state-exporter",
            "openstack-*exporter",
        ),
        (
            "docker restart cloud2-ai",
            "cloud2-ai (94d794d794d7)",
            "oneuptime-openstack-ai-agent",
            "*oneuptime-openstack-*",
        ),
        (
            "docker restart node2-logs",
            "node2-logs (95e895e895e8)",
            "oneuptime-openstack-logs",
            "*oneuptime-openstack-*",
        ),
    ] {
        engine
            .refuses(
                &config,
                command,
                &[
                    &format!("to the container {shown}. "),
                    &format!("would change {service}, which the Docker AI agent protects ({protected_by})"),
                ],
            )
            .await?;
    }
    // Anyone else's container is changed as before.
    engine
        .runs(
            &config,
            "docker restart shop-web-1",
            &["container inspect shop-web-1"],
        )
        .await?;
    // Unless the operator protects the Compose service or the project it was made for.
    for protected in ["web", "shop"] {
        engine
            .refuses(
                &agent(DOCKER, &[("ONEUPTIME_AI_PROTECTED_TARGETS", protected)]),
                "docker restart shop-web-1",
                &[&format!("docker resolves shop-web-1 to the container shop-web-1 (7d2c7d2c7d2c). \"docker restart shop-web-1\" would change {protected}, which the Docker AI agent protects ({protected})")],
            )
            .await?;
    }
    Ok(())
}

// ---- What the target's state makes of a change ------------------------------------------------

#[tokio::test]
async fn a_container_docker_would_delete_when_it_stops_is_not_stopped() -> TestResult {
    let mut scratch = container(&id("5c4a7c40ab12", '0', 64), "scratch", json!({}));
    scratch["HostConfig"]["AutoRemove"] = json!(true);
    let engine = Engine::new(&[
        scratch,
        container(&id("cafe0000beef", '2', 64), "web-1", json!({})),
    ])?;
    let config = agent(DOCKER, &[]);
    for command in [
        "docker stop scratch",
        "docker stop -t 5 5c4a7c40",
        "docker kill -s KILL scratch",
        "docker container kill scratch",
        "docker container stop scratch",
        "docker stop web-1 scratch",
    ] {
        engine
            .refuses(
                &config,
                command,
                &[&format!("Refused by the Docker AI agent: the container scratch (5c4a7c40ab12) was started with --rm (AutoRemove), so \"{command}\" would not just stop it: docker deletes the container, and its anonymous volumes with it, the moment it exits, and nothing could start it again.")],
            )
            .await?;
    }
    // Docker keeps it across a restart, and a container started without --rm across a stop.
    engine
        .runs(
            &config,
            "docker restart scratch",
            &["container inspect scratch"],
        )
        .await?;
    engine
        .runs(&config, "docker stop web-1", &["container inspect web-1"])
        .await
}

#[tokio::test]
async fn a_one_off_container_that_ended_does_not_run_its_job_again() -> TestResult {
    let stopped = |start: &str, name: &str, one_off: &str| {
        let mut stopped = container(
            &id(start, '0', 64),
            name,
            json!({"com.docker.compose.oneoff": one_off}),
        );
        stopped["State"]["Running"] = json!(false);
        stopped
    };
    let engine = Engine::new(&[
        stopped("db0a19a7e000", "db-migrate", "True"),
        stopped("3eb3eb3eb000", "web", "False"),
        container(
            &id("0ff0ff0ff000", '0', 64),
            "db-shell",
            json!({"com.docker.compose.oneoff": "True"}),
        ),
    ])?;
    let config = agent(DOCKER, &[]);
    for command in [
        "docker start db-migrate",
        "docker restart db-migrate",
        "docker container restart db0a19a7",
    ] {
        engine
            .refuses(
                &config,
                command,
                &[&format!("Refused by the Docker AI agent: the container db-migrate (db0a19a7e000) is a one-off container (docker compose run) that is not running, so \"{command}\" would run its command again from the start. Re-running a one-off job (a migration, a backup, a reset) is left to a human.")],
            )
            .await?;
    }
    // A stopped service container starts again: that is the undo of a stop. So does a one-off
    // container that still runs, where a restart ends nothing.
    engine
        .runs(&config, "docker start web", &["container inspect web"])
        .await?;
    engine
        .runs(
            &config,
            "docker restart db-shell",
            &["container inspect db-shell"],
        )
        .await
}

#[tokio::test]
async fn a_swarm_job_service_is_not_changed_for_each_change_runs_the_job_again() -> TestResult {
    let engine = Engine::new(&[])?;
    let config = agent(SWARM, &[]);
    for (name, mode, shown) in [
        (
            "restore-backup",
            json!({"ReplicatedJob": {"MaxConcurrent": 1, "TotalCompletions": 1}}),
            "replicated-job",
        ),
        ("sweep-nodes", json!({"GlobalJob": {}}), "global-job"),
    ] {
        engine.knows("service", &service(&id(name, 'q', 25), name, mode))?;
        for command in [
            format!("docker service update --force {name}"),
            format!("docker service scale {name}=2"),
            format!("docker service rollback {name}"),
            format!("docker service update --image app:2 {name}"),
        ] {
            engine
                .refuses(
                    &config,
                    &command,
                    &[
                        &format!("Refused by the Docker Swarm AI agent: the service {name} ("),
                        &format!(") is a {shown} service, so \"{command}\" would run the job again: an update, a scale or a rollback of a job service starts its tasks over. Re-running a job is left to a human."),
                    ],
                )
                .await?;
        }
    }
    engine.knows(
        "service",
        &service(
            &id("a9", 'q', 25),
            "api",
            json!({"Replicated": {"Replicas": 3}}),
        ),
    )?;
    engine
        .runs(
            &config,
            "docker service update --force api",
            &["service inspect api"],
        )
        .await
}

// ---- What the agent never changes -------------------------------------------------------------

#[test]
fn oneuptimes_agents_on_the_engine_are_protected_by_name() -> TestResult {
    let engine = Engine::new(&[])?;
    let config = agent(DOCKER, &[("ONEUPTIME_AI_PROTECTED_TARGETS", "db-*")]);
    let others = [
        "oneuptime-host-ai-agent",
        "oneuptime-ceph-agent",
        "oneuptime-ceph-ai-agent",
        "oneuptime-proxmox-agent",
        "oneuptime-pve-exporter",
        "oneuptime-proxmox-ai-agent",
        "oneuptime-vmware-agent",
        "oneuptime-vmware-ai-agent",
        "oneuptime-openstack-agent",
        "oneuptime-openstack-logs",
        "oneuptime-openstack-traces",
        "oneuptime-xcp-ng-agent",
        "oneuptime-xcp-ng-ai-agent",
        // A second one on the same machine, named after its folder by install.sh.
        "oneuptime-xcp-ng-agent-lab",
        "oneuptime-xcp-ng-ai-agent-lab",
        "oneuptime-xcp-ng-ai-agent-lab-pool",
        "oneuptime-ceph-agent-cluster2",
        "oneuptime-ceph-ai-agent-cluster2",
        "oneuptime-proxmox-agent-cluster2",
        "oneuptime-pve-api-failover-cluster2",
        "oneuptime-pve-exporter-cluster2",
        "oneuptime-proxmox-ai-agent-cluster2",
        "oneuptime-vmware-agent-vcenter2",
        "oneuptime-vmware-ai-agent-vcenter2",
        "oneuptime-openstack-agent-cloud2",
        "oneuptime-openstack-exporter-cloud2",
        "oneuptime-openstack-quota-exporter-cloud2",
        "oneuptime-openstack-database-exporter-cloud2",
        "oneuptime-openstack-worker-state-exporter-cloud2",
        "oneuptime-openstack-ai-agent-cloud2",
        "oneuptime-openstack-logs-node2",
        "oneuptime-openstack-traces-node2",
        "oneuptime-storage-array-agent",
        "oneuptime-storage-array-agent-fb",
        // Compose's names, after the install directory.
        "oneuptime-storage-array-agent-pure-fa-exporter-1",
        "array2-pure-fb-exporter-1",
        "oneuptime-storage-array-agent-powerstore-exporter-1",
        "array2-powerstore-syslog-1",
        "ontap-netapp-harvest-1",
        "oneuptime-database-agent-oneuptime-database-agent-1",
        "orders-db-oneuptime-database-ai-agent-1",
        // What the operator adds.
        "db-1",
    ];
    for name in ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES.iter().chain(&others) {
        let refusal = engine
            .guard(&config, &format!("docker stop {name}"))
            .err()
            .unwrap_or_default();
        assert!(
            refusal.contains(&format!(
                "would change {name}, which the Docker AI agent protects"
            )),
            "{name}: {refusal}"
        );
    }
    let on_podman = engine
        .guard(&agent(PODMAN, &[]), "docker stop oneuptime-podman-agent")
        .err()
        .unwrap_or_default();
    assert!(
        on_podman.contains("which the Podman AI agent protects"),
        "{on_podman}"
    );
    engine.guard(&config, "docker stop web-1")?;
    Ok(())
}

#[tokio::test]
async fn the_agent_never_changes_the_container_it_runs_in() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    engine.agent_runs_in_a_container()?;
    let config = agent(DOCKER, &[]);
    // By id the guard refuses it; the name is the engine's to say.
    for target in [OWN_ID, &OWN_ID[..12], "3f2a"] {
        let refusal = engine
            .guard(&config, &format!("docker restart {target}"))
            .err()
            .unwrap_or_default();
        assert!(
            refusal.contains("which the Docker AI agent protects"),
            "{target}: {refusal}"
        );
    }
    assert!(engine.calls().is_empty());
    engine
        .refuses(
            &config,
            "docker restart my-ai-agent",
            &["\"docker restart my-ai-agent\" would change my-ai-agent, which the Docker AI agent protects (my-ai-agent): OneUptime AI never changes the agent itself or what it runs in."],
        )
        .await?;
    let result = engine.run(&config, "docker restart web-1").await?;
    assert!(result.success, "{result:?}");
    Ok(())
}

#[tokio::test]
async fn no_change_runs_until_the_engine_says_which_container_the_agent_is() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    engine.agent_runs_in_a_container()?;
    let own_fails = format!("container.fails/{OWN_ID}");
    engine.write(
        &own_fails,
        "error during connect: Get \"http://%2Fvar%2Frun%2Fdocker.sock/v1.52/containers/json\": context deadline exceeded\n",
    )?;
    let config = agent(DOCKER, &[]);
    engine
        .refuses(
            &config,
            "docker restart web-1",
            &[
                "Refused by the Docker AI agent: \"docker restart web-1\" changes the Docker host, and the agent could not look up its own container (3f2a9c1b7d4e) on the Docker engine at unix:///var/run/docker.sock (docker container inspect: error during connect:",
                "It never changes itself, so it runs no change until the engine tells it which container it is.",
            ],
        )
        .await?;
    // Reads still run, with nothing looked up for them.
    engine.runs(&config, "docker ps", &[]).await?;
    // The engine answers again.
    fs::remove_file(engine.dir.path().join(&own_fails))?;
    let result = engine.run(&config, "docker restart web-1").await?;
    assert!(result.success, "{result:?}");
    engine.calls();
    // An engine that knows no such container is not the one the agent runs on: nothing of the
    // agent's is there, and its id stays protected.
    for (text, runs) in [
        (format!("Error: No such container: {OWN_ID}\n"), true),
        (
            "Error response from daemon: no such object\n".to_string(),
            true,
        ),
        (
            "permission denied while trying to connect\n".to_string(),
            false,
        ),
    ] {
        engine.write(&own_fails, &text)?;
        let result = engine.run(&config, "docker restart web-1").await?;
        assert_eq!(result.success, runs, "{text}: {result:?}");
        assert!(engine
            .guard(&config, "docker restart 3f2a9c1b7d4e")
            .is_err());
    }
    Ok(())
}

#[tokio::test]
async fn the_agents_report_names_its_own_container_once_the_engine_does() -> TestResult {
    let engine = Engine::new(&[container(
        OWN_ID,
        "ops_oneuptime-docker-swarm-ai-agent.1.x7",
        json!({
            "com.docker.swarm.service.name": "ops_oneuptime-docker-swarm-ai-agent",
            "com.docker.stack.namespace": "ops",
        }),
    )])?;
    engine.agent_runs_in_a_container()?;
    let known = engine.process().protected_targets(&["db-*".to_string()]);
    let report = OwnContainerReport::of_executor(Some(engine.executor(SWARM, &EnvSource::new())));
    assert_eq!(report.added_to(&known), known);
    report.refresh().await;
    let named = report.added_to(&known);
    for target in [
        OWN_ID,
        "ops_oneuptime-docker-swarm-ai-agent.1.x7",
        "ops_oneuptime-docker-swarm-ai-agent",
        "ops_oneuptime-docker-swarm-inventory",
        "oneuptime-docker-swarm-agent",
        "db-*",
    ] {
        assert!(
            named.iter().any(|entry| entry == target),
            "{target}: {named:?}"
        );
    }
    // An engine that does not answer leaves what is known.
    engine.write(
        &format!("container.fails/{OWN_ID}"),
        "context deadline exceeded\n",
    )?;
    report.refresh().await;
    assert_eq!(report.added_to(&known), named);
    // An agent of another kind asks no engine.
    let host = OwnContainerReport::new(Some(AiResourceType::Host), &EnvSource::new());
    host.refresh().await;
    assert_eq!(host.added_to(&known), known);
    Ok(())
}

// ---- The engine's address ---------------------------------------------------------------------

#[tokio::test]
async fn an_engine_address_the_agent_cannot_use_is_refused_before_anything_runs() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    for (resource_type, name, address, command, expected) in [
        (
            DOCKER,
            "DOCKER_HOST",
            "ssh://admin:hunter2@build-host",
            "docker ps",
            "Refused by the Docker AI agent: DOCKER_HOST=\"ssh://build-host\" is not an engine address this agent can use: it reaches the Docker engine through its socket (unix:///path/to/socket) or plain tcp://HOST:PORT (no ssh://, no TLS client certificates). Set DOCKER_HOST on the AI agent to one of those, or leave it unset to use unix:///var/run/docker.sock.",
        ),
        (
            DOCKER,
            "DOCKER_HOST",
            "tcp://admin:hun@ter2@build-host:2376",
            "docker restart web-1",
            "DOCKER_HOST=\"tcp://build-host:2376\" is not an engine address this agent can use",
        ),
        (
            PODMAN,
            "CONTAINER_HOST",
            "ssh://core:hunter2@podman-host/run/podman.sock",
            "docker ps",
            "Refused by the Podman AI agent: CONTAINER_HOST=\"ssh://podman-host/run/podman.sock\" is not an engine address this agent can use: it reaches the Podman engine through its socket",
        ),
    ] {
        let config = agent(resource_type, &[]);
        let guarded = engine.guard(&config, command)?;
        let executor = engine.executor(resource_type, &EnvSource::from_pairs([(name, address)]));
        let result = carry_out(&executor, &config, &guarded).await;
        let reason = result.error.unwrap_or_default();
        assert!(reason.contains(expected), "{address}: {reason}");
        assert!(!reason.contains("hunter2") && !reason.contains("ter2"), "{reason}");
        assert_eq!((result.success, result.exit_code), (false, -1));
    }
    assert!(engine.calls().is_empty(), "nothing ran");
    Ok(())
}

#[test]
fn the_engine_is_reached_through_a_socket_or_plain_tcp() {
    let resolve = |resource_type, name: &str, value: &str| {
        resolve_engine_address(&EnvSource::from_pairs([(name, value)]), resource_type)
    };
    let usable = |host: &str| EngineAddress {
        host: host.to_string(),
        problem: None,
    };
    for (resource_type, name, value, host) in [
        (DOCKER, "DOCKER_HOST", "", "unix:///var/run/docker.sock"),
        (SWARM, "DOCKER_HOST", "  ", "unix:///var/run/docker.sock"),
        (PODMAN, "DOCKER_HOST", "", "unix:///run/podman/podman.sock"),
        // Podman's own settings say nothing to a Docker agent.
        (
            DOCKER,
            "PODMAN_HOST",
            "tcp://10.0.0.5:2375",
            "unix:///var/run/docker.sock",
        ),
        (
            PODMAN,
            "PODMAN_HOST",
            "tcp://10.0.0.5:2375",
            "tcp://10.0.0.5:2375",
        ),
    ] {
        assert_eq!(resolve(resource_type, name, value), usable(host));
    }
    for good in [
        "unix:///var/run/docker.sock",
        "unix:///run/user/1000/podman/podman.sock",
        "tcp://10.0.0.5:2375",
        "tcp://docker.internal",
        "tcp://[fd00::5]:2375",
    ] {
        assert_eq!(resolve(DOCKER, "DOCKER_HOST", good), usable(good));
    }
    for bad in [
        "ssh://ops@build-host",
        "unix://relative.sock",
        "unix:///",
        "unix:///var/run/docker sock",
        "tcp://user:pw@10.0.0.5:2375",
        "tcp://10.0.0.5:2375/v1.41",
        "tcp://10.0.0.5:2375?x=1",
        "tcp://10.0.0.5:2375#x",
        "tcp://10.0.0.5:99999",
        "tcp://",
        "http://10.0.0.5:2375",
        "npipe:////./pipe/docker_engine",
        "fd://",
        "/var/run/docker.sock",
    ] {
        let problem = resolve(DOCKER, "DOCKER_HOST", bad)
            .problem
            .unwrap_or_default();
        assert!(
            problem.starts_with("DOCKER_HOST=\"")
                && problem.contains("\" is not an engine address this agent can use"),
            "{bad}: {problem}"
        );
    }
    for (host, shown) in [
        ("tcp://admin:hunter2@10.0.0.5:2375", "tcp://10.0.0.5:2375"),
        ("tcp://admin:hun/ter2@10.0.0.5:2375", "tcp://10.0.0.5:2375"),
        ("admin:hunter2@10.0.0.5:2375", "10.0.0.5:2375"),
        ("ssh://ops@host", "ssh://host"),
        (
            " unix:///var/run/docker.sock ",
            "unix:///var/run/docker.sock",
        ),
        (
            "unix:///run/engine@blue.sock",
            "unix:///run/engine@blue.sock",
        ),
    ] {
        assert_eq!(describe_engine_host(host), shown);
    }
}

#[tokio::test]
async fn a_look_up_asks_the_engine_of_the_change_with_nothing_of_the_agents_environment(
) -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let config = agent(DOCKER, &[]);
    // Refused after the look-up, so what the CLI last saw is the look-up's.
    let guarded = engine.guard(&config, "docker restart 9f8e")?;
    let env = EnvSource::from_pairs([
        ("DOCKER_HOST", "tcp://10.0.0.5:2375"),
        ("DOCKER_API_VERSION", "1.44"),
        ("DOCKER_CONTEXT", "elsewhere"),
        ("ONEUPTIME_INGESTION_KEY", "secret-key"),
    ]);
    let result = carry_out(&engine.executor(DOCKER, &env), &config, &guarded).await;
    assert!(!result.success, "{result:?}");
    let seen = fs::read_to_string(engine.dir.path().join("env"))?;
    let mut names: Vec<&str> = seen
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name))
        .filter(|name| !matches!(*name, "PWD" | "OLDPWD" | "SHLVL" | "_"))
        .collect();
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
        ],
        "{seen}"
    );
    assert!(seen.contains("DOCKER_HOST=tcp://10.0.0.5:2375\n"), "{seen}");
    Ok(())
}

// ---- What the engine answers, read ------------------------------------------------------------

#[test]
fn an_inspect_answer_is_one_object_for_each_target() -> TestResult {
    let words = |line: &str| -> Vec<String> { line.split(' ').map(str::to_string).collect() };
    for (args, kind) in [
        ("restart web-1", TargetKind::Container),
        ("container update -m 1g web-1", TargetKind::Container),
        ("service scale api=3", TargetKind::Service),
        ("node update --availability drain n1", TargetKind::Node),
    ] {
        assert_eq!(TargetKind::of_command(&words(args)), kind, "{args}");
    }
    let edge = parse_target_inspect(
        TargetKind::Node,
        &words("n1"),
        r#"[{"ID": "n1x", "Spec": {"Name": "edge"}, "Description": {"Hostname": "m-1"}}]"#,
    )
    .ok_or("a node")?;
    assert_eq!(edge[0].names, ["edge", "m-1"]);
    assert_eq!(edge[0].describe(), "the node edge / m-1 (n1x)");
    let unnamed = parse_target_inspect(
        TargetKind::Container,
        &words("9f8e"),
        r#"[{"Id": "9f8e7d6c5b4a3210"}]"#,
    )
    .ok_or("a container")?;
    assert_eq!(unnamed[0].describe(), "the container 9f8e7d6c5b4a");
    for text in [
        "",
        "{}",
        r#"[{"ID": "s1", "Spec": {"Name": "api"}}]"#,
        r#"[{"Spec": {"Name": "api"}}, {"ID": "s2"}]"#,
        r#"["s1", "s2"]"#,
    ] {
        assert_eq!(
            parse_target_inspect(TargetKind::Service, &words("api web"), text),
            None,
            "{text}"
        );
    }
    let facts = |name: Option<&str>, service: Option<&str>, stack: Option<&str>| {
        Some(OwnContainerFacts {
            name: name.map(str::to_string),
            swarm_service: service.map(str::to_string),
            stack: stack.map(str::to_string),
        })
    };
    let own = container(
        OWN_ID,
        "oneuptime-docker-ai-agent",
        json!({"com.docker.swarm.service.name": "ops_ai", "com.docker.stack.namespace": "ops"}),
    );
    for (text, expected) in [
        (
            json!([own]).to_string(),
            facts(
                Some("oneuptime-docker-ai-agent"),
                Some("ops_ai"),
                Some("ops"),
            ),
        ),
        ("[{}]".to_string(), facts(None, None, None)),
        ("[]".to_string(), None),
        ("nope".to_string(), None),
    ] {
        assert_eq!(parse_own_container_inspect(&text), expected, "{text}");
    }
    Ok(())
}

// ---- What OneUptime is told -------------------------------------------------------------------

#[tokio::test]
async fn a_refused_change_is_reported_as_a_command_that_never_ran() -> TestResult {
    let engine = Engine::new(&host_containers())?;
    let results: Arc<Mutex<Vec<Value>>> = Arc::default();
    let kept = Arc::clone(&results);
    let app = Router::new()
        .route(
            "/resource-ai-agent-ingest/job/{id}/heartbeat",
            post(|| async { Json(json!({"stop": false})) }),
        )
        .route(
            "/resource-ai-agent-ingest/job/{id}/result",
            post(move |Json(body): Json<Value>| async move {
                kept.lock().push(body);
                Json(json!({"accepted": true}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    let http = crate::framework::build_http_client(None, Duration::from_secs(5), true)?;
    let client = ResourceAiIngestClient::new(&format!("http://{address}"), "k", http);
    let config = agent(DOCKER, &[]);
    let docker = engine.binary().display().to_string();
    for command in ["docker restart 9f8e", "docker restart web-1"] {
        handle_resource_command_job_with_env(
            &config,
            &EnvSource::new(),
            &client,
            &job(&config, command)?,
            ResourceCommandJobOptions {
                program_override: Some(&docker),
                ..ResourceCommandJobOptions::default()
            },
        )
        .await?;
    }
    let results = results.lock();
    let [refused, restarted] = results.as_slice() else {
        return Err(format!("two results: {results:?}").into());
    };
    assert_eq!(refused["success"], json!(false));
    assert_eq!(refused["exitCode"], Value::Null);
    assert_eq!(refused["output"], json!(""));
    let reason = refused["errorMessage"].as_str().unwrap_or_default();
    assert!(
        reason.starts_with("Refused by the Docker AI agent: docker resolves 9f8e to the container oneuptime-docker-agent"),
        "{reason}"
    );
    assert_eq!(restarted["success"], json!(true));
    assert_eq!(restarted["exitCode"], json!(0));
    Ok(())
}
