//! The docker-swarm command policy (Node's `DockerSwarmCommandPolicy.ts`): tiers the docker CLI
//! on a swarm manager (nodes, services, tasks, stacks) for Docker Swarm clusters. The CLI's
//! grammar lives in [`crate::docker`], shared with the docker-engine policy.
//!
//! - Read: node ls / ps / inspect, service ls / ps / inspect, bounded service logs, stack ls / ps
//!   / services, and every read the docker-engine policy allows.
//! - SafeWrite, exactly ONE named service: `service update --force`, `service rollback` and
//!   `service scale SERVICE=N` with N >= 1.
//! - RiskyWrite: scaling to 0 or several services; `service update` of the image, replicas, CPU
//!   or memory, or the update settings; `node update --availability active`. Drain and pause of a
//!   node always ask a human.
//! - Denied: service create / rm, stacks' deploy / rm / config, secrets, configs, node rm /
//!   promote / demote / labels / role, every other `service update` flag, and every engine-level
//!   change: one container on this manager is not a Swarm fix.

use crate::core::ResourceCommandPolicyResult;
use crate::docker::{
    denied_judgement, docker_engine_read_command, docker_log_flags, docker_no_argument_read_spec,
    evaluate_docker_argv, find_bad_docker_filter, find_bad_docker_format, find_bad_docker_name,
    find_unbounded_log_problem, is_docker_cpu_count, is_docker_image_reference,
    is_docker_memory_size, is_docker_object_name, is_go_duration, parse_docker_count,
    read_judgement, write_judgement, DockerCommandSpec, DockerFlagKind, DockerFlagSpec,
    DockerJudgement, DockerProfile, DOCKER_ENGINE_WRITE_PATHS, FILTER_FLAG, FORMAT_FLAG,
    FORMAT_FLAG_WITH_SHORTHAND, NO_TRUNC_FLAG, QUIET_FLAG,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;

/// The largest replica count a scale or --replicas may name.
pub const DOCKER_SWARM_MAX_REPLICAS: u64 = 999_999;

const NO_RESOLVE_FLAG: DockerFlagSpec = DockerFlagSpec::switch("no-resolve", None);

const DETACH_FLAG: DockerFlagSpec = DockerFlagSpec::switch("detach", Some('d'));

const PRETTY_FLAG: DockerFlagSpec = DockerFlagSpec::switch("pretty", None);

/// A read that lists the tasks or objects of the positionals it names (`namedReadSpec`).
fn named_read_spec(
    verb: &'static str,
    kind: &'static str,
    min: usize,
    max: usize,
    flags: Vec<DockerFlagSpec>,
    formats: &'static [&'static str],
    reason: &'static str,
) -> DockerCommandSpec {
    DockerCommandSpec::new(verb, flags, move |parsed, _| {
        let count = parsed.positionals.len();
        if count < min || count > max {
            let wanted = if min == max {
                format!("exactly {min} {kind}")
            } else {
                format!("at least {min} {kind}")
            };
            return denied_judgement(format!("it takes {wanted} (got {count})"));
        }
        match find_bad_docker_name(&parsed.positionals, kind, is_docker_object_name)
            .or_else(|| find_bad_docker_filter(parsed))
            .or_else(|| find_bad_docker_format(parsed, formats))
        {
            Some(problem) => denied_judgement(problem),
            None => read_judgement(reason),
        }
    })
}

fn task_list_flags() -> Vec<DockerFlagSpec> {
    vec![
        FILTER_FLAG,
        FORMAT_FLAG,
        NO_RESOLVE_FLAG,
        NO_TRUNC_FLAG,
        QUIET_FLAG,
    ]
}

const MANY: usize = usize::MAX;

fn service_logs_spec() -> DockerCommandSpec {
    let mut flags = docker_log_flags();
    flags.extend([
        NO_RESOLVE_FLAG,
        DockerFlagSpec::switch("no-task-ids", None),
        NO_TRUNC_FLAG,
        DockerFlagSpec::switch("raw", None),
    ]);
    DockerCommandSpec::new("service logs", flags, |parsed, command| {
        if parsed.positionals.len() != 1 {
            return denied_judgement(format!(
                "it reads exactly one service's (or task's) log (got {} names)",
                parsed.positionals.len()
            ));
        }
        match find_bad_docker_name(
            &parsed.positionals,
            "service or task",
            is_docker_object_name,
        )
        .or_else(|| find_unbounded_log_problem(parsed, command))
        {
            Some(problem) => denied_judgement(problem),
            None => read_judgement(
                "reads a bounded slice of one service's log across its tasks; it changes nothing",
            ),
        }
    })
}

/// The swarm's own read commands, by canonical path.
fn docker_swarm_read_command(path: &str) -> Option<DockerCommandSpec> {
    Some(match path {
        "node ls" => docker_no_argument_read_spec(
            "node ls",
            "lists the swarm's nodes; it changes nothing",
            vec![FILTER_FLAG, FORMAT_FLAG, QUIET_FLAG],
            &["json", "table"],
        ),
        "node ps" => named_read_spec(
            "node ps",
            "node",
            0,
            MANY,
            task_list_flags(),
            &["json", "table"],
            "lists the tasks running on nodes; it changes nothing",
        ),
        "node inspect" => named_read_spec(
            "node inspect",
            "node",
            1,
            MANY,
            vec![FORMAT_FLAG_WITH_SHORTHAND, PRETTY_FLAG],
            &["json"],
            "shows each node's configuration and state; it changes nothing",
        ),
        "service ls" => docker_no_argument_read_spec(
            "service ls",
            "lists the swarm's services; it changes nothing",
            vec![FILTER_FLAG, FORMAT_FLAG, QUIET_FLAG],
            &["json", "table"],
        ),
        "service ps" => named_read_spec(
            "service ps",
            "service",
            1,
            MANY,
            task_list_flags(),
            &["json", "table"],
            "lists the tasks of services; it changes nothing",
        ),
        "service inspect" => named_read_spec(
            "service inspect",
            "service",
            1,
            MANY,
            vec![FORMAT_FLAG_WITH_SHORTHAND, PRETTY_FLAG],
            &["json"],
            "shows each service's spec and state (environment values are redacted); it changes nothing",
        ),
        "service logs" => service_logs_spec(),
        "stack ls" => docker_no_argument_read_spec(
            "stack ls",
            "lists the swarm's stacks; it changes nothing",
            vec![FORMAT_FLAG],
            &["json", "table"],
        ),
        "stack ps" => named_read_spec(
            "stack ps",
            "stack",
            1,
            1,
            task_list_flags(),
            &["json", "table"],
            "lists the tasks of one stack; it changes nothing",
        ),
        "stack services" => named_read_spec(
            "stack services",
            "stack",
            1,
            1,
            vec![FILTER_FLAG, FORMAT_FLAG, QUIET_FLAG],
            &["json", "table"],
            "lists the services of one stack; it changes nothing",
        ),
        _ => return None,
    })
}

/// The `service update` flags that change the service in a way a human should approve.
struct RiskyUpdateFlag {
    name: &'static str,
    is_valid: fn(&str) -> bool,
    expected: &'static str,
}

const SERVICE_UPDATE_RISKY_FLAGS: &[RiskyUpdateFlag] = &[
    RiskyUpdateFlag {
        name: "image",
        is_valid: is_docker_image_reference,
        expected: "an image reference such as nginx:1.27",
    },
    RiskyUpdateFlag {
        name: "replicas",
        is_valid: |value| parse_docker_count(value, DOCKER_SWARM_MAX_REPLICAS).is_some(),
        expected: "a replica count",
    },
    RiskyUpdateFlag {
        name: "limit-cpu",
        is_valid: is_docker_cpu_count,
        expected: "a number of CPUs such as 0.5 or 2",
    },
    RiskyUpdateFlag {
        name: "limit-memory",
        is_valid: is_docker_memory_size,
        expected: "a memory size such as 512M or 1G",
    },
    RiskyUpdateFlag {
        name: "reserve-cpu",
        is_valid: is_docker_cpu_count,
        expected: "a number of CPUs such as 0.25",
    },
    RiskyUpdateFlag {
        name: "reserve-memory",
        is_valid: is_docker_memory_size,
        expected: "a memory size such as 256M",
    },
    RiskyUpdateFlag {
        name: "update-parallelism",
        is_valid: |value| parse_docker_count(value, 1000).is_some(),
        expected: "a number of tasks updated at once (0 means all)",
    },
    RiskyUpdateFlag {
        name: "update-delay",
        is_valid: is_go_duration,
        expected: "a duration such as 10s or 1m",
    },
    RiskyUpdateFlag {
        name: "update-failure-action",
        is_valid: |value| matches!(value, "pause" | "continue" | "rollback"),
        expected: "pause, continue or rollback",
    },
];

const SERVICE_UPDATE_REFUSAL: &str = "is never allowed: it changes what the service runs, as whom, or what it can reach (mounts, secrets, configs, capabilities, environment, user, networks, ports, entrypoint, arguments, hostname, credentials, registry auth); leave that change to a human";

/// `service update` flags refused by name, so the model hears why.
const SERVICE_UPDATE_REFUSED_FLAGS: &[(&str, Option<char>, DockerFlagKind)] = &[
    ("mount-add", None, DockerFlagKind::Value),
    ("mount-rm", None, DockerFlagKind::Value),
    ("secret-add", None, DockerFlagKind::Value),
    ("secret-rm", None, DockerFlagKind::Value),
    ("config-add", None, DockerFlagKind::Value),
    ("config-rm", None, DockerFlagKind::Value),
    ("cap-add", None, DockerFlagKind::Value),
    ("cap-drop", None, DockerFlagKind::Value),
    ("env-add", None, DockerFlagKind::Value),
    ("env-rm", None, DockerFlagKind::Value),
    ("user", Some('u'), DockerFlagKind::Value),
    ("group-add", None, DockerFlagKind::Value),
    ("group-rm", None, DockerFlagKind::Value),
    ("network-add", None, DockerFlagKind::Value),
    ("network-rm", None, DockerFlagKind::Value),
    ("publish-add", None, DockerFlagKind::Value),
    ("publish-rm", None, DockerFlagKind::Value),
    ("entrypoint", None, DockerFlagKind::Value),
    ("args", None, DockerFlagKind::Value),
    ("hostname", None, DockerFlagKind::Value),
    ("credential-spec", None, DockerFlagKind::Value),
    ("with-registry-auth", None, DockerFlagKind::Bool),
    ("sysctl-add", None, DockerFlagKind::Value),
    ("sysctl-rm", None, DockerFlagKind::Value),
    ("host-add", None, DockerFlagKind::Value),
    ("host-rm", None, DockerFlagKind::Value),
    ("workdir", Some('w'), DockerFlagKind::Value),
    ("init", None, DockerFlagKind::Bool),
    ("read-only", None, DockerFlagKind::Bool),
    ("isolation", None, DockerFlagKind::Value),
];

fn service_update_spec() -> DockerCommandSpec {
    let mut flags = vec![DockerFlagSpec::switch("force", None), DETACH_FLAG];
    flags.extend(
        SERVICE_UPDATE_RISKY_FLAGS
            .iter()
            .map(|risky| DockerFlagSpec::value(risky.name, None)),
    );
    flags.extend(
        SERVICE_UPDATE_REFUSED_FLAGS
            .iter()
            .map(|(name, shorthand, kind)| {
                let flag = match kind {
                    DockerFlagKind::Bool => DockerFlagSpec::switch(name, *shorthand),
                    DockerFlagKind::Value => DockerFlagSpec::value(name, *shorthand),
                };
                flag.refused(SERVICE_UPDATE_REFUSAL)
            }),
    );
    DockerCommandSpec::new("service update", flags, |parsed, _| {
        if parsed.positionals.len() != 1 {
            return denied_judgement(format!(
                "it updates exactly one service (got {} names); write docker service update --force NAME",
                parsed.positionals.len()
            ));
        }
        if let Some(problem) =
            find_bad_docker_name(&parsed.positionals, "service", is_docker_object_name)
        {
            return denied_judgement(problem);
        }
        let mut changed: Vec<String> = Vec::new();
        for risky in SERVICE_UPDATE_RISKY_FLAGS {
            let Some(value) = parsed.value(risky.name) else {
                continue;
            };
            if !(risky.is_valid)(value) {
                return denied_judgement(format!(
                    "--{} takes {}, not \"{value}\"",
                    risky.name, risky.expected
                ));
            }
            changed.push(format!("--{}", risky.name));
        }
        if !changed.is_empty() {
            return write_judgement(
                ResourceCommandTier::RiskyWrite,
                format!(
                    "changes a service's {}: a rolling update of every one of its tasks",
                    changed.join(", ")
                ),
                parsed.positionals.clone(),
            );
        }
        if parsed.switch_on("force") {
            return write_judgement(
                ResourceCommandTier::SafeWrite,
                "restarts one service's tasks, one by one, with the spec it already has (a rolling restart)",
                parsed.positionals.clone(),
            );
        }
        denied_judgement(format!(
            "it changes nothing as written: add --force to restart the service's tasks, or one of {}",
            SERVICE_UPDATE_RISKY_FLAGS
                .iter()
                .map(|risky| format!("--{}", risky.name))
                .collect::<Vec<_>>()
                .join(", ")
        ))
    })
}

fn service_rollback_spec() -> DockerCommandSpec {
    DockerCommandSpec::new("service rollback", vec![DETACH_FLAG], |parsed, _| {
        if parsed.positionals.len() != 1 {
            return denied_judgement(format!(
                "it rolls back exactly one service (got {} names)",
                parsed.positionals.len()
            ));
        }
        match find_bad_docker_name(&parsed.positionals, "service", is_docker_object_name) {
            Some(problem) => denied_judgement(problem),
            None => write_judgement(
                ResourceCommandTier::SafeWrite,
                "rolls one service back to the spec it had before its last update",
                parsed.positionals.clone(),
            ),
        }
    })
}

/// SERVICE=REPLICAS, as `docker service scale` reads each argument (`SCALE_PAIR_REGEX`).
fn read_scale_pair(pair: &str) -> Option<(&str, u64)> {
    let (service, count) = pair.split_once('=')?;
    let count_ok = (1..=9).contains(&count.len()) && count.bytes().all(|b| b.is_ascii_digit());
    if !is_docker_object_name(service) || !count_ok {
        return None;
    }
    Some((
        service,
        parse_docker_count(count, DOCKER_SWARM_MAX_REPLICAS)?,
    ))
}

fn service_scale_spec() -> DockerCommandSpec {
    DockerCommandSpec::new("service scale", vec![DETACH_FLAG], |parsed, _| {
        if parsed.positionals.is_empty() {
            return denied_judgement("it needs SERVICE=REPLICAS (e.g. web=3)");
        }
        let mut services: Vec<String> = Vec::new();
        let mut scales_to_zero = false;
        for pair in &parsed.positionals {
            let Some((service, count)) = read_scale_pair(pair) else {
                return denied_judgement(format!("\"{pair}\" is not SERVICE=REPLICAS with a replica count up to {DOCKER_SWARM_MAX_REPLICAS} (e.g. web=3)"));
            };
            services.push(service.to_string());
            if count == 0 {
                scales_to_zero = true;
            }
        }
        if scales_to_zero {
            return write_judgement(
                ResourceCommandTier::RiskyWrite,
                "scaling a service to zero replicas stops it: an outage, not a reversible nudge",
                services,
            );
        }
        if services.len() > 1 {
            return write_judgement(
                ResourceCommandTier::RiskyWrite,
                "scales several services at once (a scale is a safe change for exactly one service)",
                services,
            );
        }
        write_judgement(
            ResourceCommandTier::SafeWrite,
            "scales one service to a non-zero replica count, which a second scale reverses",
            services,
        )
    })
}

fn node_update_spec() -> DockerCommandSpec {
    const LABELS: &str = "is never allowed: node labels steer where every service is placed; leave that change to a human";
    DockerCommandSpec::new(
        "node update",
        vec![
            DockerFlagSpec::value("availability", None),
            DockerFlagSpec::value("label-add", None).refused(LABELS),
            DockerFlagSpec::value("label-rm", None).refused(LABELS),
            DockerFlagSpec::value("role", None).refused("is never allowed: promoting or demoting a node changes the swarm's managers (its Raft quorum)"),
        ],
        |parsed, _| {
            if parsed.positionals.len() != 1 {
                return denied_judgement(format!(
                    "it updates exactly one node (got {} names)",
                    parsed.positionals.len()
                ));
            }
            if let Some(problem) =
                find_bad_docker_name(&parsed.positionals, "node", is_docker_object_name)
            {
                return denied_judgement(problem);
            }
            match parsed.value("availability") {
                Some("active") => write_judgement(
                    ResourceCommandTier::RiskyWrite,
                    "makes a node schedulable again (availability active)",
                    parsed.positionals.clone(),
                ),
                Some(availability @ ("drain" | "pause")) => DockerJudgement {
                    tier: ResourceCommandTier::RiskyWrite,
                    reason: if availability == "drain" {
                        "drains a node: every task on it, in every stack, is moved to other nodes"
                    } else {
                        "pauses a node: the swarm schedules no new task on it"
                    }
                    .to_string(),
                    targets: parsed.positionals.clone(),
                    requires_human: true,
                },
                None => denied_judgement("it needs --availability active|pause|drain, the only node change OneUptime AI may make"),
                Some(other) => denied_judgement(format!("--availability takes active, pause or drain, not \"{other}\"")),
            }
        },
    )
}

/// The swarm's write commands, by canonical path.
fn docker_swarm_write_command(path: &str) -> Option<DockerCommandSpec> {
    Some(match path {
        "service update" => service_update_spec(),
        "service rollback" => service_rollback_spec(),
        "service scale" => service_scale_spec(),
        "node update" => node_update_spec(),
        _ => return None,
    })
}

const ENGINE_WRITE_REFUSAL: &str = "changes one container on this manager node, which is not a Swarm fix: a service's containers are its tasks, spread over the nodes and replaced by the swarm. Use docker service update --force SERVICE (a rolling restart), docker service scale SERVICE=N or docker service rollback SERVICE instead";

fn swarm_command(path: &str) -> Option<DockerCommandSpec> {
    docker_swarm_read_command(path)
        .or_else(|| docker_engine_read_command(path))
        .or_else(|| docker_swarm_write_command(path))
}

fn swarm_refusal(path: &str) -> Option<&'static str> {
    DOCKER_ENGINE_WRITE_PATHS
        .contains(&path)
        .then_some(ENGINE_WRITE_REFUSAL)
}

pub(crate) const DOCKER_SWARM_PROFILE: DockerProfile = DockerProfile {
    name: "docker-swarm",
    resource_description: "a Docker Swarm cluster",
    command: swarm_command,
    refusal: swarm_refusal,
    allowed_summary: "Allowed for a Docker Swarm cluster \u{2014} reads: docker node ls, docker node ps [NODE], docker node inspect NODE, docker service ls, docker service ps SERVICE, docker service inspect SERVICE, docker service logs --tail 200 SERVICE, docker stack ls, docker stack ps STACK, docker stack services STACK, and this manager's engine reads (docker ps, docker container inspect NAME, docker logs --tail 200 NAME, docker info, docker version, docker network ls, ...); changes: docker service update --force SERVICE, docker service rollback SERVICE, docker service scale SERVICE=N, docker service update --image|--replicas|--limit-cpu|--limit-memory|--reserve-cpu|--reserve-memory|--update-parallelism|--update-delay|--update-failure-action VALUE SERVICE, docker node update --availability active|pause|drain NODE",
};

/// The docker-swarm policy (`DockerSwarmCommandPolicy`).
#[derive(Debug, Clone, Copy)]
pub struct DockerSwarmCommandPolicy;

/// The one docker-swarm policy Docker Swarm clusters are routed to.
pub static DOCKER_SWARM_COMMAND_POLICY: DockerSwarmCommandPolicy = DockerSwarmCommandPolicy;

impl ResourceToolPolicy for DockerSwarmCommandPolicy {
    fn name(&self) -> &'static str {
        "docker-swarm"
    }

    fn programs(&self) -> &'static [&'static str] {
        &["docker"]
    }

    fn read_command_guide(&self) -> String {
        [
            "- `docker node ls`, `docker node ps [NODE...]`, `docker node inspect NODE --pretty` \u{2014} nodes, their state and their tasks",
            "- `docker service ls`, `docker service ps SERVICE` (`--no-trunc` shows full errors; `--filter KEY=VALUE`, `-q`), `docker service inspect SERVICE --pretty` \u{2014} environment values come back redacted",
            "- `docker service logs --tail 200 SERVICE` \u{2014} `--tail N` (N up to 2000) or `--since 30m` is required (without `--tail`, `--since` must be a duration of at most 24h); `-t`, `--no-trunc`, `--raw`, `--no-task-ids` are fine; never `-f`/`--follow`",
            "- `docker stack ls`, `docker stack ps STACK`, `docker stack services STACK`",
            "- This manager's engine: `docker ps -a`, `docker container inspect NAME`, `docker logs --tail 200 NAME`, `docker stats --no-stream`, `docker events --since 30m --until 0s`, `docker info`, `docker version`, `docker network ls`, `docker network inspect NAME`, ...",
            "- `--format json` (or `table` for lists) only, never a Go template; one command per call, no pipes, no global flags (`-H`, `--context`, ...)",
        ]
        .join("\n")
    }

    fn write_command_guide(&self) -> String {
        [
            "- Safe (one service; runs unattended in Automatic mode): `docker service update --force SERVICE` (rolling restart; `-d` ok), `docker service rollback SERVICE`, `docker service scale SERVICE=N` (N of 1 or more)",
            "- Risky (needs approval unless allowlisted or approvals are bypassed): `docker service scale SERVICE=0` or several services, `docker service update` with `--image IMAGE`, `--replicas N`, `--limit-cpu`, `--limit-memory`, `--reserve-cpu`, `--reserve-memory`, `--update-parallelism`, `--update-delay` or `--update-failure-action`, and `docker node update --availability active NODE`",
            "- Always asks a human: `docker node update --availability drain|pause NODE`",
            "- Never: service create/rm, stack deploy/rm, secrets, configs, node rm/promote/demote/labels/role, swarm commands, other service update flags (env, mounts, secrets, networks, ports, user, ...), and container-level changes (docker restart/stop/kill/update of one container is not a Swarm fix)",
        ]
        .join("\n")
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_docker_argv(&DOCKER_SWARM_PROFILE, argv)
    }
}
