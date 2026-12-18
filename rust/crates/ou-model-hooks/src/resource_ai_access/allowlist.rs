//! A resource's or a cluster's AI command allowlist: the changes OneUptime AI may make there
//! without asking, written as commands with a `*` for each word that may vary. What a save
//! stores ([`normalize_for_write`]) and why an entry is refused ([`pattern_problem`],
//! [`kubectl_pattern_problem`]), in Node's words
//! (`ResourceAiAccessSettings.normalizeAllowlistForWrite`,
//! `ResourceCommandPolicy.describeAllowlistPatternProblem`,
//! `KubectlPolicy.describeAllowlistPatternProblem`), which the Dashboard's forms say too.
//!
//! An entry is one command, read the way an agent reads one: words, quotes and backslashes, and
//! nothing a shell would give a meaning of its own. It starts with a program of the resource's
//! agent and names what it does. A cloud account's entry is held to the Cloud AI agent's
//! catalog besides ([`super::cloud_catalog`]): one that names no change of it pre-approves
//! nothing, and is refused. Node held the other kinds' entries to their own programs' policies
//! the same way; those are not ported here, so an entry that is a command, but one that never
//! changes anything, is kept - where it pre-approves nothing.

use super::settings::Place;
use super::{cloud_catalog, AiResourceType};
use crate::js;
use ou_db_pg::DbError;
use serde_json::Value;

/// How many entries an allowlist holds at most (`RESOURCE_ALLOWLIST_MAX_PATTERNS`): what matches
/// a command against it reads no more.
pub const MAX_PATTERNS: usize = 50;

/// How long an entry is at most (`RESOURCE_ALLOWLIST_MAX_PATTERN_LENGTH`).
pub const MAX_PATTERN_LENGTH: usize = 500;

/// The word of an entry that stands for any one word of a command.
pub const WILDCARD: &str = "*";

/// How many words a command has at most (`MAX_RESOURCE_COMMAND_TOKENS`).
pub const MAX_COMMAND_WORDS: usize = 64;

/// How long a command is at most (`MAX_COMMAND_LENGTH_CHARS`).
pub const MAX_COMMAND_LENGTH: usize = 2000;

/// What a refusal of a shell's syntax says of the rule.
const SHELL_SYNTAX_RULE: &str = "pipes and redirects are not supported; run one command";

/// The programs that run a command as somebody else.
const PRIVILEGE_ESCALATION_PROGRAMS: [&str; 4] = ["sudo", "doas", "su", "pkexec"];

/// What a shell would make of `syntax`.
fn shell_syntax(syntax: &str) -> &'static str {
    match syntax {
        "|" => "a pipe (|)",
        ";" => "a command separator (;)",
        "&" => "a background or chaining operator (&)",
        ">" => "an output redirect (>)",
        "<" => "an input redirect (<)",
        "`" => "command substitution (`...`)",
        _ => "command substitution ($(...))",
    }
}

fn shell_syntax_problem(syntax: &str, in_double_quotes: bool) -> String {
    format!(
        "The command contains {}{}: {SHELL_SYNTAX_RULE}. Commands never run through a shell, so chaining, redirection and substitution are unavailable{}.",
        shell_syntax(syntax),
        if in_double_quotes {
            " inside double quotes"
        } else {
            ""
        },
        if in_double_quotes {
            ""
        } else {
            " \u{2014} quote the character (or put a backslash before it) if it is part of an argument"
        }
    )
}

/// Why `program` asks for more privilege than an agent has, if it does.
fn privilege_escalation_problem(program: &str) -> Option<String> {
    let folded = js::trim(program).to_lowercase();
    let base = folded.rsplit('/').next().unwrap_or_default();
    PRIVILEGE_ESCALATION_PROGRAMS.contains(&base).then(|| {
        format!(
            "\"{program}\" is not supported: the AI agent runs every command with its own permissions only, so drop {base} and run the command itself."
        )
    })
}

/// The words of `command`, its program first, split where a shell would split them - quotes
/// and backslashes, and nothing expanded - or why it is not one command an agent runs
/// (`tokenizeResourceCommand`).
pub fn read_command(command: &str) -> Result<Vec<String>, String> {
    let text = js::trim(command);
    if text.is_empty() {
        return Err("Empty command.".to_string());
    }
    if js::length(text) > MAX_COMMAND_LENGTH {
        return Err(format!(
            "Command exceeds the {MAX_COMMAND_LENGTH}-character limit."
        ));
    }
    if text.contains(['\n', '\r', '\0']) {
        return Err(format!(
            "A command must be a single line: {SHELL_SYNTAX_RULE}."
        ));
    }

    let mut words: Vec<String> = Vec::new();
    // The word being read, if one has begun: a pair of quotes begins one, an empty one too.
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut characters = text.chars().peekable();
    while let Some(c) = characters.next() {
        let next = characters.peek().copied();
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    word.get_or_insert_default().push(c);
                }
            }
            Some(_) => match c {
                '"' => quote = None,
                // Inside double quotes a backslash escapes only these.
                '\\' if matches!(next, Some('"' | '\\' | '$' | '`')) => {
                    word.get_or_insert_default().extend(next);
                    characters.next();
                }
                '`' => return Err(shell_syntax_problem("`", true)),
                '$' if next == Some('(') => return Err(shell_syntax_problem("$(", true)),
                _ => word.get_or_insert_default().push(c),
            },
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    word.get_or_insert_default();
                }
                '\\' if next.is_some() => {
                    word.get_or_insert_default().extend(next);
                    characters.next();
                }
                ' ' | '\t' => words.extend(word.take()),
                '|' | ';' | '&' | '>' | '<' | '`' => {
                    return Err(shell_syntax_problem(c.encode_utf8(&mut [0; 4]), false));
                }
                '$' if next == Some('(') => return Err(shell_syntax_problem("$(", false)),
                _ => word.get_or_insert_default().push(c),
            },
        }
    }
    if quote.is_some() {
        return Err("Unbalanced quotes in the command.".to_string());
    }
    words.extend(word);
    let Some(program) = words.first() else {
        return Err("Empty command.".to_string());
    };
    if words.len() > MAX_COMMAND_WORDS {
        return Err(format!(
            "A command may have at most {MAX_COMMAND_WORDS} words."
        ));
    }
    match privilege_escalation_problem(program) {
        Some(problem) => Err(problem),
        None => Ok(words),
    }
}

/// Why `pattern` can never pre-approve anything on a `kind` of resource, for the person writing
/// it, or `None` when it can.
pub fn pattern_problem(kind: AiResourceType, pattern: &str) -> Option<String> {
    let shown = js::trim(pattern);
    if shown.is_empty() {
        return Some("An allowlist entry cannot be blank.".to_string());
    }
    if js::length(pattern) > MAX_PATTERN_LENGTH {
        return Some(format!(
            "An allowlist entry can be at most {MAX_PATTERN_LENGTH} characters long."
        ));
    }
    let words = match read_command(pattern) {
        Ok(words) => words,
        Err(problem) => {
            return Some(format!(
                "\"{shown}\" cannot be read as one command: {problem}"
            ));
        }
    };
    let program = words.first().map(String::as_str).unwrap_or_default();
    if !kind.programs().contains(&program) {
        return Some(format!(
            "\"{shown}\" does not start with a program the {} runs ({}), so it can never match one of its commands.",
            kind.agent_name(),
            kind.programs().join(", ")
        ));
    }
    if words.len() < 3 {
        return Some(format!(
            "\"{shown}\" has fewer than two words after \"{program}\", so it can never name a change to pre-approve. Write out the full command, with a * for each word that may vary."
        ));
    }
    if words.get(1).is_some_and(|word| word == WILDCARD) {
        return Some(format!(
            "\"{shown}\" has a * where the command goes (right after \"{program}\"). A * stands for exactly one word, and that word decides what kind of change runs, so write it out."
        ));
    }
    let provider = cloud_catalog::Provider::of(kind)?;
    cloud_catalog::entry_problem(provider, &words, shown)
}

/// Why `pattern` can never pre-approve a change on a Kubernetes cluster, or `None` when it may.
/// The leading "kubectl" may be left out.
pub fn kubectl_pattern_problem(pattern: &str) -> Option<String> {
    let shown = js::trim(pattern);
    if shown.is_empty() {
        return Some("An allowlist entry cannot be blank.".to_string());
    }
    if js::length(pattern) > MAX_PATTERN_LENGTH {
        return Some(format!(
            "An allowlist entry can be at most {MAX_PATTERN_LENGTH} characters long."
        ));
    }
    let words = match read_command(pattern) {
        Ok(words) => words,
        Err(problem) => {
            return Some(format!(
                "\"{shown}\" cannot be read as one kubectl command: {problem}"
            ));
        }
    };
    let words = match words.split_first() {
        Some((program, rest)) if program.eq_ignore_ascii_case("kubectl") => rest,
        _ => words.as_slice(),
    };
    let Some((verb, objects)) = words.split_first() else {
        return Some(format!(
            "\"{shown}\" names no kubectl command: write out the command it pre-approves, such as \"kubectl set image deployment/web * -n web\"."
        ));
    };
    if verb.contains(js::is_space) {
        return Some(format!(
            "\"{shown}\" has quotes around several words where the kubectl verb goes, so they are read as one word (as in a pasted JSON list, or a full command in quotes). Write each entry on its own line without quotes or brackets, such as kubectl set image deployment/web * -n web."
        ));
    }
    if objects.is_empty() {
        return Some(format!(
            "\"{shown}\" is only one word after the optional \"kubectl\", so it could only match a one-word command, and a one-word command is never pre-approved (a read runs anyway; kubectl refuses a write verb with nothing to act on). Write out the full command it pre-approves, such as \"kubectl set image deployment/web * -n web\"."
        ));
    }
    verb.contains(WILDCARD).then(|| {
        format!(
            "\"{shown}\" has a * where the kubectl verb goes. A * stands for exactly one word, and the first word is the verb (the leading \"kubectl\" is optional and never needs a wildcard), so write the verb out, as in \"kubectl set image deployment/web * -n web\"."
        )
    })
}

/// What a value that is not a list of commands is told (`getAllowlistShapeHint`,
/// `KUBECTL_ALLOWLIST_SHAPE_HINT`).
pub fn shape_hint(place: Place) -> String {
    let Place::Resource(kind) = place else {
        return "The kubectl allowlist must be a JSON array of kubectl command patterns, for example [\"kubectl set image deployment/web * -n web\"].".to_string();
    };
    format!(
        "The AI command allowlist must be a JSON array of command patterns for this {}'s AI agent ({}), for example [\"{}\"].",
        kind.sentence_name(),
        kind.programs().join(", "),
        kind.allowlist_example()
    )
}

/// What JavaScript's `typeof` calls a value that is not text, and `null`.
fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) | Value::Object(_) => "object",
    }
}

/// What a write of an allowlist stores: no allowlist, or its entries, trimmed, each one the
/// AI agent of `place` could match - or why it is refused. A list written as JSON in a text is
/// read as the list.
pub fn normalize_for_write(place: Place, value: &Value) -> Result<Option<Vec<String>>, DbError> {
    let not_a_list = || DbError::BadData(shape_hint(place));
    let (list, words) = match place {
        Place::Resource(_) => (
            "AI command allowlist",
            "* stands for exactly one whole word.",
        ),
        Place::KubernetesCluster => (
            "kubectl allowlist",
            "* stands for exactly one word, and the leading \"kubectl\" is optional.",
        ),
    };
    let read_from_text;
    let value = match value {
        Value::Null => return Ok(None),
        Value::String(text) if js::trim(text).is_empty() => return Ok(None),
        Value::String(text) => {
            read_from_text = serde_json::from_str::<Value>(text).map_err(|_| not_a_list())?;
            &read_from_text
        }
        value => value,
    };
    let Value::Array(entries) = value else {
        return Err(not_a_list());
    };
    if entries.len() > MAX_PATTERNS {
        return Err(DbError::BadData(format!(
            "The {list} can hold at most {MAX_PATTERNS} patterns (got {}).",
            entries.len()
        )));
    }
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let position = format!("Pattern {} of the {list}", index + 1);
            let Some(entry_text) = entry.as_str() else {
                return Err(DbError::BadData(format!(
                    "{position} must be text (got {}). {}",
                    type_of(entry),
                    shape_hint(place)
                )));
            };
            // Stored trimmed, so it is judged as it will be read.
            let pattern = js::trim(entry_text);
            let problem = match place {
                Place::Resource(kind) => pattern_problem(kind, pattern),
                Place::KubernetesCluster => kubectl_pattern_problem(pattern),
            };
            match problem {
                None => Ok(pattern.to_string()),
                Some(problem) => {
                    let stop = if problem.ends_with('.') { "" } else { "." };
                    Err(DbError::BadData(format!(
                        "{position} cannot be used: {problem}{stop} Patterns are compared with the command word by word; {words}"
                    )))
                }
            }
        })
        .collect::<Result<Vec<String>, DbError>>()
        .map(Some)
}

/// A stored allowlist as what matches commands against it reads it: its entries that are text,
/// trimmed, without the blank ones; a list written as JSON in a text is read as the list, any
/// other text as its one entry, and anything else is empty (`readStoredAllowlist`).
pub fn read_stored(value: Option<&Value>) -> Vec<String> {
    let read_from_text;
    let value = match value {
        Some(Value::String(text)) => {
            read_from_text = serde_json::from_str::<Value>(text)
                .unwrap_or_else(|_| Value::Array(vec![Value::String(text.clone())]));
            Some(&read_from_text)
        }
        value => value,
    };
    let Some(Value::Array(entries)) = value else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(Value::as_str)
        .map(js::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HOST: Place = Place::Resource(AiResourceType::Host);
    const DOCKER: Place = Place::Resource(AiResourceType::DockerHost);

    fn refusal(place: Place, value: &Value) -> String {
        match normalize_for_write(place, value) {
            Err(DbError::BadData(message)) => message,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn words_are_split_as_a_shell_splits_them_and_nothing_is_expanded() {
        assert_eq!(
            read_command(r#"  docker exec 'a b' "c \"d\" \x" e\ f '' "$HOME"  "#),
            Ok(["docker", "exec", "a b", "c \"d\" \\x", "e f", "", "$HOME"]
                .map(str::to_string)
                .to_vec())
        );
        assert_eq!(read_command("\t"), Err("Empty command.".to_string()));
        // A backslash at the very end is a word's own.
        assert_eq!(
            read_command("db ping\\"),
            Ok(["db", "ping\\"].map(str::to_string).to_vec())
        );
    }

    #[test]
    fn a_write_stores_its_entries_trimmed_or_none() {
        for none in [json!(null), json!(""), json!("  ")] {
            assert!(
                matches!(normalize_for_write(HOST, &none), Ok(None)),
                "{none}"
            );
        }
        for list in [
            json!([" systemctl restart nginx "]),
            json!("[\"systemctl restart nginx\"]"),
        ] {
            assert!(
                matches!(normalize_for_write(HOST, &list), Ok(Some(entries)) if entries == ["systemctl restart nginx"]),
                "{list}"
            );
        }
        assert!(
            matches!(normalize_for_write(HOST, &json!([])), Ok(Some(entries)) if entries.is_empty())
        );
    }

    #[test]
    fn a_write_that_is_no_list_of_commands_says_what_one_is() {
        let hint = "The AI command allowlist must be a JSON array of command patterns for this Docker host's AI agent (docker), for example [\"docker stop web\"].";
        for value in [
            json!("docker stop web"),
            json!({"a": 1}),
            json!(3),
            json!(true),
        ] {
            assert_eq!(refusal(DOCKER, &value), hint, "{value}");
        }
        assert_eq!(
            refusal(DOCKER, &json!(["docker stop web", 4])),
            format!("Pattern 2 of the AI command allowlist must be text (got number). {hint}")
        );
        assert_eq!(
            refusal(DOCKER, &json!(vec!["docker stop web"; 51])),
            "The AI command allowlist can hold at most 50 patterns (got 51)."
        );
        assert_eq!(
            refusal(DOCKER, &json!(["ls -la /"])),
            "Pattern 1 of the AI command allowlist cannot be used: \"ls -la /\" does not start with a program the Docker AI agent runs (docker), so it can never match one of its commands. Patterns are compared with the command word by word; * stands for exactly one whole word."
        );
    }

    #[test]
    fn a_kubectl_entry_names_its_verb_and_what_it_acts_on() {
        for valid in [
            "kubectl set image deployment/web * -n web",
            "rollout restart deployment/web -n web",
            "Kubectl scale deployment/web --replicas *",
        ] {
            assert_eq!(kubectl_pattern_problem(valid), None, "{valid}");
        }
        for (entry, words) in [
            (" ", "cannot be blank"),
            ("kubectl", "names no kubectl command"),
            ("kubectl drain", "is only one word after the optional"),
            (
                "'kubectl delete pod web' now",
                "has quotes around several words",
            ),
            ("kubectl * pod web", "has a * where the kubectl verb goes"),
            (
                "kubectl get pods | wc",
                "cannot be read as one kubectl command",
            ),
        ] {
            assert!(
                kubectl_pattern_problem(entry).is_some_and(|problem| problem.contains(words)),
                "{entry}: {:?}",
                kubectl_pattern_problem(entry)
            );
        }
        assert_eq!(
            refusal(Place::KubernetesCluster, &json!(["scale"])),
            "Pattern 1 of the kubectl allowlist cannot be used: \"scale\" is only one word after the optional \"kubectl\", so it could only match a one-word command, and a one-word command is never pre-approved (a read runs anyway; kubectl refuses a write verb with nothing to act on). Write out the full command it pre-approves, such as \"kubectl set image deployment/web * -n web\". Patterns are compared with the command word by word; * stands for exactly one word, and the leading \"kubectl\" is optional."
        );
    }

    #[test]
    fn a_stored_allowlist_is_read_as_its_matcher_reads_it() {
        assert_eq!(
            read_stored(Some(&json!([" a b ", "", 4, "c"]))),
            ["a b", "c"]
        );
        assert_eq!(read_stored(Some(&json!("[\"a b\"]"))), ["a b"]);
        assert_eq!(read_stored(Some(&json!("a b"))), ["a b"]);
        assert!(read_stored(Some(&json!("{}"))).is_empty());
        assert!(read_stored(Some(&Value::Null)).is_empty());
        assert!(read_stored(None).is_empty());
    }
}
