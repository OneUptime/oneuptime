//! The ceph command policy (Node's `CephCommandPolicy.ts`): tiers the ceph CLI (health, OSDs,
//! pools, placement groups, daemons) for Ceph clusters.
//!
//! The agent spawns the ceph binary with the argv this policy read and with its OWN `--conf`,
//! `--keyring` and `--id`. ceph parses its own options with argparse BEFORE it looks at the
//! command (anywhere in the line, abbreviated, combined, with inline values), and hands every word
//! it did not consume to librados as configuration overrides (`--keyring=`, `--mon-host=`,
//! `--log-file=`). So this policy never interprets a dash-prefixed word it does not know: it
//! accepts only `--format`/`-f` json|json-pretty|plain, `-s` alone, and orch ps's own arguments.
//!
//! - Read: status, health, df, versions, progress, quorum_status, log last, the OSD, pool, PG,
//!   monitor, manager, file system, crash and cephadm reads, each with validated arguments.
//! - SafeWrite: osd in ID, osd unset FLAG, crash archive ID, orch daemon restart TYPE.ID, pg
//!   scrub / deep-scrub PGID.
//! - RiskyWrite: osd out / down / set / reweight, pg repair, mgr fail, orch daemon stop / start,
//!   orch restart, crash archive-all, balancer on / off. Always a human: osd pool set POOL
//!   size|min_size N and osd set pause.
//! - Denied: everything else (osd purge/destroy/rm/crush, pool create/delete, auth, config-key,
//!   config, tell, daemon, --admin-daemon, ...).
//!
//! Targets: `osd.N`, the daemon name, the service name, `mgr.NAME`, the pool, the PG id,
//! `crash/ID`, and `cluster` for a cluster-wide change.

use crate::core::{
    denied_result, js_trim, render_resource_display_command, ResourceCommandPolicyResult,
};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;

const CEPH_PROGRAM: &str = "ceph";

/// The target a cluster-wide change names (osd set/unset, balancer, ...).
pub const CEPH_CLUSTER_TARGET: &str = "cluster";

/// The prefix of a crash report's target: `crash/<crash id>`.
pub const CEPH_CRASH_TARGET_PREFIX: &str = "crash/";

/// The output formats --format (or -f) may name.
pub const CEPH_OUTPUT_FORMATS: &[&str] = &["json", "json-pretty", "plain"];

/// The cluster-wide OSD flags osd set and osd unset may name.
pub const CEPH_OSD_FLAGS: &[&str] = &[
    "noout",
    "norebalance",
    "nobackfill",
    "norecover",
    "noscrub",
    "nodeep-scrub",
    "pause",
];

/// The one flag whose setting stops client I/O cluster-wide.
const CLIENT_IO_PAUSE_FLAG: &str = "pause";

fn osd_flag_effect(flag: &str) -> &'static str {
    match flag {
        "noout" => "down OSDs are never marked out, so their data is not re-replicated",
        "norebalance" => "data is not rebalanced across OSDs",
        "nobackfill" => "PGs are not backfilled",
        "norecover" => "PGs are not recovered",
        "noscrub" => "PGs are not scrubbed",
        "nodeep-scrub" => "PGs are not deep-scrubbed",
        "pause" => "every client read and write is stopped",
        _ => "",
    }
}

const OSD_TREE_STATES: &[&str] = &["up", "down", "in", "out", "destroyed"];

const STUCK_PG_STATES: &[&str] = &["inactive", "unclean", "stale", "undersized", "degraded"];

const LOG_LEVELS: &[&str] = &["debug", "info", "sec", "warn", "error"];

const LOG_CHANNELS: &[&str] = &["*", "cluster", "audit", "cephadm"];

const POOL_REPLICA_SETTINGS: &[&str] = &["size", "min_size"];

const MAX_OSD_IDS_PER_CHECK: usize = 32;

const MAX_LOG_LAST_LINES: u64 = 1000;

// ---- Argument shapes ----------------------------------------------------------

fn bytes_of(word: &str, min: usize, max: usize, allowed: impl Fn(u8) -> bool) -> bool {
    (min..=max).contains(&word.len()) && word.bytes().all(allowed)
}

/// `0`, or 1..=`max_digits` digits without a leading zero.
fn is_plain_number(word: &str, max_digits: usize) -> bool {
    word == "0" || (!word.starts_with('0') && bytes_of(word, 1, max_digits, |b| b.is_ascii_digit()))
}

/// `OSD_NUMBER_REGEX`: an OSD's number alone.
fn is_osd_number(word: &str) -> bool {
    is_plain_number(word, 6)
}

/// `POOL_NAME_REGEX`: `.mgr` and `.rgw.root` are real pools.
fn is_pool_name(word: &str) -> bool {
    let first = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.';
    word.as_bytes().first().is_some_and(|b| first(*b))
        && bytes_of(word, 1, 128, |b| first(b) || b == b'-')
}

/// `POOL_VARIABLE_REGEX`: size, pg_num, nodeep-scrub.
fn is_pool_variable(word: &str) -> bool {
    word.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && bytes_of(word, 1, 64, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
        })
}

/// `PGID_REGEX`: POOL.SEED in lowercase hex, as ceph prints it (no leading zeros).
fn is_pgid(word: &str) -> bool {
    let Some((pool, seed)) = word.split_once('.') else {
        return false;
    };
    let lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    is_plain_number(pool, 10)
        && (seed == "0" || (!seed.starts_with('0') && bytes_of(seed, 1, 8, lower_hex)))
}

/// `DAEMON_TYPE_REGEX`: osd, node-exporter.
fn is_daemon_type(word: &str) -> bool {
    word.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && bytes_of(word, 1, 32, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
        })
}

/// The ID of a cephadm daemon or service: `[A-Za-z0-9][A-Za-z0-9_.-]{0,127}`.
fn is_daemon_id(word: &str) -> bool {
    word.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && bytes_of(word, 1, 128, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
        })
}

/// `DAEMON_NAME_REGEX`: TYPE.ID (`osd.3`, `mon.host1`, `rgw.a.host1.xyz`).
fn daemon_name_parts(word: &str) -> Option<(&str, &str)> {
    let (kind, id) = word.split_once('.')?;
    (is_daemon_type(kind) && is_daemon_id(id)).then_some((kind, id))
}

/// `SERVICE_NAME_REGEX`: TYPE or TYPE.ID (`mon`, `osd.all-available-devices`).
fn is_service_name(word: &str) -> bool {
    match word.split_once('.') {
        Some((kind, id)) => is_daemon_type(kind) && is_daemon_id(id),
        None => is_daemon_type(word),
    }
}

/// `MGR_NAME_REGEX`.
fn is_mgr_name(word: &str) -> bool {
    is_daemon_id(word)
}

/// `FS_NAME_REGEX`.
fn is_fs_name(word: &str) -> bool {
    let first = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    word.as_bytes().first().is_some_and(|b| first(*b))
        && bytes_of(word, 1, 128, |b| first(b) || b == b'.' || b == b'-')
}

/// `CRASH_ID_REGEX`: its UTC timestamp and a UUID (`2024-05-21T10:15:42.123456Z_0c7d3c6e-...`).
fn is_crash_id(word: &str) -> bool {
    let Some((stamp, uuid)) = word.split_once("Z_") else {
        return false;
    };
    let bytes = stamp.as_bytes();
    let digits = |from: usize, count: usize| {
        bytes
            .get(from..from + count)
            .is_some_and(|run| run.iter().all(u8::is_ascii_digit))
    };
    let stamp_ok = digits(0, 4)
        && bytes.get(4) == Some(&b'-')
        && digits(5, 2)
        && bytes.get(7) == Some(&b'-')
        && digits(8, 2)
        && matches!(bytes.get(10), Some(b'T' | b'_'))
        && digits(11, 2)
        && bytes.get(13) == Some(&b':')
        && digits(14, 2)
        && bytes.get(16) == Some(&b':')
        && digits(17, 2)
        && match bytes.get(19..) {
            Some([]) => true,
            Some([b'.', fraction @ ..]) => {
                (1..=9).contains(&fraction.len()) && fraction.iter().all(u8::is_ascii_digit)
            }
            _ => false,
        };
    let lower_hex = |part: &str, length: usize| {
        part.len() == length
            && part
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let parts: Vec<&str> = uuid.split('-').collect();
    stamp_ok
        && matches!(parts.as_slice(), [a, b, c, d, e]
            if lower_hex(a, 8) && lower_hex(b, 4) && lower_hex(c, 4) && lower_hex(d, 4) && lower_hex(e, 12))
}

/// `SECONDS_REGEX`.
fn is_seconds(word: &str) -> bool {
    is_plain_number(word, 9)
}

fn is_digits(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())
}

/// `WEIGHT_REGEX` and at most 1: `0`, `0.85`, `1.0`.
fn is_weight(word: &str) -> bool {
    let shape = match word.split_once('.') {
        Some((whole, fraction)) => {
            matches!(whole, "0" | "1")
                && (1..=4).contains(&fraction.len())
                && fraction.bytes().all(|b| b.is_ascii_digit())
        }
        None => matches!(word, "0" | "1"),
    };
    shape && word.parse::<f64>().is_ok_and(|weight| weight <= 1.0)
}

/// `REPLICA_COUNT_REGEX`: 1 to 10.
fn is_replica_count(word: &str) -> bool {
    matches!(
        word,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "10"
    )
}

// ---- Options ------------------------------------------------------------------

const LONG_FORMAT_OPTION: &str = "--format";
const SHORT_FORMAT_OPTION: &str = "-f";
const STATUS_OPTION: &str = "-s";

/// The named arguments orch ps takes, each spelling mapped to its argument.
fn orch_ps_option(word: &str) -> Option<&'static str> {
    match word {
        "--daemon_type" | "--daemon-type" => Some("daemon_type"),
        "--service_name" | "--service-name" => Some("service_name"),
        "--refresh" => Some("refresh"),
        _ => None,
    }
}

const OPTION_LIST_FOR_HUMANS: &str = "the only options accepted are --format json|json-pretty|plain (or -f json), -s on its own (ceph status), and --daemon_type TYPE, --service_name NAME and --refresh after orch ps";

/// Options (and configuration overrides) refused with their own reason.
fn denied_option_reason(option: &str) -> Option<&'static str> {
    Some(match option {
        "-c" | "--conf" | "-k" | "--keyring" | "--keyfile" | "--key" | "--id" | "--user" | "-n"
        | "--name" | "--cluster" | "-m" | "--mon-host" | "--mon-addr" | "--setuser"
        | "--setgroup" | "--auth-client-required" | "--auth-cluster-required"
        | "--auth-service-required" | "--auth-supported" => {
            "the agent connects with its own configuration, keyring and identity, so a command may not choose another cluster, monitor, user or key"
        }
        "-i" | "--in-file" | "-o" | "--out-file" | "--log-file" | "--log-to-file"
        | "--log-to-stderr" | "--err-to-stderr" | "--admin-socket" => {
            "it makes ceph read or write a file on the agent's machine (-i/--in-file, -o/--out-file, log files)"
        }
        "--admin-daemon" => {
            "it sends the command to a daemon's admin socket, which accepts any command that daemon has"
        }
        "-w" | "--watch" | "--watch-debug" | "--watch-info" | "--watch-sec" | "--watch-warn"
        | "--watch-error" | "-W" | "--watch-channel" => {
            "it watches the cluster until it is killed; read recent events with ceph log last or the state with ceph status instead"
        }
        "--yes-i-really-mean-it"
        | "--yes-i-really-really-mean-it"
        | "--yes-i-really-really-mean-it-not-faking"
        | "--i-know-what-i-am-doing"
        | "--force" => "it confirms a destructive change, and destructive changes never run",
        "-h" | "--help" | "--help-all" | "--completion" => {
            "it prints ceph's help; the read and write command guides list what may run"
        }
        "--connect-timeout" | "--period" | "-p" | "--block" => {
            "the agent sets its own timeouts and never polls"
        }
        "--status" => "write ceph status (or -s) instead",
        "-v" | "--version" => "write ceph version (or ceph versions) instead",
        "--verbose" | "--concise" => "it changes how much ceph prints; write the command without it",
        _ => return None,
    })
}

/// Why a dash-prefixed word is refused, in words for the model (`describeOptionRefusal`).
fn describe_option_refusal(word: &str) -> String {
    let shown = format!("\"{word}\"");
    if word == "--" {
        return format!("{shown} is not needed: no ceph command OneUptime AI may run takes a word that starts with \"-\", and {OPTION_LIST_FOR_HUMANS}");
    }
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    let inline_short_format = word
        .strip_prefix("-f")
        .and_then(|rest| rest.chars().next())
        .is_some_and(|next| next != '-');
    if name == SHORT_FORMAT_OPTION || inline_short_format {
        return format!("{shown} is not accepted: write the output format as its own word, --format json (or -f json), with json, json-pretty or plain");
    }
    if word.strip_prefix("-s").is_some_and(|rest| !rest.is_empty()) {
        return format!("{shown} is not accepted: -s must stand alone (it is ceph status), and {OPTION_LIST_FOR_HUMANS}");
    }
    let normalized = match name.strip_prefix("--") {
        Some(long) => format!("--{}", long.replace('_', "-")),
        None => name.to_string(),
    };
    let mut group_reason = denied_option_reason(&normalized);
    if group_reason.is_none() && normalized.starts_with("--watch") {
        group_reason = denied_option_reason("--watch");
    }
    if group_reason.is_none() && normalized.starts_with("--debug") {
        group_reason =
            Some("it changes ceph's debug logging, which ceph reads as a configuration override");
    }
    if let Some(reason) = group_reason {
        return format!("{shown} is not accepted: {reason}");
    }
    if normalized.chars().count() >= 3
        && normalized != LONG_FORMAT_OPTION
        && LONG_FORMAT_OPTION.starts_with(&normalized)
    {
        return format!("{shown} is not accepted: ceph would read it as an abbreviation of --format, so write --format in full");
    }
    format!("{shown} is not an option OneUptime AI may pass to ceph: ceph reads an option it does not know as an abbreviation of one it does (--out is --out-file) or as a configuration override (--keyring, --mon-host, --log-file), so {OPTION_LIST_FOR_HUMANS}")
}

/// The command line with ceph's own options taken out, the way argparse takes them out.
struct CephCommandLine {
    words: Vec<String>,
    status: bool,
}

fn format_refusal(value: Option<&str>) -> String {
    match value {
        None => "--format (or -f) needs a value: json, json-pretty or plain".to_string(),
        Some(value) => format!("\"{value}\" is not an output format OneUptime AI may ask for: --format (or -f) takes json, json-pretty or plain"),
    }
}

/// Take the output format and -s out of the words, wherever they are (`readCommandLine`).
fn read_command_line(args: &[String]) -> Result<CephCommandLine, String> {
    let mut words = Vec::new();
    let mut format: Option<String> = None;
    let mut status = false;
    let mut index = 0usize;
    while let Some(word) = args.get(index) {
        let value: Option<&str> = if word == LONG_FORMAT_OPTION || word == SHORT_FORMAT_OPTION {
            index += 1;
            args.get(index).map(String::as_str)
        } else if let Some(inline) = word.strip_prefix("--format=") {
            Some(inline)
        } else if word == STATUS_OPTION {
            if status {
                return Err("-s is given twice; write it once".to_string());
            }
            status = true;
            index += 1;
            continue;
        } else {
            words.push(word.clone());
            index += 1;
            continue;
        };
        if format.is_some() {
            return Err("the output format is given twice (ceph would keep only the last); give --format once".to_string());
        }
        match value {
            Some(value) if CEPH_OUTPUT_FORMATS.contains(&value) => format = Some(value.to_string()),
            other => return Err(format_refusal(other)),
        }
        index += 1;
    }
    Ok(CephCommandLine { words, status })
}

// ---- Commands -------------------------------------------------------------------

struct CephVerdict {
    tier: ResourceCommandTier,
    reason: String,
    targets: Vec<String>,
    requires_human: bool,
}

fn read(reason: impl Into<String>) -> CephVerdict {
    CephVerdict {
        tier: ResourceCommandTier::Read,
        reason: reason.into(),
        targets: Vec::new(),
        requires_human: false,
    }
}

fn safe_write(reason: impl Into<String>, targets: Vec<String>) -> CephVerdict {
    CephVerdict {
        tier: ResourceCommandTier::SafeWrite,
        reason: reason.into(),
        targets,
        requires_human: false,
    }
}

fn risky_write(
    reason: impl Into<String>,
    targets: Vec<String>,
    requires_human: bool,
) -> CephVerdict {
    CephVerdict {
        tier: ResourceCommandTier::RiskyWrite,
        reason: reason.into(),
        targets,
        requires_human,
    }
}

/// The canonical target of an OSD id word (`3` or `osd.3`), or `None`.
fn osd_target(word: &str) -> Option<String> {
    let number = word.strip_prefix("osd.").unwrap_or(word);
    is_osd_number(number).then(|| format!("osd.{number}"))
}

fn describe_bad_osd_id(word: Option<&str>) -> String {
    match word {
        None => "it needs an OSD id, such as 3 or osd.3".to_string(),
        Some(word) => format!("\"{word}\" is not an OSD id: write one OSD as its number or osd.NUMBER (3 or osd.3), without leading zeros"),
    }
}

fn describe_bad_pgid(word: Option<&str>) -> String {
    match word {
        None => "it needs a PG id, such as 1.2f".to_string(),
        Some(word) => format!("\"{word}\" is not a PG id: write it as POOL.SEED the way ceph prints it, such as 1.2f (lowercase hex, no leading zeros)"),
    }
}

fn describe_bad_pool(word: Option<&str>) -> String {
    match word {
        None => "it needs a pool name".to_string(),
        Some(word) => format!("\"{word}\" is not a pool name OneUptime AI may use: letters, digits, \"_\", \".\" and \"-\" (not first), at most 128 characters"),
    }
}

fn describe_bad_crash_id(word: Option<&str>) -> String {
    match word {
        None => "it needs a crash id from ceph crash ls".to_string(),
        Some(word) => format!("\"{word}\" is not a crash id: copy one from ceph crash ls (TIMESTAMP_UUID, such as 2024-05-21T10:15:42.123456Z_0c7d3c6e-1b2a-4c3d-9e8f-0123456789ab)"),
    }
}

/// The canonical daemon name, or `None` (an OSD daemon's id is its number).
fn daemon_target(word: &str) -> Option<String> {
    let (kind, id) = daemon_name_parts(word)?;
    if kind == "osd" && !is_osd_number(id) {
        return None;
    }
    Some(word.to_string())
}

fn describe_bad_daemon(word: Option<&str>) -> String {
    match word {
        None => "it needs one daemon name from ceph orch ps, such as osd.3 or mon.host1".to_string(),
        Some(word) => format!("\"{word}\" is not a cephadm daemon name: write one daemon as TYPE.ID exactly as ceph orch ps lists it (osd.3, mon.host1, rgw.store.host1.abcdef)"),
    }
}

type Reading = Result<CephVerdict, String>;

/// Exactly one word, checked by `accept`; the rest refused (`exactlyOne`).
fn exactly_one(
    rest: &[String],
    describe_bad: fn(Option<&str>) -> String,
    accept: impl Fn(&str) -> Option<CephVerdict>,
) -> Reading {
    match rest {
        [] => Err(describe_bad(None)),
        [only] => accept(only).ok_or_else(|| describe_bad(Some(only))),
        several => Err(format!(
            "it takes exactly one argument, and {} were given: run one command per object",
            several.len()
        )),
    }
}

/// Zero or more distinct words from `choices` (`distinctChoices`).
fn distinct_choices(rest: &[String], choices: &[&str]) -> Option<String> {
    let mut seen: Vec<&str> = Vec::new();
    for word in rest {
        if !choices.contains(&word.as_str()) {
            return Some(format!("\"{word}\" is not one of {}", choices.join(", ")));
        }
        if seen.contains(&word.as_str()) {
            return Some(format!("\"{word}\" is given twice"));
        }
        seen.push(word);
    }
    None
}

fn read_osd_flag(rest: &[String], verdict_for: fn(&str) -> CephVerdict) -> Reading {
    exactly_one(
        rest,
        |word| {
            match word {
            None => format!("it needs one flag: {}", CEPH_OSD_FLAGS.join(", ")),
            Some(word) => format!("\"{word}\" is not a flag OneUptime AI may change: only {} (flags such as noup, nodown, noin, full and sortbitwise are never changed)", CEPH_OSD_FLAGS.join(", ")),
        }
        },
        |word| CEPH_OSD_FLAGS.contains(&word).then(|| verdict_for(word)),
    )
}

fn read_orch_ps_arguments(rest: &[String]) -> Reading {
    let mut seen: Vec<&str> = Vec::new();
    let mut index = 0usize;
    while let Some(word) = rest.get(index) {
        let Some(argument) = orch_ps_option(word) else {
            return Err(format!("\"{word}\" is not accepted: orch ps takes only --daemon_type TYPE, --service_name NAME and --refresh (to list one host's daemons, filter the full list)"));
        };
        if seen.contains(&argument) {
            return Err(format!("--{argument} is given twice; give it once"));
        }
        seen.push(argument);
        if argument == "refresh" {
            index += 1;
            continue;
        }
        let value = rest.get(index + 1);
        let valid = value.is_some_and(|value| {
            if argument == "daemon_type" {
                is_daemon_type(value)
            } else {
                is_service_name(value)
            }
        });
        if !valid {
            return Err(match value {
                None => format!("{word} needs a value"),
                Some(value) => format!(
                    "\"{value}\" is not a {}",
                    if argument == "daemon_type" {
                        "daemon type (osd, mon, mgr, mds, rgw, crash, ...)"
                    } else {
                        "service name (mon, osd.all-available-devices, rgw.store, ...)"
                    }
                ),
            });
        }
        index += 2;
    }
    Ok(read(
        "lists the daemons cephadm manages, with their hosts, status and versions",
    ))
}

fn read_log_last_arguments(rest: &[String]) -> Reading {
    let mut index = 0usize;
    if let Some(first) = rest.first().filter(|first| is_digits(first)) {
        let count = first.parse::<u64>().unwrap_or(u64::MAX);
        if first.len() > 4 || first.starts_with('0') || !(1..=MAX_LOG_LAST_LINES).contains(&count) {
            return Err(format!("\"{first}\" is not a line count OneUptime AI may ask for: 1 to {MAX_LOG_LAST_LINES}"));
        }
        index += 1;
    }
    if rest
        .get(index)
        .is_some_and(|word| LOG_LEVELS.contains(&word.as_str()))
    {
        index += 1;
    }
    if rest
        .get(index)
        .is_some_and(|word| LOG_CHANNELS.contains(&word.as_str()))
    {
        index += 1;
    }
    if let Some(word) = rest.get(index) {
        return Err(format!(
            "\"{word}\" is not accepted here: the arguments are an optional line count (1 to {MAX_LOG_LAST_LINES}), then a level ({}), then a channel ({}), in that order",
            LOG_LEVELS.join(", "),
            LOG_CHANNELS.join(", ")
        ));
    }
    Ok(read("reads the most recent entries of the cluster log"))
}

fn read_dump_stuck_arguments(rest: &[String]) -> Reading {
    let mut states: Vec<String> = rest.to_vec();
    if states.last().is_some_and(|last| is_seconds(last)) {
        states.pop();
    }
    if let Some(problem) = distinct_choices(&states, STUCK_PG_STATES) {
        return Err(format!(
            "{problem}; it takes stuck states ({}) and then an optional threshold in seconds",
            STUCK_PG_STATES.join(", ")
        ));
    }
    Ok(read("lists the placement groups stuck in a state"))
}

fn read_pool_get_arguments(rest: &[String]) -> Reading {
    let [pool, variable] = rest else {
        return Err("it takes a pool name and one setting (or all)".to_string());
    };
    if !is_pool_name(pool) {
        return Err(describe_bad_pool(Some(pool)));
    }
    if variable != "all" && !is_pool_variable(variable) {
        return Err(format!("\"{variable}\" is not a pool setting: name one (size, min_size, pg_num, crush_rule, ...) or all"));
    }
    Ok(read(format!("reads pool {pool}'s settings")))
}

fn read_pool_set_arguments(rest: &[String]) -> Reading {
    let [pool, variable, value] = rest else {
        return Err("it takes a pool name, size or min_size, and a count".to_string());
    };
    if !is_pool_name(pool) {
        return Err(describe_bad_pool(Some(pool)));
    }
    if !POOL_REPLICA_SETTINGS.contains(&variable.as_str()) {
        return Err(format!("\"{variable}\" is not a pool setting OneUptime AI may change: only size and min_size (pg_num, crush_rule, nodelete, quotas and every other pool setting are never changed)"));
    }
    if !is_replica_count(value) {
        return Err(format!("\"{value}\" is not a replica count: 1 to 10"));
    }
    Ok(if variable == "size" {
        risky_write(
            format!("sets pool {pool}'s replica count (size) to {value}, which re-replicates or discards a copy of every object in the pool"),
            vec![pool.clone()],
            true,
        )
    } else {
        risky_write(
            format!("sets the number of replicas pool {pool} needs to serve I/O (min_size) to {value}, which can block the pool's I/O or accept writes with too few copies"),
            vec![pool.clone()],
            true,
        )
    })
}

fn read_reweight_arguments(rest: &[String]) -> Reading {
    let [id, weight] = rest else {
        return Err("it takes one OSD id and a weight from 0 to 1".to_string());
    };
    let Some(target) = osd_target(id) else {
        return Err(describe_bad_osd_id(Some(id)));
    };
    if !is_weight(weight) {
        return Err(format!(
            "\"{weight}\" is not a weight: 0 to 1, such as 0.85"
        ));
    }
    Ok(risky_write(
        format!("overrides {target}'s weight to {weight}, which moves data off (or back onto) it (undo: ceph osd reweight {id} 1)"),
        vec![target],
        false,
    ))
}

fn read_mgr_fail_arguments(rest: &[String]) -> Reading {
    match rest {
        [] => Ok(risky_write(
            "fails the active manager over to a standby, restarting every manager module",
            vec![CEPH_CLUSTER_TARGET.to_string()],
            false,
        )),
        [name] if is_mgr_name(name) => Ok(risky_write(
            format!("fails manager {name} over to a standby, restarting every manager module"),
            vec![format!("mgr.{name}")],
            false,
        )),
        _ => Err("it takes at most one manager name, as ceph mgr stat shows it".to_string()),
    }
}

enum Reader {
    NoArguments(&'static str),
    OptionalKeyword(&'static str, &'static str, &'static str),
    OsdIdList(&'static str),
    Custom(fn(&[String]) -> Reading),
}

impl Reader {
    fn read(&self, rest: &[String]) -> Reading {
        match self {
            Reader::NoArguments(reason) => {
                if rest.is_empty() {
                    Ok(read(*reason))
                } else {
                    Err("it takes no arguments".to_string())
                }
            }
            Reader::OptionalKeyword(keyword, reason, keyword_reason) => match rest {
                [] => Ok(read(*reason)),
                [only] if only == keyword => Ok(read(*keyword_reason)),
                _ => Err(format!("the only word it takes is \"{keyword}\"")),
            },
            Reader::OsdIdList(reason) => {
                if rest.is_empty() {
                    return Err(describe_bad_osd_id(None));
                }
                if rest.len() > MAX_OSD_IDS_PER_CHECK {
                    return Err(format!("it may name at most {MAX_OSD_IDS_PER_CHECK} OSDs"));
                }
                if let Some(bad) = rest.iter().find(|word| osd_target(word).is_none()) {
                    return Err(describe_bad_osd_id(Some(bad)));
                }
                Ok(read(*reason))
            }
            Reader::Custom(custom) => custom(rest),
        }
    }
}

struct CommandRule {
    words: &'static [&'static str],
    usage: &'static str,
    reader: Reader,
}

const fn rule(words: &'static [&'static str], usage: &'static str, reader: Reader) -> CommandRule {
    CommandRule {
        words,
        usage,
        reader,
    }
}

/// Every command OneUptime AI may run, by its exact words (`COMMAND_RULES`).
const COMMAND_RULES: &[CommandRule] = &[
    rule(
        &["status"],
        "",
        Reader::NoArguments("reads the cluster's status: health, monitors, OSDs, PGs and usage"),
    ),
    rule(
        &["health"],
        "[detail]",
        Reader::OptionalKeyword(
            "detail",
            "reads the cluster's health",
            "reads every health check and what it affects",
        ),
    ),
    rule(
        &["df"],
        "[detail]",
        Reader::OptionalKeyword(
            "detail",
            "reads the cluster's and each pool's usage",
            "reads the cluster's and each pool's detailed usage",
        ),
    ),
    rule(
        &["versions"],
        "",
        Reader::NoArguments("reads the versions every daemon runs"),
    ),
    rule(
        &["version"],
        "",
        Reader::NoArguments("reads the monitors' version"),
    ),
    rule(
        &["progress"],
        "",
        Reader::NoArguments("reads the progress of recovery and other long-running events"),
    ),
    rule(
        &["quorum_status"],
        "",
        Reader::NoArguments("reads the monitor quorum"),
    ),
    rule(
        &["log", "last"],
        "[N] [debug|info|sec|warn|error] [*|cluster|audit|cephadm]",
        Reader::Custom(read_log_last_arguments),
    ),
    rule(
        &["osd", "tree"],
        "[up|down|in|out|destroyed]...",
        Reader::Custom(|rest| match distinct_choices(rest, OSD_TREE_STATES) {
            Some(problem) => Err(problem),
            None => Ok(read("reads the OSD tree and each OSD's state")),
        }),
    ),
    rule(
        &["osd", "df"],
        "[tree]",
        Reader::OptionalKeyword(
            "tree",
            "reads each OSD's usage",
            "reads each OSD's usage along the CRUSH tree",
        ),
    ),
    rule(
        &["osd", "perf"],
        "",
        Reader::NoArguments("reads each OSD's commit and apply latency"),
    ),
    rule(
        &["osd", "stat"],
        "",
        Reader::NoArguments("reads how many OSDs are up and in"),
    ),
    rule(
        &["osd", "dump"],
        "",
        Reader::NoArguments("reads the OSD map"),
    ),
    rule(
        &["osd", "blocked-by"],
        "",
        Reader::NoArguments("reads which OSDs are blocking peering"),
    ),
    rule(
        &["osd", "find"],
        "ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_osd_id, |word| {
                osd_target(word).map(|_| read("reads where an OSD runs"))
            })
        }),
    ),
    rule(
        &["osd", "metadata"],
        "[ID]",
        Reader::Custom(|rest| {
            if rest.is_empty() {
                return Ok(read("reads every OSD's metadata"));
            }
            exactly_one(rest, describe_bad_osd_id, |word| {
                osd_target(word).map(|_| read("reads an OSD's metadata"))
            })
        }),
    ),
    rule(
        &["osd", "ok-to-stop"],
        "ID...",
        Reader::OsdIdList(
            "checks whether stopping these OSDs would leave PGs unavailable (changes nothing)",
        ),
    ),
    rule(
        &["osd", "safe-to-destroy"],
        "ID...",
        Reader::OsdIdList(
            "checks whether these OSDs still hold data the cluster needs (changes nothing)",
        ),
    ),
    rule(
        &["osd", "pool", "ls"],
        "[detail]",
        Reader::OptionalKeyword(
            "detail",
            "lists the pools",
            "lists the pools and their settings",
        ),
    ),
    rule(
        &["osd", "pool", "stats"],
        "[POOL]",
        Reader::Custom(|rest| {
            if rest.is_empty() {
                return Ok(read("reads every pool's I/O and recovery rates"));
            }
            exactly_one(rest, describe_bad_pool, |word| {
                is_pool_name(word).then(|| read("reads a pool's I/O and recovery rates"))
            })
        }),
    ),
    rule(
        &["osd", "pool", "get"],
        "POOL VAR|all",
        Reader::Custom(read_pool_get_arguments),
    ),
    rule(
        &["pg", "stat"],
        "",
        Reader::NoArguments("reads a summary of PG states"),
    ),
    rule(
        &["pg", "dump_stuck"],
        "[inactive|unclean|stale|undersized|degraded]... [SECONDS]",
        Reader::Custom(read_dump_stuck_arguments),
    ),
    rule(
        &["pg", "ls-by-osd"],
        "ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_osd_id, |word| {
                osd_target(word).map(|_| read("lists the PGs on an OSD"))
            })
        }),
    ),
    rule(
        &["pg", "ls-by-primary"],
        "ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_osd_id, |word| {
                osd_target(word).map(|_| read("lists the PGs an OSD is primary for"))
            })
        }),
    ),
    rule(
        &["pg", "ls-by-pool"],
        "POOL",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_pool, |word| {
                is_pool_name(word).then(|| read("lists a pool's PGs"))
            })
        }),
    ),
    rule(
        &["mon", "stat"],
        "",
        Reader::NoArguments("reads the monitors and the quorum"),
    ),
    rule(
        &["mon", "dump"],
        "",
        Reader::NoArguments("reads the monitor map"),
    ),
    rule(
        &["mgr", "stat"],
        "",
        Reader::NoArguments("reads which manager is active"),
    ),
    rule(
        &["mgr", "services"],
        "",
        Reader::NoArguments("reads the endpoints the manager modules serve"),
    ),
    rule(
        &["mgr", "module", "ls"],
        "",
        Reader::NoArguments("lists the manager modules"),
    ),
    rule(
        &["fs", "status"],
        "[FS]",
        Reader::Custom(|rest| {
            if rest.is_empty() {
                return Ok(read("reads the file systems' MDS ranks and pools"));
            }
            exactly_one(
                rest,
                |word| match word {
                    None => "it needs a file system name".to_string(),
                    Some(word) => format!("\"{word}\" is not a file system name"),
                },
                |word| is_fs_name(word).then(|| read("reads a file system's MDS ranks and pools")),
            )
        }),
    ),
    rule(
        &["fs", "ls"],
        "",
        Reader::NoArguments("lists the file systems"),
    ),
    rule(
        &["mds", "stat"],
        "",
        Reader::NoArguments("reads the MDS daemons' states"),
    ),
    rule(
        &["balancer", "status"],
        "",
        Reader::NoArguments("reads the balancer's mode and state"),
    ),
    rule(
        &["crash", "ls"],
        "",
        Reader::NoArguments("lists the crash reports"),
    ),
    rule(
        &["crash", "ls-new"],
        "",
        Reader::NoArguments("lists the crash reports not yet archived"),
    ),
    rule(
        &["crash", "stat"],
        "",
        Reader::NoArguments("counts the crash reports by age"),
    ),
    rule(
        &["crash", "info"],
        "CRASH_ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_crash_id, |word| {
                is_crash_id(word).then(|| read("reads one crash report and its backtrace"))
            })
        }),
    ),
    rule(
        &["orch", "ps"],
        "[--daemon_type TYPE] [--service_name NAME] [--refresh]",
        Reader::Custom(read_orch_ps_arguments),
    ),
    rule(
        &["orch", "ls"],
        "",
        Reader::NoArguments("lists the services cephadm manages"),
    ),
    rule(
        &["orch", "host", "ls"],
        "",
        Reader::NoArguments("lists the hosts cephadm manages"),
    ),
    rule(
        &["orch", "device", "ls"],
        "",
        Reader::NoArguments("lists the storage devices cephadm sees"),
    ),
    rule(
        &["osd", "in"],
        "ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_osd_id, |word| {
                osd_target(word).map(|target| safe_write(format!("marks {target} in, so CRUSH maps data back to it (undo: ceph osd out {word})"), vec![target]))
            })
        }),
    ),
    rule(
        &["osd", "out"],
        "ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_osd_id, |word| {
                osd_target(word).map(|target| risky_write(format!("marks {target} out, so CRUSH moves its data to other OSDs (undo: ceph osd in {word})"), vec![target], false))
            })
        }),
    ),
    rule(
        &["osd", "down"],
        "ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_osd_id, |word| {
                osd_target(word).map(|target| risky_write(format!("marks {target} down, so its PGs re-peer without it until the OSD, if it is running, marks itself up again"), vec![target], false))
            })
        }),
    ),
    rule(
        &["osd", "reweight"],
        "ID WEIGHT",
        Reader::Custom(read_reweight_arguments),
    ),
    rule(
        &["osd", "unset"],
        "noout|norebalance|nobackfill|norecover|noscrub|nodeep-scrub|pause",
        Reader::Custom(|rest| {
            read_osd_flag(rest, |flag| {
                safe_write(format!("clears the cluster-wide {flag} flag (while set, {}), returning the cluster to normal (undo: ceph osd set {flag})", osd_flag_effect(flag)), vec![CEPH_CLUSTER_TARGET.to_string()])
            })
        }),
    ),
    rule(
        &["osd", "set"],
        "noout|norebalance|nobackfill|norecover|noscrub|nodeep-scrub|pause",
        Reader::Custom(|rest| {
            read_osd_flag(rest, |flag| {
                risky_write(format!("sets the cluster-wide {flag} flag: until it is unset, {} (undo: ceph osd unset {flag})", osd_flag_effect(flag)), vec![CEPH_CLUSTER_TARGET.to_string()], flag == CLIENT_IO_PAUSE_FLAG)
            })
        }),
    ),
    rule(
        &["balancer", "on"],
        "",
        Reader::Custom(|rest| {
            if rest.is_empty() {
                Ok(risky_write("turns the automatic balancer on, which starts moving PGs between OSDs (undo: ceph balancer off)", vec![CEPH_CLUSTER_TARGET.to_string()], false))
            } else {
                Err("it takes no arguments".to_string())
            }
        }),
    ),
    rule(
        &["balancer", "off"],
        "",
        Reader::Custom(|rest| {
            if rest.is_empty() {
                Ok(risky_write("turns the automatic balancer off, so PGs stop being rebalanced (undo: ceph balancer on)", vec![CEPH_CLUSTER_TARGET.to_string()], false))
            } else {
                Err("it takes no arguments".to_string())
            }
        }),
    ),
    rule(
        &["pg", "scrub"],
        "PGID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_pgid, |word| {
                is_pgid(word).then(|| safe_write(format!("schedules a scrub of PG {word}, which compares its replicas' metadata and changes no data"), vec![word.to_string()]))
            })
        }),
    ),
    rule(
        &["pg", "deep-scrub"],
        "PGID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_pgid, |word| {
                is_pgid(word).then(|| safe_write(format!("schedules a deep scrub of PG {word}, which reads and checksums every replica and changes no data"), vec![word.to_string()]))
            })
        }),
    ),
    rule(
        &["pg", "repair"],
        "PGID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_pgid, |word| {
                is_pgid(word).then(|| risky_write(format!("repairs PG {word}, overwriting the replicas ceph judges inconsistent with the copy it judges authoritative"), vec![word.to_string()], false))
            })
        }),
    ),
    rule(
        &["osd", "pool", "set"],
        "POOL size|min_size N",
        Reader::Custom(read_pool_set_arguments),
    ),
    rule(
        &["mgr", "fail"],
        "[NAME]",
        Reader::Custom(read_mgr_fail_arguments),
    ),
    rule(
        &["orch", "daemon", "restart"],
        "TYPE.ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_daemon, |word| {
                daemon_target(word).map(|target| safe_write(format!("restarts one cephadm daemon, {target}, which comes back with the same configuration"), vec![target]))
            })
        }),
    ),
    rule(
        &["orch", "daemon", "stop"],
        "TYPE.ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_daemon, |word| {
                daemon_target(word).map(|target| risky_write(format!("stops one cephadm daemon, {target}, until it is started again (undo: ceph orch daemon start {target})"), vec![target], false))
            })
        }),
    ),
    rule(
        &["orch", "daemon", "start"],
        "TYPE.ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_daemon, |word| {
                daemon_target(word).map(|target| {
                    risky_write(
                        format!("starts one cephadm daemon, {target}"),
                        vec![target],
                        false,
                    )
                })
            })
        }),
    ),
    rule(
        &["orch", "restart"],
        "SERVICE",
        Reader::Custom(|rest| {
            exactly_one(
                rest,
                |word| {
                    match word {
            None => "it needs one service name from ceph orch ls, such as mgr or rgw.store".to_string(),
            Some(word) => format!("\"{word}\" is not a cephadm service name: write one service exactly as ceph orch ls lists it (mon, mgr, osd.all-available-devices, rgw.store)"),
        }
                },
                |word| {
                    is_service_name(word).then(|| {
                        risky_write(
                            format!("restarts every daemon of the cephadm service {word}"),
                            vec![word.to_string()],
                            false,
                        )
                    })
                },
            )
        }),
    ),
    rule(
        &["crash", "archive"],
        "CRASH_ID",
        Reader::Custom(|rest| {
            exactly_one(rest, describe_bad_crash_id, |word| {
                is_crash_id(word).then(|| safe_write("archives one crash report so it no longer raises RECENT_CRASH; the report is kept (ceph crash ls still lists it)", vec![format!("{CEPH_CRASH_TARGET_PREFIX}{word}")]))
            })
        }),
    ),
    rule(
        &["crash", "archive-all"],
        "",
        Reader::Custom(|rest| {
            if rest.is_empty() {
                Ok(risky_write("archives every crash report at once, clearing RECENT_CRASH without looking at each one (the reports are kept)", vec![CEPH_CLUSTER_TARGET.to_string()], false))
            } else {
                Err(
                    "it takes no arguments (archive one report with ceph crash archive CRASH_ID)"
                        .to_string(),
                )
            }
        }),
    ),
];

/// `ceph pg PGID CMD`: the two PG commands that change nothing (`PG_TARGETED_COMMANDS`).
fn pg_targeted_command(command: &str) -> Option<&'static str> {
    match command {
        "query" => Some("reads one PG's peering and recovery state"),
        "list_unfound" => Some("lists the objects one PG cannot find"),
        _ => None,
    }
}

/// Families refused with their own reason, by their leading words (`DENIED_FAMILY_REASONS`).
fn denied_family_reason(key: &str) -> Option<&'static str> {
    Some(match key {
        "auth" => "ceph auth prints and changes cephx keys, the cluster's credentials",
        "config-key" => "ceph config-key holds secrets (dashboard, RGW and cephadm credentials) and settings daemons act on",
        "config" => "ceph config changes daemon settings cluster-wide, and its dump, get, show and log print settings that can hold credentials",
        "tell" => "ceph tell runs commands inside a daemon (injectargs, config set, heap and debug commands)",
        "daemon" => "ceph daemon talks to a daemon's admin socket on the agent's machine, which accepts any command that daemon has",
        "daemonperf" => "ceph daemonperf talks to a daemon's admin socket on the agent's machine",
        "injectargs" => "injectargs changes daemon settings at runtime",
        "osd purge" => "it deletes an OSD and its data from the cluster for good",
        "osd purge-new" => "it deletes an OSD from the cluster for good",
        "osd destroy" => "it destroys an OSD's data and keys for good",
        "osd rm" => "it removes an OSD from the cluster",
        "osd lost" => "it tells the cluster to give up on an OSD's data for good",
        "osd new" | "osd create" => "it adds an OSD to the cluster",
        "osd crush" => "it changes the CRUSH map, which moves data across the cluster",
        "osd setcrushmap" => "it replaces the CRUSH map, which moves data across the cluster",
        "osd getcrushmap" => "it writes the binary CRUSH map (read the tree with ceph osd tree instead)",
        "osd setmaxosd" => "it changes the OSD map's size",
        "osd require-osd-release" => "it raises the minimum OSD release, which cannot be undone",
        "osd set-full-ratio" => "it changes the ratio at which the cluster stops writes",
        "osd set-nearfull-ratio" => "it changes the cluster's capacity warning threshold",
        "osd set-backfillfull-ratio" => "it changes the ratio at which the cluster stops backfill",
        "osd set-group" => "it sets flags on groups of OSDs (use one OSD at a time)",
        "osd unset-group" => "it clears flags on groups of OSDs (use one OSD at a time)",
        "osd blocklist" | "osd blacklist" => "it cuts clients off from the cluster",
        "osd erasure-code-profile" => "it changes erasure-code profiles",
        "osd tier" => "it changes cache tiering, which moves data between pools",
        "osd primary-affinity" => "it changes which OSDs serve reads",
        "osd primary-temp" | "osd pg-temp" | "osd pg-upmap" | "osd pg-upmap-items" | "osd pg-upmap-primary" => "it overrides PG placement",
        "osd rm-pg-upmap" | "osd rm-pg-upmap-items" | "osd rm-pg-upmap-primary" => "it changes PG placement overrides",
        "osd reweight-by-utilization" | "osd reweight-by-pg" => "it reweights many OSDs at once (reweight one with ceph osd reweight ID WEIGHT)",
        "osd test-reweight-by-utilization" | "osd test-reweight-by-pg" => "it is not a command OneUptime AI needs (read usage with ceph osd df)",
        "osd scrub" => "it scrubs every PG on an OSD at once (scrub one PG with ceph pg scrub PGID)",
        "osd deep-scrub" => "it deep-scrubs every PG on an OSD at once (deep-scrub one PG with ceph pg deep-scrub PGID)",
        "osd repair" => "it repairs every PG on an OSD at once (repair one PG with ceph pg repair PGID)",
        "osd pool create" => "it creates a pool",
        "osd pool delete" | "osd pool rm" => "it deletes a pool and every object in it",
        "osd pool rename" => "it renames a pool, which breaks every client that uses it",
        "osd pool mksnap" => "it creates pool snapshots",
        "osd pool rmsnap" => "it deletes pool snapshots",
        "osd pool set-quota" => "it changes a pool's quota, which can stop its writes",
        "osd pool application" => "it changes which applications a pool is tagged for",
        "osd pool autoscale-status" => "it is not among the pool reads OneUptime AI may run (read pool settings with ceph osd pool ls detail)",
        "osd pool" => "only osd pool ls, stats and get read pools, and osd pool set POOL size|min_size N changes one (with a human)",
        "fs" => "only ceph fs status and ceph fs ls may run; the other fs commands create, remove, fail or reconfigure a file system",
        "mds" => "only ceph mds stat may run; the other mds commands change MDS daemons' state",
        "mon" => "only ceph mon stat and ceph mon dump may run; the other mon commands change monitor membership or settings",
        "mgr module" => "only ceph mgr module ls may run; enabling or disabling a manager module changes what the cluster runs",
        "mgr" => "only ceph mgr stat, mgr services, mgr module ls and mgr fail [NAME] may run",
        "orch" => "only orch ps, ls, host ls, device ls, daemon restart|stop|start TYPE.ID and restart SERVICE may run; apply, rm, host, daemon rm, upgrade and the rest change what cephadm deploys",
        "orch daemon" => "only ceph orch daemon restart|stop|start TYPE.ID may change a daemon (daemon rm and redeploy never run)",
        "pg" => "only pg stat, dump_stuck, ls-by-osd, ls-by-pool, ls-by-primary, PGID query, PGID list_unfound, scrub, deep-scrub and repair may run; the rest force PG creation, recovery or peering",
        "crash" => "only crash ls, ls-new, stat, info, archive and archive-all may run; crash rm and prune delete reports for good",
        "log" => "only ceph log last may run; ceph log TEXT writes a message into the cluster log",
        "balancer" => "only ceph balancer status, on and off may run; the other balancer commands change how it moves data",
        "health mute" => "it mutes a health check, which hides a problem",
        "health unmute" => "it unmutes health checks (only ceph health [detail] may run)",
        "dashboard" => "it manages the dashboard's users and credentials",
        "restful" => "it manages REST API keys",
        "rgw" => "it manages object gateway realms, zones and users",
        "nfs" => "it manages NFS exports and clusters",
        "smb" => "it manages SMB shares and clusters",
        "telemetry" => "it changes what the cluster reports outside itself",
        "device" => "it manages device health monitoring and lights",
        "cephadm" => "it manages cephadm's SSH keys and hosts",
        "quorum" => "it changes the monitor quorum",
        "sync" => "it forces monitor store syncs",
        "heap" => "it changes a daemon's memory allocator",
        "osd" => "the OSD commands that may run are osd tree, df, perf, stat, dump, blocked-by, find, metadata, ok-to-stop, safe-to-destroy (reads) and osd in, out, down, set, unset, reweight (changes)",
        _ => return None,
    })
}

const SUPPORTED_COMMANDS_SUMMARY: &str = "Reads: status (or -s), health [detail], df [detail], versions, progress, quorum_status, log last, osd tree|df|perf|stat|dump|blocked-by|find|metadata|ok-to-stop|safe-to-destroy, osd pool ls|stats|get, pg stat|dump_stuck|ls-by-osd|ls-by-pool|ls-by-primary, pg PGID query|list_unfound, mon stat|dump, mgr stat|services|module ls, fs status|ls, mds stat, balancer status, crash ls|ls-new|stat|info, orch ps|ls|host ls|device ls. Changes: osd in|out|down ID, osd set|unset FLAG, osd reweight ID W, pg scrub|deep-scrub|repair PGID, crash archive ID, crash archive-all, orch daemon restart|stop|start TYPE.ID, orch restart SERVICE, mgr fail [NAME], balancer on|off, osd pool set POOL size|min_size N";

/// The family reason for these words, from their longest leading words down to (not including)
/// `shortest` words (`findFamilyRefusal`).
fn find_family_refusal(words: &[String], shortest: usize) -> Option<String> {
    let shown = format!("ceph {}", render_resource_display_command(words));
    let mut length = words.len().min(3);
    while length > shortest {
        let key = words.get(..length).unwrap_or_default().join(" ");
        if let Some(reason) = denied_family_reason(&key) {
            return Some(format!("\"{shown}\" is not allowed: {reason}"));
        }
        length -= 1;
    }
    None
}

fn describe_unknown_command(words: &[String]) -> String {
    find_family_refusal(words, 0).unwrap_or_else(|| {
        format!(
            "\"ceph {}\" is not a command OneUptime AI may run on a Ceph cluster. {SUPPORTED_COMMANDS_SUMMARY}",
            render_resource_display_command(words)
        )
    })
}

/// `ceph pg PGID CMD`: the two PG commands that change nothing (`evaluatePgTargeted`).
fn evaluate_pg_targeted(words: &[String]) -> Reading {
    let pgid = words.get(1).map_or("", String::as_str);
    if !is_pgid(pgid) {
        return Err(describe_bad_pgid(Some(pgid)));
    }
    let command = words.get(2).map(String::as_str);
    let Some(reason) = command.and_then(pg_targeted_command) else {
        return Err(format!("ceph pg {pgid} takes only query or list_unfound (mark_unfound_lost and every other PG command never run)"));
    };
    if words.len() > 3 {
        return Err(format!(
            "ceph pg {pgid} {} takes no more arguments",
            command.unwrap_or_default()
        ));
    }
    Ok(read(reason))
}

/// The rule whose words start these words, longest first (`findRule`).
fn find_rule(words: &[String]) -> Option<&'static CommandRule> {
    COMMAND_RULES
        .iter()
        .filter(|rule| {
            rule.words.len() <= words.len()
                && rule
                    .words
                    .iter()
                    .zip(words)
                    .all(|(expected, word)| expected == word)
        })
        .fold(
            None,
            |best: Option<&'static CommandRule>, candidate| match best {
                Some(best) if best.words.len() >= candidate.words.len() => Some(best),
                _ => Some(candidate),
            },
        )
}

fn command_result(
    argv: &[String],
    verb: String,
    verdict: CephVerdict,
) -> ResourceCommandPolicyResult {
    ResourceCommandPolicyResult {
        tier: verdict.tier,
        reason: verdict.reason,
        program: CEPH_PROGRAM.to_string(),
        args: argv.get(1..).unwrap_or_default().to_vec(),
        verb,
        display_command: render_resource_display_command(argv),
        targets: verdict.targets,
        requires_human: verdict.requires_human,
    }
}

fn evaluate_ceph_argv(argv: &[String]) -> ResourceCommandPolicyResult {
    if argv.is_empty() {
        return denied_result(argv, "the command is not a list of words");
    }
    if argv.first().map(String::as_str) != Some(CEPH_PROGRAM) {
        return denied_result(
            argv,
            format!(
                "the ceph command policy only reads commands that start with \"{CEPH_PROGRAM}\""
            ),
        );
    }
    let args = argv.get(1..).unwrap_or_default();
    if args.is_empty() {
        return denied_result(argv, "the command names no ceph command (ceph on its own opens an interactive shell); run one command, such as ceph status");
    }
    if args.iter().any(|word| js_trim(word).is_empty()) {
        return denied_result(argv, "a word of the command is empty");
    }
    let line = match read_command_line(args) {
        Ok(line) => line,
        Err(problem) => return denied_result(argv, problem),
    };
    if line.status {
        if !line.words.is_empty() {
            return denied_result(
                argv,
                "-s is ceph status and must stand alone: run the other command separately",
            );
        }
        return command_result(
            argv,
            "status".to_string(),
            read("reads the cluster's status: health, monitors, OSDs, PGs and usage"),
        );
    }
    let words = line.words;
    if words.is_empty() {
        return denied_result(argv, "the command names no ceph command, only an output format; add one, such as ceph status --format json");
    }
    let is_orch_ps = words.first().map(String::as_str) == Some("orch")
        && words.get(1).map(String::as_str) == Some("ps");
    for (index, word) in words.iter().enumerate() {
        if !word.starts_with('-') {
            continue;
        }
        if is_orch_ps && index >= 2 && orch_ps_option(word).is_some() {
            continue;
        }
        let name = word.split('=').next().unwrap_or_default();
        if is_orch_ps && name != word {
            if let Some(argument) = orch_ps_option(name) {
                return denied_result(
                    argv,
                    if argument == "refresh" {
                        format!("\"{word}\" is not accepted: --refresh takes no value, so write it on its own")
                    } else {
                        format!("\"{word}\" is not accepted: write orch ps's named arguments as two words ({name} VALUE)")
                    },
                );
            }
        }
        return denied_result(argv, describe_option_refusal(word));
    }
    if words.first().map(String::as_str) == Some("pg")
        && words
            .get(1)
            .is_some_and(|second| second.bytes().next().is_some_and(|b| b.is_ascii_digit()))
    {
        return match evaluate_pg_targeted(&words) {
            Err(problem) => denied_result(argv, problem),
            Ok(verdict) => command_result(
                argv,
                format!("pg {}", words.get(2).map_or("", String::as_str)),
                verdict,
            ),
        };
    }
    let Some(found) = find_rule(&words) else {
        return denied_result(argv, describe_unknown_command(&words));
    };
    let verb = found.words.join(" ");
    match found
        .reader
        .read(words.get(found.words.len()..).unwrap_or_default())
    {
        Ok(verdict) => command_result(argv, verb, verdict),
        Err(problem) => {
            // `health mute X` is its own (refused) command, not bad health arguments.
            let reason = find_family_refusal(&words, found.words.len()).unwrap_or_else(|| {
                format!(
                    "ceph {verb} is refused: {problem}. Usage: ceph {verb}{}",
                    if found.usage.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", found.usage)
                    }
                )
            });
            denied_result(argv, reason)
        }
    }
}

/// The ceph policy (`CephCommandPolicy`).
#[derive(Debug, Clone, Copy)]
pub struct CephCommandPolicy;

/// The one ceph policy Ceph clusters are routed to.
pub static CEPH_COMMAND_POLICY: CephCommandPolicy = CephCommandPolicy;

impl ResourceToolPolicy for CephCommandPolicy {
    fn name(&self) -> &'static str {
        "ceph"
    }

    fn programs(&self) -> &'static [&'static str] {
        &[CEPH_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        [
            "- Cluster: `ceph status` (or `ceph -s`), `ceph health [detail]`, `ceph df [detail]`, `ceph versions`, `ceph version`, `ceph progress`, `ceph quorum_status`, `ceph log last [N<=1000] [debug|info|sec|warn|error] [*|cluster|audit|cephadm]`",
            "- OSDs (ID = 3 or osd.3): `ceph osd tree [up|down|in|out|destroyed]`, `ceph osd df [tree]`, `ceph osd perf`, `ceph osd stat`, `ceph osd dump`, `ceph osd blocked-by`, `ceph osd find ID`, `ceph osd metadata [ID]`, `ceph osd ok-to-stop ID...`, `ceph osd safe-to-destroy ID...`",
            "- Pools: `ceph osd pool ls [detail]`, `ceph osd pool stats [POOL]`, `ceph osd pool get POOL VAR|all`",
            "- PGs (PGID = 1.2f): `ceph pg stat`, `ceph pg dump_stuck [inactive|unclean|stale|undersized|degraded]... [SECONDS]`, `ceph pg PGID query`, `ceph pg PGID list_unfound`, `ceph pg ls-by-osd ID`, `ceph pg ls-by-pool POOL`, `ceph pg ls-by-primary ID`",
            "- Daemons: `ceph mon stat`, `ceph mon dump`, `ceph mgr stat`, `ceph mgr services`, `ceph mgr module ls`, `ceph fs status [FS]`, `ceph fs ls`, `ceph mds stat`, `ceph balancer status`",
            "- Crashes: `ceph crash ls`, `ceph crash ls-new`, `ceph crash stat`, `ceph crash info CRASH_ID`",
            "- cephadm: `ceph orch ps [--daemon_type TYPE] [--service_name NAME] [--refresh]`, `ceph orch ls`, `ceph orch host ls`, `ceph orch device ls`",
            "- Add `--format json` (or `-f json`, `json-pretty`, `plain`) for structured output; no other option is accepted (never -c, --keyring, --id, --admin-daemon, -i, -o or -w), and `auth`, `config-key`, `config`, `tell` and `daemon` never run",
        ]
        .join("\n")
    }

    fn write_command_guide(&self) -> String {
        [
            "- SafeWrite (runs unattended in Automatic mode): `ceph osd in ID`, `ceph osd unset noout|norebalance|nobackfill|norecover|noscrub|nodeep-scrub|pause`, `ceph crash archive CRASH_ID`, `ceph orch daemon restart TYPE.ID`, `ceph pg scrub PGID`, `ceph pg deep-scrub PGID`",
            "- RiskyWrite (needs approval unless allowlisted or approvals are bypassed): `ceph osd out ID`, `ceph osd down ID`, `ceph osd set noout|norebalance|nobackfill|norecover|noscrub|nodeep-scrub`, `ceph osd reweight ID 0..1`, `ceph pg repair PGID`, `ceph mgr fail [NAME]`, `ceph orch daemon stop|start TYPE.ID`, `ceph orch restart SERVICE`, `ceph crash archive-all`, `ceph balancer on|off`",
            "- Always asks a human: `ceph osd set pause` (stops all client I/O) and `ceph osd pool set POOL size|min_size N`",
            "- One OSD, PG, daemon, service or crash report per command (ID = 3 or osd.3, PGID = 1.2f, TYPE.ID as `ceph orch ps` lists it); rollbacks: osd out/in, osd set/unset, balancer on/off, orch daemon stop/start",
            "- Never runs: osd purge|destroy|rm|lost|new|crush, pool create|delete|rename or any other pool setting, `auth`, `config-key`, `config`, `tell`, `daemon`, `injectargs`, fs changes, mon changes, `mgr module enable|disable`, `orch apply|rm|host|upgrade`, `crash rm|prune`",
        ]
        .join("\n")
    }

    fn allowlist_stand_ins(&self) -> &'static [&'static str] {
        &[
            "osd.1",
            "osd.2",
            "mgr.a",
            "mgr.b",
            "1.1f",
            "1.2a",
            "noout",
            "norebalance",
            "0.5",
            "0.8",
        ]
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_ceph_argv(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS};

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn ceph_policy_bounds_and_rule_builder() {
        assert_eq!(evaluate_ceph_argv(&[]).tier, ResourceCommandTier::Denied);
        assert_eq!(
            evaluate_ceph_argv(&s(&["rados", "ls"])).tier,
            ResourceCommandTier::Denied
        );
        let too_many: Vec<String> = std::iter::once("ceph".to_string())
            .chain((0..=MAX_RESOURCE_COMMAND_TOKENS).map(|_| "status".to_string()))
            .collect();
        assert_eq!(
            evaluate_ceph_argv(&too_many).tier,
            ResourceCommandTier::Denied
        );
        let too_long = vec!["ceph".to_string(), "a".repeat(MAX_COMMAND_LENGTH_CHARS + 1)];
        assert_eq!(
            evaluate_ceph_argv(&too_long).tier,
            ResourceCommandTier::Denied
        );
        let r = rule(&["status"], "", Reader::NoArguments("reads cluster status"));
        assert_eq!(r.words, &["status"]);

        // OSD flags, crash IDs, missing fs arg, and denied command families.
        for flag in ["nobackfill", "norecover", "noscrub", "nodeep-scrub"] {
            let res = evaluate_ceph_argv(&s(&["ceph", "osd", "set", flag]));
            assert_eq!(res.tier, ResourceCommandTier::RiskyWrite, "{flag}");
        }
        assert_eq!(
            evaluate_ceph_argv(&s(&["ceph", "status", "--watch"])).tier,
            ResourceCommandTier::Denied
        );
        assert_eq!(
            evaluate_ceph_argv(&s(&["ceph", "fs", "status", "extra1", "extra2"])).tier,
            ResourceCommandTier::Denied
        );
        for denied_cmd in [
            &["ceph", "osd", "unset-group", "noout"][..],
            &["ceph", "osd", "test-reweight-by-utilization"][..],
            &["ceph", "osd", "pool", "rmsnap", "p", "s"][..],
            &["ceph", "smb", "ls"][..],
            &["ceph", "status", "unexpected"][..],
        ] {
            assert_eq!(
                evaluate_ceph_argv(&s(denied_cmd)).tier,
                ResourceCommandTier::Denied
            );
        }
        let crash_id = "2026-01-02T03:04:05.123456Z_01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(
            evaluate_ceph_argv(&s(&["ceph", "crash", "info", crash_id])).tier,
            ResourceCommandTier::Read
        );
        assert_eq!(
            evaluate_ceph_argv(&s(&["ceph", "crash", "archive", crash_id])).tier,
            ResourceCommandTier::SafeWrite
        );
    }
}
