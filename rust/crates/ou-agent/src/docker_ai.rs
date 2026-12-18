//! What a Docker, Podman or Docker Swarm AI agent never changes on its engine (Node's
//! `DockerExecutor.getProtectedTargets`): its own container, OneUptime's docker-family agent
//! containers, OneUptime's other agent containers that may share the engine, and
//! `ONEUPTIME_AI_PROTECTED_TARGETS`. Every check of a change is asked with this list
//! (`PrepareGuard`), and the agent's posture reports it.

use crate::resource_ai::merge_targets;
use std::fs;
use std::path::PathBuf;

/// The containers of OneUptime's docker-family agents: the collectors and their AI agents, as
/// their docker-compose.yml files and install.sh scripts name them
/// (`ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES`).
pub const ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES: &[&str] = &[
    "oneuptime-docker-agent",
    "oneuptime-docker-agent-config-check",
    "oneuptime-docker-ai-agent",
    "oneuptime-podman-agent",
    "oneuptime-podman-agent-config-check",
    "oneuptime-podman-ai-agent",
    "oneuptime-docker-swarm-agent",
    "oneuptime-docker-swarm-agent-config-check",
    "oneuptime-docker-swarm-inventory",
    "oneuptime-docker-swarm-ai-agent",
];

/// OneUptime's other agents, which may share this engine: the Host AI agent, the Ceph, Proxmox,
/// VMware, OpenStack, Storage Array and XCP-ng collectors and their AI agents and sidecars, and the
/// database agent's (`ONEUPTIME_OTHER_AGENT_CONTAINER_NAMES`).
pub const ONEUPTIME_OTHER_AGENT_CONTAINER_NAMES: &[&str] = &[
    "oneuptime-host-ai-agent",
    "*oneuptime-ceph-*",
    "*oneuptime-proxmox-*",
    "*oneuptime-pve-*",
    "pve-api-failover",
    "pve-exporter",
    "*oneuptime-vmware-*",
    "*oneuptime-openstack-*",
    "openstack-*exporter",
    "oneuptime-xcp-ng-agent",
    "*oneuptime-xcp-ng-agent*",
    "oneuptime-xcp-ng-ai-agent",
    "*oneuptime-xcp-ng-ai-agent*",
    "oneuptime-storage-array-agent",
    "*oneuptime-storage-array-agent*",
    "*pure-fa-exporter*",
    "*pure-fb-exporter*",
    "*powerstore-exporter*",
    "*powerstore-syslog*",
    "*netapp-harvest*",
    "*oneuptime-database-agent*",
    "*oneuptime-database-ai-agent*",
];

/// The files the engine bind-mounts into every container come from that container's own
/// directory.
const ENGINE_MANAGED_MOUNT_POINTS: &[&str] = &["/etc/hostname", "/etc/hosts", "/etc/resolv.conf"];

fn is_full_container_id(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The 64-hex id at `at` of `text`, if one starts there.
fn container_id_at(text: &str, at: usize) -> Option<&str> {
    text.get(at..at + 64).filter(|id| is_full_container_id(id))
}

/// `MOUNTINFO_CONTAINER_ID_PATTERN`: `(?:^|/)(?:overlay-)?containers/<id>(?:/|$)`.
fn mountinfo_container_id(root: &str) -> Option<&str> {
    let mut from = 0usize;
    while let Some(found) = root.get(from..).and_then(|rest| rest.find("containers/")) {
        let at = from + found;
        let before = &root[..at];
        let prefixed = before.is_empty()
            || before.ends_with('/')
            || before
                .strip_suffix("overlay-")
                .is_some_and(|outer| outer.is_empty() || outer.ends_with('/'));
        let id_at = at + "containers/".len();
        if prefixed {
            if let Some(id) = container_id_at(root, id_at) {
                let after = root.as_bytes().get(id_at + 64);
                if after.is_none() || after == Some(&b'/') {
                    return Some(id);
                }
            }
        }
        from = at + 1;
    }
    None
}

/// The agent's own container id from `/proc/self/mountinfo` (`parseContainerIdFromMountinfo`).
pub fn parse_container_id_from_mountinfo(text: &str) -> Option<String> {
    for mount_point in ENGINE_MANAGED_MOUNT_POINTS {
        for line in text.split('\n') {
            // id parent major:minor root mount-point options ...
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 5 || fields.get(4) != Some(mount_point) {
                continue;
            }
            if let Some(id) = fields.get(3).and_then(|root| mountinfo_container_id(root)) {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// The agent's own container id from `/proc/self/cgroup`, when the container shares the host's
/// cgroup namespace (`parseContainerIdFromCgroup`): the innermost id of the first line that
/// names one.
pub fn parse_container_id_from_cgroup(text: &str) -> Option<String> {
    for line in text.split('\n') {
        let path = line.splitn(3, ':').nth(2).unwrap_or_default().trim();
        if path.is_empty() {
            continue;
        }
        let bytes = path.as_bytes();
        let mut found: Option<&str> = None;
        for at in 0..bytes.len() {
            let prefixed = at == 0 || matches!(bytes.get(at - 1), Some(b'/' | b'-'));
            if !prefixed {
                continue;
            }
            if let Some(id) = container_id_at(path, at) {
                let after = bytes.get(at + 64);
                if after.is_none() || matches!(after, Some(b'/' | b'.')) {
                    found = Some(id);
                }
            }
        }
        if let Some(id) = found {
            return Some(id.to_string());
        }
    }
    None
}

/// Where the agent reads its own container from: the real `/proc`, or a directory a test
/// controls.
#[derive(Debug, Clone)]
pub struct DockerProcess {
    proc_root: PathBuf,
}

impl DockerProcess {
    /// The agent as this process sees itself.
    pub fn system() -> Self {
        Self {
            proc_root: PathBuf::from("/proc"),
        }
    }

    /// An agent read from another `/proc` (tests).
    pub fn with_proc_root(proc_root: impl Into<PathBuf>) -> Self {
        Self {
            proc_root: proc_root.into(),
        }
    }

    fn read_proc_file(&self, relative: &str) -> String {
        fs::read_to_string(self.proc_root.join(relative)).unwrap_or_default()
    }

    /// The agent's own container id, from mountinfo first, then cgroup; `None` outside a
    /// container, or when neither names it (`getOwnContainerId`).
    pub fn own_container_id(&self) -> Option<String> {
        parse_container_id_from_mountinfo(&self.read_proc_file("self/mountinfo"))
            .or_else(|| parse_container_id_from_cgroup(&self.read_proc_file("self/cgroup")))
    }

    /// What OneUptime AI never changes through this agent: its own container, OneUptime's
    /// docker-family agent containers, OneUptime's other agent containers on this engine, and
    /// the configured protected targets.
    pub fn protected_targets(&self, configured: &[String]) -> Vec<String> {
        let own: Vec<String> = self.own_container_id().into_iter().collect();
        let docker_agents: Vec<String> = ONEUPTIME_DOCKER_AGENT_CONTAINER_NAMES
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let other_agents: Vec<String> = ONEUPTIME_OTHER_AGENT_CONTAINER_NAMES
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        merge_targets(&[&own, &docker_agents, &other_agents, configured])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_ai::evaluate_resource_argv;
    use ou_resource_policy::{get_write_scope_refusal, AiResourceType};

    const ID: &str = "3f2a9c0b1d2e3f405162738495a6b7c8d9e0f1a2b3c4d5e6f708192a3b4c5d6e";

    #[test]
    fn the_agents_own_container_is_found_in_proc() -> Result<(), Box<dyn std::error::Error>> {
        let mountinfo = format!("612 590 8:1 /var/lib/docker/containers/{ID}/hostname /etc/hostname rw,relatime - ext4 /dev/sda1 rw\n");
        assert_eq!(
            parse_container_id_from_mountinfo(&mountinfo).as_deref(),
            Some(ID)
        );
        let podman = format!("700 680 0:52 /storage/overlay-containers/{ID}/userdata/hosts /etc/hosts rw - tmpfs tmpfs rw\n");
        assert_eq!(
            parse_container_id_from_mountinfo(&podman).as_deref(),
            Some(ID)
        );
        assert_eq!(
            parse_container_id_from_mountinfo("1 0 8:1 / / rw - ext4 /dev/sda1 rw"),
            None
        );

        assert_eq!(
            parse_container_id_from_cgroup(&format!("12:pids:/docker/{ID}\n")).as_deref(),
            Some(ID)
        );
        assert_eq!(
            parse_container_id_from_cgroup(&format!("0::/system.slice/docker-{ID}.scope\n"))
                .as_deref(),
            Some(ID)
        );
        assert_eq!(parse_container_id_from_cgroup("0::/\n"), None);

        let root = tempfile::tempdir()?;
        fs::create_dir_all(root.path().join("self"))?;
        fs::write(root.path().join("self/mountinfo"), &mountinfo)?;
        let agent = DockerProcess::with_proc_root(root.path());
        assert_eq!(agent.own_container_id().as_deref(), Some(ID));
        let targets = agent.protected_targets(&["postgres".to_string()]);
        for expected in [
            ID,
            "oneuptime-docker-ai-agent",
            "*oneuptime-ceph-*",
            "postgres",
        ] {
            assert!(
                targets.iter().any(|t| t == expected),
                "{expected} in {targets:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_change_to_the_agent_or_another_oneuptime_agent_is_refused() {
        let protected = DockerProcess::with_proc_root("/nonexistent").protected_targets(&[]);
        let protected = [protected, vec![ID.to_string()]].concat();
        for argv in [
            &["docker", "restart", "oneuptime-docker-ai-agent"][..],
            &["docker", "stop", "oneuptime-docker-agent"],
            &["docker", "kill", "prod-oneuptime-database-agent-1"],
            &["docker", "restart", "3f2a9c0b1d2e"],
        ] {
            let argv: Vec<String> = argv.iter().map(|word| (*word).to_string()).collect();
            let result = evaluate_resource_argv(AiResourceType::DockerHost, &argv);
            let refusal =
                get_write_scope_refusal(&result, true, &[], &protected, AiResourceType::DockerHost)
                    .unwrap_or_default();
            assert!(
                refusal.contains("which the Docker AI agent protects"),
                "{argv:?}: {refusal}"
            );
        }
    }
}
