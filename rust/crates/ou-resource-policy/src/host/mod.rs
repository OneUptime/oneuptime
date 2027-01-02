//! The host command policy (Node's `HostCommandPolicy.ts`): tiers the host's own diagnostic
//! CLIs, which a Host AI agent runs through nsenter from a privileged container that shares the
//! host's pid namespace - so every command acts on the host itself, as root.
//!
//! Programs are exact names, never paths, and every command is an argv the agent spawns without
//! a shell. What this policy bounds is each program's own vocabulary, read the way the program
//! reads it:
//! - getopt_long programs (systemctl, journalctl, df, free, uptime, ss, dmesg, lsblk, uname,
//!   top): flags anywhere, clusters of short flags read letter by letter, a short flag's value
//!   attached (`-n50`; `-n=50` is the value `=50`, as getopt reads it) or in the next word,
//!   `--flag=value`, and `--` ends the flags. A value that starts with `-` is refused unless the
//!   flag's values may, so a denied flag can never hide as another flag's value. A long flag is
//!   matched in full or refused, so no flag hides behind an abbreviation.
//! - ip reads its own options by prefix and only before the object; ps mixes UNIX, BSD and GNU
//!   options; kill takes one signal and then pids. Each has its own reader below.
//! - Unknown flags, unknown commands and anything not modelled are Denied, with a reason that
//!   names what IS allowed. Every word must be printable ASCII.
//!
//! Targets are canonical: a unit's full name as systemd resolves it (`nginx` is
//! `nginx.service`), `pid:N` for a process, and `journal` for a vacuum.

mod programs;
mod systemd_and_journal;

use crate::core::{
    denied_result, glob_matches_target, join_words, js_trim, render_resource_display_command,
    ResourceCommandPolicyResult,
};
use crate::policy::ResourceToolPolicy;
use crate::types::{ResourceCommandTier, HOST_PROGRAMS};
use programs::*;
use systemd_and_journal::*;

/// The programs, in the order the Host entry of `AI_RESOURCE_TYPE_INFO` lists them.
pub const HOST_COMMAND_PROGRAMS: &[&str] = HOST_PROGRAMS;

/// The most journal lines one `journalctl -n` may ask for.
pub const MAX_JOURNALCTL_LINES: u64 = 2000;

/// The most journal lines `systemctl status -n` may append.
pub const MAX_SYSTEMCTL_STATUS_LINES: u64 = 200;

/// The widest `top -w` may make its output.
const MAX_TOP_WIDTH: u64 = 512;

/// The largest pid Linux hands out (pid_max may be raised to 2^22).
const MAX_PID: u64 = 4_194_304;

/// The only files cat reads: kernel counters and the OS release. Compared exactly, so
/// `/proc/../etc/shadow` or `/proc//loadavg` is not one of them.
pub const HOST_READABLE_FILES: &[&str] = &[
    "/proc/loadavg",
    "/proc/meminfo",
    "/proc/uptime",
    "/proc/pressure/cpu",
    "/proc/pressure/memory",
    "/proc/pressure/io",
    "/proc/mdstat",
    "/proc/swaps",
    "/proc/mounts",
    "/proc/vmstat",
    "/proc/stat",
    "/proc/sys/fs/file-nr",
    "/proc/net/sockstat",
    "/etc/os-release",
];

/// The unit properties `systemctl show` may print. Environment and EnvironmentFiles (and every
/// other property) are left out on purpose: units keep secrets there.
pub const SYSTEMCTL_SHOW_PROPERTIES: &[&str] = &[
    "ActiveState",
    "SubState",
    "LoadState",
    "Result",
    "NRestarts",
    "ExecMainStatus",
    "ExecMainCode",
    "MainPID",
    "ExecMainPID",
    "MemoryCurrent",
    "MemoryPeak",
    "CPUUsageNSec",
    "TasksCurrent",
    "ActiveEnterTimestamp",
    "InactiveEnterTimestamp",
    "StateChangeTimestamp",
    "UnitFileState",
    "FragmentPath",
    "Restart",
    "RestartUSec",
    "TimeoutStopUSec",
    "Description",
    "Id",
];

/// Units a write never touches without a human, whatever the mode or the allowlist: remote
/// access, the service manager and its helpers, the message bus and authorization, the network
/// stack, consoles, the container runtimes and node agents, the firewall, user managers, and the
/// package upgrades a distribution runs on a timer. Globs over the unit's name without its type
/// suffix, compared case-insensitively; the aliases systemd ships for these units are listed too.
pub const PROTECTED_HOST_UNIT_PATTERNS: &[&str] = &[
    "ssh",
    "ssh@*",
    "sshd",
    "sshd@*",
    "sshd-*",
    "systemd-*",
    "udev",
    "dbus*",
    "polkit*",
    "NetworkManager*",
    "networking",
    "network*",
    "getty@*",
    "serial-getty@*",
    "autovt@*",
    "console-getty",
    "container-getty@*",
    "apt-daily*",
    "unattended-upgrades",
    "dnf-automatic*",
    "yum-cron",
    "packagekit*",
    "system-update*",
    "docker",
    "containerd",
    "podman*",
    "crio",
    "cri-o",
    "kubelet",
    "k3s*",
    "rke2*",
    "firewalld",
    "nftables",
    "iptables",
    "ip6tables",
    "ufw",
    "user@*",
    "user-runtime-dir@*",
];

/// Units that power off, reboot, suspend or change the run state of the whole host when
/// started, the SysV runlevel aliases included. Every write to one is Denied.
const HOST_STATE_UNIT_PATTERNS: &[&str] = &[
    "poweroff",
    "reboot",
    "halt",
    "kexec",
    "shutdown",
    "suspend",
    "hibernate",
    "hybrid-sleep",
    "suspend-then-hibernate",
    "sleep",
    "soft-reboot",
    "rescue",
    "emergency",
    "exit",
    "ctrl-alt-del",
    "final",
    "umount",
    "default",
    "runlevel*",
    "initrd*",
    "factory-reset",
    "systemd-poweroff",
    "systemd-reboot",
    "systemd-halt",
    "systemd-kexec",
    "systemd-suspend",
    "systemd-hibernate",
    "systemd-hybrid-sleep",
    "systemd-suspend-then-hibernate",
    "systemd-soft-reboot",
    "systemd-exit",
];

/// Units no AI change ever starts, whatever a human approves: a root shell with no password.
const ROOT_SHELL_UNIT_PATTERNS: &[&str] = &["debug-shell"];

const ROOT_SHELL_REASON: &str = "it opens a root shell with no password on a console (tty9), for anyone who can reach the console, serial line, IPMI or VNC session";

/// The unit types systemd knows; a name without one of these is a service.
const SYSTEMD_UNIT_TYPES: &[&str] = &[
    "service",
    "socket",
    "device",
    "mount",
    "automount",
    "swap",
    "target",
    "path",
    "timer",
    "slice",
    "scope",
];

/// Unit types a start/stop/restart/reload fans out from: a human decides.
const FAN_OUT_UNIT_TYPES: &[&str] = &["target", "mount", "automount", "swap"];

/// Unit types no AI change ever acts on directly.
const UNWRITABLE_UNIT_TYPES: &[&str] = &["slice", "scope", "device"];

// ---------------------------------------------------------------------------
// The patterns Node writes as regular expressions, as plain character checks.
// ---------------------------------------------------------------------------

/// A word whose first byte passes `first` and every other byte `rest`, `min..=max` bytes long.
fn is_word(
    word: &str,
    min: usize,
    max: usize,
    first: impl Fn(u8) -> bool,
    rest: impl Fn(u8) -> bool,
) -> bool {
    let bytes = word.as_bytes();
    match bytes.split_first() {
        None => min == 0,
        Some((head, tail)) => {
            bytes.len() >= min
                && bytes.len() <= max
                && first(*head)
                && tail.iter().all(|b| rest(*b))
        }
    }
}

fn is_unit_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'@' | b'_' | b'.' | b':' | b'\\')
}

/// `UNIT_NAME_REGEX`: letters, digits and `@ _ . : \ -`, not led by `-`, at most 256.
fn is_unit_name(word: &str) -> bool {
    is_word(word, 1, 256, is_unit_name_byte, |b| {
        is_unit_name_byte(b) || b == b'-'
    })
}

fn is_unit_pattern_byte(b: u8) -> bool {
    is_unit_name_byte(b) || matches!(b, b'*' | b'?' | b'[' | b']')
}

/// `UNIT_PATTERN_REGEX`: a unit name that may glob.
fn is_unit_pattern(word: &str) -> bool {
    is_word(word, 1, 256, is_unit_pattern_byte, |b| {
        is_unit_pattern_byte(b) || b == b'-'
    })
}

fn is_digits(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())
}

/// `PRINTABLE_ASCII_REGEX`: every character from space to tilde.
fn is_printable_ascii(word: &str) -> bool {
    word.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// The canonical name of a unit as systemd resolves it: a name without a known type suffix is a
/// service (`nginx` -> `nginx.service`, `nginx.foo` -> `nginx.foo.service`).
pub fn canonical_systemd_unit_name(name: &str) -> String {
    let suffix = name.rfind('.').map_or("", |dot| &name[dot + 1..]);
    if SYSTEMD_UNIT_TYPES.contains(&suffix) {
        name.to_string()
    } else {
        format!("{name}.service")
    }
}

fn unit_stem(canonical_name: &str) -> &str {
    canonical_name
        .rfind('.')
        .map_or("", |dot| &canonical_name[..dot])
}

fn unit_type(canonical_name: &str) -> &str {
    canonical_name
        .rfind('.')
        .map_or(canonical_name, |dot| &canonical_name[dot + 1..])
}

/// The first pattern that names this unit stem, case-insensitively.
fn matching_unit_pattern(patterns: &'static [&'static str], stem: &str) -> Option<&'static str> {
    let folded = stem.to_lowercase();
    patterns
        .iter()
        .copied()
        .find(|pattern| glob_matches_target(&pattern.to_lowercase(), &folded))
}

// ---------------------------------------------------------------------------
// What each program allows, appended to every refusal so the model learns what it CAN run.
// ---------------------------------------------------------------------------

const SYSTEMCTL_ALLOWED: &str = "systemctl reads with status, is-active, is-failed, is-enabled, is-system-running, list-units, list-unit-files, list-timers, list-sockets, list-jobs, list-dependencies and show UNIT -p PROPERTY, and changes units with restart, start, reload, try-restart, reload-or-restart, reset-failed and stop (flags: --no-pager, -l, -a, -q, -n N, -o short|cat|json, --plain, --no-legend, --failed, --state=S, --type=T, --reverse, --value)";

const JOURNALCTL_ALLOWED: &str = "journalctl reads with -u UNIT, -t IDENTIFIER, -p PRIORITY, -g REGEX, -k, -b [BOOT], -S/--since and -U/--until TIME, -o short|short-iso|short-precise|short-monotonic|cat|json|with-unit, -r, -x, -q, --utc, --no-hostname and --no-pager, bounded by -n N (at most 2000) or --since; --list-boots and --disk-usage work too, and --vacuum-size=, --vacuum-time= and --vacuum-files= remove archived journal files (a change that needs approval)";

const DF_ALLOWED: &str =
    "df takes -h, -H, -i, -k, -T, -P, -a, -l, --total, -t TYPE, -x TYPE and absolute paths";

const FREE_ALLOWED: &str = "free takes -b, -k, -m, -g, -h, -w, -t and --si and runs once (-s and -c would repeat until killed)";

const UPTIME_ALLOWED: &str = "uptime takes -p and -s";

const PS_ALLOWED: &str = "ps takes BSD options a, u, x, w, f and o FORMAT (ps aux, ps axo pid,comm), UNIX options -e, -A, -f, -F, -l, -H, -L, -T, -w, -o FORMAT, -p PID, -u USER and -C COMMAND, and --sort KEY, --no-headers and --forest";

const TOP_ALLOWED: &str =
    "top runs once in batch mode \u{2014} top -b -n 1 \u{2014} optionally with -o FIELD, -c, -w N and -H";

const SS_ALLOWED: &str = "ss takes -t, -u, -l, -n, -p, -a, -s, -x, -4, -6, -e, -i, -m, -o, -r and -H, plus a filter expression (state established, dport = :443, ...)";

const IP_ALLOWED: &str = "ip takes -br, -s, -d, -j, -p, -4 and -6, then one of addr, link, route, neigh or rule followed by show, list, ls or nothing (with optional filters such as dev eth0), or route get ADDRESS";

const DMESG_ALLOWED: &str = "dmesg takes -T, -t, -k, -x and -l LEVELS";

const LSBLK_ALLOWED: &str =
    "lsblk takes -f, -o COLUMNS, -b, -p, -J, -d, -a, -l, -n and /dev device paths";

const UNAME_ALLOWED: &str = "uname takes -a, -r, -s, -m, -n, -v and -o";

const HOSTNAMECTL_ALLOWED: &str =
    "hostnamectl runs as `hostnamectl` or `hostnamectl status`, with no flags";

const TIMEDATECTL_ALLOWED: &str = "timedatectl runs as `timedatectl`, `timedatectl status`, `timedatectl show` or `timedatectl timesync-status`, with no flags";

const KILL_ALLOWED: &str = "kill takes at most one signal (-TERM, -15, -HUP, -INT, -KILL, -9 or -s NAME; TERM when omitted) and then one or more pids from 2 up";

fn cat_allowed() -> String {
    format!(
        "cat takes no flags and reads only {}",
        join_words(HOST_READABLE_FILES)
    )
}

// ---------------------------------------------------------------------------
// A getopt_long reader, shared by the programs that parse with it.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagArity {
    /// A switch: `-l`, `--no-pager`. `--flag=value` is an error to the program.
    None,
    /// Always takes a value: attached (`-uNAME`, `--unit=NAME`) or the next word.
    Required,
    /// Takes an attached value; takes the NEXT word only when `takes_next_word` says the program
    /// would.
    Optional,
}

#[derive(Clone, Copy)]
enum ValueCheck {
    Any,
    WholeNumber(u64, u64),
    OneOf(&'static [&'static str]),
    List {
        item: fn(&str) -> bool,
        description: &'static str,
        allowed: Option<&'static [&'static str]>,
    },
    Pattern {
        matches: fn(&str) -> bool,
        description: &'static str,
    },
    Custom(fn(&str) -> Option<String>),
}

#[derive(Clone, Copy)]
struct FlagSpec {
    spellings: &'static [&'static str],
    key: &'static str,
    arity: FlagArity,
    takes_next_word: Option<fn(&str) -> bool>,
    check: ValueCheck,
    repeatable: bool,
    value_may_start_with_dash: bool,
}

#[derive(Clone, Copy)]
struct DeniedFlag {
    spellings: &'static [&'static str],
    reason: &'static str,
}

struct FlagGrammar {
    program: &'static str,
    flags: &'static [FlagSpec],
    denied: &'static [DeniedFlag],
    allowed: &'static str,
}

#[derive(Clone)]
struct ParsedFlag {
    key: &'static str,
    spelling: String,
    value: Option<String>,
}

struct ParsedArgs {
    positionals: Vec<String>,
    flags: Vec<ParsedFlag>,
}

impl ParsedArgs {
    fn has_flag(&self, key: &str) -> bool {
        self.flags.iter().any(|flag| flag.key == key)
    }
}

/// A switch: `-l`/`--full`.
const fn switch_flag(key: &'static str, spellings: &'static [&'static str]) -> FlagSpec {
    FlagSpec {
        spellings,
        key,
        arity: FlagArity::None,
        takes_next_word: None,
        check: ValueCheck::Any,
        repeatable: false,
        value_may_start_with_dash: false,
    }
}

/// A flag that always takes one value.
const fn value_flag(
    key: &'static str,
    spellings: &'static [&'static str],
    check: ValueCheck,
) -> FlagSpec {
    FlagSpec {
        spellings,
        key,
        arity: FlagArity::Required,
        takes_next_word: None,
        check,
        repeatable: false,
        value_may_start_with_dash: false,
    }
}

const fn repeatable(spec: FlagSpec) -> FlagSpec {
    FlagSpec {
        repeatable: true,
        ..spec
    }
}

const fn dash_values(spec: FlagSpec) -> FlagSpec {
    FlagSpec {
        value_may_start_with_dash: true,
        ..spec
    }
}

impl FlagGrammar {
    fn find_flag(&self, spelling: &str) -> Option<&'static FlagSpec> {
        self.flags
            .iter()
            .find(|flag| flag.spellings.contains(&spelling))
    }

    fn find_flag_by_key(&self, key: &str) -> Option<&'static FlagSpec> {
        self.flags.iter().find(|flag| flag.key == key)
    }

    fn find_denied_flag(&self, spelling: &str) -> Option<&'static DeniedFlag> {
        self.denied
            .iter()
            .find(|flag| flag.spellings.contains(&spelling))
    }

    fn describe_flag_problem(&self, spelling: &str, token: &str) -> String {
        let place = where_in_token(token, spelling);
        if let Some(denied) = self.find_denied_flag(spelling) {
            return format!(
                "{} {spelling}{place} is never allowed: {}; {}",
                self.program, denied.reason, self.allowed
            );
        }
        let abbreviation = if spelling.starts_with("--") {
            " (long flags must be written in full \u{2014} an abbreviation is refused)"
        } else {
            ""
        };
        format!(
            "{spelling}{place} is not a {} flag this policy allows{abbreviation}; {}",
            self.program, self.allowed
        )
    }
}

/// ` (in "-rf")` when the flag was read out of a cluster or an `=` form.
fn where_in_token(token: &str, spelling: &str) -> String {
    if token == spelling {
        String::new()
    } else {
        format!(" (in \"{token}\")")
    }
}

/// Read args (the program already removed) the way getopt_long would, then check every flag's
/// value and repetition. The first problem wins.
fn parse_getopt_args(args: &[String], grammar: &FlagGrammar) -> Result<ParsedArgs, String> {
    let mut positionals = Vec::new();
    let mut flags: Vec<ParsedFlag> = Vec::new();
    let mut after_double_dash = false;
    let mut index = 0usize;

    while let Some(token) = args.get(index) {
        let token = token.as_str();
        if after_double_dash || token == "-" || !token.starts_with('-') {
            positionals.push(token.to_string());
            index += 1;
            continue;
        }
        if token == "--" {
            after_double_dash = true;
            index += 1;
            continue;
        }

        if token.starts_with("--") {
            let eq = token.find('=');
            let spelling = eq.map_or(token, |at| &token[..at]);
            let spec = match grammar.find_flag(spelling) {
                Some(spec) if grammar.find_denied_flag(spelling).is_none() => spec,
                _ => return Err(grammar.describe_flag_problem(spelling, token)),
            };
            if spec.arity == FlagArity::None {
                if eq.is_some() {
                    return Err(format!(
                        "{spelling} takes no value (in \"{token}\"); {}",
                        grammar.allowed
                    ));
                }
                flags.push(ParsedFlag {
                    key: spec.key,
                    spelling: spelling.to_string(),
                    value: None,
                });
                index += 1;
                continue;
            }
            if let Some(at) = eq {
                flags.push(ParsedFlag {
                    key: spec.key,
                    spelling: spelling.to_string(),
                    value: Some(token[at + 1..].to_string()),
                });
                index += 1;
                continue;
            }
            let next = args.get(index + 1);
            if spec.arity == FlagArity::Required {
                let Some(next) = next else {
                    return Err(format!("{spelling} needs a value; {}", grammar.allowed));
                };
                flags.push(ParsedFlag {
                    key: spec.key,
                    spelling: spelling.to_string(),
                    value: Some(next.clone()),
                });
                index += 2;
                continue;
            }
            match (next, spec.takes_next_word) {
                (Some(next), Some(takes)) if takes(next) => {
                    flags.push(ParsedFlag {
                        key: spec.key,
                        spelling: spelling.to_string(),
                        value: Some(next.clone()),
                    });
                    index += 2;
                }
                _ => {
                    flags.push(ParsedFlag {
                        key: spec.key,
                        spelling: spelling.to_string(),
                        value: None,
                    });
                    index += 1;
                }
            }
            continue;
        }

        // "-abc": a cluster of short flags, read letter by letter like getopt.
        let mut rest = &token[1..];
        let mut consumed_next = false;
        while let Some(letter) = rest.chars().next() {
            let spelling = format!("-{letter}");
            let spec = match grammar.find_flag(&spelling) {
                Some(spec) if grammar.find_denied_flag(&spelling).is_none() => spec,
                _ => return Err(grammar.describe_flag_problem(&spelling, token)),
            };
            let after_letter = &rest[letter.len_utf8()..];
            if spec.arity == FlagArity::None {
                flags.push(ParsedFlag {
                    key: spec.key,
                    spelling,
                    value: None,
                });
                rest = after_letter;
                continue;
            }
            // getopt: everything after the letter is the value - "=" included.
            if !after_letter.is_empty() {
                flags.push(ParsedFlag {
                    key: spec.key,
                    spelling,
                    value: Some(after_letter.to_string()),
                });
                break;
            }
            let next = args.get(index + 1);
            if spec.arity == FlagArity::Required {
                let Some(next) = next else {
                    return Err(format!("{spelling} needs a value; {}", grammar.allowed));
                };
                flags.push(ParsedFlag {
                    key: spec.key,
                    spelling,
                    value: Some(next.clone()),
                });
                consumed_next = true;
                break;
            }
            match (next, spec.takes_next_word) {
                (Some(next), Some(takes)) if takes(next) => {
                    flags.push(ParsedFlag {
                        key: spec.key,
                        spelling,
                        value: Some(next.clone()),
                    });
                    consumed_next = true;
                }
                _ => flags.push(ParsedFlag {
                    key: spec.key,
                    spelling,
                    value: None,
                }),
            }
            break;
        }
        index += if consumed_next { 2 } else { 1 };
    }

    check_parsed_flags(&flags, grammar)?;
    Ok(ParsedArgs { positionals, flags })
}

fn check_parsed_flags(flags: &[ParsedFlag], grammar: &FlagGrammar) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for flag in flags {
        let Some(spec) = grammar.find_flag_by_key(flag.key) else {
            return Err(format!(
                "{} is not a {} flag this policy allows; {}",
                flag.spelling, grammar.program, grammar.allowed
            ));
        };
        if spec.arity != FlagArity::None {
            if seen.contains(&flag.key) && !spec.repeatable {
                return Err(format!(
                    "give {} only once; {}",
                    spec.spellings.join("/"),
                    grammar.allowed
                ));
            }
            seen.push(flag.key);
        }
        let Some(value) = flag.value.as_deref() else {
            continue;
        };
        if value.starts_with('-') && !spec.value_may_start_with_dash {
            return Err(format!(
                "the value of {} (\"{value}\") starts with \"-\": a word that looks like a flag is never taken as a value; {}",
                flag.spelling, grammar.allowed
            ));
        }
        if let Some(problem) = check_value(spec.check, value) {
            return Err(format!("{} {problem}; {}", flag.spelling, grammar.allowed));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Value checks. Each returns why the value is refused, or None.
// ---------------------------------------------------------------------------

fn check_whole_number(min: u64, max: u64, value: &str) -> Option<String> {
    let refused = || {
        Some(format!(
            "must be a whole number from {min} to {max}, not \"{value}\""
        ))
    };
    if !is_digits(value) || value.len() > 7 {
        return refused();
    }
    match value.parse::<u64>() {
        Ok(parsed) if parsed >= min && parsed <= max => None,
        _ => refused(),
    }
}

fn check_value(check: ValueCheck, value: &str) -> Option<String> {
    match check {
        ValueCheck::Any => None,
        ValueCheck::WholeNumber(min, max) => check_whole_number(min, max, value),
        ValueCheck::OneOf(allowed) => {
            if allowed.contains(&value) {
                None
            } else {
                Some(format!(
                    "must be one of {}, not \"{value}\"",
                    allowed.join(", ")
                ))
            }
        }
        ValueCheck::List {
            item,
            description,
            allowed,
        } => {
            let items: Vec<&str> = value.split(',').collect();
            if value.len() > 512 || items.len() > 32 {
                return Some(format!(
                    "is too long a list (\"{}...\")",
                    crate::core::utf16_prefix(value, 64)
                ));
            }
            for entry in items {
                if !item(entry) {
                    return Some(format!("must be {description}, not \"{value}\""));
                }
                if let Some(allowed) = allowed {
                    if !allowed.contains(&entry) {
                        return Some(format!(
                            "may only name {} \u{2014} \"{entry}\" is not one of them",
                            allowed.join(", ")
                        ));
                    }
                }
            }
            None
        }
        ValueCheck::Pattern {
            matches,
            description,
        } => {
            if matches(value) {
                None
            } else {
                Some(format!("must be {description}, not \"{value}\""))
            }
        }
        ValueCheck::Custom(custom) => custom(value),
    }
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

fn evaluate_host_argv(argv: &[String]) -> ResourceCommandPolicyResult {
    let Some(program) = argv.first() else {
        return denied_result(&[], "Empty command.");
    };
    if !HOST_COMMAND_PROGRAMS.contains(&program.as_str()) {
        return denied_result(
            argv,
            format!(
                "\"{program}\" is not a program the host command policy runs: a host command starts with {} (the name alone, never a path)",
                HOST_COMMAND_PROGRAMS.join(", ")
            ),
        );
    }
    if let Some(non_ascii) = argv.iter().find(|word| !is_printable_ascii(word)) {
        return denied_result(
            argv,
            format!("\"{non_ascii}\" holds a character that is not printable ASCII (a look-alike dash, quote or letter, or a control character); retype the command in plain ASCII"),
        );
    }
    match program.as_str() {
        "systemctl" => evaluate_systemctl(argv),
        "journalctl" => evaluate_journalctl(argv),
        "ps" => evaluate_ps(argv),
        "ip" => evaluate_ip(argv),
        "cat" => evaluate_cat(argv),
        "top" => evaluate_top(argv),
        "hostnamectl" => evaluate_status_tool(
            argv,
            &["status"],
            HOSTNAMECTL_ALLOWED,
            "the host name, OS and hardware",
        ),
        "timedatectl" => evaluate_status_tool(
            argv,
            &["status", "show", "timesync-status"],
            TIMEDATECTL_ALLOWED,
            "the clock, time zone and time synchronization",
        ),
        "kill" => evaluate_kill(argv),
        other => match simple_program(other) {
            Some(simple) => evaluate_simple_program(argv, &simple),
            None => denied_result(
                argv,
                "the host command policy could not evaluate this command",
            ),
        },
    }
}

fn read_command_guide() -> String {
    [
        "- Services: `systemctl status UNIT --no-pager -n 50`, `systemctl is-active|is-failed|is-enabled UNIT`, `systemctl list-units --failed --no-pager` (also --type=service, --state=S, --all, PATTERN), `systemctl list-timers --all`, `systemctl list-dependencies UNIT`, `systemctl show UNIT -p ActiveState,SubState,Result,NRestarts,ExecMainStatus,MainPID,MemoryCurrent` (-p is required and only unit-state properties are allowed \u{2014} never Environment, and never systemctl cat)".to_string(),
        format!("- Logs: `journalctl -u UNIT -n 200 --no-pager` \u{2014} every read needs -n N (at most {MAX_JOURNALCTL_LINES}) or --since TIME; also -p err, -k, -b [-1], --until, -g REGEX, -t IDENTIFIER, -o short-iso|json, -r, --utc; `journalctl --list-boots`, `journalctl --disk-usage`; never -f"),
        "- Resources: `uptime`, `free -m`, `df -h`, `df -i`, `lsblk -f`, `uname -a`, `hostnamectl`, `timedatectl`, `dmesg -T --level=err,warn`".to_string(),
        "- Processes: `ps aux --sort=-%cpu`, `ps -eo pid,ppid,user,%cpu,%mem,etime,stat,args --sort=-%mem`, `top -b -n 1 -o %MEM` (top needs -b -n 1)".to_string(),
        "- Network: `ss -tulpn`, `ss -s`, `ss -tn state established`, `ip -br addr`, `ip -br link`, `ip route`, `ip route get 1.1.1.1`, `ip neigh`, `ip -s link`".to_string(),
        format!("- Kernel counters: `cat /proc/loadavg` \u{2014} cat reads only {}", HOST_READABLE_FILES.join(", ")),
        "- One program per command, named without a path: no pipes, redirects, sudo, shells or other programs".to_string(),
    ]
    .join("\n")
}

fn write_command_guide() -> String {
    [
        "- SafeWrite (runs unattended when allowed): `systemctl restart|start|reload|try-restart|reload-or-restart|reset-failed UNIT` for exactly ONE service, socket, timer or path unit (targets are full unit names: nginx is nginx.service)",
        "- RiskyWrite (needs approval unless the allowlist or Bypass approval covers it): `systemctl stop UNIT`; any of the verbs above on several units; `systemctl reset-failed` with no unit; `journalctl --vacuum-time=7d` / `--vacuum-size=500M` / `--vacuum-files=N` (target journal)",
        "- Always a human: any change to a protected unit (ssh/sshd, systemd-*, udev, dbus, polkit, NetworkManager, networking, getty/autovt, docker, containerd, podman, kubelet, firewalld, nftables, iptables, ufw, user@, and the package-upgrade units apt-daily*, unattended-upgrades, dnf-automatic*, packagekit*), start/stop/restart/reload of a .target, .mount, .automount or .swap unit, and `kill [-TERM|-15|-HUP|-INT|-KILL|-9] PID` (pids from 2 up)",
        "- Never: systemctl enable/disable/mask/unmask/edit/cat/daemon-reload/daemon-reexec/isolate/kill/set-property/*-environment/clean, the power and run-state verbs and units (reboot, poweroff, halt, suspend, rescue, emergency, runlevelN, ...), debug-shell (a passwordless root shell), slices, scopes and devices, --force/--user/--host/--machine/--root, journalctl -f/--rotate/--flush, dmesg --clear, ss -K, ip changes, killing pid 1 or a process group",
    ]
    .join("\n")
}

/// The host policy (`HostCommandPolicy`).
#[derive(Debug, Clone, Copy)]
pub struct HostCommandPolicy;

/// The one host policy the dispatcher routes Host resources to.
pub static HOST_COMMAND_POLICY: HostCommandPolicy = HostCommandPolicy;

impl ResourceToolPolicy for HostCommandPolicy {
    fn name(&self) -> &'static str {
        "host"
    }

    fn programs(&self) -> &'static [&'static str] {
        HOST_COMMAND_PROGRAMS
    }

    fn read_command_guide(&self) -> String {
        read_command_guide()
    }

    fn write_command_guide(&self) -> String {
        write_command_guide()
    }

    /// An entry without a unit type names the units of that name, for systemctl takes one too:
    /// `postgresql` protects `postgresql.service`, and a socket or a timer called that
    /// (`isProtectedHostTarget`).
    fn is_protected_target(&self, target: &str, protected_target: &str) -> Option<bool> {
        let unit = target.to_lowercase();
        let name = js_trim(protected_target).to_lowercase();
        Some(
            SYSTEMD_UNIT_TYPES.contains(&unit_type(&unit))
                && glob_matches_target(&name, unit_stem(&unit)),
        )
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_host_argv(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{evaluate_command, get_write_scope_refusal};
    use crate::types::AiResourceType;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn host_policy_bounds_value_checks_and_flag_helpers() {
        assert_eq!(evaluate_host_argv(&[]).tier, ResourceCommandTier::Denied);
        assert_eq!(
            evaluate_host_argv(&s(&["/bin/ls"])).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(check_value(ValueCheck::Any, "anything"), None);
        let long_list = (0..35)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(check_value(
            ValueCheck::List {
                item: |_| true,
                description: "names",
                allowed: None,
            },
            &long_list
        )
        .is_some_and(|m| m.contains("too long a list")));

        let sw = switch_flag("all", &["-a", "--all"]);
        assert_eq!(sw.key, "all");
        let vf = value_flag("lines", &["-n"], ValueCheck::WholeNumber(1, 100));
        assert_eq!(vf.key, "lines");
        assert!(repeatable(sw).repeatable);
        assert!(dash_values(vf).value_may_start_with_dash);

        // Unknown flags on allowed host tools are refused cleanly.
        assert_eq!(
            evaluate_host_argv(&s(&["uptime", "--bogus-flag"])).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            evaluate_host_argv(&s(&["systemctl", "status", "--bogus", "nginx"])).tier,
            ResourceCommandTier::Denied
        );
    }

    /// systemctl reads a name without a unit type as a service.
    #[test]
    fn a_protected_name_without_a_unit_type_protects_the_units_of_that_name() {
        let refusal = |command: &str, entry: &str| {
            let result = evaluate_command(AiResourceType::Host, command);
            get_write_scope_refusal(&result, true, &[], &[entry.into()], AiResourceType::Host)
        };
        for (command, entry) in [
            ("systemctl restart postgresql", "postgresql"),
            ("systemctl stop postgresql.service", " PostgreSQL "),
            ("systemctl stop redis docker.socket", "docker"),
            ("systemctl start backup.timer", "backup"),
            ("systemctl restart php8.2-fpm", "php8.2-fpm"),
            ("systemctl restart app@blue", "app@blue"),
        ] {
            assert!(
                refusal(command, entry)
                    .is_some_and(|refusal| refusal.contains(&format!("protects ({entry})"))),
                "{command} with {entry} protected"
            );
        }
        for (command, entry) in [
            ("systemctl restart postgresql-exporter", "postgresql"),
            ("systemctl restart postgresql@14-main", "postgresql"),
            ("systemctl restart postgresql", "postgresql.timer"),
            ("systemctl restart postgresql", "service"),
            ("kill -TERM 4242", "pid"),
            ("journalctl --vacuum-time=7d", "journald"),
        ] {
            assert_eq!(refusal(command, entry), None, "{command} with {entry}");
        }
    }
}
