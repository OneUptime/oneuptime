//! The docker-engine command policy (Node's `DockerEngineCommandPolicy.ts`): tiers the docker CLI
//! against a Docker or Podman engine for Docker and Podman hosts. The CLI's grammar lives in
//! [`crate::docker`], shared with the docker-swarm policy.
//!
//! - Read: docker ps, inspect with an explicit --type (and container / image / network / volume
//!   inspect), bounded logs, stats --no-stream, top, bounded events, info, version, system df,
//!   images, network ls, volume ls, port and diff. `--format` is json (or table for lists).
//! - SafeWrite, exactly ONE named container: restart (optionally -t N), start and unpause.
//! - RiskyWrite: stop, kill (-s one of seven signals), pause, update of the memory, CPU, restart
//!   policy and pids limits, and a SafeWrite verb that names more than one container.
//! - Denied: everything else, and ANY flag before the command (docker's global flags).
//!
//! Targets are the container names or ids exactly as written.

use crate::core::ResourceCommandPolicyResult;
use crate::docker::{
    denied_judgement, docker_engine_read_command, evaluate_docker_argv, find_bad_docker_name,
    is_docker_cpu_count, is_docker_memory_size, is_docker_object_name, parse_docker_count,
    write_judgement, DockerCommandSpec, DockerFlagKind, DockerFlagSpec, DockerJudgement,
    DockerParsedArgs, DockerProfile, DOCKER_SWARM_GROUPS,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;

/// The longest wait, in seconds, -t may give a container before it is killed.
pub const DOCKER_MAX_STOP_TIMEOUT_SECONDS: u64 = 600;

/// The signals `docker kill -s` may send, without the SIG prefix.
pub const DOCKER_KILL_SIGNALS: &[&str] = &["TERM", "INT", "HUP", "QUIT", "USR1", "USR2", "KILL"];

/// -t/--timeout (and its deprecated spelling --time) for restart and stop.
const TIMEOUT_FLAG: DockerFlagSpec = DockerFlagSpec {
    name: "timeout",
    shorthand: Some('t'),
    kind: DockerFlagKind::Value,
    aliases: &["time"],
    repeatable: false,
    refusal: None,
};

const STOP_SIGNAL_REFUSED_FLAG: DockerFlagSpec = DockerFlagSpec::value("signal", Some('s')).refused(
    "is not allowed here: the container's own stop signal is what a clean stop sends (to send a particular signal, use docker kill -s SIGNAL NAME)",
);

/// Why -t/--timeout is unusable, or `None`.
fn find_bad_timeout(parsed: &DockerParsedArgs) -> Option<String> {
    parsed
        .value("timeout")
        .filter(|timeout| parse_docker_count(timeout, DOCKER_MAX_STOP_TIMEOUT_SECONDS).is_none())
        .map(|timeout| {
            format!("-t/--timeout takes a number of seconds from 0 to {DOCKER_MAX_STOP_TIMEOUT_SECONDS}, not \"{timeout}\"")
        })
}

/// A write to the containers a command names. `one_tier` is its tier for exactly one container;
/// more than one is always RiskyWrite.
fn judge_container_write(
    parsed: &DockerParsedArgs,
    flag_problem: Option<String>,
    one_tier: ResourceCommandTier,
    one_reason: String,
    many_reason: String,
) -> DockerJudgement {
    let names = &parsed.positionals;
    if let Some(problem) = flag_problem {
        return denied_judgement(problem);
    }
    if names.is_empty() {
        return denied_judgement("it needs the container to change (a name or id)");
    }
    if let Some(problem) = find_bad_docker_name(names, "container", is_docker_object_name) {
        return denied_judgement(problem);
    }
    if names.len() == 1 {
        return write_judgement(one_tier, one_reason, names.clone());
    }
    write_judgement(ResourceCommandTier::RiskyWrite, many_reason, names.clone())
}

fn restart_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        vec![TIMEOUT_FLAG, STOP_SIGNAL_REFUSED_FLAG],
        |parsed, _| {
            judge_container_write(
            parsed,
            find_bad_timeout(parsed),
            ResourceCommandTier::SafeWrite,
            "restarts one container, which comes back with the image and configuration it already had".to_string(),
            "restarts several containers at once (a restart is a safe change for exactly one container)".to_string(),
        )
        },
    )
}

fn start_spec(verb: &'static str) -> DockerCommandSpec {
    const INTERACTIVE: &str =
        "is not allowed: OneUptime AI never attaches to a container's output or input";
    const CHECKPOINT: &str = "is not allowed: it restores a container from a checkpoint";
    DockerCommandSpec::new(
        verb,
        vec![
            DockerFlagSpec::switch("attach", Some('a')).refused(INTERACTIVE),
            DockerFlagSpec::switch("interactive", Some('i')).refused(INTERACTIVE),
            DockerFlagSpec::value("detach-keys", None).refused(INTERACTIVE),
            DockerFlagSpec::value("checkpoint", None).refused(CHECKPOINT),
            DockerFlagSpec::value("checkpoint-dir", None).refused(CHECKPOINT),
        ],
        |parsed, _| {
            judge_container_write(
                parsed,
                None,
                ResourceCommandTier::SafeWrite,
                "starts one stopped container with the image and configuration it already had".to_string(),
                "starts several containers at once (a start is a safe change for exactly one container)".to_string(),
            )
        },
    )
}

fn unpause_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(verb, Vec::new(), |parsed, _| {
        judge_container_write(
            parsed,
            None,
            ResourceCommandTier::SafeWrite,
            "resumes one paused container".to_string(),
            "resumes several containers at once (an unpause is a safe change for exactly one container)".to_string(),
        )
    })
}

fn stop_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        vec![TIMEOUT_FLAG, STOP_SIGNAL_REFUSED_FLAG],
        |parsed, _| {
            judge_container_write(
            parsed,
            find_bad_timeout(parsed),
            ResourceCommandTier::RiskyWrite,
            "stops a container: whatever it serves is down until something starts it again".to_string(),
            "stops several containers: whatever they serve is down until something starts them again".to_string(),
        )
        },
    )
}

/// The signal `docker kill -s` names, without SIG, or `None` when it is not allowed: as the
/// engine reads it, case-insensitive, with one optional SIG prefix.
pub fn normalize_docker_kill_signal(value: &str) -> Option<&'static str> {
    let upper = value.to_uppercase();
    let bare = upper.strip_prefix("SIG").unwrap_or(&upper);
    DOCKER_KILL_SIGNALS
        .iter()
        .copied()
        .find(|signal| *signal == bare)
}

fn kill_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        vec![DockerFlagSpec::value("signal", Some('s'))],
        |parsed, _| {
            let written = parsed.value("signal");
            let signal = match written {
                None => Some("KILL"),
                Some(written) => normalize_docker_kill_signal(written),
            };
            let shown = signal.unwrap_or("null");
            judge_container_write(
                parsed,
                signal.is_none().then(|| {
                    format!(
                        "-s/--signal must be one of {} (with or without SIG), not \"{}\"",
                        DOCKER_KILL_SIGNALS.join(", "),
                        written.unwrap_or_default()
                    )
                }),
                ResourceCommandTier::RiskyWrite,
                format!(
                    "sends SIG{shown} to a container{}",
                    if signal == Some("KILL") {
                        ", which stops it without a clean shutdown"
                    } else {
                        ""
                    }
                ),
                format!("sends SIG{shown} to several containers"),
            )
        },
    )
}

fn pause_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(verb, Vec::new(), |parsed, _| {
        judge_container_write(
            parsed,
            None,
            ResourceCommandTier::RiskyWrite,
            "freezes every process in a container until it is unpaused: it stops serving meanwhile"
                .to_string(),
            "freezes every process in several containers until they are unpaused".to_string(),
        )
    })
}

/// The --restart policies `docker update` may set.
fn is_restart_policy(value: &str) -> bool {
    match value {
        "no" | "always" | "unless-stopped" | "on-failure" => true,
        _ => value.strip_prefix("on-failure:").is_some_and(|count| {
            (1..=4).contains(&count.len()) && count.bytes().all(|b| b.is_ascii_digit())
        }),
    }
}

/// A count, or -1 for "unlimited" (--memory-swap, --pids-limit).
fn is_count_or_unlimited(value: &str, max: u64) -> bool {
    value == "-1" || parse_docker_count(value, max).is_some()
}

/// The flags `docker update` may use, each with the check its value must pass.
struct UpdateFlagCheck {
    flag: DockerFlagSpec,
    is_valid: fn(&str) -> bool,
    expected: &'static str,
}

const UPDATE_FLAG_CHECKS: &[UpdateFlagCheck] = &[
    UpdateFlagCheck {
        flag: DockerFlagSpec::value("memory", Some('m')),
        is_valid: is_docker_memory_size,
        expected: "a memory size such as 512m or 1g",
    },
    UpdateFlagCheck {
        flag: DockerFlagSpec::value("memory-swap", None),
        is_valid: |value| value == "-1" || is_docker_memory_size(value),
        expected: "a memory size such as 1g, or -1 for unlimited swap",
    },
    UpdateFlagCheck {
        flag: DockerFlagSpec::value("memory-reservation", None),
        is_valid: is_docker_memory_size,
        expected: "a memory size such as 256m",
    },
    UpdateFlagCheck {
        flag: DockerFlagSpec::value("cpus", None),
        is_valid: is_docker_cpu_count,
        expected: "a number of CPUs such as 0.5 or 2",
    },
    UpdateFlagCheck {
        flag: DockerFlagSpec::value("cpu-shares", Some('c')),
        is_valid: |value| parse_docker_count(value, 262_144).is_some(),
        expected: "a relative CPU weight such as 512 or 1024",
    },
    UpdateFlagCheck {
        flag: DockerFlagSpec::value("restart", None),
        is_valid: is_restart_policy,
        expected: "no, on-failure[:N], always or unless-stopped",
    },
    UpdateFlagCheck {
        flag: DockerFlagSpec::value("pids-limit", None),
        is_valid: |value| is_count_or_unlimited(value, 4_194_304),
        expected: "a number of processes, or -1 for unlimited",
    },
];

fn update_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        UPDATE_FLAG_CHECKS.iter().map(|check| check.flag).collect(),
        |parsed, _| {
            let mut changed: Vec<String> = Vec::new();
            let mut flag_problem: Option<String> = None;
            for check in UPDATE_FLAG_CHECKS {
                let Some(value) = parsed.value(check.flag.name) else {
                    continue;
                };
                changed.push(format!("--{}", check.flag.name));
                if !(check.is_valid)(value) && flag_problem.is_none() {
                    flag_problem = Some(format!(
                        "--{} takes {}, not \"{value}\"",
                        check.flag.name, check.expected
                    ));
                }
            }
            if changed.is_empty() {
                return denied_judgement("it needs at least one of --memory/-m, --memory-swap, --memory-reservation, --cpus, --cpu-shares/-c, --restart or --pids-limit");
            }
            let changed = changed.join(", ");
            judge_container_write(
                parsed,
                flag_problem,
                ResourceCommandTier::RiskyWrite,
                format!("changes a running container's {changed} (applied live)"),
                format!("changes the {changed} of several running containers (applied live)"),
            )
        },
    )
}

/// The engine's write commands, by canonical path.
pub(crate) fn docker_engine_write_command(path: &str) -> Option<DockerCommandSpec> {
    Some(match path {
        "restart" => restart_spec("restart"),
        "container restart" => restart_spec("container restart"),
        "start" => start_spec("start"),
        "container start" => start_spec("container start"),
        "unpause" => unpause_spec("unpause"),
        "container unpause" => unpause_spec("container unpause"),
        "stop" => stop_spec("stop"),
        "container stop" => stop_spec("container stop"),
        "kill" => kill_spec("kill"),
        "container kill" => kill_spec("container kill"),
        "pause" => pause_spec("pause"),
        "container pause" => pause_spec("container pause"),
        "update" => update_spec("update"),
        "container update" => update_spec("container update"),
        _ => return None,
    })
}

const SWARM_ONLY_REFUSAL: &str = "is a swarm command, which only the Docker Swarm AI agent runs (for a Docker Swarm cluster resource)";

fn engine_command(path: &str) -> Option<DockerCommandSpec> {
    docker_engine_read_command(path).or_else(|| docker_engine_write_command(path))
}

fn engine_refusal(path: &str) -> Option<&'static str> {
    DOCKER_SWARM_GROUPS
        .contains(&path)
        .then_some(SWARM_ONLY_REFUSAL)
}

pub(crate) const DOCKER_ENGINE_PROFILE: DockerProfile = DockerProfile {
    name: "docker-engine",
    resource_description: "a Docker or Podman host",
    command: engine_command,
    refusal: engine_refusal,
    allowed_summary: "Allowed for a Docker or Podman host \u{2014} reads: docker ps, docker container inspect NAME, docker logs --tail 200 NAME, docker stats --no-stream, docker top NAME, docker events --since 30m --until 0s, docker info, docker version, docker system df, docker images, docker network ls, docker network inspect NAME, docker volume ls, docker volume inspect NAME, docker port NAME, docker diff NAME; changes: docker restart|start|unpause NAME, docker stop|pause NAME, docker kill -s SIGNAL NAME, docker update --memory|--memory-swap|--memory-reservation|--cpus|--cpu-shares|--restart|--pids-limit VALUE NAME",
};

/// The docker-engine policy (`DockerEngineCommandPolicy`).
#[derive(Debug, Clone, Copy)]
pub struct DockerEngineCommandPolicy;

/// The one docker-engine policy Docker and Podman hosts are routed to.
pub static DOCKER_ENGINE_COMMAND_POLICY: DockerEngineCommandPolicy = DockerEngineCommandPolicy;

impl ResourceToolPolicy for DockerEngineCommandPolicy {
    fn name(&self) -> &'static str {
        "docker-engine"
    }

    fn programs(&self) -> &'static [&'static str] {
        &["docker"]
    }

    fn read_command_guide(&self) -> String {
        [
            "- `docker ps -a` \u{2014} list containers (`-q`, `-n N`, `-l`, `-s`, `--no-trunc`, `--filter KEY=VALUE`, `--format json`)",
            "- `docker container inspect NAME` (or `docker inspect --type container|image|network|volume NAME`) \u{2014} configuration and state; environment values come back redacted; `--format json` only, never a Go template",
            "- `docker logs --tail 200 NAME` \u{2014} `--tail N` (N up to 2000) or `--since 30m` is required (without `--tail`, `--since` must be a duration of at most 24h); `--until`, `-t`, `--details` are fine; never `-f`/`--follow`",
            "- `docker stats --no-stream [NAME...]` \u{2014} `--no-stream` is required; `-a`, `--no-trunc`, `--format json`",
            "- `docker top NAME`, `docker port NAME`, `docker diff NAME` \u{2014} processes, published ports and changed files of one container",
            "- `docker events --since 30m --until 0s` \u{2014} both bounds are required, `--until` as a duration (`0s` is now); `--filter KEY=VALUE`",
            "- `docker info`, `docker version`, `docker system df [-v]` (`--format json` without `-v`)",
            "- `docker images`, `docker image inspect IMAGE`, `docker network ls`, `docker network inspect NAME`, `docker volume ls`, `docker volume inspect NAME`",
            "- One command per call: no pipes, no global flags (`-H`, `--context`, ...), no `exec`",
        ]
        .join("\n")
    }

    fn write_command_guide(&self) -> String {
        [
            "- Safe (one container; runs unattended in Automatic mode): `docker restart NAME` (`-t N` ok), `docker start NAME`, `docker unpause NAME`",
            "- Risky (needs approval unless allowlisted or approvals are bypassed): `docker stop NAME` (`-t N`), `docker kill -s TERM|INT|HUP|QUIT|USR1|USR2|KILL NAME`, `docker pause NAME`, `docker update --memory 1g|--memory-swap|--memory-reservation|--cpus 1.5|--cpu-shares N|--restart no|on-failure[:N]|always|unless-stopped|--pids-limit N NAME`, and restart/start/unpause of several containers",
            "- Never: exec, run, create, cp, rm, rmi, any prune, build, pull, push, login, save/load/export/import, commit, network or volume changes, compose, swarm commands, other update flags",
        ]
        .join("\n")
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_docker_argv(&DOCKER_ENGINE_PROFILE, argv)
    }
}
