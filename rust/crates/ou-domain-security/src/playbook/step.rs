//! A playbook's steps (`Types/SecurityPlaybook/SecurityPlaybookStep.ts`): what a step does, with
//! which settings, whether it waits for approval, and when it runs - read as they are stored or
//! sent, each setting checked and tidied, what is wrong said as the editor says it.

use super::action::PlaybookAction;
use super::condition::{finds, outcomes_of, read_run_if, RunIf, StepCondition, StepOutcome};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The most steps of a playbook.
pub const MAX_STEPS: usize = 25;
const NOTE_MAX_LENGTH: usize = 10_000;
const MAX_TASKS_PER_STEP: usize = 20;
const TASK_MAX_LENGTH: usize = 500;
const ANNOUNCEMENT_TITLE_MAX_LENGTH: usize = 100;
const STOP_REASON_MAX_LENGTH: usize = 500;
const CA_CERTIFICATE_MAX_LENGTH: usize = 64 * 1024;
const LOOKBACK_DEFAULT_HOURS: f64 = 24.0;
const LOOKBACK_MAX_HOURS: f64 = 720.0;
/// How long a block lasts (`SecurityBlockDuration`).
const BLOCK_DURATIONS: [&str; 5] = [
    "OneHour",
    "OneDay",
    "SevenDays",
    "ThirtyDays",
    "UntilLifted",
];
const BLOCK_DEFAULT_DURATION: &str = "OneDay";

/// A playbook's step (`SecurityPlaybookStep`).
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Its id, once in the playbook.
    pub id: String,
    /// What it does.
    pub action: PlaybookAction,
    /// With which settings.
    pub config: Map<String, Value>,
    /// Whether somebody has to approve it.
    pub requires_approval: bool,
    /// Whether the run goes on when it fails.
    pub continue_on_failure: bool,
    /// Whether it runs only once threat intel matched an entity earlier in the run.
    pub only_if_threat_intel_matched: bool,
    /// Which results of the steps before it it runs after.
    pub run_if: Option<RunIf>,
    /// Who turned a containment's approval off, and when.
    pub approval_turned_off: Option<Map<String, Value>>,
}

impl Step {
    /// A setting's text, or `""`.
    pub fn text(&self, key: &str) -> &str {
        self.config.get(key).and_then(Value::as_str).unwrap_or("")
    }

    /// The ids of a setting that names several records.
    pub fn ids(&self, key: &str) -> Vec<String> {
        read_ids(&self.config, key)
    }

    /// Whether somebody has to approve it before it runs (`doesStepNeedApproval`): one that says
    /// so, and any containment whose approval no Security Admin turned off.
    pub fn needs_approval(&self) -> bool {
        self.requires_approval
            || (self.action.definition().is_disruptive && self.approval_turned_off.is_none())
    }

    /// As a playbook stores it.
    pub fn to_json(&self) -> Value {
        let mut step = json!({
            "id": self.id,
            "action": self.action.as_str(),
            "config": self.config,
            "requiresApproval": self.requires_approval,
            "continueOnFailure": self.continue_on_failure,
            "onlyIfThreatIntelMatched": self.only_if_threat_intel_matched,
        });
        if let Some(run_if) = &self.run_if {
            step["runIf"] = run_if.to_json();
        }
        if let Some(turned_off) = &self.approval_turned_off {
            step["approvalTurnedOff"] = json!(turned_off);
        }
        step
    }
}

/// How an error names the step at `index` (`stepLabel`).
fn label_of(index: usize, action: PlaybookAction) -> String {
    format!("Step {} ({})", index + 1, action.title())
}

fn read_text<'a>(config: &'a Map<String, Value>, key: &str) -> &'a str {
    js::trim(config.get(key).and_then(Value::as_str).unwrap_or_default())
}

fn is_id(text: &str) -> bool {
    Uuid::try_parse(text).is_ok()
}

fn read_ids(config: &Map<String, Value>, key: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for item in config.get(key).and_then(Value::as_array).into_iter().flatten() {
        let text = js::trim(item.as_str().unwrap_or_default());
        if is_id(text) && !ids.iter().any(|id| id == text) {
            ids.push(text.to_string());
        }
    }
    ids
}

/// The tasks a step adds, one a line, each once (`readTaskLines`).
pub fn read_task_lines(value: Option<&Value>) -> Vec<String> {
    let lines: Vec<&str> = match value {
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text.split('\n').collect(),
        _ => Vec::new(),
    };
    let mut tasks: Vec<String> = Vec::new();
    for line in lines {
        let task = js::trim(line);
        if !task.is_empty() && !tasks.iter().any(|known| known == task) {
            tasks.push(task.to_string());
        }
    }
    tasks
}

/// What an address is blocked with, and for how long (`readBlockAddressConfig`).
pub fn read_block_settings(config: &Map<String, Value>) -> (&'static str, &'static str) {
    let text = |key: &str| config.get(key).and_then(Value::as_str);
    let action = if text("blockAction") == Some("Challenge") {
        "Challenge"
    } else {
        "Block"
    };
    let duration = BLOCK_DURATIONS
        .into_iter()
        .find(|known| text("duration") == Some(known))
        .unwrap_or(BLOCK_DEFAULT_DURATION);
    (action, duration)
}

/// A step's settings being read: what they are, and how an error names the step.
struct Settings<'a> {
    raw: &'a Map<String, Value>,
    label: &'a str,
}

impl Settings<'_> {
    fn text(&self, key: &str) -> &str {
        read_text(self.raw, key)
    }

    fn refuse<T>(&self, problem: &str) -> Result<T, String> {
        Err(format!("{}: {problem}", self.label))
    }

    fn id(&self, key: &str, what: &str) -> Result<Value, String> {
        let id = self.text(key);
        if is_id(id) {
            Ok(json!({ key: id }))
        } else {
            self.refuse(&format!("choose {what}."))
        }
    }

    /// A message, left out when there is none.
    fn message(&self, settings: &mut Value) -> Result<(), String> {
        let message = self.text("message");
        if js::length(message) > NOTE_MAX_LENGTH {
            return self.refuse(&format!(
                "the message is longer than {NOTE_MAX_LENGTH} characters."
            ));
        }
        if !message.is_empty() {
            settings["message"] = json!(message);
        }
        Ok(())
    }

    /// How a webhook's server is trusted (`readWebhookCertificateConfig`).
    fn certificates(&self, settings: &mut Value) -> Result<(), String> {
        let self_signed = match self.raw.get("allowSelfSignedCertificates") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(allowed)) => *allowed,
            Some(_) => {
                return self.refuse("set allowSelfSignedCertificates to true to skip the server's certificate checks, or to false to keep them.");
            }
        };
        let certificate = match self.raw.get("caCertificate") {
            None | Some(Value::Null) => "",
            Some(Value::String(pem)) => js::trim(pem),
            Some(_) => {
                return self.refuse(
                    "set caCertificate to the CA's certificate in PEM, or leave it out.",
                );
            }
        };
        let problem = if certificate.is_empty() {
            None
        } else {
            ca_certificate_problem(certificate)
        };
        match problem {
            // A private key is refused even where no certificate is checked.
            Some((is_private_key, problem)) if is_private_key || !self_signed => {
                return self.refuse(&format!("{problem}."));
            }
            Some(_) => {}
            None if !certificate.is_empty() => settings["caCertificate"] = json!(certificate),
            None => {}
        }
        if self_signed {
            settings["allowSelfSignedCertificates"] = json!(true);
        }
        Ok(())
    }
}

/// What is wrong with a CA certificate's PEM, and whether it is that it holds a private key
/// (`getCaCertificatePemShapeProblem`).
fn ca_certificate_problem(pem: &str) -> Option<(bool, &'static str)> {
    let holds_private_key = pem.split("-----BEGIN ").skip(1).any(|block| {
        block.split_once("PRIVATE KEY-----").is_some_and(|(kind, _)| {
            kind.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' ')
        })
    });
    if holds_private_key {
        return Some((true, "the CA certificate holds a private key, where everyone who may read this playbook could read it. Paste only the certificate, and keep the key on the server"));
    }
    if js::length(pem) > CA_CERTIFICATE_MAX_LENGTH {
        return Some((false, "the CA certificate is longer than 64 KB. Paste only the certificate of the CA that signed the server's certificate"));
    }
    let holds_certificate = pem
        .split_once("-----BEGIN CERTIFICATE-----")
        .is_some_and(|(_, rest)| rest.contains("-----END CERTIFICATE-----"));
    (!holds_certificate).then_some((false, "the CA certificate is not a certificate in PEM. Paste the CA's certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----"))
}

/// Whether `url` is one a webhook is sent to (`/^https?:\/\/[^\s/?#]+[^\s]*$/i`).
fn is_webhook_url(url: &str) -> bool {
    let rest = ["https://", "http://"].iter().find_map(|scheme| {
        url.get(..scheme.len())
            .filter(|start| start.eq_ignore_ascii_case(scheme))
            .map(|_| &url[scheme.len()..])
    });
    rest.is_some_and(|rest| {
        !rest.contains(js::is_space)
            && rest
                .chars()
                .next()
                .is_some_and(|first| !matches!(first, '/' | '?' | '#'))
    })
}

/// The settings of an action, checked and tidied (`normalizeSecurityPlaybookStepConfig`).
fn read_settings(
    action: PlaybookAction,
    raw: &Map<String, Value>,
    label: &str,
) -> Result<Value, String> {
    let settings = Settings { raw, label };
    match action {
        PlaybookAction::AssignCase => {
            let mut read = Map::new();
            for key in ["userId", "teamId"] {
                if is_id(settings.text(key)) {
                    read.insert(key.to_string(), json!(settings.text(key)));
                }
            }
            if read.is_empty() {
                return settings.refuse("choose a user, a team, or both.");
            }
            Ok(Value::Object(read))
        }
        PlaybookAction::SetCasePriority => settings.id("priorityId", "a priority"),
        PlaybookAction::SetCaseStatus => {
            let mut read = settings.id("statusId", "a status")?;
            let verdict = settings.text("verdict");
            if VERDICTS.contains(&verdict) {
                read["verdict"] = json!(verdict);
            }
            Ok(read)
        }
        PlaybookAction::AddCaseNote => {
            let note = settings.text("note");
            if note.is_empty() {
                return settings.refuse("write the note.");
            }
            if js::length(note) > NOTE_MAX_LENGTH {
                return settings.refuse(&format!(
                    "the note is longer than {NOTE_MAX_LENGTH} characters."
                ));
            }
            Ok(json!({ "note": note }))
        }
        PlaybookAction::AddCaseLabels => {
            let labels = read_ids(raw, "labelIds");
            if labels.is_empty() {
                return settings.refuse("choose at least one label.");
            }
            Ok(json!({ "labelIds": labels }))
        }
        PlaybookAction::AddCaseTasks => {
            let tasks = read_task_lines(raw.get("tasks"));
            if tasks.is_empty() {
                return settings.refuse("write at least one task.");
            }
            if tasks.len() > MAX_TASKS_PER_STEP {
                return settings.refuse(&format!(
                    "a step adds at most {MAX_TASKS_PER_STEP} tasks; this one has {}.",
                    tasks.len()
                ));
            }
            if tasks.iter().any(|task| js::length(task) > TASK_MAX_LENGTH) {
                return settings.refuse(&format!(
                    "a task can be at most {TASK_MAX_LENGTH} characters. Keep each to a line."
                ));
            }
            let mut read = json!({ "tasks": tasks });
            let assignee = settings.text("assigneeUserId");
            if is_id(assignee) {
                read["assigneeUserId"] = json!(assignee);
            }
            Ok(read)
        }
        PlaybookAction::CheckThreatIntel => {
            let priority = settings.text("raisePriorityToId");
            Ok(if is_id(priority) {
                json!({ "raisePriorityToId": priority })
            } else {
                json!({})
            })
        }
        PlaybookAction::LookUpEntityActivity => {
            let hours = match raw.get("lookbackInHours") {
                Some(Value::Number(hours)) => hours.as_f64().unwrap_or(f64::NAN),
                Some(Value::String(text)) if !js::trim(text).is_empty() => {
                    js::string_to_number(text)
                }
                _ => LOOKBACK_DEFAULT_HOURS,
            };
            if hours.fract() != 0.0 || !(1.0..=LOOKBACK_MAX_HOURS).contains(&hours) {
                return settings.refuse("look back a whole number of hours, 1 to 720.");
            }
            Ok(json!({ "lookbackInHours": hours as i64 }))
        }
        PlaybookAction::EmailPeople => {
            let (users, teams) = (read_ids(raw, "userIds"), read_ids(raw, "teamIds"));
            if users.is_empty() && teams.is_empty() {
                return settings.refuse("choose who to email.");
            }
            let mut read = json!({ "userIds": users, "teamIds": teams });
            settings.message(&mut read)?;
            Ok(read)
        }
        PlaybookAction::NotifyDataStoreOwners => {
            let mut read = json!({});
            settings.message(&mut read)?;
            Ok(read)
        }
        PlaybookAction::PostToSlack | PlaybookAction::PostToMicrosoftTeams => {
            let channel = settings.text("channelName");
            let channel = channel.strip_prefix('#').unwrap_or(channel);
            if channel.is_empty() {
                return settings.refuse("name the channel to post to.");
            }
            let mut read = json!({ "channelName": channel });
            settings.message(&mut read)?;
            if action == PlaybookAction::PostToMicrosoftTeams {
                let team = settings.text("microsoftTeamsTeamId");
                if team.is_empty() {
                    return settings.refuse("choose the team the channel is in.");
                }
                read["microsoftTeamsTeamId"] = json!(team);
            }
            Ok(read)
        }
        PlaybookAction::PageOnCall => settings.id("onCallPolicyId", "the on-call policy to run"),
        PlaybookAction::DeclareIncident => {
            settings.id("incidentSeverityId", "the incident's severity")
        }
        PlaybookAction::SuspendOktaUser
        | PlaybookAction::EndOktaSessions
        | PlaybookAction::ContainCrowdStrikeHost
        | PlaybookAction::QuarantineNeuVectorWorkload
        | PlaybookAction::DisableEntraIdUser
        | PlaybookAction::SignOutEntraIdUser
        | PlaybookAction::SuspendGoogleWorkspaceUser
        | PlaybookAction::SignOutGoogleWorkspaceUser
        | PlaybookAction::UnsuspendOktaUser
        | PlaybookAction::LiftCrowdStrikeContainment
        | PlaybookAction::ReleaseDefenderDevice
        | PlaybookAction::UnquarantineNeuVectorWorkload
        | PlaybookAction::EnableEntraIdUser
        | PlaybookAction::UnsuspendGoogleWorkspaceUser
        | PlaybookAction::IsolateDefenderDevice => {
            let mut read = settings.id("connectionId", "the connection to act through")?;
            if action == PlaybookAction::IsolateDefenderDevice {
                let is_selective = settings.text("isolationType") == "Selective";
                read["isolationType"] = json!(if is_selective { "Selective" } else { "Full" });
            }
            Ok(read)
        }
        PlaybookAction::SendWebhook => {
            let url = settings.text("url");
            if !is_webhook_url(url) {
                return settings
                    .refuse("enter the URL to send to, starting with https:// or http://.");
            }
            let mut read = json!({ "url": url });
            settings.certificates(&mut read)?;
            Ok(read)
        }
        PlaybookAction::RunWorkflow => settings.id("workflowId", "the workflow to run"),
        PlaybookAction::RunRunbook => settings.id("runbookId", "the runbook to run"),
        PlaybookAction::PostStatusPageAnnouncement => {
            let pages = read_ids(raw, "statusPageIds");
            let title = settings.text("announcementTitle");
            let description = settings.text("announcementDescription");
            if pages.is_empty() {
                return settings.refuse("choose the status pages to post on.");
            }
            if title.is_empty() {
                return settings.refuse("write the announcement's title.");
            }
            if js::length(title) > ANNOUNCEMENT_TITLE_MAX_LENGTH {
                return settings.refuse(&format!(
                    "the title is longer than {ANNOUNCEMENT_TITLE_MAX_LENGTH} characters."
                ));
            }
            if description.is_empty() {
                return settings.refuse("write what the announcement says.");
            }
            if js::length(description) > NOTE_MAX_LENGTH {
                return settings.refuse(&format!(
                    "the announcement is longer than {NOTE_MAX_LENGTH} characters."
                ));
            }
            Ok(json!({
                "statusPageIds": pages,
                "announcementTitle": title,
                "announcementDescription": description,
                "notifySubscribers": raw.get("notifySubscribers") == Some(&Value::Bool(true)),
            }))
        }
        PlaybookAction::StopRun => {
            let reason = settings.text("reason");
            if js::length(reason) > STOP_REASON_MAX_LENGTH {
                return settings.refuse(&format!(
                    "say why it stops in at most {STOP_REASON_MAX_LENGTH} characters."
                ));
            }
            Ok(if reason.is_empty() {
                json!({})
            } else {
                json!({ "reason": reason })
            })
        }
        PlaybookAction::BlockAddress => {
            let (block_action, duration) = (settings.text("blockAction"), settings.text("duration"));
            if !matches!(block_action, "" | "Block" | "Challenge") {
                return settings.refuse("choose Block or Challenge.");
            }
            if !duration.is_empty() && !BLOCK_DURATIONS.contains(&duration) {
                return settings.refuse("choose how long the block lasts: 1 hour, 24 hours, 7 days or 30 days.");
            }
            let trimmed = Map::from_iter([
                ("blockAction".to_string(), json!(block_action)),
                ("duration".to_string(), json!(duration)),
            ]);
            let (block_action, duration) = read_block_settings(&trimmed);
            Ok(json!({ "blockAction": block_action, "duration": duration }))
        }
        PlaybookAction::PreserveEvidence
        | PlaybookAction::FixWithAi
        | PlaybookAction::BlockDataStorePublicAccess
        | PlaybookAction::RevokeDataStoreSharing
        | PlaybookAction::LiftAddressBlock => Ok(json!({})),
    }
}

/// What a case was (`SecurityCaseVerdict`).
pub const VERDICTS: [&str; 4] = [
    "True Positive",
    "Benign Positive",
    "False Positive",
    VERDICT_UNDETERMINED,
];
/// The verdict of a case closed without one.
pub const VERDICT_UNDETERMINED: &str = "Undetermined";

/// Who turned a containment's approval off, and when (`readApprovalTurnedOff`).
fn read_turned_off(value: Option<&Value>) -> Option<Map<String, Value>> {
    let record = value?.as_object()?;
    let at = record.get("at")?.as_str().filter(|at| !at.is_empty())?;
    let mut read = Map::new();
    let by = record.get("byUserId").and_then(Value::as_str);
    if let Some(by) = by.filter(|by| is_id(by)) {
        read.insert("byUserId".to_string(), json!(by));
    }
    read.insert("at".to_string(), json!(at));
    Some(read)
}

/// A playbook's steps, as they are stored or were sent, as a list or as its JSON text
/// (`parseSecurityPlaybookSteps`).
///
/// # Errors
///
/// What is wrong with them, in Node's words.
pub fn parse_steps(value: Option<&Value>) -> Result<Vec<Step>, String> {
    let parsed;
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(text)) if js::trim(text).is_empty() => return Ok(Vec::new()),
        Some(Value::String(text)) => {
            parsed = serde_json::from_str::<Value>(text)
                .map_err(|_| "Playbook steps are not valid JSON.".to_string())?;
            if parsed.is_null() {
                return Ok(Vec::new());
            }
            parsed.as_array()
        }
        Some(value) => value.as_array(),
    };
    let items = items.ok_or("Playbook steps must be a list.")?;
    if items.len() > MAX_STEPS {
        return Err(format!("A playbook can have at most {MAX_STEPS} steps."));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut steps = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let empty = Map::new();
        let step = item.as_object().unwrap_or(&empty);
        let name = step.get("action");
        let action = name
            .and_then(Value::as_str)
            .and_then(PlaybookAction::parse)
            .ok_or_else(|| {
                let name = match name {
                    None | Some(Value::Null) => String::new(),
                    Some(value) => js::to_string(value),
                };
                format!(
                    "Step {}: \"{name}\" is not an action a playbook can run.",
                    index + 1
                )
            })?;
        let label = label_of(index, action);
        let mut id = js::trim(step.get("id").and_then(Value::as_str).unwrap_or_default());
        let made;
        if id.is_empty() || seen.iter().any(|known| known == id) {
            made = Uuid::new_v4().to_string();
            id = &made;
        }
        seen.push(id.to_string());
        let is = |key: &str| step.get(key) == Some(&Value::Bool(true));
        let stops = action == PlaybookAction::StopRun;
        let is_disruptive = action.definition().is_disruptive;
        let requires_approval = if stops {
            false
        } else if is_disruptive {
            step.get("requiresApproval") != Some(&Value::Bool(false))
        } else {
            is("requiresApproval")
        };
        let config = read_settings(
            action,
            step.get("config").and_then(Value::as_object).unwrap_or(&empty),
            &label,
        )?;
        steps.push(Step {
            id: id.to_string(),
            action,
            config: config.as_object().cloned().unwrap_or_default(),
            requires_approval,
            continue_on_failure: !stops && is("continueOnFailure"),
            only_if_threat_intel_matched: is("onlyIfThreatIntelMatched"),
            run_if: read_run_if(step.get("runIf"), &label)?,
            approval_turned_off: if is_disruptive && !requires_approval {
                read_turned_off(step.get("approvalTurnedOff"))
            } else {
                None
            },
        });
    }
    Ok(steps)
}

/// Refuses steps that wait on a result no earlier step can have, and steps after one that always
/// stops the run (`assertSecurityPlaybookStepConditions`).
///
/// # Errors
///
/// The first thing wrong, in Node's words.
pub fn check_conditions(steps: &[Step]) -> Result<(), String> {
    for (index, step) in steps.iter().enumerate() {
        let label = label_of(index, step.action);
        let conditions = step
            .run_if
            .as_ref()
            .map_or(&[][..], |run_if| run_if.conditions.as_slice());
        for condition in conditions {
            check_condition(steps, index, &label, condition)?;
        }
        if step.action == PlaybookAction::StopRun
            && conditions.is_empty()
            && !step.only_if_threat_intel_matched
            && index + 1 < steps.len()
        {
            return Err(format!("{label}: it always stops the run, so the steps after it would never run. Make it run only after an earlier step's result, or move it to the end."));
        }
        let waits_on_all = step.run_if.as_ref().is_some_and(|run_if| !run_if.any);
        let clash = conditions.iter().find(|condition| {
            waits_on_all
                && conditions.iter().any(|other| {
                    other.step_id == condition.step_id && other.outcome != condition.outcome
                })
        });
        if let Some(clash) = clash {
            let waited_on = steps.iter().position(|step| step.id == clash.step_id);
            return Err(format!(
                "{label}: it waits on two results of step {}, which one run never has together. Choose one of them, or run it when any of its results happened.",
                waited_on.map_or(0, |index| index + 1)
            ));
        }
    }
    Ok(())
}

fn check_condition(
    steps: &[Step],
    index: usize,
    label: &str,
    condition: &StepCondition,
) -> Result<(), String> {
    let Some(waited_on) = steps.iter().position(|step| step.id == condition.step_id) else {
        return Err(format!("{label}: the step it runs after is no longer in the playbook. Choose again when it runs."));
    };
    let number = waited_on + 1;
    if waited_on == index {
        return Err(format!(
            "{label}: a step cannot run after its own result. Choose an earlier step."
        ));
    }
    if waited_on > index {
        return Err(format!("{label}: it runs after step {number}, which comes after it. Move it below step {number}, or choose again when it runs."));
    }
    let earlier = &steps[waited_on];
    let title = earlier.action.title();
    if earlier.action == PlaybookAction::StopRun {
        return Err(format!("{label}: step {number} ({title}) ends the run when it runs, so no step after it can wait on it. Choose another step."));
    }
    if condition.outcome == StepOutcome::Failed && !earlier.continue_on_failure {
        return Err(format!("{label}: it runs only if step {number} ({title}) fails, but a failed step {number} stops the run. Turn on Carry On If It Fails for step {number}, or choose again when this step runs."));
    }
    if !outcomes_of(earlier).contains(&condition.outcome) {
        return Err(if finds(earlier.action).is_some() {
            format!("{label}: step {number} ({title}) looks something up, so it finds something or finds nothing. Choose one of those.")
        } else {
            format!("{label}: step {number} ({title}) does not look anything up, so it can only succeed or fail. Choose one of those.")
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::condition::why_skipped;
    use super::super::result::{pending_results, StepStatus};
    use super::*;

    const ID: &str = "0b1c7c1e-93a1-4ad9-9d52-0f2f0d1e4a11";

    fn one(step: Value) -> Result<Step, String> {
        parse_steps(Some(&json!([step])))?
            .into_iter()
            .next()
            .ok_or_else(|| "no step".to_string())
    }

    #[test]
    fn a_step_s_settings_are_tidied_and_what_is_wrong_is_said_of_the_step() {
        for (step, config) in [
            (
                json!({ "action": "Assign Case", "config": { "userId": ID, "teamId": "x" } }),
                json!({ "userId": ID }),
            ),
            (
                json!({ "action": "Look Up Entity Activity", "config": { "lookbackInHours": "48" } }),
                json!({ "lookbackInHours": 48 }),
            ),
            (
                json!({ "action": "Add Case Tasks", "config": { "tasks": "Call\n\n Call \nWrite" } }),
                json!({ "tasks": ["Call", "Write"] }),
            ),
            (
                json!({ "action": "Post to Slack", "config": { "channelName": "#soc" } }),
                json!({ "channelName": "soc" }),
            ),
            (
                json!({ "action": "Block Address", "config": {} }),
                json!({ "blockAction": "Block", "duration": "OneDay" }),
            ),
            (
                json!({ "action": "Isolate Defender Device", "config": { "connectionId": ID } }),
                json!({ "connectionId": ID, "isolationType": "Full" }),
            ),
        ] {
            let read = one(step).map(|step| Value::Object(step.config));
            assert_eq!(read, Ok(config));
        }
        for (step, says) in [
            (
                json!({ "action": "Dance" }),
                "Step 1: \"Dance\" is not an action a playbook can run.",
            ),
            (
                json!({ "action": "Page On-Call" }),
                "Step 1 (Page on-call): choose the on-call policy to run.",
            ),
            (
                json!({ "action": "Send Webhook", "config": { "url": "ftp://x" } }),
                "Step 1 (Send a webhook): enter the URL to send to, starting with https:// or http://.",
            ),
            (
                json!({ "action": "Look Up Entity Activity", "config": { "lookbackInHours": 0.5 } }),
                "Step 1 (Look up entity activity): look back a whole number of hours, 1 to 720.",
            ),
            (
                json!({ "action": "Send Webhook", "config": { "url": "https://x", "allowSelfSignedCertificates": true, "caCertificate": "-----BEGIN RSA PRIVATE KEY-----" } }),
                "Step 1 (Send a webhook): the CA certificate holds a private key, where everyone who may read this playbook could read it. Paste only the certificate, and keep the key on the server.",
            ),
        ] {
            assert_eq!(one(step).err().as_deref(), Some(says));
        }
        assert_eq!(
            parse_steps(Some(&json!("[")))
                .err()
                .as_deref(),
            Some("Playbook steps are not valid JSON.")
        );
        assert!(parse_steps(None).is_ok_and(|steps| steps.is_empty()));
    }

    #[test]
    fn a_containment_waits_for_approval_until_it_is_turned_off() {
        let block = |extra: Value| {
            let mut step = json!({ "action": "Block Address" });
            for (key, value) in extra.as_object().into_iter().flatten() {
                step[key] = value.clone();
            }
            one(step).map(|step| step.needs_approval())
        };
        assert_eq!(block(json!({})), Ok(true));
        // Off without a record of who turned it off: it still waits.
        assert_eq!(block(json!({ "requiresApproval": false })), Ok(true));
        assert_eq!(
            block(json!({ "requiresApproval": false, "approvalTurnedOff": { "at": "2026-10-10T00:00:00.000Z" } })),
            Ok(false)
        );
        let webhook = json!({ "action": "Send Webhook", "config": { "url": "https://x" } });
        assert_eq!(one(webhook).map(|step| step.needs_approval()), Ok(false));
    }

    #[test]
    fn a_step_runs_after_the_results_it_waits_on() -> Result<(), String> {
        let steps = json!([
            { "id": "intel", "action": "Check Threat Intel" },
            { "id": "hook", "action": "Send Webhook", "config": { "url": "https://x" }, "continueOnFailure": true },
            { "id": "page", "action": "Page On-Call", "config": { "onCallPolicyId": ID },
              "runIf": { "match": "Any", "conditions": [
                  { "stepId": "intel", "outcome": "Found" },
                  { "stepId": "hook", "outcome": "Failed" },
              ] } },
            { "id": "stop", "action": "Stop Run", "runIf": { "stepId": "intel", "outcome": "Found Nothing" } },
        ]);
        let steps = parse_steps(Some(&steps))?;
        check_conditions(&steps)?;
        let round_trip: Vec<Value> = steps.iter().map(Step::to_json).collect();
        assert_eq!(parse_steps(Some(&json!(round_trip)))?, steps);

        let mut results = pending_results(&steps);
        results[0].status = StepStatus::Succeeded;
        results[0].found = Some(false);
        results[1].status = StepStatus::Succeeded;
        assert_eq!(
            why_skipped(2, &steps, &results).as_deref(),
            Some("Skipped: it runs only if step 1 (Check entities against threat intel) found a known-bad entity or step 2 (Send a webhook) failed.")
        );
        assert_eq!(why_skipped(3, &steps, &results), None);
        results[1].status = StepStatus::Failed;
        assert_eq!(why_skipped(2, &steps, &results), None);

        for (steps, says) in [
            (
                json!([
                    { "id": "a", "action": "Stop Run" },
                    { "id": "b", "action": "Preserve Evidence" },
                ]),
                "it always stops the run",
            ),
            (
                json!([
                    { "id": "a", "action": "Preserve Evidence", "runIf": { "stepId": "a", "outcome": "Succeeded" } },
                ]),
                "a step cannot run after its own result",
            ),
            (
                json!([
                    { "id": "a", "action": "Preserve Evidence" },
                    { "id": "b", "action": "Preserve Evidence", "runIf": { "stepId": "a", "outcome": "Failed" } },
                ]),
                "Turn on Carry On If It Fails for step 1",
            ),
            (
                json!([
                    { "id": "a", "action": "Check Threat Intel" },
                    { "id": "b", "action": "Preserve Evidence", "runIf": { "conditions": [
                        { "stepId": "a", "outcome": "Found" }, { "stepId": "a", "outcome": "Found Nothing" },
                    ] } },
                ]),
                "it waits on two results of step 1",
            ),
        ] {
            let refused = check_conditions(&parse_steps(Some(&steps))?)
                .err()
                .unwrap_or_default();
            assert!(refused.contains(says), "{refused}");
        }
        Ok(())
    }
}
