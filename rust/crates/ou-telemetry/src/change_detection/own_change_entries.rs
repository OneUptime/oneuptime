//! The change events of what OneUptime itself changes: a runbook it ran, and a command
//! OneUptime AI ran on a cluster or a host (Node's `OwnChangeEntries`). No database and no
//! clock: `own_changes` reads the rows and writes the events.

use chrono::{DateTime, Utc};
use ou_config::js;
use ou_db_ch::change_events::{change_event_attr, ParsedChangeEventEntry};
use regex_automata::meta::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use uuid::Uuid;

/// `MAX_OWN_CHANGE_TEXT_LENGTH`: the longest command, name or reason an event keeps.
pub(crate) const MAX_TEXT_LENGTH: usize = 500;

/// `ChangeEventSource.OneUptimeAi`.
pub(crate) const BY_ONEUPTIME_AI: &str = "oneuptime-ai";
/// `ChangeEventSource.Runbook`.
const BY_A_RUNBOOK: &str = "runbook";

/// `ChangeEventAttribute`: what these events say beside what the others do.
pub(crate) mod attribute {
    pub(crate) const COMMAND: &str = "oneuptime.command";
    pub(crate) const RESOURCE_TYPE: &str = "oneuptime.resource.type";
    pub(crate) const RESOURCE_ID: &str = "oneuptime.resource.id";
    pub(crate) const AI_RUN_ID: &str = "oneuptime.ai_run.id";
    pub(crate) const INCIDENT_ID: &str = "oneuptime.incident.id";
    pub(crate) const ALERT_ID: &str = "oneuptime.alert.id";
}

/// What a command undoes a change with, rather than making a new one (`ROLLBACK_COMMAND`).
static ROLLBACK: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)(?:rollout\s+undo|rollback)(?-u:\b)").ok());

/// What the change of a fix or a runbook for a private incident or alert says in place of what
/// was run, of the record and of why it failed: everybody who reads telemetry reads it.
pub(crate) const FOR_A_PRIVATE_RECORD: &str =
    "It was for a private incident or alert. Only those who may read it see what was run.";

/// `text`, no longer than `length`: what is cut off is told by an ellipsis.
pub(crate) fn clamp(text: &str, length: usize) -> String {
    if js::utf16_len(text) > length {
        format!("{}…", js::utf16_prefix(text, length.saturating_sub(1)))
    } else {
        text.to_string()
    }
}

/// `capped`.
fn capped(text: &str) -> String {
    clamp(js::trim(text), MAX_TEXT_LENGTH)
}

/// The attributes that say something.
pub(crate) fn attributes<const N: usize>(
    all: [(&str, Option<String>); N],
) -> BTreeMap<String, String> {
    all.into_iter()
        .filter_map(|(key, value)| {
            let value = value.filter(|value| !value.is_empty())?;
            Some((key.to_string(), value))
        })
        .collect()
}

/// What it was done for.
fn subject(incident_id: Option<Uuid>, alert_id: Option<Uuid>) -> &'static str {
    match (incident_id, alert_id) {
        (Some(_), _) => " for an incident",
        (None, Some(_)) => " for an alert",
        (None, None) => "",
    }
}

/// How a runbook's run ended (`RunbookChangeOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunEnd {
    Completed,
    Failed,
    Cancelled,
}

/// A runbook's run that ended.
#[derive(Debug, Clone)]
pub(super) struct EndedRun {
    pub(super) id: Uuid,
    pub(super) runbook_id: Uuid,
    pub(super) name: String,
    pub(super) end: RunEnd,
    pub(super) at: DateTime<Utc>,
    pub(super) failure: Option<String>,
    pub(super) incident_id: Option<Uuid>,
    pub(super) alert_id: Option<Uuid>,
    /// Whether the incident or the alert it ran for is private.
    pub(super) is_private: bool,
}

impl EndedRun {
    /// `buildRunbookChangeEntry`: `Runbook "Flush cache" ran`, or `A runbook ran` for a private
    /// record.
    pub(super) fn entry(&self) -> ParsedChangeEventEntry {
        let (status, verb, outcome) = match self.end {
            RunEnd::Completed => ("succeeded", "ran", "completed"),
            RunEnd::Failed => ("failed", "failed", "failed"),
            RunEnd::Cancelled => ("cancelled", "was cancelled", "was cancelled"),
        };
        let event_type = "runbook".to_string();
        let source = (change_event_attr::SOURCE, Some(BY_A_RUNBOOK.to_string()));
        let status = (change_event_attr::STATUS, Some(status.to_string()));
        if self.is_private {
            return ParsedChangeEventEntry {
                time: Some(self.at),
                event_type,
                title: format!("A runbook {verb}"),
                description: format!(
                    "OneUptime ran a runbook, and it {outcome}. {FOR_A_PRIVATE_RECORD}"
                ),
                attributes: attributes([source, status]),
            };
        }
        let name = match capped(&self.name) {
            name if name.is_empty() => "Runbook".to_string(),
            name => name,
        };
        let name = json!(name).to_string();
        let reason = self
            .failure
            .as_deref()
            .filter(|reason| self.end != RunEnd::Completed && !reason.is_empty())
            .map(|reason| format!(" {}", capped(reason)))
            .unwrap_or_default();
        let subject = subject(self.incident_id, self.alert_id);
        ParsedChangeEventEntry {
            time: Some(self.at),
            event_type,
            title: format!("Runbook {name} {verb}"),
            description: format!(
                "OneUptime ran the runbook {name}{subject}, and it {outcome}.{reason}"
            ),
            attributes: attributes([
                source,
                status,
                ("oneuptime.runbook_execution.id", Some(self.id.to_string())),
                ("oneuptime.runbook.id", Some(self.runbook_id.to_string())),
                (
                    attribute::INCIDENT_ID,
                    self.incident_id.map(|id| id.to_string()),
                ),
                (attribute::ALERT_ID, self.alert_id.map(|id| id.to_string())),
            ]),
        }
    }
}

/// A command OneUptime AI ran, as its job says once its agent told how it went.
#[derive(Debug, Clone)]
pub(crate) struct AiCommand {
    pub(crate) job_id: Uuid,
    pub(crate) project_id: Uuid,
    /// The command, as it was shown.
    pub(crate) command: String,
    pub(crate) has_succeeded: bool,
    pub(crate) at: DateTime<Utc>,
    /// What kubectl was run with, when it was kubectl.
    pub(crate) kubectl_args: Vec<Value>,
    pub(crate) cluster_id: Option<Uuid>,
    /// The type and the id of the host, the cloud or the other resource it ran on.
    pub(crate) resource: Option<(String, Uuid)>,
    pub(crate) suggestion_id: Option<Uuid>,
    pub(crate) ai_run_id: Option<Uuid>,
    pub(crate) incident_id: Option<Uuid>,
    pub(crate) alert_id: Option<Uuid>,
    /// Whether an incident or an alert it was run for is private.
    pub(crate) is_private: bool,
}

impl AiCommand {
    /// `buildAiCommandChangeEntry`:
    /// `OneUptime AI ran kubectl rollout restart deployment/api -n web`, or `OneUptime AI ran a
    /// fix` for a private record. Where it ran is told of both.
    pub(super) fn entry(&self) -> ParsedChangeEventEntry {
        let command = match capped(&self.command) {
            command if command.is_empty() => "a command".to_string(),
            command => command,
        };
        let is_rollback = ROLLBACK
            .as_ref()
            .is_some_and(|pattern| pattern.is_match(&command));
        let (status, outcome) = if self.has_succeeded {
            ("succeeded", "succeeded")
        } else {
            (
                "failed",
                "failed - it may have changed something before it failed",
            )
        };
        let title = match (self.is_private, self.has_succeeded) {
            (false, true) => format!("OneUptime AI ran {command}"),
            (false, false) => format!("OneUptime AI's command failed: {command}"),
            (true, true) => "OneUptime AI ran a fix".to_string(),
            (true, false) => "OneUptime AI's fix failed".to_string(),
        };
        let description = if self.is_private {
            format!("OneUptime AI ran a fix, and it {outcome}. {FOR_A_PRIVATE_RECORD}")
        } else {
            let subject = subject(self.incident_id, self.alert_id);
            format!("OneUptime AI ran this command{subject}, and it {outcome}.")
        };
        let told = |id: Option<Uuid>| id.filter(|_| !self.is_private).map(|id| id.to_string());
        let target = KubectlTarget::of(&self.kubectl_args);
        let (resource_type, resource_id) = match &self.resource {
            Some((kind, id)) => (Some(kind.clone()), Some(id.to_string())),
            None => (None, None),
        };
        ParsedChangeEventEntry {
            time: Some(self.at),
            event_type: if is_rollback {
                "rollback"
            } else {
                "remediation"
            }
            .to_string(),
            title,
            description,
            attributes: attributes([
                (change_event_attr::SOURCE, Some(BY_ONEUPTIME_AI.to_string())),
                (change_event_attr::STATUS, Some(status.to_string())),
                (attribute::COMMAND, (!self.is_private).then_some(command)),
                (super::CLUSTER_ID, self.cluster_id.map(|id| id.to_string())),
                (super::NAMESPACE, target.namespace),
                (super::DEPLOYMENT, target.deployment),
                (attribute::RESOURCE_TYPE, resource_type),
                (attribute::RESOURCE_ID, resource_id),
                (attribute::AI_RUN_ID, told(self.ai_run_id)),
                (attribute::INCIDENT_ID, told(self.incident_id)),
                (attribute::ALERT_ID, told(self.alert_id)),
            ]),
        }
    }
}

/// What the arguments of a kubectl command name plainly (`describeKubectlTarget`):
/// `rollout restart deployment/api -n web` is about the Deployment api in web.
#[derive(Debug, Default, PartialEq, Eq)]
struct KubectlTarget {
    namespace: Option<String>,
    deployment: Option<String>,
}

impl KubectlTarget {
    fn of(args: &[Value]) -> Self {
        let mut namespace = None;
        let mut object: Option<(&str, &str)> = None;
        let mut words = args.iter().filter_map(Value::as_str).peekable();
        while let Some(word) = words.next() {
            if word == "-n" || word == "--namespace" {
                namespace = words.next_if(|next| !next.is_empty()).or(namespace);
            } else if let Some(named) = word.strip_prefix("--namespace=") {
                namespace = Some(named);
            } else if object.is_none() && !word.starts_with('-') {
                let mut parts = word.split('/');
                object = match (parts.next(), parts.next()) {
                    (Some(kind), Some(name)) if !kind.is_empty() && !name.is_empty() => {
                        Some((kind, name))
                    }
                    _ => None,
                };
            }
        }
        // A Deployment, however kubectl's argument names it: `deployment`, `deploy`.
        let deployment = object.filter(|(kind, _)| kind.to_ascii_lowercase().starts_with("deploy"));
        Self {
            namespace: namespace.map(str::to_string),
            deployment: deployment.map(|(_, name)| name.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> DateTime<Utc> {
        DateTime::from_timestamp(1_790_000_000, 0).unwrap_or_default()
    }

    fn run(end: RunEnd) -> EndedRun {
        EndedRun {
            id: Uuid::from_u128(1),
            runbook_id: Uuid::from_u128(2),
            name: " Flush \"the\" cache ".to_string(),
            end,
            at: at(),
            failure: Some("Step \"Ping\" failed.".to_string()),
            incident_id: None,
            alert_id: None,
            is_private: false,
        }
    }

    fn command(text: &str) -> AiCommand {
        AiCommand {
            job_id: Uuid::from_u128(3),
            project_id: Uuid::from_u128(4),
            command: text.to_string(),
            has_succeeded: true,
            at: at(),
            kubectl_args: Vec::new(),
            cluster_id: None,
            resource: None,
            suggestion_id: None,
            ai_run_id: None,
            incident_id: None,
            alert_id: None,
            is_private: false,
        }
    }

    #[test]
    fn a_run_says_how_it_ended_and_what_it_was_for() {
        let ran = run(RunEnd::Completed).entry();
        assert_eq!(ran.event_type, "runbook");
        assert_eq!(ran.title, r#"Runbook "Flush \"the\" cache" ran"#);
        // Why an earlier step failed is no part of a run that got to its end.
        assert_eq!(
            ran.description,
            r#"OneUptime ran the runbook "Flush \"the\" cache", and it completed."#
        );
        assert_eq!(
            ran.attributes,
            attributes([
                ("oneuptime.change.source", Some("runbook".to_string())),
                ("oneuptime.change.status", Some("succeeded".to_string())),
                (
                    "oneuptime.runbook_execution.id",
                    Some(Uuid::from_u128(1).to_string())
                ),
                ("oneuptime.runbook.id", Some(Uuid::from_u128(2).to_string())),
            ])
        );

        let failed = EndedRun {
            incident_id: Some(Uuid::from_u128(5)),
            alert_id: Some(Uuid::from_u128(6)),
            ..run(RunEnd::Failed)
        }
        .entry();
        assert_eq!(failed.title, r#"Runbook "Flush \"the\" cache" failed"#);
        assert_eq!(
            failed.description,
            r#"OneUptime ran the runbook "Flush \"the\" cache" for an incident, and it failed. Step "Ping" failed."#
        );
        assert_eq!(failed.attributes["oneuptime.change.status"], "failed");
        assert_eq!(
            failed.attributes["oneuptime.incident.id"],
            Uuid::from_u128(5).to_string()
        );
        assert_eq!(
            failed.attributes["oneuptime.alert.id"],
            Uuid::from_u128(6).to_string()
        );

        let cancelled = EndedRun {
            name: "  ".to_string(),
            failure: None,
            alert_id: Some(Uuid::from_u128(6)),
            ..run(RunEnd::Cancelled)
        }
        .entry();
        assert_eq!(cancelled.title, r#"Runbook "Runbook" was cancelled"#);
        assert_eq!(
            cancelled.description,
            r#"OneUptime ran the runbook "Runbook" for an alert, and it was cancelled."#
        );
    }

    #[test]
    fn a_command_says_what_it_ran_on() {
        let restart = AiCommand {
            kubectl_args: vec![
                json!("rollout"),
                json!("restart"),
                json!("deployment/api"),
                json!("-n"),
                json!("web"),
            ],
            cluster_id: Some(Uuid::from_u128(7)),
            ai_run_id: Some(Uuid::from_u128(8)),
            incident_id: Some(Uuid::from_u128(9)),
            ..command("kubectl rollout restart deployment/api -n web")
        }
        .entry();
        assert_eq!(restart.event_type, "remediation");
        assert_eq!(
            restart.title,
            "OneUptime AI ran kubectl rollout restart deployment/api -n web"
        );
        assert_eq!(
            restart.description,
            "OneUptime AI ran this command for an incident, and it succeeded."
        );
        assert_eq!(
            restart.attributes,
            attributes([
                ("oneuptime.change.source", Some("oneuptime-ai".to_string())),
                ("oneuptime.change.status", Some("succeeded".to_string())),
                (
                    "oneuptime.command",
                    Some("kubectl rollout restart deployment/api -n web".to_string())
                ),
                (
                    "oneuptime.kubernetes.cluster.id",
                    Some(Uuid::from_u128(7).to_string())
                ),
                ("k8s.namespace.name", Some("web".to_string())),
                ("k8s.deployment.name", Some("api".to_string())),
                ("oneuptime.ai_run.id", Some(Uuid::from_u128(8).to_string())),
                (
                    "oneuptime.incident.id",
                    Some(Uuid::from_u128(9).to_string())
                ),
            ])
        );

        let failed = AiCommand {
            has_succeeded: false,
            resource: Some(("Host".to_string(), Uuid::from_u128(10))),
            alert_id: Some(Uuid::from_u128(11)),
            ..command("systemctl restart nginx")
        }
        .entry();
        assert_eq!(
            failed.title,
            "OneUptime AI's command failed: systemctl restart nginx"
        );
        assert_eq!(
            failed.description,
            "OneUptime AI ran this command for an alert, and it failed - it may have changed something before it failed."
        );
        assert_eq!(failed.attributes["oneuptime.resource.type"], "Host");
        assert_eq!(
            failed.attributes["oneuptime.resource.id"],
            Uuid::from_u128(10).to_string()
        );
    }

    /// That it ran, when, where and how it ended is all that is told of what was done for a
    /// private record: not what was run, nor for which one, nor why it failed.
    #[test]
    fn what_was_done_for_a_private_record_says_only_that_it_ran_where_and_when() {
        for (end, title, outcome, status) in [
            (RunEnd::Completed, "A runbook ran", "completed", "succeeded"),
            (RunEnd::Failed, "A runbook failed", "failed", "failed"),
            (
                RunEnd::Cancelled,
                "A runbook was cancelled",
                "was cancelled",
                "cancelled",
            ),
        ] {
            let run = EndedRun {
                incident_id: Some(Uuid::from_u128(5)),
                alert_id: Some(Uuid::from_u128(6)),
                is_private: true,
                ..run(end)
            };
            assert_eq!(
                run.entry(),
                ParsedChangeEventEntry {
                    time: Some(at()),
                    event_type: "runbook".to_string(),
                    title: title.to_string(),
                    description: format!(
                        "OneUptime ran a runbook, and it {outcome}. It was for a private incident or alert. Only those who may read it see what was run."
                    ),
                    attributes: attributes([
                        ("oneuptime.change.source", Some("runbook".to_string())),
                        ("oneuptime.change.status", Some(status.to_string())),
                    ]),
                }
            );
        }

        for (has_succeeded, title, outcome, status) in [
            (true, "OneUptime AI ran a fix", "succeeded", "succeeded"),
            (
                false,
                "OneUptime AI's fix failed",
                "failed - it may have changed something before it failed",
                "failed",
            ),
        ] {
            let undo = AiCommand {
                has_succeeded,
                kubectl_args: ["rollout", "undo", "deployment/api", "-n", "web"]
                    .map(|word| json!(word))
                    .to_vec(),
                cluster_id: Some(Uuid::from_u128(7)),
                resource: Some(("Host".to_string(), Uuid::from_u128(10))),
                suggestion_id: Some(Uuid::from_u128(12)),
                ai_run_id: Some(Uuid::from_u128(8)),
                incident_id: Some(Uuid::from_u128(9)),
                alert_id: Some(Uuid::from_u128(11)),
                is_private: true,
                ..command("kubectl rollout undo deployment/api -n web")
            };
            assert_eq!(
                undo.entry(),
                ParsedChangeEventEntry {
                    time: Some(at()),
                    event_type: "rollback".to_string(),
                    title: title.to_string(),
                    description: format!(
                        "OneUptime AI ran a fix, and it {outcome}. It was for a private incident or alert. Only those who may read it see what was run."
                    ),
                    attributes: attributes([
                        ("oneuptime.change.source", Some("oneuptime-ai".to_string())),
                        ("oneuptime.change.status", Some(status.to_string())),
                        (
                            "oneuptime.kubernetes.cluster.id",
                            Some(Uuid::from_u128(7).to_string())
                        ),
                        ("k8s.namespace.name", Some("web".to_string())),
                        ("k8s.deployment.name", Some("api".to_string())),
                        ("oneuptime.resource.type", Some("Host".to_string())),
                        (
                            "oneuptime.resource.id",
                            Some(Uuid::from_u128(10).to_string())
                        ),
                    ]),
                }
            );
        }
    }

    #[test]
    fn a_command_that_undoes_is_a_rollback() {
        for (text, kind) in [
            ("kubectl rollout undo deployment/api", "rollback"),
            ("kubectl rollout  UNDO deployment/api", "rollback"),
            ("docker service rollback web", "rollback"),
            ("qm rollback 100 before-upgrade", "rollback"),
            ("kubectl rollout restart deployment/undo", "remediation"),
            ("systemctl restart rollbacks", "remediation"),
        ] {
            assert_eq!(command(text).entry().event_type, kind, "{text}");
        }
    }

    #[test]
    fn a_kubectl_command_names_its_namespace_and_its_deployment_plainly_or_not_at_all() {
        let target = |line: &str| {
            let args: Vec<Value> = line.split(' ').map(|word| json!(word)).collect();
            let target = KubectlTarget::of(&args);
            (target.namespace, target.deployment)
        };
        let some = |text: &str| Some(text.to_string());
        assert_eq!(
            target("rollout restart deploy/api --namespace web"),
            (some("web"), some("api"))
        );
        assert_eq!(
            target("scale Deployment.apps/api --namespace=web --replicas=3"),
            (some("web"), some("api"))
        );
        // The first object it names is what it is about.
        assert_eq!(
            target("delete pod/api-1 deployment/api -n web"),
            (some("web"), None)
        );
        assert_eq!(target("rollout restart deployment api"), (None, None));
        assert_eq!(target("get pods -n"), (None, None));
    }

    #[test]
    fn a_long_text_is_cut_and_says_so() {
        let long = "x".repeat(MAX_TEXT_LENGTH + 1);
        let cut = format!("{}…", "x".repeat(MAX_TEXT_LENGTH - 1));
        assert_eq!(command(&long).entry().attributes["oneuptime.command"], cut);
        let kept = "x".repeat(MAX_TEXT_LENGTH);
        assert_eq!(command(&kept).entry().attributes["oneuptime.command"], kept);
        assert_eq!(command(" ").entry().title, "OneUptime AI ran a command");
    }
}
