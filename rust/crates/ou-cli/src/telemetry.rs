//! CI/CD, telemetry, operator, and shell-completion helpers matching
//! `packages/CLI/Commands/{Deploy,Dbt,Dsym,DataCheck,CloudCost,Operator}Commands.ts` (`#13728`).

use crate::error::CliError;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;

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
    if trimmed.len() >= 2 {
        let (num_part, unit) = trimmed.split_at(trimmed.len() - 1);
        if let Ok(n) = num_part.parse::<i64>() {
            if n >= 0 {
                let delta = match unit {
                    "s" => Some(Duration::seconds(n)),
                    "m" => Some(Duration::minutes(n)),
                    "h" => Some(Duration::hours(n)),
                    "d" => Some(Duration::days(n)),
                    _ => None,
                };
                if let Some(d) = delta {
                    return Ok(now - d);
                }
            }
        }
    }
    Err(CliError::new(format!(
        "Invalid --since value \"{raw}\". Use a duration like 15m, 1h, 7d or an ISO-8601 date."
    )))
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
        if self.order.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
            }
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

/// Trims a dbt `manifest.json` payload matching `trimDbtManifest` (keeps only model/seed/snapshot/test
/// nodes & sources, capping test `compiled_code` to 4000 chars).
pub fn trim_dbt_manifest(manifest: &Value) -> Value {
    let mut out = Map::new();
    if let Some(meta) = manifest.get("metadata") {
        out.insert("metadata".to_string(), meta.clone());
    }
    if let Some(nodes) = manifest.get("nodes").and_then(Value::as_object) {
        let mut kept = Map::new();
        for (id, node) in nodes {
            let rtype = node
                .get("resource_type")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !matches!(rtype, "model" | "seed" | "snapshot" | "test") {
                continue;
            }
            let mut slim = node.clone();
            if let Some(obj) = slim.as_object_mut() {
                if rtype == "test" {
                    if let Some(code) = obj.get("compiled_code").and_then(Value::as_str) {
                        let truncated: String = code.chars().take(4000).collect();
                        obj.insert("compiled_code".to_string(), Value::String(truncated));
                    }
                } else {
                    obj.remove("compiled_code");
                    obj.remove("raw_code");
                }
            }
            kept.insert(id.clone(), slim);
        }
        out.insert("nodes".to_string(), Value::Object(kept));
    }
    if let Some(sources) = manifest.get("sources") {
        out.insert("sources".to_string(), sources.clone());
    }
    Value::Object(out)
}

/// Trims a dbt `run_results.json` payload matching `trimDbtRunResults` (capping `message` to 2000 chars).
pub fn trim_dbt_run_results(run_results: &Value) -> Value {
    let mut out = Map::new();
    for key in ["metadata", "elapsed_time", "args"] {
        if let Some(v) = run_results.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    if let Some(results) = run_results.get("results").and_then(Value::as_array) {
        let slim_results: Vec<Value> = results
            .iter()
            .map(|r| {
                let mut item = Map::new();
                for k in [
                    "unique_id",
                    "status",
                    "execution_time",
                    "failures",
                    "timing",
                    "thread_id",
                ] {
                    if let Some(v) = r.get(k) {
                        item.insert(k.to_string(), v.clone());
                    }
                }
                if let Some(msg) = r.get("message").and_then(Value::as_str) {
                    let truncated: String = msg.chars().take(2000).collect();
                    item.insert("message".to_string(), Value::String(truncated));
                }
                Value::Object(item)
            })
            .collect();
        out.insert("results".to_string(), Value::Array(slim_results));
    }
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

/// Discovers `.dSYM` DWARF binary paths under the provided paths (skipping hidden entries and `__MACOSX`).
pub fn discover_dsym_binaries(paths: &[String]) -> Result<Vec<std::path::PathBuf>, CliError> {
    let mut out = Vec::new();
    let mut visited = 0usize;
    for p in paths {
        let root = Path::new(p);
        if !root.exists() {
            return Err(CliError::new(format!("Path does not exist: \"{p}\".")));
        }
        walk_dsym_dir(root, 0, &mut visited, &mut out)?;
    }
    Ok(out)
}

fn walk_dsym_dir(
    path: &Path,
    depth: usize,
    visited: &mut usize,
    out: &mut Vec<std::path::PathBuf>,
) -> Result<(), CliError> {
    if depth > 12 || *visited >= 100_000 {
        return Ok(());
    }
    *visited += 1;
    if path.is_file() {
        out.push(path.to_path_buf());
        return Ok(());
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name == "__MACOSX" || (depth > 0 && name.starts_with('.')) {
        return Ok(());
    }
    if name.ends_with(".dSYM") {
        let dwarf_dir = path.join("Contents").join("Resources").join("DWARF");
        if dwarf_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&dwarf_dir) {
                for entry in entries.flatten() {
                    if entry.path().is_file() {
                        out.push(entry.path());
                    }
                }
            }
            return Ok(());
        }
    }
    let entries = fs::read_dir(path)
        .map_err(|e| CliError::new(format!("Failed reading directory {}: {e}", path.display())))?;
    for entry in entries.flatten() {
        walk_dsym_dir(&entry.path(), depth + 1, visited, out)?;
    }
    Ok(())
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
        let size = serde_json::to_string(&file).map_or(0, |s| s.len());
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
        assert_eq!(parse_since("30s", now)?, now - Duration::seconds(30));
        assert_eq!(parse_since("15m", now)?, now - Duration::minutes(15));
        assert_eq!(parse_since("2h", now)?, now - Duration::hours(2));
        assert_eq!(parse_since("7d", now)?, now - Duration::days(7));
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
