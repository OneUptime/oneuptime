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

use crate::core::{
    denied_result, glob_matches_target, join_words, render_resource_display_command,
    ResourceCommandPolicyResult,
};
use crate::policy::ResourceToolPolicy;
use crate::types::{ResourceCommandTier, HOST_PROGRAMS};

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
// systemctl
// ---------------------------------------------------------------------------

fn is_state_or_type_item(item: &str) -> bool {
    is_word(
        item,
        1,
        32,
        |b| b.is_ascii_lowercase(),
        |b| b.is_ascii_lowercase() || b == b'-',
    )
}

fn is_property_name(item: &str) -> bool {
    is_word(
        item,
        1,
        64,
        |b| b.is_ascii_alphabetic(),
        |b| b.is_ascii_alphabetic(),
    )
}

const SYSTEMCTL_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "systemctl",
    allowed: SYSTEMCTL_ALLOWED,
    flags: &[
        switch_flag("no-pager", &["--no-pager"]),
        switch_flag("full", &["-l", "--full"]),
        switch_flag("all", &["-a", "--all"]),
        switch_flag("quiet", &["-q", "--quiet"]),
        switch_flag("plain", &["--plain"]),
        switch_flag("no-legend", &["--no-legend"]),
        switch_flag("failed", &["--failed"]),
        switch_flag("reverse", &["--reverse"]),
        switch_flag("value", &["--value"]),
        value_flag(
            "lines",
            &["-n", "--lines"],
            ValueCheck::WholeNumber(0, MAX_SYSTEMCTL_STATUS_LINES),
        ),
        value_flag(
            "output",
            &["-o", "--output"],
            ValueCheck::OneOf(&["short", "cat", "json"]),
        ),
        repeatable(value_flag(
            "state",
            &["--state"],
            ValueCheck::List {
                item: is_state_or_type_item,
                description: "unit states such as failed,running",
                allowed: None,
            },
        )),
        repeatable(value_flag(
            "type",
            &["-t", "--type"],
            ValueCheck::List {
                item: is_state_or_type_item,
                description: "unit types such as service,timer",
                allowed: None,
            },
        )),
        repeatable(value_flag(
            "property",
            &["-p", "--property"],
            ValueCheck::List {
                item: is_property_name,
                description: "property names",
                allowed: Some(SYSTEMCTL_SHOW_PROPERTIES),
            },
        )),
        repeatable(value_flag(
            "property-value",
            &["-P"],
            ValueCheck::List {
                item: is_property_name,
                description: "property names",
                allowed: Some(SYSTEMCTL_SHOW_PROPERTIES),
            },
        )),
    ],
    denied: &[
        DeniedFlag {
            spellings: &["-H", "--host"],
            reason: "it runs the command on another machine over SSH",
        },
        DeniedFlag {
            spellings: &["-M", "--machine"],
            reason: "it talks to a container's or another machine's service manager",
        },
        DeniedFlag {
            spellings: &["-C", "--capsule"],
            reason: "it talks to a capsule's service manager",
        },
        DeniedFlag {
            spellings: &["--root", "--image", "--image-policy"],
            reason: "it operates on another root directory or a disk image",
        },
        DeniedFlag {
            spellings: &["--user", "--global"],
            reason: "it acts on user service managers; the agent acts on the host's system manager only",
        },
        DeniedFlag {
            spellings: &["--runtime"],
            reason: "it makes a unit-file change for the current boot",
        },
        DeniedFlag {
            spellings: &["-f", "--force"],
            reason: "it overrides systemd's safety checks",
        },
        DeniedFlag {
            spellings: &["-i", "--ignore-inhibitors", "--check-inhibitors"],
            reason: "it overrides shutdown and sleep inhibitors",
        },
        DeniedFlag {
            spellings: &["--job-mode"],
            reason: "it changes how queued jobs are replaced (isolate, flush and fail can stop other units)",
        },
        DeniedFlag {
            spellings: &["--wait"],
            reason: "it blocks until the unit exits, so the command would hang",
        },
        DeniedFlag {
            spellings: &["-s", "--signal", "--kill-whom", "--kill-value"],
            reason: "it picks a signal for systemctl kill, which is not allowed",
        },
        DeniedFlag {
            spellings: &["--now"],
            reason: "it pairs enable/disable with a start/stop",
        },
        DeniedFlag {
            spellings: &[
                "--firmware-setup",
                "--boot-loader-menu",
                "--boot-loader-entry",
                "--reboot-argument",
                "--when",
            ],
            reason: "it configures a reboot or power-off",
        },
    ],
};

/// How many unit words a read verb takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitOperands {
    /// No words (list-jobs, is-system-running).
    None,
    /// Any number of unit names, none included (status).
    AnyUnits,
    /// At least one unit name (is-active, show).
    SomeUnits,
    /// At most one unit name (list-dependencies).
    AtMostOneUnit,
    /// Any number of unit patterns that may glob (list-units).
    Patterns,
}

struct SystemctlReadVerb {
    flags: &'static [&'static str],
    operands: UnitOperands,
    shows: &'static str,
}

const LIST_FLAGS_FAILED_STATE_TYPE: &[&str] = &[
    "no-pager",
    "full",
    "all",
    "plain",
    "no-legend",
    "output",
    "quiet",
    "failed",
    "state",
    "type",
];
const LIST_FLAGS_STATE_TYPE: &[&str] = &[
    "no-pager",
    "full",
    "all",
    "plain",
    "no-legend",
    "output",
    "quiet",
    "state",
    "type",
];
const LIST_FLAGS_STATE: &[&str] = &[
    "no-pager",
    "full",
    "all",
    "plain",
    "no-legend",
    "output",
    "quiet",
    "state",
];
const LIST_FLAGS: &[&str] = &[
    "no-pager",
    "full",
    "all",
    "plain",
    "no-legend",
    "output",
    "quiet",
];

fn systemctl_read_verb(verb: &str) -> Option<SystemctlReadVerb> {
    let read = |flags, operands, shows| {
        Some(SystemctlReadVerb {
            flags,
            operands,
            shows,
        })
    };
    match verb {
        "status" => read(
            &["no-pager", "full", "all", "lines", "output", "quiet"],
            UnitOperands::AnyUnits,
            "the status and recent log lines of units (or of the whole service manager)",
        ),
        "is-active" => read(
            &["no-pager", "quiet"],
            UnitOperands::SomeUnits,
            "whether units are active",
        ),
        "is-failed" => read(
            &["no-pager", "quiet"],
            UnitOperands::SomeUnits,
            "whether units have failed",
        ),
        "is-enabled" => read(
            &["no-pager", "quiet", "full"],
            UnitOperands::SomeUnits,
            "whether units start at boot",
        ),
        "is-system-running" => read(
            &["no-pager", "quiet"],
            UnitOperands::None,
            "the overall state of the service manager",
        ),
        "list-units" => read(
            LIST_FLAGS_FAILED_STATE_TYPE,
            UnitOperands::Patterns,
            "the loaded units and their states",
        ),
        "list-unit-files" => read(
            LIST_FLAGS_STATE_TYPE,
            UnitOperands::Patterns,
            "the installed unit files and whether they are enabled",
        ),
        "list-timers" => read(
            LIST_FLAGS_STATE,
            UnitOperands::Patterns,
            "the timers and when they fire next",
        ),
        "list-sockets" => read(
            LIST_FLAGS_STATE,
            UnitOperands::Patterns,
            "the listening socket units",
        ),
        "list-jobs" => read(LIST_FLAGS, UnitOperands::None, "the queued jobs"),
        "list-dependencies" => read(
            &["no-pager", "full", "all", "plain", "no-legend", "reverse"],
            UnitOperands::AtMostOneUnit,
            "a unit's dependency tree",
        ),
        "show" => read(
            &[
                "no-pager",
                "full",
                "all",
                "property",
                "property-value",
                "value",
            ],
            UnitOperands::SomeUnits,
            "the allowed properties of units",
        ),
        _ => None,
    }
}

/// The changes, and how each reads on an approval card.
fn systemctl_write_action(verb: &str) -> Option<&'static str> {
    match verb {
        "restart" => Some("restarts"),
        "start" => Some("starts"),
        "reload" => Some("reloads the configuration of"),
        "try-restart" => Some("restarts (if it is running)"),
        "reload-or-restart" => Some("reloads (or else restarts)"),
        "reset-failed" => Some("clears the failed state of"),
        "stop" => Some("stops"),
        _ => None,
    }
}

/// The flags a change may carry.
const SYSTEMCTL_WRITE_FLAGS: &[&str] = &["no-pager", "quiet"];

const PERSISTENT_CONFIG_REASON: &str = "it changes which units start at boot or how they are configured, and persistent configuration is left to a human";

const HOST_STATE_REASON: &str =
    "it powers off, reboots, suspends or changes the run state of the whole host";

const ENVIRONMENT_REASON: &str = "the service manager's environment can hold secrets";

fn systemctl_denied_verb(verb: &str) -> Option<&'static str> {
    Some(match verb {
        "enable" | "disable" | "reenable" | "preset" | "preset-all" | "mask" | "unmask"
        | "link" | "revert" | "add-wants" | "add-requires" | "set-default" => {
            PERSISTENT_CONFIG_REASON
        }
        "edit" => "it opens an editor and writes a drop-in that persists",
        "cat" => "unit files can hold secrets (Environment=, credentials); read state with systemctl show UNIT -p PROPERTY instead",
        "show-environment" | "set-environment" | "unset-environment" | "import-environment" => {
            ENVIRONMENT_REASON
        }
        "daemon-reload" => "it reloads the service manager itself",
        "daemon-reexec" => "it re-executes the service manager itself",
        "isolate" => "it stops every unit the target does not need",
        "kill" => "it signals every process of a unit; use systemctl restart or stop",
        "set-property" => "it changes a unit's resource controls persistently",
        "clean" => "it deletes a unit's state, cache, log or runtime directories",
        "freeze" => "it freezes every process of a unit",
        "thaw" => "it thaws a frozen unit's processes",
        "bind" => "it mounts paths into a unit's namespace",
        "mount-image" => "it mounts an image into a unit's namespace",
        "cancel" => "it cancels queued jobs",
        "log-level" | "log-target" => "it changes the service manager's logging",
        "service-log-level" | "service-log-target" => "it changes a service's logging",
        "service-watchdogs" => "it changes the service manager's watchdogs",
        "poweroff" | "reboot" | "halt" | "kexec" | "soft-reboot" | "suspend" | "hibernate"
        | "hybrid-sleep" | "suspend-then-hibernate" | "sleep" | "switch-root" | "default"
        | "rescue" | "emergency" | "exit" => HOST_STATE_REASON,
        _ => return None,
    })
}

fn describe_unit_problem(operand: &str, verb: &str) -> String {
    format!("\"{operand}\" is not a unit name systemctl {verb} can take here: unit names use letters, digits and @ _ . : \\ - only, and globs (* ? [ ]) belong to list-units patterns; {SYSTEMCTL_ALLOWED}")
}

fn evaluate_systemctl(argv: &[String]) -> ResourceCommandPolicyResult {
    let parsed = match parse_getopt_args(argv.get(1..).unwrap_or_default(), &SYSTEMCTL_GRAMMAR) {
        Ok(parsed) => parsed,
        Err(problem) => return denied_result(argv, problem),
    };
    // No command word is list-units, as systemctl reads it.
    let verb = parsed
        .positionals
        .first()
        .map_or("list-units", String::as_str)
        .to_string();
    let operands: Vec<String> = parsed.positionals.iter().skip(1).cloned().collect();

    if let Some(reason) = systemctl_denied_verb(&verb) {
        return denied_result(
            argv,
            format!("systemctl {verb} is never allowed: {reason}; {SYSTEMCTL_ALLOWED}"),
        );
    }
    let write_action = systemctl_write_action(&verb);
    let read_verb = systemctl_read_verb(&verb);
    if write_action.is_none() && read_verb.is_none() {
        return denied_result(
            argv,
            format!("\"{verb}\" is not a systemctl command this policy allows (commands are lowercase and written in full); {SYSTEMCTL_ALLOWED}"),
        );
    }
    let allowed_flags = read_verb
        .as_ref()
        .map_or(SYSTEMCTL_WRITE_FLAGS, |read| read.flags);
    if let Some(misplaced) = parsed
        .flags
        .iter()
        .find(|flag| !allowed_flags.contains(&flag.key))
    {
        return denied_result(
            argv,
            format!(
                "{} does not apply to systemctl {verb}{}; {SYSTEMCTL_ALLOWED}",
                misplaced.spelling,
                if write_action.is_some() {
                    " (a change takes only --no-pager and --quiet)"
                } else {
                    ""
                }
            ),
        );
    }
    match (read_verb, write_action) {
        (Some(read), _) => evaluate_systemctl_read(argv, &verb, &read, &operands, &parsed),
        (None, Some(action)) => evaluate_systemctl_write(argv, &verb, action, &operands),
        (None, None) => denied_result(argv, SYSTEMCTL_ALLOWED),
    }
}

fn evaluate_systemctl_read(
    argv: &[String],
    verb: &str,
    read: &SystemctlReadVerb,
    operands: &[String],
    parsed: &ParsedArgs,
) -> ResourceCommandPolicyResult {
    match read.operands {
        UnitOperands::None if !operands.is_empty() => {
            return denied_result(
                argv,
                format!("systemctl {verb} takes no unit names; {SYSTEMCTL_ALLOWED}"),
            )
        }
        UnitOperands::SomeUnits if operands.is_empty() => {
            return denied_result(
                argv,
                format!("systemctl {verb} needs at least one unit name: systemctl {verb} UNIT; {SYSTEMCTL_ALLOWED}"),
            )
        }
        UnitOperands::AtMostOneUnit if operands.len() > 1 => {
            return denied_result(
                argv,
                format!("systemctl {verb} takes at most one unit name; {SYSTEMCTL_ALLOWED}"),
            )
        }
        _ => {}
    }
    let operand_matches: fn(&str) -> bool = if read.operands == UnitOperands::Patterns {
        is_unit_pattern
    } else {
        is_unit_name
    };
    if let Some(bad) = operands.iter().find(|operand| !operand_matches(operand)) {
        return denied_result(argv, describe_unit_problem(bad, verb));
    }
    if verb == "show" && !parsed.has_flag("property") && !parsed.has_flag("property-value") {
        return denied_result(
            argv,
            format!(
                "systemctl show must name the properties it prints with -p (for example -p ActiveState,SubState,Result,NRestarts): without -p it prints every property, Environment included, which can hold secrets. Allowed properties: {}",
                SYSTEMCTL_SHOW_PROPERTIES.join(", ")
            ),
        );
    }
    ResourceCommandPolicyResult::read(
        argv,
        verb,
        format!("systemctl {verb} shows {}; it changes nothing", read.shows),
    )
}

fn evaluate_systemctl_write(
    argv: &[String],
    verb: &str,
    action: &str,
    operands: &[String],
) -> ResourceCommandPolicyResult {
    if operands.is_empty() {
        if verb == "reset-failed" {
            return ResourceCommandPolicyResult::allowed(
                argv,
                ResourceCommandTier::RiskyWrite,
                verb,
                "systemctl reset-failed with no unit clears the failed state of EVERY failed unit (name one unit to make it a safe change)",
                Vec::new(),
                false,
            );
        }
        return denied_result(
            argv,
            format!("systemctl {verb} needs the unit it acts on: systemctl {verb} UNIT; {SYSTEMCTL_ALLOWED}"),
        );
    }

    let mut targets: Vec<String> = Vec::new();
    let mut human_reason: Option<String> = None;
    for operand in operands {
        if !is_unit_name(operand) {
            return denied_result(argv, describe_unit_problem(operand, verb));
        }
        let unit_name = canonical_systemd_unit_name(operand);
        let stem = unit_stem(&unit_name);
        let kind = unit_type(&unit_name);
        if stem.is_empty() || stem.starts_with('.') || stem.ends_with('@') {
            return denied_result(
                argv,
                format!("systemctl {verb} {operand} does not name one unit instance ({unit_name}); name the instance, as in getty@tty1.service; {SYSTEMCTL_ALLOWED}"),
            );
        }
        if let Some(state_unit) = matching_unit_pattern(HOST_STATE_UNIT_PATTERNS, stem) {
            return denied_result(
                argv,
                format!("systemctl {verb} {unit_name} is never allowed: it is a power or run-state unit ({state_unit}), and {HOST_STATE_REASON}; {SYSTEMCTL_ALLOWED}"),
            );
        }
        if matching_unit_pattern(ROOT_SHELL_UNIT_PATTERNS, stem).is_some() && verb != "reset-failed"
        {
            return denied_result(
                argv,
                format!("systemctl {verb} {unit_name} is never allowed: {ROOT_SHELL_REASON}; {SYSTEMCTL_ALLOWED}"),
            );
        }
        if verb != "reset-failed" {
            if UNWRITABLE_UNIT_TYPES.contains(&kind) {
                return denied_result(
                    argv,
                    format!("systemctl {verb} {unit_name} is never allowed: a {kind} unit groups other processes or hardware, so the change would reach everything under it \u{2014} act on the one service instead; {SYSTEMCTL_ALLOWED}"),
                );
            }
            if human_reason.is_none() && FAN_OUT_UNIT_TYPES.contains(&kind) {
                human_reason = Some(format!(
                    "{unit_name} is a {kind} unit, so the change reaches {}",
                    if kind == "target" {
                        "every unit the target pulls in"
                    } else {
                        "a filesystem or swap area and everything using it"
                    }
                ));
            }
        }
        if human_reason.is_none() {
            if let Some(pattern) = matching_unit_pattern(PROTECTED_HOST_UNIT_PATTERNS, stem) {
                human_reason = Some(format!("{unit_name} is a protected unit ({pattern}): remote access, the service manager, the network, consoles, the firewall, the container runtimes and package upgrades are only ever changed with a human's approval"));
            }
        }
        if !targets.contains(&unit_name) {
            targets.push(unit_name);
        }
    }

    let unit_list = join_words(&targets);
    if let Some(human) = human_reason {
        return ResourceCommandPolicyResult::allowed(
            argv,
            ResourceCommandTier::RiskyWrite,
            verb,
            format!("{action} {unit_list}; {human}"),
            targets,
            true,
        );
    }
    if targets.len() > 1 {
        let count = targets.len();
        return ResourceCommandPolicyResult::allowed(
            argv,
            ResourceCommandTier::RiskyWrite,
            verb,
            format!("{action} {count} units ({unit_list}); a change to more than one unit needs approval"),
            targets,
            false,
        );
    }
    if verb == "stop" {
        return ResourceCommandPolicyResult::allowed(
            argv,
            ResourceCommandTier::RiskyWrite,
            verb,
            format!("stops {unit_list}, which stays down until someone starts it again"),
            targets,
            false,
        );
    }
    ResourceCommandPolicyResult::allowed(
        argv,
        ResourceCommandTier::SafeWrite,
        verb,
        format!("{action} one unit ({unit_list}): a reversible change to that unit only"),
        targets,
        false,
    )
}

// ---------------------------------------------------------------------------
// journalctl
// ---------------------------------------------------------------------------

const PRIORITY_WORDS: &[&str] = &[
    "emerg", "alert", "crit", "err", "warning", "notice", "info", "debug", "0", "1", "2", "3", "4",
    "5", "6", "7",
];

/// `PRIORITY_REGEX`: a priority, or a range of two.
fn is_priority(value: &str) -> bool {
    match value.split_once("..") {
        Some((from, to)) => PRIORITY_WORDS.contains(&from) && PRIORITY_WORDS.contains(&to),
        None => PRIORITY_WORDS.contains(&value),
    }
}

/// `JOURNAL_TIME_REGEX`: a time journalctl reads, never anything that looks like a flag.
fn is_journal_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.first() == Some(&b'-')
        && bytes
            .get(1)
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'-')
    {
        return false;
    }
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes.iter().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b' ' | b':' | b'.' | b'+' | b'@' | b'-')
        })
}

/// `JOURNAL_LINES_WORD_REGEX`: what journalctl -n reads out of the next word.
fn is_journal_lines_word(word: &str) -> bool {
    word == "all" || is_digits(word.strip_prefix('+').unwrap_or(word))
}

fn is_signed_number(word: &str, max_digits: usize) -> bool {
    let digits = word
        .strip_prefix('+')
        .or_else(|| word.strip_prefix('-'))
        .unwrap_or(word);
    is_digits(digits) && digits.len() <= max_digits
}

/// `JOURNAL_BOOT_REGEX`: an offset, a 32-hex boot id with an optional offset, or all.
fn is_journal_boot(word: &str) -> bool {
    if word == "all" || is_signed_number(word, 6) {
        return true;
    }
    let (Some(id), Some(offset)) = (word.get(..32), word.get(32..)) else {
        return false;
    };
    id.bytes().all(|b| b.is_ascii_hexdigit())
        && (offset.is_empty()
            || ((offset.starts_with('+') || offset.starts_with('-'))
                && is_signed_number(offset, 6)))
}

fn is_journal_identifier(word: &str) -> bool {
    let set =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b':' | b'/' | b'+');
    is_word(word, 1, 128, set, |b| set(b) || b == b'-')
}

/// `JOURNAL_SIZE_REGEX`: up to six digits and an optional K, M, G or T.
fn is_journal_size(word: &str) -> bool {
    let digits = word.strip_suffix(['K', 'M', 'G', 'T']).unwrap_or(word);
    is_digits(digits) && digits.len() <= 6
}

const TIME_SPAN_UNITS: &[&str] = &[
    "", "s", "sec", "m", "min", "h", "hr", "d", "day", "days", "w", "week", "weeks", "M", "month",
    "months", "y", "year", "years",
];

/// `JOURNAL_TIME_SPAN_REGEX`: up to six digits and an optional unit.
fn is_journal_time_span(word: &str) -> bool {
    let split = word
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(word.len());
    let (digits, unit) = word.split_at(split);
    is_digits(digits) && digits.len() <= 6 && TIME_SPAN_UNITS.contains(&unit)
}

fn check_journal_lines(value: &str) -> Option<String> {
    if value == "all" {
        return Some(format!(
            "must be a number of lines (at most {MAX_JOURNALCTL_LINES}): \"all\" is unbounded"
        ));
    }
    check_whole_number(
        0,
        MAX_JOURNALCTL_LINES,
        value.strip_prefix('+').unwrap_or(value),
    )
}

fn check_grep(value: &str) -> Option<String> {
    let length = crate::core::utf16_len(value);
    if (1..=256).contains(&length) {
        None
    } else {
        Some("must be a pattern of 1 to 256 characters".to_string())
    }
}

const JOURNAL_TIME_DESCRIPTION: &str =
    "a time such as \"2024-05-01 10:00\", \"-1h\", \"yesterday\" or \"1 hour ago\"";

const JOURNALCTL_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "journalctl",
    allowed: JOURNALCTL_ALLOWED,
    flags: &[
        repeatable(value_flag(
            "unit",
            &["-u", "--unit"],
            ValueCheck::Pattern {
                matches: is_unit_pattern,
                description: "a unit name or pattern",
            },
        )),
        repeatable(value_flag(
            "identifier",
            &["-t", "--identifier"],
            ValueCheck::Pattern {
                matches: is_journal_identifier,
                description: "a syslog identifier such as sshd or kernel",
            },
        )),
        FlagSpec {
            spellings: &["-n", "--lines"],
            key: "lines",
            arity: FlagArity::Optional,
            takes_next_word: Some(is_journal_lines_word),
            check: ValueCheck::Custom(check_journal_lines),
            repeatable: false,
            value_may_start_with_dash: false,
        },
        dash_values(value_flag(
            "since",
            &["-S", "--since"],
            ValueCheck::Pattern {
                matches: is_journal_time,
                description: JOURNAL_TIME_DESCRIPTION,
            },
        )),
        dash_values(value_flag(
            "until",
            &["-U", "--until"],
            ValueCheck::Pattern {
                matches: is_journal_time,
                description: JOURNAL_TIME_DESCRIPTION,
            },
        )),
        value_flag(
            "priority",
            &["-p", "--priority"],
            ValueCheck::Pattern {
                matches: is_priority,
                description: "a priority (emerg, alert, crit, err, warning, notice, info, debug or 0-7) or a range such as err..warning",
            },
        ),
        value_flag("grep", &["-g", "--grep"], ValueCheck::Custom(check_grep)),
        FlagSpec {
            spellings: &["-b", "--boot"],
            key: "boot",
            arity: FlagArity::Optional,
            takes_next_word: Some(is_journal_boot),
            check: ValueCheck::Pattern {
                matches: is_journal_boot,
                description: "a boot offset (0, -1, ...) or a boot id",
            },
            repeatable: false,
            value_may_start_with_dash: true,
        },
        value_flag(
            "output",
            &["-o", "--output"],
            ValueCheck::OneOf(&[
                "short",
                "short-iso",
                "short-precise",
                "short-monotonic",
                "cat",
                "json",
                "with-unit",
            ]),
        ),
        switch_flag("dmesg", &["-k", "--dmesg"]),
        switch_flag("no-pager", &["--no-pager"]),
        switch_flag("utc", &["--utc"]),
        switch_flag("reverse", &["-r", "--reverse"]),
        switch_flag("no-hostname", &["--no-hostname"]),
        switch_flag("catalog", &["-x", "--catalog"]),
        switch_flag("quiet", &["-q", "--quiet"]),
        switch_flag("list-boots", &["--list-boots"]),
        switch_flag("disk-usage", &["--disk-usage"]),
        value_flag(
            "vacuum-size",
            &["--vacuum-size"],
            ValueCheck::Pattern {
                matches: is_journal_size,
                description: "a size such as 500M or 2G",
            },
        ),
        value_flag(
            "vacuum-time",
            &["--vacuum-time"],
            ValueCheck::Pattern {
                matches: is_journal_time_span,
                description: "a time span such as 7d, 2weeks or 12h",
            },
        ),
        value_flag(
            "vacuum-files",
            &["--vacuum-files"],
            ValueCheck::WholeNumber(1, 100_000),
        ),
    ],
    denied: &[
        DeniedFlag {
            spellings: &["-f", "--follow"],
            reason: "it follows the journal forever, so the command would only end at its timeout \u{2014} bound it with -n N or --since instead",
        },
        DeniedFlag {
            spellings: &["-D", "--directory", "--file", "-i", "--root", "--image", "--image-policy"],
            reason: "it reads journal files from another place than the host's journal",
        },
        DeniedFlag {
            spellings: &["-M", "--machine", "--namespace"],
            reason: "it reads another machine's or namespace's journal",
        },
        DeniedFlag {
            spellings: &["--rotate", "--flush", "--sync", "--relinquish-var", "--smart-relinquish-var"],
            reason: "it changes how journald stores the journal",
        },
        DeniedFlag {
            spellings: &["--setup-keys", "--verify", "--verify-key", "--interval", "--force"],
            reason: "it manages Forward Secure Sealing keys",
        },
        DeniedFlag {
            spellings: &["--update-catalog"],
            reason: "it rewrites the message catalog",
        },
        DeniedFlag {
            spellings: &["--cursor-file"],
            reason: "it writes a cursor file on the host",
        },
    ],
};

const VACUUM_KEYS: &[&str] = &["vacuum-size", "vacuum-time", "vacuum-files"];

fn evaluate_journalctl(argv: &[String]) -> ResourceCommandPolicyResult {
    let parsed = match parse_getopt_args(argv.get(1..).unwrap_or_default(), &JOURNALCTL_GRAMMAR) {
        Ok(parsed) => parsed,
        Err(problem) => return denied_result(argv, problem),
    };
    if let Some(first) = parsed.positionals.first() {
        return denied_result(
            argv,
            format!("journalctl takes no match words or paths here (\"{first}\"): filter with -u UNIT, -t IDENTIFIER, -p PRIORITY, -g REGEX, -k or -b; {JOURNALCTL_ALLOWED}"),
        );
    }
    let vacuums: Vec<&ParsedFlag> = parsed
        .flags
        .iter()
        .filter(|flag| VACUUM_KEYS.contains(&flag.key))
        .collect();
    if !vacuums.is_empty() {
        if let Some(other) = parsed.flags.iter().find(|flag| {
            !VACUUM_KEYS.contains(&flag.key) && flag.key != "no-pager" && flag.key != "quiet"
        }) {
            return denied_result(
                argv,
                format!("run a journal vacuum on its own ({} does not go with it), as in journalctl --vacuum-time=7d; {JOURNALCTL_ALLOWED}", other.spelling),
            );
        }
        let limits = vacuums
            .iter()
            .map(|flag| {
                format!(
                    "{}={}",
                    flag.spelling,
                    flag.value.as_deref().unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        return ResourceCommandPolicyResult::allowed(
            argv,
            ResourceCommandTier::RiskyWrite,
            "vacuum",
            format!(
                "journalctl {limits} permanently deletes archived journal files beyond the limit"
            ),
            vec!["journal".to_string()],
            false,
        );
    }
    let bounded = parsed.has_flag("lines")
        || parsed.has_flag("since")
        || parsed.has_flag("list-boots")
        || parsed.has_flag("disk-usage");
    if !bounded {
        return denied_result(
            argv,
            format!("journalctl must be bounded: add -n N (at most {MAX_JOURNALCTL_LINES} lines) or --since TIME, as in journalctl -u nginx.service -n 200 --no-pager; {JOURNALCTL_ALLOWED}"),
        );
    }
    let (verb, reason) = if parsed.has_flag("list-boots") {
        (
            "list-boots",
            "journalctl --list-boots lists the recorded boots",
        )
    } else if parsed.has_flag("disk-usage") {
        (
            "disk-usage",
            "journalctl --disk-usage shows how much disk the journal uses",
        )
    } else {
        ("logs", "journalctl reads a bounded slice of the journal")
    };
    ResourceCommandPolicyResult::read(argv, verb, reason)
}

// ---------------------------------------------------------------------------
// The one-shot getopt programs: df, free, uptime, uname, dmesg, lsblk, ss, top
// ---------------------------------------------------------------------------

/// `FILESYSTEM_TYPE_REGEX`.
fn is_filesystem_type(word: &str) -> bool {
    let first = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    is_word(word, 1, 32, first, |b| {
        first(b) || matches!(b, b'_' | b'.' | b'-')
    })
}

fn is_path_step_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'@' | b':' | b'+' | b',' | b'=' | b'%' | b'.' | b'-'
        )
}

/// `ABSOLUTE_PATH_REGEX`: `/`, or `/` and 1 to 32 steps, each one `/` apart, with an optional
/// trailing `/`.
fn is_absolute_path(word: &str) -> bool {
    let Some(rest) = word.strip_prefix('/') else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let steps: Vec<&str> = rest.split('/').collect();
    steps.len() <= 32
        && steps
            .iter()
            .all(|step| !step.is_empty() && step.bytes().all(is_path_step_byte))
}

fn is_device_step_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'@' | b'+' | b'.' | b'-')
}

/// `DEVICE_PATH_REGEX`: `/dev/` and 1 to 9 steps, no trailing `/`.
fn is_device_path(word: &str) -> bool {
    let Some(rest) = word.strip_prefix("/dev/") else {
        return false;
    };
    let steps: Vec<&str> = rest.split('/').collect();
    steps.len() <= 9
        && steps
            .iter()
            .all(|step| !step.is_empty() && step.bytes().all(is_device_step_byte))
}

fn has_dot_dot_step(path: &str) -> bool {
    path.split('/').any(|step| step == "..")
}

const DF_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "df",
    allowed: DF_ALLOWED,
    flags: &[
        switch_flag("human", &["-h", "--human-readable"]),
        switch_flag("si", &["-H", "--si"]),
        switch_flag("inodes", &["-i", "--inodes"]),
        switch_flag("kilobytes", &["-k"]),
        switch_flag("print-type", &["-T", "--print-type"]),
        switch_flag("portability", &["-P", "--portability"]),
        switch_flag("all", &["-a", "--all"]),
        switch_flag("local", &["-l", "--local"]),
        switch_flag("total", &["--total"]),
        repeatable(value_flag(
            "type",
            &["-t", "--type"],
            ValueCheck::Pattern {
                matches: is_filesystem_type,
                description: "a filesystem type such as ext4",
            },
        )),
        repeatable(value_flag(
            "exclude-type",
            &["-x", "--exclude-type"],
            ValueCheck::Pattern {
                matches: is_filesystem_type,
                description: "a filesystem type such as tmpfs",
            },
        )),
    ],
    denied: &[],
};

const FREE_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "free",
    allowed: FREE_ALLOWED,
    flags: &[
        switch_flag("bytes", &["-b", "--bytes"]),
        switch_flag("kibi", &["-k", "--kibi"]),
        switch_flag("mebi", &["-m", "--mebi"]),
        switch_flag("gibi", &["-g", "--gibi"]),
        switch_flag("human", &["-h", "--human"]),
        switch_flag("wide", &["-w", "--wide"]),
        switch_flag("total", &["-t", "--total"]),
        switch_flag("si", &["--si"]),
    ],
    denied: &[DeniedFlag {
        spellings: &["-s", "--seconds", "-c", "--count"],
        reason: "it repeats the report, so the command would run until its timeout",
    }],
};

const UPTIME_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "uptime",
    allowed: UPTIME_ALLOWED,
    flags: &[
        switch_flag("pretty", &["-p", "--pretty"]),
        switch_flag("since", &["-s", "--since"]),
    ],
    denied: &[],
};

const UNAME_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "uname",
    allowed: UNAME_ALLOWED,
    flags: &[
        switch_flag("all", &["-a", "--all"]),
        switch_flag("kernel-release", &["-r", "--kernel-release"]),
        switch_flag("kernel-name", &["-s", "--kernel-name"]),
        switch_flag("machine", &["-m", "--machine"]),
        switch_flag("nodename", &["-n", "--nodename"]),
        switch_flag("kernel-version", &["-v", "--kernel-version"]),
        switch_flag("operating-system", &["-o", "--operating-system"]),
    ],
    denied: &[],
};

const DMESG_LEVELS: &[&str] = &[
    "emerg", "alert", "crit", "err", "warn", "notice", "info", "debug",
];

/// `DMESG_LEVEL_REGEX`: a level with an optional `+` on either side.
fn is_dmesg_level(word: &str) -> bool {
    let word = word.strip_prefix('+').unwrap_or(word);
    let word = word.strip_suffix('+').unwrap_or(word);
    DMESG_LEVELS.contains(&word)
}

const DMESG_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "dmesg",
    allowed: DMESG_ALLOWED,
    flags: &[
        switch_flag("ctime", &["-T", "--ctime"]),
        switch_flag("notime", &["-t", "--notime"]),
        switch_flag("kernel", &["-k", "--kernel"]),
        switch_flag("decode", &["-x", "--decode"]),
        value_flag(
            "level",
            &["-l", "--level"],
            ValueCheck::List {
                item: is_dmesg_level,
                description:
                    "levels such as err,warn (emerg, alert, crit, err, warn, notice, info, debug)",
                allowed: None,
            },
        ),
    ],
    denied: &[
        DeniedFlag {
            spellings: &["-w", "--follow", "-W", "--follow-new"],
            reason:
                "it waits for new messages forever, so the command would only end at its timeout",
        },
        DeniedFlag {
            spellings: &["-c", "--read-clear", "-C", "--clear"],
            reason: "it clears the kernel ring buffer",
        },
        DeniedFlag {
            spellings: &[
                "-n",
                "--console-level",
                "-D",
                "--console-off",
                "-E",
                "--console-on",
            ],
            reason: "it changes what the kernel prints to the console",
        },
        DeniedFlag {
            spellings: &["-F", "--file", "-K", "--kmsg-file"],
            reason: "it reads a file instead of the kernel ring buffer",
        },
        DeniedFlag {
            spellings: &["-H", "--human"],
            reason: "it starts a pager; use -T for readable timestamps",
        },
    ],
};

/// `LSBLK_COLUMNS_REGEX`.
fn is_lsblk_column(word: &str) -> bool {
    let word = word.strip_prefix('+').unwrap_or(word);
    is_word(
        word,
        1,
        32,
        |b| b.is_ascii_alphabetic(),
        |b| b.is_ascii_alphanumeric() || matches!(b, b'%' | b':' | b'_' | b'-'),
    )
}

const LSBLK_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "lsblk",
    allowed: LSBLK_ALLOWED,
    flags: &[
        switch_flag("fs", &["-f", "--fs"]),
        switch_flag("bytes", &["-b", "--bytes"]),
        switch_flag("paths", &["-p", "--paths"]),
        switch_flag("json", &["-J", "--json"]),
        switch_flag("nodeps", &["-d", "--nodeps"]),
        switch_flag("all", &["-a", "--all"]),
        switch_flag("list", &["-l", "--list"]),
        switch_flag("noheadings", &["-n", "--noheadings"]),
        value_flag(
            "output",
            &["-o", "--output"],
            ValueCheck::List {
                item: is_lsblk_column,
                description: "column names such as NAME,SIZE,TYPE,MOUNTPOINTS",
                allowed: None,
            },
        ),
    ],
    denied: &[DeniedFlag {
        spellings: &["--sysroot"],
        reason: "it reads another root directory",
    }],
};

fn is_ss_filter_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'.'
                | b':'
                | b'/'
                | b'('
                | b')'
                | b'!'
                | b'='
                | b'<'
                | b'>'
                | b'['
                | b']'
                | b'%'
                | b'*'
                | b','
        )
}

/// `SS_FILTER_WORD_REGEX`: one word of an ss filter expression, or a whole one quoted as one.
fn is_ss_filter_word(word: &str) -> bool {
    is_word(word, 1, 256, is_ss_filter_byte, |b| {
        is_ss_filter_byte(b) || b == b' ' || b == b'-'
    })
}

const SS_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "ss",
    allowed: SS_ALLOWED,
    flags: &[
        switch_flag("tcp", &["-t", "--tcp"]),
        switch_flag("udp", &["-u", "--udp"]),
        switch_flag("listening", &["-l", "--listening"]),
        switch_flag("numeric", &["-n", "--numeric"]),
        switch_flag("processes", &["-p", "--processes"]),
        switch_flag("all", &["-a", "--all"]),
        switch_flag("summary", &["-s", "--summary"]),
        switch_flag("unix", &["-x", "--unix"]),
        switch_flag("ipv4", &["-4", "--ipv4"]),
        switch_flag("ipv6", &["-6", "--ipv6"]),
        switch_flag("extended", &["-e", "--extended"]),
        switch_flag("info", &["-i", "--info"]),
        switch_flag("memory", &["-m", "--memory"]),
        switch_flag("options", &["-o", "--options"]),
        switch_flag("resolve", &["-r", "--resolve"]),
        switch_flag("no-header", &["-H", "--no-header"]),
    ],
    denied: &[
        DeniedFlag {
            spellings: &["-K", "--kill"],
            reason: "it forcibly closes the sockets it lists",
        },
        DeniedFlag {
            spellings: &["-D", "--diag"],
            reason: "it writes raw socket data to a file",
        },
        DeniedFlag {
            spellings: &["-F", "--filter"],
            reason: "it reads the filter from a file; write the filter as words instead",
        },
        DeniedFlag {
            spellings: &["-N", "--net"],
            reason: "it switches to another network namespace",
        },
        DeniedFlag {
            spellings: &["-E", "--events"],
            reason:
                "it streams socket events forever, so the command would only end at its timeout",
        },
    ],
};

/// `TOP_FIELD_REGEX`.
fn is_top_field(word: &str) -> bool {
    let word = word
        .strip_prefix('+')
        .or_else(|| word.strip_prefix('-'))
        .unwrap_or(word);
    is_word(
        word,
        1,
        16,
        |b| b.is_ascii_alphabetic() || b == b'%',
        |b| b.is_ascii_alphanumeric() || matches!(b, b'%' | b'+' | b'.' | b'_' | b'-'),
    )
}

fn check_top_iterations(value: &str) -> Option<String> {
    if value == "1" {
        None
    } else {
        Some(format!(
            "must be 1 (top runs exactly once), not \"{value}\""
        ))
    }
}

fn starts_with_digit(word: &str) -> bool {
    word.bytes().next().is_some_and(|b| b.is_ascii_digit())
}

const TOP_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "top",
    allowed: TOP_ALLOWED,
    flags: &[
        switch_flag("batch", &["-b", "--batch-mode"]),
        value_flag(
            "iterations",
            &["-n", "--iterations"],
            ValueCheck::Custom(check_top_iterations),
        ),
        dash_values(value_flag(
            "sort",
            &["-o", "--sort-override"],
            ValueCheck::Pattern {
                matches: is_top_field,
                description: "a field name such as %CPU or %MEM",
            },
        )),
        switch_flag("cmdline", &["-c", "--cmdline-toggle"]),
        FlagSpec {
            spellings: &["-w", "--width"],
            key: "width",
            arity: FlagArity::Optional,
            takes_next_word: Some(starts_with_digit),
            check: ValueCheck::WholeNumber(1, MAX_TOP_WIDTH),
            repeatable: false,
            value_may_start_with_dash: false,
        },
        switch_flag("threads", &["-H", "--threads-show"]),
    ],
    denied: &[],
};

struct SimpleProgram {
    grammar: &'static FlagGrammar,
    /// Checks every positional word; `None` means the program takes none.
    check_operand: Option<fn(&str) -> Option<String>>,
    reason: &'static str,
}

fn df_operand(operand: &str) -> Option<String> {
    if is_absolute_path(operand) && !has_dot_dot_step(operand) {
        None
    } else {
        Some(format!(
            "\"{operand}\" is not an absolute path df can report on"
        ))
    }
}

fn lsblk_operand(operand: &str) -> Option<String> {
    if is_device_path(operand) && !has_dot_dot_step(operand) {
        None
    } else {
        Some(format!(
            "\"{operand}\" is not a /dev device path lsblk can list"
        ))
    }
}

fn ss_operand(operand: &str) -> Option<String> {
    if is_ss_filter_word(operand) {
        None
    } else {
        Some(format!(
            "\"{operand}\" is not a word of an ss filter expression"
        ))
    }
}

fn simple_program(program: &str) -> Option<SimpleProgram> {
    let simple = |grammar, check_operand, reason| {
        Some(SimpleProgram {
            grammar,
            check_operand,
            reason,
        })
    };
    match program {
        "df" => simple(
            &DF_GRAMMAR,
            Some(df_operand as fn(&str) -> Option<String>),
            "df shows filesystem space and inode use; it changes nothing",
        ),
        "free" => simple(
            &FREE_GRAMMAR,
            None,
            "free shows memory and swap use once; it changes nothing",
        ),
        "uptime" => simple(
            &UPTIME_GRAMMAR,
            None,
            "uptime shows how long the host has run and its load; it changes nothing",
        ),
        "uname" => simple(
            &UNAME_GRAMMAR,
            None,
            "uname shows the kernel and machine; it changes nothing",
        ),
        "dmesg" => simple(
            &DMESG_GRAMMAR,
            None,
            "dmesg reads the kernel ring buffer without clearing it; it changes nothing",
        ),
        "lsblk" => simple(
            &LSBLK_GRAMMAR,
            Some(lsblk_operand),
            "lsblk lists block devices; it changes nothing",
        ),
        "ss" => simple(
            &SS_GRAMMAR,
            Some(ss_operand),
            "ss lists sockets; it changes nothing",
        ),
        _ => None,
    }
}

fn evaluate_simple_program(argv: &[String], simple: &SimpleProgram) -> ResourceCommandPolicyResult {
    let parsed = match parse_getopt_args(argv.get(1..).unwrap_or_default(), simple.grammar) {
        Ok(parsed) => parsed,
        Err(problem) => return denied_result(argv, problem),
    };
    for operand in &parsed.positionals {
        let problem = match simple.check_operand {
            Some(check) => check(operand),
            None => Some(format!(
                "{} takes no words besides its flags (\"{operand}\")",
                simple.grammar.program
            )),
        };
        if let Some(problem) = problem {
            return denied_result(argv, format!("{problem}; {}", simple.grammar.allowed));
        }
    }
    ResourceCommandPolicyResult::read(
        argv,
        argv.first().cloned().unwrap_or_default(),
        simple.reason,
    )
}

fn evaluate_top(argv: &[String]) -> ResourceCommandPolicyResult {
    let parsed = match parse_getopt_args(argv.get(1..).unwrap_or_default(), &TOP_GRAMMAR) {
        Ok(parsed) => parsed,
        Err(problem) => return denied_result(argv, problem),
    };
    if let Some(first) = parsed.positionals.first() {
        return denied_result(
            argv,
            format!("top takes no words besides its flags (\"{first}\"); {TOP_ALLOWED}"),
        );
    }
    if !parsed.has_flag("batch") || !parsed.has_flag("iterations") {
        return denied_result(
            argv,
            format!("top must run once in batch mode with -b and -n 1 (without them it waits for a terminal until its timeout); {TOP_ALLOWED}"),
        );
    }
    ResourceCommandPolicyResult::read(
        argv,
        "top",
        "top prints one batch snapshot of the busiest processes; it changes nothing",
    )
}

// ---------------------------------------------------------------------------
// ps: UNIX (-ef), BSD (aux) and GNU (--sort) options, as procps reads them
// ---------------------------------------------------------------------------

/// The output keys -o/o may print and --sort may order by. Nothing here prints a process's
/// environment (only the BSD `e` modifier does, and it is Denied).
const PS_FORMAT_KEYS: &[&str] = &[
    "pid",
    "ppid",
    "pgid",
    "pgrp",
    "sid",
    "sess",
    "tid",
    "lwp",
    "spid",
    "nlwp",
    "thcount",
    "user",
    "euser",
    "ruser",
    "uname",
    "uid",
    "euid",
    "ruid",
    "group",
    "egroup",
    "rgroup",
    "gid",
    "egid",
    "rgid",
    "%cpu",
    "pcpu",
    "c",
    "cp",
    "%mem",
    "pmem",
    "rss",
    "rssize",
    "rsz",
    "vsz",
    "vsize",
    "sz",
    "size",
    "drs",
    "trs",
    "stat",
    "state",
    "s",
    "start",
    "start_time",
    "stime",
    "lstart",
    "bsdstart",
    "etime",
    "etimes",
    "time",
    "cputime",
    "cputimes",
    "bsdtime",
    "tty",
    "tt",
    "tname",
    "comm",
    "ucmd",
    "ucomm",
    "cmd",
    "args",
    "command",
    "ni",
    "nice",
    "pri",
    "priority",
    "psr",
    "wchan",
    "class",
    "cls",
    "policy",
    "rtprio",
    "f",
    "flags",
    "cgroup",
    "unit",
    "slice",
    "maj_flt",
    "min_flt",
    "majflt",
    "minflt",
    "oom",
    "oomadj",
];

fn is_ps_key_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b == b'%' || b == b'_'
}

/// `PS_FORMAT_ITEM_REGEX` (KEY, KEY:WIDTH or KEY=HEADER): the key it names, if it is one.
fn ps_format_item_key(item: &str) -> Option<&str> {
    let split = item
        .bytes()
        .position(|b| !is_ps_key_byte(b))
        .unwrap_or(item.len());
    let (key, mut rest) = item.split_at(split);
    if key.is_empty() || key.len() > 16 {
        return None;
    }
    if let Some(after) = rest.strip_prefix(':') {
        let digits = after
            .bytes()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(after.len());
        if digits == 0 || digits > 4 {
            return None;
        }
        rest = &after[digits..];
    }
    if let Some(header) = rest.strip_prefix('=') {
        let header_ok = header.len() <= 32
            && header
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'%' | b'-'));
        return header_ok.then_some(key);
    }
    rest.is_empty().then_some(key)
}

fn check_ps_format(value: &str) -> Option<String> {
    let items: Vec<&str> = value.split([',', ' ']).collect();
    if value.len() > 512 || items.len() > 64 {
        return Some("is too long a format list".to_string());
    }
    for item in items {
        if !ps_format_item_key(item).is_some_and(|key| PS_FORMAT_KEYS.contains(&key)) {
            return Some(format!("must list output keys such as pid,ppid,user,%cpu,%mem,etime,stat,args \u{2014} \"{item}\" is not one"));
        }
    }
    None
}

fn check_ps_sort(value: &str) -> Option<String> {
    let items: Vec<&str> = value.split(',').collect();
    if value.len() > 256 || items.len() > 16 {
        return Some("is too long a sort list".to_string());
    }
    for item in items {
        let key = item
            .strip_prefix('+')
            .or_else(|| item.strip_prefix('-'))
            .unwrap_or(item);
        let valid = !key.is_empty()
            && key.len() <= 16
            && key.bytes().all(is_ps_key_byte)
            && PS_FORMAT_KEYS.contains(&key);
        if !valid {
            return Some(format!(
                "must list sort keys such as -%cpu or -rss \u{2014} \"{item}\" is not one"
            ));
        }
    }
    None
}

/// A list of `items` split by `separators`, `1..=max_items` of them, each passing `item`.
fn is_list_of(
    value: &str,
    separators: &[char],
    max_items: usize,
    item: impl Fn(&str) -> bool,
) -> bool {
    let items: Vec<&str> = value.split(separators).collect();
    items.len() <= max_items && items.iter().all(|entry| item(entry))
}

fn is_ps_pid_list(value: &str) -> bool {
    is_list_of(value, &[',', ' '], 64, |entry| {
        is_digits(entry) && entry.len() <= 7
    })
}

fn is_ps_user_list(value: &str) -> bool {
    is_list_of(value, &[',', ' '], 32, |entry| {
        is_word(
            entry,
            1,
            32,
            |b| b.is_ascii_alphanumeric() || b == b'_',
            |b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'),
        )
    })
}

fn is_ps_command_list(value: &str) -> bool {
    let set = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'@' | b'+');
    is_list_of(value, &[','], 32, |entry| {
        is_word(entry, 1, 64, set, |b| set(b) || b == b'-')
    })
}

fn check_ps_pid_list(value: &str) -> Option<String> {
    (!is_ps_pid_list(value))
        .then(|| format!("must be a list of pids such as 1234,5678, not \"{value}\""))
}

fn check_ps_user_list(value: &str) -> Option<String> {
    (!is_ps_user_list(value))
        .then(|| format!("must be a list of user names or ids, not \"{value}\""))
}

fn check_ps_command_list(value: &str) -> Option<String> {
    (!is_ps_command_list(value))
        .then(|| format!("must be a list of command names such as nginx, not \"{value}\""))
}

/// UNIX switches (-e).
const PS_UNIX_SWITCHES: &[char] = &['e', 'A', 'f', 'F', 'l', 'H', 'L', 'T', 'w'];

/// The UNIX options that take a value (-o FORMAT).
fn ps_unix_value_check(letter: char) -> Option<fn(&str) -> Option<String>> {
    match letter {
        'o' => Some(check_ps_format),
        'p' => Some(check_ps_pid_list),
        'u' => Some(check_ps_user_list),
        'C' => Some(check_ps_command_list),
        _ => None,
    }
}

const PS_BSD_SWITCHES: &[char] = &['a', 'u', 'x', 'w', 'f'];

fn ps_bsd_value_check(letter: char) -> Option<fn(&str) -> Option<String>> {
    match letter {
        'o' => Some(check_ps_format),
        _ => None,
    }
}

const PS_GNU_SWITCHES: &[&str] = &["--no-headers", "--no-heading", "--forest"];

fn evaluate_ps(argv: &[String]) -> ResourceCommandPolicyResult {
    let args = argv.get(1..).unwrap_or_default();
    let deny = |problem: String| denied_result(argv, format!("{problem}; {PS_ALLOWED}"));
    let mut index = 0usize;
    while let Some(token) = args.get(index) {
        let token = token.as_str();
        if token.is_empty() || token == "-" || token == "--" {
            return deny(format!("\"{token}\" is not a ps option"));
        }
        if token.starts_with("--") {
            let eq = token.find('=');
            let name = eq.map_or(token, |at| &token[..at]);
            if PS_GNU_SWITCHES.contains(&name) {
                if eq.is_some() {
                    return deny(format!("{name} takes no value (in \"{token}\")"));
                }
                index += 1;
                continue;
            }
            if name != "--sort" {
                return deny(format!(
                    "{name} is not a ps option this policy allows (long options must be written in full)"
                ));
            }
            let value = match eq {
                Some(at) => Some(token[at + 1..].to_string()),
                None => {
                    index += 1;
                    args.get(index).cloned()
                }
            };
            let Some(value) = value else {
                return deny("--sort needs a key such as -%cpu".to_string());
            };
            if let Some(problem) = check_ps_sort(&value) {
                return deny(format!("--sort {problem}"));
            }
            index += 1;
            continue;
        }

        let is_unix = token.starts_with('-');
        let mut rest = if is_unix { &token[1..] } else { token };
        while let Some(letter) = rest.chars().next() {
            let spelling = if is_unix {
                format!("-{letter}")
            } else {
                letter.to_string()
            };
            let place = where_in_token(token, &spelling);
            if !is_unix && letter == 'e' {
                return deny(format!("the BSD e option{place} prints every process's environment, where secrets live, so it is never allowed"));
            }
            let switches = if is_unix {
                PS_UNIX_SWITCHES
            } else {
                PS_BSD_SWITCHES
            };
            if switches.contains(&letter) {
                rest = &rest[letter.len_utf8()..];
                continue;
            }
            let check = if is_unix {
                ps_unix_value_check(letter)
            } else {
                ps_bsd_value_check(letter)
            };
            let Some(check) = check else {
                let named = if is_unix {
                    spelling
                } else {
                    format!("the BSD {letter} option")
                };
                return deny(format!(
                    "{named}{place} is not a ps option this policy allows"
                ));
            };
            // procps: the rest of the word is the value, else the next word.
            let attached = &rest[letter.len_utf8()..];
            let value = if attached.is_empty() {
                index += 1;
                args.get(index).cloned()
            } else {
                Some(attached.to_string())
            };
            let Some(value) = value else {
                return deny(format!("{spelling}{place} needs a value"));
            };
            if let Some(problem) = check(&value) {
                return deny(format!("{spelling} {problem}"));
            }
            break;
        }
        index += 1;
    }
    ResourceCommandPolicyResult::read(argv, "ps", "ps lists processes; it changes nothing")
}

// ---------------------------------------------------------------------------
// ip: its own option loop (prefix matching, options before the object)
// ---------------------------------------------------------------------------

/// The option spellings allowed, after `--x` is read as `-x` the way ip does.
const IP_ALLOWED_OPTIONS: &[&str] = &[
    "-br",
    "-brief",
    "-s",
    "-stats",
    "-statistics",
    "-d",
    "-details",
    "-j",
    "-json",
    "-p",
    "-pretty",
    "-4",
    "-6",
];

/// Options ip resolves by prefix that must never run, each with the shortest prefix ip resolves
/// to it.
const IP_DENIED_OPTIONS: &[(&str, usize, &str)] = &[
    ("-batch", 2, "it reads more ip commands from a file"),
    ("-force", 3, "it keeps going past errors in batch mode"),
    ("-netns", 2, "it switches to another network namespace"),
];

/// Every spelling of the objects ip may read, with the name used in labels.
fn ip_object(word: &str) -> Option<&'static str> {
    match word {
        "a" | "addr" | "address" => Some("address"),
        "l" | "link" => Some("link"),
        "r" | "route" => Some("route"),
        "n" | "neigh" | "neighbor" | "neighbour" => Some("neigh"),
        "ru" | "rule" => Some("rule"),
        _ => None,
    }
}

fn ip_denied_object(word: &str) -> Option<&'static str> {
    match word {
        "netns" => Some("it creates, deletes or runs commands in network namespaces"),
        "xfrm" => Some("its state shows IPsec keys"),
        "monitor" => Some("it streams events forever"),
        _ => None,
    }
}

const IP_READ_ACTIONS: &[&str] = &["show", "list", "ls"];

const IP_WRITE_ACTIONS: &[&str] = &[
    "add", "append", "change", "chg", "del", "delete", "flush", "prepend", "replace", "restore",
    "save", "set", "test",
];

/// `IP_FILTER_WORD_REGEX`: one filter word after show (dev eth0, table all, 10.0.0.0/8).
fn is_ip_filter_word(word: &str) -> bool {
    let set = |b: u8| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'/' | b'@' | b'%' | b'+')
    };
    is_word(word, 1, 64, set, |b| set(b) || b == b'-')
}

/// `IP_ADDRESS_REGEX`: an IPv4 or IPv6 address (it holds a `.` or a `:`), with an optional
/// prefix length.
fn is_ip_address(word: &str) -> bool {
    let (address, prefix) = match word.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix)),
        None => (word, None),
    };
    let address_ok = (2..=45).contains(&address.len())
        && address
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        && address.bytes().any(|b| b == b':' || b == b'.');
    address_ok && prefix.is_none_or(|prefix| is_digits(prefix) && prefix.len() <= 3)
}

fn evaluate_ip(argv: &[String]) -> ResourceCommandPolicyResult {
    let deny = |problem: String| denied_result(argv, format!("{problem}; {IP_ALLOWED}"));
    let mut index = 1usize;
    while let Some(token) = argv.get(index).filter(|token| token.starts_with('-')) {
        if token == "--" {
            return deny("ip needs no \"--\"".to_string());
        }
        // ip reads "--brief" as "-brief".
        let option = if token.starts_with("--") {
            &token[1..]
        } else {
            token.as_str()
        };
        if !IP_ALLOWED_OPTIONS.contains(&option) {
            if let Some((name, _, reason)) = IP_DENIED_OPTIONS
                .iter()
                .find(|(name, minimum, _)| option.len() >= *minimum && name.starts_with(option))
            {
                return deny(format!(
                    "ip {token} is never allowed: ip reads it as {name}, and {reason}"
                ));
            }
            return deny(format!("{token} is not an ip option this policy allows (options are written in full and come before the object)"));
        }
        index += 1;
    }
    let Some(object_word) = argv.get(index) else {
        return deny("ip needs an object to show".to_string());
    };
    if let Some(reason) = ip_denied_object(object_word) {
        return deny(format!("ip {object_word} is never allowed: {reason}"));
    }
    let Some(object) = ip_object(object_word) else {
        return deny(format!(
            "ip {object_word} is not an object this policy reads"
        ));
    };
    let rest = argv.get(index + 1..).unwrap_or_default();
    let read = |label: String| {
        ResourceCommandPolicyResult::read(
            argv,
            label.clone(),
            format!("ip {label} shows the host's network configuration; it changes nothing"),
        )
    };
    let Some(action) = rest.first().map(String::as_str) else {
        return read(format!("{object} show"));
    };
    if IP_READ_ACTIONS.contains(&action) {
        if let Some(bad) = rest.iter().skip(1).find(|word| !is_ip_filter_word(word)) {
            return deny(format!("\"{bad}\" is not a filter word ip {object_word} {action} can take (such as dev eth0 or table all)"));
        }
        return read(format!("{object} show"));
    }
    if object == "route" && action == "get" {
        if rest.len() != 2 || !rest.get(1).is_some_and(|address| is_ip_address(address)) {
            return deny(
                "ip route get takes exactly one IP address, as in ip route get 1.1.1.1".to_string(),
            );
        }
        return read("route get".to_string());
    }
    if IP_WRITE_ACTIONS.contains(&action) {
        return deny(format!(
            "ip {object_word} {action} changes the host's network configuration, which is never allowed"
        ));
    }
    deny(format!(
        "\"{action}\" is not an ip {object} read (write show, list or ls in full)"
    ))
}

// ---------------------------------------------------------------------------
// cat, hostnamectl, timedatectl
// ---------------------------------------------------------------------------

fn evaluate_cat(argv: &[String]) -> ResourceCommandPolicyResult {
    let operands = argv.get(1..).unwrap_or_default();
    if operands.is_empty() {
        return denied_result(argv, format!("cat needs a file to read; {}", cat_allowed()));
    }
    for operand in operands {
        if operand.starts_with('-') {
            return denied_result(
                argv,
                format!("cat takes no flags (\"{operand}\"); {}", cat_allowed()),
            );
        }
        if !HOST_READABLE_FILES.contains(&operand.as_str()) {
            return denied_result(
                argv,
                format!("cat may not read \"{operand}\"; {}", cat_allowed()),
            );
        }
    }
    ResourceCommandPolicyResult::read(
        argv,
        "cat",
        "cat reads kernel counters or the OS release; it changes nothing",
    )
}

fn evaluate_status_tool(
    argv: &[String],
    read_commands: &[&str],
    allowed: &str,
    shows: &str,
) -> ResourceCommandPolicyResult {
    let program = argv.first().map(String::as_str).unwrap_or_default();
    let operands = argv.get(1..).unwrap_or_default();
    if let Some(flag) = operands.iter().find(|word| word.starts_with('-')) {
        return denied_result(
            argv,
            format!("{program} takes no flags here (\"{flag}\"); {allowed}"),
        );
    }
    let command = operands.first().map_or("status", String::as_str);
    if operands.len() > 1 || !read_commands.contains(&command) {
        return denied_result(
            argv,
            format!(
                "{} is not allowed: only the read commands run, and settings are never changed; {allowed}",
                render_resource_display_command(argv)
            ),
        );
    }
    ResourceCommandPolicyResult::read(
        argv,
        command,
        format!("{program} {command} shows {shows}; it changes nothing"),
    )
}

// ---------------------------------------------------------------------------
// kill
// ---------------------------------------------------------------------------

/// Signal spellings kill accepts here, each with the name shown on the card, in the order Node's
/// `Object.keys` lists them (integer keys first).
const KILL_SIGNALS: &[(&str, &str)] = &[
    ("9", "KILL"),
    ("15", "TERM"),
    ("TERM", "TERM"),
    ("SIGTERM", "TERM"),
    ("HUP", "HUP"),
    ("SIGHUP", "HUP"),
    ("INT", "INT"),
    ("SIGINT", "INT"),
    ("KILL", "KILL"),
    ("SIGKILL", "KILL"),
];

fn kill_signal(name: &str) -> Option<&'static str> {
    KILL_SIGNALS
        .iter()
        .find(|(spelling, _)| *spelling == name)
        .map(|(_, signal)| *signal)
}

/// `PID_REGEX`: 1 to 7 digits, no leading zero.
fn is_pid_word(word: &str) -> bool {
    is_digits(word) && word.len() <= 7 && !word.starts_with('0')
}

fn evaluate_kill(argv: &[String]) -> ResourceCommandPolicyResult {
    let args = argv.get(1..).unwrap_or_default();
    let deny = |problem: String| denied_result(argv, format!("{problem}; {KILL_ALLOWED}"));
    let mut signal = "TERM";
    let mut index = 0usize;
    match args.first().map(String::as_str) {
        Some("-s") => {
            let Some(found) = args.get(1).and_then(|name| kill_signal(name)) else {
                return deny(format!(
                    "-s needs one of the allowed signals ({})",
                    KILL_SIGNALS
                        .iter()
                        .map(|(spelling, _)| *spelling)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            };
            signal = found;
            index = 2;
        }
        Some(first) if first.starts_with('-') && first != "--" => {
            let Some(found) = kill_signal(&first[1..]) else {
                return deny(format!("\"{first}\" is not a signal this policy sends (-TERM, -15, -HUP, -INT, -KILL or -9)"));
            };
            signal = found;
            index = 1;
        }
        _ => {}
    }
    let pid_words = args.get(index..).unwrap_or_default();
    if pid_words.is_empty() {
        return deny("kill needs the pid it signals".to_string());
    }
    let mut targets: Vec<String> = Vec::new();
    for word in pid_words {
        if word.starts_with('-') {
            return deny(format!("\"{word}\" is never allowed after the signal: a negative pid signals a whole process group (-1 is every process), and \"--\" or a second option is not needed"));
        }
        if !is_pid_word(word) || word.parse::<u64>().map_or(true, |pid| pid > MAX_PID) {
            return deny(format!(
                "\"{word}\" is not a pid (a whole number from 2 to {MAX_PID}, no leading zeros)"
            ));
        }
        if word == "1" {
            return deny("pid 1 is the host's init system; kill 1 is never allowed".to_string());
        }
        let target = format!("pid:{word}");
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    let pids: Vec<&str> = targets
        .iter()
        .map(|target| target.trim_start_matches("pid:"))
        .collect();
    let whom = if targets.len() == 1 {
        "process".to_string()
    } else {
        format!("{} processes:", targets.len())
    };
    ResourceCommandPolicyResult::allowed(
        argv,
        ResourceCommandTier::RiskyWrite,
        "kill",
        format!(
            "kill sends SIG{signal} to {whom} {}; ending a process on the host always needs a human's approval",
            join_words(&pids)
        ),
        targets,
        true,
    )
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

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_host_argv(argv)
    }
}
