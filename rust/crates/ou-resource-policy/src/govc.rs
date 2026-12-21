//! The govc command policy (Node's `GovcCommandPolicy.ts`): tiers the govc commands OneUptime AI
//! composes for a VMware vCenter.
//!
//! govc reads a command line with Go's `flag` package, and so does this policy: the command comes
//! first; flags come next and only before the first argument; `-flag` and `--flag` are the same
//! flag, with no clusters; a value flag takes `-flag=value` or the next word whatever it is (so a
//! value that looks like a flag is refused); each flag is looked up in the command's own table and
//! may be given once. `find` and `object.collect` read past their first argument themselves and
//! are checked word by word.
//!
//! - Read: about, version, datacenter.info, ls, find, vm.info, host.info, host.service.ls,
//!   host.date.info, datastore.info, pool.info, events, tasks, metric.ls, metric.sample,
//!   object.collect and tags.ls, each with a small flag table. `vm.info -e`, `-json` on vm.info,
//!   host.info and ls (they load every property, extraConfig included), streaming, plotting and
//!   file-reading flags are refused; object.collect and find only read health properties.
//! - SafeWrite: `vm.power -on` or `-r` of ONE VM named by its inventory path.
//! - RiskyWrite: the other power operations, several VMs or a bare name, and
//!   `host.maintenance.exit`. Always a human: `vm.migrate` and `host.maintenance.enter`.
//! - Denied: everything else, and the endpoint, credential, TLS, debug and dump flags (`-u`, `-k`,
//!   `-cert`, `-key`, `-tls-*`, ...) on every command, and `env`, which prints the agent's
//!   password.

use crate::core::{
    denied_result, glob_matches_target, js_trim, render_resource_display_command, utf16_len,
    ResourceCommandPolicyResult, MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;

const GOVC_PROGRAM: &str = "govc";

/// The most events, tasks or samples one read may ask for.
pub const GOVC_MAX_RECORD_COUNT: u64 = 500;

// ---------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------

/// Characters a person reviewing the command could not see.
const INVISIBLE_CODE_POINT_RANGES: &[(u32, u32)] = &[
    (0x0000, 0x001f),
    (0x007f, 0x009f),
    (0x00ad, 0x00ad),
    (0x034f, 0x034f),
    (0x061c, 0x061c),
    (0x115f, 0x1160),
    (0x17b4, 0x17b5),
    (0x180b, 0x180f),
    (0x200b, 0x200f),
    (0x2028, 0x202e),
    (0x2060, 0x206f),
    (0x3164, 0x3164),
    (0xfe00, 0xfe0f),
    (0xfeff, 0xfeff),
    (0xffa0, 0xffa0),
    (0xfff0, 0xfffb),
    (0xe0000, 0xe007f),
    (0xe0100, 0xe01ef),
];

/// Dashes that look like `-` but are not the ASCII hyphen-minus govc reads.
const DASH_LOOKALIKE_CODE_POINTS: &[u32] = &[
    0x2010, 0x2011, 0x2012, 0x2013, 0x2014, 0x2015, 0x2212, 0x2e3a, 0x2e3b, 0xfe58, 0xfe63, 0xff0d,
];

fn describe_code_point(character: char) -> String {
    format!("U+{:04X}", u32::from(character))
}

fn is_invisible_code_point(code: u32) -> bool {
    INVISIBLE_CODE_POINT_RANGES
        .iter()
        .any(|(from, to)| code >= *from && code <= *to)
}

/// Why this word is refused before any parsing (`characterProblem`). The word itself is not
/// echoed when it holds an invisible character.
fn character_problem(word: &str) -> Option<String> {
    if let Some(character) = word
        .chars()
        .find(|character| is_invisible_code_point(u32::from(*character)))
    {
        return Some(format!(
            "a word of the command contains an invisible or control character ({}); type the command in plain characters",
            describe_code_point(character)
        ));
    }
    let first = word.chars().next()?;
    if DASH_LOOKALIKE_CODE_POINTS.contains(&u32::from(first)) {
        return Some(format!(
            "\"{word}\" starts with {}, not the ASCII \"-\": govc would read it as a name, not a flag; type a plain hyphen",
            describe_code_point(first)
        ));
    }
    None
}

/// Does this word read as a flag to Go (as opposed to `-` or a name)?
fn looks_like_flag(word: &str) -> bool {
    utf16_len(word) >= 2 && word.starts_with('-')
}

fn is_ascii_word(
    word: &str,
    first: impl Fn(u8) -> bool,
    rest: impl Fn(u8) -> bool,
    max: usize,
) -> bool {
    match word.as_bytes().split_first() {
        Some((head, tail)) => first(*head) && tail.len() < max && tail.iter().all(|b| rest(*b)),
        None => false,
    }
}

/// `TYPE_NAME_REGEX`: VirtualMachine, HostSystem, or a find alias such as m, h, s.
fn is_type_name(value: &str) -> bool {
    is_ascii_word(
        value,
        |b| b.is_ascii_alphabetic(),
        |b| b.is_ascii_alphanumeric(),
        64,
    )
}

/// `EVENT_TYPE_REGEX`: VmPoweredOffEvent, or an extended one (com.vmware.vc.HA.X).
fn is_event_type(value: &str) -> bool {
    is_ascii_word(
        value,
        |b| b.is_ascii_alphabetic(),
        |b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'),
        128,
    )
}

/// `INTERVAL_REGEX`: a name govc knows, or its length in seconds.
fn is_interval(value: &str) -> bool {
    matches!(value, "real" | "day" | "week" | "month" | "year" | "0")
        || (!value.starts_with('0')
            && (1..=6).contains(&value.len())
            && value.bytes().all(|b| b.is_ascii_digit()))
}

/// `DECIMAL_REGEX`: a plain decimal count, never octal or hex.
fn is_decimal(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('0') && value.bytes().all(|b| b.is_ascii_digit())
}

/// `MAX_DEPTH_REGEX`: 0 to 99.
fn is_max_depth(value: &str) -> bool {
    value == "0"
        || (!value.starts_with('0')
            && (1..=2).contains(&value.len())
            && value.bytes().all(|b| b.is_ascii_digit()))
}

/// `NAME_PATTERN_REGEX`: characters govc expands in an inventory name, and its escape.
fn has_name_pattern(name: &str) -> bool {
    name.contains(['*', '?', '[', ']', '\\'])
}

const MANAGED_OBJECT_ID_PREFIXES: &[&str] = &[
    "datacenter",
    "datastore",
    "domain",
    "dvportgroup",
    "dvs",
    "group",
    "host",
    "network",
    "resgroup",
    "vm",
];

/// Is this word a managed object reference govc would resolve as one
/// (`isGovcManagedObjectReference`): `Type:value`, or a bare id with one of vCenter's prefixes?
pub fn is_govc_managed_object_reference(word: &str) -> bool {
    if word.contains('/') {
        return false;
    }
    let typed = word.split_once(':').is_some_and(|(kind, _)| {
        is_ascii_word(
            kind,
            |b| b.is_ascii_alphabetic(),
            |b| b.is_ascii_alphanumeric(),
            usize::MAX,
        )
    });
    if typed {
        return true;
    }
    let folded = word.to_lowercase();
    let Some((prefix, rest)) = folded.split_once('-') else {
        return false;
    };
    let digits = rest
        .strip_prefix(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(rest);
    MANAGED_OBJECT_ID_PREFIXES.contains(&prefix)
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
}

/// `PROPERTY_PATH_REGEX`: runtime.powerState, summary.quickStats.
fn is_property_path(property: &str) -> bool {
    property.split('.').all(|segment| {
        is_ascii_word(
            segment,
            |b| b.is_ascii_alphabetic(),
            |b| b.is_ascii_alphanumeric(),
            usize::MAX,
        )
    })
}

/// Why a name is not exactly one inventory object (`objectNameProblem`).
fn object_name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("an empty name names no object".to_string());
    }
    if js_trim(name) != name {
        return Some(format!(
            "\"{name}\" has leading or trailing spaces; write the name exactly"
        ));
    }
    if name.starts_with('-') {
        return Some(format!(
            "\"{name}\" starts with \"-\", so govc would not read it as a name"
        ));
    }
    if has_name_pattern(name) {
        return Some(format!("\"{name}\" is a pattern: govc expands * ? [ ] to every object that matches, so name exactly one object (no wildcards or backslashes)"));
    }
    if is_govc_managed_object_reference(name) {
        return Some(format!("\"{name}\" is a managed object reference, which govc resolves to whatever object it is, and the agent protects objects by name: name the VM or host by its name or its full inventory path (/DATACENTER/vm/FOLDER/NAME) instead"));
    }
    let segments: Vec<&str> = name.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        if segment.is_empty() && index == 0 && segments.len() > 1 {
            // The leading "/" of an absolute inventory path.
            continue;
        }
        if segment.is_empty() {
            return Some(format!("\"{name}\" has an empty path segment; write the VM or host name, or its full inventory path (/DATACENTER/vm/FOLDER/NAME)"));
        }
        if matches!(*segment, "." | ".." | "...") {
            return Some(format!("\"{name}\" has a \"{segment}\" path segment; write the full inventory path (/DATACENTER/vm/FOLDER/NAME) or the plain name"));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Flags
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagKind {
    /// `-flag`, `-flag=true`, `-flag=false`.
    Switch,
    /// `-flag value` or `-flag=value`.
    Value,
}

#[derive(Clone, Copy)]
struct FlagRule {
    name: &'static str,
    kind: FlagKind,
    /// How the flag is written in usage lists: `-l`, `-n N`, `-dc DATACENTER`.
    usage: &'static str,
    value_problem: Option<fn(&str) -> Option<String>>,
    repeatable: bool,
}

const fn switch(name: &'static str, usage: &'static str) -> FlagRule {
    FlagRule {
        name,
        kind: FlagKind::Switch,
        usage,
        value_problem: None,
        repeatable: false,
    }
}

const fn value(
    name: &'static str,
    usage: &'static str,
    value_problem: Option<fn(&str) -> Option<String>>,
) -> FlagRule {
    FlagRule {
        name,
        kind: FlagKind::Value,
        usage,
        value_problem,
        repeatable: false,
    }
}

const fn repeatable(rule: FlagRule) -> FlagRule {
    FlagRule {
        repeatable: true,
        ..rule
    }
}

fn count_problem(value: &str) -> Option<String> {
    let too_big = value
        .parse::<u64>()
        .map_or(true, |count| count > GOVC_MAX_RECORD_COUNT);
    (!is_decimal(value) || too_big)
        .then(|| format!("\"{value}\" is not a whole number from 1 to {GOVC_MAX_RECORD_COUNT}"))
}

fn type_name_problem(value: &str) -> Option<String> {
    (!is_type_name(value)).then(|| {
        format!("\"{value}\" is not a type name (VirtualMachine, HostSystem, Datastore, or a find alias such as m, h, s)")
    })
}

fn event_type_problem(value: &str) -> Option<String> {
    (!is_event_type(value))
        .then(|| format!("\"{value}\" is not an event type name (such as VmPoweredOffEvent)"))
}

fn interval_problem(value: &str) -> Option<String> {
    (!is_interval(value)).then(|| {
        format!("\"{value}\" is not an interval (real, day, week, month, year, or its length in seconds such as 300)")
    })
}

fn max_depth_problem(value: &str) -> Option<String> {
    (!is_max_depth(value)).then(|| format!("\"{value}\" is not a depth from 0 to 99"))
}

const JSON_FLAG: FlagRule = switch("json", "-json");
const DATACENTER_FLAG: FlagRule = value("dc", "-dc DATACENTER", None);
/// On a write the datacenter must be one object, like the targets.
const WRITE_DATACENTER_FLAG: FlagRule = value("dc", "-dc DATACENTER", Some(object_name_problem));
const HOST_FLAG: FlagRule = value("host", "-host HOST", None);

const CONNECTION_FLAG_REASON: &str = "changes the vCenter endpoint, the credentials or the TLS trust govc connects with; the AI agent connects only with its own configuration";
const DEBUG_FLAG_REASON: &str =
    "writes every vCenter request and response (session cookies included) to disk or stderr";
const DUMP_FLAG_REASON: &str =
    "prints raw objects with every property (secrets included); use -json where the command allows it";
const PROTOCOL_FLAG_REASON: &str = "changes the vSphere API protocol govc speaks";
const HELP_FLAG_REASON: &str =
    "prints usage instead of running the command; run the command itself";

/// Flags refused on every command, whatever its own table says (`globallyDeniedFlagReason`).
fn globally_denied_flag_reason(name: &str) -> Option<&'static str> {
    Some(match name {
        "u"
        | "k"
        | "cert"
        | "key"
        | "tls-ca-certs"
        | "tls-known-hosts"
        | "tls-handshake-timeout" => CONNECTION_FLAG_REASON,
        "persist-session" => "caches the vCenter session on disk",
        "vim-namespace" | "vim-version" => PROTOCOL_FLAG_REASON,
        "debug" | "trace" | "verbose" => DEBUG_FLAG_REASON,
        "dump" | "xml" => DUMP_FLAG_REASON,
        "h" | "help" => HELP_FLAG_REASON,
        _ if name.starts_with("debug.") => DEBUG_FLAG_REASON,
        _ => return None,
    })
}

const VM_SEARCH_FLAG_REASON: &str =
    "name the VM as an argument (its name or inventory path) instead of with a -vm.* flag";
const HOST_SEARCH_FLAG_REASON: &str =
    "name the host as the argument (its name or inventory path) instead of with a -host flag";

const VM_SEARCH_FLAGS: &[&str] = &["vm", "vm.dns", "vm.ip", "vm.ipath", "vm.path", "vm.uuid"];

const HOST_SEARCH_FLAGS: &[&str] = &["host", "host.dns", "host.ip", "host.ipath", "host.uuid"];

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

const COLLECTABLE_PROPERTY_NAMES: &[&str] = &[
    "name",
    "overallStatus",
    "summary.overallStatus",
    "triggeredAlarmState",
    "guest.toolsRunningStatus",
    "guest.guestState",
    "runtime",
    "summary.runtime",
    "summary.quickStats",
];

const COLLECTABLE_PROPERTY_PREFIXES: &[&str] =
    &["runtime.", "summary.runtime.", "summary.quickStats."];

const COLLECTABLE_PROPERTY_LIST: &str = "name, overallStatus, summary.overallStatus, triggeredAlarmState, guest.toolsRunningStatus, guest.guestState, runtime[.X], summary.runtime[.X] and summary.quickStats[.X]";

/// The properties object.collect may read and find may filter on: state, health and load, never
/// configuration (`isCollectableGovcProperty`).
pub fn is_collectable_govc_property(property: &str) -> bool {
    is_property_path(property)
        && (COLLECTABLE_PROPERTY_NAMES.contains(&property)
            || COLLECTABLE_PROPERTY_PREFIXES
                .iter()
                .any(|prefix| property.starts_with(prefix)))
}

// ---------------------------------------------------------------------------
// Parsing (Go's flag package)
// ---------------------------------------------------------------------------

struct CommandSpec {
    summary: &'static str,
    flags: &'static [FlagRule],
    /// Flags the command has that this policy refuses, and why.
    refused_flags: &'static [(&'static str, &'static str)],
    /// The search flags refused with one reason (`refusals(entries, searchFlags, searchReason)`).
    search_flags: &'static [&'static str],
    search_reason: &'static str,
    min_arguments: usize,
    max_arguments: usize,
    arguments_usage: &'static str,
    unknown_flag_hint: Option<fn(&str) -> Option<&'static str>>,
}

impl CommandSpec {
    fn flag(&self, name: &str) -> Option<&'static FlagRule> {
        self.flags.iter().find(|rule| rule.name == name)
    }

    fn refusal(&self, name: &str) -> Option<&'static str> {
        self.refused_flags
            .iter()
            .find(|(flag, _)| *flag == name)
            .map(|(_, reason)| *reason)
            .or_else(|| {
                self.search_flags
                    .contains(&name)
                    .then_some(self.search_reason)
            })
    }

    fn list_flags(&self) -> String {
        let usages: Vec<&str> = self.flags.iter().map(|rule| rule.usage).collect();
        crate::core::join_words(&usages)
    }
}

struct ParsedGovcArgs {
    values: Vec<(&'static str, Vec<String>)>,
    positionals: Vec<String>,
}

impl ParsedGovcArgs {
    fn has(&self, name: &str) -> bool {
        self.values.iter().any(|(flag, _)| *flag == name)
    }

    fn last_value(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(flag, _)| *flag == name)
            .and_then(|(_, values)| values.last())
            .map(String::as_str)
    }

    /// Is this switch on (given, and not =false)?
    fn is_on(&self, name: &str) -> bool {
        self.last_value(name) == Some("true")
    }
}

fn flag_problem(name: &str, command: &str, spec: &CommandSpec) -> Option<String> {
    if let Some(denied) = globally_denied_flag_reason(name) {
        return Some(format!(
            "-{name} is refused on every govc command: it {denied}"
        ));
    }
    if let Some(refused) = spec.refusal(name) {
        return Some(format!("govc {command} -{name} is refused: {refused}"));
    }
    if spec.flag(name).is_none() {
        let hint = spec
            .unknown_flag_hint
            .and_then(|hint| hint(name))
            .map_or_else(String::new, |hint| format!("; {hint}"));
        return Some(format!(
            "-{name} is not a flag this policy allows for govc {command}, which takes {}{hint}",
            spec.list_flags()
        ));
    }
    None
}

/// Read the words after the command exactly the way Go's flag package does (`parseGovcArgs`).
fn parse_govc_args(
    words: &[String],
    command: &str,
    spec: &CommandSpec,
) -> Result<ParsedGovcArgs, String> {
    let mut values: Vec<(&'static str, Vec<String>)> = Vec::new();
    let mut index = 0usize;
    while let Some(word) = words.get(index) {
        // "", "-" and anything not starting with "-" end the flags.
        if !looks_like_flag(word) {
            break;
        }
        let minuses = if word.as_bytes().get(1) == Some(&b'-') {
            if word.len() == 2 {
                index += 1;
                break;
            }
            2
        } else {
            1
        };
        let mut name = &word[minuses..];
        if name.is_empty() || name.starts_with('-') || name.starts_with('=') {
            return Err(format!("\"{word}\" is not valid flag syntax"));
        }
        let mut inline_value: Option<&str> = None;
        if let Some(equals) = name
            .char_indices()
            .skip(1)
            .find(|(_, character)| *character == '=')
            .map(|(at, _)| at)
        {
            inline_value = Some(&name[equals + 1..]);
            name = &name[..equals];
        }
        if let Some(problem) = flag_problem(name, command, spec) {
            return Err(problem);
        }
        let Some(rule) = spec.flag(name) else {
            return Err(format!(
                "-{name} is not a flag this policy allows for govc {command}"
            ));
        };
        let earlier = values.iter().position(|(flag, _)| *flag == rule.name);
        if earlier.is_some() && !rule.repeatable {
            return Err(format!("-{name} is given more than once; govc keeps only the last one, so give each flag once"));
        }
        let value = if rule.kind == FlagKind::Switch {
            index += 1;
            match inline_value {
                None => "true".to_string(),
                Some(given @ ("true" | "false")) => given.to_string(),
                Some(_) => {
                    return Err(format!(
                        "-{name} is a switch: write -{name} (or -{name}=true / -{name}=false), not \"{word}\""
                    ))
                }
            }
        } else {
            let value = if let Some(given) = inline_value {
                index += 1;
                given.to_string()
            } else if let Some(next) = words.get(index + 1) {
                index += 2;
                next.clone()
            } else {
                return Err(format!("-{name} needs a value: {}", rule.usage));
            };
            if value.is_empty() {
                return Err(format!("-{name} needs a non-empty value: {}", rule.usage));
            }
            if looks_like_flag(&value) {
                return Err(format!("-{name} takes a value, but its value is \"{value}\", which looks like a flag (govc would read it as -{name}'s value); write {}", rule.usage));
            }
            if let Some(problem) = rule.value_problem.and_then(|check| check(&value)) {
                return Err(format!("the value of -{name}: {problem}"));
            }
            value
        };
        match earlier {
            Some(position) => {
                if let Some((_, given)) = values.get_mut(position) {
                    given.push(value);
                }
            }
            None => values.push((rule.name, vec![value])),
        }
    }
    Ok(ParsedGovcArgs {
        values,
        positionals: words.get(index..).unwrap_or_default().to_vec(),
    })
}

/// Why a word that begins with `-` is refused as an argument (`dashArgumentProblem`).
fn dash_argument_problem(
    word: &str,
    index: usize,
    positionals: &[String],
    command: &str,
) -> String {
    if index > 0 {
        return format!(
            "\"{word}\" comes after the argument \"{}\": govc reads flags only before the first argument, so it would take \"{word}\" as a name, not a flag; put every flag right after \"govc {command}\"",
            positionals.first().map_or("", String::as_str)
        );
    }
    format!("the argument \"{word}\" starts with \"-\"; govc would not read it as a flag here, so write the name or path it stands for")
}

fn count_problem_for(count: usize, command: &str, spec: &CommandSpec) -> Option<String> {
    if count < spec.min_arguments {
        return Some(format!("govc {command} needs {}", spec.arguments_usage));
    }
    if count > spec.max_arguments {
        if spec.max_arguments == 0 {
            return Some(format!("govc {command} takes no arguments"));
        }
        return Some(format!(
            "govc {command} takes at most {} argument{}: {}",
            spec.max_arguments,
            if spec.max_arguments == 1 { "" } else { "s" },
            spec.arguments_usage
        ));
    }
    None
}

/// The arguments of an ordinary read: paths or names, globs allowed (`readArgumentsProblem`).
fn read_arguments_problem(
    parsed: &ParsedGovcArgs,
    command: &str,
    spec: &CommandSpec,
) -> Option<String> {
    for (index, word) in parsed.positionals.iter().enumerate() {
        if word.is_empty() {
            return Some("an empty argument names nothing".to_string());
        }
        if word.starts_with('-') {
            return Some(dash_argument_problem(
                word,
                index,
                &parsed.positionals,
                command,
            ));
        }
    }
    count_problem_for(parsed.positionals.len(), command, spec)
}

/// The objects a write names: each exactly one object, none twice (`targetArgumentsProblem`).
fn target_arguments_problem(
    parsed: &ParsedGovcArgs,
    command: &str,
    spec: &CommandSpec,
) -> Option<String> {
    let mut seen: Vec<&str> = Vec::new();
    for (index, word) in parsed.positionals.iter().enumerate() {
        if word.starts_with('-') && utf16_len(word) > 1 {
            return Some(dash_argument_problem(
                word,
                index,
                &parsed.positionals,
                command,
            ));
        }
        if let Some(problem) = object_name_problem(word) {
            return Some(problem);
        }
        if seen.contains(&word.as_str()) {
            return Some(format!("\"{word}\" is named twice; name each object once"));
        }
        seen.push(word);
    }
    count_problem_for(parsed.positionals.len(), command, spec)
}

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

fn allowed_result(
    argv: &[String],
    command: &str,
    tier: ResourceCommandTier,
    reason: String,
    targets: Vec<String>,
    requires_human: bool,
) -> ResourceCommandPolicyResult {
    ResourceCommandPolicyResult {
        tier,
        reason,
        program: GOVC_PROGRAM.to_string(),
        args: argv.get(1..).unwrap_or_default().to_vec(),
        verb: command.to_string(),
        display_command: render_resource_display_command(argv),
        targets,
        requires_human,
    }
}

/// `one virtual machine (web-01)` / `2 virtual machines (web-01, web-02)`.
fn describe_objects(names: &[String], singular: &str, plural: &str) -> String {
    if names.len() == 1 {
        return format!(
            "one {singular} ({})",
            names.first().map_or("", String::as_str)
        );
    }
    format!("{} {plural} ({})", names.len(), names.join(", "))
}

// ---------------------------------------------------------------------------
// Read commands
// ---------------------------------------------------------------------------

const UNLIMITED: usize = usize::MAX;

/// `find ROOT -KEY VALUE ...`: govc reads the words after ROOT as pairs itself
/// (`findArgumentsProblem`).
fn find_arguments_problem(parsed: &ParsedGovcArgs, _command: &str) -> Option<String> {
    let positionals = &parsed.positionals;
    let root = positionals.first()?;
    if root.is_empty() {
        return Some(
            "govc find needs a ROOT path such as . or /DATACENTER/vm, not an empty word"
                .to_string(),
        );
    }
    if root.starts_with('-') {
        return Some("write the ROOT path (for example \".\") before property filters: govc find . -type m -runtime.powerState poweredOff".to_string());
    }
    let pairs = positionals.get(1..).unwrap_or_default();
    if pairs.len() % 2 != 0 {
        return Some(format!(
            "govc find reads the words after ROOT as -KEY VALUE pairs, and \"{}\" has no value",
            pairs.last().map_or("", String::as_str)
        ));
    }
    let mut seen: Vec<&str> = Vec::new();
    if parsed.has("name") {
        seen.push("name");
    }
    for pair in pairs.chunks(2) {
        let key = pair.first().map_or("", String::as_str);
        let value = pair.get(1).map_or("", String::as_str);
        if !looks_like_flag(key) {
            return Some(format!("after the ROOT path govc find reads only -KEY VALUE pairs, and \"{key}\" is not a -KEY: give one ROOT path, then filters such as -type m or -runtime.powerState poweredOff"));
        }
        let name = &key[1..];
        if let Some(denied) = globally_denied_flag_reason(name) {
            return Some(format!("-{name} is refused on every govc command (govc find applies it even after the ROOT path): it {denied}"));
        }
        if value.is_empty() || looks_like_flag(value) {
            return Some(format!("the filter -{name} needs a value, not \"{value}\""));
        }
        if name == "type" {
            if let Some(problem) = type_name_problem(value) {
                return Some(format!("the value of -type: {problem}"));
            }
            continue;
        }
        if name != "name" && !is_collectable_govc_property(name) {
            return Some(format!("\"-{name}\" after the ROOT path is not a filter this policy allows: govc find filters only on -type, -name and the properties {COLLECTABLE_PROPERTY_LIST}"));
        }
        if seen.contains(&name) {
            return Some(format!("-{name} is given more than once; govc keeps only the last one, so give each filter once"));
        }
        seen.push(name);
    }
    None
}

/// `object.collect OBJECT PROPERTY...`: every property named and allowlisted
/// (`collectArgumentsProblem`).
fn collect_arguments_problem(parsed: &ParsedGovcArgs, _command: &str) -> Option<String> {
    let positionals = &parsed.positionals;
    let target = positionals.first().map_or("", String::as_str);
    if positionals.len() < 2 {
        return Some("govc object.collect needs an object and at least one property, such as govc object.collect -s /DATACENTER/vm/NAME runtime.powerState (without a property it prints every property, config.extraConfig included)".to_string());
    }
    if target.is_empty() || target.starts_with('-') {
        return Some(format!("name the object as an inventory path or a managed object reference (VirtualMachine:vm-42), not \"{target}\""));
    }
    for property in positionals.iter().skip(1) {
        if property.starts_with('-') {
            return Some(format!("govc object.collect reads \"{property}\" after the object as a property filter, and this policy allows none there; filter with govc find ROOT -type m -runtime.powerState poweredOff, or put flags right after \"govc object.collect\""));
        }
        if !is_collectable_govc_property(property) {
            return Some(format!("\"{property}\" is not a property this policy lets object.collect read (configuration such as config.extraConfig can hold secrets); collect only {COLLECTABLE_PROPERTY_LIST}"));
        }
    }
    None
}

fn find_unknown_flag_hint(name: &str) -> Option<&'static str> {
    (name.contains('.') || is_collectable_govc_property(name)).then_some(
        "property filters go after the ROOT path: govc find . -type m -runtime.powerState poweredOff",
    )
}

type ArgumentsProblem = fn(&ParsedGovcArgs, &str) -> Option<String>;

struct ReadCommand {
    name: &'static str,
    spec: CommandSpec,
    arguments_problem: Option<ArgumentsProblem>,
}

const fn spec(
    summary: &'static str,
    flags: &'static [FlagRule],
    min_arguments: usize,
    max_arguments: usize,
    arguments_usage: &'static str,
) -> CommandSpec {
    CommandSpec {
        summary,
        flags,
        refused_flags: &[],
        search_flags: &[],
        search_reason: "",
        min_arguments,
        max_arguments,
        arguments_usage,
        unknown_flag_hint: None,
    }
}

const READ_COMMANDS: &[ReadCommand] = &[
    ReadCommand {
        name: "about",
        spec: spec(
            "shows the vCenter's product, version and API version",
            &[JSON_FLAG, switch("l", "-l")],
            0,
            0,
            "no arguments",
        ),
        arguments_problem: None,
    },
    ReadCommand {
        name: "version",
        spec: spec("shows the govc version", &[switch("l", "-l")], 0, 0, "no arguments"),
        arguments_problem: None,
    },
    ReadCommand {
        name: "datacenter.info",
        spec: spec(
            "shows datacenters with their host, cluster, VM, network and datastore counts",
            &[JSON_FLAG, DATACENTER_FLAG],
            0,
            UNLIMITED,
            "[DATACENTER]...",
        ),
        arguments_problem: None,
    },
    ReadCommand {
        name: "ls",
        spec: CommandSpec {
            refused_flags: &[(
                "json",
                "with -json govc loads EVERY property of each object it lists (a VM's config.extraConfig, vApp properties and notes included); run govc ls without -json, govc find -json for paths, or govc object.collect -s OBJECT runtime.powerState for state",
            )],
            ..spec(
                "lists inventory objects",
                &[
                    DATACENTER_FLAG,
                    switch("l", "-l"),
                    switch("L", "-L"),
                    switch("i", "-i"),
                    value("t", "-t TYPE", Some(type_name_problem)),
                ],
                0,
                UNLIMITED,
                "[PATH]...",
            )
        },
        arguments_problem: None,
    },
    ReadCommand {
        name: "find",
        spec: CommandSpec {
            unknown_flag_hint: Some(find_unknown_flag_hint),
            ..spec(
                "searches the inventory",
                &[
                    JSON_FLAG,
                    DATACENTER_FLAG,
                    switch("l", "-l"),
                    switch("i", "-i"),
                    repeatable(value("type", "-type TYPE", Some(type_name_problem))),
                    value("name", "-name NAME", None),
                    value("maxdepth", "-maxdepth N", Some(max_depth_problem)),
                ],
                0,
                UNLIMITED,
                "[ROOT] [-KEY VALUE]...",
            )
        },
        arguments_problem: Some(find_arguments_problem),
    },
    ReadCommand {
        name: "vm.info",
        spec: CommandSpec {
            refused_flags: &[
                (
                    "e",
                    "it prints the VM's extraConfig, where guestinfo.* keys (cloud-init user data, passwords) live",
                ),
                (
                    "json",
                    "it loads EVERY property of the VM, config.extraConfig included; run govc vm.info without -json, or govc object.collect -s VM runtime.powerState",
                ),
                (
                    "waitip",
                    "it waits until the VM has an IP address and can block for the whole timeout",
                ),
            ],
            search_flags: VM_SEARCH_FLAGS,
            search_reason: VM_SEARCH_FLAG_REASON,
            ..spec(
                "shows virtual machine state, host, guest OS, IP address and VMware Tools status",
                &[DATACENTER_FLAG, switch("r", "-r"), switch("g", "-g"), switch("t", "-t")],
                1,
                UNLIMITED,
                "the VM to show: govc vm.info [-r] VM...",
            )
        },
        arguments_problem: None,
    },
    ReadCommand {
        name: "host.info",
        spec: CommandSpec {
            refused_flags: &[(
                "json",
                "it loads EVERY property of the host, advanced settings included; run govc host.info without -json, or govc object.collect -s HOST runtime.connectionState",
            )],
            ..spec(
                "shows ESXi host hardware, CPU and memory usage, and connection state",
                &[DATACENTER_FLAG, HOST_FLAG],
                0,
                UNLIMITED,
                "[HOST]...",
            )
        },
        arguments_problem: None,
    },
    ReadCommand {
        name: "host.service.ls",
        spec: spec(
            "lists an ESXi host's services and whether they are running",
            &[JSON_FLAG, DATACENTER_FLAG, HOST_FLAG],
            0,
            0,
            "no arguments (name the host with -host HOST)",
        ),
        arguments_problem: None,
    },
    ReadCommand {
        name: "host.date.info",
        spec: spec(
            "shows an ESXi host's clock and NTP configuration",
            &[JSON_FLAG, DATACENTER_FLAG, HOST_FLAG],
            0,
            0,
            "no arguments (name the host with -host HOST)",
        ),
        arguments_problem: None,
    },
    ReadCommand {
        name: "datastore.info",
        spec: spec(
            "shows datastore type, capacity and free space",
            &[JSON_FLAG, DATACENTER_FLAG],
            0,
            UNLIMITED,
            "[DATASTORE]...",
        ),
        arguments_problem: None,
    },
    ReadCommand {
        name: "pool.info",
        spec: spec(
            "shows resource pool limits, reservations and usage",
            &[JSON_FLAG, DATACENTER_FLAG],
            1,
            UNLIMITED,
            "the pool to show: govc pool.info POOL...",
        ),
        arguments_problem: None,
    },
    ReadCommand {
        name: "events",
        spec: CommandSpec {
            refused_flags: &[(
                "f",
                "it follows the event stream until the command times out; use -n N for the last N events",
            )],
            ..spec(
                "lists recent vCenter events",
                &[
                    JSON_FLAG,
                    DATACENTER_FLAG,
                    value("n", "-n N", Some(count_problem)),
                    switch("l", "-l"),
                    repeatable(value("type", "-type EVENTTYPE", Some(event_type_problem))),
                ],
                0,
                UNLIMITED,
                "[PATH]...",
            )
        },
        arguments_problem: None,
    },
    ReadCommand {
        name: "tasks",
        spec: CommandSpec {
            refused_flags: &[(
                "f",
                "it follows task updates until the command times out; use -n N for the last N tasks",
            )],
            ..spec(
                "lists recent vCenter tasks",
                &[
                    JSON_FLAG,
                    DATACENTER_FLAG,
                    value("n", "-n N", Some(count_problem)),
                    switch("l", "-l"),
                ],
                0,
                1,
                "[PATH]",
            )
        },
        arguments_problem: None,
    },
    ReadCommand {
        name: "metric.ls",
        spec: spec(
            "lists the performance metrics an object has",
            &[
                JSON_FLAG,
                DATACENTER_FLAG,
                switch("l", "-l"),
                switch("L", "-L"),
                value("i", "-i INTERVAL", Some(interval_problem)),
            ],
            1,
            UNLIMITED,
            "the object whose metrics to list: govc metric.ls PATH",
        ),
        arguments_problem: None,
    },
    ReadCommand {
        name: "metric.sample",
        spec: CommandSpec {
            refused_flags: &[("plot", "it pipes the samples into gnuplot, another program")],
            ..spec(
                "samples performance metrics of an object",
                &[
                    JSON_FLAG,
                    DATACENTER_FLAG,
                    value("n", "-n N", Some(count_problem)),
                    value("i", "-i INTERVAL", Some(interval_problem)),
                    switch("t", "-t"),
                    value("instance", "-instance INSTANCE", None),
                ],
                2,
                UNLIMITED,
                "an object and at least one metric: govc metric.sample PATH... METRIC... (such as cpu.usage.average)",
            )
        },
        arguments_problem: None,
    },
    ReadCommand {
        name: "object.collect",
        spec: CommandSpec {
            refused_flags: &[
                ("n", "it waits for property updates until the command times out"),
                ("wait", "it waits for property updates until the command times out"),
                ("R", "it reads a request from a file"),
                ("O", "it prints a request instead of collecting"),
                ("o", "it prints an object's whole structure"),
            ],
            ..spec(
                "reads allowlisted runtime and health properties of an object",
                &[
                    JSON_FLAG,
                    DATACENTER_FLAG,
                    switch("s", "-s"),
                    repeatable(value("type", "-type TYPE", Some(type_name_problem))),
                ],
                2,
                UNLIMITED,
                "an object and at least one property",
            )
        },
        arguments_problem: Some(collect_arguments_problem),
    },
    ReadCommand {
        name: "tags.ls",
        spec: spec(
            "lists vCenter tags",
            &[JSON_FLAG, value("c", "-c CATEGORY", None)],
            0,
            0,
            "no arguments",
        ),
        arguments_problem: None,
    },
];

// ---------------------------------------------------------------------------
// Write commands
// ---------------------------------------------------------------------------

type WriteEvaluator = fn(&[String], &ParsedGovcArgs, &str) -> ResourceCommandPolicyResult;

struct WriteCommand {
    name: &'static str,
    spec: CommandSpec,
    evaluate: WriteEvaluator,
}

struct PowerOperation {
    flag: &'static str,
    /// One VM of this operation is SafeWrite.
    safe: bool,
    /// -force may go with it.
    allows_force: bool,
    describe: fn(&str) -> String,
}

const POWER_OPERATIONS: &[PowerOperation] = &[
    PowerOperation {
        flag: "on",
        safe: true,
        allows_force: false,
        describe: |what| format!("powers on {what}"),
    },
    PowerOperation {
        flag: "r",
        safe: true,
        allows_force: false,
        describe: |what| format!("reboots the guest OS of {what} gracefully through VMware Tools"),
    },
    PowerOperation {
        flag: "s",
        safe: false,
        allows_force: false,
        describe: |what| {
            format!("shuts down the guest OS of {what} through VMware Tools; it stays off until someone powers it on")
        },
    },
    PowerOperation {
        flag: "off",
        safe: false,
        allows_force: true,
        describe: |what| {
            format!("powers off {what} at once, like pulling the plug: unsaved guest data is lost")
        },
    },
    PowerOperation {
        flag: "reset",
        safe: false,
        allows_force: true,
        describe: |what| {
            format!(
                "hard-resets {what}, like pressing its reset button: unsaved guest data is lost"
            )
        },
    },
    PowerOperation {
        flag: "suspend",
        safe: false,
        allows_force: false,
        describe: |what| {
            format!("suspends {what}: its guest stops running until someone resumes it")
        },
    },
];

const POWER_OPERATION_CHOICES: &str =
    "-on, -r (guest reboot), -s (guest shutdown), -off, -reset or -suspend";

fn evaluate_power(
    argv: &[String],
    parsed: &ParsedGovcArgs,
    command: &str,
) -> ResourceCommandPolicyResult {
    let chosen: Vec<&PowerOperation> = POWER_OPERATIONS
        .iter()
        .filter(|operation| parsed.is_on(operation.flag))
        .collect();
    let operation = match chosen.as_slice() {
        [] => {
            return denied_result(
                argv,
                format!("govc vm.power needs exactly one operation: {POWER_OPERATION_CHOICES}"),
            )
        }
        [only] => *only,
        several => {
            return denied_result(
                argv,
                format!(
                "govc vm.power takes exactly one operation, not {}; run one command per operation",
                several
                    .iter()
                    .map(|operation| format!("-{}", operation.flag))
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
            )
        }
    };
    let force = parsed.is_on("force");
    if force && !operation.allows_force {
        return denied_result(
            argv,
            format!(
                "-force goes only with -off or -reset: with -{} it {}; drop -force",
                operation.flag,
                if operation.flag == "r" || operation.flag == "s" {
                    "falls back to a hard reset or power-off when VMware Tools is not running"
                } else {
                    "ignores the VM's power state"
                }
            ),
        );
    }
    let vms = &parsed.positionals;
    // A bare name is searched for through the whole VM folder tree; a path names at most one.
    let bare_names = vms.iter().filter(|vm| !vm.contains('/')).count();
    let what = if vms.len() == 1 && bare_names == 1 {
        format!(
            "every virtual machine named {} (in any folder)",
            vms.first().map_or("", String::as_str)
        )
    } else {
        describe_objects(vms, "virtual machine", "virtual machines")
    };
    let safe = operation.safe && vms.len() == 1 && bare_names == 0;
    let mut reason = (operation.describe)(&what);
    if force {
        reason.push_str("; -force ignores an error about the VM's current power state");
    }
    if operation.safe && vms.len() > 1 {
        reason.push_str("; a power operation on more than one VM needs approval");
    } else if operation.safe && !safe {
        reason.push_str(&format!("; govc applies a bare name to every VM that has it, so this needs approval: name the VM by its inventory path (/DATACENTER/vm/FOLDER/{}) to make it a safe change", vms.first().map_or("", String::as_str)));
    } else if vms.len() > 1 && bare_names > 0 {
        reason.push_str("; each bare name covers every VM that has it, in any folder");
    }
    allowed_result(
        argv,
        command,
        if safe {
            ResourceCommandTier::SafeWrite
        } else {
            ResourceCommandTier::RiskyWrite
        },
        reason,
        vms.clone(),
        false,
    )
}

fn evaluate_migrate(
    argv: &[String],
    parsed: &ParsedGovcArgs,
    command: &str,
) -> ResourceCommandPolicyResult {
    let mut destinations: Vec<String> = Vec::new();
    if let Some(host) = parsed.last_value("host") {
        destinations.push(format!("host {host}"));
    }
    if let Some(pool) = parsed.last_value("pool") {
        destinations.push(format!("resource pool {pool}"));
    }
    if let Some(datastore) = parsed.last_value("ds") {
        destinations.push(format!("datastore {datastore}"));
    }
    if destinations.is_empty() {
        return denied_result(
            argv,
            "govc vm.migrate needs a destination: -host HOST, -pool POOL or -ds DATASTORE",
        );
    }
    let vms = &parsed.positionals;
    allowed_result(
        argv,
        command,
        ResourceCommandTier::RiskyWrite,
        format!(
            "migrates {} to {} (vMotion / Storage vMotion); moving a running VM always needs a human",
            describe_objects(vms, "virtual machine", "virtual machines"),
            destinations.join(", ")
        ),
        vms.clone(),
        true,
    )
}

/// Why the host of host.maintenance.* is refused: a path can name a whole cluster.
fn maintenance_host_problem(host: &str, command: &str) -> Option<String> {
    host.contains('/').then(|| {
        format!("govc {command} takes the ESXi host's own name, not the inventory path \"{host}\": govc applies it to every host of a cluster a path names, while a bare name only ever matches hosts. Write the host's name as govc ls /DATACENTER/host/CLUSTER lists it")
    })
}

fn evaluate_maintenance_enter(
    argv: &[String],
    parsed: &ParsedGovcArgs,
    command: &str,
) -> ResourceCommandPolicyResult {
    let host = parsed.positionals.first().map_or("", String::as_str);
    if let Some(problem) = maintenance_host_problem(host, command) {
        return denied_result(argv, problem);
    }
    allowed_result(
        argv,
        command,
        ResourceCommandTier::RiskyWrite,
        format!("puts the ESXi host {host} into maintenance mode: every VM running on it must move off (or the task waits), so it always needs a human"),
        vec![host.to_string()],
        true,
    )
}

fn evaluate_maintenance_exit(
    argv: &[String],
    parsed: &ParsedGovcArgs,
    command: &str,
) -> ResourceCommandPolicyResult {
    let host = parsed.positionals.first().map_or("", String::as_str);
    if let Some(problem) = maintenance_host_problem(host, command) {
        return denied_result(argv, problem);
    }
    allowed_result(
        argv,
        command,
        ResourceCommandTier::RiskyWrite,
        format!(
            "takes the ESXi host {host} out of maintenance mode, so it runs virtual machines again"
        ),
        vec![host.to_string()],
        false,
    )
}

const MAINTENANCE_REFUSED_FLAGS: &[(&str, &str)] = &[(
    "evacuate",
    "evacuating powered-off VMs as well is not something this policy allows",
)];

const WRITE_COMMANDS: &[WriteCommand] = &[
    WriteCommand {
        name: "vm.power",
        spec: CommandSpec {
            refused_flags: &[
                (
                    "standby",
                    "guest standby is not an operation this policy allows; use -s (guest shutdown) or -suspend",
                ),
                (
                    "M",
                    "it powers VMs on through the datacenter as one batch; power on one VM per command",
                ),
                ("wait", "the command must wait for the operation, so its outcome is known"),
            ],
            search_flags: VM_SEARCH_FLAGS,
            search_reason: VM_SEARCH_FLAG_REASON,
            ..spec(
                "changes a virtual machine's power state",
                &[
                    WRITE_DATACENTER_FLAG,
                    switch("on", "-on"),
                    switch("r", "-r"),
                    switch("s", "-s"),
                    switch("off", "-off"),
                    switch("reset", "-reset"),
                    switch("suspend", "-suspend"),
                    switch("force", "-force"),
                ],
                1,
                UNLIMITED,
                "the VM to act on: govc vm.power -on VM",
            )
        },
        evaluate: evaluate_power,
    },
    WriteCommand {
        name: "vm.migrate",
        spec: CommandSpec {
            search_flags: VM_SEARCH_FLAGS,
            search_reason: VM_SEARCH_FLAG_REASON,
            ..spec(
                "migrates virtual machines",
                &[
                    WRITE_DATACENTER_FLAG,
                    value("host", "-host HOST", Some(object_name_problem)),
                    value("pool", "-pool POOL", Some(object_name_problem)),
                    value("ds", "-ds DATASTORE", Some(object_name_problem)),
                ],
                1,
                UNLIMITED,
                "the VM to move: govc vm.migrate -host HOST VM",
            )
        },
        evaluate: evaluate_migrate,
    },
    WriteCommand {
        name: "host.maintenance.enter",
        spec: CommandSpec {
            refused_flags: MAINTENANCE_REFUSED_FLAGS,
            search_flags: HOST_SEARCH_FLAGS,
            search_reason: HOST_SEARCH_FLAG_REASON,
            ..spec(
                "puts an ESXi host into maintenance mode",
                &[WRITE_DATACENTER_FLAG],
                1,
                1,
                "exactly one host (one command per host): govc host.maintenance.enter HOST",
            )
        },
        evaluate: evaluate_maintenance_enter,
    },
    WriteCommand {
        name: "host.maintenance.exit",
        spec: CommandSpec {
            refused_flags: MAINTENANCE_REFUSED_FLAGS,
            search_flags: HOST_SEARCH_FLAGS,
            search_reason: HOST_SEARCH_FLAG_REASON,
            ..spec(
                "takes an ESXi host out of maintenance mode",
                &[WRITE_DATACENTER_FLAG],
                1,
                1,
                "exactly one host (one command per host): govc host.maintenance.exit HOST",
            )
        },
        evaluate: evaluate_maintenance_exit,
    },
];

// ---------------------------------------------------------------------------
// Denied commands
// ---------------------------------------------------------------------------

struct DeniedCommandFamily {
    names: &'static [&'static str],
    prefixes: &'static [&'static str],
    reason: &'static str,
}

/// Commands a model reaches for, refused with a reason that names the risk.
const DENIED_COMMAND_FAMILIES: &[DeniedCommandFamily] = &[
    DeniedCommandFamily {
        names: &["env"],
        prefixes: &[],
        reason: "it prints the agent's GOVC_* settings, its vCenter password included",
    },
    DeniedCommandFamily {
        names: &[],
        prefixes: &["guest.", "vm.guest."],
        reason: "it runs programs, moves files or changes accounts inside a VM's guest OS",
    },
    DeniedCommandFamily {
        names: &["vm.console", "vm.keystrokes"],
        prefixes: &["vm.vnc."],
        reason: "it opens or types into a VM's console",
    },
    DeniedCommandFamily {
        names: &[
            "vm.destroy",
            "vm.create",
            "vm.clone",
            "vm.instantclone",
            "vm.change",
            "vm.upgrade",
            "vm.register",
            "vm.unregister",
            "vm.markastemplate",
            "vm.markasvm",
            "vm.customize",
            "vm.question",
        ],
        prefixes: &[
            "vm.disk.",
            "vm.network.",
            "vm.rdm.",
            "vm.option.",
            "vm.target.",
            "vm.dataset.",
            "vm.policy.",
        ],
        reason: "it creates, deletes, re-registers or reconfigures a virtual machine",
    },
    DeniedCommandFamily {
        names: &[],
        prefixes: &["snapshot."],
        reason: "snapshot commands can revert or remove VM state and fill datastores",
    },
    DeniedCommandFamily {
        names: &[],
        prefixes: &["device.", "disk."],
        reason: "it changes a VM's virtual hardware or disks",
    },
    DeniedCommandFamily {
        names: &[],
        prefixes: &["datastore."],
        reason: "it browses, reads, writes or deletes datastore files (a VM's .vmx file holds its guestinfo secrets); only datastore.info is allowed",
    },
    DeniedCommandFamily {
        names: &[
            "host.add",
            "host.remove",
            "host.shutdown",
            "host.reboot",
            "host.disconnect",
            "host.reconnect",
            "host.service",
            "host.date.change",
        ],
        prefixes: &[
            "host.esxcli",
            "host.account.",
            "host.cert.",
            "host.option.",
            "host.portgroup.",
            "host.vswitch.",
            "host.vnic.",
            "host.storage.",
            "host.autostart.",
            "host.firewall",
        ],
        reason: "it adds, removes, restarts or reconfigures an ESXi host, or runs esxcli on it",
    },
    DeniedCommandFamily {
        names: &[],
        prefixes: &["permissions.", "role.", "sso.", "session."],
        reason: "it changes or reveals who may do what in vCenter, or its sessions",
    },
    DeniedCommandFamily {
        names: &[],
        prefixes: &["license."],
        reason: "it changes vCenter licensing",
    },
    DeniedCommandFamily {
        names: &[],
        prefixes: &["import.", "export.", "library."],
        reason: "it moves VM images, OVFs or content-library items in or out of vCenter",
    },
    DeniedCommandFamily {
        names: &["option.set", "option.ls"],
        prefixes: &[],
        reason: "it reads or changes vCenter advanced settings, which can hold credentials",
    },
    DeniedCommandFamily {
        names: &[
            "object.destroy",
            "object.rename",
            "object.mv",
            "object.method",
            "object.reload",
            "object.save",
        ],
        prefixes: &[],
        reason: "it deletes, renames, moves or calls methods on inventory objects",
    },
];

fn denied_family_reason(command: &str) -> Option<&'static str> {
    DENIED_COMMAND_FAMILIES
        .iter()
        .find(|family| {
            family.names.contains(&command)
                || family
                    .prefixes
                    .iter()
                    .any(|prefix| command.starts_with(prefix))
        })
        .map(|family| family.reason)
}

fn allowed_commands_sentence() -> String {
    format!(
        "read commands: {}; changes: {}",
        READ_COMMANDS
            .iter()
            .map(|command| command.name)
            .collect::<Vec<_>>()
            .join(", "),
        WRITE_COMMANDS
            .iter()
            .map(|command| command.name)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

fn evaluate_govc_argv(argv: &[String]) -> ResourceCommandPolicyResult {
    if argv.is_empty() {
        return denied_result(&[], "Empty command.");
    }
    if argv.len() > MAX_RESOURCE_COMMAND_TOKENS {
        return denied_result(
            argv,
            format!("A command may have at most {MAX_RESOURCE_COMMAND_TOKENS} words."),
        );
    }
    if argv.iter().map(|word| utf16_len(word)).sum::<usize>() > MAX_COMMAND_LENGTH_CHARS {
        return denied_result(
            argv,
            format!("Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."),
        );
    }
    if argv.first().map(String::as_str) != Some(GOVC_PROGRAM) {
        return denied_result(
            argv,
            "the govc command policy covers only commands that start with \"govc\"",
        );
    }
    let words = argv.get(1..).unwrap_or_default();
    if let Some(problem) = words.iter().find_map(|word| character_problem(word)) {
        return denied_result(argv, problem);
    }
    let command = words.first().map_or("", String::as_str);
    if command.is_empty() {
        return denied_result(
            argv,
            format!("name a govc command after \"govc\" (for example govc about, govc ls /DATACENTER/vm or govc vm.info VM); {}", allowed_commands_sentence()),
        );
    }
    if command.starts_with('-') {
        let stripped = command
            .strip_prefix("--")
            .or_else(|| command.strip_prefix('-'))
            .unwrap_or(command);
        let name = stripped.split('=').next().unwrap_or_default();
        if let Some(denied) = globally_denied_flag_reason(name) {
            return denied_result(
                argv,
                format!("-{name} is refused on every govc command: it {denied}"),
            );
        }
        return denied_result(
            argv,
            format!("\"{command}\" comes before the command: govc takes the command first and its flags after it (govc ls -l /DATACENTER/vm, not govc -l ls /DATACENTER/vm)"),
        );
    }
    let rest = words.get(1..).unwrap_or_default();
    if let Some(read) = READ_COMMANDS.iter().find(|read| read.name == command) {
        let parsed = match parse_govc_args(rest, command, &read.spec) {
            Ok(parsed) => parsed,
            Err(problem) => return denied_result(argv, problem),
        };
        let problem = match read.arguments_problem {
            Some(check) => check(&parsed, command),
            None => read_arguments_problem(&parsed, command, &read.spec),
        };
        if let Some(problem) = problem {
            return denied_result(argv, problem);
        }
        return allowed_result(
            argv,
            command,
            ResourceCommandTier::Read,
            read.spec.summary.to_string(),
            Vec::new(),
            false,
        );
    }
    if let Some(write) = WRITE_COMMANDS.iter().find(|write| write.name == command) {
        let parsed = match parse_govc_args(rest, command, &write.spec) {
            Ok(parsed) => parsed,
            Err(problem) => return denied_result(argv, problem),
        };
        if let Some(problem) = target_arguments_problem(&parsed, command, &write.spec) {
            return denied_result(argv, problem);
        }
        return (write.evaluate)(argv, &parsed, command);
    }
    if let Some(reason) = denied_family_reason(command) {
        return denied_result(
            argv,
            format!(
                "govc {command} is refused: {reason}. This policy allows {}",
                allowed_commands_sentence()
            ),
        );
    }
    let folded = command.to_lowercase();
    if folded != command
        && (READ_COMMANDS.iter().any(|read| read.name == folded)
            || WRITE_COMMANDS.iter().any(|write| write.name == folded))
    {
        return denied_result(
            argv,
            format!("govc command names are case-sensitive: write \"{folded}\", not \"{command}\""),
        );
    }
    denied_result(
        argv,
        format!(
            "\"{command}\" is not a govc command this policy allows; {}",
            allowed_commands_sentence()
        ),
    )
}

fn read_command_guide() -> String {
    [
        "- Order: `govc COMMAND [FLAGS] [ARGUMENTS]` \u{2014} the command first, flags right after it, then names or paths (govc ignores flags written after an argument). Quote names with spaces.".to_string(),
        "- `govc about` and `govc datacenter.info [DC]` \u{2014} vCenter version and datacenters. Add `-json` where listed below; `-dc DATACENTER` picks the datacenter.".to_string(),
        "- `govc ls [-l] [-L] [-i] [-t TYPE] [PATH]...` \u{2014} browse the inventory: `/DC/vm`, `/DC/host`, `/DC/datastore`, `/DC/network` (text only: -json is refused because it loads every property of each object).".to_string(),
        format!("- `govc find [-l] [-i] [-type T] [-name GLOB] [-maxdepth N] [ROOT] [-KEY VALUE]...` \u{2014} search (types: m VM, h host, s datastore, c cluster, p pool; -json ok). Filters after ROOT: -type, -name and the properties {COLLECTABLE_PROPERTY_LIST}, e.g. `govc find . -type m -runtime.powerState poweredOff`."),
        "- `govc vm.info [-r] [-t] VM...` \u{2014} power state, host, guest OS, IP, VMware Tools (text only: -json and -e are refused because they include extraConfig).".to_string(),
        "- `govc host.info [-host HOST] [HOST...]` (text only), `govc host.service.ls -host HOST`, `govc host.date.info -host HOST` \u{2014} ESXi host state, services, clock.".to_string(),
        "- `govc datastore.info [DS...]`, `govc pool.info POOL...` \u{2014} capacity, free space, pool limits (-json ok).".to_string(),
        format!("- `govc events [-n N] [-l] [-type EVENTTYPE] [PATH...]`, `govc tasks [-n N] [-l] [PATH]` \u{2014} recent events and tasks, N up to {GOVC_MAX_RECORD_COUNT} (no -f)."),
        "- `govc metric.ls PATH`, `govc metric.sample [-n N] [-i real|day|week|month|year] [-instance X] [-t] PATH... METRIC...` \u{2014} e.g. `govc metric.sample -n 12 /DC/vm/web-01 cpu.usage.average mem.usage.average`.".to_string(),
        format!("- `govc object.collect [-s] [-type T] OBJECT PROPERTY...` \u{2014} only {COLLECTABLE_PROPERTY_LIST}, e.g. `govc object.collect -s /DC/vm/web-01 runtime.powerState`."),
        "- `govc tags.ls [-c CATEGORY]`, `govc version`.".to_string(),
        "- Refused: -u, -k, -cert, -key, -tls-*, -debug, -trace, -dump, -xml, -persist-session; guest.*, datastore file access, esxcli, env, option.ls, and every command not listed.".to_string(),
    ]
    .join("\n")
}

fn write_command_guide() -> String {
    [
        "- `govc vm.power -on VM` and `govc vm.power -r VM` (graceful guest reboot through VMware Tools) on ONE VM named by its inventory path (`/DC/vm/FOLDER/NAME`): SafeWrite \u{2014} runs unattended in Automatic mode.",
        "- `govc vm.power -s VM` (guest shutdown), `-off`, `-reset`, `-suspend` (`-force` only with -off or -reset), any power operation on more than one VM, and any power operation on a bare VM name (govc acts on every VM with that name, in any folder): RiskyWrite \u{2014} needs approval unless the resource's allowlist names it or approvals are bypassed.",
        "- `govc host.maintenance.exit HOST` (one host, by its bare name): RiskyWrite.",
        "- `govc vm.migrate -host HOST|-pool POOL|-ds DATASTORE VM...` and `govc host.maintenance.enter HOST` (bare host name): RiskyWrite that always needs a human.",
        "- Name every VM exactly \u{2014} by its full inventory path (/DC/vm/FOLDER/NAME), or its name \u{2014} and every ESXi host by its name only (a path could name a whole cluster); no wildcards (* ? [ ]) and never a managed object reference (vm-42, VirtualMachine:vm-42). Flags go before the names; one operation per command.",
        "- Refused: vm.destroy/create/clone/change/upgrade/register/unregister, vm.console, snapshot.*, device.*, disk.*, guest.*, datastore.rm/upload/download/cp/mv, host.add/remove/reboot/shutdown/esxcli, permissions/role/sso/session, license, import/export/library, option.set.",
    ]
    .join("\n")
}

/// The object's own name: the last segment of an inventory path (`govcInventoryName`).
pub fn govc_inventory_name(value: &str) -> &str {
    js_trim(value)
        .split('/')
        .rfind(|segment| !segment.is_empty())
        .unwrap_or("")
}

/// Does a protected entry name this target (`isProtectedGovcTarget`)? vCenter reaches one VM by
/// many inventory paths, so both are compared by the object's own name, case-insensitively, with
/// `*` in the entry.
pub fn is_protected_govc_target(target: &str, protected_target: &str) -> bool {
    let name = govc_inventory_name(target).to_lowercase();
    let protected_name = govc_inventory_name(protected_target).to_lowercase();
    !name.is_empty()
        && !protected_name.is_empty()
        && (protected_name == name || glob_matches_target(&protected_name, &name))
}

/// The govc policy (`GovcCommandPolicy`).
#[derive(Debug, Clone, Copy)]
pub struct GovcCommandPolicy;

/// The one govc policy VMware vCenters are routed to.
pub static GOVC_COMMAND_POLICY: GovcCommandPolicy = GovcCommandPolicy;

impl ResourceToolPolicy for GovcCommandPolicy {
    fn name(&self) -> &'static str {
        "govc"
    }

    fn programs(&self) -> &'static [&'static str] {
        &[GOVC_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        read_command_guide()
    }

    fn write_command_guide(&self) -> String {
        write_command_guide()
    }

    fn is_protected_target(&self, target: &str, protected_target: &str) -> Option<bool> {
        Some(is_protected_govc_target(target, protected_target))
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_govc_argv(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn govc_policy_bounds_helpers_and_protected_target_matching() {
        assert_eq!(evaluate_govc_argv(&[]).tier, ResourceCommandTier::Denied);
        let too_many: Vec<String> = std::iter::once("govc".to_string())
            .chain((0..=MAX_RESOURCE_COMMAND_TOKENS).map(|_| "a".to_string()))
            .collect();
        assert_eq!(
            evaluate_govc_argv(&too_many).tier,
            ResourceCommandTier::Denied
        );
        let too_long = vec!["govc".to_string(), "a".repeat(MAX_COMMAND_LENGTH_CHARS + 1)];
        assert_eq!(
            evaluate_govc_argv(&too_long).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            evaluate_govc_argv(&s(&["vmware", "about"])).tier,
            ResourceCommandTier::Denied
        );

        // Protected target matching compares last path segment case-insensitively with globs.
        assert_eq!(govc_inventory_name("/DC/vm/prod/web-01/"), "web-01");
        assert_eq!(
            GOVC_COMMAND_POLICY.is_protected_target("/DC/vm/prod/Web-01", "/DC/vm/other/web-*"),
            Some(true)
        );
        assert_eq!(
            GOVC_COMMAND_POLICY.is_protected_target("/DC/vm/prod/db-01", "web-*"),
            Some(false)
        );
        assert_eq!(
            GOVC_COMMAND_POLICY.is_protected_target("///", "web-*"),
            Some(false)
        );

        // Builder helpers produce expected rule shapes.
        let sw = switch("l", "-l");
        assert_eq!(sw.name, "l");
        assert!(!sw.repeatable);
        let val = value("n", "-n N", Some(count_problem));
        assert_eq!(val.usage, "-n N");
        let rep = repeatable(val);
        assert!(rep.repeatable);
        let sp = spec("reads info", &[], 0, 1, "VM");
        assert_eq!(sp.summary, "reads info");

        // Globally denied flags cover all special refusal families.
        for flag in [
            "-persist-session",
            "-vim-namespace",
            "-vim-version",
            "-dump",
            "-xml",
            "-h",
            "-help",
            "-debug.trace",
        ] {
            assert_eq!(
                evaluate_govc_argv(&s(&["govc", flag, "about"])).tier,
                ResourceCommandTier::Denied,
                "{flag}"
            );
        }
        assert_eq!(
            evaluate_govc_argv(&s(&["govc", "about", "-bogus-flag"])).tier,
            ResourceCommandTier::Denied
        );
    }
}
