//! CI/CD, telemetry, operator, and shell-completion helpers matching
//! `packages/CLI/Commands/{Deploy,Dbt,Dsym,DataCheck,CloudCost,Operator}Commands.ts` (`#13728`).

use crate::error::CliError;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum dSYM batch payload size (32 MiB).
pub const MAX_DSYM_UPLOAD_BYTES: usize = 32 * 1024 * 1024;
/// Maximum dSYM files per batch upload.
pub const MAX_DSYM_FILES_PER_UPLOAD: usize = 100;
/// Maximum attempts for 429/503 retries on dSYM upload.
pub const DSYM_UPLOAD_MAX_ATTEMPTS: usize = 5;

/// Normalizes log severity aliases (OTLP, syslog, Go/Rust/JS loggers) into OneUptime
/// canonical severity strings matching `normalizeLogSeverity`.
pub fn normalize_log_severity(raw: &str) -> Result<&'static str, CliError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "trace" | "trc" | "verbose" | "finest" | "finer" => Ok("Trace"),
        "debug" | "dbg" | "fine" => Ok("Debug"),
        "info" | "information" | "inf" | "notice" => Ok("Information"),
        "warn" | "warning" | "wrn" => Ok("Warning"),
        "error" | "err" | "severe" => Ok("Error"),
        "fatal" | "crit" | "critical" | "panic" | "emerg" | "emergency" | "alert" => Ok("Fatal"),
        "unspecified" | "unknown" => Ok("Unspecified"),
        other => Err(CliError::new(format!(
            "Invalid log severity \"{other}\". Valid values: Trace, Debug, Information, Warning, Error, Fatal, Unspecified."
        ))),
    }
}

/// Parses `--since` duration (`10s`, `15m`, `1h`, `7d`) or ISO-8601 timestamp into UTC `DateTime`.
pub fn parse_since(raw: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>, CliError> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    since_duration_ago(trimmed, now).ok_or_else(|| {
        CliError::new(format!(
            "Invalid --since value \"{raw}\". Use a duration like 15m, 1h, 7d or an ISO-8601 date."
        ))
    })
}

/// `now` minus a `<count><s|m|h|d>` duration; `None` when `text` is not one, or when the
/// duration or the time it points at is out of range (so `100000000d` is refused, not a panic).
fn since_duration_ago(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let unit = text.chars().last()?;
    let count: i64 = text[..text.len() - unit.len_utf8()]
        .parse()
        .ok()
        .filter(|n| *n >= 0)?;
    let delta = match unit {
        's' => TimeDelta::try_seconds(count),
        'm' => TimeDelta::try_minutes(count),
        'h' => TimeDelta::try_hours(count),
        'd' => TimeDelta::try_days(count),
        _ => None,
    }?;
    now.checked_sub_signed(delta)
}

/// Bounded 5000-entry FIFO deduplicator used by `oneuptime logs --follow`.
#[derive(Debug, Clone)]
pub struct LogFollowDeduper {
    capacity: usize,
    order: VecDeque<String>,
    seen: std::collections::HashSet<String>,
}

impl LogFollowDeduper {
    /// Creates a new deduper with bounded capacity (default `5000`).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::with_capacity(capacity.min(5000)),
            seen: std::collections::HashSet::new(),
        }
    }

    /// Inserts a log key (`<timeUnixNano|time>|<body>`). Returns `true` if newly seen.
    pub fn insert(&mut self, key: String) -> bool {
        if self.seen.contains(&key) {
            return false;
        }
        // At capacity, the oldest key makes room for this one.
        let excess = (self.order.len() + 1).saturating_sub(self.capacity);
        for oldest in self.order.drain(..excess) {
            self.seen.remove(&oldest);
        }
        self.seen.insert(key.clone());
        self.order.push_back(key);
        true
    }
}

/// Parses an HTTP `Retry-After` header (delta-seconds or RFC 2822 HTTP-date), clamped `[min_s, max_s]`.
pub fn parse_retry_after_seconds(
    raw: Option<&str>,
    now: DateTime<Utc>,
    default_secs: u64,
    min_secs: u64,
    max_secs: u64,
) -> u64 {
    let Some(header) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_secs.clamp(min_secs, max_secs);
    };
    if let Ok(secs) = header.parse::<u64>() {
        return secs.clamp(min_secs, max_secs);
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(header) {
        let diff = (dt.with_timezone(&Utc) - now).num_seconds().max(0) as u64;
        return diff.clamp(min_secs, max_secs);
    }
    default_secs.clamp(min_secs, max_secs)
}

/// Parses `key=value` attributes for `oneuptime deploy --attribute`.
pub fn parse_key_value_attributes(raw: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut out = BTreeMap::new();
    for entry in raw {
        let Some((k, v)) = entry.split_once('=') else {
            return Err(CliError::new(format!(
                "Invalid --attribute \"{entry}\". Expected key=value."
            )));
        };
        let key = k.trim();
        if key.is_empty() {
            return Err(CliError::new(format!(
                "Invalid --attribute \"{entry}\". Attribute key cannot be empty."
            )));
        }
        out.insert(key.to_string(), v.to_string());
    }
    Ok(out)
}

/// What `trimDbtManifest` keeps of each node and source (`DBT_NODE_KEYS` in `DbtArtifact.ts`).
const DBT_NODE_KEYS: &[&str] = &[
    "unique_id",
    "resource_type",
    "name",
    "database",
    "schema",
    "alias",
    "identifier",
    "source_name",
    "package_name",
    "original_file_path",
    "description",
    "tags",
    "meta",
    "config",
    "depends_on",
    "test_metadata",
    "attached_node",
    "column_name",
    "compiled_code",
];
/// What is kept of a node's `config`.
const DBT_CONFIG_KEYS: &[&str] = &["materialized", "severity", "enabled", "tags", "meta"];
/// What is kept of a test's `test_metadata.kwargs`.
const DBT_TEST_ARGUMENT_KEYS: &[&str] = &["column_name", "values", "field", "to"];
/// What is kept of each entry of `run_results.json`'s `results` (`DBT_RESULT_KEYS`).
const DBT_RESULT_KEYS: &[&str] = &[
    "unique_id",
    "status",
    "execution_time",
    "timing",
    "message",
    "failures",
];
/// The longest compiled SQL of a test kept.
const MAX_DBT_COMPILED_CODE_LENGTH: usize = 4000;
/// The longest message of a run result kept.
const MAX_DBT_MESSAGE_LENGTH: usize = 2000;

/// The `keys` that `value` has, as an object (empty when `value` is not an object), like `pick`.
fn pick(value: Option<&Value>, keys: &[&str]) -> Map<String, Value> {
    let object = value.and_then(Value::as_object);
    keys.iter()
        .filter_map(|key| Some(((*key).to_string(), object?.get(*key)?.clone())))
        .collect()
}

/// A string cut to its first `max` characters; any other value as it is (`trimText`).
fn trim_text(value: &Value, max: usize) -> Value {
    match value.as_str() {
        Some(text) => Value::String(text.chars().take(max).collect()),
        None => value.clone(),
    }
}

/// What Data Observability reads of a manifest node or source (`trimNode`).
fn trim_dbt_node(node: &Value) -> Value {
    let mut trimmed = pick(Some(node), DBT_NODE_KEYS);
    if let Some(config) = trimmed.get_mut("config") {
        *config = Value::Object(pick(Some(config), DBT_CONFIG_KEYS));
    }
    if let Some(depends_on) = trimmed.get_mut("depends_on") {
        *depends_on = Value::Object(pick(Some(depends_on), &["nodes"]));
    }
    if let Some(test) = trimmed.get_mut("test_metadata").filter(|t| t.is_object()) {
        let mut kept = pick(Some(test), &["name", "namespace"]);
        kept.insert(
            "kwargs".to_string(),
            Value::Object(pick(test.get("kwargs"), DBT_TEST_ARGUMENT_KEYS)),
        );
        *test = Value::Object(kept);
    }
    // A test's SQL shows what it reads; a model's is most of a manifest, and unread.
    if trimmed.get("resource_type").and_then(Value::as_str) == Some("test") {
        if let Some(code) = trimmed.get_mut("compiled_code") {
            *code = trim_text(code, MAX_DBT_COMPILED_CODE_LENGTH);
        }
    } else {
        trimmed.remove("compiled_code");
    }
    Value::Object(trimmed)
}

/// Trims a dbt `manifest.json` to what Data Observability reads, as `trimDbtManifest` does: the
/// model, seed, snapshot and test nodes and the sources, each cut to [`DBT_NODE_KEYS`], and the
/// identifying metadata (so `metadata.env` and every node's SQL but a test's stay local).
pub fn trim_dbt_manifest(manifest: &Value) -> Value {
    let nodes: Map<String, Value> = manifest
        .get("nodes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, node)| {
            matches!(
                node.get("resource_type").and_then(Value::as_str),
                Some("model" | "seed" | "snapshot" | "test")
            )
        })
        .map(|(id, node)| (id.clone(), trim_dbt_node(node)))
        .collect();
    let sources: Map<String, Value> = manifest
        .get("sources")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(id, source)| (id.clone(), trim_dbt_node(source)))
        .collect();
    let metadata = pick(
        manifest.get("metadata"),
        &[
            "project_name",
            "adapter_type",
            "dbt_version",
            "generated_at",
            "invocation_id",
        ],
    );
    json!({ "metadata": metadata, "nodes": nodes, "sources": sources })
}

/// Trims a dbt `run_results.json` to what Data Observability reads, as `trimDbtRunResults` does:
/// each result cut to [`DBT_RESULT_KEYS`] (messages capped at 2000 characters), the identifying
/// metadata, the elapsed time and which command ran (so the invocation's `--vars` stay local).
pub fn trim_dbt_run_results(run_results: &Value) -> Value {
    let results: Vec<Value> = run_results
        .get("results")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|result| {
            let mut trimmed = pick(Some(result), DBT_RESULT_KEYS);
            if let Some(message) = trimmed.get_mut("message") {
                *message = trim_text(message, MAX_DBT_MESSAGE_LENGTH);
            }
            Value::Object(trimmed)
        })
        .collect();
    let mut out = Map::new();
    out.insert(
        "metadata".to_string(),
        Value::Object(pick(
            run_results.get("metadata"),
            &["generated_at", "invocation_id", "dbt_version"],
        )),
    );
    if let Some(elapsed) = run_results.get("elapsed_time") {
        out.insert("elapsed_time".to_string(), elapsed.clone());
    }
    out.insert(
        "args".to_string(),
        Value::Object(pick(run_results.get("args"), &["which"])),
    );
    out.insert("results".to_string(), Value::Array(results));
    Value::Object(out)
}

/// Encodes Apple symbol entries into the `oneuptime-apple-symbols 1` compact delta wire format.
pub fn encode_apple_symbols(text_end_offset: u64, symbols: &[(u64, &str)]) -> String {
    let mut out = String::new();
    out.push_str("oneuptime-apple-symbols 1\n");
    out.push_str(&format!("{text_end_offset:x}\n"));
    let mut prev = 0u64;
    for (addr, name) in symbols.iter().take(2_000_000) {
        let delta = addr.saturating_sub(prev);
        prev = *addr;
        let capped: String = name.chars().take(4096).collect();
        out.push_str(&format!("{delta:x} {capped}\n"));
    }
    out
}

/// How far below a given folder dSYM discovery looks, and how many files and folders it goes
/// through before refusing (`DSYM_WALK_LIMITS` in `DsymFiles.ts`).
#[derive(Debug, Clone, Copy)]
struct DsymWalkLimits {
    max_depth: usize,
    max_entries: usize,
}

const DSYM_WALK_LIMITS: DsymWalkLimits = DsymWalkLimits {
    max_depth: 12,
    max_entries: 100_000,
};

/// Finds the DWARF files to upload. A file given is taken as it is; a folder (a folder of dSYMs,
/// an Xcode archive or a `.dSYM` bundle) is searched like `findDwarfFiles` in `DsymFiles.ts`:
/// only files directly in `<name>.dSYM/Contents/Resources/DWARF/` count (not hidden, not under
/// `__MACOSX`), in name order; links to folders are not followed and folders below the one given
/// that cannot be read are passed over.
pub fn discover_dsym_binaries(paths: &[String]) -> Result<Vec<PathBuf>, CliError> {
    discover_dsym_binaries_within(paths, DSYM_WALK_LIMITS)
}

fn discover_dsym_binaries_within(
    paths: &[String],
    limits: DsymWalkLimits,
) -> Result<Vec<PathBuf>, CliError> {
    let mut out = Vec::new();
    for p in paths {
        let root = fs::canonicalize(p)
            .map_err(|_| CliError::new(format!("Path does not exist: \"{p}\".")))?;
        if root.is_file() {
            out.push(PathBuf::from(p));
            continue;
        }
        let entries = fs::read_dir(&root).map_err(|e| {
            CliError::new(format!("Failed reading directory {}: {e}", root.display()))
        })?;
        let mut walk = DsymWalk {
            given: p,
            limits,
            seen: 0,
            found: &mut out,
        };
        walk.folder(entries, 0)?;
    }
    Ok(out)
}

/// One search of a folder given to `dsym upload`.
struct DsymWalk<'a> {
    given: &'a str,
    limits: DsymWalkLimits,
    seen: usize,
    found: &'a mut Vec<PathBuf>,
}

impl DsymWalk<'_> {
    /// Goes through a folder `depth` levels below the one given, in name order.
    fn folder(&mut self, entries: fs::ReadDir, depth: usize) -> Result<(), CliError> {
        let mut entries: Vec<fs::DirEntry> = entries.flatten().collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            self.seen += 1;
            if self.seen > self.limits.max_entries {
                return Err(CliError::new(format!(
                    "{} holds more than {} files and folders: point at a folder of dSYMs, an Xcode archive or a zip of dSYMs instead.",
                    self.given, self.limits.max_entries
                )));
            }
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                // Folders too deep, or that cannot be read, are passed over.
                let readable = (depth < self.limits.max_depth)
                    .then(|| fs::read_dir(&path).ok())
                    .flatten();
                if let Some(sub) = readable {
                    self.folder(sub, depth + 1)?;
                }
            } else if is_dwarf_path(&path) && path.is_file() {
                self.found.push(path);
            }
        }
        Ok(())
    }
}

/// Whether `path` is a bundle's DWARF file: directly in `<name>.dSYM/Contents/Resources/DWARF/`,
/// not hidden (the `._` files and `.DS_Store` macOS leaves) and not under a zip's `__MACOSX`.
fn is_dwarf_path(path: &Path) -> bool {
    let parts: Vec<_> = path.iter().map(|p| p.to_string_lossy()).collect();
    matches!(
        parts.as_slice(),
        [.., bundle, contents, resources, dwarf, file]
            if bundle.len() > ".dSYM".len()
                && bundle.ends_with(".dSYM")
                && contents == "Contents"
                && resources == "Resources"
                && dwarf == "DWARF"
                && !file.starts_with('.')
    ) && !parts.iter().any(|p| p == "__MACOSX")
}

/// Evaluates the server health verdict from `GET /api/admin/health/doctor?live=true`.
pub fn evaluate_server_health_verdict(payload: &Value) -> (&'static str, String) {
    let Some(obj) = payload.as_object() else {
        return (
            "warn",
            "Server health response could not be parsed.".to_string(),
        );
    };
    let findings = obj
        .get("findings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let unchecked = obj
        .get("unchecked")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let fix_count = findings
        .iter()
        .filter(|f| f.get("severity").and_then(Value::as_str) == Some("fix"))
        .count();
    let warn_count = findings
        .iter()
        .filter(|f| f.get("severity").and_then(Value::as_str) == Some("warn"))
        .count();

    if fix_count > 0 {
        return (
            "fail",
            format!("{fix_count} critical finding(s) require action."),
        );
    }
    if warn_count > 0 || !unchecked.is_empty() {
        return (
            "warn",
            format!(
                "{warn_count} warning(s), {} unchecked check(s).",
                unchecked.len()
            ),
        );
    }
    ("pass", "Server health checks passed.".to_string())
}

/// Generates dynamic shell completion script for `bash`, `zsh`, `fish`, or `powershell`.
pub fn generate_completion_script(
    shell: &str,
    command_names: &[String],
    context_names: &[String],
) -> Result<(String, String), CliError> {
    let normalized = shell.trim().to_ascii_lowercase();
    let cmds = command_names.join(" ");
    let ctxs = context_names.join(" ");
    let script = match normalized.as_str() {
        "bash" => format!(
            "# bash completion for oneuptime\n_oneuptime_completions() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n  local prev=\"${{COMP_WORDS[COMP_CWORD-1]}}\"\n  if [[ \"$prev\" == \"--context\" ]]; then\n    COMPREPLY=( $(compgen -W \"{ctxs}\" -- \"$cur\") )\n    return 0\n  fi\n  if [[ $COMP_CWORD -eq 1 ]]; then\n    COMPREPLY=( $(compgen -W \"{cmds}\" -- \"$cur\") )\n  fi\n}}\ncomplete -F _oneuptime_completions oneuptime\n"
        ),
        "zsh" => format!(
            "#compdef oneuptime\n_oneuptime() {{\n  local -a commands contexts\n  commands=({cmds})\n  contexts=({ctxs})\n  _arguments '1:command:($commands)' '*::arg:->args'\n}}\ncompdef _oneuptime oneuptime\n"
        ),
        "fish" => {
            let mut lines = vec!["# fish completion for oneuptime".to_string()];
            for c in command_names {
                lines.push(format!("complete -c oneuptime -n '__fish_use_subcommand' -a '{c}'"));
            }
            for ctx in context_names {
                lines.push(format!("complete -c oneuptime -l context -xa '{ctx}'"));
            }
            lines.join("\n") + "\n"
        }
        "powershell" => format!(
            "# PowerShell completion for oneuptime\nRegister-ArgumentCompleter -Native -CommandName oneuptime -ScriptBlock {{\n  param($wordToComplete, $commandAst, $cursorPosition)\n  @('{cmds_ps}') | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }}\n}}\n",
            cmds_ps = command_names.join("', '")
        ),
        other => {
            return Err(CliError::new(format!(
                "Unsupported shell \"{other}\". Supported shells: bash, zsh, fish, powershell."
            )));
        }
    };
    Ok((normalized, script))
}

/// Chunks dSYM symbol file JSON values by `MAX_DSYM_FILES_PER_UPLOAD` and `MAX_DSYM_UPLOAD_BYTES`.
pub fn chunk_dsym_batches(files: Vec<Value>) -> Vec<Vec<Value>> {
    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut current_bytes = 0usize;

    for file in files {
        let size = file.to_string().len();
        if !current.is_empty()
            && (current.len() >= MAX_DSYM_FILES_PER_UPLOAD
                || current_bytes + size > MAX_DSYM_UPLOAD_BYTES)
        {
            batches.push(current);
            current = Vec::new();
            current_bytes = 0;
        }
        current_bytes += size;
        current.push(file);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// Builds a deploy / change-event payload matching `DeployCommands.ts`.
#[allow(clippy::too_many_arguments)]
pub fn build_change_event(
    event_type: &str,
    title: Option<&str>,
    service: Option<&str>,
    service_version: Option<&str>,
    previous_version: Option<&str>,
    commit: Option<&str>,
    repository: Option<&str>,
    branch: Option<&str>,
    pull_request: Option<&str>,
    environment: Option<&str>,
    description: Option<&str>,
    time: Option<&str>,
    attributes: &BTreeMap<String, String>,
) -> Result<Value, CliError> {
    let resolved_title = match title.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => t.to_string(),
        None if event_type.eq_ignore_ascii_case("deployment") => match service_version {
            Some(v) if !v.trim().is_empty() => format!("Deploy {}", v.trim()),
            _ => "Deploy".to_string(),
        },
        None => {
            return Err(CliError::new(format!(
                "--title is required when --type is \"{event_type}\"."
            )));
        }
    };

    let mut event = Map::new();
    event.insert("type".to_string(), Value::String(event_type.to_string()));
    event.insert("title".to_string(), Value::String(resolved_title));
    if let Some(t) = time {
        let dt = DateTime::parse_from_rfc3339(t.trim())
            .map_err(|_| CliError::new(format!("Invalid --time ISO-8601 timestamp \"{t}\".")))?;
        event.insert(
            "time".to_string(),
            Value::String(dt.with_timezone(&Utc).to_rfc3339()),
        );
    }
    for (k, v) in [
        ("service", service),
        ("version", service_version),
        ("previousVersion", previous_version),
        ("commit", commit),
        ("repository", repository),
        ("branch", branch),
        ("pullRequest", pull_request),
        ("environment", environment),
        ("description", description),
    ] {
        if let Some(val) = v.map(str::trim).filter(|s| !s.is_empty()) {
            event.insert(k.to_string(), Value::String(val.to_string()));
        }
    }
    if !attributes.is_empty() {
        event.insert("attributes".to_string(), json!(attributes));
    }
    Ok(Value::Object(event))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn noon() -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339("2026-12-11T12:00:00Z")?.with_timezone(&Utc))
    }

    fn since_error(raw: &str) -> String {
        format!(
            "Invalid --since value \"{raw}\". Use a duration like 15m, 1h, 7d or an ISO-8601 date."
        )
    }

    #[test]
    fn since_refuses_durations_out_of_range_instead_of_panicking() -> TestResult {
        let now = noon()?;
        // More seconds than a duration holds, and a duration reaching before the earliest date.
        for raw in ["9223372036854776s", "100000000d"] {
            let err = parse_since(raw, now).err().ok_or("out of range")?;
            assert_eq!(err.message, since_error(raw));
        }
        Ok(())
    }

    #[test]
    fn since_refuses_a_count_followed_by_a_multibyte_character() -> TestResult {
        let err = parse_since("10分", noon()?).err().ok_or("not a duration")?;
        assert_eq!(err.message, since_error("10分"));
        Ok(())
    }

    #[test]
    fn since_refuses_unknown_units_negative_counts_and_missing_counts() -> TestResult {
        let now = noon()?;
        for raw in ["10x", "-5m", "m", "", "1.5h"] {
            let err = parse_since(raw, now).err().ok_or("not a duration")?;
            assert_eq!(err.message, since_error(raw));
        }
        Ok(())
    }

    #[test]
    fn deduper_with_zero_capacity_still_remembers_the_last_key() {
        let mut dedup = LogFollowDeduper::new(0);
        assert!(dedup.insert("a".into()));
        assert!(!dedup.insert("a".into()));
        assert!(dedup.insert("b".into()));
        assert!(dedup.insert("a".into()));
    }

    #[test]
    fn dbt_manifest_keeps_only_what_data_observability_reads() {
        let manifest = json!({
            "metadata": {
                "project_name": "shop",
                "dbt_version": "1.8.0",
                "env": {"DBT_ENV_CUSTOM_ENV_TOKEN": "secret"}
            },
            "nodes": {
                "model.shop.orders": {
                    "unique_id": "model.shop.orders",
                    "resource_type": "model",
                    "name": "orders",
                    "raw_code": "select 1",
                    "compiled_code": "select 1",
                    "columns": {"id": {}},
                    "config": {"materialized": "table", "post-hook": ["grant select"]},
                    "depends_on": {"nodes": ["seed.shop.raw"], "macros": ["macro.shop.m"]}
                },
                "test.shop.not_null": {
                    "resource_type": "test",
                    "raw_code": "{{ test_not_null() }}",
                    "test_metadata": {
                        "name": "not_null",
                        "namespace": null,
                        "kwargs": {"column_name": "id", "model": "{{ ref('orders') }}"}
                    }
                },
                "macro.shop.m": {"resource_type": "macro"},
                "odd": "not an object"
            },
            "sources": {
                "source.shop.raw": {"resource_type": "source", "name": "raw", "loader": "fivetran"}
            }
        });
        assert_eq!(
            trim_dbt_manifest(&manifest),
            json!({
                "metadata": {"project_name": "shop", "dbt_version": "1.8.0"},
                "nodes": {
                    "model.shop.orders": {
                        "unique_id": "model.shop.orders",
                        "resource_type": "model",
                        "name": "orders",
                        "config": {"materialized": "table"},
                        "depends_on": {"nodes": ["seed.shop.raw"]}
                    },
                    "test.shop.not_null": {
                        "resource_type": "test",
                        "test_metadata": {
                            "name": "not_null",
                            "namespace": null,
                            "kwargs": {"column_name": "id"}
                        }
                    }
                },
                "sources": {"source.shop.raw": {"resource_type": "source", "name": "raw"}}
            })
        );
    }

    #[test]
    fn dbt_manifest_that_is_not_an_object_trims_to_empty_parts() {
        assert_eq!(
            trim_dbt_manifest(&json!("not a manifest")),
            json!({"metadata": {}, "nodes": {}, "sources": {}})
        );
    }

    #[test]
    fn dbt_run_results_keep_only_status_timing_and_the_command() {
        let run_results = json!({
            "metadata": {
                "dbt_version": "1.8.0",
                "invocation_id": "inv-1",
                "env": {"DBT_ENV_CUSTOM_ENV_TOKEN": "secret"}
            },
            "elapsed_time": 3.5,
            "args": {"which": "build", "vars": {"warehouse_password": "secret"}},
            "results": [
                {
                    "unique_id": "model.shop.orders",
                    "status": "success",
                    "thread_id": "Thread-1",
                    "adapter_response": {"rows_affected": 3},
                    "message": null
                },
                {"unique_id": "test.shop.not_null", "status": "fail", "failures": 2}
            ]
        });
        assert_eq!(
            trim_dbt_run_results(&run_results),
            json!({
                "metadata": {"dbt_version": "1.8.0", "invocation_id": "inv-1"},
                "elapsed_time": 3.5,
                "args": {"which": "build"},
                "results": [
                    {"unique_id": "model.shop.orders", "status": "success", "message": null},
                    {"unique_id": "test.shop.not_null", "status": "fail", "failures": 2}
                ]
            })
        );
    }

    #[test]
    fn dbt_run_results_without_results_or_elapsed_time() {
        assert_eq!(
            trim_dbt_run_results(&json!({})),
            json!({"metadata": {}, "args": {}, "results": []})
        );
    }

    /// Writes a file at `relative` below `root`, creating its folders.
    fn put(root: &Path, relative: &str) -> std::io::Result<PathBuf> {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().ok_or(std::io::ErrorKind::InvalidInput)?)?;
        fs::write(&path, b"contents")?;
        Ok(path)
    }

    fn discover(path: &Path) -> Result<Vec<PathBuf>, CliError> {
        discover_dsym_binaries(&[path.to_string_lossy().into_owned()])
    }

    #[test]
    fn dsym_discovery_takes_only_the_dwarf_files_of_bundles() -> TestResult {
        let dir = tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        for not_dwarf in [
            "MyApp.xcarchive/Info.plist",
            "MyApp.xcarchive/Products/Applications/MyApp.app/MyApp",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Info.plist",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/._MyApp",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/.DS_Store",
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/nested/MyApp",
            "MyApp.xcarchive/dSYMs/.dSYM/Contents/Resources/DWARF/Nameless",
            "__MACOSX/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
        ] {
            put(&root, not_dwarf)?;
        }
        let widget = put(
            &root,
            "MyApp.xcarchive/dSYMs/Widget.appex.dSYM/Contents/Resources/DWARF/Widget",
        )?;
        let app = put(
            &root,
            "MyApp.xcarchive/dSYMs/MyApp.app.dSYM/Contents/Resources/DWARF/MyApp",
        )?;
        let tool = put(
            &root,
            ".build/debug/Tool.dSYM/Contents/Resources/DWARF/Tool",
        )?;
        assert_eq!(discover(&root)?, vec![tool, app, widget]);
        Ok(())
    }

    #[test]
    fn dsym_discovery_takes_a_bundle_its_dwarf_folder_or_a_file_directly() -> TestResult {
        let dir = tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        let app = put(&root, "App.dSYM/Contents/Resources/DWARF/App")?;
        assert_eq!(discover(&root.join("App.dSYM"))?, vec![app.clone()]);
        assert_eq!(
            discover(&root.join("App.dSYM/Contents/Resources/DWARF"))?,
            vec![app]
        );
        let binary = put(&root, "App.bin")?;
        assert_eq!(discover(&binary)?, vec![binary]);
        Ok(())
    }

    #[test]
    fn dsym_discovery_of_a_missing_path_names_it() -> TestResult {
        let err = discover(Path::new("/nonexistent/dsym/path"))
            .err()
            .ok_or("a missing path must fail")?;
        assert_eq!(
            err.message,
            "Path does not exist: \"/nonexistent/dsym/path\"."
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn dsym_discovery_reports_a_given_path_it_cannot_list() -> TestResult {
        let err = discover(Path::new("/dev/null"))
            .err()
            .ok_or("a device is not a folder")?;
        assert!(
            err.message
                .starts_with("Failed reading directory /dev/null: "),
            "{}",
            err.message
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn dsym_discovery_passes_over_dangling_links_and_does_not_follow_folder_links() -> TestResult {
        use std::os::unix::fs::symlink;
        let dir = tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        let app = put(&root, "App.dSYM/Contents/Resources/DWARF/App")?;
        symlink(root.join("missing"), root.join("broken"))?;
        symlink(root.join("App.dSYM"), root.join("Linked.dSYM"))?;
        let shared = root.join("Shared.dSYM/Contents/Resources/DWARF");
        fs::create_dir_all(&shared)?;
        symlink(&app, shared.join("Shared"))?;
        assert_eq!(discover(&root)?, vec![app, shared.join("Shared")]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn dsym_discovery_passes_over_folders_it_cannot_read() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        let app = put(&root, "App.dSYM/Contents/Resources/DWARF/App")?;
        let locked = root.join("locked");
        fs::create_dir(&locked)?;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
        let found = discover(&root);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755))?;
        assert_eq!(found?, vec![app]);
        Ok(())
    }

    #[test]
    fn dsym_discovery_does_not_look_below_the_depth_limit() -> TestResult {
        let dir = tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        let app = put(&root, "App.dSYM/Contents/Resources/DWARF/App")?;
        let given = [root.to_string_lossy().into_owned()];
        // The DWARF folder is four levels below the folder given.
        let shallow = DsymWalkLimits {
            max_depth: 3,
            max_entries: 100,
        };
        assert_eq!(
            discover_dsym_binaries_within(&given, shallow)?,
            Vec::<PathBuf>::new()
        );
        let deep_enough = DsymWalkLimits {
            max_depth: 4,
            max_entries: 100,
        };
        assert_eq!(
            discover_dsym_binaries_within(&given, deep_enough)?,
            vec![app]
        );
        Ok(())
    }

    #[test]
    fn dsym_discovery_refuses_a_folder_with_too_many_entries() -> TestResult {
        let dir = tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        put(&root, "App.dSYM/Contents/Resources/DWARF/App")?;
        let given = [root.to_string_lossy().into_owned()];
        // App.dSYM, Contents, Resources, DWARF and App: five entries.
        let four = DsymWalkLimits {
            max_depth: 12,
            max_entries: 4,
        };
        let err = discover_dsym_binaries_within(&given, four)
            .err()
            .ok_or("five entries are more than four")?;
        assert_eq!(
            err.message,
            format!(
                "{} holds more than 4 files and folders: point at a folder of dSYMs, an Xcode archive or a zip of dSYMs instead.",
                given[0]
            )
        );
        let five = DsymWalkLimits {
            max_depth: 12,
            max_entries: 5,
        };
        assert_eq!(discover_dsym_binaries_within(&given, five)?.len(), 1);
        Ok(())
    }

    #[test]
    fn dsym_batches_hold_at_most_one_hundred_files() {
        let files: Vec<Value> = (0..101).map(|i| json!({ "id": i })).collect();
        let batches = chunk_dsym_batches(files);
        assert_eq!(
            batches.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![100, 1]
        );
        assert_eq!(
            batches.get(1).and_then(|batch| batch.first()),
            Some(&json!({ "id": 100 }))
        );
    }

    #[test]
    fn dsym_batches_stay_under_the_upload_size_limit() {
        let half = "x".repeat(MAX_DSYM_UPLOAD_BYTES / 2);
        let files = vec![
            json!({ "symbols": half }),
            json!({ "symbols": half }),
            json!({ "symbols": "small" }),
        ];
        let sizes: Vec<usize> = chunk_dsym_batches(files).iter().map(Vec::len).collect();
        assert_eq!(sizes, vec![1, 2]);
    }

    #[test]
    fn dsym_batches_of_nothing_are_empty() {
        assert!(chunk_dsym_batches(Vec::new()).is_empty());
    }

    #[test]
    fn change_event_refuses_a_time_that_is_not_iso_8601() -> TestResult {
        let err = build_change_event(
            "deployment",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some("yesterday"),
            &BTreeMap::new(),
        )
        .err()
        .ok_or("an invalid time must be refused")?;
        assert_eq!(
            err.message,
            "Invalid --time ISO-8601 timestamp \"yesterday\"."
        );
        Ok(())
    }

    #[test]
    fn severity_since_deduper_and_retry_after() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(normalize_log_severity("info")?, "Information");
        assert_eq!(normalize_log_severity("WRN")?, "Warning");
        assert_eq!(normalize_log_severity("crit")?, "Fatal");
        assert_eq!(normalize_log_severity("trc")?, "Trace");
        assert_eq!(normalize_log_severity("dbg")?, "Debug");
        assert_eq!(normalize_log_severity("err")?, "Error");
        assert_eq!(normalize_log_severity("unknown")?, "Unspecified");
        assert!(normalize_log_severity("bogus").is_err());

        let now = DateTime::parse_from_rfc3339("2026-12-11T12:00:00Z")?.with_timezone(&Utc);
        assert_eq!(parse_since("30s", now)?, now - TimeDelta::seconds(30));
        assert_eq!(parse_since("15m", now)?, now - TimeDelta::minutes(15));
        assert_eq!(parse_since("2h", now)?, now - TimeDelta::hours(2));
        assert_eq!(parse_since("7d", now)?, now - TimeDelta::days(7));
        assert_eq!(
            parse_since("2026-12-10T00:00:00Z", now)?,
            DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")?.with_timezone(&Utc)
        );
        assert!(parse_since("bad", now).is_err());

        let mut dedup = LogFollowDeduper::new(2);
        assert!(dedup.insert("a".into()));
        assert!(!dedup.insert("a".into()));
        assert!(dedup.insert("b".into()));
        assert!(dedup.insert("c".into()));
        // "a" was evicted by FIFO
        assert!(dedup.insert("a".into()));

        assert_eq!(parse_retry_after_seconds(Some("45"), now, 10, 1, 60), 45);
        assert_eq!(parse_retry_after_seconds(Some("999"), now, 10, 1, 60), 60);
        assert_eq!(parse_retry_after_seconds(None, now, 10, 1, 60), 10);
        assert_eq!(
            parse_retry_after_seconds(Some("Fri, 11 Dec 2026 12:00:25 GMT"), now, 10, 1, 60),
            25
        );
        assert_eq!(
            parse_retry_after_seconds(Some("garbage"), now, 10, 1, 60),
            10
        );
        Ok(())
    }

    #[test]
    fn dbt_dsym_deploy_health_and_completions() -> Result<(), Box<dyn std::error::Error>> {
        // Attributes & change event
        let attrs = parse_key_value_attributes(&["env=prod".into(), "a=b=c".into()])?;
        assert_eq!(attrs.get("a").map(String::as_str), Some("b=c"));
        assert!(parse_key_value_attributes(&["noequals".into()]).is_err());
        assert!(parse_key_value_attributes(&["=val".into()]).is_err());

        let ev = build_change_event(
            "deployment",
            None,
            Some("api"),
            Some("1.2.3"),
            Some("1.2.2"),
            Some("abc"),
            None,
            Some("main"),
            None,
            Some("prod"),
            None,
            Some("2026-12-11T00:00:00Z"),
            &attrs,
        )?;
        assert_eq!(ev["title"], "Deploy 1.2.3");
        assert!(build_change_event(
            "config", None, None, None, None, None, None, None, None, None, None, None, &attrs
        )
        .is_err());

        // dbt trim
        let long_code = "x".repeat(5000);
        let manifest = json!({
            "metadata": { "project_name": "analytics" },
            "nodes": {
                "model.a": { "resource_type": "model", "compiled_code": "select 1", "raw_code": "select 1" },
                "test.b": { "resource_type": "test", "compiled_code": long_code },
                "macro.c": { "resource_type": "macro" }
            },
            "sources": {}
        });
        let trimmed_m = trim_dbt_manifest(&manifest);
        assert!(trimmed_m["nodes"].get("macro.c").is_none());
        assert!(trimmed_m["nodes"]["model.a"].get("compiled_code").is_none());
        assert_eq!(
            trimmed_m["nodes"]["test.b"]["compiled_code"]
                .as_str()
                .map(str::len),
            Some(4000)
        );

        let long_msg = "m".repeat(3000);
        let rr = json!({
            "elapsed_time": 1.2,
            "results": [{ "unique_id": "model.a", "status": "success", "message": long_msg }]
        });
        let trimmed_r = trim_dbt_run_results(&rr);
        assert_eq!(
            trimmed_r["results"][0]["message"].as_str().map(str::len),
            Some(2000)
        );

        // dSYM symbol encoding, discovery, and chunking
        let encoded = encode_apple_symbols(0x2000, &[(0x1000, "_main"), (0x1040, "_helper")]);
        assert!(encoded.starts_with("oneuptime-apple-symbols 1\n2000\n1000 _main\n40 _helper\n"));

        let dir = tempdir()?;
        let dwarf = dir
            .path()
            .join("App.dSYM")
            .join("Contents")
            .join("Resources")
            .join("DWARF");
        fs::create_dir_all(&dwarf)?;
        fs::write(dwarf.join("App"), b"macho")?;
        fs::create_dir_all(dir.path().join("__MACOSX"))?;
        fs::write(dir.path().join("__MACOSX").join("junk"), b"x")?;
        let found = discover_dsym_binaries(&[dir.path().to_string_lossy().to_string()])?;
        assert_eq!(found.len(), 1);
        assert!(discover_dsym_binaries(&["/nonexistent/dsym/path".into()]).is_err());

        let batches = chunk_dsym_batches(vec![json!({"id": 1}), json!({"id": 2})]);
        assert_eq!(batches.len(), 1);

        // Health verdict
        assert_eq!(evaluate_server_health_verdict(&Value::Null).0, "warn");
        assert_eq!(
            evaluate_server_health_verdict(&json!({ "findings": [], "unchecked": [] })).0,
            "pass"
        );
        assert_eq!(
            evaluate_server_health_verdict(&json!({ "findings": [{ "severity": "warn" }] })).0,
            "warn"
        );
        assert_eq!(
            evaluate_server_health_verdict(&json!({ "findings": [{ "severity": "fix" }] })).0,
            "fail"
        );

        // Completions
        for shell in ["bash", "zsh", "fish", "powershell"] {
            let (s, text) = generate_completion_script(
                shell,
                &["login".into(), "incident".into()],
                &["default".into()],
            )?;
            assert_eq!(s, shell);
            assert!(text.contains("oneuptime"));
        }
        assert!(generate_completion_script("csh", &[], &[]).is_err());
        Ok(())
    }
}
