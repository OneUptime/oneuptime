//! The tool-agnostic half of the resource command policy (Node's
//! `ResourceCommandPolicyCore.ts`): the tokenizer, the result every tool policy returns, display
//! rendering, glob and allowlist matching, and the auto-execution ladder.
//!
//! Every command OneUptime AI composes for an infrastructure resource is an argv, never a shell
//! line. The agent spawns argv[0] with argv[1..] and no shell, so shell syntax could never do
//! what the model meant by it; it is refused here with a message that says so.

use crate::types::{AutoExecutionVerdict, ResourceCommandTier};

/// The most words (program included) one command may have.
pub const MAX_RESOURCE_COMMAND_TOKENS: usize = 64;

/// The longest command any command policy accepts, in UTF-16 code units as Node counts them
/// (`MAX_COMMAND_LENGTH_CHARS`).
pub const MAX_COMMAND_LENGTH_CHARS: usize = 2000;

/// The one-line phrase every shell-syntax refusal carries, so the model (and a person reading an
/// approval card) learns the rule, not just the symptom.
pub const RESOURCE_SHELL_SYNTAX_RULE: &str =
    "pipes and redirects are not supported; run one command";

/// The word of an allowlist entry that stands for exactly one word of the command.
pub const ALLOWLIST_WILDCARD_TOKEN: &str = "*";

/// Words a model writes out of shell habit that would change who runs the command.
const PRIVILEGE_ESCALATION_PROGRAMS: &[&str] = &["sudo", "doas", "su", "pkexec"];

/// JavaScript's `String.prototype.trim` whitespace (`ou_config::js::is_whitespace`).
pub fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `text.trim()` as JavaScript trims it (`ou_config::js::trim`).
pub fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `text.length` as JavaScript counts it (`ou_config::js::utf16_len`).
pub fn utf16_len(text: &str) -> usize {
    ou_config::js::utf16_len(text)
}

/// The first `units` UTF-16 code units of `text` (`text.slice(0, units)`), never splitting a
/// character.
pub fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0usize;
    for (index, character) in text.char_indices() {
        let width = character.len_utf16();
        if used + width > units {
            return text.get(..index).unwrap_or(text);
        }
        used += width;
    }
    text
}

fn describe_shell_syntax(character: &str) -> &'static str {
    match character {
        "|" => "a pipe (|)",
        ";" => "a command separator (;)",
        "&" => "a background or chaining operator (&)",
        ">" => "an output redirect (>)",
        "<" => "an input redirect (<)",
        "`" => "command substitution (`...`)",
        _ => "command substitution ($(...))",
    }
}

fn shell_syntax_error(character: &str, quoted: bool) -> String {
    format!(
        "The command contains {}{}: {RESOURCE_SHELL_SYNTAX_RULE}. Commands never run through a shell, so chaining, redirection and substitution are unavailable{}.",
        describe_shell_syntax(character),
        if quoted { " inside double quotes" } else { "" },
        if quoted {
            ""
        } else {
            " \u{2014} quote the character (or put a backslash before it) if it is part of an argument"
        }
    )
}

/// Split a command line into an argv the way a POSIX shell would split it for quoting purposes
/// ONLY: single quotes, double quotes and backslash escapes. Nothing is expanded
/// (`tokenizeResourceCommand`).
///
/// Refused, because a shell would have given them a meaning the agent never will: an unquoted
/// `| ; & > <` or backtick, an unquoted `$(`, and - since a shell expands them even there - a
/// backtick or `$(` inside double quotes. The command must fit on one line, be at most
/// [`MAX_COMMAND_LENGTH_CHARS`] long and have at most [`MAX_RESOURCE_COMMAND_TOKENS`] words. A
/// leading sudo (or doas, su, pkexec) is refused outright rather than stripped.
pub fn tokenize_resource_command(command: &str) -> Result<Vec<String>, String> {
    let text = js_trim(command);
    if text.is_empty() {
        return Err("Empty command.".to_string());
    }
    if utf16_len(text) > MAX_COMMAND_LENGTH_CHARS {
        return Err(format!(
            "Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."
        ));
    }
    if text.contains('\n') || text.contains('\r') || text.contains('\0') {
        return Err(format!(
            "A command must be a single line: {RESOURCE_SHELL_SYNTAX_RULE}."
        ));
    }

    let chars: Vec<char> = text.chars().collect();
    let mut argv: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut index = 0usize;

    while let Some(&ch) = chars.get(index) {
        let next = chars.get(index + 1).copied();

        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            index += 1;
            continue;
        }

        if in_double {
            if ch == '"' {
                in_double = false;
            } else if ch == '\\' && next.is_some() {
                // POSIX: inside double quotes a backslash escapes only these.
                match next {
                    Some(escaped @ ('"' | '\\' | '$' | '`')) => {
                        current.push(escaped);
                        index += 1;
                    }
                    _ => current.push(ch),
                }
            } else if ch == '`' {
                return Err(shell_syntax_error("`", true));
            } else if ch == '$' && next == Some('(') {
                return Err(shell_syntax_error("$(", true));
            } else {
                current.push(ch);
            }
            index += 1;
            continue;
        }

        match ch {
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            '\\' if next.is_some() => {
                current.extend(next);
                has_token = true;
                index += 1;
            }
            ' ' | '\t' => {
                if has_token {
                    argv.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            '|' | ';' | '&' | '>' | '<' | '`' => {
                return Err(shell_syntax_error(&ch.to_string(), false));
            }
            '$' if next == Some('(') => return Err(shell_syntax_error("$(", false)),
            _ => {
                current.push(ch);
                has_token = true;
            }
        }
        index += 1;
    }

    if in_single || in_double {
        return Err("Unbalanced quotes in the command.".to_string());
    }
    if has_token {
        argv.push(current);
    }
    let Some(program) = argv.first() else {
        return Err("Empty command.".to_string());
    };
    if argv.len() > MAX_RESOURCE_COMMAND_TOKENS {
        return Err(format!(
            "A command may have at most {MAX_RESOURCE_COMMAND_TOKENS} words."
        ));
    }
    if let Some(refusal) = get_privilege_escalation_refusal(program) {
        return Err(refusal);
    }
    Ok(argv)
}

/// Why argv[0] asks for more privilege than the agent has, or `None`
/// (`getPrivilegeEscalationRefusal`).
pub fn get_privilege_escalation_refusal(program: &str) -> Option<String> {
    let folded = js_trim(program).to_lowercase();
    let base = folded.rsplit('/').next().unwrap_or(folded.as_str());
    if !PRIVILEGE_ESCALATION_PROGRAMS.contains(&base) {
        return None;
    }
    Some(format!(
        "\"{program}\" is not supported: the AI agent runs every command with its own permissions only, so drop {base} and run the command itself."
    ))
}

/// What a tool policy says about one command. Every caller - the server's tools, the enqueue
/// chokepoint and the agent - acts on this and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceCommandPolicyResult {
    pub tier: ResourceCommandTier,
    /// Why this tier; shown to the model and on approval cards.
    pub reason: String,
    /// argv[0]: `docker`, `pvesh`, `govc`, `ceph`, `db`, `systemctl`, ...
    pub program: String,
    /// argv WITHOUT the program, as the tool policy normalized it.
    pub args: Vec<String>,
    /// An audit label for what the command does: `ps`, `restart`, `vm.power`.
    pub verb: String,
    /// The command rendered for humans; round-trips through [`tokenize_resource_command`].
    pub display_command: String,
    /// The named objects a WRITE touches, in the canonical form the agent's protected targets
    /// and `ONEUPTIME_AI_WRITE_TARGETS` globs are compared with. Empty for reads, and for a write
    /// that names no object.
    pub targets: Vec<String>,
    /// A write nothing an operator configures may run unattended: always asks a person.
    pub requires_human: bool,
}

impl ResourceCommandPolicyResult {
    /// An allowed command's result: its program and arguments straight from `argv`.
    pub fn allowed(
        argv: &[String],
        tier: ResourceCommandTier,
        verb: impl Into<String>,
        reason: impl Into<String>,
        targets: Vec<String>,
        requires_human: bool,
    ) -> Self {
        Self {
            tier,
            reason: reason.into(),
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
            verb: verb.into(),
            display_command: render_resource_display_command(argv),
            targets,
            requires_human,
        }
    }

    /// A read: no target, nobody to ask.
    pub fn read(argv: &[String], verb: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::allowed(
            argv,
            ResourceCommandTier::Read,
            verb,
            reason,
            Vec::new(),
            false,
        )
    }
}

/// A Denied result for this argv, with the reason shown to the model (`deniedResult`).
pub fn denied_result(argv: &[String], reason: impl Into<String>) -> ResourceCommandPolicyResult {
    ResourceCommandPolicyResult {
        tier: ResourceCommandTier::Denied,
        reason: reason.into(),
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        verb: String::new(),
        display_command: render_resource_display_command(argv),
        targets: Vec::new(),
        requires_human: false,
    }
}

/// Words a shell would read back unchanged, so they need no quotes (`SHELL_SAFE_TOKEN`).
fn is_shell_safe_token(word: &str) -> bool {
    !word.is_empty()
        && word.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
                )
        })
}

/// Render an argv back to the one-line form humans read on approval cards and in the activity
/// feed (`renderResourceDisplayCommand`). Words that would not survive a shell split are
/// single-quoted, so the rendering round-trips through [`tokenize_resource_command`].
pub fn render_resource_display_command(argv: &[String]) -> String {
    argv.iter()
        .map(|word| {
            if word.is_empty() {
                "''".to_string()
            } else if utf16_len(word) <= MAX_COMMAND_LENGTH_CHARS && is_shell_safe_token(word) {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Does a target glob name this target (`globMatchesTarget`)? `*` matches any run of characters
/// (none included); everything else is compared exactly, case-sensitively, anchored at both
/// ends. A linear two-pointer scan, never a backtracking regex.
pub fn glob_matches_target(pattern: &str, target: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let target: Vec<char> = target.chars().collect();
    let mut pattern_index = 0usize;
    let mut target_index = 0usize;
    let mut last_wildcard: Option<usize> = None;
    let mut match_after_wildcard = 0usize;

    while let Some(&target_char) = target.get(target_index) {
        // The wildcard branch first: a target may hold a literal "*" too.
        match pattern.get(pattern_index) {
            Some('*') => {
                last_wildcard = Some(pattern_index);
                match_after_wildcard = target_index;
                pattern_index += 1;
            }
            Some(&pattern_char) if pattern_char == target_char => {
                pattern_index += 1;
                target_index += 1;
            }
            _ => match last_wildcard {
                Some(wildcard) => {
                    // Give the last wildcard one more character and retry from there.
                    pattern_index = wildcard + 1;
                    match_after_wildcard += 1;
                    target_index = match_after_wildcard;
                }
                None => return false,
            },
        }
    }
    // Trailing wildcards may absorb the empty remainder.
    while pattern.get(pattern_index) == Some(&'*') {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

/// Does an allowlist entry (tokenized, program included) name this argv
/// (`allowlistPatternMatches`)? Word by word: the same number of words, a pattern word that is
/// exactly `*` matches any one word, every other word must be equal, case-sensitively.
pub fn allowlist_pattern_matches(pattern_argv: &[String], argv: &[String]) -> bool {
    !pattern_argv.is_empty()
        && pattern_argv.len() == argv.len()
        && pattern_argv
            .iter()
            .zip(argv)
            .all(|(pattern, word)| pattern == ALLOWLIST_WILDCARD_TOKEN || pattern == word)
}

/// The remediation verdict for one command under a resource's settings
/// (`ResourceAutoExecutionVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceAutoExecutionVerdict {
    pub verdict: AutoExecutionVerdict,
    pub tier: ResourceCommandTier,
    pub reason: String,
    pub requires_human: bool,
}

/// The auto-execution ladder (`applyAutoExecutionLadder`): Denied never runs; a Read is
/// auto-approved; `requires_human` always asks (beating Bypass approval and the allowlist); a
/// SafeWrite is auto-approved; then Bypass approval, then the allowlist; otherwise a person
/// approves it.
pub fn apply_auto_execution_ladder(
    result: &ResourceCommandPolicyResult,
    allowlist_matched: bool,
    bypass_approval: bool,
) -> ResourceAutoExecutionVerdict {
    let reason = if result.reason.is_empty() {
        "no reason given".to_string()
    } else {
        result.reason.clone()
    };
    let verdict = |verdict, tier, reason: String, requires_human| ResourceAutoExecutionVerdict {
        verdict,
        tier,
        reason,
        requires_human,
    };
    match result.tier {
        ResourceCommandTier::Read => {
            return verdict(AutoExecutionVerdict::AutoApproved, result.tier, reason, false)
        }
        ResourceCommandTier::SafeWrite | ResourceCommandTier::RiskyWrite => {}
        ResourceCommandTier::Denied => {
            return verdict(
                AutoExecutionVerdict::Denied,
                ResourceCommandTier::Denied,
                format!("Denied by the resource command policy: {reason}. This command cannot run even with human approval."),
                false,
            )
        }
    }
    if result.requires_human {
        return verdict(
            AutoExecutionVerdict::RequiresApproval,
            result.tier,
            format!("Requires human approval: {reason}. Neither bypassing approvals nor the resource's allowlist applies to this command."),
            true,
        );
    }
    if result.tier == ResourceCommandTier::SafeWrite {
        return verdict(
            AutoExecutionVerdict::AutoApproved,
            result.tier,
            reason,
            false,
        );
    }
    if bypass_approval {
        return verdict(
            AutoExecutionVerdict::AutoApproved,
            result.tier,
            format!("Riskier change ({reason}) allowed without approval: the resource bypasses approvals."),
            false,
        );
    }
    if allowlist_matched {
        return verdict(
            AutoExecutionVerdict::AutoApproved,
            result.tier,
            "Matched the resource's command allowlist.".to_string(),
            false,
        );
    }
    verdict(
        AutoExecutionVerdict::RequiresApproval,
        result.tier,
        format!("Requires human approval: {reason}."),
        false,
    )
}

/// "a" -> `a`, ["a","b"] -> `a and b`, ["a","b","c"] -> `a, b and c` (`joinWords`).
pub fn join_words<S: AsRef<str>>(words: &[S]) -> String {
    match words {
        [] => String::new(),
        [only] => only.as_ref().to_string(),
        [rest @ .., last] => format!(
            "{} and {}",
            rest.iter()
                .map(AsRef::as_ref)
                .collect::<Vec<_>>()
                .join(", "),
            last.as_ref()
        ),
    }
}

/// The argv as owned words, for tests and callers holding `&str`s.
pub fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tokenizer_reads_quotes_and_refuses_what_a_shell_would_give_a_meaning() {
        assert_eq!(
            tokenize_resource_command("systemctl  status 'a b' \"c\\\"d\" e\\ f"),
            Ok(words(&["systemctl", "status", "a b", "c\"d", "e f"]))
        );
        assert_eq!(
            tokenize_resource_command("echo ''"),
            Ok(words(&["echo", ""]))
        );
        for (command, fragment) in [
            ("a | b", "a pipe (|)"),
            ("a; b", "a command separator (;)"),
            ("a & b", "a background or chaining operator (&)"),
            ("a > b", "an output redirect (>)"),
            ("a < b", "an input redirect (<)"),
            ("a `b`", "command substitution (`...`)"),
            ("a $(b)", "command substitution ($(...))"),
            ("a \"$(b)\"", "inside double quotes"),
        ] {
            let refusal = tokenize_resource_command(command).err().unwrap_or_default();
            assert!(refusal.contains(fragment), "{command}: {refusal}");
            assert!(refusal.contains(RESOURCE_SHELL_SYNTAX_RULE), "{command}");
        }
        assert_eq!(
            tokenize_resource_command("a 'b"),
            Err("Unbalanced quotes in the command.".to_string())
        );
        assert_eq!(
            tokenize_resource_command("   "),
            Err("Empty command.".to_string())
        );
        assert!(tokenize_resource_command("a\nb")
            .err()
            .unwrap_or_default()
            .contains("single line"));
        assert!(tokenize_resource_command("sudo systemctl restart nginx")
            .err()
            .unwrap_or_default()
            .contains("own permissions"));
        assert!(tokenize_resource_command("/usr/bin/doas x")
            .err()
            .unwrap_or_default()
            .contains("drop doas"));
        let long = format!("a {}", "b".repeat(MAX_COMMAND_LENGTH_CHARS));
        assert!(tokenize_resource_command(&long)
            .err()
            .unwrap_or_default()
            .contains("2000-character limit"));
        let many = vec!["w"; MAX_RESOURCE_COMMAND_TOKENS + 1].join(" ");
        assert!(tokenize_resource_command(&many)
            .err()
            .unwrap_or_default()
            .contains("at most 64 words"));
    }

    #[test]
    fn a_rendered_command_round_trips_through_the_tokenizer() {
        for argv in [
            words(&["systemctl", "status", "nginx"]),
            words(&["journalctl", "--since", "1 hour ago", "-n", "5"]),
            words(&["cat", "it's"]),
            words(&["x", ""]),
        ] {
            let shown = render_resource_display_command(&argv);
            assert_eq!(tokenize_resource_command(&shown), Ok(argv));
        }
    }

    #[test]
    fn a_glob_is_anchored_linear_and_case_sensitive() {
        assert!(glob_matches_target("web-*", "web-1"));
        assert!(glob_matches_target("*", ""));
        assert!(glob_matches_target("a*b*c", "aXXbYYc"));
        assert!(!glob_matches_target("a*b*c", "aXXbYY"));
        assert!(!glob_matches_target("Web", "web"));
        assert!(!glob_matches_target("*a*a*a*a*a*a*b", &"a".repeat(5000)));
    }

    #[test]
    fn the_ladder_never_runs_denied_and_always_asks_for_a_required_human() {
        let argv = words(&["systemctl", "restart", "sshd"]);
        let mut result = ResourceCommandPolicyResult::allowed(
            &argv,
            ResourceCommandTier::RiskyWrite,
            "restart",
            "restarts sshd.service",
            words(&["sshd.service"]),
            true,
        );
        let human = apply_auto_execution_ladder(&result, true, true);
        assert_eq!(human.verdict, AutoExecutionVerdict::RequiresApproval);
        assert!(human.requires_human);
        result.requires_human = false;
        assert_eq!(
            apply_auto_execution_ladder(&result, false, true).verdict,
            AutoExecutionVerdict::AutoApproved
        );
        assert_eq!(
            apply_auto_execution_ladder(&result, true, false).reason,
            "Matched the resource's command allowlist."
        );
        assert_eq!(
            apply_auto_execution_ladder(&result, false, false).verdict,
            AutoExecutionVerdict::RequiresApproval
        );
        let denied = denied_result(&argv, "no");
        assert_eq!(
            apply_auto_execution_ladder(&denied, true, true).verdict,
            AutoExecutionVerdict::Denied
        );
    }

    #[test]
    fn join_words_reads_as_a_sentence() {
        assert_eq!(join_words::<&str>(&[]), "");
        assert_eq!(join_words(&["a"]), "a");
        assert_eq!(join_words(&["a", "b"]), "a and b");
        assert_eq!(join_words(&["a", "b", "c"]), "a, b and c");

        // Tokenizer edge cases + ladder Read / SafeWrite / empty-reason branches.
        assert!(tokenize_resource_command("").is_err());
        assert!(tokenize_resource_command("echo \"a`b\"").is_err());
        assert_eq!(
            tokenize_resource_command("echo \"a\\nb\""),
            Ok(vec!["echo".to_string(), "a\\nb".to_string()])
        );
        let read_res = ResourceCommandPolicyResult {
            tier: ResourceCommandTier::Read,
            reason: String::new(),
            program: "uptime".to_string(),
            args: vec![],
            verb: "uptime".to_string(),
            display_command: "uptime".to_string(),
            targets: vec![],
            requires_human: false,
        };
        assert_eq!(
            apply_auto_execution_ladder(&read_res, false, false).verdict,
            AutoExecutionVerdict::AutoApproved
        );
        let safe_res = ResourceCommandPolicyResult {
            tier: ResourceCommandTier::SafeWrite,
            reason: "safe restart".to_string(),
            program: "systemctl".to_string(),
            args: vec!["restart".to_string(), "app".to_string()],
            verb: "restart".to_string(),
            display_command: "systemctl restart app".to_string(),
            targets: vec!["app".to_string()],
            requires_human: false,
        };
        assert_eq!(
            apply_auto_execution_ladder(&safe_res, false, false).verdict,
            AutoExecutionVerdict::AutoApproved
        );
    }
}
