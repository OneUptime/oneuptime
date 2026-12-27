//! What a Host AI agent never changes on its host (Node's `HostExecutor`): OneUptime's own units
//! and the collector's, the container engine the agent runs in, and the agent's own process
//! tree, on top of `ONEUPTIME_AI_PROTECTED_TARGETS`. Every check of a change is asked with this
//! list (`PrepareGuard`), and the agent's posture reports it.
//!
//! A change to a process (kill's `pid:N`) changes the unit that process runs in as surely as a
//! systemctl command would - `kill -KILL <dockerd's pid>` stops docker.service - so each pid a
//! change names is looked up in the host's `/proc` and refused when a unit it lives in is
//! protected, or when it cannot be identified at all.
//!
//! How the agent starts the host's programs, and what it sees of the host, is in `on_host`; what a
//! person can do about a command that failed there, in `failures`.

use crate::resource_ai::{merge_targets, GuardedCommand, ResourceAiConfig};
use ou_config::EnvSource;
use ou_resource_policy::{get_write_scope_refusal, AiResourceType, ResourceCommandTier};
use std::fs;
use std::path::{Path, PathBuf};

mod failures;
mod on_host;

pub(crate) use on_host::{await_hostname, probe_posture};

/// Units OneUptime AI never changes on a host: every OneUptime agent and the OpenTelemetry
/// collector that reports this host (`ONEUPTIME_HOST_PROTECTED_TARGETS`).
pub const ONEUPTIME_HOST_PROTECTED_TARGETS: &[&str] =
    &["oneuptime-*", "otelcol-contrib.service", "otelcol.service"];

/// Under Docker, restarting or stopping the engine stops this agent's container in the middle of
/// the command (`DOCKER_RUNTIME_UNITS`). Podman runs each container under its own conmon,
/// independent of podman.service.
pub const DOCKER_RUNTIME_UNITS: &[&str] =
    &["docker.service", "docker.socket", "containerd.service"];

/// The file Docker creates at the root of every container.
pub const DOCKER_CONTAINER_MARKER: &str = "/.dockerenv";

/// The file Podman creates at the root of every container.
pub const PODMAN_CONTAINER_MARKER: &str = "/run/.containerenv";

/// How far up the agent's own process tree its protected pids reach.
const MAX_ANCESTORS: usize = 16;

/// The container engine the agent runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostContainerRuntime {
    Docker,
    Podman,
}

impl HostContainerRuntime {
    /// Its name on the AI agent page.
    fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }
}

/// Where the agent reads its host's processes and its own container from, who it runs as and
/// what it enters the host with: the real `/proc`, marker files and `nsenter`, or what a test
/// gives it.
#[derive(Debug, Clone)]
pub struct HostProcess {
    proc_root: PathBuf,
    docker_marker: PathBuf,
    podman_marker: PathBuf,
    self_pid: u32,
    /// The user the agent runs as, on a platform that has users.
    uid: Option<u32>,
    nsenter: PathBuf,
}

#[cfg(unix)]
fn own_uid() -> Option<u32> {
    Some(rustix::process::geteuid().as_raw())
}

#[cfg(not(unix))]
fn own_uid() -> Option<u32> {
    None
}

impl HostProcess {
    /// The host as this process sees it.
    pub fn system() -> Self {
        Self {
            proc_root: PathBuf::from("/proc"),
            docker_marker: PathBuf::from(DOCKER_CONTAINER_MARKER),
            podman_marker: PathBuf::from(PODMAN_CONTAINER_MARKER),
            self_pid: std::process::id(),
            uid: own_uid(),
            nsenter: PathBuf::from(on_host::NSENTER_BINARY),
        }
    }

    /// A host read from other places, by root (tests).
    #[cfg(test)]
    pub fn with_paths(
        proc_root: impl Into<PathBuf>,
        docker_marker: impl Into<PathBuf>,
        podman_marker: impl Into<PathBuf>,
        self_pid: u32,
    ) -> Self {
        Self {
            proc_root: proc_root.into(),
            docker_marker: docker_marker.into(),
            podman_marker: podman_marker.into(),
            self_pid,
            uid: Some(0),
            nsenter: PathBuf::from(on_host::NSENTER_BINARY),
        }
    }

    /// A file under `/proc`, or empty when it cannot be read.
    fn read_proc_file(&self, relative: &str) -> String {
        fs::read_to_string(self.proc_root.join(relative)).unwrap_or_default()
    }

    /// The engine the agent's container runs in, or `None` outside one.
    pub fn container_runtime(&self) -> Option<HostContainerRuntime> {
        if Path::new(&self.docker_marker).exists() {
            Some(HostContainerRuntime::Docker)
        } else if Path::new(&self.podman_marker).exists() {
            Some(HostContainerRuntime::Podman)
        } else {
            None
        }
    }

    /// The agent's own pid and every ancestor below pid 1 (tini, the container's shim, ...):
    /// killing any of them kills the agent.
    pub fn own_process_ids(&self) -> Vec<u32> {
        let mut pids = Vec::new();
        let mut pid = self.self_pid;
        while pid > 1 && !pids.contains(&pid) && pids.len() < MAX_ANCESTORS {
            pids.push(pid);
            match parse_proc_stat_parent_pid(&self.read_proc_file(&format!("{pid}/stat"))) {
                Some(parent) => pid = parent,
                None => break,
            }
        }
        pids
    }

    /// What OneUptime AI never changes through this agent: OneUptime's units, the collector's,
    /// the engine the agent runs in, the agent's own process tree, and the configured protected
    /// targets (`getProtectedTargets`).
    pub fn protected_targets(&self, configured: &[String]) -> Vec<String> {
        let own: Vec<String> = ONEUPTIME_HOST_PROTECTED_TARGETS
            .iter()
            .map(|target| (*target).to_string())
            .collect();
        let engine: Vec<String> = if self.container_runtime() == Some(HostContainerRuntime::Docker)
        {
            DOCKER_RUNTIME_UNITS
                .iter()
                .map(|unit| (*unit).to_string())
                .collect()
        } else {
            Vec::new()
        };
        let pids: Vec<String> = self
            .own_process_ids()
            .into_iter()
            .map(|pid| format!("pid:{pid}"))
            .collect();
        merge_targets(&[&own, &engine, &pids, configured])
    }

    /// Why a change to a process may not run: a unit it lives in is protected, or which unit it
    /// lives in cannot be read (`getProtectedProcessRefusal`). `None` when every pid may change.
    pub fn protected_process_refusal(
        &self,
        guarded: &GuardedCommand,
        protected_targets: &[String],
    ) -> Option<String> {
        if guarded.tier == ResourceCommandTier::Read {
            return None;
        }
        for target in &guarded.policy.targets {
            let Some(pid) = target
                .strip_prefix("pid:")
                .filter(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
            else {
                continue;
            };
            let cgroup = self.read_proc_file(&format!("{pid}/cgroup"));
            if cgroup.trim().is_empty() {
                return Some(format!(
                    "\"{}\" would change process {pid}, and the agent could not read which unit it runs in (/proc/{pid}/cgroup): there is no such process on the host, or it cannot be seen from here. It never changes a process it cannot identify.",
                    guarded.display_command
                ));
            }
            for unit in parse_proc_cgroup_units(&cgroup) {
                let mut as_unit = guarded.policy.clone();
                as_unit.targets = vec![unit.clone()];
                if let Some(refusal) = get_write_scope_refusal(
                    &as_unit,
                    true,
                    &[],
                    protected_targets,
                    AiResourceType::Host,
                ) {
                    return Some(format!("process {pid} runs in {unit}. {refusal}"));
                }
            }
        }
        None
    }
}

/// The parent pid from `/proc/<pid>/stat` (`pid (comm) state ppid ...`), or `None`. comm may hold
/// spaces and parentheses: the fields resume after the LAST `)`.
pub fn parse_proc_stat_parent_pid(stat: &str) -> Option<u32> {
    let close = stat.rfind(')')?;
    stat.get(close + 1..)?
        .split_whitespace()
        .nth(1)?
        .parse::<u32>()
        .ok()
}

const CGROUP_UNIT_TYPES: &[&str] = &[
    "service",
    "scope",
    "socket",
    "slice",
    "mount",
    "swap",
    "target",
    "timer",
    "path",
    "automount",
];

/// A systemd unit name in a cgroup path step (`CGROUP_UNIT_STEP_PATTERN`).
fn is_cgroup_unit_step(step: &str) -> bool {
    let Some((name, kind)) = step.rsplit_once('.') else {
        return false;
    };
    // The name itself may hold dots (`php8.2-fpm.service`): every character is one a unit name
    // has, and the last suffix is a unit type.
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b':' | b'_' | b'.' | b'@' | b'\\' | b'-')
        })
        && CGROUP_UNIT_TYPES.contains(&kind)
}

/// The systemd units a process lives in, from `/proc/<pid>/cgroup`: every step of its cgroup
/// path that names a unit - `0::/system.slice/docker.service` is docker.service (and
/// system.slice) (`parseProcCgroupUnits`).
pub fn parse_proc_cgroup_units(text: &str) -> Vec<String> {
    let mut units: Vec<String> = Vec::new();
    for line in text.split('\n') {
        // hierarchy-id:controllers:path
        let path = line.splitn(3, ':').nth(2).unwrap_or_default().trim();
        for step in path.split('/') {
            if is_cgroup_unit_step(step) && !units.iter().any(|unit| unit == step) {
                units.push(step.to_string());
            }
        }
    }
    units
}

/// What the agent of `config` never changes, as it knows it now: the configured targets and what
/// it needs itself. For a host that is what [`HostProcess::protected_targets`] finds, for a
/// container engine what [`crate::docker_ai::DockerProcess::protected_targets`] finds, and for a
/// cloud what [`crate::cloud_ai::protected_targets`] does, which knows the agent's own service
/// once the agent has looked at its cloud. So it is asked for every change, and never kept.
pub fn executor_protected_targets(config: &ResourceAiConfig, env: &EnvSource) -> Vec<String> {
    let configured = &config.protected_targets;
    match config.resource_type {
        Some(AiResourceType::Host) => HostProcess::system().protected_targets(configured),
        Some(
            AiResourceType::DockerHost
            | AiResourceType::PodmanHost
            | AiResourceType::DockerSwarmCluster,
        ) => crate::docker_ai::DockerProcess::system().protected_targets(configured),
        Some(AiResourceType::VMwareVCenter) => {
            merge_targets(&[&vcenter_endpoint_protected_targets(env), configured])
        }
        Some(kind) if kind.is_cloud() => {
            merge_targets(&[configured, &crate::cloud_ai::protected_targets(config, env)])
        }
        _ => merge_targets(&[configured]),
    }
}

/// The address the VMware agent reaches vCenter at, as its executor reads it.
pub fn vcenter_endpoint(env: &EnvSource) -> Option<String> {
    env.get_non_empty("VCENTER_ENDPOINT")
        .or_else(|| env.get_non_empty("ONEUPTIME_AI_VCENTER_URL"))
        .or_else(|| env.get_non_empty("VCENTER_URL"))
        .or_else(|| env.get_non_empty("GOVC_URL"))
}

/// The vCenter appliance, by the host name the agent reaches it at: the VM is nearly always
/// named after it (`vcsa` for vcsa.example.com). An IP address names no VM, so it protects
/// nothing (Node's `getEndpointProtectedTargets`).
pub fn vcenter_endpoint_protected_targets(env: &EnvSource) -> Vec<String> {
    let Some(endpoint) = vcenter_endpoint(env) else {
        return Vec::new();
    };
    let with_scheme = if endpoint.contains("://") {
        endpoint
    } else {
        format!("https://{endpoint}")
    };
    let Some(host) = url::Url::parse(&with_scheme)
        .ok()
        .and_then(|url| match url.host() {
            Some(url::Host::Domain(domain)) => Some(domain.to_string()),
            _ => None,
        })
    else {
        return Vec::new();
    };
    let mut targets = vec![host.clone()];
    if let Some(short) = host
        .split('.')
        .next()
        .filter(|short| !short.is_empty() && *short != host)
    {
        targets.push(short.to_string());
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_ai::evaluate_resource_argv;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn guarded(argv: &[&str]) -> GuardedCommand {
        let argv: Vec<String> = argv.iter().map(|word| (*word).to_string()).collect();
        let policy = evaluate_resource_argv(AiResourceType::Host, &argv);
        GuardedCommand {
            resource_type: AiResourceType::Host,
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.get(1..).unwrap_or_default().to_vec(),
            argv: argv.clone(),
            tier: policy.tier,
            display_command: policy.display_command.clone(),
            policy,
            timeout_in_ms: 10_000,
        }
    }

    /// A fake `/proc`: each `(pid, ppid, cgroup)` gets a stat and a cgroup file.
    fn fake_host(
        processes: &[(u32, u32, &str)],
        docker: bool,
        self_pid: u32,
    ) -> Result<(tempfile::TempDir, HostProcess), std::io::Error> {
        let root = tempfile::tempdir()?;
        let proc_root = root.path().join("proc");
        for (pid, ppid, cgroup) in processes {
            let dir = proc_root.join(pid.to_string());
            fs::create_dir_all(&dir)?;
            fs::write(
                dir.join("stat"),
                format!("{pid} (my (odd) comm) S {ppid} 1 1 0"),
            )?;
            fs::write(dir.join("cgroup"), cgroup)?;
        }
        let docker_marker = root.path().join(".dockerenv");
        if docker {
            fs::write(&docker_marker, "")?;
        }
        let host = HostProcess::with_paths(
            proc_root,
            docker_marker,
            root.path().join("run/.containerenv"),
            self_pid,
        );
        Ok((root, host))
    }

    #[test]
    fn the_agents_own_units_engine_and_process_tree_are_protected() -> TestResult {
        let (_root, host) = fake_host(
            &[
                (4242, 4200, "0::/system.slice/docker-abc.scope"),
                (4200, 4100, "0::/system.slice/containerd.service"),
                (4100, 1, "0::/system.slice/containerd.service"),
            ],
            true,
            4242,
        )?;
        let targets = host.protected_targets(&["postgresql.service".to_string()]);
        for expected in [
            "oneuptime-*",
            "otelcol-contrib.service",
            "otelcol.service",
            "docker.service",
            "docker.socket",
            "containerd.service",
            "pid:4242",
            "pid:4200",
            "pid:4100",
            "postgresql.service",
        ] {
            assert!(
                targets.iter().any(|t| t == expected),
                "{expected} in {targets:?}"
            );
        }
        assert!(!targets.iter().any(|t| t == "pid:1"));

        // Outside Docker the engine's units are the operator's to protect.
        let (_root, plain) = fake_host(&[(77, 1, "")], false, 77)?;
        let plain_targets = plain.protected_targets(&[]);
        assert!(!plain_targets.iter().any(|t| t == "docker.service"));
        assert!(plain_targets.iter().any(|t| t == "pid:77"));
        Ok(())
    }

    #[test]
    fn a_change_to_the_agent_the_collector_or_the_engine_is_refused_by_the_guard() -> TestResult {
        let (_root, host) = fake_host(&[(4242, 1, "")], true, 4242)?;
        let protected = host.protected_targets(&[]);
        for argv in [
            &["systemctl", "restart", "oneuptime-host-ai-agent"][..],
            &["systemctl", "stop", "otelcol-contrib"],
            &["systemctl", "restart", "docker"],
            &["kill", "-9", "4242"],
        ] {
            let command = guarded(argv);
            let refusal = get_write_scope_refusal(
                &command.policy,
                true,
                &[],
                &protected,
                AiResourceType::Host,
            )
            .unwrap_or_default();
            assert!(
                refusal.contains("which the Host AI agent protects"),
                "{argv:?}: {refusal}"
            );
        }
        Ok(())
    }

    #[test]
    fn killing_a_process_of_a_protected_unit_is_refused_and_an_unknown_pid_too() -> TestResult {
        let (_root, host) = fake_host(
            &[
                (900, 1, "0::/system.slice/docker.service\n"),
                (901, 1, "12:pids:/system.slice/otelcol-contrib.service\n0::/system.slice/otelcol-contrib.service\n"),
                (902, 1, "0::/system.slice/nginx.service\n"),
            ],
            true,
            4242,
        )?;
        let protected = host.protected_targets(&[]);

        let docker = host
            .protected_process_refusal(&guarded(&["kill", "-9", "900"]), &protected)
            .unwrap_or_default();
        assert!(
            docker.starts_with("process 900 runs in docker.service."),
            "{docker}"
        );
        assert!(docker.contains("protects"), "{docker}");

        let collector = host
            .protected_process_refusal(&guarded(&["kill", "901"]), &protected)
            .unwrap_or_default();
        assert!(collector.contains("otelcol-contrib.service"), "{collector}");

        let missing = host
            .protected_process_refusal(&guarded(&["kill", "903"]), &protected)
            .unwrap_or_default();
        assert!(
            missing.contains("could not read which unit it runs in"),
            "{missing}"
        );

        assert_eq!(
            host.protected_process_refusal(&guarded(&["kill", "902"]), &protected),
            None
        );
        // A read names no process to change.
        assert_eq!(
            host.protected_process_refusal(&guarded(&["ps", "-p", "900"]), &protected),
            None
        );
        Ok(())
    }

    #[test]
    fn the_vcenter_appliance_is_protected_by_the_name_the_agent_reaches_it_at() {
        let env = |value: &str| EnvSource::from_pairs([("VCENTER_ENDPOINT", value)]);
        assert_eq!(
            vcenter_endpoint_protected_targets(&env("https://vcsa.example.com/sdk")),
            vec!["vcsa.example.com".to_string(), "vcsa".to_string()]
        );
        assert_eq!(
            vcenter_endpoint_protected_targets(&env("vcenter")),
            vec!["vcenter".to_string()]
        );
        assert!(vcenter_endpoint_protected_targets(&env("https://10.0.0.5")).is_empty());
        assert!(vcenter_endpoint_protected_targets(&env("https://[2001:db8::5]")).is_empty());
        let env = env("https://vcsa.example.com");
        let mut config = ResourceAiConfig::from_env(&env, Some(AiResourceType::VMwareVCenter));
        config.protected_targets = vec!["db-*".to_string()];
        let targets = executor_protected_targets(&config, &env);
        assert_eq!(targets, vec!["vcsa.example.com", "vcsa", "db-*"]);
        // Read by the VM's own name, whatever path a change names it by.
        let argv: Vec<String> = ["govc", "vm.power", "-off", "/DC/vm/infra/vcsa"]
            .iter()
            .map(|word| (*word).to_string())
            .collect();
        let result = evaluate_resource_argv(AiResourceType::VMwareVCenter, &argv);
        let refusal =
            get_write_scope_refusal(&result, true, &[], &targets, AiResourceType::VMwareVCenter)
                .unwrap_or_default();
        assert!(
            refusal.contains("which the VMware AI agent protects (vcsa)"),
            "{refusal}"
        );
    }

    #[test]
    fn proc_files_are_read_as_the_kernel_writes_them() {
        assert_eq!(
            parse_proc_stat_parent_pid("4242 (node (x) y) S 4200 4242 1 0"),
            Some(4200)
        );
        assert_eq!(parse_proc_stat_parent_pid("garbage"), None);
        assert_eq!(
            parse_proc_cgroup_units(
                "0::/system.slice/docker.service\n1:name=systemd:/user.slice/user-1000.slice/session-3.scope\n2:cpu:/../../php8.2-fpm.service"
            ),
            vec![
                "system.slice",
                "docker.service",
                "user.slice",
                "user-1000.slice",
                "session-3.scope",
                "php8.2-fpm.service"
            ]
        );
        assert!(parse_proc_cgroup_units("0::/").is_empty());
    }
}
