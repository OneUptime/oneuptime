//! The users a global Runner's JavaScript steps run as (Node's `SandboxIdentity`): user numbers
//! from [`SANDBOX_IDENTITY_MIN`] to [`SANDBOX_IDENTITY_MAX`], each with the group of the same
//! number, which own nothing and are in no group. The launcher gives each running step one no
//! other running step holds.
//!
//! What a process is, it reads from `/proc/<pid>/status`, which every user may read: its real,
//! effective, saved and filesystem user and group, its supplementary groups, and whether it
//! still runs.

use std::collections::BTreeMap;

/// The first user a step may run as (`SANDBOX_IDENTITY_MIN`).
pub const SANDBOX_IDENTITY_MIN: u32 = 61_000;

/// The last user a step may run as (`SANDBOX_IDENTITY_MAX`).
pub const SANDBOX_IDENTITY_MAX: u32 = 64_999;

/// Whether `value` is one of the steps' users (or groups).
pub fn is_sandbox_identity(value: u32) -> bool {
    (SANDBOX_IDENTITY_MIN..=SANDBOX_IDENTITY_MAX).contains(&value)
}

/// A step's user written as the launcher takes it: digits only, at most five, within the steps'
/// users (`parse_identity`). Anything else is none.
pub fn parse_identity(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>()
        .ok()
        .filter(|value| is_sandbox_identity(*value))
}

/// What `/proc/<pid>/status` says of a process's identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessStatus {
    /// Its real, effective, saved and filesystem users.
    pub uids: Vec<u32>,
    /// Its real, effective, saved and filesystem groups.
    pub gids: Vec<u32>,
    /// Its supplementary groups.
    pub groups: Vec<u32>,
    /// The first letter of its state: `R`, `S`, `D`, `T`, `Z` (a zombie), `X` (dead), ...
    pub state: Option<char>,
    /// Whether it may gain no privilege by running a program (`NoNewPrivs`).
    pub no_new_privs: Option<bool>,
    /// Its seccomp mode (`Seccomp`): 0 none, 1 strict, 2 filtered.
    pub seccomp: Option<u32>,
    /// Its effective capabilities (`CapEff`), as hexadecimal digits.
    pub effective_capabilities: Option<String>,
}

impl ProcessStatus {
    /// Reads one `/proc/<pid>/status`.
    pub fn parse(status: &str) -> Self {
        let fields: BTreeMap<&str, &str> = status
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim(), value.trim()))
            .collect();
        let numbers = |name: &str| -> Vec<u32> {
            fields
                .get(name)
                .map(|value| {
                    value
                        .split_whitespace()
                        .filter_map(|number| number.parse().ok())
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            uids: numbers("Uid"),
            gids: numbers("Gid"),
            groups: numbers("Groups"),
            state: fields.get("State").and_then(|state| state.chars().next()),
            no_new_privs: fields.get("NoNewPrivs").map(|value| *value == "1"),
            seccomp: fields.get("Seccomp").and_then(|value| value.parse().ok()),
            effective_capabilities: fields.get("CapEff").map(|value| (*value).to_string()),
        }
    }

    /// The status of the process `pid` (`self` for this one), when it can be read.
    pub fn of(pid: &str) -> Option<Self> {
        std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .map(|status| Self::parse(&status))
    }

    /// Whether it is a process of `uid` that still runs: one of its users is `uid`, and it is
    /// neither a zombie nor dead (`isLiveProcessOfUser`). A zombie runs nothing and holds nothing
    /// but its entry.
    pub fn is_live_process_of(&self, uid: u32) -> bool {
        self.uids.contains(&uid) && !matches!(self.state, Some('Z' | 'X'))
    }

    /// Whether it is `identity`'s and nothing else's: each of its users and groups is
    /// `identity`, and it is in no supplementary group.
    pub fn is_only(&self, identity: u32) -> bool {
        self.uids.len() == 4
            && self.uids.iter().all(|uid| *uid == identity)
            && self.gids.len() == 4
            && self.gids.iter().all(|gid| *gid == identity)
            && self.groups.is_empty()
    }
}

/// The processes here, by number, as `/proc` lists them.
pub fn process_ids() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
        .collect()
}

/// The processes of `uid` that still run here (`hasLiveProcessOfUser`, with their numbers).
pub fn live_processes_of_user(uid: u32) -> Vec<String> {
    process_ids()
        .into_iter()
        .filter(|pid| ProcessStatus::of(pid).is_some_and(|status| status.is_live_process_of(uid)))
        .collect()
}

/// Whether any process of `uid` still runs here (`hasLiveProcessOfUser`).
pub fn has_live_process_of_user(uid: u32) -> bool {
    !live_processes_of_user(uid).is_empty()
}

#[cfg(target_os = "linux")]
pub use linux::{holds_only, switch_identity};

#[cfg(target_os = "linux")]
mod linux {
    use super::ProcessStatus;
    use rustix::process::{Gid, Uid};
    use rustix::thread::{set_thread_groups, set_thread_res_gid, set_thread_res_uid};

    /// Makes this process `identity`'s for good (`switch_identity`): no supplementary group,
    /// then the group's real, effective and saved ids, then the user's, then the proof that each
    /// took and that root cannot be regained. Needs root; `false` without it.
    ///
    /// The ids are each thread's own on Linux: the launcher, which calls this, runs one thread.
    pub fn switch_identity(identity: u32) -> bool {
        let uid = Uid::from_raw(identity);
        let gid = Gid::from_raw(identity);
        set_thread_groups(&[]).is_ok()
            && set_thread_res_gid(gid, gid, gid).is_ok()
            && set_thread_res_uid(uid, uid, uid).is_ok()
            && holds_only(identity)
    }

    /// Whether this process is `identity`'s and nothing else's, for good: each of its users and
    /// groups is `identity`, it is in no supplementary group, and it can become neither root
    /// nor root's group again.
    pub fn holds_only(identity: u32) -> bool {
        ProcessStatus::of("self").is_some_and(|status| status.is_only(identity))
            && set_thread_res_uid(Uid::ROOT, Uid::ROOT, Uid::ROOT).is_err()
            && set_thread_res_gid(Gid::ROOT, Gid::ROOT, Gid::ROOT).is_err()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_steps_user_is_written_as_digits_within_the_steps_users() {
        assert_eq!(parse_identity("61000"), Some(61_000));
        assert_eq!(parse_identity("64999"), Some(64_999));
        for refused in [
            "", "60999", "65000", "0", "1000", "061000", "6100a", "+61000", " 61000", "-1",
            "610000",
        ] {
            assert_eq!(parse_identity(refused), None, "{refused:?}");
        }
        assert!(is_sandbox_identity(SANDBOX_IDENTITY_MIN));
        assert!(!is_sandbox_identity(65_532));
    }

    #[test]
    fn a_status_says_who_a_process_is_and_whether_it_still_runs() {
        let status = ProcessStatus::parse(
            "Name:\tsleep\nState:\tS (sleeping)\nUid:\t61002\t61002\t61002\t61002\nGid:\t61002\t61002\t61002\t61002\nGroups:\t\nNoNewPrivs:\t1\nSeccomp:\t2\nCapEff:\t0000000000000000\n",
        );
        assert!(status.is_only(61_002));
        assert!(status.is_live_process_of(61_002));
        assert!(!status.is_live_process_of(61_003));
        assert_eq!(status.no_new_privs, Some(true));
        assert_eq!(status.seccomp, Some(2));
        assert_eq!(
            status.effective_capabilities.as_deref(),
            Some("0000000000000000")
        );

        // A zombie runs nothing; a process of the Runner's user that holds a step's saved user
        // is the step's too; one in a group of the Runner's is not the step's alone.
        let zombie = ProcessStatus::parse("State:\tZ (zombie)\nUid:\t61002\t61002\t61002\t61002\n");
        assert!(!zombie.is_live_process_of(61_002));
        let launcher = ProcessStatus::parse(
            "State:\tS (sleeping)\nUid:\t65532\t61002\t61002\t61002\nGid:\t65532\t65532\t65532\t65532\nGroups:\t65532\n",
        );
        assert!(launcher.is_live_process_of(61_002));
        assert!(!launcher.is_only(61_002));
        let grouped = ProcessStatus::parse(
            "Uid:\t61002\t61002\t61002\t61002\nGid:\t61002\t61002\t61002\t61002\nGroups:\t65532\n",
        );
        assert!(!grouped.is_only(61_002));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn this_process_is_read_from_proc() {
        let me = ProcessStatus::of("self");
        assert!(me.as_ref().is_some_and(|me| me.uids.len() == 4), "{me:?}");
    }
}
