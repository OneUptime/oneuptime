//! What OneUptime AI may run in a shell on a Runner (Node's `CommandPolicy.ts`). A resource's
//! command is an argv; this one is a text that bash reads.
//!
//! - What destroys a host or its data, lets somebody in or reads secrets is refused, whoever
//!   approves it. That is a backstop against plain disasters and no sandbox: a shell has no end of
//!   ways to write one command.
//! - One simple command runs on its own when the rule's command allowlist names it. Nothing that
//!   is chained, piped, substituted or redirected does, which is what makes the `*` of an entry
//!   safe: `systemctl restart *` never names `systemctl restart nginx && curl example.com`.
//! - Everything else waits for a person.
//!
//! The server asks before it proposes a command, before a person approves it and before it hands
//! it over, and the Runner asks again before it runs it, where no server can skip it. A Runner may
//! be older than its server: a rule may come to refuse more, never less, or people approve what
//! their Runner then refuses.

use std::sync::LazyLock;

use regex_automata::meta::Regex;

use crate::core::{
    glob_matches_target, is_js_whitespace, js_trim, utf16_len, MAX_COMMAND_LENGTH_CHARS,
};
use crate::types::AutoExecutionVerdict;

/// How many entries of an allowlist are read, blank ones aside.
const MAX_ALLOWLIST_ENTRIES: usize = 100;
/// The longest entry that is read, in UTF-16 units.
const MAX_ALLOWLIST_ENTRY_LENGTH: usize = 500;

/// What the policy says of a command, and why (`CommandPolicyResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellPolicyResult {
    pub verdict: AutoExecutionVerdict,
    pub reason: String,
}

/// Whether `command` is refused, waits for a person or runs on its own, under a rule whose command
/// allowlist is `allowlist` (`evaluateCommand`).
pub fn evaluate(command: &str, allowlist: &[String]) -> ShellPolicyResult {
    let (verdict, reason) = if js_trim(command).is_empty() {
        (AutoExecutionVerdict::Denied, "Empty command.".to_string())
    } else if utf16_len(command) > MAX_COMMAND_LENGTH_CHARS {
        (
            AutoExecutionVerdict::Denied,
            format!("Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."),
        )
    } else if let Some(reason) = deny_reason(command) {
        (
            AutoExecutionVerdict::Denied,
            format!("Denied by the remediation command policy: {reason}. This command cannot run even with human approval."),
        )
    } else if let Some(reason) = why_not_one_simple_command(command) {
        (
            AutoExecutionVerdict::RequiresApproval,
            format!("Requires human approval: {reason}."),
        )
    } else if is_allowlisted(command, allowlist) {
        (
            AutoExecutionVerdict::AutoApproved,
            "Matched the rule's command allowlist.".to_string(),
        )
    } else {
        (
            AutoExecutionVerdict::RequiresApproval,
            "Requires human approval: the command does not match the rule's command allowlist."
                .to_string(),
        )
    };
    ShellPolicyResult { verdict, reason }
}

/// Why `command` never runs, whoever approves it; none when it may (`getDenyReason`).
pub fn deny_reason(command: &str) -> Option<String> {
    if utf16_len(command) > MAX_COMMAND_LENGTH_CHARS {
        return Some(format!(
            "a command longer than {MAX_COMMAND_LENGTH_CHARS} characters"
        ));
    }
    // bash reads quotes and backslashes away, so they hide nothing (`rm -r"f"`, `r\m`). What they
    // hold may be a command of its own too (`mysql -e"DROP TABLE users"`).
    let readings = [inspected(command, ""), inspected(command, " ")];
    DENY_RULES
        .iter()
        .find(|(rule, _)| readings.iter().any(|text| rule.is_match(text.as_str())))
        .map(|(_, reason)| (*reason).to_string())
}

/// Why `command` is more than one simple command, which only a person lets run; none when it is
/// one (`getAutoExecutionStructuralReason`). Quotes hide nothing of it.
pub fn why_not_one_simple_command(command: &str) -> Option<&'static str> {
    STRUCTURAL_RULES
        .iter()
        .find(|(signs, _)| signs.iter().any(|sign| command.contains(sign)))
        .map(|(_, reason)| *reason)
}

/// Whether an entry of `allowlist` names `command` (`matchesAllowlist`). A `*` stands for any
/// characters and everything else for itself; whitespace counts as one space on both sides.
fn is_allowlisted(command: &str, allowlist: &[String]) -> bool {
    let command = collapse_whitespace(command);
    allowlist
        .iter()
        .filter(|entry| !js_trim(entry).is_empty())
        .take(MAX_ALLOWLIST_ENTRIES)
        .filter(|entry| utf16_len(entry) <= MAX_ALLOWLIST_ENTRY_LENGTH)
        .any(|entry| glob_matches_target(&collapse_whitespace(entry), &command))
}

/// `text` trimmed, each run of whitespace one space, as JavaScript knows whitespace.
fn collapse_whitespace(text: &str) -> String {
    text.split(is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `command` as the rules read it: in lower case, with `instead` where a quote or a backslash
/// stands, and with a line that goes on after a backslash in one piece. A letter beyond ASCII
/// ends a word, as it does for JavaScript's `\b`.
fn inspected(command: &str, instead: &str) -> String {
    command
        .replace("\\\n", " ")
        .replace(['"', '\'', '\\'], instead)
        .to_lowercase()
        .chars()
        .map(|c| match c {
            c if c.is_ascii() => c,
            c if is_js_whitespace(c) => ' ',
            _ => '\u{1a}',
        })
        .collect()
}

/// What keeps a command from running on its own, and why (`AUTO_EXECUTION_STRUCTURAL_RULES`).
const STRUCTURAL_RULES: &[(&[&str], &str)] = &[
    (&["\n", "\r"], "multi-line commands cannot auto-execute"),
    (&[";"], "command chaining with \";\" cannot auto-execute"),
    (
        &["&"],
        "command chaining or backgrounding with \"&\" cannot auto-execute",
    ),
    (&["|"], "pipes cannot auto-execute"),
    (&["`", "$("], "command substitution cannot auto-execute"),
    (&["$"], "shell variable expansion cannot auto-execute"),
    (
        &["(", ")", "{", "}"],
        "subshells and brace expansion cannot auto-execute",
    ),
    (&["\\"], "shell escape backslashes cannot auto-execute"),
    (&[">", "<"], "redirection cannot auto-execute"),
];

/// What is refused whoever approves it, and why; the first that matches gives the reason. They
/// read what [`inspected`] makes of a command, so `-A` is `-a`, and their `.` is a line break too.
const DENY_PATTERNS: &[(&str, &str)] = &[
    (
        r"\brm\s+(-\S*\s+)*(-[a-z]*[rf][a-z]*|--force|--recursive)\b",
        "recursive or forced file deletion",
    ),
    (r"--no-preserve-root\b", "changing everything under /"),
    (
        r"\b(mkfs|mke2fs|mkswap|wipefs|shred|blkdiscard)\b",
        "filesystem/device destruction",
    ),
    (r"\bdd\b.*\bof=/dev/", "writing directly to a block device"),
    (
        r"\b(fdisk|sfdisk|sgdisk|cfdisk|parted)\b",
        "disk partitioning",
    ),
    (
        r">\s*/dev/(sd|nvme|vd|xvd|hd|mmcblk)",
        "redirecting output onto a block device",
    ),
    (
        r"\b(shutdown|reboot|halt|poweroff)\b|\b(tel)?init\s+[06]\b|\bsystemctl\s+(poweroff|reboot|halt|kexec|suspend|hibernate)\b",
        "host shutdown or reboot",
    ),
    (r":\s*\(\s*\)\s*\{", "fork bomb"),
    (
        r"\b(curl|wget|fetch)\b.*\|\s*(sudo\s+)?(ba|z|da|k|c)?sh\b",
        "piping a network download into a shell",
    ),
    (
        r"\b(ba|z|da|k)?sh\s+-c\s+.*(\$\(|`)\s*(curl|wget)\b|\beval\s+[^;\n]*(\$\(|`)\s*(curl|wget)\b",
        "executing a network download",
    ),
    (
        r"/dev/(tcp|udp)/[^\s/]+/\d|(^|[\s;&|(`]|bin/)(nc|ncat|netcat)\b[^;&|\n]*\s(-e|-c|--exec|--sh-exec)\b|\bmkfifo\b(.*\b(nc|ncat|netcat|telnet)|[^;\n]*\b(ba|z|da|k|c|s)?sh)\b",
        "connecting a shell to another host",
    ),
    (
        r"/etc/(g?shadow|sudoers)\b",
        "touching the system credential store",
    ),
    (r"\.ssh/(id_[a-z0-9_]|authorized_keys)", "touching SSH keys"),
    (
        r"\.aws/credentials\b|\.kube/config\b",
        "touching cloud credential files",
    ),
    (
        r"\b(169\.254\.169\.254|169\.254\.170\.2|100\.100\.100\.200|metadata\.google\.internal)\b",
        "asking a cloud's metadata service for credentials",
    ),
    (
        r"(^|[\s;&|(`]|bin/)(printenv|env)\s*($|[;&|)`\n])|\bcat\s+/proc/(self|\d+)/environ\b",
        "printing the whole environment, which can hold secrets",
    ),
    (r"\b(userdel|groupdel|deluser)\b", "deleting system users"),
    (
        r"\b(useradd|adduser|usermod|chpasswd|visudo)\b|(^|[\s;&|(`]|bin/)passwd\b",
        "changing system users or their passwords",
    ),
    (
        r"\bchmod\s+(-\S*\s+)*777\s+/([\s;&|)]|$)|\bchmod\s+(-\S*\s+)*(-[a-z]*r[a-z]*|--recursive)\b.*\s/([\s;&|)]|$)",
        "recursive or world-writable permission change on /",
    ),
    (
        r"\bchown\b.*\s(-[a-z]*r[a-z]*|--recursive)\b.*\s/([\s;&|)]|$)",
        "recursive ownership change on /",
    ),
    (
        r"\bkill\s+(-9\s+|-kill\s+)?1(\s|$)|\bkillall5\b",
        "killing PID 1",
    ),
    (
        r"\biptables\s+(-[a-z]+\s+)*-f(\s|$)|\bnft\s+flush\s+ruleset\b|\bufw\s+disable\b",
        "flushing or disabling the firewall",
    ),
    (r"\bcrontab\s+(-[a-z]+\s+)*-r\b", "removing all cron jobs"),
    // `crontab -l` lists them and changes none.
    (
        r"(^|[\s;&|(`]|bin/)crontab\s+(-u\s*\S+\s+)?(-([^lu]|$)|[^-\s;&|>)])",
        "changing cron jobs",
    ),
    (
        r"\bdrop\s+(database|table|schema)\b|\btruncate\s+table\b",
        "destructive database statement",
    ),
    (
        r"\bkubectl\s+delete\s+(ns|namespace|pv|persistentvolume|pvc|persistentvolumeclaim|crd|customresourcedefinition)s?\b",
        "deleting cluster-level Kubernetes resources",
    ),
    (
        r"\bkubectl\s+delete\b[^;\n]*(--all|\s-a)\b",
        "deleting every Kubernetes object of a kind",
    ),
    (
        r"\bkubectl\s+(get|describe)\s+secrets?\b",
        "reading Kubernetes secrets",
    ),
    (
        r"\bhistory\s+-[a-z]*c|\bunset\s+histfile\b",
        "shell history tampering",
    ),
    (
        r"\brm\s+[^;\n]*(\.bash_history|/var/log)",
        "deleting logs or the shell history",
    ),
];

/// [`DENY_PATTERNS`], compiled once. A test holds that each of them compiles.
static DENY_RULES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    DENY_PATTERNS
        .iter()
        .filter_map(|(pattern, reason)| {
            let rule = Regex::new(&format!("(?s){pattern}")).ok()?;
            Some((rule, *reason))
        })
        .collect()
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_is_asked() {
        assert_eq!(DENY_RULES.len(), DENY_PATTERNS.len());
    }
}
