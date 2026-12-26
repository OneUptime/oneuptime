//! Whether a probe's monitors may reach private network addresses. Whoever runs the probe decides
//! it, in the probe's own environment, and the probe says at each start what holds.
//!
//! Loopback, link-local and cloud metadata addresses are refused on every probe.

use serde::{Deserialize, Serialize};

/// The setting: `true`, exactly, lets them.
pub(crate) const SETTING: &str = "PROBE_ALLOW_PRIVATE_NETWORK_MONITORS";

/// The monitors that it is about.
const MONITORS: &str =
    "API, Website, External Status Page, Custom JavaScript Code and Synthetic monitors";

const STAY_BLOCKED: &str = "Loopback, link-local and cloud metadata addresses stay blocked.";

/// How much of a value that has no effect the log shows.
const MAX_SHOWN_CHARS: usize = 64;

/// What holds on this probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PrivateNetworkPolicy {
    pub(crate) is_allowed: bool,
    /// What the probe says of it at its start.
    said: String,
    /// Whether it says so at every `LOG_LEVEL`: when the setting has no effect, and when it opens
    /// a probe that all projects share.
    is_notice: bool,
}

impl PrivateNetworkPolicy {
    /// What `value`, that of [`SETTING`], means on this probe. A probe that registers itself is
    /// global: every project can use it. Where OneUptime bills, anyone can have a project, and a
    /// global probe reaches public addresses alone.
    pub(crate) fn new(value: Option<&str>, is_global: bool, has_billing: bool) -> Self {
        let is_public_only = is_global && has_billing;
        let (is_allowed, is_notice, said) = match value.unwrap_or_default() {
            "true" if is_public_only => (
                false,
                true,
                format!(
                    "{SETTING}=true is IGNORED: this is a global probe (REGISTER_PROBE_KEY is \
                     set) on an instance with BILLING_ENABLED=true, where anyone can sign up and \
                     share it, so its {MONITORS} stay public-only. Deploy a private probe for \
                     monitors that target an internal network."
                ),
            ),
            "true" if is_global => (
                true,
                true,
                format!(
                    "Private network monitoring is ON for this global probe ({SETTING}=true): \
                     {MONITORS} from every project on this OneUptime instance can reach private \
                     network addresses through it. {STAY_BLOCKED}"
                ),
            ),
            "true" => (
                true,
                false,
                format!(
                    "Private network monitoring is ON ({SETTING}=true): {MONITORS} on this probe \
                     can reach private network addresses. {STAY_BLOCKED}"
                ),
            ),
            "" | "false" => (false, false, said_when_off(is_global, is_public_only)),
            other => (false, true, said_of_unknown(other, is_public_only)),
        };
        Self {
            is_allowed,
            said,
            is_notice,
        }
    }

    /// Says it in the probe's log.
    pub(crate) fn log(&self) {
        let said = &self.said;
        if self.is_notice {
            tracing::warn!(operator_notice = true, "{said}");
        } else {
            tracing::info!("{said}");
        }
    }
}

fn said_when_off(is_global: bool, is_public_only: bool) -> String {
    let (probe, how) = match (is_public_only, is_global) {
        (true, _) => ("this global probe", String::new()),
        // The probes of the Helm chart are global ones.
        (false, true) => (
            "this probe",
            format!(
                " Set {SETTING}=true on this probe (probes.<name>.allowPrivateNetworkMonitors in \
                 the Helm chart) to allow them."
            ),
        ),
        (false, false) => (
            "this probe",
            format!(" Set {SETTING}=true on this probe to allow them."),
        ),
    };
    format!(
        "Private network monitoring is off: {MONITORS} on {probe} refuse private network \
         addresses.{how}"
    )
}

/// Of a value that is neither `true` nor `false`.
fn said_of_unknown(value: &str, is_public_only: bool) -> String {
    let mut shown: String = value.chars().take(MAX_SHOWN_CHARS).collect();
    if shown.len() < value.len() {
        shown.push_str("...");
    }
    let advice = if is_public_only {
        "A global probe on an instance with BILLING_ENABLED=true stays public-only whatever it is \
         set to."
    } else {
        "Set it to exactly \"true\" to turn it on."
    };
    // As a literal, so that a line break in the value starts no other line.
    format!(
        "{SETTING} is set to {shown:?}, which is neither \"true\" nor \"false\", so private \
         network monitoring stays OFF. {advice}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::capture_logs;

    /// Whether the monitors of a probe with `value` may reach private addresses. At its start its
    /// log has `line`, once.
    fn start(value: Option<&str>, is_global: bool, has_billing: bool, line: &str) -> bool {
        let (logs, _guard) = capture_logs();
        let policy = PrivateNetworkPolicy::new(value, is_global, has_billing);
        policy.log();
        assert_eq!(logs.count(line), 1, "{line} is not in {policy:?}");
        policy.is_allowed
    }

    #[test]
    fn only_true_lets_monitors_reach_private_addresses() {
        let set_it = "Set it to exactly \"true\" to turn it on.";
        let public_only = "A global probe on an instance with BILLING_ENABLED=true stays \
                           public-only whatever it is set to.";
        for value in ["TRUE", "True", "1", "yes", " true ", "true\r", " ", "0"] {
            for (is_global, has_billing, advice) in [
                (false, false, set_it),
                (false, true, set_it),
                (true, false, set_it),
                (true, true, public_only),
            ] {
                let line = format!(
                    "WARN message=PROBE_ALLOW_PRIVATE_NETWORK_MONITORS is set to {value:?}, which \
                     is neither \"true\" nor \"false\", so private network monitoring stays OFF. \
                     {advice} operator_notice=true"
                );
                let is_allowed = start(Some(value), is_global, has_billing, &line);
                assert!(!is_allowed, "{value:?}");
            }
        }
        // A long value is cut.
        let line = format!("is set to \"{}...\", which", "é".repeat(64));
        assert!(!start(Some(&"é".repeat(65)), false, false, &line));
    }

    #[test]
    fn a_probe_says_at_its_start_whether_its_monitors_reach_private_addresses() {
        for value in [None, Some(""), Some("false")] {
            for (is_global, has_billing, rest) in [
                (
                    false,
                    false,
                    "on this probe refuse private network addresses. Set \
                     PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on this probe to allow them.",
                ),
                (
                    true,
                    false,
                    "on this probe refuse private network addresses. Set \
                     PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on this probe \
                     (probes.<name>.allowPrivateNetworkMonitors in the Helm chart) to allow them.",
                ),
                (
                    true,
                    true,
                    "on this global probe refuse private network addresses.",
                ),
            ] {
                let line =
                    format!("INFO message=Private network monitoring is off: {MONITORS} {rest}");
                assert!(!start(value, is_global, has_billing, &line));
            }
        }
        // A private probe, also of an installation that bills.
        for has_billing in [false, true] {
            let line = "INFO message=Private network monitoring is ON \
                        (PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true): ";
            assert!(start(Some("true"), false, has_billing, line));
        }
        let shared = format!(
            "WARN message=Private network monitoring is ON for this global probe \
             (PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true): {MONITORS} from every project on this \
             OneUptime instance can reach private network addresses through it. Loopback, \
             link-local and cloud metadata addresses stay blocked. operator_notice=true"
        );
        assert!(start(Some("true"), true, false, &shared));
        let ignored = format!(
            "WARN message=PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true is IGNORED: this is a global \
             probe (REGISTER_PROBE_KEY is set) on an instance with BILLING_ENABLED=true, where \
             anyone can sign up and share it, so its {MONITORS} stay public-only. Deploy a private \
             probe for monitors that target an internal network. operator_notice=true"
        );
        assert!(!start(Some("true"), true, true, &ignored));
    }
}
