//! Whether OneUptime AI may run a kubectl command with nobody asked, on a
//! cluster set up as it is (Node's `KubectlPolicy.tokenize`,
//! `evaluateCommand`, `evaluateForAutoExecution`, `matchesAllowlist` and
//! `getNamedObject`).
//!
//! A read and a safe write may; a riskier one only where the cluster bypasses
//! approvals or its allowlist names it, word by word. A write in a protected
//! namespace, a node drain, taint or patch never may, whatever the cluster
//! says.

use crate::kubectl_policy::{
    command_targets, evaluate_args, is_command_ai_may_run, js_trim, normalize_kind, parse_args,
    KubectlCommandTier, KubectlPolicyResult, NO_VERB_MESSAGE, SUBCOMMAND_VERBS,
};

/// The longest command, in UTF-16 units.
const MAX_COMMAND_LENGTH_CHARS: usize = 2000;
/// The most words of one.
const MAX_TOKENS: usize = 64;
/// The most entries of an allowlist that are read.
const MAX_ALLOWLIST_PATTERNS: usize = 100;
/// The longest entry, in UTF-16 units.
const MAX_ALLOWLIST_PATTERN_LENGTH: usize = 500;

/// The command split into words as a shell splits them, without a leading
/// "kubectl"; or why it is no one command (`tokenize`).
pub fn tokenize(command: &str) -> Result<Vec<String>, String> {
    let text = js_trim(command);
    if text.is_empty() {
        return Err("Empty command.".to_string());
    }
    if text.encode_utf16().count() > MAX_COMMAND_LENGTH_CHARS {
        return Err(format!(
            "Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."
        ));
    }
    if text.contains(['\n', '\r', '\0']) {
        return Err("A kubectl command must be a single line.".to_string());
    }
    let mut args: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') if c == '\'' => quote = None,
            Some('"') if c == '"' => quote = None,
            Some('"') if c == '\\' => {
                let escaped = chars.next_if(|next| matches!(next, '"' | '\\'));
                word.get_or_insert_default().push(escaped.unwrap_or(c));
            }
            Some(_) => word.get_or_insert_default().push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    // Quotes around nothing are a word of their own.
                    word.get_or_insert_default();
                }
                '\\' => {
                    let escaped = chars.next().unwrap_or(c);
                    word.get_or_insert_default().push(escaped);
                }
                ' ' | '\t' => args.extend(word.take()),
                c => word.get_or_insert_default().push(c),
            },
        }
    }
    if quote.is_some() {
        return Err("Unbalanced quotes in the command.".to_string());
    }
    args.extend(word);
    if args.len() > MAX_TOKENS {
        return Err(format!(
            "A kubectl command may have at most {MAX_TOKENS} arguments."
        ));
    }
    // The model may or may not write the binary's name; the agent adds it.
    if args
        .first()
        .is_some_and(|first| first.to_lowercase() == "kubectl")
    {
        args.remove(0);
    }
    if args.is_empty() {
        return Err(NO_VERB_MESSAGE.to_string());
    }
    Ok(args)
}

/// Judges a command as [`evaluate_args`] judges its words
/// (`evaluateCommand`).
pub fn evaluate_command(command: &str) -> KubectlPolicyResult {
    match tokenize(command) {
        Ok(args) => evaluate_args(&args),
        Err(reason) => KubectlPolicyResult {
            tier: KubectlCommandTier::Denied,
            reason,
            args: Vec::new(),
            verb: String::new(),
            display_command: js_trim(command).chars().take(200).collect(),
            namespace: None,
            protected_namespace: None,
            requires_human: false,
        },
    }
}

/// Why `command` may not run with nobody asked, on a cluster whose allowlist
/// is `allowlist` and that bypasses approvals or not; none when it may
/// (`evaluateForAutoExecution`).
pub fn refusal_unattended(
    command: &str,
    allowlist: &[String],
    bypasses_approval: bool,
) -> Option<String> {
    let result = evaluate_command(command);
    let reason = &result.reason;
    if result.tier == KubectlCommandTier::Denied {
        return Some(format!("Denied by the kubectl command policy: {reason}. This command cannot run even with human approval."));
    }
    if result.tier == KubectlCommandTier::Read {
        return None;
    }
    // Nothing set on the cluster lets OneUptime AI change these on its own.
    if let Some(namespace) = &result.protected_namespace {
        return Some(format!("Requires human approval: {reason}. Neither bypassing approvals nor the cluster's allowlist applies in {namespace}."));
    }
    if result.requires_human {
        return Some(format!("Requires human approval: {reason}. Neither bypassing approvals nor the cluster's allowlist applies to a node drain or taint, or to a patch of a Node."));
    }
    if result.tier == KubectlCommandTier::SafeWrite
        || bypasses_approval
        || is_allowlisted(&result.args, allowlist)
    {
        return None;
    }
    Some(format!("Requires human approval: {reason}."))
}

/// Whether an entry of `allowlist` names `args`, word by word
/// (`matchesAllowlist`). An entry the server would not save names nothing.
fn is_allowlisted(args: &[String], allowlist: &[String]) -> bool {
    allowlist
        .iter()
        .filter(|entry| !js_trim(entry).is_empty())
        .take(MAX_ALLOWLIST_PATTERNS)
        .filter_map(|entry| entry_words(entry))
        .any(|words| {
            words.len() == args.len()
                && words
                    .iter()
                    .zip(args)
                    .all(|(pattern, word)| word_matches(pattern, word))
        })
}

/// The words of an allowlist entry, or none when it can match no command that
/// runs (`readAllowlistEntry`).
fn entry_words(entry: &str) -> Option<Vec<String>> {
    if entry.encode_utf16().count() > MAX_ALLOWLIST_PATTERN_LENGTH {
        return None;
    }
    let words = tokenize(entry).ok().filter(|words| words.len() > 1)?;
    let parsed = parse_args(&words);
    let verb = parsed.positionals.first()?;
    // The verb and its subcommand decide what kind of change runs: neither
    // is ever a `*`, and kubectl reads both in lowercase only.
    let is_written_out =
        |word: &str| !word.contains(['*', ' ', '\t']) && word == word.to_lowercase();
    let subcommand = parsed.positionals.get(1);
    let names_a_command = is_written_out(verb)
        && is_command_ai_may_run(verb)
        && (!SUBCOMMAND_VERBS.contains(&verb.as_str())
            || match subcommand {
                Some(subcommand) => is_written_out(subcommand),
                None => !matches!(verb.as_str(), "rollout" | "set" | "create"),
            });
    (names_a_command && parsed.violation.is_none() && !parsed.overrides_objects()).then_some(words)
}

fn is_flag(word: &str) -> bool {
    word.starts_with('-') && word != "-"
}

/// Whether one word of an entry names one word of a command
/// (`allowlistTokenMatches`): a flag has to be spelled, and a `*` never
/// stands for more than a part of one word.
fn word_matches(pattern: &str, word: &str) -> bool {
    match (is_flag(pattern), is_flag(word)) {
        (false, false) => glob_matches_within(pattern, word),
        (true, true) => match (pattern.split_once('='), word.split_once('=')) {
            (Some((flag, pattern)), Some((named, value))) => {
                flag == named && glob_matches_within(pattern, value)
            }
            _ => pattern == word,
        },
        _ => false,
    }
}

/// `globWithinToken`: a `*` matches no white space.
fn glob_matches_within(pattern: &str, text: &str) -> bool {
    let patterns: Vec<&str> = js_trim(pattern).split_whitespace().collect();
    let pieces: Vec<&str> = js_trim(text).split_whitespace().collect();
    patterns.len() == pieces.len()
        && patterns
            .iter()
            .zip(&pieces)
            .all(|(pattern, piece)| glob_matches(pattern, piece))
}

/// `CommandPolicy.globMatches`: going back to the last `*` only, so no
/// pattern takes longer than its length times the text's.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let (pattern, text): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), text.chars().collect());
    let (mut at, mut read) = (0, 0);
    let mut last_wildcard: Option<(usize, usize)> = None;
    while read < text.len() {
        if pattern.get(at) == Some(&'*') {
            last_wildcard = Some((at, read));
            at += 1;
        } else if pattern.get(at) == Some(&text[read]) {
            at += 1;
            read += 1;
        } else if let Some((wildcard, from)) = last_wildcard {
            last_wildcard = Some((wildcard, from + 1));
            at = wildcard + 1;
            read = from + 1;
        } else {
            return false;
        }
    }
    pattern[at..].iter().all(|c| *c == '*')
}

/// The one object a command names (`KubectlNamedObject`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedObject {
    /// The verb kubectl runs, in lowercase.
    pub verb: String,
    /// The subcommand of `rollout` and `set`, in lowercase; empty otherwise.
    pub subcommand: String,
    /// Its kind as the command writes it: "deploy", "rollouts.argoproj.io".
    pub raw_kind: String,
    /// Its kind, in full and in lowercase: "deployment".
    pub kind: String,
    /// Its name.
    pub name: String,
}

/// The one object `args` names; none when it names several, selects them, or
/// names only a kind (`getNamedObject`).
pub fn named_object(args: &[String]) -> Option<NamedObject> {
    let parsed = parse_args(args);
    if parsed.violation.is_some() {
        return None;
    }
    let verb = parsed.positionals.first()?.to_lowercase();
    let selects = [
        "l",
        "selector",
        "field-selector",
        "all",
        "A",
        "all-namespaces",
    ]
    .iter()
    .any(|flag| parsed.flags.contains_key(*flag));
    if selects {
        return None;
    }
    let targets = command_targets(&verb, &parsed.positionals);
    let (kind, name) = targets.only_object()?;
    let subcommand = if SUBCOMMAND_VERBS.contains(&verb.as_str()) {
        parsed
            .positionals
            .get(1)
            .map(|word| word.to_lowercase())
            .unwrap_or_default()
    } else {
        String::new()
    };
    Some(NamedObject {
        raw_kind: kind.to_string(),
        kind: normalize_kind(kind),
        name: name.to_string(),
        verb,
        subcommand,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(command: &str) -> Vec<String> {
        tokenize(command).unwrap_or_default()
    }

    #[test]
    fn a_command_is_split_as_a_shell_splits_it() {
        assert_eq!(
            words(r#"kubectl set env deployment/web NOTE="a \"b\" \c" '' x\ y"#),
            [
                "set",
                "env",
                "deployment/web",
                "NOTE=a \"b\" \\c",
                "",
                "x y"
            ]
        );
        for (command, why) in [
            (" ", "Empty command."),
            ("KUBECTL", "The command names no kubectl verb."),
            (
                "get pods\n-n web",
                "A kubectl command must be a single line.",
            ),
            ("get 'pods", "Unbalanced quotes in the command."),
        ] {
            assert_eq!(tokenize(command), Err(why.to_string()), "{command}");
        }
    }

    #[test]
    fn a_riskier_change_runs_unattended_only_where_the_cluster_lets_it() {
        let image = "kubectl set image deployment/web app=shop:1.2 -n web";
        let refused = refusal_unattended(image, &[], false);
        assert!(
            refused
                .as_deref()
                .is_some_and(|why| why.starts_with("Requires human approval: ")),
            "{refused:?}"
        );
        assert_eq!(refusal_unattended(image, &[], true), None);
        assert_eq!(
            refusal_unattended("kubectl rollout undo deployment/web -n web", &[], false),
            None
        );
        // Nothing lets it change these on its own.
        for command in [
            "kubectl rollout restart deployment/dns -n kube-system",
            "kubectl drain node-1",
            "kubectl delete clusterrole admin",
        ] {
            assert!(
                refusal_unattended(command, &[command.to_string()], true).is_some(),
                "{command}"
            );
        }
    }

    #[test]
    fn an_allowlist_names_commands_word_by_word() {
        let image = "kubectl set image deployment/web app=shop:1.2 -n web";
        let allows = |entry: &str| refusal_unattended(image, &[entry.to_string()], false).is_none();
        assert!(allows("set image deployment/web app=* -n web"));
        assert!(allows("KUBECTL set image deployment/* app=shop:* -n *"));
        for entry in [
            // Another word, a flag that is not spelled, a `*` for the verb
            // or the subcommand, and a whole command in quotes.
            "set image deployment/web * -n web --record",
            "set image deployment/web app=* * web",
            "* image deployment/web app=* -n web",
            "set * deployment/web app=* -n web",
            "'set image deployment/web app=* -n web'",
            "set image deployment/api app=* -n web",
        ] {
            assert!(!allows(entry), "{entry}");
        }
    }

    #[test]
    fn the_one_object_a_command_names() {
        let named = |command: &str| {
            named_object(&words(command))
                .map(|object| (object.verb, object.subcommand, object.kind, object.name))
        };
        let of = |verb: &str, subcommand: &str, kind: &str, name: &str| {
            Some((
                verb.to_string(),
                subcommand.to_string(),
                kind.to_string(),
                name.to_string(),
            ))
        };
        assert_eq!(
            named("kubectl rollout undo deploy/web -n shop"),
            of("rollout", "undo", "deployment", "web")
        );
        assert_eq!(
            named("kubectl scale deployments web --replicas=3"),
            of("scale", "", "deployment", "web")
        );
        assert_eq!(
            named("kubectl set image deployment/web app=shop:1.2"),
            of("set", "image", "deployment", "web")
        );
        for command in [
            "kubectl delete pods -l app=web",
            "kubectl delete pod a b",
            "kubectl rollout restart deployment",
            "kubectl scale deployment web --all --replicas=1",
        ] {
            assert_eq!(named(command), None, "{command}");
        }
    }
}
