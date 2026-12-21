//! What `oneuptime doctor` says of the server's own health
//! (`packages/CLI/Utils/ServerHealth.ts`, #12810), and the doctors of an
//! installation it runs (`packages/CLI/Utils/InstallationDoctor.ts`,
//! `Scripts/Install/OneDoctor.js`, #12819):
//!
//! - `--compose [folder]`: `npm run doctor`'s checks as the installation in
//!   that folder has them, its own `Scripts/Install/Doctor.js`, run with
//!   Node.js in the folder, so the doctor is always the one of the release
//!   installed there. Its output, JSON and exit code are npm run doctor's.
//! - `--kubernetes`: ou-ops' port of `KubernetesDoctor.js`, with kubectl
//!   found on the CLI's PATH.
//!
//! A run refused here, for an option of the other target or a folder with
//! no OneUptime in it, ends as theirs do: its finding, or with `--json` the
//! report of it, and exit 2.

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use chrono::Utc;
use ou_ops::console::Console;
use ou_ops::doctor::finding::{quiet_lines_of, report_finding_of, Finding, Report, Target};
use ou_ops::doctor::kubernetes::options_of;
use ou_ops::runner::{Command, Finished, Runner, SystemRunner};
use ou_ops::GUIDES_ORIGIN;
use serde_json::{Map, Value};

use crate::commands::{CliRuntime, DoctorArgs};
use crate::error::CliExitCode;
use crate::js_value::{js, JsValue};

/// A finding whose check could not run is "unchecked-" and the check (#12759).
const UNCHECKED_FINDING_PREFIX: &str = "unchecked-";
/// What the doctor says of an answer that lists no findings it can read.
const NO_ANSWER_DETAIL: &str = "The server's answer to /api/admin/health/doctor lists no findings the CLI can read, so it cannot tell how OneUptime is. Open OneUptime Health in the Admin Dashboard.";

/// One finding of the server's, as the doctor lists it and as `--json` has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerHealthFinding {
    /// The server's stable id: an InstallationHealthFindingId, or "setup-"
    /// and the setup step's id.
    pub id: String,
    /// "fix" or "warn".
    pub level: &'static str,
    /// What it is about: "PostgreSQL", "Email".
    pub title: String,
    /// What is wrong and why.
    pub sentence: String,
    /// How to fix it, in the server's words; none when a page is the fix.
    pub fix: Option<String>,
    /// Where it is fixed: a page of this server's Admin Dashboard, or a guide.
    pub link: Option<String>,
}

/// A check of the server's that could not run, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerHealthUnchecked {
    /// The check's id.
    pub check: String,
    /// What it checks.
    pub title: String,
    /// Why it could not run.
    pub sentence: String,
}

/// The server-health check of an answer to `GET /api/admin/health/doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerHealthVerdict {
    /// "pass", "warn" or "fail".
    pub status: &'static str,
    /// The check's line.
    pub detail: String,
    /// The server's findings.
    pub findings: Vec<ServerHealthFinding>,
    /// The server's checks that could not run.
    pub unchecked: Vec<ServerHealthUnchecked>,
}

impl ServerHealthVerdict {
    /// The doctor's `server-health` check, with each finding by its id, its keys in the order
    /// `oneuptime doctor --json` of Node's CLI wrote them.
    pub fn check(&self) -> JsValue {
        js!({
            "name": "server-health",
            "status": self.status,
            "detail": self.detail,
            "findings": self
                .findings
                .iter()
                .map(|finding| {
                    js!({
                        "id": finding.id,
                        "level": finding.level,
                        "title": finding.title,
                        "sentence": finding.sentence,
                        "fix": finding.fix,
                        "link": finding.link,
                    })
                })
                .collect::<Vec<_>>(),
            "unchecked": self
                .unchecked
                .iter()
                .map(|entry| {
                    js!({
                        "check": entry.check,
                        "title": entry.title,
                        "sentence": entry.sentence,
                    })
                })
                .collect::<Vec<_>>(),
        })
    }
}

fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map_or_else(String::new, |text| text.trim().to_string())
}

/// The origin of the OneUptime the CLI talks to, which the Admin
/// Dashboard's pages are on.
fn origin_of(api_url: &str) -> String {
    url::Url::parse(api_url).map_or_else(
        |_| api_url.trim_end_matches('/').to_string(),
        |url| url.origin().ascii_serialization(),
    )
}

/// `answeredPathOf`: a path the server's answer gives, "/admin/...".
fn answered_path_of(value: Option<&Value>) -> Option<String> {
    let text = text_of(value);
    text.starts_with('/').then_some(text)
}

/// `serverLinkOf`: where a finding is fixed: its Admin Dashboard page on
/// this OneUptime, else its guide.
fn link_of(entry: &Value, origin: &str) -> Option<String> {
    if let Some(admin) = answered_path_of(entry.get("adminPath")) {
        return Some(format!("{origin}{admin}"));
    }
    answered_path_of(entry.get("guidePath")).map(|guide| format!("{GUIDES_ORIGIN}{guide}"))
}

/// `readInstallationHealthAnswer`: the server's answer, or none when it is
/// not one: a proxy's page, or a server whose answer has no findings.
fn answer_of(data: &Value) -> Option<&Map<String, Value>> {
    let answer = data.as_object()?;
    answer
        .get("findings")
        .filter(|findings| findings.is_array())?;
    Some(answer)
}

fn listed<'a>(answer: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    answer
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `serverHealthFindingsOf`: the answer's findings the doctor lists, each
/// with a level of fix or warn, and words.
fn findings_of(answer: &Map<String, Value>, api_url: &str) -> Vec<ServerHealthFinding> {
    let origin = origin_of(api_url);
    listed(answer, "findings")
        .iter()
        .filter(|entry| entry.is_object())
        .filter_map(|entry| {
            let level = match text_of(entry.get("level")).as_str() {
                "fix" => "fix",
                "warn" => "warn",
                _ => return None,
            };
            let sentence = text_of(entry.get("sentence"));
            (!sentence.is_empty()).then(|| ServerHealthFinding {
                id: text_of(entry.get("id")),
                level,
                title: text_of(entry.get("title")),
                sentence,
                fix: Some(text_of(entry.get("fixSentence"))).filter(|fix| !fix.is_empty()),
                link: link_of(entry, &origin),
            })
        })
        .collect()
}

/// `serverHealthUncheckedOf`: the checks the answer says could not run and
/// are no finding of their own, as `npm run doctor` says them.
fn unchecked_of(answer: &Map<String, Value>) -> Vec<ServerHealthUnchecked> {
    let finding_ids: Vec<&str> = listed(answer, "findings")
        .iter()
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .collect();
    listed(answer, "unchecked")
        .iter()
        .filter(|entry| entry.is_object())
        .filter_map(|entry| {
            let check = text_of(entry.get("check"));
            let sentence = text_of(entry.get("sentence"));
            let own_finding = format!("{UNCHECKED_FINDING_PREFIX}{check}");
            if sentence.is_empty() || finding_ids.contains(&own_finding.as_str()) {
                return None;
            }
            let title = Some(text_of(entry.get("title")))
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| check.clone());
            Some(ServerHealthUnchecked {
                check,
                title,
                sentence,
            })
        })
        .collect()
}

fn count_of(count: usize, one: &str, other: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { other })
}

/// `serverHealthVerdictOf`: fail when a finding is to fix, warn when one is
/// worth a look or a check could not run, pass when the server found
/// nothing wrong. An answer that is not one warns: a doctor that cannot
/// tell says so.
pub fn server_health_verdict_of(data: &Value, api_url: &str) -> ServerHealthVerdict {
    let verdict = |status, detail, findings, unchecked| ServerHealthVerdict {
        status,
        detail,
        findings,
        unchecked,
    };
    let Some(answer) = answer_of(data) else {
        return verdict("warn", NO_ANSWER_DETAIL.to_string(), Vec::new(), Vec::new());
    };
    let findings = findings_of(answer, api_url);
    let unchecked = unchecked_of(answer);
    let to_fix = findings
        .iter()
        .filter(|finding| finding.level == "fix")
        .count();
    let worth_a_look = findings.len() - to_fix;
    let checked = listed(answer, "checked").len();
    let not_run = if unchecked.is_empty() {
        String::new()
    } else {
        format!(
            "; {} could not run",
            count_of(unchecked.len(), "check", "checks")
        )
    };
    if !findings.is_empty() {
        let mut counts = Vec::new();
        if to_fix > 0 {
            counts.push(format!(
                "{} to fix",
                count_of(to_fix, "finding", "findings")
            ));
        }
        if worth_a_look > 0 {
            counts.push(if to_fix > 0 {
                format!("{worth_a_look} worth a look")
            } else {
                format!(
                    "{} worth a look",
                    count_of(worth_a_look, "finding", "findings")
                )
            });
        }
        let status = if to_fix > 0 { "fail" } else { "warn" };
        let detail = format!("The server reports {}{not_run}.", counts.join(" and "));
        return verdict(status, detail, findings, unchecked);
    }
    if !unchecked.is_empty() {
        let detail = format!(
            "Nothing wrong found in {checked} of the server's {} checks; {} could not run.",
            checked + unchecked.len(),
            unchecked.len()
        );
        return verdict("warn", detail, findings, unchecked);
    }
    let detail = if checked > 0 {
        format!(
            "The server found nothing wrong in its {}.",
            count_of(checked, "check", "checks")
        )
    } else {
        "The server found nothing wrong.".to_string()
    };
    verdict("pass", detail, findings, unchecked)
}

/// `serverHealthLinesOf`: the lines the doctor prints under a check: each
/// of the server's findings and its fix, and each check that could not
/// run. None for a check that lists neither.
pub fn server_health_lines_of(check: &JsValue) -> Vec<String> {
    let entries = |key: &str| {
        check
            .get(key)
            .and_then(JsValue::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    let text = |entry: &JsValue, key: &str| {
        entry
            .get(key)
            .and_then(JsValue::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let mut lines = Vec::new();
    for finding in entries("findings") {
        let title = text(finding, "title");
        lines.push(format!(
            "    {}: {}{}",
            if text(finding, "level") == "fix" {
                "To fix"
            } else {
                "Worth a look"
            },
            if title.is_empty() {
                String::new()
            } else {
                format!("{title}: ")
            },
            text(finding, "sentence")
        ));
        let fix = [text(finding, "fix"), text(finding, "link")]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !fix.is_empty() {
            lines.push(format!("      Fix: {fix}"));
        }
    }
    for entry in entries("unchecked") {
        lines.push(format!(
            "    Not checked: {}: {}",
            text(entry, "title"),
            text(entry, "sentence")
        ));
    }
    lines
}

/// Where an installation keeps npm run doctor's checks, from its folder.
pub const COMPOSE_DOCTOR_FILE: &str = "Scripts/Install/Doctor.js";
/// The options of the Kubernetes doctor alone: npm run doctor would not read them.
const KUBERNETES_OPTIONS: [&str; 7] = [
    "-n",
    "--namespace",
    "-r",
    "--release",
    "--context",
    "--kube-context",
    "--component",
];
/// What a run that checks nothing ends with.
const NOTHING_CHECKED: &str = "Nothing could be checked.";

/// The options `oneuptime doctor` read for an installation's doctor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallationOptions {
    /// `--json` (or `-o json`).
    pub json: bool,
    /// `--quiet`.
    pub quiet: bool,
    /// `--all`.
    pub all: bool,
    /// `--logs`.
    pub logs: bool,
    /// `--fix`.
    pub fix: bool,
    /// `--yes`.
    pub yes: bool,
    /// `--bundle`.
    pub bundle: bool,
    /// `--since`.
    pub since: Option<String>,
    /// `--reference`.
    pub reference: Option<String>,
    /// `--namespace`.
    pub namespace: Option<String>,
    /// `--release`.
    pub release: Option<String>,
    /// The kubectl context: `--kube-context`, or for `--kubernetes` the CLI's `--context`.
    pub kube_context: Option<String>,
    /// `--component`.
    pub component: Option<String>,
}

impl InstallationOptions {
    /// The options of `args`, as the doctor of an installation takes them.
    pub fn of(args: &DoctorArgs, json: bool, quiet: bool) -> Self {
        Self {
            json,
            quiet,
            all: args.all,
            logs: args.logs,
            fix: args.fix,
            yes: args.yes,
            bundle: args.bundle,
            since: args.since.clone(),
            reference: args.reference.clone(),
            namespace: args.namespace.clone(),
            release: args.release.clone(),
            kube_context: args.kube_context.clone(),
            component: args.component.clone(),
        }
    }
}

/// `doctorTargetOf`'s refusal of an installation's option given with
/// neither `--compose` nor `--kubernetes`: the first one given.
pub fn installation_flag_of(args: &DoctorArgs) -> Option<&'static str> {
    [
        (args.namespace.is_some(), "--namespace"),
        (args.release.is_some(), "--release"),
        (args.kube_context.is_some(), "--kube-context"),
        (args.component.is_some(), "--component"),
        (args.all, "--all"),
        (args.logs, "--logs"),
        (args.since.is_some(), "--since"),
        (args.reference.is_some(), "--reference"),
        (args.fix, "--fix"),
        (args.yes, "--yes"),
        (args.bundle, "--bundle"),
    ]
    .into_iter()
    .find_map(|(given, flag)| given.then_some(flag))
}

/// `doctorArgvOf`: the command line of a target's doctor, from the options
/// the CLI read: every one given, so that the doctor of a target refuses
/// one it does not take, as it says, rather than the CLI dropping it.
/// `--json` wins over `--quiet`, as it does in both doctors.
pub fn doctor_argv_of(options: &InstallationOptions) -> Vec<String> {
    let mut argv: Vec<String> = Vec::new();
    if options.json {
        argv.push("--json".to_string());
    } else if options.quiet {
        argv.push("--quiet".to_string());
    }
    for (given, flag) in [
        (options.all, "--all"),
        (options.logs, "--logs"),
        (options.fix, "--fix"),
        (options.yes, "--yes"),
        (options.bundle, "--bundle"),
    ] {
        if given {
            argv.push(flag.to_string());
        }
    }
    for (value, flag) in [
        (&options.since, "--since"),
        (&options.reference, "--reference"),
        (&options.namespace, "--namespace"),
        (&options.release, "--release"),
        (&options.kube_context, "--context"),
        (&options.component, "--component"),
    ] {
        if let Some(value) = value {
            argv.push(flag.to_string());
            argv.push(value.clone());
        }
    }
    argv
}

/// The exit code of a doctor, as the CLI ends with it.
fn exit_code_of(code: i32) -> CliExitCode {
    match code {
        0 => CliExitCode::Success,
        2 => CliExitCode::AuthError,
        3 => CliExitCode::NotFound,
        _ => CliExitCode::GeneralError,
    }
}

/// `path.resolve`: `folder` from the current folder, without `.` and `..`.
fn resolved(folder: &str) -> PathBuf {
    let given = Path::new(folder);
    let absolute = if given.is_absolute() {
        given.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(given)
    };
    let mut path = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            other => path.push(other.as_os_str()),
        }
    }
    path
}

/// `refused`: a run that stops before its checks, on this finding: printed
/// as the doctors print one, the report of it with `--json`, and exit 2.
fn refused(entry: Finding, argv: &[String], folder: &Path) -> String {
    if argv.iter().any(|argument| argument == "--json") {
        let report = Report {
            schema_version: 1,
            tool: "oneuptime-doctor",
            tool_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            version: None,
            checked_at: Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            target: Target {
                kind: "docker-compose",
                context: None,
                namespace: None,
                release: None,
                folder: Some(folder.display().to_string()),
                host: None,
            },
            findings: vec![report_finding_of(&entry)],
            skipped: Vec::new(),
            summary: NOTHING_CHECKED.to_string(),
            exit_code: 2,
        };
        return report.to_json();
    }
    if argv.iter().any(|argument| argument == "--quiet") {
        return quiet_lines_of(&[entry], NOTHING_CHECKED).join("\n");
    }
    format!("{}\n\n{NOTHING_CHECKED}", entry.text())
}

/// The name Node.js gives the signal that ended a process.
#[cfg(unix)]
fn signal_name_of(status: &std::process::ExitStatus) -> String {
    match status.signal() {
        Some(1) => "SIGHUP".to_string(),
        Some(2) => "SIGINT".to_string(),
        Some(3) => "SIGQUIT".to_string(),
        Some(4) => "SIGILL".to_string(),
        Some(5) => "SIGTRAP".to_string(),
        Some(6) => "SIGABRT".to_string(),
        Some(8) => "SIGFPE".to_string(),
        Some(9) => "SIGKILL".to_string(),
        Some(11) => "SIGSEGV".to_string(),
        Some(13) => "SIGPIPE".to_string(),
        Some(14) => "SIGALRM".to_string(),
        Some(15) => "SIGTERM".to_string(),
        Some(number) => format!("signal {number}"),
        None => "a signal".to_string(),
    }
}

#[cfg(not(unix))]
fn signal_name_of(_status: &std::process::ExitStatus) -> String {
    "a signal".to_string()
}

/// `composeDoctor`: npm run doctor's checks of the installation in
/// `folder` (the current one when not given), with `argv` its options: the
/// folder's own `Scripts/Install/Doctor.js`, run with the `node` on the
/// CLI's PATH, in the folder. In a terminal it prints as it runs and asks
/// before each fix, as npm run doctor does; else what it printed is the
/// CLI's output.
pub fn compose_doctor(
    folder: Option<&str>,
    argv: &[String],
    runtime: &CliRuntime,
) -> (String, CliExitCode) {
    let folder = resolved(folder.filter(|folder| !folder.is_empty()).unwrap_or("."));
    let refuse = |entry: Finding| (refused(entry, argv, &folder), CliExitCode::AuthError);
    let misplaced = argv
        .iter()
        .map(|argument| argument.split('=').next().unwrap_or_default())
        .find(|name| KUBERNETES_OPTIONS.contains(name));
    if let Some(name) = misplaced {
        return refuse(Finding::fix(
            "doctor-option-invalid",
            format!("{name} says what to check on Kubernetes, so it goes with oneuptime doctor --kubernetes, not --compose."),
            "Run oneuptime doctor --compose without it, or oneuptime doctor --kubernetes with it.",
        ));
    }
    let doctor_file = folder.join(COMPOSE_DOCTOR_FILE);
    if !doctor_file.exists() {
        return refuse(Finding::fix(
            "compose-folder-missing",
            format!(
                "{} holds no OneUptime installed with Docker Compose: it has no {COMPOSE_DOCTOR_FILE}.",
                folder.display()
            ),
            "Run oneuptime doctor --compose with the folder OneUptime was installed in, where its config.env is, such as oneuptime doctor --compose /opt/oneuptime, or run it in that folder.",
        ));
    }
    let mut node = std::process::Command::new("node");
    node.arg(&doctor_file).args(argv).current_dir(&folder);
    if let Some(path) = runtime.env.get("PATH") {
        node.env("PATH", path);
    }
    let streaming = runtime.live_stdout.is_streaming();
    let ran = if streaming {
        // Its own output, as it prints it: in a terminal, in colour, asking before each fix.
        node.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .map(|status| (status, String::new()))
    } else {
        node.stdin(Stdio::null()).output().map(|output| {
            let said = String::from_utf8_lossy(&output.stderr);
            for line in said.lines().filter(|line| !line.is_empty()) {
                runtime.live_stderr.print(line);
            }
            let printed = String::from_utf8_lossy(&output.stdout)
                .trim_end_matches('\n')
                .to_string();
            (output.status, printed)
        })
    };
    let why = match ran {
        Ok((status, printed)) => match status.code() {
            Some(code) => return (printed, exit_code_of(code)),
            None => format!("it stopped on {}", signal_name_of(&status)),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "node is not on PATH".to_string()
        }
        Err(error) => error.to_string(),
    };
    (
        format!("The doctor in {} could not run ({why}).", folder.display()),
        CliExitCode::AuthError,
    )
}

/// The runner of the Kubernetes doctor's kubectl: this computer's, found on
/// the PATH of the CLI's environment.
#[derive(Debug, Clone, Default)]
pub struct PathRunner {
    path: Option<String>,
}

impl PathRunner {
    /// Runs commands found on `path`, or on this process's PATH when none.
    pub fn new(path: Option<&str>) -> Self {
        Self {
            path: path.map(str::to_string),
        }
    }
}

impl Runner for PathRunner {
    fn run(&self, command: &Command) -> Finished {
        match &self.path {
            Some(path) => SystemRunner.run(&command.clone().env("PATH", path)),
            None => SystemRunner.run(command),
        }
    }
}

/// `kubernetesDoctor`: the doctor of the Helm release kubectl reaches, with
/// `options` passed on as `oneuptime doctor` passes them. The kubectl
/// context is `--kube-context`, else the CLI's own `--context`, which names
/// the kubectl context here, as it does for kubectl and diagnose.sh.
pub async fn kubernetes_doctor(
    options: &InstallationOptions,
    global_context: Option<&str>,
    runtime: &CliRuntime,
) -> (String, CliExitCode) {
    let mut options = options.clone();
    options.kube_context = options
        .kube_context
        .take()
        .filter(|context| !context.is_empty())
        .or_else(|| global_context.map(str::to_string));
    let args = options_of(&doctor_argv_of(&options));
    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();
    let mut input = std::io::empty();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    let path_runner = PathRunner::new(runtime.env.get("PATH"));
    let runner: &dyn Runner = match &runtime.ops_runner {
        Some(shared) => shared.0.as_ref(),
        None => &path_runner,
    };
    let code = ou_ops::doctor::kubernetes::run(&args, &mut console, runner, Utc::now()).await;
    for line in String::from_utf8_lossy(&err).lines() {
        if !line.is_empty() {
            runtime.live_stderr.print(line);
        }
    }
    let printed = String::from_utf8_lossy(&out)
        .trim_end_matches('\n')
        .to_string();
    (printed, exit_code_of(code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_verdict_passes_only_when_the_server_found_nothing_wrong() {
        let api = "https://oneuptime.example.com/api/";
        let pass = server_health_verdict_of(
            &json!({ "findings": [], "checked": ["postgres", "clickhouse"] }),
            api,
        );
        assert_eq!(pass.status, "pass");
        assert_eq!(
            pass.detail,
            "The server found nothing wrong in its 2 checks."
        );
        assert_eq!(
            server_health_verdict_of(&json!({ "findings": [] }), api).detail,
            "The server found nothing wrong."
        );
        let unchecked = server_health_verdict_of(
            &json!({
                "findings": [],
                "checked": ["postgres"],
                "unchecked": [{ "check": "valkey", "sentence": " Valkey did not answer. " }],
            }),
            api,
        );
        assert_eq!(unchecked.status, "warn");
        assert_eq!(
            unchecked.detail,
            "Nothing wrong found in 1 of the server's 2 checks; 1 could not run."
        );
        assert_eq!(
            unchecked.unchecked,
            [ServerHealthUnchecked {
                check: "valkey".to_string(),
                title: "valkey".to_string(),
                sentence: "Valkey did not answer.".to_string(),
            }]
        );
        let worth_a_look = server_health_verdict_of(
            &json!({ "findings": [
                { "id": "a", "level": "warn", "sentence": "One." },
                { "id": "b", "level": "warn", "sentence": "Two.", "adminPath": "/admin/b" },
                { "id": "c", "level": "warn", "sentence": "" },
                { "id": "d", "level": "info", "sentence": "Four." },
            ] }),
            api,
        );
        assert_eq!(worth_a_look.status, "warn");
        assert_eq!(
            worth_a_look.detail,
            "The server reports 2 findings worth a look."
        );
        assert_eq!(
            worth_a_look.findings[1].link.as_deref(),
            Some("https://oneuptime.example.com/admin/b")
        );
        for not_an_answer in [json!(null), json!([]), json!({ "findings": {} })] {
            assert_eq!(
                server_health_verdict_of(&not_an_answer, api).detail,
                NO_ANSWER_DETAIL
            );
        }
    }

    #[test]
    fn the_command_line_of_a_doctor_has_every_option_given() {
        let options = InstallationOptions {
            json: true,
            quiet: true,
            all: true,
            bundle: true,
            since: Some("6h".to_string()),
            kube_context: Some("prod".to_string()),
            ..InstallationOptions::default()
        };
        assert_eq!(
            doctor_argv_of(&options),
            [
                "--json",
                "--all",
                "--bundle",
                "--since",
                "6h",
                "--context",
                "prod"
            ]
        );
        assert_eq!(
            doctor_argv_of(&InstallationOptions {
                quiet: true,
                ..InstallationOptions::default()
            }),
            ["--quiet"]
        );
    }

    #[test]
    fn exit_code_resolved_path_and_unix_signal_names() {
        assert_eq!(exit_code_of(0), CliExitCode::Success);
        assert_eq!(exit_code_of(2), CliExitCode::AuthError);
        assert_eq!(exit_code_of(3), CliExitCode::NotFound);
        assert_eq!(exit_code_of(99), CliExitCode::GeneralError);

        assert_eq!(resolved("/a/./b/../c"), PathBuf::from("/a/c"));
        let _ = PathRunner::new(None);

        #[cfg(unix)]
        {
            for (sig, expected) in [
                (1, "SIGHUP"),
                (2, "SIGINT"),
                (3, "SIGQUIT"),
                (4, "SIGILL"),
                (5, "SIGTRAP"),
                (6, "SIGABRT"),
                (8, "SIGFPE"),
                (9, "SIGKILL"),
                (11, "SIGSEGV"),
                (13, "SIGPIPE"),
                (14, "SIGALRM"),
                (15, "SIGTERM"),
                (30, "signal 30"),
            ] {
                let status = std::process::ExitStatus::from_raw(sig);
                assert_eq!(signal_name_of(&status), expected, "sig={sig}");
            }
            let normal = std::process::ExitStatus::from_raw(0);
            assert_eq!(signal_name_of(&normal), "a signal");
        }
    }

    #[cfg(unix)]
    mod on_this_computer {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        use std::sync::{Arc, Mutex};

        #[cfg(target_os = "linux")]
        use axum::extract::Path as UrlPath;
        #[cfg(target_os = "linux")]
        use axum::http::StatusCode;
        #[cfg(target_os = "linux")]
        use axum::routing::get;
        #[cfg(target_os = "linux")]
        use axum::Router;
        use ou_config::EnvSource;
        use serde_json::{json, Value};

        use crate::commands::{run_cli, CliRuntime, LiveStderr};
        use crate::doctor::{compose_doctor, PathRunner};
        use crate::error::CliExitCode;
        use ou_ops::runner::Runner as _;

        type TestResult = Result<(), Box<dyn std::error::Error>>;
        /// What the CLI said on standard error, line by line.
        type Said = Arc<Mutex<Vec<String>>>;

        fn args(words: &[&str]) -> Vec<String> {
            words.iter().map(|word| (*word).to_string()).collect()
        }

        fn quoted(text: &str) -> String {
            format!("'{}'", text.replace('\'', "'\\''"))
        }

        /// A program on PATH that answers each command line it is given, exactly, writes
        /// each down, and fails on any other. `check` is run first.
        fn fake_program(
            bin: &Path,
            name: &str,
            check: &str,
            answers: &[(&str, i32, &str, &str)],
        ) -> std::io::Result<()> {
            let log = bin.join(format!("{name}.log"));
            let mut script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\n{check}case \"$*\" in\n",
                quoted(&log.display().to_string())
            );
            for (line, code, out, err) in answers {
                script.push_str(&format!(
                    "  {})\n    printf '%s' {}\n    printf '%s' {} >&2\n    exit {code};;\n",
                    quoted(line),
                    quoted(out),
                    quoted(err)
                ));
            }
            script.push_str(&format!(
                "esac\nprintf 'unexpected {name} call: %s\\n' \"$*\" >&2\nexit 97\n"
            ));
            let program = bin.join(name);
            fs::write(&program, script)?;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
            Ok(())
        }

        /// The command lines `name` was run with, in order.
        fn calls(bin: &Path, name: &str) -> Vec<String> {
            fs::read_to_string(bin.join(format!("{name}.log")))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        /// The CLI's runtime, with only `bin` on PATH, keeping what it says on standard error.
        fn runtime_with(
            bin: &Path,
            home: &Path,
        ) -> Result<(CliRuntime, Said), Box<dyn std::error::Error>> {
            let env = EnvSource::from_pairs([
                ("PATH", bin.to_str().ok_or("not UTF-8")?),
                ("HOME", home.to_str().ok_or("not UTF-8")?),
            ]);
            let mut runtime = CliRuntime::from_process(env, false);
            let (live_stderr, said) = LiveStderr::kept();
            runtime.live_stderr = live_stderr;
            Ok((runtime, said))
        }

        /// A folder OneUptime was installed in with Docker Compose.
        fn installation() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
            let folder = tempfile::tempdir()?;
            fs::create_dir_all(folder.path().join("Scripts/Install"))?;
            fs::write(
                folder.path().join("Scripts/Install/Doctor.js"),
                "// npm run doctor\n",
            )?;
            Ok(folder)
        }

        #[tokio::test]
        async fn compose_runs_the_folders_own_doctor_in_it_with_every_option() -> TestResult {
            let (home, bin, installed) =
                (tempfile::tempdir()?, tempfile::tempdir()?, installation()?);
            let folder = fs::canonicalize(installed.path())?;
            let folder_text = folder.to_str().ok_or("not UTF-8")?;
            let doctor = format!("{folder_text}/Scripts/Install/Doctor.js");
            fake_program(
                bin.path(),
                "node",
                &format!(
                    "[ \"$(pwd -P)\" = {} ] || {{ printf 'ran in %s\\n' \"$(pwd -P)\" >&2; exit 96; }}\n",
                    quoted(folder_text)
                ),
                &[
                    (
                        &format!("{doctor} --all --logs --fix --yes --bundle --since 6h --reference abc123"),
                        1,
                        "  \u{2717} worker is exited (exit code 137)\n\n1 thing to fix.\n",
                        "Reading the logs of each service\n",
                    ),
                    (&format!("{doctor} --json"), 0, "{\"tool\":\"npm-run-doctor\"}\n", ""),
                    (&doctor, 2, "Could not write the bundle.\n", ""),
                ],
            )?;
            let (runtime, said) = runtime_with(bin.path(), home.path())?;

            let fixes = run_cli(
                &args(&[
                    "oneuptime",
                    "doctor",
                    "--compose",
                    folder_text,
                    "--all",
                    "--logs",
                    "--fix",
                    "--yes",
                    "--bundle",
                    "--since",
                    "6h",
                    "--reference",
                    "abc123",
                ]),
                &runtime,
            )
            .await;
            assert_eq!(fixes.exit_code, CliExitCode::GeneralError, "{fixes:?}");
            assert_eq!(
                fixes.stdout,
                "  \u{2717} worker is exited (exit code 137)\n\n1 thing to fix."
            );
            assert_eq!(
                said.lock().map(|lines| lines.clone()).unwrap_or_default(),
                ["Reading the logs of each service"]
            );

            // JSON only with --json, not because the output is not a terminal.
            let json = run_cli(
                &args(&["oneuptime", "doctor", "--compose", folder_text, "--json"]),
                &runtime,
            )
            .await;
            assert_eq!(json.exit_code, CliExitCode::Success);
            assert_eq!(json.stdout, "{\"tool\":\"npm-run-doctor\"}");
            let piped = run_cli(
                &args(&["oneuptime", "doctor", "--compose", folder_text]),
                &runtime,
            )
            .await;
            assert_eq!(piped.exit_code, CliExitCode::AuthError);
            assert_eq!(piped.stdout, "Could not write the bundle.");

            assert_eq!(
                calls(bin.path(), "node"),
                [
                    format!(
                        "{doctor} --all --logs --fix --yes --bundle --since 6h --reference abc123"
                    ),
                    format!("{doctor} --json"),
                    doctor.clone(),
                ]
            );
            Ok(())
        }

        #[tokio::test]
        async fn compose_refuses_a_kubernetes_option_and_a_folder_without_oneuptime() -> TestResult
        {
            let (home, bin, installed, empty) = (
                tempfile::tempdir()?,
                tempfile::tempdir()?,
                installation()?,
                tempfile::tempdir()?,
            );
            fake_program(bin.path(), "node", "", &[])?;
            let (runtime, _) = runtime_with(bin.path(), home.path())?;
            let folder = installed.path().to_str().ok_or("not UTF-8")?;
            let empty_folder = empty.path().to_str().ok_or("not UTF-8")?;

            let kubernetes = run_cli(
                &args(&[
                    "oneuptime",
                    "doctor",
                    "--compose",
                    folder,
                    "--namespace",
                    "ou",
                ]),
                &runtime,
            )
            .await;
            assert_eq!(kubernetes.exit_code, CliExitCode::AuthError);
            assert_eq!(
                kubernetes.stdout,
                "  \u{2717} --namespace says what to check on Kubernetes, so it goes with oneuptime doctor --kubernetes, not --compose.\n      Fix: Run oneuptime doctor --compose without it, or oneuptime doctor --kubernetes with it.\n\nNothing could be checked."
            );
            let context = run_cli(
                &args(&[
                    "oneuptime",
                    "doctor",
                    "--compose",
                    folder,
                    "--kube-context",
                    "prod",
                ]),
                &runtime,
            )
            .await;
            assert_eq!(context.exit_code, CliExitCode::AuthError);
            assert!(context
                .stdout
                .starts_with("  \u{2717} --context says what to check on Kubernetes"));

            let missing = format!(
                "  \u{2717} {empty_folder} holds no OneUptime installed with Docker Compose: it has no Scripts/Install/Doctor.js.\n      Fix: Run oneuptime doctor --compose with the folder OneUptime was installed in, where its config.env is, such as oneuptime doctor --compose /opt/oneuptime, or run it in that folder."
            );
            let human = run_cli(
                &args(&["oneuptime", "doctor", "--compose", empty_folder]),
                &runtime,
            )
            .await;
            assert_eq!(human.exit_code, CliExitCode::AuthError);
            assert_eq!(
                human.stdout,
                format!("{missing}\n\nNothing could be checked.")
            );
            let quiet = run_cli(
                &args(&["oneuptime", "--quiet", "doctor", "--compose", empty_folder]),
                &runtime,
            )
            .await;
            assert_eq!(quiet.exit_code, CliExitCode::AuthError);
            assert_eq!(
                quiet.stdout,
                format!(
                    "What needs attention on this server:\n{missing}\n\nNothing could be checked."
                )
            );
            let json = run_cli(
                &args(&["oneuptime", "doctor", "--compose", empty_folder, "--json"]),
                &runtime,
            )
            .await;
            assert_eq!(json.exit_code, CliExitCode::AuthError);
            let report: Value = serde_json::from_str(&json.stdout)?;
            assert_eq!(report["tool"], "oneuptime-doctor");
            assert_eq!(
                report["target"],
                json!({
                    "kind": "docker-compose",
                    "context": null,
                    "namespace": null,
                    "release": null,
                    "folder": empty_folder,
                    "host": null,
                })
            );
            assert_eq!(report["findings"][0]["id"], "compose-folder-missing");
            assert_eq!(report["findings"][0]["level"], "fix");
            assert_eq!(report["skipped"], json!([]));
            assert_eq!(report["summary"], "Nothing could be checked.");
            assert_eq!(report["exitCode"], 2);
            assert!(calls(bin.path(), "node").is_empty());
            Ok(())
        }

        #[tokio::test]
        async fn compose_says_so_when_node_is_not_on_path() -> TestResult {
            let (home, bin, installed) =
                (tempfile::tempdir()?, tempfile::tempdir()?, installation()?);
            let (runtime, _) = runtime_with(bin.path(), home.path())?;
            let folder = installed.path().to_str().ok_or("not UTF-8")?;
            let out = run_cli(
                &args(&["oneuptime", "doctor", "--compose", folder]),
                &runtime,
            )
            .await;
            assert_eq!(out.exit_code, CliExitCode::AuthError);
            assert_eq!(
                out.stdout,
                format!("The doctor in {folder} could not run (node is not on PATH).")
            );
            Ok(())
        }

        #[tokio::test]
        async fn an_installations_option_needs_compose_or_kubernetes() -> TestResult {
            let (home, bin) = (tempfile::tempdir()?, tempfile::tempdir()?);
            let (runtime, _) = runtime_with(bin.path(), home.path())?;
            let since = run_cli(&args(&["oneuptime", "doctor", "--since", "1h"]), &runtime).await;
            assert_eq!(since.exit_code, CliExitCode::GeneralError);
            assert!(
                since.stderr.contains("--since is for checking an installation: give --compose (Docker Compose) or --kubernetes with it."),
                "{since:?}"
            );
            let both = run_cli(
                &args(&["oneuptime", "doctor", "--compose", "--kubernetes"]),
                &runtime,
            )
            .await;
            assert_eq!(both.exit_code, CliExitCode::GeneralError);
            assert!(
                both.stderr.contains(
                    "--compose and --kubernetes check different installations: give one of them."
                ),
                "{both:?}"
            );
            Ok(())
        }

        #[tokio::test]
        async fn kubernetes_refuses_a_docker_compose_option_before_running_kubectl() -> TestResult {
            let (home, bin) = (tempfile::tempdir()?, tempfile::tempdir()?);
            fake_program(bin.path(), "kubectl", "", &[])?;
            let (runtime, _) = runtime_with(bin.path(), home.path())?;
            let out = run_cli(
                &args(&["oneuptime", "doctor", "--kubernetes", "--fix"]),
                &runtime,
            )
            .await;
            assert_eq!(out.exit_code, CliExitCode::AuthError);
            assert_eq!(
                out.stdout,
                "  \u{2717} --fix is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes.\n      Fix: Run oneuptime doctor --kubernetes without it.\n\nNothing could be checked."
            );
            assert!(calls(bin.path(), "kubectl").is_empty());
            Ok(())
        }

        /// The access checks every run makes in namespace `ou` of context `prod`.
        fn access_answers() -> Vec<(&'static str, i32, &'static str, &'static str)> {
            vec![
                ("version --client=true --output=json", 0, "{}", ""),
                (
                    "--context prod get --raw /version --request-timeout=10s",
                    0,
                    "{}",
                    "",
                ),
                ("--context prod auth can-i list pods -n ou", 0, "yes\n", ""),
                (
                    "--context prod auth can-i create pods --subresource=exec -n ou",
                    0,
                    "yes\n",
                    "",
                ),
                (
                    "--context prod auth can-i get pods --subresource=log -n ou",
                    0,
                    "yes\n",
                    "",
                ),
                (
                    "--context prod auth can-i list events -n ou",
                    0,
                    "yes\n",
                    "",
                ),
                (
                    "--context prod auth can-i list persistentvolumeclaims -n ou",
                    0,
                    "yes\n",
                    "",
                ),
            ]
        }

        #[tokio::test]
        async fn kubernetes_uses_the_clis_context_and_reports_what_it_could_not_read() -> TestResult
        {
            let (home, bin) = (tempfile::tempdir()?, tempfile::tempdir()?);
            let pods = json!({"items": [{
                "metadata": {"name": "ou-worker-0", "labels": {"appname": "oneuptime", "app": "ou-worker"}},
                "spec": {"nodeName": "node-1"},
                "status": {
                    "phase": "Running",
                    "conditions": [{"type": "Ready", "status": "True"}],
                    "containerStatuses": [{"name": "ou-worker", "restartCount": 0, "state": {"running": {}}}]
                }
            }]})
            .to_string();
            let mut answers = access_answers();
            answers.extend([
                ("--context prod -n ou get pods -o json", 0, pods.as_str(), ""),
                ("--context prod -n ou get events -o json", 0, r#"{"items":[]}"#, ""),
                (
                    "--context prod get nodes -o json",
                    1,
                    "",
                    "Error from server (Forbidden): nodes is forbidden: User \"dev\" cannot list resource \"nodes\" in API group \"\" at the cluster scope\n",
                ),
                (
                    "--context prod -n ou get jobs -l app=ou-migrate -o json",
                    1,
                    "",
                    "error: You must be logged in to the server (the server has asked for the client to provide credentials)\n",
                ),
                ("--context prod -n ou get pvc -o json", 0, r#"{"items":[]}"#, ""),
                (
                    "--context prod -n ou get hpa -o json",
                    1,
                    "",
                    "Error from server (Forbidden): horizontalpodautoscalers.autoscaling is forbidden: User \"dev\" cannot list resource \"horizontalpodautoscalers\" in API group \"autoscaling\" in the namespace \"ou\"\n",
                ),
                (
                    "--context prod -n ou get configmap ou-chart-findings -o json",
                    1,
                    "",
                    "Error from server (NotFound): configmaps \"ou-chart-findings\" not found\n",
                ),
                // No gateway Service (nginx.enabled: false): no OTLP over gRPC port to check.
                (
                    "--context prod -n ou get service ou-nginx -o json",
                    1,
                    "",
                    "Error from server (NotFound): services \"ou-nginx\" not found\n",
                ),
            ]);
            fake_program(bin.path(), "kubectl", "", &answers)?;
            let (runtime, _) = runtime_with(bin.path(), home.path())?;

            let out = run_cli(
                &args(&[
                    "oneuptime",
                    "--context",
                    "prod",
                    "doctor",
                    "--kubernetes",
                    "-n",
                    "ou",
                    "-r",
                    "ou",
                    "--json",
                ]),
                &runtime,
            )
            .await;
            assert_eq!(out.exit_code, CliExitCode::GeneralError, "{out:?}");
            let report: Value = serde_json::from_str(&out.stdout)?;
            assert_eq!(report["target"]["context"], "prod");
            let ids = |key: &str| -> Vec<String> {
                report[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| entry["id"].as_str().map(str::to_string))
                    .collect()
            };
            assert_eq!(
                ids("findings"),
                [
                    "nodes-unchecked",
                    "chart-configuration-unread",
                    "app-pod-missing"
                ]
            );
            assert_eq!(
                ids("skipped"),
                ["migrate-jobs-unchecked", "access-autoscalers-refused"]
            );
            assert_eq!(
                report["findings"][2],
                json!({
                    "id": "app-pod-missing",
                    "level": "fix",
                    "source": "host",
                    "component": "app",
                    "title": "No app pod is running, so OneUptime cannot say how it is",
                    "fix": "kubectl -n ou describe pod -l app=ou-app, and read its events and logs.",
                    "details": [],
                })
            );
            assert_eq!(
                report["skipped"][1]["title"],
                "Kubernetes does not let you list HorizontalPodAutoscalers in namespace ou (Error from server (Forbidden): horizontalpodautoscalers.autoscaling is forbidden: User \"dev\" cannot list resource \"horizontalpodautoscalers\" in API group \"autoscaling\" in the namespace \"ou\"), so these were not checked: the HorizontalPodAutoscalers"
            );
            let mut expected: Vec<String> = answers
                .iter()
                .map(|(line, ..)| (*line).to_string())
                .collect();
            expected.retain(|line| !line.contains(" exec "));
            assert_eq!(calls(bin.path(), "kubectl"), expected);
            Ok(())
        }

        #[tokio::test]
        async fn kubernetes_exits_2_when_oneuptime_could_not_run_in_the_app_pod() -> TestResult {
            let (home, bin) = (tempfile::tempdir()?, tempfile::tempdir()?);
            let pods = json!({"items": [{
                "metadata": {"name": "ou-app-0", "labels": {"appname": "oneuptime", "app": "ou-app"}},
                "status": {
                    "phase": "Running",
                    "conditions": [{"type": "Ready", "status": "True"}],
                    "containerStatuses": [{"name": "ou-app", "restartCount": 0, "state": {"running": {}}}]
                }
            }]})
            .to_string();
            let mut answers = access_answers();
            answers.extend([
                (
                    "--context prod -n ou get pods -o json",
                    0,
                    pods.as_str(),
                    "",
                ),
                (
                    "--context prod -n ou get events -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get jobs -l app=ou-migrate -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get pvc -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get hpa -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get configmap ou-chart-findings -o json",
                    0,
                    r#"{"data":{"findings.txt":""}}"#,
                    "",
                ),
                (
                    "--context prod -n ou exec ou-app-0 -- oneuptime in-container doctor",
                    1,
                    "",
                    "error: unable to upgrade connection: container not found (\"ou-app\")\n",
                ),
                // No gateway Service (nginx.enabled: false): no OTLP over gRPC port to check.
                (
                    "--context prod -n ou get service ou-nginx -o json",
                    1,
                    "",
                    "Error from server (NotFound): services \"ou-nginx\" not found\n",
                ),
            ]);
            fake_program(bin.path(), "kubectl", "", &answers)?;
            let (runtime, _) = runtime_with(bin.path(), home.path())?;

            let out = run_cli(
                &args(&[
                    "oneuptime",
                    "doctor",
                    "--kubernetes",
                    "-n",
                    "ou",
                    "--kube-context",
                    "prod",
                ]),
                &runtime,
            )
            .await;
            assert_eq!(out.exit_code, CliExitCode::AuthError, "{out:?}");
            assert_eq!(
                out.stdout,
                "Checking OneUptime on Kubernetes: namespace ou, release ou, context prod.\n  ! Could not run oneuptime in the app pod ou-app-0, whose app container is not running (error: unable to upgrade connection: container not found (\"ou-app\")), so OneUptime could not say how its databases, migrations, queues and setup are\n      Fix: Read why the app container is not running or not ready: kubectl -n ou describe pod ou-app-0, and its log, kubectl -n ou logs ou-app-0 -c ou-app --previous (the run before its last restart). A crash-looping pod's own finding quotes the error it ended with. Then run oneuptime doctor --kubernetes again.\n  \u{2022} No migrate Job: Kubernetes deletes it a day after it finishes (migrate.ttlSecondsAfterFinished).\n\nNothing to fix. 1 thing worth a look.\nThe Kubernetes guide has more: https://oneuptime.com/docs/installation/kubernetes#troubleshooting"
            );
            assert_eq!(
                calls(bin.path(), "kubectl"),
                answers
                    .iter()
                    .map(|(line, ..)| (*line).to_string())
                    .collect::<Vec<_>>()
            );
            Ok(())
        }

        // The address must not read as loopback to the doctor, so it listens on
        // 127.0.0.2, which only Linux routes to this computer without setup. A stand-in, as
        // the proof it must answer comes from the fake in-pod doctor, not from a server.
        #[cfg(target_os = "linux")]
        #[tokio::test]
        async fn kubernetes_checks_the_address_people_open_from_this_computer() -> TestResult {
            let proof = format!("{}.{}", "a1".repeat(16), "b2".repeat(32));
            let expected_proof = proof.clone();
            let address = Router::new().route(
                "/status-page-api/custom-domain-readiness/{proof}",
                get(move |UrlPath(given): UrlPath<String>| {
                    let expected = expected_proof.clone();
                    async move {
                        if given == expected {
                            StatusCode::OK
                        } else {
                            StatusCode::NOT_FOUND
                        }
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.2:0").await?;
            let host = listener.local_addr()?.to_string();
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, address).await;
            });

            let (home, bin) = (tempfile::tempdir()?, tempfile::tempdir()?);
            let pods = json!({"items": [{
                "metadata": {"name": "ou-app-0", "labels": {"appname": "oneuptime", "app": "ou-app"}},
                "spec": {"containers": [{"name": "ou-app", "env": [{"name": "HOST", "value": host}, {"name": "HTTP_PROTOCOL", "value": "http"}]}]},
                "status": {
                    "phase": "Running",
                    "conditions": [{"type": "Ready", "status": "True"}],
                    "containerStatuses": [{"name": "ou-app", "restartCount": 0, "state": {"running": {}}}]
                }
            }]})
            .to_string();
            let body = json!({
                "findings": [],
                "checked": ["queue-workers"],
                "version": {"current": "18.7.0"},
                "addressProof": proof,
            })
            .to_string();
            let answer = format!(
                "oneuptime-doctor-answer:{}\n",
                json!({ "status": 200, "body": body })
            );
            let mut answers = access_answers();
            answers.extend([
                (
                    "--context prod -n ou get pods -o json",
                    0,
                    pods.as_str(),
                    "",
                ),
                (
                    "--context prod -n ou get events -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get jobs -l app=ou-migrate -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get pvc -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get hpa -o json",
                    0,
                    r#"{"items":[]}"#,
                    "",
                ),
                (
                    "--context prod -n ou get configmap ou-chart-findings -o json",
                    0,
                    r#"{"data":{"findings.txt":""}}"#,
                    "",
                ),
                (
                    "--context prod -n ou exec ou-app-0 -- oneuptime in-container doctor",
                    0,
                    answer.as_str(),
                    "",
                ),
                // No gateway Service (nginx.enabled: false): no OTLP over gRPC port to check.
                (
                    "--context prod -n ou get service ou-nginx -o json",
                    1,
                    "",
                    "Error from server (NotFound): services \"ou-nginx\" not found\n",
                ),
            ]);
            fake_program(bin.path(), "kubectl", "", &answers)?;
            let (runtime, _) = runtime_with(bin.path(), home.path())?;

            let out = run_cli(
                &args(&[
                    "oneuptime",
                    "--context",
                    "prod",
                    "doctor",
                    "--kubernetes",
                    "-n",
                    "ou",
                    "--all",
                ]),
                &runtime,
            )
            .await;
            server.abort();
            assert_eq!(out.exit_code, CliExitCode::Success, "{out:?}");
            assert_eq!(
                out.stdout,
                format!(
                    "Checking OneUptime on Kubernetes: namespace ou, release ou, context prod.\n  \u{2022} No migrate Job: Kubernetes deletes it a day after it finishes (migrate.ttlSecondsAfterFinished).\n  \u{2713} The chart found nothing wrong with your values when it last rendered them.\n  \u{2713} PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.\n  \u{2713} OneUptime 18.7.0.\n  \u{2713} From this computer, http://{host} reaches this OneUptime.\n\nEverything looks right."
                )
            );
            Ok(())
        }

        #[cfg(unix)]
        #[test]
        fn compose_doctor_streaming_signal_and_path_runner_default(
        ) -> Result<(), Box<dyn std::error::Error>> {
            let dir = tempfile::tempdir()?;
            let bin = tempfile::tempdir()?;
            std::fs::create_dir_all(dir.path().join("Scripts/Install"))?;
            std::fs::write(dir.path().join("Scripts/Install/Doctor.js"), "// stub\n")?;

            // Fake `node` that prints nothing and exits 0 (streaming path)
            let ok_node = bin.path().join("node");
            std::fs::write(&ok_node, "#!/bin/sh\nexit 0\n")?;
            let mut perms = std::fs::metadata(&ok_node)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&ok_node, perms)?;

            let (mut rt, _) = runtime_with(bin.path(), dir.path())?;
            rt.live_stdout = crate::commands::LiveStdout::streaming();
            let (out, code) = compose_doctor(dir.path().to_str(), &[], &rt);
            assert_eq!(code, CliExitCode::Success);
            assert!(out.is_empty());

            // Fake `node` killed by signal -> reports "it stopped on SIGKILL"
            std::fs::write(&ok_node, "#!/bin/sh\nkill -9 $$\n")?;
            let (rt2, _) = runtime_with(bin.path(), dir.path())?;
            let (sig_out, sig_code) = compose_doctor(dir.path().to_str(), &[], &rt2);
            assert_eq!(sig_code, CliExitCode::AuthError);
            assert!(sig_out.contains("it stopped on SIGKILL"), "got: {sig_out}");

            // PathRunner with None runs using the process's own PATH
            let pr = PathRunner::new(None);
            let res = pr.run(&ou_ops::runner::Command::new(
                "true",
                std::iter::empty::<&str>(),
            ));
            assert_eq!(res.status, Some(0));
            rt2.live_stderr.print("");
            Ok(())
        }
    }
}
