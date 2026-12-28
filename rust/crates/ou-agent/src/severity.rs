//! Shared log severity derivation engine (all 19 ordered RE2 regex readers +
//! OTel 1..24 severity mapping + `MIN_SEVERITY` filter + multiline recombiner).
//!
//! Shared by `k8s_logs.rs` (`KubernetesLogTailer`) and `containers.rs`
//! (`DockerAgent`, `PodmanAgent`), staying 100% aligned with
//! `agents/KubernetesLogTailer/OTLPBatcher.ts` and
//! `agents/DockerAgent/otel-collector-config.yaml`.

use regex_automata::meta::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Attribute attached to a log record when no severity reader matched and
/// severity fell back to the stream (`stdout -> INFO`, `stderr -> Unspecified`).
/// Downstream exception extraction and AI insight detectors use this to ensure
/// stream-inferred stderr fallback chatter is never mistaken for real errors.
pub const SEVERITY_INFERRED_ATTR: &str = "oneuptime.severity.inferred";

/// Log output stream (`stdout` or `stderr`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStreamKind {
    /// Standard output stream.
    Stdout,
    /// Standard error stream.
    Stderr,
}

impl LogStreamKind {
    /// Canonical string representation used in `log.iostream`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }

    /// Parses `"stdout"` / `"stderr"` (defaults to `Stdout`).
    pub fn from_str_lossy(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("stderr") {
            Self::Stderr
        } else {
            Self::Stdout
        }
    }
}

/// Severity derived from a log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedSeverity {
    /// Uppercased severity text (or `""` for unread stderr).
    pub text: String,
    /// OpenTelemetry severity number (`0` = unspecified, `1..=24` = TRACE..FATAL4).
    pub number: u8,
    /// `true` when one of the 19 readers matched; `false` for stream fallback.
    pub parsed: bool,
}

/// Definition of one ordered severity reader.
#[derive(Debug, Clone, Copy)]
pub struct SeverityReaderSpec {
    /// Stable reader identifier matching the OTel collector config.
    pub id: &'static str,
    /// RE2 pattern source.
    pub pattern: &'static str,
    /// Fixed severity level emitted when this reader matches a structural shape.
    pub fixed_level: Option<&'static str>,
}

/// ALL 19 ordered severity regex readers verbatim from `OTLPBatcher.ts` /
/// `DockerAgent/otel-collector-config.yaml`.
pub const SEVERITY_READER_SPECS: &[SeverityReaderSpec] = &[
    SeverityReaderSpec {
        id: "parse-klog-severity",
        pattern: r"^(?P<severity_text>[IWEF])\d{4}(?:\d{4})? \d\d:\d\d:\d\d\.\d{6} +\d+ [^ :\]]+:\d+\]",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "add-exception-severity",
        pattern: r#"^(?:Traceback \(most recent call last\):|Exception in thread "|Caused by: |Unhandled [Ee]xception[.:]|thread \x27[^\x27]*\x27 panicked at |(?:[A-Za-z_$][\w$]*\.)*(?:[A-Z][\w$]*)?(?:Error|Exception)(?::(?:\s|$)|[\r\n]|$))"#,
        fixed_level: Some("ERROR"),
    },
    SeverityReaderSpec {
        id: "add-warning-severity",
        pattern: r"^(?:\S+:\d+: |\(node:\d+\) (?:\[[A-Z]+\d+\] )?)[A-Z][A-Za-z]*Warning: ",
        fixed_level: Some("WARN"),
    },
    SeverityReaderSpec {
        id: "parse-numeric-severity",
        pattern: r#"^\{(?:"(?:[^"\\]|\\.)*":(?:"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?|true|false|null),)*?"level":(?P<severity_text>[1-6]0)[,}]"#,
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-mongodb-severity",
        pattern: r#"^\{"t":\{"[$]date":"[^"]*"\},"s":"(?P<severity_text>[FEWI]|D[1-5])""#,
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-cnpg-severity",
        pattern: r#"^\{"level":"[a-z]+","ts":"[^"]*","logger":"postgres","msg":"record",.*?"error_severity":"(?P<severity_text>DEBUG|LOG|INFO|NOTICE|WARNING|ERROR|FATAL|PANIC)""#,
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-clef-severity",
        pattern: r#"^\{"@t":"[^"\\]*","@mt?":"(?:[^"\\]|\\.)*",(?:"@r":\[(?:"(?:[^"\\]|\\.)*",?)*\],)?(?:"@i":"[0-9a-f]+",)?"@l":"(?P<severity_text>Verbose|Debug|Information|Warning|Error|Fatal)""#,
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "add-clef-information",
        pattern: r#"^\{"@t":"[^"\\]*","@mt?":""#,
        fixed_level: Some("INFO"),
    },
    SeverityReaderSpec {
        id: "parse-redis-severity",
        pattern: r"^\d+:[CMSX] \d\d? [A-Z][a-z]{2} \d{4} \d\d:\d\d:\d\d\.\d{3} (?P<severity_text>[.*#-]) ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-nest-severity",
        pattern: r"^(?:\x1b\[[0-9;]*m)?\[Nest\] \d+  - (?:\x1b\[[0-9;]*m)?[^\x1b\n]*?\d(?: ?[AP]M)? (?:\x1b\[[0-9;]*m)? *(?P<severity_text>VERBOSE|DEBUG|LOG|WARN|ERROR|FATAL)(?:\x1b\[[0-9;]*m)? ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-logrus-severity",
        pattern: r"^\x1b\[\d+m(?P<severity_text>TRAC|DEBU|INFO|WARN|ERRO|FATA|PANI)\x1b\[0m\[[^\]\n]*\] ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-mysql-severity",
        pattern: r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{6}(?:Z|[+-]\d\d:\d\d) \d+ \[(?P<severity_text>System|ERROR|Warning|Note)\] \[MY-\d{6}\] ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-jul-severity",
        pattern: r"^(?P<severity_text>FINEST|FINER|FINE|CONFIG): ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-sidekiq-severity",
        pattern: r"^(?:\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z )?pid=\d+ tid=[a-z0-9]+(?: [a-z_]+=[^ =]+)* (?P<severity_text>DEBUG|INFO|WARN|ERROR|FATAL): ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-php-severity",
        pattern: r"^PHP (?P<severity_text>Fatal error|Parse error|Recoverable fatal error|Warning|Notice|Deprecated):  ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-gitea-severity",
        pattern: r"^\d{4}/\d\d/\d\d \d\d:\d\d:\d\d(?:\.\d+)? (?:\S+\(\) )?\[(?P<severity_text>[TDIWEF])\] ",
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-severity-from-body",
        pattern: r#"(?i)^(?:(?:(?:\x1b\[[0-9;]*m)*(?:\[(?:\x1b\[[0-9;]*m)*)?(?:\d{4}-\d\d-\d\d[T ]\d\d:\d\d(?::\d\d(?:[.,]\d+)?)?(?:Z|[+-]\d\d(?::?\d\d)?)?(?:[ \t]+(?-i:UTC|GMT|CET|CEST|EET|EEST|WET|WEST|BST|IST|MSK|EST|EDT|CST|CDT|MST|MDT|PST|PDT|HST|AKST|AKDT|JST|KST|HKT|SGT|AEST|AEDT|ACST|ACDT|AWST|NZST|NZDT))?|(?-i:Mon|Tue|Wed|Thu|Fri|Sat|Sun) (?-i:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) +\d\d? \d\d:\d\d:\d\d(?:\.\d+)? \d{4}|\d\d?:\d\d(?-i:AM|PM)))?(?:[^A-Za-z"\n\x1b]|\x1b\[[0-9;]*m|[A-Za-z][A-Za-z0-9_]*[ \t]*[.:=,/>|)}\]-])*?(?P<severity_text>TRACE|TRCE|TRC|DEBUG|DBUG|DBG|VRB|INFORMATION|INFO|INF|NOTICE|NOTE|(?-i:LOG)|WARNING|WARN|WRN|EMERGENCY|EMERG|ALERT|CRITICAL|CRIT|ERROR|EROR|ERR|FAIL|SEVERE|DPANIC|FATAL|FTL|PANIC|PNC)(?:$|[\s\]:=,)"}|>\x1b]|/[A-Za-z][A-Za-z0-9_-]*\]))?"#,
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-severity-field",
        pattern: r#"(?i)^(?:[\s\S]*?(?:^|[\s,{\[])"?(?:@?(?:log[._]?level|severity_?text|severity|level_?name|level|lvl)|@l)"?[ \t]*[:=][ \t]*"?(?P<severity_text>TRACE|TRCE|TRC|DEBUG|DBUG|DBG|VRB|INFORMATION|INFO|INF|NOTICE|NOTE|(?-i:LOG)|WARNING|WARN|WRN|EMERGENCY|EMERG|ALERT|CRITICAL|CRIT|ERROR|EROR|ERR|FAIL|SEVERE|DPANIC|FATAL|FTL|PANIC|PNC)(?:$|[\s\]:=,)"}|>\x1b]|/[A-Za-z][A-Za-z0-9_-]*\]))?"#,
        fixed_level: None,
    },
    SeverityReaderSpec {
        id: "parse-slog-severity",
        pattern: r#"^(?:[\s\S]*?(?:^|[\s{,])"?level"?[=:]"?(?P<severity_text>DEBUG-[1-4]|DEBUG\+[1-3]|INFO\+[1-3]|WARN\+[1-3]|ERROR\+[1-7])(?:$|[\s",}]))?"#,
        fixed_level: None,
    },
];

struct CompiledSeverityReader {
    spec: SeverityReaderSpec,
    regex: Regex,
}

static COMPILED_READERS: LazyLock<Vec<CompiledSeverityReader>> = LazyLock::new(|| {
    SEVERITY_READER_SPECS
        .iter()
        .filter_map(|&spec| {
            Regex::new(spec.pattern)
                .ok()
                .map(|regex| CompiledSeverityReader { spec, regex })
        })
        .collect()
});

static SEVERITY_TABLE: LazyLock<HashMap<&'static str, u8>> = LazyLock::new(|| {
    HashMap::from([
        ("TRACE", 1),
        ("TRCE", 1),
        ("TRC", 1),
        ("TRAC", 1),
        ("FINEST", 1),
        ("DEBUG-4", 1),
        ("DEBUG-3", 2),
        ("DEBUG-2", 3),
        ("DEBUG-1", 4),
        ("DEBUG", 5),
        ("DBUG", 5),
        ("DBG", 5),
        ("DEBU", 5),
        ("VRB", 5),
        ("VERBOSE", 5),
        ("FINER", 5),
        ("FINE", 6),
        ("DEBUG+1", 6),
        ("CONFIG", 7),
        ("DEBUG+2", 7),
        ("DEBUG+3", 8),
        ("INFO", 9),
        ("INF", 9),
        ("INFORMATION", 9),
        ("NOTE", 9),
        ("SYSTEM", 9),
        ("LOG", 9),
        ("NOTICE", 10),
        ("INFO+1", 10),
        ("INFO+2", 11),
        ("INFO+3", 12),
        ("WARN", 13),
        ("WARNING", 13),
        ("WRN", 13),
        ("DEPRECATED", 13),
        ("WARN+1", 14),
        ("WARN+2", 15),
        ("WARN+3", 16),
        ("ERROR", 17),
        ("ERR", 17),
        ("EROR", 17),
        ("ERRO", 17),
        ("FAIL", 17),
        ("SEVERE", 17),
        ("RECOVERABLE FATAL ERROR", 17),
        ("CRIT", 18),
        ("DPANIC", 18),
        ("ERROR+1", 18),
        ("ALERT", 19),
        ("ERROR+2", 19),
        ("ERROR+3", 20),
        ("FATAL", 21),
        ("FTL", 21),
        ("FATA", 21),
        ("CRITICAL", 21),
        ("PANIC", 21),
        ("PNC", 21),
        ("PANI", 21),
        ("EMERG", 21),
        ("EMERGENCY", 21),
        ("FATAL ERROR", 21),
        ("PARSE ERROR", 21),
        ("ERROR+4", 21),
        ("ERROR+5", 22),
        ("ERROR+6", 23),
        ("ERROR+7", 24),
        // klog, glog, MongoDB, Gitea letters
        ("T", 1),
        ("D", 5),
        ("I", 9),
        ("W", 13),
        ("E", 17),
        ("F", 21),
        // MongoDB debug levels
        ("D1", 5),
        ("D2", 5),
        ("D3", 5),
        ("D4", 5),
        ("D5", 5),
        // Redis / Valkey symbols
        (".", 5),
        ("-", 6),
        ("*", 10),
        ("#", 13),
        // pino / bunyan numeric levels
        ("10", 1),
        ("20", 5),
        ("30", 9),
        ("40", 13),
        ("50", 17),
        ("60", 21),
    ])
});

/// Maps an uppercased severity word/symbol/number to its OpenTelemetry severity number (`1..=24`).
pub fn severity_text_to_number(text: &str) -> Option<u8> {
    SEVERITY_TABLE
        .get(text.trim().to_ascii_uppercase().as_str())
        .copied()
}

/// Runs all 19 ordered severity readers against `body`.
///
/// If no reader matches:
/// - `stderr` returns unspecified (`text: ""`, `number: 0`, `parsed: false`);
/// - `stdout` returns assumed INFO (`text: "INFO"`, `number: 9`, `parsed: false`).
pub fn derive_severity(body: &str, stream: LogStreamKind) -> DerivedSeverity {
    for reader in COMPILED_READERS.iter() {
        let mut caps = reader.regex.create_captures();
        reader.regex.captures(body, &mut caps);
        if !caps.is_match() {
            continue;
        }
        let extracted = if let Some(fixed) = reader.spec.fixed_level {
            fixed
        } else if let Some(span) = caps.get_group_by_name("severity_text") {
            &body[span.start..span.end]
        } else {
            ""
        };
        if extracted.is_empty() {
            continue;
        }
        let upper = extracted.to_ascii_uppercase();
        if let Some(num) = SEVERITY_TABLE.get(upper.as_str()).copied() {
            return DerivedSeverity {
                text: upper,
                number: num,
                parsed: true,
            };
        }
        break;
    }

    match stream {
        LogStreamKind::Stderr => DerivedSeverity {
            text: String::new(),
            number: 0,
            parsed: false,
        },
        LogStreamKind::Stdout => DerivedSeverity {
            text: "INFO".to_string(),
            number: 9,
            parsed: false,
        },
    }
}

/// Parses `MIN_SEVERITY`. Only the 6 canonical levels (`TRACE`, `DEBUG`, `INFO`,
/// `WARN`, `ERROR`, `FATAL`) are accepted; empty or unrecognized values return `0`
/// (keep everything).
pub fn parse_min_severity(raw: &str) -> u8 {
    match raw.trim().to_ascii_uppercase().as_str() {
        "TRACE" => 1,
        "DEBUG" => 5,
        "INFO" => 9,
        "WARN" => 13,
        "ERROR" => 17,
        "FATAL" => 21,
        _ => 0,
    }
}

/// Returns `true` when `severity` should be dropped under `min_severity`.
///
/// Only records whose severity was genuinely parsed (`parsed == true`) are
/// eligible to be dropped; unparsed/assumed lines are always kept.
pub fn should_drop_by_min_severity(severity: &DerivedSeverity, min_severity: u8) -> bool {
    min_severity > 0 && severity.parsed && severity.number < min_severity
}

/// Returns `true` when a log line begins a new multiline record (`^[^\s})\]]`).
pub fn is_first_log_entry(body: &str) -> bool {
    let Some(first) = body.chars().next() else {
        return false;
    };
    !first.is_whitespace() && !matches!(first, '}' | ')' | ']')
}

/// Default multiline recombination byte cap (1 MiB).
pub const DEFAULT_RECOMBINE_MAX_BYTES: usize = 1_048_576;

/// Stateful per-stream multiline log recombiner mirroring `LogStream.recombine`
/// and the OTel collector's `recombine` stanza operator.
#[derive(Debug, Clone)]
pub struct MultilineRecombiner<T> {
    enabled: bool,
    max_bytes: usize,
    pending: Option<(String, T)>,
}

impl<T> MultilineRecombiner<T> {
    /// Creates a new recombiner.
    pub fn new(enabled: bool, max_bytes: usize) -> Self {
        Self {
            enabled,
            max_bytes,
            pending: None,
        }
    }

    /// Feeds one line with associated metadata. Returns a completed `(body, meta)`
    /// record whenever the previous record is flushed (or immediately if disabled).
    pub fn push(&mut self, body: String, meta: T) -> Option<(String, T)> {
        if !self.enabled {
            return Some((body, meta));
        }
        let starts_new = is_first_log_entry(&body);
        if !starts_new {
            if let Some((ref mut pending_body, _)) = self.pending {
                if pending_body.len() + 1 + body.len() <= self.max_bytes {
                    pending_body.push('\n');
                    pending_body.push_str(&body);
                    return None;
                }
            }
        }
        self.pending.replace((body, meta))
    }

    /// Force-flushes any buffered record (called on silence timer expiry or EOF).
    pub fn flush(&mut self) -> Option<(String, T)> {
        self.pending.take()
    }

    /// Returns `true` if a record is currently buffered awaiting continuation lines.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_nineteen_severity_readers_compile_and_match() {
        assert_eq!(SEVERITY_READER_SPECS.len(), 19);
        assert_eq!(COMPILED_READERS.len(), 19);

        let cases: &[(&str, &str, u8)] = &[
            // 1. klog
            ("W1123 19:09:25.286486 1 solver.go:104] retry", "W", 13),
            ("E0422 10:12:33.123456 42 controller.go:88] boom", "E", 17),
            // 2. exception header
            ("Traceback (most recent call last):", "ERROR", 17),
            ("thread 'main' panicked at src/main.rs:10", "ERROR", 17),
            ("TypeError: undefined is not a function", "ERROR", 17),
            // 3. python/node warning
            ("/app/x.py:3: DeprecationWarning: old api", "WARN", 13),
            ("(node:1) [DEP0005] DeprecationWarning: Buffer", "WARN", 13),
            // 4. pino/bunyan numeric
            (r#"{"pid":1,"level":50,"msg":"crash"}"#, "50", 17),
            (r#"{"level":10,"msg":"trace"}"#, "10", 1),
            // 5. MongoDB
            (
                r#"{"t":{"$date":"2026-01-01T00:00:00Z"},"s":"F","msg":"fatal"}"#,
                "F",
                21,
            ),
            (
                r#"{"t":{"$date":"2026-01-01T00:00:00Z"},"s":"D2","msg":"dbg"}"#,
                "D2",
                5,
            ),
            // 6. CNPG
            (
                r#"{"level":"info","ts":"1","logger":"postgres","msg":"record","record":{"error_severity":"PANIC"}}"#,
                "PANIC",
                21,
            ),
            // 7. CLEF with @l
            (
                r#"{"@t":"2026-01-01T00:00:00Z","@mt":"hello","@l":"Warning"}"#,
                "WARNING",
                13,
            ),
            // 8. CLEF without @l -> INFO
            (r#"{"@t":"2026-01-01T00:00:00Z","@m":"started"}"#, "INFO", 9),
            // 9. Redis / Valkey
            ("1:M 10 Apr 2026 12:00:00.123 # WARNING overcommit", "#", 13),
            ("1:M 10 Apr 2026 12:00:00.123 * Ready to accept", "*", 10),
            // 10. NestJS
            (
                "[Nest] 12  - 04/10/2026, 12:00:00 PM   WARN [App] slow",
                "WARN",
                13,
            ),
            // 11. logrus colored
            ("\x1b[31mERRO\x1b[0m[0005] failed", "ERRO", 17),
            // 12. MySQL 8
            (
                "2026-04-10T12:00:00.123456Z 0 [System] [MY-010116] started",
                "SYSTEM",
                9,
            ),
            // 13. java.util.logging
            ("CONFIG: loaded settings", "CONFIG", 7),
            // 14. Sidekiq 7
            (
                "2026-04-10T12:00:00.123Z pid=1 tid=abc123 INFO: booting",
                "INFO",
                9,
            ),
            // 15. PHP
            ("PHP Fatal error:  Uncaught Exception", "FATAL ERROR", 21),
            // 16. Gitea
            ("2026/04/10 12:00:00 main.go:10:run() [T] tracing", "T", 1),
            // 17. preamble word
            ("2026-04-10T12:00:00Z [CRIT] disk full", "CRIT", 18),
            (
                "2026-04-10 12:00:00.000 GMT [27] LOG:  checkpoint",
                "LOG",
                9,
            ),
            // 18. level field
            (r#"ts=1 msg="ok" level=alert"#, "ALERT", 19),
            // 19. Go slog offset
            ("time=2026-04-10 level=ERROR+4 msg=boom", "ERROR+4", 21),
            ("time=2026-04-10 level=DEBUG-2 msg=fine", "DEBUG-2", 3),
        ];

        for &(line, expected_text, expected_num) in cases {
            let sev = derive_severity(line, LogStreamKind::Stdout);
            assert!(sev.parsed, "expected parsed severity for: {line}");
            assert_eq!(sev.text, expected_text, "text mismatch for: {line}");
            assert_eq!(sev.number, expected_num, "number mismatch for: {line}");
        }
    }

    #[test]
    fn fallback_and_min_severity_filter_behave_exactly() {
        // Plain prose does not trigger preamble match
        let stdout_plain = derive_severity("Connection error, retrying", LogStreamKind::Stdout);
        assert!(!stdout_plain.parsed);
        assert_eq!(stdout_plain.text, "INFO");
        assert_eq!(stdout_plain.number, 9);

        let stderr_plain = derive_severity("Connection error, retrying", LogStreamKind::Stderr);
        assert!(!stderr_plain.parsed);
        assert_eq!(stderr_plain.text, "");
        assert_eq!(stderr_plain.number, 0);

        let min_warn = parse_min_severity("warn");
        assert_eq!(min_warn, 13);
        assert_eq!(parse_min_severity("UNKNOWN"), 0);
        assert_eq!(parse_min_severity("TRACE"), 1);
        assert_eq!(parse_min_severity("DEBUG"), 5);
        assert_eq!(parse_min_severity("INFO"), 9);
        assert_eq!(parse_min_severity("ERROR"), 17);
        assert_eq!(parse_min_severity("FATAL"), 21);

        // Unparsed stdout INFO is NEVER dropped by MIN_SEVERITY=WARN
        assert!(!should_drop_by_min_severity(&stdout_plain, min_warn));
        // Parsed INFO IS dropped by MIN_SEVERITY=WARN
        let parsed_info = derive_severity("[INFO] hello", LogStreamKind::Stdout);
        assert!(should_drop_by_min_severity(&parsed_info, min_warn));
        // Parsed ERROR is kept
        let parsed_err = derive_severity("[ERROR] boom", LogStreamKind::Stdout);
        assert!(!should_drop_by_min_severity(&parsed_err, min_warn));

        assert_eq!(
            LogStreamKind::from_str_lossy("stderr"),
            LogStreamKind::Stderr
        );
        assert_eq!(
            LogStreamKind::from_str_lossy("stdout"),
            LogStreamKind::Stdout
        );
        assert_eq!(LogStreamKind::Stderr.as_str(), "stderr");
        assert_eq!(LogStreamKind::Stdout.as_str(), "stdout");
        assert_eq!(severity_text_to_number("notice"), Some(10));
    }

    #[test]
    fn multiline_recombiner_merges_continuations_and_enforces_cap() {
        assert!(is_first_log_entry("Error: boom"));
        assert!(!is_first_log_entry("    at foo (bar.js:1)"));
        assert!(!is_first_log_entry("}"));
        assert!(!is_first_log_entry(")"));
        assert!(!is_first_log_entry("]"));
        assert!(!is_first_log_entry(""));

        let mut rec = MultilineRecombiner::new(true, 64);
        assert_eq!(rec.push("Error: boom".to_string(), 1), None);
        assert!(rec.has_pending());
        assert_eq!(rec.push("    at a.js:1".to_string(), 2), None);
        assert_eq!(rec.push("}".to_string(), 3), None);
        let flushed = rec.push("INFO next".to_string(), 4);
        assert_eq!(
            flushed,
            Some(("Error: boom\n    at a.js:1\n}".to_string(), 1))
        );
        // Exceeding max_bytes forces a flush
        let huge_cont = format!("  {}", "x".repeat(70));
        let forced = rec.push(huge_cont.clone(), 5);
        assert_eq!(forced, Some(("INFO next".to_string(), 4)));
        assert_eq!(rec.flush(), Some((huge_cont, 5)));

        // Disabled mode passes through immediately
        let mut disabled = MultilineRecombiner::new(false, 64);
        assert_eq!(
            disabled.push("  indent".to_string(), 9),
            Some(("  indent".to_string(), 9))
        );
    }

    #[test]
    fn recognized_severity_word_outside_the_table_stops_reader_evaluation() {
        // Under Unicode case folding "ſ" (long s) matches the `SEVERE` alternative of
        // parse-severity-from-body, but its ASCII-uppercased text is no known level:
        // evaluation stops there and the stream fallback applies.
        let stdout = derive_severity("ſevere: disk failing", LogStreamKind::Stdout);
        assert_eq!(
            stdout,
            DerivedSeverity {
                text: "INFO".to_string(),
                number: 9,
                parsed: false,
            }
        );
        let stderr = derive_severity("ſevere: disk failing", LogStreamKind::Stderr);
        assert_eq!(
            stderr,
            DerivedSeverity {
                text: String::new(),
                number: 0,
                parsed: false,
            }
        );
    }

    #[test]
    fn multiline_recombiner_buffers_a_leading_continuation_line_as_its_own_record() {
        let mut rec = MultilineRecombiner::new(true, 64);
        // Nothing pending yet: the indented line cannot be appended, so it is buffered.
        assert_eq!(rec.push("  orphan".to_string(), 1), None);
        assert!(rec.has_pending());
        assert_eq!(
            rec.push("next".to_string(), 2),
            Some(("  orphan".to_string(), 1))
        );
        assert_eq!(rec.flush(), Some(("next".to_string(), 2)));
        assert!(!rec.has_pending());
    }

    #[test]
    fn docker_compose_stderr_corpus_separates_benign_logs_from_real_crashes() {
        // Real-world Docker Compose stderr lines that must NEVER be classified as ERROR/FATAL.
        let benign_stderr: &[(&str, u8, bool)] = &[
            (
                "2026-11-26 03:59:26.495 UTC [73] LOG:  database system is ready to accept connections",
                9,
                true,
            ),
            (
                "2026-11-26 03:59:26.552 UTC [77] DETAIL:  Key (email)=(alice@example.com) already exists.",
                0,
                false,
            ),
            (
                "2026-11-26 03:59:26.552 UTC [77] HINT:  Future log output will appear in directory \"log\".",
                0,
                false,
            ),
            (
                "2026-11-26 03:59:26.552 UTC [77] CONTEXT:  PL/pgSQL function sync_users() line 14 at SQL statement",
                0,
                false,
            ),
            (
                "2026-11-26 03:59:26.552 UTC [77] STATEMENT:  select * from users",
                0,
                false,
            ),
            (
                "1:M 26 Nov 2026 04:02:18.123 * Ready to accept connections tcp",
                10,
                true,
            ),
            (
                "1:C 26 Nov 2026 04:02:18.120 # oO0OoO0OoO0Oo Redis is starting oO0OoO0OoO0Oo",
                13,
                true,
            ),
            ("                _._", 0, false),
            (
                "2026/11/26 04:02:14 [notice] 1#1: start worker processes",
                10,
                true,
            ),
            (
                r#"172.18.0.1 - - [26/Nov/2026:04:02:18 +0000] "GET /healthz HTTP/1.1" 200 2 "-" "curl/8.5.0""#,
                0,
                false,
            ),
            (
                "INFO  [alembic.runtime.migration] Context impl PostgresqlImpl.",
                9,
                true,
            ),
            (
                "Prisma schema loaded from prisma/schema.prisma",
                0,
                false,
            ),
            (
                "All migrations have been successfully applied.",
                0,
                false,
            ),
            (
                "  % Total    % Received % Xferd  Average Speed   Time    Time     Time  Current",
                0,
                false,
            ),
            (
                "100    42  100    42    0     0   8400      0 --:--:-- --:--:-- --:--:--  8400",
                0,
                false,
            ),
            ("* Trying 127.0.0.1:8080...", 0, false),
            (
                "2026-11-26T04:02:18.123Z  INFO 1 --- [           main] o.s.b.w.embedded.tomcat.TomcatWebServer  : Tomcat started on port 8080 (http)",
                9,
                true,
            ),
            ("INFO:     Application startup complete.", 9, true),
            (
                "[2026-11-26 04:02:18 +0000] [1] [INFO] Listening at: http://0.0.0.0:8000 (1)",
                9,
                true,
            ),
            ("Debugger listening on ws://127.0.0.1:9229/1234", 0, false),
            (
                "2026-11-26T04:02:18.123Z\tinfo\tservice@v0.166.0/service.go:240\tEverything is ready. Begin running and processing data.",
                9,
                true,
            ),
        ];

        for &(line, expected_num, expected_parsed) in benign_stderr {
            let sev = derive_severity(line, LogStreamKind::Stderr);
            assert!(
                sev.number < 17,
                "benign stderr line escalated to ERROR/FATAL ({sev:?}): {line}"
            );
            assert_eq!(sev.number, expected_num, "number mismatch for: {line}");
            assert_eq!(sev.parsed, expected_parsed, "parsed mismatch for: {line}");
        }

        // Real errors and uncaught stack traces on stderr MUST map to ERROR (17) or FATAL (21)
        // with parsed = true (not stream-inferred).
        let real_errors_stderr: &[(&str, u8)] = &[
            (
                r#"2026-11-26 03:59:26.552 UTC [77] ERROR:  relation "users" does not exist at character 15"#,
                17,
            ),
            (
                r#"2026-11-26 03:59:26.699 UTC [83] FATAL:  password authentication failed for user "app""#,
                21,
            ),
            (
                "2026/11/26 04:02:18 [error] 31#31: *2 connect() failed (111: Connection refused) while connecting to upstream",
                17,
            ),
            (
                "Traceback (most recent call last):\n  File \"/app/main.py\", line 10, in <module>\n    run()\nZeroDivisionError: division by zero",
                17,
            ),
            (
                "TypeError: Cannot read properties of undefined (reading 'id')\n    at handler (/app/server.js:42:11)",
                17,
            ),
            (
                "Exception in thread \"main\" java.lang.NullPointerException: missing config\n\tat com.example.App.main(App.java:18)",
                17,
            ),
            (
                "panic: runtime error: invalid memory address or nil pointer dereference\n\ngoroutine 1 [running]:\nmain.main()\n\t/app/main.go:12 +0x25",
                21,
            ),
            (
                "thread 'main' panicked at src/main.rs:42:9:\ncalled Option::unwrap() on a None value",
                17,
            ),
            (
                "Unhandled exception. System.InvalidOperationException: Pool exhausted\n   at App.Program.Main() in /app/Program.cs:line 19",
                17,
            ),
        ];

        for &(line, expected_num) in real_errors_stderr {
            let sev = derive_severity(line, LogStreamKind::Stderr);
            assert!(sev.parsed, "expected parsed severity for crash: {line}");
            assert_eq!(sev.number, expected_num, "crash severity mismatch: {line}");
        }
    }
}
