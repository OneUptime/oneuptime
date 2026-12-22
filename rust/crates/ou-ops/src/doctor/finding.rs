//! A doctor's finding, how it is printed (DoctorOutput.js), summed up, and
//! reported as JSON (DoctorReport.js, DoctorReport.schema.json).

use serde::Serialize;

use crate::console::{NOTE, OK, STOP, WARN};

/// How much a finding matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Marked ✗: exit 1.
    Fix,
    /// Marked !: worth a look.
    Warn,
    /// Marked •.
    Note,
    /// Marked ✓, shown with --all.
    Ok,
}

/// What a doctor found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Its id, kebab-case.
    pub id: Option<String>,
    /// What it is about, as the server names it.
    pub component: Option<String>,
    /// How much it matters.
    pub level: Level,
    /// What it says.
    pub message: String,
    /// What to do.
    pub fix: Option<String>,
    /// Lines under it.
    pub details: Vec<String>,
    /// A guide to read.
    pub guide: Option<String>,
    /// Whether the server said it.
    pub from_server: bool,
    /// The server's sentence, without its title.
    pub sentence: Option<String>,
    /// Server checks that could not run, said by this note.
    pub unchecked_count: usize,
    /// Server checks that ran, said with them.
    pub server_checked_count: usize,
    /// The server's findings this one says in their place.
    pub covers: Vec<String>,
    /// Whether this note is a reminder shown even under `--after-start`.
    pub is_reminder: bool,
}

impl Finding {
    /// DoctorFinding.js's `finding(id, level, message, fix)`.
    pub fn new(id: &str, level: Level, message: impl Into<String>, fix: Option<String>) -> Self {
        Self {
            id: (!id.is_empty()).then(|| id.to_string()),
            component: None,
            level,
            message: message.into(),
            fix: fix.filter(|fix| !fix.is_empty()),
            details: Vec::new(),
            guide: None,
            from_server: false,
            sentence: None,
            unchecked_count: 0,
            server_checked_count: 0,
            covers: Vec::new(),
            is_reminder: false,
        }
    }

    /// With a fix to say.
    pub fn fix(id: &str, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(id, Level::Fix, message, Some(fix.into()))
    }

    /// Worth a look, with what to do.
    pub fn warn(id: &str, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(id, Level::Warn, message, Some(fix.into()))
    }

    /// What is fine.
    pub fn ok(id: &str, message: impl Into<String>) -> Self {
        Self::new(id, Level::Ok, message, None)
    }

    /// A note.
    pub fn note(id: &str, message: impl Into<String>) -> Self {
        Self::new(id, Level::Note, message, None)
    }

    /// The lines it prints as (DoctorOutput.js's `linesOf`).
    pub fn lines(&self) -> Vec<String> {
        let mark = match self.level {
            Level::Fix => STOP,
            Level::Ok => OK,
            Level::Note => NOTE,
            Level::Warn => WARN,
        };
        let mut lines = vec![format!("  {mark} {}", self.message)];
        for detail in &self.details {
            lines.push(format!("        {detail}"));
        }
        if let Some(fix) = &self.fix {
            lines.push(format!("      Fix: {fix}"));
        }
        if let Some(guide) = &self.guide {
            lines.push(format!("      Guide: {guide}"));
        }
        lines
    }

    /// Its lines, as one text.
    pub fn text(&self) -> String {
        self.lines().join("\n")
    }
}

fn count_of(findings: &[Finding], level: Level) -> usize {
    findings.iter().filter(|entry| entry.level == level).count()
}

fn things(count: usize) -> String {
    format!("{count} {}", if count == 1 { "thing" } else { "things" })
}

/// UncheckedChecks.js's `uncheckedSummaryOf`.
pub fn unchecked_summary_of(findings: &[Finding]) -> Option<String> {
    let count: usize = findings.iter().map(|entry| entry.unchecked_count).sum();
    if count == 0 {
        return None;
    }
    let checked = findings
        .iter()
        .find(|entry| entry.unchecked_count > 0)
        .map_or(0, |entry| entry.server_checked_count);
    Some(format!(
        "Nothing wrong found in {checked} of the server's {} checks; {count} could not run.",
        checked + count
    ))
}

/// DoctorOutput.js's `summaryOf`.
pub fn summary_of(findings: &[Finding]) -> String {
    let to_fix = count_of(findings, Level::Fix);
    let to_warn = count_of(findings, Level::Warn);
    match (to_fix, to_warn) {
        (0, 0) => {
            unchecked_summary_of(findings).unwrap_or_else(|| "Everything looks right.".to_string())
        }
        (0, _) => format!("Nothing to fix. {} worth a look.", things(to_warn)),
        (_, 0) => format!("{} to fix.", things(to_fix)),
        _ => format!("{} to fix, and {to_warn} worth a look.", things(to_fix)),
    }
}

/// DoctorReport.js's `quietLinesOf`: what --quiet prints, nothing when all is well.
pub fn quiet_lines_of(findings: &[Finding], summary: &str) -> Vec<String> {
    let attention: Vec<&Finding> = findings
        .iter()
        .filter(|entry| entry.level == Level::Fix)
        .chain(findings.iter().filter(|entry| entry.level == Level::Warn))
        .chain(
            findings
                .iter()
                .filter(|entry| entry.level == Level::Note && entry.unchecked_count > 0),
        )
        .collect();
    if attention.is_empty() {
        return Vec::new();
    }
    let mut lines = vec!["What needs attention on this server:".to_string()];
    lines.extend(attention.iter().map(|entry| entry.text()));
    lines.push(String::new());
    lines.push(summary.to_string());
    lines
}

/// DoctorReport.js's `reportIdOf`: an id as the report's pattern takes it.
pub fn report_id_of(id: &str) -> String {
    let is_kebab = !id.is_empty()
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        });
    if is_kebab {
        return id.to_string();
    }
    let lowered = id.to_lowercase();
    let mut out = String::new();
    let mut gap = false;
    for character in lowered.chars() {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(character);
        } else {
            gap = true;
        }
    }
    if out.is_empty() {
        "unidentified".to_string()
    } else {
        out
    }
}

/// A check the server could not run, as the report lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    /// Its id.
    pub id: String,
    /// "server" or "host".
    pub source: &'static str,
    /// What it is about.
    pub component: Option<String>,
    /// What the server said.
    pub title: String,
    /// What to do.
    pub fix: Option<String>,
}

/// Where the doctor looked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Target {
    /// "docker-compose".
    pub kind: &'static str,
    /// Kubernetes' context: none here.
    pub context: Option<String>,
    /// Kubernetes' namespace: none here.
    pub namespace: Option<String>,
    /// Helm's release: none here.
    pub release: Option<String>,
    /// The install's folder.
    pub folder: Option<String>,
    /// HOST in config.env.
    pub host: Option<String>,
}

/// A finding as the report lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportFinding {
    /// Its id.
    pub id: String,
    /// How much it matters.
    pub level: Level,
    /// "host" or "server".
    pub source: &'static str,
    /// What it is about.
    pub component: Option<String>,
    /// What it says: the server's sentence, or the message.
    pub title: String,
    /// What to do.
    pub fix: Option<String>,
    /// Lines under it.
    pub details: Vec<String>,
}

/// The JSON report (DoctorReport.schema.json, schemaVersion 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// 1.
    pub schema_version: u8,
    /// The doctor that ran.
    pub tool: &'static str,
    /// The release it came from.
    pub tool_version: Option<String>,
    /// The version the server says it runs.
    pub version: Option<String>,
    /// When, in UTC.
    pub checked_at: String,
    /// Where.
    pub target: Target,
    /// What it found.
    pub findings: Vec<ReportFinding>,
    /// What could not be checked.
    pub skipped: Vec<Skipped>,
    /// The summary line.
    pub summary: String,
    /// The exit code.
    pub exit_code: i32,
}

/// DoctorReport.js's `reportFindingOf`.
pub fn report_finding_of(entry: &Finding) -> ReportFinding {
    ReportFinding {
        id: report_id_of(entry.id.as_deref().unwrap_or_default()),
        level: entry.level,
        source: if entry.from_server { "server" } else { "host" },
        component: entry.component.clone(),
        title: entry
            .sentence
            .clone()
            .unwrap_or_else(|| entry.message.clone()),
        fix: entry.fix.clone(),
        details: entry.details.clone(),
    }
}

impl Report {
    /// The report as `JSON.stringify(report, null, 2)` prints it.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}
