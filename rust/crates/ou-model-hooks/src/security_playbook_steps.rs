//! A security playbook's steps, read into their clean shape when it is saved (Node's
//! `Types/SecurityPlaybook/SecurityPlaybookStep` and `SecurityPlaybookStepCondition`).
//!
//! - Each step is of an action a playbook can run, with an id of its own and only the settings
//!   its action has: text trimmed, ids checked for shape, anything else dropped. What a run could
//!   not carry out is refused, naming the step and saying what to change. Whether an id names a
//!   record of the project is the project check's to say.
//! - A step may wait on the result of earlier steps ([`RunIf`]): only of one before it, only on a
//!   result that step can have, on its failure only where it carries on past one, and never on a
//!   step that stops the run ([`assert_step_conditions`]).
//! - A playbook's block ends by itself: a playbook runs on its own, on every case it matches, and
//!   only a person keeps a block until someone lifts it ([`assert_blocks_expire`]).
//! - A webhook's CA certificate is a certificate, and never a private key, which everyone who may
//!   read the playbook could read ([`assert_webhook_certificates_parse`]).

use crate::js;
use ou_config::each_once;
use ou_db_pg::{relation_id, DbError};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// The most steps a playbook may have (`SECURITY_PLAYBOOK_MAX_STEPS`).
pub const SECURITY_PLAYBOOK_MAX_STEPS: usize = 25;

/// The longest note, message or announcement a step writes (`SECURITY_PLAYBOOK_NOTE_MAX_LENGTH`).
pub const NOTE_MAX_LENGTH: usize = 10_000;

/// The most tasks one step adds (`SECURITY_PLAYBOOK_MAX_TASKS_PER_STEP`).
pub const MAX_TASKS_PER_STEP: usize = 20;

/// The longest task (`SECURITY_PLAYBOOK_TASK_MAX_LENGTH`).
pub const TASK_MAX_LENGTH: usize = 500;

/// How far back an entity's activity is looked up, in hours (`ENTITY_ACTIVITY_LOOKBACK_*`).
pub const ACTIVITY_LOOKBACK_HOURS: std::ops::RangeInclusive<i64> = 1..=720;

/// How far back, when a step does not say.
pub const ACTIVITY_LOOKBACK_DEFAULT_HOURS: i64 = 24;

/// The longest announcement title (`ANNOUNCEMENT_TITLE_MAX_LENGTH`).
pub const ANNOUNCEMENT_TITLE_MAX_LENGTH: usize = 100;

/// The longest reason a run stops for (`SECURITY_PLAYBOOK_STOP_REASON_MAX_LENGTH`).
pub const STOP_REASON_MAX_LENGTH: usize = 500;

/// The most results one step waits on (`SECURITY_PLAYBOOK_MAX_CONDITIONS_PER_STEP`).
pub const MAX_CONDITIONS_PER_STEP: usize = 5;

/// The longest step id a condition keeps.
const MAX_STEP_ID_LENGTH: usize = 100;

/// The longest CA certificate a step keeps (`HTTP_STEP_CA_CERTIFICATE_MAX_LENGTH`).
const CA_CERTIFICATE_MAX_LENGTH: usize = 64 * 1024;

/// The verdicts a closed case takes (`SecurityCaseVerdict`).
pub const SECURITY_CASE_VERDICTS: [&str; 4] = [
    "True Positive",
    "Benign Positive",
    "False Positive",
    "Undetermined",
];

/// What a playbook's action is to the steps' rules (`SecurityPlaybookActionDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaybookAction {
    /// Its type, as a step names it.
    pub action: &'static str,
    /// What the step list calls it.
    pub title: &'static str,
    /// Whether it cuts somebody or something off, and so waits for approval.
    pub is_disruptive: bool,
    /// The connected product it acts through, for those that act on one.
    pub connection_provider: Option<&'static str>,
}

/// A result of a step another waits on (`SecurityPlaybookStepOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// It succeeded.
    Succeeded,
    /// It failed.
    Failed,
    /// A step that looks something up found it.
    Found,
    /// ...or found nothing.
    FoundNothing,
}

impl StepOutcome {
    const ALL: [Self; 4] = [
        Self::Succeeded,
        Self::Failed,
        Self::Found,
        Self::FoundNothing,
    ];

    /// As a step stores it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Found => "Found",
            Self::FoundNothing => "Found Nothing",
        }
    }
}

/// An earlier step's result a step waits on (`SecurityPlaybookStepCondition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCondition {
    /// The earlier step.
    pub step_id: String,
    /// Which result of it.
    pub outcome: StepOutcome,
}

impl StepCondition {
    fn to_value(&self) -> Value {
        json!({ "stepId": self.step_id, "outcome": self.outcome.as_str() })
    }
}

/// When a step runs (`SecurityPlaybookStepRunIf`): after one result, or after several - all of
/// them, or any one. A step without it always runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunIf {
    /// The results it waits on, at least one, none twice.
    pub conditions: Vec<StepCondition>,
    /// Whether any one of them is enough.
    pub any: bool,
}

impl RunIf {
    fn to_value(&self) -> Value {
        match self.conditions.as_slice() {
            [only] => only.to_value(),
            several => json!({
                "match": if self.any { "Any" } else { "All" },
                "conditions": several.iter().map(StepCondition::to_value).collect::<Vec<_>>(),
            }),
        }
    }
}

/// A playbook's step in its clean shape (`SecurityPlaybookStep`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybookStep {
    /// Its own id, which later steps' conditions name.
    pub id: String,
    /// What it does.
    pub action: &'static PlaybookAction,
    /// The action's settings, and nothing else.
    pub config: Map<String, Value>,
    /// Whether the run stops before it for a person to approve it.
    pub requires_approval: bool,
    /// Whether the run goes on when it fails.
    pub continue_on_failure: bool,
    /// Whether it runs only once threat intel matched something of the case.
    pub only_if_threat_intel_matched: bool,
    /// The earlier results it waits on.
    pub run_if: Option<RunIf>,
    /// Who let a containment step run without approval, and when.
    pub approval_turned_off: Option<Map<String, Value>>,
}

impl PlaybookStep {
    /// The step as it is stored.
    pub fn to_value(&self) -> Value {
        let mut step = Map::from_iter([
            ("id".to_string(), json!(self.id)),
            ("action".to_string(), json!(self.action.action)),
            ("config".to_string(), Value::Object(self.config.clone())),
            (
                "requiresApproval".to_string(),
                json!(self.requires_approval),
            ),
            (
                "continueOnFailure".to_string(),
                json!(self.continue_on_failure),
            ),
            (
                "onlyIfThreatIntelMatched".to_string(),
                json!(self.only_if_threat_intel_matched),
            ),
        ]);
        if let Some(run_if) = &self.run_if {
            step.insert("runIf".to_string(), run_if.to_value());
        }
        if let Some(stamp) = &self.approval_turned_off {
            step.insert(
                "approvalTurnedOff".to_string(),
                Value::Object(stamp.clone()),
            );
        }
        Value::Object(step)
    }

    /// The results the step can have for one after it to wait on
    /// (`getSecurityPlaybookStepOutcomes`).
    fn outcomes(&self) -> Vec<StepOutcome> {
        if self.action.action == STOP_RUN {
            return Vec::new();
        }
        let mut outcomes = if looks_something_up(self.action) {
            vec![StepOutcome::Found, StepOutcome::FoundNothing]
        } else {
            vec![StepOutcome::Succeeded]
        };
        if self.continue_on_failure {
            outcomes.push(StepOutcome::Failed);
        }
        outcomes
    }

    /// Whether a person has to approve the step before it runs (`doesStepNeedApproval`): one that
    /// says so, and one that cuts somebody or something off whose approval no Security Admin
    /// turned off.
    pub fn needs_approval(&self) -> bool {
        self.requires_approval || (self.action.is_disruptive && self.approval_turned_off.is_none())
    }

    /// What the step does, and in brackets when it runs and what it waits for, `steps` being the
    /// playbook's.
    fn in_words(&self, steps: &[Self]) -> String {
        let mut notes = Vec::new();
        if let Some(run_if) = &self.run_if {
            let clauses: Vec<String> = run_if
                .conditions
                .iter()
                .filter_map(|condition| {
                    let (at, waited_on) = steps
                        .iter()
                        .enumerate()
                        .find(|(_, step)| step.id == condition.step_id)?;
                    let outcome = outcome_in_words(waited_on.action, condition.outcome);
                    Some(format!("step {} {outcome}", at + 1))
                })
                .collect();
            if !clauses.is_empty() {
                let joined = clauses.join(if run_if.any { " or " } else { " and " });
                notes.push(format!("only if {joined}"));
            }
        }
        if self.action.action == STOP_RUN {
            let reason = read_text(&self.config, "reason");
            if !reason.is_empty() {
                notes.push(format!("because: {reason}"));
            }
        }
        if self.only_if_threat_intel_matched {
            notes.push("only if threat intel matched".to_string());
        }
        if self.needs_approval() {
            notes.push("needs approval".to_string());
        }
        if notes.is_empty() {
            self.action.title.to_string()
        } else {
            format!("{} ({})", self.action.title, notes.join("; "))
        }
    }
}

/// A result of a step that does `action`, in a few words: "succeeded", "found a known-bad entity"
/// (`describeSecurityPlaybookStepOutcome`).
fn outcome_in_words(action: &PlaybookAction, outcome: StepOutcome) -> &'static str {
    match (outcome, action.action) {
        (StepOutcome::Succeeded, _) => "succeeded",
        (StepOutcome::Failed, _) => "failed",
        (StepOutcome::Found, "Check Threat Intel") => "found a known-bad entity",
        (StepOutcome::Found, "Look Up Entity Activity") => "found activity",
        (StepOutcome::Found, _) => "found something",
        (StepOutcome::FoundNothing, "Check Threat Intel") => "found nothing known-bad",
        (StepOutcome::FoundNothing, "Look Up Entity Activity") => "found no activity",
        (StepOutcome::FoundNothing, _) => "found nothing",
    }
}

/// A playbook's steps in a line, for a model to weigh (`describePlaybookSteps`): "Check entities
/// against threat intel, then Suspend the user (only if step 1 found a known-bad entity; needs
/// approval)".
pub fn steps_in_words(steps: &[PlaybookStep]) -> String {
    steps
        .iter()
        .map(|step| step.in_words(steps))
        .collect::<Vec<_>>()
        .join(", then ")
}

/// The action that stops the run.
pub const STOP_RUN: &str = "Stop Run";

/// Whether an action finds something or finds nothing (`getSecurityPlaybookFinds`).
fn looks_something_up(action: &PlaybookAction) -> bool {
    matches!(
        action.action,
        "Check Threat Intel" | "Look Up Entity Activity"
    )
}

fn bad(message: String) -> DbError {
    DbError::BadData(message)
}

/// `Step <n> (<title>)`, as a refusal names a step (`stepLabel`).
pub fn step_label(index: usize, action: &PlaybookAction) -> String {
    format!("Step {} ({})", index + 1, action.title)
}

/// `readObject`: `value` when it is an object, else an empty one.
fn read_object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// A setting's text, trimmed; empty for one that is none (`readText`).
pub fn read_text(config: &Map<String, Value>, key: &str) -> String {
    config
        .get(key)
        .and_then(Value::as_str)
        .map(|text| js::trim(text).to_string())
        .unwrap_or_default()
}

/// Whether `id` is an id as Node takes one (`ObjectID.isValidUUID`).
pub fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// What somebody typed where an id belongs, as a refusal repeats it.
fn quoted(typed: &str) -> String {
    format!("\"{}\"", js::refused_value(typed))
}

/// The ids in a list that somebody sends, each once and in small letters. What is empty names
/// nothing. Else the first entry that is no id, quoted: it is refused and not left out, because
/// nobody would miss it, and a playbook without its only rule starts on the cases of every rule.
pub(crate) fn named_ids(value: Option<&Value>) -> Result<Vec<String>, String> {
    let mut ids: Vec<String> = Vec::new();
    for item in value.and_then(Value::as_array).into_iter().flatten() {
        let named = match item {
            Value::Null => continue,
            Value::String(text) => js::trim(text).to_string(),
            other => relation_id::read(other).unwrap_or_else(|| other.to_string()),
        };
        if named.is_empty() {
            continue;
        }
        if !is_valid_uuid(&named) {
            return Err(quoted(&named));
        }
        ids.push(named.to_ascii_lowercase());
    }
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    Ok(ids)
}

/// The well-formed ids a stored list holds, each once (`readIdList`).
pub fn read_ids(value: Option<&Value>) -> Vec<String> {
    let items = value.and_then(Value::as_array).into_iter().flatten();
    let ids = items
        .filter_map(|item| item.as_str().map(js::trim))
        .filter(|id| is_valid_uuid(id));
    each_once(ids).into_iter().map(str::to_string).collect()
}

/// An id a step cannot run without (`requireId`).
fn require_id(
    config: &Map<String, Value>,
    key: &str,
    label: &str,
    what: &str,
) -> Result<Value, DbError> {
    let id = read_text(config, key);
    if is_valid_uuid(&id) {
        Ok(Value::String(id))
    } else {
        Err(bad(format!("{label}: choose {what}.")))
    }
}

/// Text no longer than a step may write.
fn at_most(text: &str, most: usize, label: &str, what: &str) -> Result<(), DbError> {
    if js::length(text) > most {
        return Err(bad(format!(
            "{label}: {what} is longer than {most} characters."
        )));
    }
    Ok(())
}

/// The tasks of an Add tasks step: a list, or text with one a line, each trimmed, without
/// empty lines or the same task twice (`readTaskLines`).
fn read_tasks(value: Option<&Value>) -> Vec<String> {
    let lines: Vec<&str> = match value {
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text.split('\n').collect(),
        _ => Vec::new(),
    };
    let tasks = lines
        .into_iter()
        .map(js::trim)
        .filter(|task| !task.is_empty());
    each_once(tasks).into_iter().map(str::to_string).collect()
}

/// An http(s) URL with a host: what a webhook step can post to (`WEBHOOK_URL`).
fn is_webhook_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let Some(rest) = ["https://", "http://"]
        .iter()
        .find_map(|scheme| lower.starts_with(scheme).then(|| &url[scheme.len()..]))
    else {
        return false;
    };
    rest.chars()
        .next()
        .is_some_and(|first| !matches!(first, '/' | '?' | '#'))
        && !rest.chars().any(js::is_space)
}

/// What is wrong with a CA certificate a step holds, in the words after the step's label
/// (`SEND_WEBHOOK_CA_CERTIFICATE_MESSAGES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CertificateProblem {
    NotACertificate,
    PrivateKey,
    TooLong,
}

impl CertificateProblem {
    const fn words(self) -> &'static str {
        match self {
            Self::NotACertificate => "the CA certificate is not a certificate in PEM. Paste the CA's certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----",
            Self::PrivateKey => "the CA certificate holds a private key, where everyone who may read this playbook could read it. Paste only the certificate, and keep the key on the server",
            Self::TooLong => "the CA certificate is longer than 64 KB. Paste only the certificate of the CA that signed the server's certificate",
        }
    }
}

/// Whether the text holds the first line of a private key in PEM (`PEM_PRIVATE_KEY_LINE`).
fn holds_private_key(pem: &str) -> bool {
    pem.match_indices("-----BEGIN ").any(|(at, begin)| {
        let rest = &pem[at + begin.len()..];
        rest.find("-----").is_some_and(|end| {
            let name = &rest[..end];
            name.ends_with("PRIVATE KEY")
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' ')
        })
    })
}

/// Each certificate in PEM the text holds (`getCaCertificateBlocks`).
fn certificate_blocks(pem: &str) -> Vec<&str> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut blocks = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let from = &rest[start..];
        let Some(end) = from[BEGIN.len()..].find(END) else {
            break;
        };
        let length = BEGIN.len() + end + END.len();
        blocks.push(&from[..length]);
        rest = &from[length..];
    }
    blocks
}

/// `getCaCertificatePemShapeProblem`.
fn certificate_shape_problem(pem: &str) -> Option<CertificateProblem> {
    if holds_private_key(pem) {
        Some(CertificateProblem::PrivateKey)
    } else if js::length(pem) > CA_CERTIFICATE_MAX_LENGTH {
        Some(CertificateProblem::TooLong)
    } else if certificate_blocks(pem).is_empty() {
        Some(CertificateProblem::NotACertificate)
    } else {
        None
    }
}

/// A Send Webhook step's certificate settings as a save keeps them
/// (`readWebhookCertificateConfig`): the switch only when exactly true, and the certificate only
/// while it is one. While the switch is on the certificate is not used, so only what must never
/// be kept in a step is refused then: a private key.
fn read_certificate_settings(
    config: &Map<String, Value>,
    label: &str,
) -> Result<Map<String, Value>, DbError> {
    let skips_checks = match config.get("allowSelfSignedCertificates") {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => {
            return Err(bad(format!(
                "{label}: set allowSelfSignedCertificates to true to skip the server's certificate checks, or to false to keep them."
            )))
        }
    };
    let certificate = match config.get("caCertificate") {
        None | Some(Value::Null) => "",
        Some(Value::String(text)) => js::trim(text),
        Some(_) => {
            return Err(bad(format!(
                "{label}: set caCertificate to the CA's certificate in PEM, or leave it out."
            )))
        }
    };
    let problem = (!certificate.is_empty())
        .then(|| certificate_shape_problem(certificate))
        .flatten();
    if let Some(problem) = problem {
        if problem == CertificateProblem::PrivateKey || !skips_checks {
            return Err(bad(format!("{label}: {}.", problem.words())));
        }
    }
    let mut kept = Map::new();
    if skips_checks {
        kept.insert("allowSelfSignedCertificates".to_string(), json!(true));
    }
    if !certificate.is_empty() && problem.is_none() {
        kept.insert("caCertificate".to_string(), json!(certificate));
    }
    Ok(kept)
}

/// How long a block lasts (`SecurityBlockDuration`).
const BLOCK_DURATIONS: [&str; 5] = [
    "OneHour",
    "OneDay",
    "SevenDays",
    "ThirtyDays",
    BLOCK_UNTIL_LIFTED,
];

/// A block that never ends by itself.
const BLOCK_UNTIL_LIFTED: &str = "UntilLifted";

/// The settings an action keeps, cleaned (`normalizeSecurityPlaybookStepConfig`).
fn clean_config(
    action: &PlaybookAction,
    raw: &Map<String, Value>,
    label: &str,
) -> Result<Map<String, Value>, DbError> {
    let mut config = Map::new();
    let mut keep = |key: &str, value: Value| {
        config.insert(key.to_string(), value);
    };
    let not_an_id =
        |typed: &str, what: &str| bad(format!("{label}: {typed} is not the ID of {what}."));
    let optional_id = |key: &str, what: &str| {
        let id = read_text(raw, key);
        if id.is_empty() {
            Ok(None)
        } else if is_valid_uuid(&id) {
            Ok(Some(Value::String(id)))
        } else {
            Err(not_an_id(&quoted(&id), what))
        }
    };
    let ids =
        |key: &str, what: &str| named_ids(raw.get(key)).map_err(|typed| not_an_id(&typed, what));
    match action.action {
        "Assign Case" => {
            let user = optional_id("userId", "a user")?;
            let team = optional_id("teamId", "a team")?;
            if user.is_none() && team.is_none() {
                return Err(bad(format!("{label}: choose a user, a team, or both.")));
            }
            user.into_iter().for_each(|id| keep("userId", id));
            team.into_iter().for_each(|id| keep("teamId", id));
        }
        "Set Case Priority" => {
            keep(
                "priorityId",
                require_id(raw, "priorityId", label, "a priority")?,
            );
        }
        "Set Case Status" => {
            keep("statusId", require_id(raw, "statusId", label, "a status")?);
            // Whether the status closes a case, and so needs it, is the project's list's to say.
            let verdict = read_text(raw, "verdict");
            if SECURITY_CASE_VERDICTS.contains(&verdict.as_str()) {
                keep("verdict", json!(verdict));
            }
        }
        "Add Case Note" => {
            let note = read_text(raw, "note");
            if note.is_empty() {
                return Err(bad(format!("{label}: write the note.")));
            }
            at_most(&note, NOTE_MAX_LENGTH, label, "the note")?;
            keep("note", json!(note));
        }
        "Add Case Labels" => {
            let labels = ids("labelIds", "a label")?;
            if labels.is_empty() {
                return Err(bad(format!("{label}: choose at least one label.")));
            }
            keep("labelIds", json!(labels));
        }
        "Add Case Tasks" => {
            let tasks = read_tasks(raw.get("tasks"));
            if tasks.is_empty() {
                return Err(bad(format!("{label}: write at least one task.")));
            }
            if tasks.len() > MAX_TASKS_PER_STEP {
                return Err(bad(format!(
                    "{label}: a step adds at most {MAX_TASKS_PER_STEP} tasks; this one has {}.",
                    tasks.len()
                )));
            }
            if tasks.iter().any(|task| js::length(task) > TASK_MAX_LENGTH) {
                return Err(bad(format!(
                    "{label}: a task can be at most {TASK_MAX_LENGTH} characters. Keep each to a line."
                )));
            }
            keep("tasks", json!(tasks));
            optional_id("assigneeUserId", "a user")?
                .into_iter()
                .for_each(|id| keep("assigneeUserId", id));
        }
        "Check Threat Intel" => {
            optional_id("raisePriorityToId", "a priority")?
                .into_iter()
                .for_each(|id| keep("raisePriorityToId", id));
        }
        "Look Up Entity Activity" => {
            let asked = match raw.get("lookbackInHours") {
                Some(Value::Number(hours)) => hours.as_f64(),
                Some(Value::String(hours)) if !js::trim(hours).is_empty() => {
                    js::trim(hours).parse().ok()
                }
                _ => Some(ACTIVITY_LOOKBACK_DEFAULT_HOURS as f64),
            };
            let hours = asked
                .filter(|hours| hours.fract() == 0.0)
                .map(|hours| hours as i64)
                .filter(|hours| ACTIVITY_LOOKBACK_HOURS.contains(hours))
                .ok_or_else(|| {
                    bad(format!(
                        "{label}: look back a whole number of hours, {} to {}.",
                        ACTIVITY_LOOKBACK_HOURS.start(),
                        ACTIVITY_LOOKBACK_HOURS.end()
                    ))
                })?;
            keep("lookbackInHours", json!(hours));
        }
        "Email People" => {
            let users = ids("userIds", "a user")?;
            let teams = ids("teamIds", "a team")?;
            if users.is_empty() && teams.is_empty() {
                return Err(bad(format!("{label}: choose who to email.")));
            }
            let message = read_text(raw, "message");
            at_most(&message, NOTE_MAX_LENGTH, label, "the message")?;
            keep("userIds", json!(users));
            keep("teamIds", json!(teams));
            if !message.is_empty() {
                keep("message", json!(message));
            }
        }
        "Notify Data Store Owners" => {
            let message = read_text(raw, "message");
            at_most(&message, NOTE_MAX_LENGTH, label, "the message")?;
            if !message.is_empty() {
                keep("message", json!(message));
            }
        }
        "Post to Slack" | "Post to Microsoft Teams" => {
            let channel = read_text(raw, "channelName");
            let channel = channel.strip_prefix('#').unwrap_or(&channel);
            if channel.is_empty() {
                return Err(bad(format!("{label}: name the channel to post to.")));
            }
            let message = read_text(raw, "message");
            at_most(&message, NOTE_MAX_LENGTH, label, "the message")?;
            keep("channelName", json!(channel));
            // A Microsoft Teams channel is named within a team.
            if action.action == "Post to Microsoft Teams" {
                let team = read_text(raw, "microsoftTeamsTeamId");
                if team.is_empty() {
                    return Err(bad(format!("{label}: choose the team the channel is in.")));
                }
                keep("microsoftTeamsTeamId", json!(team));
            }
            if !message.is_empty() {
                keep("message", json!(message));
            }
        }
        "Page On-Call" => keep(
            "onCallPolicyId",
            require_id(raw, "onCallPolicyId", label, "the on-call policy to run")?,
        ),
        "Declare Incident" => keep(
            "incidentSeverityId",
            require_id(raw, "incidentSeverityId", label, "the incident's severity")?,
        ),
        "Send Webhook" => {
            let url = read_text(raw, "url");
            if !is_webhook_url(&url) {
                return Err(bad(format!(
                    "{label}: enter the URL to send to, starting with https:// or http://."
                )));
            }
            keep("url", json!(url));
            for (key, value) in read_certificate_settings(raw, label)? {
                keep(&key, value);
            }
        }
        "Run Workflow" => keep(
            "workflowId",
            require_id(raw, "workflowId", label, "the workflow to run")?,
        ),
        "Run Runbook" => keep(
            "runbookId",
            require_id(raw, "runbookId", label, "the runbook to run")?,
        ),
        "Post Status Page Announcement" => {
            let pages = ids("statusPageIds", "a status page")?;
            let title = read_text(raw, "announcementTitle");
            let description = read_text(raw, "announcementDescription");
            if pages.is_empty() {
                return Err(bad(format!("{label}: choose the status pages to post on.")));
            }
            if title.is_empty() {
                return Err(bad(format!("{label}: write the announcement's title.")));
            }
            at_most(&title, ANNOUNCEMENT_TITLE_MAX_LENGTH, label, "the title")?;
            if description.is_empty() {
                return Err(bad(format!("{label}: write what the announcement says.")));
            }
            at_most(&description, NOTE_MAX_LENGTH, label, "the announcement")?;
            keep("statusPageIds", json!(pages));
            keep("announcementTitle", json!(title));
            keep("announcementDescription", json!(description));
            keep(
                "notifySubscribers",
                json!(raw.get("notifySubscribers") == Some(&Value::Bool(true))),
            );
        }
        STOP_RUN => {
            let reason = read_text(raw, "reason");
            if js::length(&reason) > STOP_REASON_MAX_LENGTH {
                return Err(bad(format!(
                    "{label}: say why it stops in at most {STOP_REASON_MAX_LENGTH} characters."
                )));
            }
            if !reason.is_empty() {
                keep("reason", json!(reason));
            }
        }
        "Block Address" => {
            let (block, duration) = (read_text(raw, "blockAction"), read_text(raw, "duration"));
            if !matches!(block.as_str(), "" | "Block" | "Challenge") {
                return Err(bad(format!("{label}: choose Block or Challenge.")));
            }
            if !duration.is_empty() && !BLOCK_DURATIONS.contains(&duration.as_str()) {
                return Err(bad(format!(
                    "{label}: choose how long the block lasts: 1 hour, 24 hours, 7 days or 30 days."
                )));
            }
            let or = |text: String, fallback: &str| {
                if text.is_empty() {
                    fallback.to_string()
                } else {
                    text
                }
            };
            keep("blockAction", json!(or(block, "Block")));
            keep("duration", json!(or(duration, "OneDay")));
        }
        _ if action.connection_provider.is_some() => {
            keep(
                "connectionId",
                require_id(raw, "connectionId", label, "the connection to act through")?,
            );
            if action.action == "Isolate Defender Device" {
                let isolation = match read_text(raw, "isolationType").as_str() {
                    "Selective" => "Selective",
                    _ => "Full",
                };
                keep("isolationType", json!(isolation));
            }
        }
        // Nothing to set: each reads what it acts on from the case.
        _ => {}
    }
    Ok(config)
}

/// One result a step waits on, or none for an empty one (`readOneCondition`).
fn read_one_condition(value: &Value, label: &str) -> Result<Option<StepCondition>, DbError> {
    let is_nothing = |value: Option<&Value>| match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(_) => false,
    };
    if is_nothing(Some(value)) {
        return Ok(None);
    }
    let Some(record) = value.as_object() else {
        return Err(unreadable_condition(label));
    };
    let step_id = read_text(record, "stepId");
    let outcome = record.get("outcome");
    if step_id.is_empty() && is_nothing(outcome) {
        return Ok(None);
    }
    if step_id.is_empty() || js::length(&step_id) > MAX_STEP_ID_LENGTH {
        return Err(bad(format!(
            "{label}: choose the earlier step it runs after."
        )));
    }
    let outcome = outcome
        .and_then(Value::as_str)
        .and_then(|named| {
            StepOutcome::ALL
                .into_iter()
                .find(|known| known.as_str() == named)
        })
        .ok_or_else(|| {
            bad(format!(
                "{label}: choose which result of the earlier step it runs after."
            ))
        })?;
    Ok(Some(StepCondition { step_id, outcome }))
}

fn unreadable_condition(label: &str) -> DbError {
    bad(format!(
        "{label}: when it runs is not something a playbook can read. Choose again when it runs."
    ))
}

/// When a step runs, as it is sent (`readSecurityPlaybookStepCondition`): one result, or
/// several with whether all or any of them is waited on, none kept twice.
fn read_run_if(value: Option<&Value>, label: &str) -> Result<Option<RunIf>, DbError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(items) = value.get("conditions") else {
        return Ok(read_one_condition(value, label)?.map(|condition| RunIf {
            conditions: vec![condition],
            any: false,
        }));
    };
    let Some(items) = items.as_array() else {
        return Err(unreadable_condition(label));
    };
    let any = match value.get("match") {
        None | Some(Value::Null) => false,
        Some(Value::String(matches)) if matches == "All" => false,
        Some(Value::String(matches)) if matches == "Any" => true,
        Some(_) => {
            return Err(bad(format!(
            "{label}: choose whether it runs after all of the results it waits on, or any one of them."
        )))
        }
    };
    let mut conditions: Vec<StepCondition> = Vec::new();
    for item in items {
        if let Some(condition) = read_one_condition(item, label)? {
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }
        if conditions.len() > MAX_CONDITIONS_PER_STEP {
            return Err(bad(format!(
                "{label}: a step waits on at most {MAX_CONDITIONS_PER_STEP} results of earlier steps."
            )));
        }
    }
    Ok((!conditions.is_empty()).then_some(RunIf { conditions, any }))
}

/// `readApprovalTurnedOff`: who let a step run without approval, and when, as a step holds it.
fn read_approval_turned_off(value: Option<&Value>) -> Option<Map<String, Value>> {
    let record = read_object(value);
    let at = record
        .get("at")
        .and_then(Value::as_str)
        .filter(|at| !at.is_empty())?;
    let mut stamp = Map::new();
    if let Some(by) = record
        .get("byUserId")
        .and_then(Value::as_str)
        .filter(|by| is_valid_uuid(by))
    {
        stamp.insert("byUserId".to_string(), json!(by));
    }
    stamp.insert("at".to_string(), json!(at));
    Some(stamp)
}

/// Reads a playbook's steps from what was stored or posted - a list, or the JSON text of one -
/// into clean steps (`parseSecurityPlaybookSteps`), of the actions `action_named` knows. A
/// containment step needs approval unless it says false outright; whether it may say so is the
/// hooks' to decide.
pub fn parse_steps(
    value: Option<&Value>,
    action_named: impl Fn(&str) -> Option<&'static PlaybookAction>,
) -> Result<Vec<PlaybookStep>, DbError> {
    let parsed;
    let raw = match value {
        None => return Ok(Vec::new()),
        Some(Value::String(text)) => {
            let text = js::trim(text);
            if text.is_empty() {
                return Ok(Vec::new());
            }
            parsed = serde_json::from_str::<Value>(text)
                .map_err(|_| bad("Playbook steps are not valid JSON.".to_string()))?;
            &parsed
        }
        Some(other) => other,
    };
    let items = match raw {
        Value::Null => return Ok(Vec::new()),
        Value::Array(items) => items,
        _ => return Err(bad("Playbook steps must be a list.".to_string())),
    };
    if items.len() > SECURITY_PLAYBOOK_MAX_STEPS {
        return Err(bad(format!(
            "A playbook can have at most {SECURITY_PLAYBOOK_MAX_STEPS} steps."
        )));
    }
    let mut steps: Vec<PlaybookStep> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let step = read_object(Some(item));
        let named = step.get("action").and_then(Value::as_str);
        let Some(action) = named.and_then(&action_named) else {
            let named = match step.get("action") {
                Some(Value::String(text)) => text.clone(),
                None | Some(Value::Null) => String::new(),
                Some(other) => other.to_string(),
            };
            return Err(bad(format!(
                "Step {}: \"{named}\" is not an action a playbook can run.",
                index + 1
            )));
        };
        let label = step_label(index, action);
        let mut id = read_text(&step, "id");
        if id.is_empty() || steps.iter().any(|known| known.id == id) {
            id = Uuid::new_v4().to_string();
        }
        // A step that stops the run does nothing to approve, and cannot fail.
        let stops_the_run = action.action == STOP_RUN;
        let asks_approval = step.get("requiresApproval");
        let requires_approval = if stops_the_run {
            false
        } else if action.is_disruptive {
            asks_approval != Some(&Value::Bool(false))
        } else {
            asks_approval == Some(&Value::Bool(true))
        };
        let approval_turned_off = (action.is_disruptive && !requires_approval)
            .then(|| read_approval_turned_off(step.get("approvalTurnedOff")))
            .flatten();
        let run_if = read_run_if(step.get("runIf"), &label)?;
        let config = clean_config(action, &read_object(step.get("config")), &label)?;
        steps.push(PlaybookStep {
            id,
            action,
            config,
            requires_approval,
            continue_on_failure: !stops_the_run
                && step.get("continueOnFailure") == Some(&Value::Bool(true)),
            only_if_threat_intel_matched: step.get("onlyIfThreatIntelMatched")
                == Some(&Value::Bool(true)),
            run_if,
            approval_turned_off,
        });
    }
    Ok(steps)
}

/// The branching rule across the whole list (`assertSecurityPlaybookStepConditions`), for every
/// result a step waits on; and a Stop step that always runs is the last.
pub fn assert_step_conditions(steps: &[PlaybookStep]) -> Result<(), DbError> {
    for (index, step) in steps.iter().enumerate() {
        let label = step_label(index, step.action);
        let conditions = step
            .run_if
            .as_ref()
            .map(|run_if| run_if.conditions.as_slice())
            .unwrap_or_default();
        for condition in conditions {
            assert_step_condition(steps, index, &label, condition)?;
        }
        if step.action.action == STOP_RUN
            && conditions.is_empty()
            && !step.only_if_threat_intel_matched
            && index + 1 < steps.len()
        {
            return Err(bad(format!(
                "{label}: it always stops the run, so the steps after it would never run. Make it run only after an earlier step's result, or move it to the end."
            )));
        }
        // Waiting on all of two results of one step is waiting on what never happens.
        let waits_on_any = step.run_if.as_ref().is_some_and(|run_if| run_if.any);
        let clash = conditions.iter().find(|condition| {
            conditions.iter().any(|other| {
                other.step_id == condition.step_id && other.outcome != condition.outcome
            })
        });
        if let Some(clash) = clash.filter(|_| !waits_on_any) {
            let waited_on = steps
                .iter()
                .position(|candidate| candidate.id == clash.step_id)
                .map_or(0, |at| at + 1);
            return Err(bad(format!(
                "{label}: it waits on two results of step {waited_on}, which one run never has together. Choose one of them, or run it when any of its results happened."
            )));
        }
    }
    Ok(())
}

/// One result a step waits on (`assertStepCondition`).
fn assert_step_condition(
    steps: &[PlaybookStep],
    index: usize,
    label: &str,
    condition: &StepCondition,
) -> Result<(), DbError> {
    let Some(waited_on) = steps
        .iter()
        .position(|candidate| candidate.id == condition.step_id)
    else {
        return Err(bad(format!(
            "{label}: the step it runs after is no longer in the playbook. Choose again when it runs."
        )));
    };
    let number = waited_on + 1;
    if waited_on >= index {
        return Err(bad(if waited_on == index {
            format!("{label}: a step cannot run after its own result. Choose an earlier step.")
        } else {
            format!("{label}: it runs after step {number}, which comes after it. Move it below step {number}, or choose again when it runs.")
        }));
    }
    let earlier = &steps[waited_on];
    let title = earlier.action.title;
    if earlier.action.action == STOP_RUN {
        return Err(bad(format!(
            "{label}: step {number} ({title}) ends the run when it runs, so no step after it can wait on it. Choose another step."
        )));
    }
    if condition.outcome == StepOutcome::Failed && !earlier.continue_on_failure {
        return Err(bad(format!(
            "{label}: it runs only if step {number} ({title}) fails, but a failed step {number} stops the run. Turn on Carry On If It Fails for step {number}, or choose again when this step runs."
        )));
    }
    if !earlier.outcomes().contains(&condition.outcome) {
        return Err(bad(if looks_something_up(earlier.action) {
            format!("{label}: step {number} ({title}) looks something up, so it finds something or finds nothing. Choose one of those.")
        } else {
            format!("{label}: step {number} ({title}) does not look anything up, so it can only succeed or fail. Choose one of those.")
        }));
    }
    Ok(())
}

/// A playbook's block always ends by itself (`assertPlaybookBlocksExpire`).
pub fn assert_blocks_expire(steps: &[PlaybookStep]) -> Result<(), DbError> {
    let until_lifted = steps.iter().enumerate().find(|(_, step)| {
        step.action.action == "Block Address"
            && read_text(&step.config, "duration") == BLOCK_UNTIL_LIFTED
    });
    match until_lifted {
        Some((index, step)) => Err(bad(format!(
            "{}: a playbook's block expires. Choose 1 hour, 24 hours, 7 days or 30 days.",
            step_label(index, step.action)
        ))),
        None => Ok(()),
    }
}

/// Every certificate a Send Webhook step trusts is one (`assertSendWebhookCertificatesParse`):
/// text of a certificate's shape that is not one would fail the step on the very certificate it
/// was meant to trust.
pub fn assert_webhook_certificates_parse(steps: &[PlaybookStep]) -> Result<(), DbError> {
    for (index, step) in steps.iter().enumerate() {
        let certificate = read_text(&step.config, "caCertificate");
        let skips_checks = step.config.get("allowSelfSignedCertificates") == Some(&json!(true));
        if step.action.action != "Send Webhook" || certificate.is_empty() || skips_checks {
            continue;
        }
        if !certificate_blocks(&certificate)
            .into_iter()
            .all(ou_http_kit::tls::is_certificate_pem)
        {
            return Err(bad(format!(
                "{}: {}.",
                step_label(index, step.action),
                CertificateProblem::NotACertificate.words()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_playbook::{playbook_action, PLAYBOOK_ACTIONS};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ID: &str = "0d5bb6a1-0f3c-4c9e-9d0a-5a0b6f1f2c3d";

    fn parse(steps: Value) -> Result<Vec<PlaybookStep>, DbError> {
        parse_steps(Some(&steps), playbook_action)
    }

    fn one(action: &str, config: Value) -> Value {
        json!([{ "id": "one", "action": action, "config": config }])
    }

    /// The steps a save stores, or the words it is refused with.
    fn saved(steps: Value) -> Result<Value, String> {
        let checked = || -> Result<Value, DbError> {
            let steps = parse(steps)?;
            assert_step_conditions(&steps)?;
            assert_blocks_expire(&steps)?;
            assert_webhook_certificates_parse(&steps)?;
            Ok(steps.iter().map(PlaybookStep::to_value).collect())
        };
        checked().map_err(|err| err.to_string())
    }

    #[test]
    fn a_step_keeps_only_its_actions_settings_cleaned() -> TestResult {
        let long = "x".repeat(NOTE_MAX_LENGTH);
        for (action, sent, kept) in [
            (
                "Assign Case",
                json!({ "userId": format!(" {ID} "), "teamId": " ", "other": 1 }),
                json!({ "userId": ID }),
            ),
            (
                "Email People",
                json!({ "userIds": [format!(" {ID} "), "", null, ID.to_uppercase()], "teamIds": "" }),
                json!({ "userIds": [ID], "teamIds": [] }),
            ),
            (
                "Add Case Tasks",
                json!({ "tasks": " Call the owner \n\nCall the owner\nKeep the disk" }),
                json!({ "tasks": ["Call the owner", "Keep the disk"] }),
            ),
            (
                "Add Case Note",
                json!({ "note": long }),
                json!({ "note": long }),
            ),
            (
                "Look Up Entity Activity",
                json!({ "lookbackInHours": "48" }),
                json!({ "lookbackInHours": 48 }),
            ),
            (
                "Look Up Entity Activity",
                json!({}),
                json!({ "lookbackInHours": 24 }),
            ),
            (
                "Post to Slack",
                json!({ "channelName": "#security", "message": " " }),
                json!({ "channelName": "security" }),
            ),
            (
                "Isolate Defender Device",
                json!({ "connectionId": ID, "isolationType": "Some" }),
                json!({ "connectionId": ID, "isolationType": "Full" }),
            ),
            (
                "Block Address",
                json!({}),
                json!({ "blockAction": "Block", "duration": "OneDay" }),
            ),
            (
                "Send Webhook",
                json!({ "url": "https://hooks.example.com/a", "allowSelfSignedCertificates": false }),
                json!({ "url": "https://hooks.example.com/a" }),
            ),
            ("Preserve Evidence", json!({ "why": "because" }), json!({})),
        ] {
            let steps = saved(one(action, sent))?;
            assert_eq!(steps[0]["config"], kept, "{action}");
            assert_eq!(steps[0]["continueOnFailure"], json!(false));
            assert_eq!(steps[0].get("runIf"), None);
        }
        // Text of a list is read as one, and each step gets an id of its own.
        let steps = parse(json!(
            r#"[{"action":"Fix With AI","id":"a"},{"action":"Fix With AI","id":"a"}]"#
        ))?;
        assert_eq!(steps[0].id, "a");
        assert!(is_valid_uuid(&steps[1].id), "{}", steps[1].id);
        assert_eq!(saved(json!("  ")), Ok(json!([])));
        Ok(())
    }

    #[test]
    fn a_playbooks_steps_read_as_one_line_with_when_each_runs() -> TestResult {
        let steps = parse(json!([
            { "id": "intel", "action": "Check Threat Intel" },
            { "id": "block", "action": "Block Address", "onlyIfThreatIntelMatched": true,
              "runIf": { "stepId": "intel", "outcome": "Found" } },
            { "id": "note", "action": "Add Case Note", "config": { "note": "Look at this" },
              "requiresApproval": true, "continueOnFailure": true },
            { "id": "stop", "action": "Stop Run", "config": { "reason": " Nothing to contain " },
              "runIf": { "match": "Any", "conditions": [
                  { "stepId": "intel", "outcome": "Found Nothing" },
                  { "stepId": "note", "outcome": "Failed" },
              ] } },
            { "id": "look", "action": "Look Up Entity Activity",
              "runIf": { "stepId": "gone", "outcome": "Succeeded" } },
        ]))?;
        assert_eq!(
            steps_in_words(&steps),
            format!(
                "{}, then {} (only if step 1 found a known-bad entity; only if threat intel matched; needs approval), then {} (needs approval), then {} (only if step 1 found nothing known-bad or step 3 failed; because: Nothing to contain), then {}",
                steps[0].action.title,
                steps[1].action.title,
                steps[2].action.title,
                steps[3].action.title,
                steps[4].action.title,
            )
        );
        assert_eq!(steps_in_words(&[]), "");
        // Only a Security Admin's say lets a block run without approval, never the step's own.
        let block = |stamp: Value| {
            parse(
                json!([{ "id": "block", "action": "Block Address", "requiresApproval": false,
                "approvalTurnedOff": stamp }]),
            )
        };
        let let_through = block(json!({ "at": "2026-10-14T11:00:00.000Z", "byUserId": ID }))?;
        assert!(!let_through[0].needs_approval());
        assert!(block(Value::Null)?[0].needs_approval());
        Ok(())
    }

    #[test]
    fn a_step_a_run_could_not_carry_out_is_refused_by_name() {
        for (action, config, refusal) in [
            (
                "Assign Case",
                json!({}),
                "Step 1 (Assign the case): choose a user, a team, or both.",
            ),
            (
                "Add Case Note",
                json!({ "note": "x".repeat(NOTE_MAX_LENGTH + 1) }),
                "Step 1 (Add a note): the note is longer than 10000 characters.",
            ),
            (
                "Add Case Tasks",
                json!({ "tasks": (0..21).map(|n| n.to_string()).collect::<Vec<_>>() }),
                "Step 1 (Add tasks): a step adds at most 20 tasks; this one has 21.",
            ),
            (
                "Look Up Entity Activity",
                json!({ "lookbackInHours": 1.5 }),
                "Step 1 (Look up entity activity): look back a whole number of hours, 1 to 720.",
            ),
            (
                "Assign Case",
                json!({ "userId": ID, "teamId": "nobody" }),
                "Step 1 (Assign the case): \"nobody\" is not the ID of a team.",
            ),
            (
                "Add Case Labels",
                json!({ "labelIds": [ID, 5] }),
                "Step 1 (Add labels): \"5\" is not the ID of a label.",
            ),
            (
                "Add Case Tasks",
                json!({ "tasks": ["Call the owner"], "assigneeUserId": "me" }),
                "Step 1 (Add tasks): \"me\" is not the ID of a user.",
            ),
            (
                "Check Threat Intel",
                json!({ "raisePriorityToId": "High" }),
                "Step 1 (Check entities against threat intel): \"High\" is not the ID of a priority.",
            ),
            (
                "Email People",
                json!({}),
                "Step 1 (Email people): choose who to email.",
            ),
            (
                "Email People",
                json!({ "userIds": [ID, "me"] }),
                "Step 1 (Email people): \"me\" is not the ID of a user.",
            ),
            (
                "Email People",
                json!({ "userIds": [ID], "teamIds": [&ID[1..]] }),
                "Step 1 (Email people): \"d5bb6a1-0f3c-4c9e-9d0a-5a0b6f1f2c3d\" is not the ID of a team.",
            ),
            (
                "Post Status Page Announcement",
                json!({ "statusPageIds": ["status.example.com"] }),
                "Step 1 (Post a status page announcement): \"status.example.com\" is not the ID of a status page.",
            ),
            (
                "Post to Microsoft Teams",
                json!({ "channelName": "general" }),
                "Step 1 (Post to Microsoft Teams): choose the team the channel is in.",
            ),
            (
                "Page On-Call",
                json!({}),
                "Step 1 (Page on-call): choose the on-call policy to run.",
            ),
            (
                "Suspend Okta User",
                json!({}),
                "Step 1 (Suspend the user in Okta): choose the connection to act through.",
            ),
            (
                "Send Webhook",
                json!({ "url": "ftp://files.example.com" }),
                "Step 1 (Send a webhook): enter the URL to send to, starting with https:// or http://.",
            ),
            (
                "Send Webhook",
                json!({ "url": "https://a.example.com", "allowSelfSignedCertificates": "true" }),
                "Step 1 (Send a webhook): set allowSelfSignedCertificates to true to skip the server's certificate checks, or to false to keep them.",
            ),
            (
                "Block Address",
                json!({ "duration": "UntilLifted" }),
                "Step 1 (Block the address): a playbook's block expires. Choose 1 hour, 24 hours, 7 days or 30 days.",
            ),
            (
                "Post Status Page Announcement",
                json!({ "statusPageIds": [ID], "announcementTitle": "x".repeat(101) }),
                "Step 1 (Post a status page announcement): the title is longer than 100 characters.",
            ),
            (
                "Launch Missiles",
                json!({}),
                "Step 1: \"Launch Missiles\" is not an action a playbook can run.",
            ),
        ] {
            assert_eq!(saved(one(action, config)), Err(refusal.to_string()));
        }
        assert_eq!(
            saved(json!({ "action": "Fix With AI" })),
            Err("Playbook steps must be a list.".to_string())
        );
        assert_eq!(
            saved(json!(vec![json!({ "action": "Fix With AI" }); 26])),
            Err("A playbook can have at most 25 steps.".to_string())
        );
    }

    #[test]
    fn a_webhook_trusts_a_certificate_and_never_keeps_a_private_key() -> TestResult {
        let certificate = |text: &str, skips_checks: bool| {
            saved(one(
                "Send Webhook",
                json!({
                    "url": "https://hooks.example.com", "caCertificate": text,
                    "allowSelfSignedCertificates": skips_checks,
                }),
            ))
        };
        let refused = |problem: CertificateProblem| {
            Err(format!("Step 1 (Send a webhook): {}.", problem.words()))
        };
        let key = concat!("-----BEGIN RSA PRIVATE", " KEY-----\nAAAA\n");
        for skips_checks in [false, true] {
            assert_eq!(
                certificate(key, skips_checks),
                refused(CertificateProblem::PrivateKey)
            );
        }
        let not_one = "-----BEGIN CERTIFICATE-----\nbm90IG9uZQ==\n-----END CERTIFICATE-----";
        for text in ["a certificate", not_one] {
            assert_eq!(
                certificate(text, false),
                refused(CertificateProblem::NotACertificate)
            );
        }
        assert_eq!(
            certificate(&"x".repeat(CA_CERTIFICATE_MAX_LENGTH + 1), false),
            refused(CertificateProblem::TooLong)
        );
        // While nothing is checked the certificate is not used, so it is not kept either.
        let unchecked = certificate("a certificate", true)?;
        assert_eq!(
            unchecked[0]["config"],
            json!({ "url": "https://hooks.example.com", "allowSelfSignedCertificates": true })
        );
        Ok(())
    }

    /// Two steps before a third that waits on `run_if`.
    fn waiting(run_if: Value) -> Value {
        json!([
            { "id": "look", "action": "Check Threat Intel", "config": {} },
            { "id": "note", "action": "Add Case Note", "config": { "note": "Seen" },
              "continueOnFailure": true },
            { "id": "last", "action": "Fix With AI", "config": {}, "runIf": run_if },
        ])
    }

    #[test]
    fn a_step_waits_only_on_a_result_an_earlier_one_can_have() -> TestResult {
        let on = |step: &str, outcome: &str| json!({ "stepId": step, "outcome": outcome });
        // One result, kept as it is; several, each once, read as all of them unless any is said.
        for (sent, kept) in [
            (on("look", "Found Nothing"), on("look", "Found Nothing")),
            (
                json!({ "conditions": [on("note", "Failed"), on("note", "Failed")] }),
                on("note", "Failed"),
            ),
            (
                json!({ "match": "Any", "conditions": [on("look", "Found"), on("note", "Succeeded")] }),
                json!({ "match": "Any", "conditions": [on("look", "Found"), on("note", "Succeeded")] }),
            ),
        ] {
            assert_eq!(saved(waiting(sent))?[2]["runIf"], kept);
        }
        assert_eq!(saved(waiting(json!({})))?[2].get("runIf"), None);
        for (sent, refusal) in [
            (
                on("gone", "Succeeded"),
                "the step it runs after is no longer in the playbook. Choose again when it runs.",
            ),
            (
                on("last", "Succeeded"),
                "a step cannot run after its own result. Choose an earlier step.",
            ),
            (
                on("look", "Succeeded"),
                "step 1 (Check entities against threat intel) looks something up, so it finds something or finds nothing. Choose one of those.",
            ),
            (
                on("note", "Found"),
                "step 2 (Add a note) does not look anything up, so it can only succeed or fail. Choose one of those.",
            ),
            (
                on("look", "Failed"),
                "it runs only if step 1 (Check entities against threat intel) fails, but a failed step 1 stops the run. Turn on Carry On If It Fails for step 1, or choose again when this step runs.",
            ),
            (
                on("note", "Perhaps"),
                "choose which result of the earlier step it runs after.",
            ),
            (
                json!({ "conditions": [on("look", "Found"), on("look", "Found Nothing")] }),
                "it waits on two results of step 1, which one run never has together. Choose one of them, or run it when any of its results happened.",
            ),
            (
                json!({ "match": "Most", "conditions": [on("look", "Found")] }),
                "choose whether it runs after all of the results it waits on, or any one of them.",
            ),
            (
                json!("always"),
                "when it runs is not something a playbook can read. Choose again when it runs.",
            ),
        ] {
            assert_eq!(
                saved(waiting(sent)),
                Err(format!("Step 3 (Fix the code with AI): {refusal}"))
            );
        }
        let stops_first = json!([
            { "id": "stop", "action": "Stop Run", "config": { "reason": "Nothing to do" },
              "requiresApproval": true, "continueOnFailure": true },
            { "id": "after", "action": "Fix With AI", "config": {} },
        ]);
        assert_eq!(
            saved(stops_first.clone()),
            Err("Step 1 (Stop the run): it always stops the run, so the steps after it would never run. Make it run only after an earlier step's result, or move it to the end.".to_string())
        );
        // A step that stops the run asks no approval, and cannot fail.
        let stop = &parse(stops_first)?[0];
        assert!(!stop.requires_approval && !stop.continue_on_failure);
        Ok(())
    }

    #[test]
    fn every_action_is_read_with_the_settings_it_needs() -> TestResult {
        let everything = json!({
            "userId": ID, "priorityId": ID, "statusId": ID, "note": "n", "labelIds": [ID],
            "tasks": ["t"], "userIds": [ID], "channelName": "c", "microsoftTeamsTeamId": "t",
            "onCallPolicyId": ID, "incidentSeverityId": ID, "connectionId": ID,
            "url": "http://hooks.example.com", "workflowId": ID, "runbookId": ID,
            "statusPageIds": [ID], "announcementTitle": "t", "announcementDescription": "d",
        });
        for action in &PLAYBOOK_ACTIONS {
            let steps = saved(one(action.action, everything.clone()))?;
            assert_eq!(steps[0]["action"], json!(action.action));
            // Read again as stored, a step is the same.
            assert_eq!(saved(steps.clone())?, steps, "{}", action.action);
        }
        Ok(())
    }

    #[test]
    fn playbook_step_validation_errors_and_optional_fields_cover_remaining_branches() -> TestResult
    {
        // Missing/invalid required config fields across actions
        for (action, cfg, expected_substr) in [
            ("Add Case Note", json!({ "note": "   " }), "write the note"),
            (
                "Add Case Labels",
                json!({ "labelIds": [] }),
                "at least one label",
            ),
            (
                "Add Case Tasks",
                json!({ "tasks": [] }),
                "at least one task",
            ),
            (
                "Add Case Tasks",
                json!({ "tasks": ["x".repeat(TASK_MAX_LENGTH + 1)] }),
                "Keep each to a line",
            ),
            (
                "Post to Slack",
                json!({ "channelName": "   " }),
                "name the channel",
            ),
            (
                "Post Status Page Announcement",
                json!({ "statusPageIds": [], "announcementTitle": "t", "announcementDescription": "d" }),
                "choose the status pages",
            ),
            (
                "Post Status Page Announcement",
                json!({ "statusPageIds": [ID], "announcementTitle": "  ", "announcementDescription": "d" }),
                "announcement's title",
            ),
            (
                "Post Status Page Announcement",
                json!({ "statusPageIds": [ID], "announcementTitle": "t", "announcementDescription": "  " }),
                "what the announcement says",
            ),
            (
                "Stop Run",
                json!({ "reason": "r".repeat(STOP_REASON_MAX_LENGTH + 1) }),
                "say why it stops",
            ),
            (
                "Send Webhook",
                json!({ "url": "https://hooks.example.com", "caCertificate": 123 }),
                "caCertificate",
            ),
        ] {
            let err = saved(one(action, cfg))
                .err()
                .ok_or_else(|| format!("expected error for {action}"))?;
            assert!(
                err.contains(expected_substr),
                "{action}: expected '{expected_substr}', got '{err}'"
            );
        }
        // Optional fields retained: assigneeUserId, raisePriorityToId, message on Slack/Teams/Email/DataStore
        let opt_steps = saved(json!([
            {
                "id": "s1",
                "action": "Add Case Tasks",
                "config": { "tasks": ["Review"], "assigneeUserId": ID }
            },
            {
                "id": "s2",
                "action": "Check Threat Intel",
                "config": { "raisePriorityToId": ID }
            },
            {
                "id": "s3",
                "action": "Post to Slack",
                "config": { "channelName": "#sec", "message": "Heads up" }
            },
            {
                "id": "s4",
                "action": "Post to Microsoft Teams",
                "config": { "channelName": "Sec", "microsoftTeamsTeamId": "t1", "message": "Heads up" }
            },
            {
                "id": "s5",
                "action": "Email People",
                "config": { "userIds": [ID], "message": "Check case" }
            },
            {
                "id": "s6",
                "action": "Notify Data Store Owners",
                "config": { "message": "Inspect store" }
            }
        ]))?;
        assert_eq!(opt_steps.as_array().map(Vec::len), Some(6));
        assert!(read_ids(Some(&json!(42))).is_empty());
        Ok(())
    }

    #[test]
    fn many_entries_of_a_step_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[0].clone()]].concat());
        assert_eq!(read_ids(Some(&twice)), ids);
        assert_eq!(read_tasks(Some(&twice)), ids);
    }
}
