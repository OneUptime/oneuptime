//! "Does this container run the database server, or something else that happens to use a
//! database image?" - read from the program a Kubernetes container starts (`command` followed by
//! `args`); Node's `Common/Types/DatabaseServer/DatabaseContainerCommand.ts`.
//!
//! It fails OPEN: a container is a possible server unless its command line proves otherwise.
//! Proof is
//!   - a client, dump or admin tool as the program itself (`psql`, `redis-cli`, `pg_dump`,
//!     `mongosh`) - "client";
//!   - a keep-alive as the program itself (`sleep infinity`, `tail -f /dev/null`, `cat`), or a
//!     shell with no script to run (`bash`, `sh -i`) - "keep-alive";
//!   - a Redis-family Sentinel (`redis-sentinel`, `redis-server … --sentinel`) - "companion";
//!   - a `sh -c` script EVERY command of which is one of those, a shell keyword or builtin, or a
//!     plain utility (`echo`, `set -x`, `until …; do sleep 1; done`, `cp`) - so a script that
//!     starts anything else (`exec postgres`, a start script, `"$@"`, a nested shell) is a
//!     possible server however it begins.
//!
//! A launcher that runs the rest of its arguments as the command - `env` (with its flags and
//! `NAME=value` words), `nohup`, `setsid`, `tini [--]`, `dumb-init [--]`, or an official image's
//! `docker-entrypoint.sh` followed by a program - is looked through to the program it starts, at
//! most [`MAX_WRAPPER_WORDS`] words deep; inside a script, `exec`, `env` and `nohup` (and
//! `NAME=value` prefixes) are looked through the same way. `docker-entrypoint.sh -c …` starts the
//! image's server with those flags. Whatever cannot be read - a script FILE (`bash /start.sh`), a
//! launcher whose program is not a plain word (`gosu user …`, `timeout 30 …`), a heredoc, a script
//! longer than [`MAX_SCRIPT_CHARACTERS`], a script the projection lost - is a possible server: a
//! false positive auto-archives later, a server that is never discovered is never seen at all.
//!
//! The rules read a REDUCED command line, which Postgres computes before a pod spec leaves the
//! database ([`container_command_projection_sql`]) and [`reduce_container_command`], its twin
//! here, computes from a full spec: the launchers dropped, then the program's first word; for a
//! shell, each of its first [`MAX_SHELL_ARGUMENTS`] arguments as either a flag or the set of
//! command names it would run - each one on [`container_command_known_words`] or replaced by
//! "?". Argument values, environment variables and every other word stay in Postgres.
//! [`classify_container_command`] always reduces first, and reducing a reduction changes nothing,
//! so a full spec and a projected one classify alike by construction. Both twins are built from
//! the same regular expression sources, written in the subset JavaScript, Postgres and this
//! crate read the same way (no `\s`, `.` or POSIX classes; whitespace spelled out).

use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use regex_automata::Input;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// What a container's command line runs (`ContainerCommandRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerCommandRole {
    /// The image's own entrypoint, or anything not proven to be something else.
    Server,
    /// A client, dump, restore or admin tool - or a script that runs only those.
    Client,
    /// A sleep / tail / cat, an interactive shell, or a script that only waits.
    KeepAlive,
    /// Part of the deployment but never the database (Redis-family Sentinel).
    Companion,
}

impl ContainerCommandRole {
    /// Its name, as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Client => "client",
            Self::KeepAlive => "keep-alive",
            Self::Companion => "companion",
        }
    }
}

/// The engines' clients, dump / restore / admin tools and benchmarks.
const CLIENT_PROGRAMS: &[&str] = &[
    "arangodump",
    "arangoexport",
    "arangoimport",
    "arangorestore",
    "arangosh",
    "bsondump",
    "cassandra-stress",
    "cbq",
    "clickhouse-benchmark",
    "clickhouse-client",
    "clusterdb",
    "cqlsh",
    "createdb",
    "createuser",
    "cypher-shell",
    "dropdb",
    "dropuser",
    "etcdctl",
    "influx",
    "keydb-benchmark",
    "keydb-cli",
    "mariabackup",
    "mariadb",
    "mariadb-admin",
    "mariadb-backup",
    "mariadb-binlog",
    "mariadb-check",
    "mariadb-dump",
    "mariadb-import",
    "mariadb-slap",
    "memtier_benchmark",
    "mongo",
    "mongodump",
    "mongoexport",
    "mongofiles",
    "mongoimport",
    "mongorestore",
    "mongosh",
    "mongostat",
    "mongotop",
    "mysql",
    "mysqladmin",
    "mysqlbinlog",
    "mysqlcheck",
    "mysqldump",
    "mysqlimport",
    "mysqlpump",
    "mysqlsh",
    "mysqlslap",
    "nodetool",
    "pg_amcheck",
    "pg_basebackup",
    "pg_dump",
    "pg_dumpall",
    "pg_isready",
    "pg_receivewal",
    "pg_restore",
    "pg_verifybackup",
    "pgbench",
    "psql",
    "redis-benchmark",
    "redis-check-aof",
    "redis-check-rdb",
    "redis-cli",
    "reindexdb",
    "sqlcmd",
    "sqlplus",
    "vacuumdb",
    "valkey-benchmark",
    "valkey-check-aof",
    "valkey-check-rdb",
    "valkey-cli",
    "xtrabackup",
    "ycqlsh",
    "ysqlsh",
];

/// Commands that only hold a debug pod open.
const KEEP_ALIVE_PROGRAMS: &[&str] = &["cat", "sleep", "tail", "true"];

const COMPANION_PROGRAMS: &[&str] = &["keydb-sentinel", "redis-sentinel", "valkey-sentinel"];

/// Servers run as a Sentinel when given this flag.
const SENTINEL_FLAG: &str = "--sentinel";
const SENTINEL_CAPABLE_SERVERS: &[&str] = &["keydb-server", "redis-server", "valkey-server"];

/// Shell keywords, builtins and utilities that never start a server. Nothing here may run
/// another program: `env`, `exec`, `eval`, `source` / `.`, `xargs`, `find`, `timeout`, `nohup`,
/// `su`, `gosu` and the shells themselves are absent on purpose.
const SCRIPT_UTILITIES: &[&str] = &[
    "!", ":", "[", "[[", "{", "}", "awk", "base64", "basename", "break", "case", "cd", "chmod",
    "chown", "continue", "cp", "curl", "cut", "date", "declare", "dirname", "do", "done", "echo",
    "elif", "else", "envsubst", "esac", "exit", "export", "expr", "false", "fi", "for", "getent",
    "grep", "gzip", "head", "hostname", "id", "if", "in", "install", "jq", "kill", "ln", "local",
    "ls", "mkdir", "mktemp", "mv", "nslookup", "printf", "pwd", "read", "readonly", "return", "rm",
    "sed", "seq", "set", "shift", "shopt", "sort", "tee", "test", "then", "touch", "tr", "trap",
    "typeset", "ulimit", "umask", "uniq", "unset", "until", "wait", "wc", "wget", "while",
];

const SHELL_PROGRAMS: &[&str] = &["ash", "bash", "dash", "sh", "zsh"];

/// Launchers that run the rest of their arguments as the command, after their own flags (`env
/// -i`, `tini -g --`, `dumb-init --single-child`) and, for `env`, `NAME=value` words. A flag that
/// takes a separate value (`env -u NAME`, `tini -e 143`) leaves that value as the "program",
/// which reads as a possible server - never as a client.
const WRAPPER_PROGRAMS: &[&str] = &["dumb-init", "env", "nohup", "setsid", "tini", "tini-static"];

/// An official image's entrypoint: it runs its first argument as the command, unless that
/// argument is a flag - then it starts the image's own server with those flags
/// (`docker-entrypoint.sh -c max_connections=200`).
const ENTRYPOINT_PROGRAMS: &[&str] = &["docker-entrypoint.sh"];

/// Launcher words read before the program; a longer chain is unreadable.
pub const MAX_WRAPPER_WORDS: usize = 8;

/// A command name that is not a known word (or text that cannot be read).
const UNKNOWN_WORD: &str = "?";

/// A shell's arguments read after its program; more are marked [`UNKNOWN_WORD`].
pub const MAX_SHELL_ARGUMENTS: usize = 8;

/// A longer shell argument is not read (it reduces to "?"): it bounds what the candidate-pod
/// query spends per container on a pathological inline script. Counted in characters (code
/// points), as Postgres `length()` counts.
pub const MAX_SCRIPT_CHARACTERS: usize = 16384;

/// `CONTAINER_COMMAND_KNOWN_WORDS`: the command names that may leave Postgres as themselves; any
/// other command name leaves it as "?". None of them can start a server. Sorted.
pub fn container_command_known_words() -> &'static [&'static str] {
    static WORDS: OnceLock<Vec<&'static str>> = OnceLock::new();
    WORDS.get_or_init(|| {
        let words: BTreeSet<&'static str> = CLIENT_PROGRAMS
            .iter()
            .chain(KEEP_ALIVE_PROGRAMS)
            .chain(COMPANION_PROGRAMS)
            .chain(SCRIPT_UTILITIES)
            .copied()
            .collect();
        words.into_iter().collect()
    })
}

fn is_known_word(name: &str) -> bool {
    container_command_known_words().binary_search(&name).is_ok()
}

// ---- the shared regular expression sources -------------------------------------------------

/// Whitespace, spelled out: `\s` and `[[:space:]]` do not agree.
const WS: &str = " \\t\\n\\r\\f\\v";

fn program_source() -> String {
    format!("^[{WS}]*([^{WS};&|=]+)")
}

const SHELL_PROGRAM_SOURCE: &str = "(^|/)(sh|bash|ash|dash|zsh)$";

/// `-ecx`, `+o`, `--`, `--noprofile`: a shell argument kept verbatim.
const SHELL_OPTION_SOURCE: &str = "^([-+][A-Za-z]{0,8}|--|--[A-Za-z][A-Za-z-]{0,23})$";

/// A launcher's flag (`-i`, `--`, `--single-child`) and an `env` NAME=value word.
const FLAG_WORD_SOURCE: &str = "^-";
const ASSIGNMENT_WORD_SOURCE: &str = "^[A-Za-z_][A-Za-z0-9_]*=";

/// A script is cleaned in this order, then its command names are read: line continuations → a
/// space; backslash escapes → "?"; comments (outside quotes) dropped; quoted strings and `$( )` /
/// `${ }` / backquote substitutions → "?"; redirections → a space; `NAME=value` words dropped.
const LINE_CONTINUATION_SOURCE: &str = "\\\\\\r?\\n";
const ESCAPED_CHARACTER_SOURCE: &str = "\\\\[^\\n]";

fn comment_source() -> String {
    format!("('[^']*'|\"[^\"]*\")|(^|[{WS};&|()])#[^\\n]*")
}

const QUOTED_SOURCE: &str = "'[^']*'|\"[^\"]*\"|`[^`]*`|\\$\\([^()]*\\)|\\$\\{[^}]*\\}";
const REDIRECTION_SOURCE: &str = "&?[0-9]*[<>]+&?[0-9]*-?";

fn assignment_source() -> String {
    format!("(^|[{WS};&|()])[A-Za-z_][A-Za-z0-9_]*=[^{WS};&|()]*")
}

/// A command name: the first word after the start, a newline or one of `; & | ( )`, past any
/// keyword that is followed by a command (`then`, `do`, `!`, `exec` …) or launcher that runs one
/// (`env`, `nohup`; `NAME=value` words are already gone).
fn command_word_source() -> String {
    format!(
        "(?:^|[;&|()\\n])[{WS}]*(?:(?:if|then|else|elif|do|while|until|exec|time|env|nohup|!|\\{{)[{WS}]+)*([^{WS};&|()]+)"
    )
}

/// The compiled expressions, built once.
struct Expressions {
    program: Regex,
    shell_program: Regex,
    shell_option: Regex,
    flag_word: Regex,
    assignment_word: Regex,
    line_continuation: Regex,
    escaped_character: Regex,
    comment: Regex,
    quoted: Regex,
    redirection: Regex,
    assignment: Regex,
    command_word: Regex,
    script_flag: Regex,
    valued_flag: Regex,
}

fn compiled(source: &str, case_insensitive: bool) -> Option<Regex> {
    Regex::builder()
        .syntax(syntax::Config::new().case_insensitive(case_insensitive))
        .build(source)
        .ok()
}

fn expressions() -> Option<&'static Expressions> {
    static EXPRESSIONS: OnceLock<Option<Expressions>> = OnceLock::new();
    EXPRESSIONS
        .get_or_init(|| {
            Some(Expressions {
                program: compiled(&program_source(), false)?,
                shell_program: compiled(SHELL_PROGRAM_SOURCE, true)?,
                shell_option: compiled(SHELL_OPTION_SOURCE, false)?,
                flag_word: compiled(FLAG_WORD_SOURCE, false)?,
                assignment_word: compiled(ASSIGNMENT_WORD_SOURCE, false)?,
                line_continuation: compiled(LINE_CONTINUATION_SOURCE, false)?,
                escaped_character: compiled(ESCAPED_CHARACTER_SOURCE, false)?,
                comment: compiled(&comment_source(), false)?,
                quoted: compiled(QUOTED_SOURCE, false)?,
                redirection: compiled(REDIRECTION_SOURCE, false)?,
                assignment: compiled(&assignment_source(), false)?,
                command_word: compiled(&command_word_source(), false)?,
                // A single-dash flag cluster with `c`: the shell runs its operand as a script.
                script_flag: compiled("^-[A-Za-z]*c", false)?,
                // `-o` / `+o` / `-O` / `+O` last in a cluster: the next argument is its value.
                valued_flag: compiled("^[-+][A-Za-z]*[oO]$", false)?,
            })
        })
        .as_ref()
}

/// `regex.exec(text)[group]`: the text of `group` of the first match.
fn first_group<'a>(regex: &Regex, text: &'a str, group: usize) -> Option<&'a str> {
    let mut captures = regex.create_captures();
    regex.captures(Input::new(text), &mut captures);
    let span = captures.get_group(group)?;
    text.get(span.start..span.end)
}

/// `text.replace(regex /g, replacement)`, where the replacement keeps the text of the groups
/// `keep` (`"$1$2"`) or says `literal` - each match replaced, left to right.
fn replace_all(regex: &Regex, text: &str, keep: &[usize], literal: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for captures in regex.captures_iter(text) {
        let Some(whole) = captures.get_match() else {
            continue;
        };
        out.push_str(text.get(last..whole.start()).unwrap_or_default());
        out.push_str(literal);
        for group in keep {
            if let Some(span) = captures.get_group(*group) {
                out.push_str(text.get(span.start..span.end).unwrap_or_default());
            }
        }
        last = whole.end();
    }
    out.push_str(text.get(last..).unwrap_or_default());
    out
}

// ---- the twin here ---------------------------------------------------------------------------

/// A JSON array element as Postgres `->>` reads it (`toText`).
fn to_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(js_number_text(number)),
        _ => None,
    }
}

/// `String(number)`, for the numbers a command line holds.
fn js_number_text(number: &serde_json::Number) -> String {
    if let Some(whole) = number.as_i64() {
        return whole.to_string();
    }
    if let Some(whole) = number.as_u64() {
        return whole.to_string();
    }
    match number.as_f64() {
        Some(float) if float.fract() == 0.0 && float.abs() < 1e21 => format!("{float:.0}"),
        Some(float) => float.to_string(),
        None => number.to_string(),
    }
}

fn base_name(value: &str) -> String {
    value
        .rsplit_once('/')
        .map_or(value, |(_, name)| name)
        .to_lowercase()
}

/// The command names a script runs, as a sorted "\n"-joined set (`reduceScript`).
fn reduce_script(script: &str) -> String {
    let Some(expressions) = expressions() else {
        return UNKNOWN_WORD.to_string();
    };
    let cleaned = replace_all(&expressions.line_continuation, script, &[], " ");
    let cleaned = replace_all(&expressions.escaped_character, &cleaned, &[], "?");
    let cleaned = replace_all(&expressions.comment, &cleaned, &[1, 2], "");
    let cleaned = replace_all(&expressions.quoted, &cleaned, &[], "?");
    let cleaned = replace_all(&expressions.redirection, &cleaned, &[], " ");
    let cleaned = replace_all(&expressions.assignment, &cleaned, &[1], "");
    let mut names: BTreeSet<String> = BTreeSet::new();
    for captures in expressions.command_word.captures_iter(&cleaned) {
        let Some(span) = captures.get_group(1) else {
            continue;
        };
        let name = base_name(cleaned.get(span.start..span.end).unwrap_or_default());
        names.insert(if is_known_word(&name) {
            name
        } else {
            UNKNOWN_WORD.to_string()
        });
    }
    // Sorted as JavaScript sorts strings: by UTF-16 code units, which agrees with Rust's byte
    // order for the known words and "?".
    names.into_iter().collect::<Vec<_>>().join("\n")
}

/// What one argv word is to the launcher walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LauncherWord {
    Wrapper,
    Entrypoint,
    Flag,
    Assignment,
    Other,
}

fn launcher_word(value: Option<&Value>, expressions: &Expressions) -> LauncherWord {
    let Some(text) = to_text(value) else {
        return LauncherWord::Other;
    };
    if expressions.flag_word.is_match(text.as_str()) {
        return LauncherWord::Flag;
    }
    if expressions.assignment_word.is_match(text.as_str()) {
        return LauncherWord::Assignment;
    }
    let Some(program) = first_group(&expressions.program, &text, 1) else {
        return LauncherWord::Other;
    };
    let name = base_name(program);
    if WRAPPER_PROGRAMS.contains(&name.as_str()) {
        LauncherWord::Wrapper
    } else if ENTRYPOINT_PROGRAMS.contains(&name.as_str()) {
        LauncherWord::Entrypoint
    } else {
        LauncherWord::Other
    }
}

/// `command ++ args` from the program a chain of launchers starts (`unwrapLaunchers`): the whole
/// argv when it starts with no launcher; from the first word that is not a launcher, a launcher's
/// flag or an `env` assignment; just the first launcher (a possible server) when that program is
/// out of reach - more than [`MAX_WRAPPER_WORDS`] words deep, missing, or a flag handed to an
/// image's entrypoint (which then starts the server with it).
fn unwrap_launchers<'a>(argv: &'a [Value], expressions: &Expressions) -> &'a [Value] {
    let mut previous: Option<LauncherWord> = None;
    let last = argv.len().saturating_sub(1).min(MAX_WRAPPER_WORDS);
    if argv.is_empty() {
        return argv;
    }
    for index in 0..=last {
        let kind = launcher_word(argv.get(index), expressions);
        let skipped = matches!(kind, LauncherWord::Wrapper | LauncherWord::Entrypoint)
            || (matches!(kind, LauncherWord::Flag | LauncherWord::Assignment)
                && matches!(
                    previous,
                    Some(LauncherWord::Wrapper | LauncherWord::Flag | LauncherWord::Assignment)
                ));
        if !skipped {
            if index == 0 {
                return argv;
            }
            return if matches!(kind, LauncherWord::Flag | LauncherWord::Assignment) {
                &argv[..1]
            } else {
                &argv[index..]
            };
        }
        previous = Some(kind);
    }
    &argv[..1]
}

/// The reduced command line [`container_command_projection_sql`] computes in Postgres, from a
/// full `command ++ args` (`reduceContainerCommand`): launchers dropped, then `[]` when there is
/// no program; `[program]` (plus "--sentinel" when present) for anything but a shell; for a
/// shell, `[program, …]` with each of its first [`MAX_SHELL_ARGUMENTS`] arguments kept when it is
/// a flag and reduced to the command names it runs otherwise ("?" when longer than
/// [`MAX_SCRIPT_CHARACTERS`]), and "?" appended when there are more.
pub fn reduce_container_command(argv: &[Value]) -> Vec<Option<String>> {
    let Some(expressions) = expressions() else {
        return Vec::new();
    };
    reduce_program_command(unwrap_launchers(argv, expressions), expressions)
}

fn reduce_program_command(argv: &[Value], expressions: &Expressions) -> Vec<Option<String>> {
    let Some(first) = to_text(argv.first()) else {
        return Vec::new();
    };
    let Some(name) = first_group(&expressions.program, &first, 1).map(str::to_string) else {
        return Vec::new();
    };
    if !expressions.shell_program.is_match(name.as_str()) {
        let has_sentinel = argv.iter().any(|word| word.as_str() == Some(SENTINEL_FLAG));
        return if has_sentinel {
            vec![Some(name), Some(SENTINEL_FLAG.to_string())]
        } else {
            vec![Some(name)]
        };
    }
    let mut reduced: Vec<Option<String>> = vec![Some(name)];
    let last = argv.len().saturating_sub(1).min(MAX_SHELL_ARGUMENTS);
    for index in 1..=last {
        let Some(word) = to_text(argv.get(index)) else {
            reduced.push(None);
            continue;
        };
        if expressions.shell_option.is_match(word.as_str()) {
            reduced.push(Some(word));
        } else if word.chars().count() > MAX_SCRIPT_CHARACTERS {
            reduced.push(Some(UNKNOWN_WORD.to_string()));
        } else {
            reduced.push(Some(reduce_script(&word)));
        }
    }
    if argv.len() > MAX_SHELL_ARGUMENTS + 1 {
        reduced.push(Some(UNKNOWN_WORD.to_string()));
    }
    reduced
}

// ---- the rules -------------------------------------------------------------------------------

fn role_of_script(script: &str) -> ContainerCommandRole {
    let (mut runs_client, mut runs_companion) = (false, false);
    for name in reduce_script(script).split('\n') {
        if name.is_empty() {
            continue;
        }
        if COMPANION_PROGRAMS.contains(&name) {
            runs_companion = true;
        } else if CLIENT_PROGRAMS.contains(&name) {
            runs_client = true;
        } else if !KEEP_ALIVE_PROGRAMS.contains(&name) && !SCRIPT_UTILITIES.contains(&name) {
            // Anything else, a nested shell or an unreadable word included.
            return ContainerCommandRole::Server;
        }
    }
    if runs_companion {
        ContainerCommandRole::Companion
    } else if runs_client {
        ContainerCommandRole::Client
    } else {
        ContainerCommandRole::KeepAlive
    }
}

fn role_of_reduced_command(
    reduced: &[Option<String>],
    expressions: &Expressions,
) -> ContainerCommandRole {
    // A gap (null) ends what can be trusted about the command line.
    let words: Vec<&str> = reduced.iter().map_while(|word| word.as_deref()).collect();
    let Some(first) = words.first() else {
        // Neither command nor args: the image's entrypoint, i.e. the server.
        return ContainerCommandRole::Server;
    };
    let program = base_name(first);
    if !SHELL_PROGRAMS.contains(&program.as_str()) {
        if COMPANION_PROGRAMS.contains(&program.as_str())
            || (SENTINEL_CAPABLE_SERVERS.contains(&program.as_str())
                && words.contains(&SENTINEL_FLAG))
        {
            return ContainerCommandRole::Companion;
        }
        if CLIENT_PROGRAMS.contains(&program.as_str()) {
            return ContainerCommandRole::Client;
        }
        if KEEP_ALIVE_PROGRAMS.contains(&program.as_str())
            || SCRIPT_UTILITIES.contains(&program.as_str())
        {
            return ContainerCommandRole::KeepAlive;
        }
        return ContainerCommandRole::Server;
    }
    // A shell: walk its flags to its operand.
    let mut runs_script = false;
    let mut index = 1;
    while let Some(word) = words.get(index) {
        if *word == "--" || *word == "-" {
            index += 1;
            break;
        }
        if !expressions.shell_option.is_match(*word) {
            break;
        }
        if expressions.script_flag.is_match(*word) {
            runs_script = true;
        }
        index += if expressions.valued_flag.is_match(*word) {
            2
        } else {
            1
        };
    }
    let Some(operand) = words.get(index) else {
        // `bash`, `sh -i` are interactive; `sh -c` with its script lost is unreadable.
        return if runs_script {
            ContainerCommandRole::Server
        } else {
            ContainerCommandRole::KeepAlive
        };
    };
    if !runs_script {
        // A script FILE: whatever it starts cannot be read here.
        return ContainerCommandRole::Server;
    }
    role_of_script(operand)
}

/// What a Kubernetes container runs, from its `command` and `args` - a full spec's or the
/// reduction the candidate-pod query projects (pass that as `command`)
/// (`classifyContainerCommand`).
pub fn classify_container_command(
    command: Option<&Value>,
    args: Option<&Value>,
) -> ContainerCommandRole {
    let Some(expressions) = expressions() else {
        return ContainerCommandRole::Server;
    };
    let argv: Vec<Value> = [command, args]
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten()
        .cloned()
        .collect();
    role_of_reduced_command(&reduce_container_command(&argv), expressions)
}

/// Whether the container is proven to run a client, keep-alive or Sentinel - not a server
/// (`isNonServerCommand`).
pub fn is_non_server_command(command: Option<&Value>, args: Option<&Value>) -> bool {
    classify_container_command(command, args) != ContainerCommandRole::Server
}

// ---- the Postgres twin -----------------------------------------------------------------------

/// A dollar-quoted literal: read verbatim whatever `standard_conforming_strings` is.
fn sql_literal(value: &str) -> String {
    format!("$re${value}$re$")
}

fn sql_text_array(values: &[&str]) -> String {
    let literals: Vec<String> = values.iter().map(|value| sql_literal(value)).collect();
    format!("ARRAY[{}]::text[]", literals.join(", "))
}

/// The Postgres expression [`reduce_container_command`] is the twin of
/// (`containerCommandProjectionSql`): a jsonb array computed from `argv` (a SQL expression for
/// the jsonb array `command || args`), with `known_words` (a SQL expression for a text[] holding
/// [`container_command_known_words`]) deciding which command names may leave as themselves.
pub fn container_command_projection_sql(argv: &str, known_words: &str) -> String {
    let program = sql_literal(&program_source());
    let launcher_name =
        format!("lower(regexp_replace(substring(lw.word from {program}), '^.*/', ''))");
    let program_command = program_command_projection_sql("lu.argv", known_words);
    let flag_word = sql_literal(FLAG_WORD_SOURCE);
    let assignment_word = sql_literal(ASSIGNMENT_WORD_SOURCE);
    let wrappers = sql_text_array(WRAPPER_PROGRAMS);
    let entrypoints = sql_text_array(ENTRYPOINT_PROGRAMS);
    let launcher_words = MAX_WRAPPER_WORDS + 1;
    format!(
        "(
    SELECT {program_command}
    FROM (
      SELECT CASE
        WHEN lf.position = 1 THEN {argv}
        WHEN lf.position IS NULL OR lf.kind IN ('flag', 'assignment')
          THEN jsonb_build_array({argv} -> 0)
        ELSE (
          SELECT jsonb_agg(le.value ORDER BY le.position)
          FROM jsonb_array_elements({argv}) WITH ORDINALITY AS le(value, position)
          WHERE le.position >= lf.position
        )
      END AS argv
      FROM (SELECT 1) AS lone
      LEFT JOIN LATERAL (
        SELECT lk.position, lk.kind
        FROM (
          SELECT lc.position, lc.kind,
            lag(lc.kind) OVER (ORDER BY lc.position) AS previous
          FROM (
            SELECT lw.position,
              CASE
                WHEN lw.word ~ {flag_word} THEN 'flag'
                WHEN lw.word ~ {assignment_word} THEN 'assignment'
                WHEN {launcher_name} = ANY({wrappers}) THEN 'wrapper'
                WHEN {launcher_name} = ANY({entrypoints}) THEN 'entrypoint'
                ELSE 'other'
              END AS kind
            FROM jsonb_array_elements_text({argv}) WITH ORDINALITY AS lw(word, position)
            WHERE lw.position <= {launcher_words}
          ) AS lc
        ) AS lk
        WHERE NOT (
          lk.kind IN ('wrapper', 'entrypoint')
          OR (
            lk.kind IN ('flag', 'assignment')
            AND COALESCE(lk.previous IN ('wrapper', 'flag', 'assignment'), false)
          )
        )
        ORDER BY lk.position
        LIMIT 1
      ) AS lf ON true
    ) AS lu
  )"
    )
}

/// `programCommandProjectionSql`: [`reduce_program_command`]'s twin - `argv` has no launcher in
/// front any more.
fn program_command_projection_sql(argv: &str, known_words: &str) -> String {
    let comment = comment_source();
    let assignment = assignment_source();
    let steps: [(&str, &str); 6] = [
        (LINE_CONTINUATION_SOURCE, " "),
        (ESCAPED_CHARACTER_SOURCE, "?"),
        (comment.as_str(), "\\1\\2"),
        (QUOTED_SOURCE, "?"),
        (REDIRECTION_SOURCE, " "),
        (assignment.as_str(), "\\1"),
    ];
    let cleaned_script =
        steps
            .iter()
            .fold("w.word".to_string(), |expression, (source, replacement)| {
                format!(
                    "regexp_replace({expression}, {}, {}, 'g')",
                    sql_literal(source),
                    sql_literal(replacement)
                )
            });
    let shell_program = sql_literal(SHELL_PROGRAM_SOURCE);
    let shell_option = sql_literal(SHELL_OPTION_SOURCE);
    let command_word = sql_literal(&command_word_source());
    let program = sql_literal(&program_source());
    let shell_words = MAX_SHELL_ARGUMENTS + 1;
    format!(
        "(
    SELECT CASE
      WHEN p.program IS NULL THEN '[]'::jsonb
      WHEN p.program !~* {shell_program}
        THEN jsonb_build_array(p.program)
          || CASE WHEN {argv} ? '{SENTINEL_FLAG}'
            THEN '[\"{SENTINEL_FLAG}\"]'::jsonb ELSE '[]'::jsonb END
      ELSE jsonb_build_array(p.program)
        || COALESCE((
          SELECT jsonb_agg(
            CASE
              WHEN w.word IS NULL THEN NULL
              WHEN w.word ~ {shell_option} THEN w.word
              WHEN length(w.word) > {MAX_SCRIPT_CHARACTERS} THEN '{UNKNOWN_WORD}'
              ELSE COALESCE((
                SELECT string_agg(DISTINCT n.name COLLATE \"C\", chr(10) ORDER BY n.name COLLATE \"C\")
                FROM (
                  SELECT CASE
                    WHEN b.name = ANY({known_words}) THEN b.name
                    ELSE '{UNKNOWN_WORD}'
                  END AS name
                  FROM regexp_matches(
                    {cleaned_script},
                    {command_word},
                    'g'
                  ) AS m(parts)
                  CROSS JOIN LATERAL (
                    SELECT lower(regexp_replace(m.parts[1], '^.*/', '')) AS name
                  ) AS b
                ) AS n
              ), '')
            END
            ORDER BY w.position
          )
          FROM jsonb_array_elements_text({argv}) WITH ORDINALITY AS w(word, position)
          WHERE w.position BETWEEN 2 AND {shell_words}
        ), '[]'::jsonb)
        || CASE WHEN jsonb_array_length({argv}) > {shell_words}
          THEN '[\"{UNKNOWN_WORD}\"]'::jsonb ELSE '[]'::jsonb END
    END
    FROM (
      SELECT substring({argv} ->> 0 from {program}) AS program
    ) AS p
  )"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn role(command: Value) -> &'static str {
        classify_container_command(Some(&command), None).as_str()
    }

    #[test]
    fn a_command_line_is_a_server_unless_it_proves_otherwise() {
        for (command, expected) in [
            (json!([]), "server"),
            (json!(["postgres", "-c", "max_connections=200"]), "server"),
            (json!(["psql", "-h", "db"]), "client"),
            (json!(["sleep", "infinity"]), "keep-alive"),
            (json!(["bash"]), "keep-alive"),
            (
                json!(["redis-server", "/etc/sentinel.conf", "--sentinel"]),
                "companion",
            ),
            (
                json!(["sh", "-c", "until pg_isready; do sleep 1; done; echo ok"]),
                "client",
            ),
            (json!(["sh", "-c", "exec postgres"]), "server"),
            (json!(["bash", "/start.sh"]), "server"),
            (json!(["tini", "--", "redis-cli", "ping"]), "client"),
            (json!(["env", "A=b", "psql"]), "client"),
            (json!(["docker-entrypoint.sh", "-c", "x=1"]), "server"),
        ] {
            assert_eq!(role(command.clone()), expected, "{command}");
        }
    }

    #[test]
    fn reduce_container_command_handles_non_string_json_and_empty_scripts() {
        assert_eq!(reduce_container_command(&[]), Vec::<Option<String>>::new());
        assert_eq!(
            reduce_container_command(&[json!(true)]),
            vec![Some("true".to_string())]
        );
        assert_eq!(
            reduce_container_command(&[json!(3.5), json!(u64::MAX)]),
            vec![Some("3.5".to_string())]
        );
        assert_eq!(
            reduce_container_command(&[json!(10.0)]),
            vec![Some("10".to_string())]
        );
        assert_eq!(
            reduce_container_command(&[json!("   ")]),
            Vec::<Option<String>>::new()
        );
        assert_eq!(
            reduce_container_command(&[json!("sh"), json!("-c"), json!("")]),
            vec![
                Some("sh".to_string()),
                Some("-c".to_string()),
                Some(String::new())
            ]
        );
        assert_eq!(role(json!(["sh", "-c", "   \n  "])), "keep-alive");
        assert_eq!(
            reduce_container_command(&[json!("sh"), json!("-c"), json!(null)]),
            vec![Some("sh".to_string()), Some("-c".to_string()), None]
        );
    }
}
