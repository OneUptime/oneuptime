use super::*;

// ---------------------------------------------------------------------------
// systemctl
// ---------------------------------------------------------------------------

pub(super) fn is_state_or_type_item(item: &str) -> bool {
    is_word(
        item,
        1,
        32,
        |b| b.is_ascii_lowercase(),
        |b| b.is_ascii_lowercase() || b == b'-',
    )
}

pub(super) fn is_property_name(item: &str) -> bool {
    is_word(
        item,
        1,
        64,
        |b| b.is_ascii_alphabetic(),
        |b| b.is_ascii_alphabetic(),
    )
}

pub(super) const SYSTEMCTL_GRAMMAR: FlagGrammar = FlagGrammar {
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
pub(super) enum UnitOperands {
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

pub(super) struct SystemctlReadVerb {
    pub(super) flags: &'static [&'static str],
    pub(super) operands: UnitOperands,
    pub(super) shows: &'static str,
}

pub(super) const LIST_FLAGS_FAILED_STATE_TYPE: &[&str] = &[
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
pub(super) const LIST_FLAGS_STATE_TYPE: &[&str] = &[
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
pub(super) const LIST_FLAGS_STATE: &[&str] = &[
    "no-pager",
    "full",
    "all",
    "plain",
    "no-legend",
    "output",
    "quiet",
    "state",
];
pub(super) const LIST_FLAGS: &[&str] = &[
    "no-pager",
    "full",
    "all",
    "plain",
    "no-legend",
    "output",
    "quiet",
];

pub(super) fn systemctl_read_verb(verb: &str) -> Option<SystemctlReadVerb> {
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
pub(super) fn systemctl_write_action(verb: &str) -> Option<&'static str> {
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
pub(super) const SYSTEMCTL_WRITE_FLAGS: &[&str] = &["no-pager", "quiet"];

pub(super) const PERSISTENT_CONFIG_REASON: &str = "it changes which units start at boot or how they are configured, and persistent configuration is left to a human";

pub(super) const HOST_STATE_REASON: &str =
    "it powers off, reboots, suspends or changes the run state of the whole host";

pub(super) const ENVIRONMENT_REASON: &str = "the service manager's environment can hold secrets";

pub(super) fn systemctl_denied_verb(verb: &str) -> Option<&'static str> {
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

pub(super) fn describe_unit_problem(operand: &str, verb: &str) -> String {
    format!("\"{operand}\" is not a unit name systemctl {verb} can take here: unit names use letters, digits and @ _ . : \\ - only, and globs (* ? [ ]) belong to list-units patterns; {SYSTEMCTL_ALLOWED}")
}

pub(super) fn evaluate_systemctl(argv: &[String]) -> ResourceCommandPolicyResult {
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

pub(super) fn evaluate_systemctl_read(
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

pub(super) fn evaluate_systemctl_write(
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

pub(super) const PRIORITY_WORDS: &[&str] = &[
    "emerg", "alert", "crit", "err", "warning", "notice", "info", "debug", "0", "1", "2", "3", "4",
    "5", "6", "7",
];

/// `PRIORITY_REGEX`: a priority, or a range of two.
pub(super) fn is_priority(value: &str) -> bool {
    match value.split_once("..") {
        Some((from, to)) => PRIORITY_WORDS.contains(&from) && PRIORITY_WORDS.contains(&to),
        None => PRIORITY_WORDS.contains(&value),
    }
}

/// `JOURNAL_TIME_REGEX`: a time journalctl reads, never anything that looks like a flag.
pub(super) fn is_journal_time(value: &str) -> bool {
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
pub(super) fn is_journal_lines_word(word: &str) -> bool {
    word == "all" || is_digits(word.strip_prefix('+').unwrap_or(word))
}

pub(super) fn is_signed_number(word: &str, max_digits: usize) -> bool {
    let digits = word
        .strip_prefix('+')
        .or_else(|| word.strip_prefix('-'))
        .unwrap_or(word);
    is_digits(digits) && digits.len() <= max_digits
}

/// `JOURNAL_BOOT_REGEX`: an offset, a 32-hex boot id with an optional offset, or all.
pub(super) fn is_journal_boot(word: &str) -> bool {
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

pub(super) fn is_journal_identifier(word: &str) -> bool {
    let set =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@' | b':' | b'/' | b'+');
    is_word(word, 1, 128, set, |b| set(b) || b == b'-')
}

/// `JOURNAL_SIZE_REGEX`: up to six digits and an optional K, M, G or T.
pub(super) fn is_journal_size(word: &str) -> bool {
    let digits = word.strip_suffix(['K', 'M', 'G', 'T']).unwrap_or(word);
    is_digits(digits) && digits.len() <= 6
}

pub(super) const TIME_SPAN_UNITS: &[&str] = &[
    "", "s", "sec", "m", "min", "h", "hr", "d", "day", "days", "w", "week", "weeks", "M", "month",
    "months", "y", "year", "years",
];

/// `JOURNAL_TIME_SPAN_REGEX`: up to six digits and an optional unit.
pub(super) fn is_journal_time_span(word: &str) -> bool {
    let split = word
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(word.len());
    let (digits, unit) = word.split_at(split);
    is_digits(digits) && digits.len() <= 6 && TIME_SPAN_UNITS.contains(&unit)
}

pub(super) fn check_journal_lines(value: &str) -> Option<String> {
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

pub(super) fn check_grep(value: &str) -> Option<String> {
    let length = crate::core::utf16_len(value);
    if (1..=256).contains(&length) {
        None
    } else {
        Some("must be a pattern of 1 to 256 characters".to_string())
    }
}

pub(super) const JOURNAL_TIME_DESCRIPTION: &str =
    "a time such as \"2024-05-01 10:00\", \"-1h\", \"yesterday\" or \"1 hour ago\"";

pub(super) const JOURNALCTL_GRAMMAR: FlagGrammar = FlagGrammar {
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

pub(super) const VACUUM_KEYS: &[&str] = &["vacuum-size", "vacuum-time", "vacuum-files"];

pub(super) fn evaluate_journalctl(argv: &[String]) -> ResourceCommandPolicyResult {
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
