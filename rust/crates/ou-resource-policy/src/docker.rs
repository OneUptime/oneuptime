//! The docker CLI grammar the docker-engine and docker-swarm command policies share (Node's
//! `DockerCliGrammar.ts`): how the docker CLI (cobra + pflag) finds the command in an argv and
//! parses its flags, the engine's read commands both profiles allow, the commands neither ever
//! allows, and the value checks every command uses.
//!
//! The agent spawns the docker CLI with the argv this grammar read, so the grammar has to see the
//! SAME command, flags and positionals docker will see:
//! - The command is picked before any flag is read. docker's global flags (`-H`, `--context`,
//!   `--config`, `--tls*`, ...) exist only before the command and would point the CLI at another
//!   engine or credential store, so ANY word that starts with `-` before the command (and before
//!   a command group's subcommand) is refused.
//! - `--flag=value` carries its value inline; `--flag value` takes the next word only when the
//!   flag takes a value; a switch never takes the next word, and its `=value` is read like Go's
//!   `strconv.ParseBool`.
//! - `-abc` is a cluster of one-letter flags read letter by letter, until a letter that takes a
//!   value: `=x`, the rest of the word, or the next word.
//! - `--` ends the flags, and so does the first positional of a command that stops reading flags
//!   there (docker top).
//!
//! On top of the CLI's own rules, fail-closed ones: a flag not listed for the command is Denied; a
//! flag written twice is Denied unless docker appends its values (`--filter`); values are checked
//! against exactly what they must be; and `--format` is `json` (or `table` for lists), never a Go
//! template, which could print a container's environment unlabelled.

use crate::core::{
    denied_result, render_resource_display_command, utf16_len, ResourceCommandPolicyResult,
    MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS,
};
use crate::types::ResourceCommandTier;

// ---- Flags ------------------------------------------------------------------

/// Whether a flag takes a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DockerFlagKind {
    /// A switch: never takes the next word (`-a`, `--all`, `--all=false`).
    Bool,
    /// Always takes a value: `-n 5`, `-n5`, `-n=5`, `--last 5`, `--last=5`.
    Value,
}

/// One flag a command has.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DockerFlagSpec {
    /// The long name, without dashes: `all`, `tail`, `no-stream`.
    pub name: &'static str,
    /// The one-letter shorthand the real CLI defines for it, if any.
    pub shorthand: Option<char>,
    pub kind: DockerFlagKind,
    /// Other long spellings the CLI accepts for the same flag (`time` for `timeout`).
    pub aliases: &'static [&'static str],
    /// docker appends every use (`--filter`); any other flag may be given once.
    pub repeatable: bool,
    /// Set when docker has the flag but OneUptime AI may never use it: the tail of the reason,
    /// after "the --x flag ".
    pub refusal: Option<&'static str>,
}

impl DockerFlagSpec {
    pub(crate) const fn switch(name: &'static str, shorthand: Option<char>) -> Self {
        Self {
            name,
            shorthand,
            kind: DockerFlagKind::Bool,
            aliases: &[],
            repeatable: false,
            refusal: None,
        }
    }

    pub(crate) const fn value(name: &'static str, shorthand: Option<char>) -> Self {
        Self {
            name,
            shorthand,
            kind: DockerFlagKind::Value,
            aliases: &[],
            repeatable: false,
            refusal: None,
        }
    }

    pub(crate) const fn refused(self, refusal: &'static str) -> Self {
        Self {
            refusal: Some(refusal),
            ..self
        }
    }
}

/// The words after the command path, read.
#[derive(Debug, Clone, Default)]
pub(crate) struct DockerParsedArgs {
    pub positionals: Vec<String>,
    /// Each flag's values in the order given, keyed by its long name. A switch's value is
    /// `true` or `false` (after ParseBool).
    values: Vec<(&'static str, Vec<String>)>,
}

impl DockerParsedArgs {
    /// Every value a flag was given, by its long name.
    pub(crate) fn values(&self, name: &str) -> &[String] {
        self.values
            .iter()
            .find(|(flag, _)| *flag == name)
            .map_or(&[][..], |(_, values)| values.as_slice())
    }

    /// The flag's value (flags other than --filter are given at most once).
    pub(crate) fn value(&self, name: &str) -> Option<&str> {
        self.values(name).last().map(String::as_str)
    }

    /// A switch that is on: given, and not `=false`.
    pub(crate) fn switch_on(&self, name: &str) -> bool {
        self.value(name) == Some("true")
    }
}

/// The long spellings of docker's global flags, which never follow the command.
const GLOBAL_LONG_FLAGS: &[&str] = &[
    "host",
    "context",
    "config",
    "tls",
    "tlscacert",
    "tlscert",
    "tlskey",
    "tlsverify",
    "debug",
    "log-level",
    "version",
];

const GLOBAL_SHORT_FLAGS: &[&str] = &["H", "c", "D", "l", "v"];

pub(crate) const DOCKER_GLOBAL_FLAG_RULE: &str = "docker's global flags (-H/--host, -c/--context, --config, --tls*, -D/--debug, -l/--log-level) are never allowed: the agent always talks to its own engine with its own settings";

/// Go's `strconv.ParseBool`, which pflag reads a switch's `=value` with.
fn parse_go_bool(value: &str) -> Option<bool> {
    match value {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

fn find_long_flag<'a>(flags: &'a [DockerFlagSpec], name: &str) -> Option<&'a DockerFlagSpec> {
    flags
        .iter()
        .find(|flag| flag.name == name || flag.aliases.contains(&name))
}

fn find_short_flag(flags: &[DockerFlagSpec], letter: &str) -> Option<DockerFlagSpec> {
    flags
        .iter()
        .find(|flag| {
            flag.shorthand
                .is_some_and(|short| short.to_string() == letter)
        })
        .copied()
}

/// `-a/--all, --no-trunc, -f/--filter VALUE`: the flags a command allows.
pub(crate) fn describe_allowed_docker_flags(flags: &[DockerFlagSpec]) -> String {
    let allowed: Vec<String> = flags
        .iter()
        .filter(|flag| flag.refusal.is_none())
        .map(|flag| {
            let long = format!("--{}", flag.name);
            let written = match flag.shorthand {
                Some(short) => format!("-{short}/{long}"),
                None => long,
            };
            if flag.kind == DockerFlagKind::Value {
                format!("{written} VALUE")
            } else {
                written
            }
        })
        .collect();
    if allowed.is_empty() {
        "none".to_string()
    } else {
        allowed.join(", ")
    }
}

fn describe_unknown_flag(
    shown: &str,
    bare_name: &str,
    is_short: bool,
    command: &str,
    flags: &[DockerFlagSpec],
) -> String {
    let is_global = if is_short {
        GLOBAL_SHORT_FLAGS.contains(&bare_name)
    } else {
        GLOBAL_LONG_FLAGS.contains(&bare_name) || bare_name.starts_with("tls")
    };
    let allowed = format!(
        "flags {command} allows: {}",
        describe_allowed_docker_flags(flags)
    );
    if is_global {
        return format!("the {shown} flag is not allowed: {DOCKER_GLOBAL_FLAG_RULE} ({allowed})");
    }
    format!("the {shown} flag is not one OneUptime AI may use with {command} ({allowed})")
}

/// The character at `index` of `text`, as JavaScript's `charAt` reads the BMP text docker words
/// are.
fn js_char_at(text: &str, index: usize) -> Option<char> {
    text.chars().nth(index)
}

/// Parse the words after the command path exactly the way pflag would (`parseDockerFlags`).
/// Stops at the first problem.
pub(crate) fn parse_docker_flags(
    words: &[String],
    flags: &[DockerFlagSpec],
    command: &str,
    interspersed: bool,
) -> Result<DockerParsedArgs, String> {
    let mut parsed = DockerParsedArgs::default();
    let mut flags_ended = false;

    // Records one value; why it cannot be recorded, if it cannot.
    let record = |parsed: &mut DockerParsedArgs,
                  flag: &DockerFlagSpec,
                  raw: String,
                  shown: &str|
     -> Result<(), String> {
        let value = if flag.kind == DockerFlagKind::Bool {
            match parse_go_bool(&raw) {
                Some(true) => "true".to_string(),
                Some(false) => "false".to_string(),
                None => {
                    return Err(format!(
                        "the {shown} flag is a switch: write it alone (or =true / =false), not with \"{raw}\""
                    ))
                }
            }
        } else {
            raw
        };
        match parsed.values.iter_mut().find(|(name, _)| *name == flag.name) {
            Some(_) if !flag.repeatable => Err(format!(
                "the {shown} flag is given more than once: docker keeps only the last value, so write it once"
            )),
            Some((_, existing)) => {
                existing.push(value);
                Ok(())
            }
            None => {
                parsed.values.push((flag.name, vec![value]));
                Ok(())
            }
        }
    };

    let mut index = 0usize;
    while let Some(word) = words.get(index) {
        // pflag: "", "-" and anything not starting with "-" are positionals.
        if flags_ended || utf16_len(word) < 2 || !word.starts_with('-') {
            parsed.positionals.push(word.clone());
            if !interspersed {
                flags_ended = true;
            }
            index += 1;
            continue;
        }
        if word == "--" {
            flags_ended = true;
            index += 1;
            continue;
        }

        if let Some(body) = word.strip_prefix("--") {
            if body.starts_with('-') || body.starts_with('=') {
                return Err(format!("\"{word}\" is not valid flag syntax"));
            }
            let equals = body.find('=');
            let name = equals.map_or(body, |at| &body[..at]);
            let shown = format!("--{name}");
            let Some(flag) = find_long_flag(flags, name).copied() else {
                return Err(describe_unknown_flag(&shown, name, false, command, flags));
            };
            if let Some(refusal) = flag.refusal {
                return Err(format!("the {shown} flag {refusal}"));
            }
            let value = if let Some(at) = equals {
                body[at + 1..].to_string()
            } else if flag.kind == DockerFlagKind::Bool {
                "true".to_string()
            } else if let Some(next) = words.get(index + 1) {
                index += 1;
                next.clone()
            } else {
                return Err(format!("the {shown} flag needs a value"));
            };
            record(&mut parsed, &flag, value, &shown)?;
            index += 1;
            continue;
        }

        // "-abc": a cluster of one-letter flags, read letter by letter like pflag.
        let mut rest: String = word.chars().skip(1).collect();
        while let Some(letter) = js_char_at(&rest, 0) {
            let letter = letter.to_string();
            let shown = if *word == format!("-{letter}") || word.starts_with(&format!("-{letter}="))
            {
                format!("-{letter}")
            } else {
                format!("-{letter} (in \"{word}\")")
            };
            let Some(flag) = find_short_flag(flags, &letter) else {
                return Err(describe_unknown_flag(&shown, &letter, true, command, flags));
            };
            if let Some(refusal) = flag.refusal {
                return Err(format!("the {shown} flag {refusal}"));
            }
            let rest_len = utf16_len(&rest);
            let value = if rest_len > 2 && js_char_at(&rest, 1) == Some('=') {
                // "-n=5" (and "-a=false")
                let value: String = rest.chars().skip(2).collect();
                rest.clear();
                value
            } else if flag.kind == DockerFlagKind::Bool {
                // "-aq": the next letter is another flag.
                rest = rest.chars().skip(1).collect();
                "true".to_string()
            } else if rest_len > 1 {
                // "-n5"
                let value: String = rest.chars().skip(1).collect();
                rest.clear();
                value
            } else if let Some(next) = words.get(index + 1) {
                // "-n 5"
                index += 1;
                rest.clear();
                next.clone()
            } else {
                return Err(format!("the {shown} flag needs a value"));
            };
            record(&mut parsed, &flag, value, &shown)?;
        }
        index += 1;
    }
    Ok(parsed)
}

// ---- Values -----------------------------------------------------------------

fn is_word_of(word: &str, max_rest: usize, rest: impl Fn(u8) -> bool) -> bool {
    let bytes = word.as_bytes();
    match bytes.split_first() {
        Some((first, tail)) => {
            first.is_ascii_alphanumeric() && tail.len() <= max_rest && tail.iter().all(|b| rest(*b))
        }
        None => false,
    }
}

/// A container, network, volume, service, task, node or stack: a name docker accepts, or an id
/// (or a hex prefix of one). ASCII only.
pub(crate) fn is_docker_object_name(word: &str) -> bool {
    is_word_of(word, 254, |b| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
    })
}

/// An image reference, checked loosely: never a flag, a space or a template.
pub(crate) fn is_docker_image_reference(word: &str) -> bool {
    is_word_of(word, 254, |b| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'/' | b'@' | b'+' | b'-')
    })
}

/// Why one of these words is not a name of this kind, or `None` when all are.
pub(crate) fn find_bad_docker_name(
    words: &[String],
    kind: &str,
    is_valid: fn(&str) -> bool,
) -> Option<String> {
    words.iter().find(|word| !is_valid(word)).map(|word| {
        format!("\"{word}\" is not a {kind} name or id docker accepts (letters, digits, \"_\", \".\" and \"-\", starting with a letter or digit)")
    })
}

fn is_digits(word: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_digit())
}

/// A whole number 0..max written in plain digits (no sign, no spaces, at most nine), or `None`.
pub(crate) fn parse_docker_count(value: &str, max: u64) -> Option<u64> {
    if !is_digits(value, 1, 9) {
        return None;
    }
    value.parse::<u64>().ok().filter(|count| *count <= max)
}

/// One `[0-9]{1,9}(?:\.[0-9]{1,9})?(?:ns|us|ms|s|m|h)` part at the start of `text`: its number,
/// its unit and the rest.
fn go_duration_part(text: &str) -> Option<(&str, &str, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let mut end = digits;
    if text.as_bytes().get(end) == Some(&b'.') {
        let fraction = text
            .get(end + 1..)?
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if !(1..=9).contains(&fraction) {
            return None;
        }
        end += 1 + fraction;
    }
    let number = text.get(..end)?;
    let rest = text.get(end..)?;
    let unit_len = if ["ns", "us", "ms"].iter().any(|unit| rest.starts_with(unit)) {
        2
    } else if rest.starts_with(['s', 'm', 'h']) {
        1
    } else {
        return None;
    };
    Some((number, rest.get(..unit_len)?, rest.get(unit_len..)?))
}

/// `GO_DURATION_REGEX`: one to six parts, `90s`, `1h30m`, `1.5h`.
fn go_duration_parts(value: &str) -> Option<Vec<(&str, &str)>> {
    let mut parts = Vec::new();
    let mut rest = value;
    while !rest.is_empty() {
        let (number, unit, after) = go_duration_part(rest)?;
        parts.push((number, unit));
        rest = after;
    }
    (1..=6).contains(&parts.len()).then_some(parts)
}

/// `DATE_TIME_REGEX`: an RFC 3339 date or date-time docker's --since/--until accepts.
fn is_date_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    let digits_at = |from: usize, count: usize| {
        bytes
            .get(from..from + count)
            .is_some_and(|run| run.iter().all(u8::is_ascii_digit))
    };
    if !(digits_at(0, 4)
        && bytes.get(4) == Some(&b'-')
        && digits_at(5, 2)
        && bytes.get(7) == Some(&b'-')
        && digits_at(8, 2))
    {
        return false;
    }
    let mut at = 10;
    if at == bytes.len() {
        return true;
    }
    if bytes.get(at) != Some(&b'T') || !digits_at(at + 1, 2) || bytes.get(at + 3) != Some(&b':') {
        return false;
    }
    if !digits_at(at + 4, 2) {
        return false;
    }
    at += 6;
    if bytes.get(at) == Some(&b':') {
        if !digits_at(at + 1, 2) {
            return false;
        }
        at += 3;
        if bytes.get(at) == Some(&b'.') {
            let fraction = bytes.get(at + 1..).map_or(0, |rest| {
                rest.iter().take_while(|b| b.is_ascii_digit()).count()
            });
            if !(1..=9).contains(&fraction) {
                return false;
            }
            at += 1 + fraction;
        }
    }
    match bytes.get(at) {
        None => true,
        Some(b'Z') => at + 1 == bytes.len(),
        Some(b'+' | b'-') => {
            if !digits_at(at + 1, 2) {
                return false;
            }
            let mut zone = at + 3;
            if bytes.get(zone) == Some(&b':') {
                zone += 1;
            }
            digits_at(zone, 2) && zone + 2 == bytes.len()
        }
        Some(_) => false,
    }
}

/// `UNIX_TIME_REGEX`: a Unix timestamp in seconds (2001 onwards), optionally with a fraction.
fn is_unix_time(value: &str) -> bool {
    match value.split_once('.') {
        Some((seconds, fraction)) => is_digits(seconds, 10, 10) && is_digits(fraction, 1, 9),
        None => is_digits(value, 10, 10),
    }
}

/// A --since / --until value: a relative duration, an RFC 3339 date or date-time, or a Unix
/// timestamp. Never empty, and never `0` (the epoch).
pub(crate) fn is_docker_time_value(value: &str) -> bool {
    !value.is_empty()
        && utf16_len(value) <= 64
        && (go_duration_parts(value).is_some() || is_date_time(value) || is_unix_time(value))
}

/// A Go duration (`isGoDuration`), `0` included.
pub(crate) fn is_go_duration(value: &str) -> bool {
    utf16_len(value) <= 64 && (value == "0" || go_duration_parts(value).is_some())
}

/// A relative --since / --until value in seconds, or `None` when it is not one.
pub(crate) fn parse_docker_relative_time_seconds(value: &str) -> Option<f64> {
    if !is_docker_time_value(value) {
        return None;
    }
    let parts = go_duration_parts(value)?;
    Some(parts.iter().fold(0.0, |seconds, (number, unit)| {
        let unit_seconds = match *unit {
            "ns" => 1e-9,
            "us" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => 0.0,
        };
        seconds + number.parse::<f64>().unwrap_or(0.0) * unit_seconds
    }))
}

/// `MEMORY_SIZE_REGEX`: digits, an optional fraction, an optional k/m/g/t (with an optional
/// `i`) and an optional `b`: `512m`, `1g`, `1.5GiB`, `536870912`.
pub(crate) fn is_docker_memory_size(value: &str) -> bool {
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=15).contains(&digits) {
        return false;
    }
    let mut rest = &value[digits..];
    if let Some(after) = rest.strip_prefix('.') {
        let fraction = after.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=6).contains(&fraction) {
            return false;
        }
        rest = &after[fraction..];
    }
    if let Some(after) = rest.strip_prefix(['k', 'K', 'm', 'M', 'g', 'G', 't', 'T']) {
        rest = after.strip_prefix(['i', 'I']).unwrap_or(after);
    }
    rest = rest.strip_prefix(['b', 'B']).unwrap_or(rest);
    rest.is_empty()
}

/// `CPU_COUNT_REGEX`: a number of CPUs, `0.5`, `2`, `1.25`.
pub(crate) fn is_docker_cpu_count(value: &str) -> bool {
    match value.split_once('.') {
        Some((whole, fraction)) => is_digits(whole, 1, 4) && is_digits(fraction, 1, 3),
        None => is_digits(value, 1, 4),
    }
}

/// `DOCKER_FILTER_REGEX`: `KEY=VALUE`, as docker's filter parser requires.
fn is_docker_filter(filter: &str) -> bool {
    let bytes = filter.as_bytes();
    let Some(first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let key_rest = bytes
        .iter()
        .skip(1)
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        .count();
    key_rest <= 63 && bytes.get(1 + key_rest) == Some(&b'=')
}

/// Why a --filter value is unusable, or `None` when every one is `KEY=VALUE`.
pub(crate) fn find_bad_docker_filter(parsed: &DockerParsedArgs) -> Option<String> {
    parsed
        .values("filter")
        .iter()
        .find(|filter| !is_docker_filter(filter) || utf16_len(filter) > 256)
        .map(|filter| {
            format!("--filter takes KEY=VALUE (e.g. --filter status=exited or --filter name=web), not \"{filter}\"")
        })
}

/// Why --format is unusable, or `None` when it is absent or one of `allowed`.
pub(crate) fn find_bad_docker_format(
    parsed: &DockerParsedArgs,
    allowed: &[&str],
) -> Option<String> {
    let format = parsed.value("format")?;
    if allowed.contains(&format) {
        return None;
    }
    let choices = allowed
        .iter()
        .map(|choice| format!("\"{choice}\""))
        .collect::<Vec<_>>()
        .join(" or ");
    Some(format!("--format may only be {choices} (or left out), not \"{format}\": Go templates are not allowed, since one can print a container's environment unlabelled"))
}

// ---- Command paths ----------------------------------------------------------

/// The canonical name of a subcommand of a group docker reads one by one, or `None` when the
/// word is not a group (`SUBCOMMAND_GROUPS`). Inner `None`: a subcommand not listed, looked up
/// as written and refused.
fn subcommand_of(group: &str, subcommand: &str) -> Option<Option<&'static str>> {
    let canonical = match group {
        "container" => match subcommand {
            "ls" | "list" | "ps" => Some("ls"),
            "inspect" => Some("inspect"),
            "logs" => Some("logs"),
            "stats" => Some("stats"),
            "top" => Some("top"),
            "port" => Some("port"),
            "diff" => Some("diff"),
            "restart" => Some("restart"),
            "start" => Some("start"),
            "unpause" => Some("unpause"),
            "stop" => Some("stop"),
            "kill" => Some("kill"),
            "pause" => Some("pause"),
            "update" => Some("update"),
            "rm" | "remove" => Some("rm"),
            _ => None,
        },
        "image" => match subcommand {
            "ls" | "list" => Some("ls"),
            "inspect" => Some("inspect"),
            "rm" | "remove" | "rmi" => Some("rm"),
            _ => None,
        },
        "network" | "volume" => match subcommand {
            "ls" | "list" => Some("ls"),
            "inspect" => Some("inspect"),
            "rm" | "remove" => Some("rm"),
            _ => None,
        },
        "system" => match subcommand {
            "df" => Some("df"),
            "info" => Some("info"),
            "events" => Some("events"),
            _ => None,
        },
        "service" => match subcommand {
            "ls" | "list" => Some("ls"),
            "ps" => Some("ps"),
            "inspect" => Some("inspect"),
            "logs" => Some("logs"),
            "update" => Some("update"),
            "rollback" => Some("rollback"),
            "scale" => Some("scale"),
            "rm" | "remove" => Some("rm"),
            _ => None,
        },
        "node" => match subcommand {
            "ls" | "list" => Some("ls"),
            "ps" => Some("ps"),
            "inspect" => Some("inspect"),
            "update" => Some("update"),
            "rm" | "remove" => Some("rm"),
            _ => None,
        },
        "stack" => match subcommand {
            "ls" | "list" => Some("ls"),
            "ps" => Some("ps"),
            "services" => Some("services"),
            "deploy" | "up" => Some("deploy"),
            "rm" | "remove" | "down" => Some("rm"),
            _ => None,
        },
        _ => return None,
    };
    Some(canonical)
}

/// The command an argv names (`DockerCommandPath`).
#[derive(Debug, Clone)]
pub(crate) struct DockerCommandPath {
    /// The canonical path (`ps`, `container ls`, `service update`), or the group alone when no
    /// subcommand was written.
    pub path: String,
    pub group: Option<String>,
    /// How the command was written, for messages: `container list`.
    pub written: String,
    /// The words after the command path, for the flag parser.
    pub rest: Vec<String>,
    /// Set when no command can be read.
    pub problem: Option<String>,
}

/// Find the command in an argv whose first word is `docker` (`resolveDockerCommandPath`).
pub(crate) fn resolve_docker_command_path(words: &[String]) -> DockerCommandPath {
    let rest_from = |from: usize| words.get(from..).unwrap_or_default().to_vec();
    let Some(first) = words.get(1) else {
        return DockerCommandPath {
            path: String::new(),
            group: None,
            written: String::new(),
            rest: Vec::new(),
            problem: Some(
                "a docker command must name what to run after \"docker\" (e.g. docker ps)"
                    .to_string(),
            ),
        };
    };
    if first.starts_with('-') && utf16_len(first) > 1 {
        return DockerCommandPath {
            path: String::new(),
            group: None,
            written: first.clone(),
            rest: rest_from(2),
            problem: Some(format!("\"{first}\" comes before the docker command: {DOCKER_GLOBAL_FLAG_RULE}. Write the command right after \"docker\" (e.g. docker ps)")),
        };
    }
    if subcommand_of(first, "").is_none() {
        return DockerCommandPath {
            path: first.clone(),
            group: None,
            written: first.clone(),
            rest: rest_from(2),
            problem: None,
        };
    }
    let Some(second) = words.get(2) else {
        return DockerCommandPath {
            path: first.clone(),
            group: Some(first.clone()),
            written: first.clone(),
            rest: Vec::new(),
            problem: Some(format!(
                "docker {first} needs a subcommand (e.g. docker {first} ls)"
            )),
        };
    };
    if second.starts_with('-') && utf16_len(second) > 1 {
        return DockerCommandPath {
            path: first.clone(),
            group: Some(first.clone()),
            written: format!("{first} {second}"),
            rest: rest_from(3),
            problem: Some(format!("\"{second}\" comes before the docker {first} subcommand: write the subcommand right after \"docker {first}\" and its flags after it (e.g. docker {first} ls)")),
        };
    }
    let canonical = subcommand_of(first, second)
        .flatten()
        .map_or_else(|| second.clone(), str::to_string);
    DockerCommandPath {
        path: format!("{first} {canonical}"),
        group: Some(first.clone()),
        written: format!("{first} {second}"),
        rest: rest_from(3),
        problem: None,
    }
}

// ---- Commands and profiles --------------------------------------------------

/// What a command's judge says about one parsed command.
#[derive(Debug, Clone)]
pub(crate) struct DockerJudgement {
    pub tier: ResourceCommandTier,
    pub reason: String,
    /// The objects a write changes, as written. Ignored for reads.
    pub targets: Vec<String>,
    pub requires_human: bool,
}

pub(crate) fn read_judgement(reason: impl Into<String>) -> DockerJudgement {
    DockerJudgement {
        tier: ResourceCommandTier::Read,
        reason: reason.into(),
        targets: Vec::new(),
        requires_human: false,
    }
}

pub(crate) fn denied_judgement(reason: impl Into<String>) -> DockerJudgement {
    DockerJudgement {
        tier: ResourceCommandTier::Denied,
        reason: reason.into(),
        targets: Vec::new(),
        requires_human: false,
    }
}

pub(crate) fn write_judgement(
    tier: ResourceCommandTier,
    reason: impl Into<String>,
    targets: Vec<String>,
) -> DockerJudgement {
    DockerJudgement {
        tier,
        reason: reason.into(),
        targets,
        requires_human: false,
    }
}

/// How a command is judged once its flags are read: the parsed words and how the command was
/// written (`docker logs`).
pub(crate) type DockerJudge = dyn Fn(&DockerParsedArgs, &str) -> DockerJudgement;

/// One command a profile allows: its audit label, its flags, whether it reads flags after its
/// first positional, and how it is judged.
pub(crate) struct DockerCommandSpec {
    pub verb: &'static str,
    pub flags: Vec<DockerFlagSpec>,
    pub interspersed: bool,
    pub judge: Box<DockerJudge>,
}

impl DockerCommandSpec {
    pub(crate) fn new(
        verb: &'static str,
        flags: Vec<DockerFlagSpec>,
        judge: impl Fn(&DockerParsedArgs, &str) -> DockerJudgement + 'static,
    ) -> Self {
        Self {
            verb,
            flags,
            interspersed: true,
            judge: Box::new(judge),
        }
    }
}

/// A docker command policy's profile (`DockerProfile`).
pub(crate) struct DockerProfile {
    /// The tool policy's name: `docker-engine`, `docker-swarm`.
    pub name: &'static str,
    /// `a Docker or Podman host`, `a Docker Swarm cluster`.
    pub resource_description: &'static str,
    /// The command a canonical path names, if the profile allows it.
    pub command: fn(&str) -> Option<DockerCommandSpec>,
    /// Commands the profile knows and refuses (by canonical path, or by group), with why.
    pub refusal: fn(&str) -> Option<&'static str>,
    /// Appended to every command-level refusal: what the model may run instead.
    pub allowed_summary: &'static str,
}

/// The names a write lists, each once, in the order written.
fn unique_docker_targets(words: &[String]) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for word in words {
        if !targets.contains(word) {
            targets.push(word.clone());
        }
    }
    targets
}

/// Commands neither profile ever runs, with why (`DOCKER_COMMAND_REFUSALS`).
fn docker_command_refusal(path: &str) -> Option<&'static str> {
    Some(match path {
        "exec" | "container exec" => "runs a program inside a container",
        "run" | "container run" => {
            "creates and starts a new container, with any image, mounts and privileges"
        }
        "create" | "container create" => {
            "creates a new container, with any image, mounts and privileges"
        }
        "cp" | "container cp" => "copies files into or out of a container",
        "attach" | "container attach" => "attaches to a container's terminal and input",
        "rm" | "container rm" => "deletes containers",
        "rmi" | "image rm" => "deletes images",
        "container prune" => "deletes every stopped container",
        "image prune" => "deletes images in bulk",
        "network prune" => "deletes every unused network",
        "volume prune" => "deletes volumes and the data in them",
        "system prune" => "deletes containers, networks, images and caches in bulk",
        "build" | "image build" | "bake" => "builds images from files on the host",
        "buildx" | "builder" => "builds images or manages the build cache",
        "push" | "image push" => "uploads images to a registry",
        "pull" | "image pull" => "downloads images from a registry",
        "login" | "logout" => "handles registry credentials",
        "save" | "image save" => "copies images out of the engine",
        "load" | "image load" => "loads images into the engine",
        "export" | "container export" => "copies a container's filesystem out of the engine",
        "import" | "image import" => "creates an image from a filesystem archive",
        "commit" | "container commit" => "turns a container's filesystem into a new image",
        "rename" | "container rename" => {
            "renames a container, which breaks whatever finds it by name"
        }
        "wait" | "container wait" => "blocks until a container stops",
        "history" | "image history" => {
            "prints an image's build steps, which can carry build arguments with secrets"
        }
        "tag" | "image tag" => "retags images",
        "search" => "queries a registry",
        "plugin" => {
            "installs, enables or reconfigures engine plugins, which run with full privileges"
        }
        "secret" => "reads or changes swarm secrets",
        "config" => "reads or changes swarm configs, whose contents it prints",
        "swarm" => "changes swarm membership, join tokens or unlock keys",
        "context" => "switches the engine the docker CLI talks to",
        "trust" => "signs or revokes image trust data",
        "manifest" => "creates or pushes image manifests",
        "compose" => "is not shipped with the agent (it creates, recreates and removes containers from a project file)",
        "checkpoint" => "checkpoints or restores containers",
        "network create" | "network rm" | "network connect" | "network disconnect" => {
            "changes container networking"
        }
        "volume create" | "volume update" => "creates or changes volumes",
        "volume rm" => "deletes volumes and the data in them",
        "system dial-stdio" => "opens a raw connection to the engine's API",
        "service create" => "creates a new service, with any image, mounts and privileges",
        "service rm" => "deletes a service and all of its tasks",
        "stack deploy" => "creates or replaces a whole stack from a compose file",
        "stack rm" => "deletes a whole stack",
        "stack config" => "renders a stack's compose files, environment included",
        "node rm" => "removes a node from the swarm",
        "node promote" | "node demote" => {
            "changes which nodes manage the swarm (its Raft quorum)"
        }
        _ => return None,
    })
}

/// Evaluate one argv (program included) against a profile (`evaluateDockerArgv`): total and
/// fail-closed, with a reason that says what IS allowed.
pub(crate) fn evaluate_docker_argv(
    profile: &DockerProfile,
    words: &[String],
) -> ResourceCommandPolicyResult {
    let Some(program) = words.first() else {
        return denied_result(words, "Empty command.");
    };
    if program != "docker" {
        return denied_result(
            words,
            format!(
                "the {} command policy covers the docker CLI only: start the command with \"docker\"",
                profile.name
            ),
        );
    }
    // The dispatcher's bounds, again: this policy never relies on a caller.
    if words.len() > MAX_RESOURCE_COMMAND_TOKENS {
        return denied_result(
            words,
            format!("A command may have at most {MAX_RESOURCE_COMMAND_TOKENS} words."),
        );
    }
    if utf16_len(&words.join(" ")) > MAX_COMMAND_LENGTH_CHARS {
        return denied_result(
            words,
            format!("Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."),
        );
    }
    let deny = |reason: String, verb: &str| {
        let mut result = denied_result(words, reason);
        result.verb = verb.to_string();
        result
    };

    let resolved = resolve_docker_command_path(words);
    let spec = if resolved.problem.is_some() {
        None
    } else {
        (profile.command)(&resolved.path)
    };
    let Some(spec) = spec else {
        let refusal = if resolved.path.is_empty() {
            None
        } else {
            (profile.refusal)(&resolved.path)
                .or_else(|| resolved.group.as_deref().and_then(profile.refusal))
                .or_else(|| docker_command_refusal(&resolved.path))
                .or_else(|| resolved.group.as_deref().and_then(docker_command_refusal))
        };
        let reason = if let Some(refusal) = refusal {
            // With a problem, only the group was read: name the group alone.
            format!(
                "docker {} is never allowed for {}: it {refusal}",
                if resolved.problem.is_some() {
                    &resolved.path
                } else {
                    &resolved.written
                },
                profile.resource_description
            )
        } else if let Some(problem) = &resolved.problem {
            problem.clone()
        } else {
            let lowered = resolved.written.to_lowercase();
            let hint = if lowered != resolved.written
                && ((profile.command)(&lowered).is_some()
                    || (profile.command)(&resolved.path.to_lowercase()).is_some())
            {
                " (docker commands are lowercase)"
            } else {
                ""
            };
            format!(
                "docker {} is not a docker command OneUptime AI may run{hint}",
                resolved.written
            )
        };
        return deny(format!("{reason}. {}", profile.allowed_summary), "");
    };

    let command = format!("docker {}", resolved.written);
    let parsed = match parse_docker_flags(&resolved.rest, &spec.flags, &command, spec.interspersed)
    {
        Ok(parsed) => parsed,
        Err(problem) => return deny(format!("{command}: {problem}"), spec.verb),
    };
    let judgement = (spec.judge)(&parsed, &command);
    let is_write = judgement.tier.is_write();
    // Denied, and anything that is not a tier at all, never runs.
    if !is_write && judgement.tier != ResourceCommandTier::Read {
        return deny(format!("{command}: {}", judgement.reason), spec.verb);
    }
    ResourceCommandPolicyResult {
        tier: judgement.tier,
        reason: judgement.reason,
        program: "docker".to_string(),
        args: words.get(1..).unwrap_or_default().to_vec(),
        verb: spec.verb.to_string(),
        display_command: render_resource_display_command(words),
        targets: if is_write {
            unique_docker_targets(&judgement.targets)
        } else {
            Vec::new()
        },
        requires_human: is_write && judgement.requires_human,
    }
}

// ---- The engine's read commands (both profiles) -----------------------------

pub(crate) const FILTER_FLAG: DockerFlagSpec = DockerFlagSpec {
    name: "filter",
    shorthand: Some('f'),
    kind: DockerFlagKind::Value,
    aliases: &[],
    repeatable: true,
    refusal: None,
};

pub(crate) const FORMAT_FLAG: DockerFlagSpec = DockerFlagSpec::value("format", None);

/// inspect, info and version spell --format with -f.
pub(crate) const FORMAT_FLAG_WITH_SHORTHAND: DockerFlagSpec =
    DockerFlagSpec::value("format", Some('f'));

pub(crate) const QUIET_FLAG: DockerFlagSpec = DockerFlagSpec::switch("quiet", Some('q'));

pub(crate) const NO_TRUNC_FLAG: DockerFlagSpec = DockerFlagSpec::switch("no-trunc", None);

const DOCKER_FOLLOW_REFUSAL: &str = "is never allowed: it streams the log until the command is killed. Read a bounded slice with --tail N (N up to 2000) or --since 30m instead";

/// The most log lines one command may ask for.
pub(crate) const DOCKER_MAX_LOG_TAIL_LINES: u64 = 2000;

/// How far back --since alone (no --tail) may reach, in hours.
pub(crate) const DOCKER_MAX_LOG_SINCE_HOURS: u64 = 24;

/// The flags `docker logs` and `docker service logs` share.
pub(crate) fn docker_log_flags() -> Vec<DockerFlagSpec> {
    vec![
        DockerFlagSpec::switch("details", None),
        DockerFlagSpec::switch("follow", Some('f')).refused(DOCKER_FOLLOW_REFUSAL),
        DockerFlagSpec::value("since", None),
        DockerFlagSpec::value("tail", Some('n')),
        DockerFlagSpec::switch("timestamps", Some('t')),
    ]
}

/// Why a logs command does not read a bounded slice, or `None` when it does
/// (`findUnboundedLogProblem`).
pub(crate) fn find_unbounded_log_problem(
    parsed: &DockerParsedArgs,
    command: &str,
) -> Option<String> {
    let tail = parsed.value("tail");
    let since = parsed.value("since");
    let until = parsed.value("until");
    if let Some(tail) =
        tail.filter(|tail| parse_docker_count(tail, DOCKER_MAX_LOG_TAIL_LINES).is_none())
    {
        return Some(format!(
            "--tail takes a number of lines from 0 to {DOCKER_MAX_LOG_TAIL_LINES}, not \"{tail}\""
        ));
    }
    if let Some(since) = since.filter(|since| !is_docker_time_value(since)) {
        return Some(format!("--since takes a duration (30m, 2h), an RFC 3339 time or a Unix timestamp, not \"{since}\""));
    }
    if let Some(until) = until.filter(|until| !is_docker_time_value(until)) {
        return Some(format!(
            "--until takes a duration (5m), an RFC 3339 time or a Unix timestamp, not \"{until}\""
        ));
    }
    match (tail, since) {
        (None, None) => Some(format!("{command} needs --tail N (N up to {DOCKER_MAX_LOG_TAIL_LINES}) or --since (e.g. --since 30m), so it reads a bounded slice of the log")),
        (None, Some(since)) => match parse_docker_relative_time_seconds(since) {
            None => Some(format!("--since {since} is an absolute time, which alone does not bound how much of the log {command} reads: add --tail N (N up to {DOCKER_MAX_LOG_TAIL_LINES}), or write --since as a duration of at most {DOCKER_MAX_LOG_SINCE_HOURS}h (e.g. --since 30m)")),
            Some(seconds) if seconds > (DOCKER_MAX_LOG_SINCE_HOURS * 3600) as f64 => Some(format!("--since {since} reaches further back than {DOCKER_MAX_LOG_SINCE_HOURS}h, which alone does not bound how much of the log {command} reads: add --tail N (N up to {DOCKER_MAX_LOG_TAIL_LINES}), or use a shorter --since")),
            Some(_) => None,
        },
        _ => None,
    }
}

fn container_list_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        vec![
            DockerFlagSpec::switch("all", Some('a')),
            FILTER_FLAG,
            FORMAT_FLAG,
            DockerFlagSpec::value("last", Some('n')),
            DockerFlagSpec::switch("latest", Some('l')),
            NO_TRUNC_FLAG,
            QUIET_FLAG,
            DockerFlagSpec::switch("size", Some('s')),
        ],
        |parsed, _| {
            if let Some(first) = parsed.positionals.first() {
                return denied_judgement(format!("it takes no container names (got \"{first}\"); narrow it with --filter name=NAME instead"));
            }
            if let Some(last) = parsed
                .value("last")
                .filter(|last| parse_docker_count(last, 100_000).is_none())
            {
                return denied_judgement(format!("-n/--last takes a number, not \"{last}\""));
            }
            match find_bad_docker_filter(parsed)
                .or_else(|| find_bad_docker_format(parsed, &["json", "table"]))
            {
                Some(problem) => denied_judgement(problem),
                None => read_judgement("lists containers; it changes nothing"),
            }
        },
    )
}

/// The object kinds `docker inspect --type` may name.
const DOCKER_INSPECT_TYPES: &[&str] = &["container", "image", "network", "volume"];

fn judge_inspect_of(kind: &str, parsed: &DockerParsedArgs) -> DockerJudgement {
    if parsed.positionals.is_empty() {
        return denied_judgement(format!("it needs at least one {kind} name or id"));
    }
    let valid: fn(&str) -> bool = if kind == "image" {
        is_docker_image_reference
    } else {
        is_docker_object_name
    };
    match find_bad_docker_name(&parsed.positionals, kind, valid)
        .or_else(|| find_bad_docker_format(parsed, &["json"]))
    {
        Some(problem) => denied_judgement(problem),
        None => read_judgement(format!("shows each {kind}'s configuration and state (environment values are redacted); it changes nothing")),
    }
}

fn inspect_spec() -> DockerCommandSpec {
    DockerCommandSpec::new(
        "inspect",
        vec![
            FORMAT_FLAG_WITH_SHORTHAND,
            DockerFlagSpec::switch("size", Some('s')),
            DockerFlagSpec::value("type", None),
        ],
        |parsed, _| {
            let kind = parsed.value("type");
            match kind {
                Some(kind) if DOCKER_INSPECT_TYPES.contains(&kind) => judge_inspect_of(kind, parsed),
                _ => denied_judgement(format!(
                    "it needs --type {}{}: without it docker also matches swarm configs and secrets by name, and prints a config's contents. Or use docker container inspect NAME",
                    DOCKER_INSPECT_TYPES.join("|"),
                    kind.map_or_else(String::new, |kind| format!(" (not \"{kind}\")"))
                )),
            }
        },
    )
}

fn inspect_spec_for(
    verb: &'static str,
    kind: &'static str,
    extra_flags: &[DockerFlagSpec],
) -> DockerCommandSpec {
    let mut flags = vec![FORMAT_FLAG_WITH_SHORTHAND];
    flags.extend_from_slice(extra_flags);
    DockerCommandSpec::new(verb, flags, move |parsed, _| judge_inspect_of(kind, parsed))
}

fn logs_spec(verb: &'static str) -> DockerCommandSpec {
    let mut flags = docker_log_flags();
    flags.push(DockerFlagSpec::value("until", None));
    DockerCommandSpec::new(verb, flags, |parsed, command| {
        if parsed.positionals.len() != 1 {
            return denied_judgement(format!(
                "it reads exactly one container's log (got {} names)",
                parsed.positionals.len()
            ));
        }
        match find_bad_docker_name(&parsed.positionals, "container", is_docker_object_name)
            .or_else(|| find_unbounded_log_problem(parsed, command))
        {
            Some(problem) => denied_judgement(problem),
            None => {
                read_judgement("reads a bounded slice of one container's log; it changes nothing")
            }
        }
    })
}

fn stats_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        vec![
            DockerFlagSpec::switch("all", Some('a')),
            FORMAT_FLAG,
            DockerFlagSpec::switch("no-stream", None),
            NO_TRUNC_FLAG,
        ],
        |parsed, _| {
            if !parsed.switch_on("no-stream") {
                return denied_judgement(
                    "it needs --no-stream: without it docker stats streams until the command is killed",
                );
            }
            match find_bad_docker_name(&parsed.positionals, "container", is_docker_object_name)
                .or_else(|| find_bad_docker_format(parsed, &["json", "table"]))
            {
                Some(problem) => denied_judgement(problem),
                None => read_judgement(
                    "takes one snapshot of container resource usage; it changes nothing",
                ),
            }
        },
    )
}

fn top_spec(verb: &'static str) -> DockerCommandSpec {
    let mut spec = DockerCommandSpec::new(verb, Vec::new(), |parsed, _| {
        if parsed.positionals.len() != 1 {
            return denied_judgement(
                "it takes exactly one container and no ps options (write docker top NAME)",
            );
        }
        match find_bad_docker_name(&parsed.positionals, "container", is_docker_object_name) {
            Some(problem) => denied_judgement(problem),
            None => {
                read_judgement("lists the processes running in one container; it changes nothing")
            }
        }
    });
    // docker top CONTAINER [ps OPTIONS]: every word after the container goes to ps.
    spec.interspersed = false;
    spec
}

fn events_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        vec![
            FILTER_FLAG,
            FORMAT_FLAG,
            DockerFlagSpec::value("since", None),
            DockerFlagSpec::value("until", None),
        ],
        |parsed, _| {
            if let Some(first) = parsed.positionals.first() {
                return denied_judgement(format!(
                    "it takes no names (got \"{first}\"); narrow it with --filter KEY=VALUE"
                ));
            }
            let (Some(since), Some(until)) = (parsed.value("since"), parsed.value("until")) else {
                return denied_judgement("it needs both --since and --until (e.g. --since 30m --until 0s): without --until docker events streams until the command is killed");
            };
            if !is_docker_time_value(since) || !is_docker_time_value(until) {
                return denied_judgement(format!(
                    "--since and --until take a duration (30m, 0s), an RFC 3339 time or a Unix timestamp, not \"{}\"",
                    if is_docker_time_value(since) { until } else { since }
                ));
            }
            if parse_docker_relative_time_seconds(until).is_none() {
                return denied_judgement(format!("--until must be a duration (e.g. --until 0s, or --until 30m for a window that closed 30 minutes ago), not the absolute time \"{until}\": an absolute --until can lie in the future, and docker events then streams until the command is killed"));
            }
            match find_bad_docker_filter(parsed)
                .or_else(|| find_bad_docker_format(parsed, &["json"]))
            {
                Some(problem) => denied_judgement(problem),
                None => read_judgement(
                    "lists the engine's events in a closed time window; it changes nothing",
                ),
            }
        },
    )
}

/// A read command that takes no positionals (`dockerNoArgumentReadSpec`).
pub(crate) fn docker_no_argument_read_spec(
    verb: &'static str,
    reason: &'static str,
    flags: Vec<DockerFlagSpec>,
    formats: &'static [&'static str],
) -> DockerCommandSpec {
    DockerCommandSpec::new(verb, flags, move |parsed, _| {
        if let Some(first) = parsed.positionals.first() {
            return denied_judgement(format!("it takes no arguments (got \"{first}\")"));
        }
        match find_bad_docker_filter(parsed).or_else(|| find_bad_docker_format(parsed, formats)) {
            Some(problem) => denied_judgement(problem),
            None => read_judgement(reason),
        }
    })
}

const INFO_REASON: &str = "shows the engine's configuration and health; it changes nothing";

fn system_df_spec() -> DockerCommandSpec {
    DockerCommandSpec::new(
        "system df",
        vec![FORMAT_FLAG, DockerFlagSpec::switch("verbose", Some('v'))],
        |parsed, _| {
            if let Some(first) = parsed.positionals.first() {
                return denied_judgement(format!("it takes no arguments (got \"{first}\")"));
            }
            if let Some(problem) = find_bad_docker_format(parsed, &["json", "table"]) {
                return denied_judgement(problem);
            }
            if parsed.switch_on("verbose") && parsed.value("format") == Some("json") {
                return denied_judgement("-v/--verbose with --format json is not allowed: it prints each build-cache record's Description, the command line of every RUN build step, which can carry secrets (the reason docker history is refused). Use docker system df -v (its table leaves Description out) or docker system df --format json");
            }
            read_judgement("shows the engine's disk usage; it changes nothing")
        },
    )
}

fn images_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(
        verb,
        vec![
            DockerFlagSpec::switch("all", Some('a')),
            DockerFlagSpec::switch("digests", None),
            FILTER_FLAG,
            FORMAT_FLAG,
            NO_TRUNC_FLAG,
            QUIET_FLAG,
        ],
        |parsed, _| {
            if parsed.positionals.len() > 1 {
                return denied_judgement("it takes at most one REPOSITORY[:TAG] to list");
            }
            match find_bad_docker_name(&parsed.positionals, "image", is_docker_image_reference)
                .or_else(|| find_bad_docker_filter(parsed))
                .or_else(|| find_bad_docker_format(parsed, &["json", "table"]))
            {
                Some(problem) => denied_judgement(problem),
                None => read_judgement("lists images; it changes nothing"),
            }
        },
    )
}

/// PORT[/PROTOCOL], as `docker port` reads it: 80, 80/tcp, 53/udp, 9/sctp.
fn is_docker_port_argument(word: &str) -> bool {
    let (port, protocol) = match word.split_once('/') {
        Some((port, protocol)) => (port, Some(protocol)),
        None => (word, None),
    };
    is_digits(port, 1, 5)
        && protocol.is_none_or(|protocol| matches!(protocol, "tcp" | "udp" | "sctp"))
}

fn port_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(verb, Vec::new(), |parsed, _| {
        let container = parsed.positionals.first();
        let port = parsed.positionals.get(1);
        let Some(container) = container.filter(|_| parsed.positionals.len() <= 2) else {
            return denied_judgement("it takes one container and, optionally, one PORT[/PROTOCOL] (write docker port NAME 80/tcp)");
        };
        if let Some(port) = port.filter(|port| !is_docker_port_argument(port)) {
            return denied_judgement(format!(
                "\"{port}\" is not a PORT[/PROTOCOL] (e.g. 80 or 53/udp)"
            ));
        }
        match find_bad_docker_name(
            std::slice::from_ref(container),
            "container",
            is_docker_object_name,
        ) {
            Some(problem) => denied_judgement(problem),
            None => read_judgement("lists one container's published ports; it changes nothing"),
        }
    })
}

fn diff_spec(verb: &'static str) -> DockerCommandSpec {
    DockerCommandSpec::new(verb, Vec::new(), |parsed, _| {
        if parsed.positionals.len() != 1 {
            return denied_judgement("it takes exactly one container");
        }
        match find_bad_docker_name(&parsed.positionals, "container", is_docker_object_name) {
            Some(problem) => denied_judgement(problem),
            None => read_judgement(
                "lists the files changed in one container's filesystem; it changes nothing",
            ),
        }
    })
}

/// The engine's read commands, by canonical path (`DOCKER_ENGINE_READ_COMMANDS`). Both profiles
/// allow all of them.
pub(crate) fn docker_engine_read_command(path: &str) -> Option<DockerCommandSpec> {
    Some(match path {
        "ps" => container_list_spec("ps"),
        "container ls" => container_list_spec("container ls"),
        "inspect" => inspect_spec(),
        "container inspect" => inspect_spec_for(
            "container inspect",
            "container",
            &[DockerFlagSpec::switch("size", Some('s'))],
        ),
        "image inspect" => inspect_spec_for("image inspect", "image", &[]),
        "network inspect" => inspect_spec_for(
            "network inspect",
            "network",
            &[DockerFlagSpec::switch("verbose", Some('v'))],
        ),
        "volume inspect" => inspect_spec_for("volume inspect", "volume", &[]),
        "logs" => logs_spec("logs"),
        "container logs" => logs_spec("container logs"),
        "stats" => stats_spec("stats"),
        "container stats" => stats_spec("container stats"),
        "top" => top_spec("top"),
        "container top" => top_spec("container top"),
        "events" => events_spec("events"),
        "system events" => events_spec("system events"),
        "info" => docker_no_argument_read_spec(
            "info",
            INFO_REASON,
            vec![FORMAT_FLAG_WITH_SHORTHAND],
            &["json"],
        ),
        "system info" => docker_no_argument_read_spec(
            "system info",
            INFO_REASON,
            vec![FORMAT_FLAG_WITH_SHORTHAND],
            &["json"],
        ),
        "version" => docker_no_argument_read_spec(
            "version",
            "shows the docker client and engine versions; it changes nothing",
            vec![FORMAT_FLAG_WITH_SHORTHAND],
            &["json"],
        ),
        "system df" => system_df_spec(),
        "images" => images_spec("images"),
        "image ls" => images_spec("image ls"),
        "network ls" => docker_no_argument_read_spec(
            "network ls",
            "lists networks; it changes nothing",
            vec![FILTER_FLAG, FORMAT_FLAG, NO_TRUNC_FLAG, QUIET_FLAG],
            &["json", "table"],
        ),
        "volume ls" => docker_no_argument_read_spec(
            "volume ls",
            "lists volumes; it changes nothing",
            vec![FILTER_FLAG, FORMAT_FLAG, QUIET_FLAG],
            &["json", "table"],
        ),
        "port" => port_spec("port"),
        "container port" => port_spec("container port"),
        "diff" => diff_spec("diff"),
        "container diff" => diff_spec("container diff"),
        _ => return None,
    })
}

/// The engine's write commands, by canonical path: the docker-engine profile allows them; the
/// docker-swarm profile refuses every one (`DOCKER_ENGINE_WRITE_PATHS`).
pub(crate) const DOCKER_ENGINE_WRITE_PATHS: &[&str] = &[
    "restart",
    "container restart",
    "start",
    "container start",
    "unpause",
    "container unpause",
    "stop",
    "container stop",
    "kill",
    "container kill",
    "pause",
    "container pause",
    "update",
    "container update",
];

/// The command groups only a swarm manager runs.
pub(crate) const DOCKER_SWARM_GROUPS: &[&str] = &["service", "node", "stack"];

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn docker_time_memory_and_bounds_cover_all_units_and_formats() {
        // Go duration units including fractional parts, ns/us/ms/s/m/h, and invalid cases.
        assert!(is_go_duration("0"));
        assert!(is_go_duration("1.5h30m10ms5us2ns"));
        assert!(!is_go_duration("1."));
        assert!(!is_go_duration("1d"));
        assert_eq!(parse_docker_relative_time_seconds("not-a-time"), None);
        assert!(parse_docker_relative_time_seconds("1h2m3s4ms5us6ns").is_some_and(|v| v > 3723.0));

        // RFC3339 date-time variations: date only, no seconds, fractional seconds, Z, +/-HH:MM, invalid.
        assert!(is_docker_time_value("2026-01-02"));
        assert!(is_docker_time_value("2026-01-02T12:34"));
        assert!(is_docker_time_value("2026-01-02T12:34:56.123456Z"));
        assert!(is_docker_time_value("2026-01-02T12:34:56+05:30"));
        assert!(is_docker_time_value("2026-01-02T12:34:56-0400"));
        assert!(!is_docker_time_value("2026-01-02X12:34"));
        assert!(!is_docker_time_value("2026-01-02T12:xx"));
        assert!(!is_docker_time_value("2026-01-02T12:34:xx"));
        assert!(!is_docker_time_value("2026-01-02T12:34:56."));
        assert!(!is_docker_time_value("2026-01-02T12:34:56+xx"));
        assert!(!is_docker_time_value("2026-01-02T12:34:56?"));

        // Memory sizes including decimal fraction & invalid fraction.
        assert!(is_docker_memory_size("1.5GiB"));
        assert!(!is_docker_memory_size("1.1234567g"));

        // Policy dispatcher bounds directly on Docker Engine policy.
        let eval = |words: &[String]| {
            crate::policy::ResourceToolPolicy::evaluate_argv(
                &crate::docker_engine::DOCKER_ENGINE_COMMAND_POLICY,
                words,
            )
        };
        assert_eq!(eval(&[]).tier, ResourceCommandTier::Denied);
        assert_eq!(
            eval(&s(&["podman", "ps"])).tier,
            ResourceCommandTier::Denied
        );
        let too_many: Vec<String> = std::iter::once("docker".to_string())
            .chain((0..=MAX_RESOURCE_COMMAND_TOKENS).map(|_| "ps".to_string()))
            .collect();
        assert_eq!(eval(&too_many).tier, ResourceCommandTier::Denied);
        let too_long = vec![
            "docker".to_string(),
            "a".repeat(MAX_COMMAND_LENGTH_CHARS + 1),
        ];
        assert_eq!(eval(&too_long).tier, ResourceCommandTier::Denied);
    }
}
