use super::*;

// ---------------------------------------------------------------------------
// The one-shot getopt programs: df, free, uptime, uname, dmesg, lsblk, ss, top
// ---------------------------------------------------------------------------

/// `FILESYSTEM_TYPE_REGEX`.
pub(super) fn is_filesystem_type(word: &str) -> bool {
    let first = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    is_word(word, 1, 32, first, |b| {
        first(b) || matches!(b, b'_' | b'.' | b'-')
    })
}

pub(super) fn is_path_step_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'@' | b':' | b'+' | b',' | b'=' | b'%' | b'.' | b'-'
        )
}

/// `ABSOLUTE_PATH_REGEX`: `/`, or `/` and 1 to 32 steps, each one `/` apart, with an optional
/// trailing `/`.
pub(super) fn is_absolute_path(word: &str) -> bool {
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

pub(super) fn is_device_step_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'@' | b'+' | b'.' | b'-')
}

/// `DEVICE_PATH_REGEX`: `/dev/` and 1 to 9 steps, no trailing `/`.
pub(super) fn is_device_path(word: &str) -> bool {
    let Some(rest) = word.strip_prefix("/dev/") else {
        return false;
    };
    let steps: Vec<&str> = rest.split('/').collect();
    steps.len() <= 9
        && steps
            .iter()
            .all(|step| !step.is_empty() && step.bytes().all(is_device_step_byte))
}

pub(super) fn has_dot_dot_step(path: &str) -> bool {
    path.split('/').any(|step| step == "..")
}

pub(super) const DF_GRAMMAR: FlagGrammar = FlagGrammar {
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

pub(super) const FREE_GRAMMAR: FlagGrammar = FlagGrammar {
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

pub(super) const UPTIME_GRAMMAR: FlagGrammar = FlagGrammar {
    program: "uptime",
    allowed: UPTIME_ALLOWED,
    flags: &[
        switch_flag("pretty", &["-p", "--pretty"]),
        switch_flag("since", &["-s", "--since"]),
    ],
    denied: &[],
};

pub(super) const UNAME_GRAMMAR: FlagGrammar = FlagGrammar {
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

pub(super) const DMESG_LEVELS: &[&str] = &[
    "emerg", "alert", "crit", "err", "warn", "notice", "info", "debug",
];

/// `DMESG_LEVEL_REGEX`: a level with an optional `+` on either side.
pub(super) fn is_dmesg_level(word: &str) -> bool {
    let word = word.strip_prefix('+').unwrap_or(word);
    let word = word.strip_suffix('+').unwrap_or(word);
    DMESG_LEVELS.contains(&word)
}

pub(super) const DMESG_GRAMMAR: FlagGrammar = FlagGrammar {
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
pub(super) fn is_lsblk_column(word: &str) -> bool {
    let word = word.strip_prefix('+').unwrap_or(word);
    is_word(
        word,
        1,
        32,
        |b| b.is_ascii_alphabetic(),
        |b| b.is_ascii_alphanumeric() || matches!(b, b'%' | b':' | b'_' | b'-'),
    )
}

pub(super) const LSBLK_GRAMMAR: FlagGrammar = FlagGrammar {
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

pub(super) fn is_ss_filter_byte(b: u8) -> bool {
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
pub(super) fn is_ss_filter_word(word: &str) -> bool {
    is_word(word, 1, 256, is_ss_filter_byte, |b| {
        is_ss_filter_byte(b) || b == b' ' || b == b'-'
    })
}

pub(super) const SS_GRAMMAR: FlagGrammar = FlagGrammar {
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
pub(super) fn is_top_field(word: &str) -> bool {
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

pub(super) fn check_top_iterations(value: &str) -> Option<String> {
    if value == "1" {
        None
    } else {
        Some(format!(
            "must be 1 (top runs exactly once), not \"{value}\""
        ))
    }
}

pub(super) fn starts_with_digit(word: &str) -> bool {
    word.bytes().next().is_some_and(|b| b.is_ascii_digit())
}

pub(super) const TOP_GRAMMAR: FlagGrammar = FlagGrammar {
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

pub(super) struct SimpleProgram {
    pub(super) grammar: &'static FlagGrammar,
    /// Checks every positional word; `None` means the program takes none.
    pub(super) check_operand: Option<fn(&str) -> Option<String>>,
    pub(super) reason: &'static str,
}

pub(super) fn df_operand(operand: &str) -> Option<String> {
    if is_absolute_path(operand) && !has_dot_dot_step(operand) {
        None
    } else {
        Some(format!(
            "\"{operand}\" is not an absolute path df can report on"
        ))
    }
}

pub(super) fn lsblk_operand(operand: &str) -> Option<String> {
    if is_device_path(operand) && !has_dot_dot_step(operand) {
        None
    } else {
        Some(format!(
            "\"{operand}\" is not a /dev device path lsblk can list"
        ))
    }
}

pub(super) fn ss_operand(operand: &str) -> Option<String> {
    if is_ss_filter_word(operand) {
        None
    } else {
        Some(format!(
            "\"{operand}\" is not a word of an ss filter expression"
        ))
    }
}

pub(super) fn simple_program(program: &str) -> Option<SimpleProgram> {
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

pub(super) fn evaluate_simple_program(
    argv: &[String],
    simple: &SimpleProgram,
) -> ResourceCommandPolicyResult {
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

pub(super) fn evaluate_top(argv: &[String]) -> ResourceCommandPolicyResult {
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
/// environment (only the BSD `e` modifier does, and it is Denied, as is what ps would read it
/// out of: [`PS_CONFLICTING_OPTIONS`]).
pub(super) const PS_FORMAT_KEYS: &[&str] = &[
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

pub(super) fn is_ps_key_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b == b'%' || b == b'_'
}

/// `PS_FORMAT_ITEM_REGEX` (KEY, KEY:WIDTH or KEY=HEADER): the key it names, if it is one.
pub(super) fn ps_format_item_key(item: &str) -> Option<&str> {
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

pub(super) fn check_ps_format(value: &str) -> Option<String> {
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

pub(super) fn check_ps_sort(value: &str) -> Option<String> {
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
pub(super) fn is_list_of(
    value: &str,
    separators: &[char],
    max_items: usize,
    item: impl Fn(&str) -> bool,
) -> bool {
    let items: Vec<&str> = value.split(separators).collect();
    items.len() <= max_items && items.iter().all(|entry| item(entry))
}

pub(super) fn is_ps_pid_list(value: &str) -> bool {
    is_list_of(value, &[',', ' '], 64, |entry| {
        is_digits(entry) && entry.len() <= 7
    })
}

pub(super) fn is_ps_user_list(value: &str) -> bool {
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

pub(super) fn is_ps_command_list(value: &str) -> bool {
    let set = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'@' | b'+');
    is_list_of(value, &[','], 32, |entry| {
        is_word(entry, 1, 64, set, |b| set(b) || b == b'-')
    })
}

pub(super) fn check_ps_pid_list(value: &str) -> Option<String> {
    (!is_ps_pid_list(value))
        .then(|| format!("must be a list of pids such as 1234,5678, not \"{value}\""))
}

pub(super) fn check_ps_user_list(value: &str) -> Option<String> {
    (!is_ps_user_list(value))
        .then(|| format!("must be a list of user names or ids, not \"{value}\""))
}

pub(super) fn check_ps_command_list(value: &str) -> Option<String> {
    (!is_ps_command_list(value))
        .then(|| format!("must be a list of command names such as nginx, not \"{value}\""))
}

/// UNIX switches (-e).
pub(super) const PS_UNIX_SWITCHES: &[char] = &['e', 'A', 'f', 'F', 'l', 'H', 'L', 'T', 'w'];

/// The UNIX options that take a value (-o FORMAT).
pub(super) fn ps_unix_value_check(letter: char) -> Option<fn(&str) -> Option<String>> {
    match letter {
        'o' => Some(check_ps_format),
        'p' => Some(check_ps_pid_list),
        'u' => Some(check_ps_user_list),
        'C' => Some(check_ps_command_list),
        _ => None,
    }
}

pub(super) const PS_BSD_SWITCHES: &[char] = &['a', 'u', 'x', 'w', 'f'];

pub(super) fn ps_bsd_value_check(letter: char) -> Option<fn(&str) -> Option<String>> {
    match letter {
        'o' => Some(check_ps_format),
        _ => None,
    }
}

pub(super) const PS_GNU_SWITCHES: &[&str] = &["--no-headers", "--no-heading", "--forest"];

/// The options that ps does not take together (`PS_CONFLICTING_OPTIONS`). procps then reads the
/// whole command again with every word as BSD options, and the `e` of -e is the one that prints
/// environments.
pub(super) const PS_CONFLICTING_OPTIONS: &[(&[&str], &[&str])] = &[
    (&["-o"], &["-f", "-F", "-l"]),
    (&["-H", "--forest"], &["-L", "-T"]),
    (&["-L"], &["-T"]),
];

/// `describePsConflict`.
pub(super) fn describe_ps_conflict(given: &[String]) -> Option<String> {
    let first_of = |options: &[&'static str]| {
        options
            .iter()
            .copied()
            .find(|option| given.iter().any(|one| one == option))
    };
    first_of(&["-e"])?;
    PS_CONFLICTING_OPTIONS.iter().find_map(|(left, right)| {
        let (one, other) = (first_of(left)?, first_of(right)?);
        Some(format!("-e does not go with both {one} and {other}: ps takes only one of the two, and would read -e as the BSD e option, which prints every process's environment, where secrets live; leave {one} or {other} out"))
    })
}

pub(super) fn evaluate_ps(argv: &[String]) -> ResourceCommandPolicyResult {
    let args = argv.get(1..).unwrap_or_default();
    let deny = |problem: String| denied_result(argv, format!("{problem}; {PS_ALLOWED}"));
    // The UNIX and GNU options given.
    let mut given: Vec<String> = Vec::new();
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
                given.push(name.to_string());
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
            if is_unix {
                given.push(spelling.clone());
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
            if !attached.is_empty() && spelling == "-u" {
                return deny(format!("-u{place} takes the user as a word of its own, as in -u {value}: where there is no such user, ps reads the letters after -u as BSD options, and the BSD e option prints every process's environment"));
            }
            break;
        }
        index += 1;
    }
    if let Some(conflict) = describe_ps_conflict(&given) {
        return deny(conflict);
    }
    ResourceCommandPolicyResult::read(argv, "ps", "ps lists processes; it changes nothing")
}

// ---------------------------------------------------------------------------
// ip: its own option loop (prefix matching, options before the object)
// ---------------------------------------------------------------------------

/// The option spellings allowed, after `--x` is read as `-x` the way ip does.
pub(super) const IP_ALLOWED_OPTIONS: &[&str] = &[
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
pub(super) const IP_DENIED_OPTIONS: &[(&str, usize, &str)] = &[
    ("-batch", 2, "it reads more ip commands from a file"),
    ("-force", 3, "it keeps going past errors in batch mode"),
    ("-netns", 2, "it switches to another network namespace"),
];

/// Every spelling of the objects ip may read, with the name used in labels.
pub(super) fn ip_object(word: &str) -> Option<&'static str> {
    match word {
        "a" | "addr" | "address" => Some("address"),
        "l" | "link" => Some("link"),
        "r" | "route" => Some("route"),
        "n" | "neigh" | "neighbor" | "neighbour" => Some("neigh"),
        "ru" | "rule" => Some("rule"),
        _ => None,
    }
}

pub(super) fn ip_denied_object(word: &str) -> Option<&'static str> {
    match word {
        "netns" => Some("it creates, deletes or runs commands in network namespaces"),
        "xfrm" => Some("its state shows IPsec keys"),
        "monitor" => Some("it streams events forever"),
        _ => None,
    }
}

pub(super) const IP_READ_ACTIONS: &[&str] = &["show", "list", "ls"];

pub(super) const IP_WRITE_ACTIONS: &[&str] = &[
    "add", "append", "change", "chg", "del", "delete", "flush", "prepend", "replace", "restore",
    "save", "set", "test",
];

/// `IP_FILTER_WORD_REGEX`: one filter word after show (dev eth0, table all, 10.0.0.0/8).
pub(super) fn is_ip_filter_word(word: &str) -> bool {
    let set = |b: u8| {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'/' | b'@' | b'%' | b'+')
    };
    is_word(word, 1, 64, set, |b| set(b) || b == b'-')
}

/// `IP_ADDRESS_REGEX`: an IPv4 or IPv6 address (it holds a `.` or a `:`), with an optional
/// prefix length.
pub(super) fn is_ip_address(word: &str) -> bool {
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

pub(super) fn evaluate_ip(argv: &[String]) -> ResourceCommandPolicyResult {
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

pub(super) fn evaluate_cat(argv: &[String]) -> ResourceCommandPolicyResult {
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

pub(super) fn evaluate_status_tool(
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
pub(super) const KILL_SIGNALS: &[(&str, &str)] = &[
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

pub(super) fn kill_signal(name: &str) -> Option<&'static str> {
    KILL_SIGNALS
        .iter()
        .find(|(spelling, _)| *spelling == name)
        .map(|(_, signal)| *signal)
}

/// `PID_REGEX`: 1 to 7 digits, no leading zero.
pub(super) fn is_pid_word(word: &str) -> bool {
    is_digits(word) && word.len() <= 7 && !word.starts_with('0')
}

pub(super) fn evaluate_kill(argv: &[String]) -> ResourceCommandPolicyResult {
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
