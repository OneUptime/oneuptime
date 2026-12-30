//! A fix that worked, written down as a runbook (Node's `VerifiedFixRunbook`, #6801): what
//! OneUptime AI ran for an incident or an alert, once the fix was verified, as the procedure the
//! team reviews and reuses.
//!
//! - A command on a Runner becomes a Bash step on that Runner, as written, with the same time
//!   limit. One the policy made a person approve waits for an approval in the runbook too.
//! - A change through a cluster's or a resource's AI agent, or through an MCP server, becomes a
//!   manual step that holds the exact command or call: a runbook's own steps cannot reach those
//!   agents, and would go around the command policy if they could. The step says to ask
//!   OneUptime AI for the change, or to make it by hand.
//! - A command or a call that did not run, or failed, is left out: the runbook is what worked.
//!
//! The runbook starts turned off: nobody runs it, no rule starts it and OneUptime AI never picks
//! it until a person has read its steps and turned it on. Pure: the save route builds the
//! runbook with it.

use ou_model_hooks::js;
use ou_model_hooks::told_to_others::ToldRecord;
use serde_json::{json, Value};
use uuid::Uuid;

use super::command_plan::{
    CommandPlan, CommandRunStatus, CommandStepType, PlanCommand, PolicyVerdict,
};
use super::mcp_plan::{McpCall, McpCallPlan, McpCallStatus};
use super::suggestion::{SuggestionType, VerificationStatus};

/// The longest step title the runbook editor shows on one line
/// (`MAX_VERIFIED_FIX_STEP_TITLE_LENGTH`).
pub const MAX_STEP_TITLE_LENGTH: usize = 120;
/// The longest runbook name (`ColumnLength.ShortText`).
pub const MAX_RUNBOOK_NAME_LENGTH: usize = 100;
/// The longest runbook description (`ColumnLength.LongText`).
const MAX_RUNBOOK_DESCRIPTION_LENGTH: usize = 500;

/// Why a fix cannot be saved as a runbook (`VerifiedFixRunbookRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The fix was not verified: only what worked is written down.
    NotVerified,
    /// The fix ran a runbook already.
    RanARunbook,
    /// Nothing of the fix ran and succeeded.
    NothingRan,
    /// It was saved as a runbook already.
    AlreadySaved,
}

impl Refusal {
    /// What the person who asked is told (`VERIFIED_FIX_RUNBOOK_REFUSAL_MESSAGES`).
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotVerified => "Only a fix that worked can be saved as a runbook, and this one has not been verified. Wait for its verification, or write the runbook yourself under Runbooks.",
            Self::RanARunbook => "This fix ran a runbook already, so there is nothing new to save. Open the runbook from the fix to change it.",
            Self::NothingRan => "None of this fix's commands ran and succeeded, so there is nothing to save as a runbook.",
            Self::AlreadySaved => "This fix is saved as a runbook already. Open that runbook from the fix.",
        }
    }
}

/// The incident or alert a fix was for, as the runbook names it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubjectText {
    /// "incident" or "alert", as a sentence names it.
    pub kind: &'static str,
    /// "#42" or "INC-42"; empty when it has none.
    pub handle: String,
    /// Its title; empty when it has none.
    pub title: String,
    /// Whether it is private: people who may not read it read the runbook, which then names it
    /// by its number alone.
    pub is_private: bool,
}

impl SubjectText {
    fn as_told(&self) -> ToldRecord {
        ToldRecord::new(self.kind, js::trim(&self.handle), self.is_private)
    }
}

/// What the runbook is written from: the fix, and the incident or alert it fixed
/// (`VerifiedFixRunbookInput`).
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// What the fix is; none when the row says nothing this server knows.
    pub suggestion_type: Option<SuggestionType>,
    /// Whether it helped; none when it was never watched.
    pub verification_status: Option<VerificationStatus>,
    /// Its commands.
    pub command_plan: Option<&'a CommandPlan>,
    /// Its changes through MCP servers.
    pub mcp_plan: Option<&'a McpCallPlan>,
    /// The runbook it was saved as, when it was.
    pub saved_as_runbook_id: Option<&'a str>,
    /// What it fixed.
    pub subject: &'a SubjectText,
}

/// The runbook a verified fix is written down as (`VerifiedFixRunbookDraft`).
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// Its name, before it is made unique in the project.
    pub name: String,
    /// What it says of itself.
    pub description: String,
    /// Its steps, as a runbook keeps them.
    pub steps: Vec<Value>,
}

/// `text` on one line, cut to `max_length` UTF-16 units with "…" (`cut`).
fn cut(text: &str, max_length: usize) -> String {
    let line = text
        .split(js::is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if js::length(&line) <= max_length {
        return line;
    }
    let head = js::slice(&line, max_length.saturating_sub(1));
    format!("{}…", head.trim_end_matches(js::is_space))
}

/// The commands of the fix that ran and succeeded, in the order they ran
/// (`getSucceededCommands`): a command composed for another host never ran.
pub fn succeeded_commands(plan: Option<&CommandPlan>) -> Vec<&PlanCommand> {
    let mut commands: Vec<&PlanCommand> = plan
        .map(|plan| plan.commands.iter())
        .into_iter()
        .flatten()
        .filter(|command| {
            command.step_type != CommandStepType::Ssh
                && command
                    .execution
                    .as_ref()
                    .is_some_and(|run| run.status == CommandRunStatus::Succeeded)
        })
        .collect();
    commands.sort_by_key(|command| command.sequence);
    commands
}

/// The calls of the fix through MCP servers that were made and succeeded, in the order they
/// were made (`getSucceededMcpCalls`).
pub fn succeeded_mcp_calls(plan: Option<&McpCallPlan>) -> Vec<&McpCall> {
    let mut calls: Vec<&McpCall> = plan
        .map(|plan| plan.calls.iter())
        .into_iter()
        .flatten()
        .filter(|call| call.status == McpCallStatus::Succeeded)
        .collect();
    calls.sort_by_key(|call| call.sequence);
    calls
}

/// Why the fix cannot be saved as a runbook, or none when it can
/// (`getVerifiedFixRunbookRefusal`).
pub fn refusal(input: &Input<'_>) -> Option<Refusal> {
    if input.suggestion_type == Some(SuggestionType::Runbook) {
        return Some(Refusal::RanARunbook);
    }
    if input.saved_as_runbook_id.is_some_and(|id| !id.is_empty()) {
        return Some(Refusal::AlreadySaved);
    }
    if input.verification_status != Some(VerificationStatus::Verified) {
        return Some(Refusal::NotVerified);
    }
    let ran_something = if input.suggestion_type == Some(SuggestionType::McpToolCalls) {
        !succeeded_mcp_calls(input.mcp_plan).is_empty()
    } else {
        !succeeded_commands(input.command_plan).is_empty()
    };
    (!ran_something).then_some(Refusal::NothingRan)
}

/// "incident #42", or "the incident" when it has no handle; "private incident #42" for a private
/// one.
fn name_subject(subject: &SubjectText) -> String {
    let handle = js::trim(&subject.handle);
    if let Some(private) = subject.as_told().instead_of_title() {
        private
    } else if handle.is_empty() {
        format!("the {}", subject.kind)
    } else {
        format!("{} {handle}", subject.kind)
    }
}

/// What a step says under its title: why it ran, what it did, how to undo it.
fn describe_command(command: &PlanCommand, lead: Option<String>) -> String {
    let rationale = js::trim(&command.rationale);
    let effect = js::trim(&command.expected_effect);
    let undo = command.rollback_command.as_deref().map(js::trim);
    [
        lead,
        (!rationale.is_empty()).then(|| format!("Why: {rationale}")),
        (!effect.is_empty()).then(|| format!("What it does: {effect}")),
        undo.filter(|undo| !undo.is_empty())
            .map(|undo| format!("To undo it: {undo}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n")
}

/// Where a change through an AI agent ran: "the prod cluster", "web-01 (Docker AI Agent)".
fn agent_target(command: &PlanCommand) -> String {
    if command.step_type == CommandStepType::Kubectl {
        let cluster = js::trim(
            command
                .kubernetes_cluster_name_snapshot
                .as_deref()
                .unwrap_or_default(),
        );
        return if cluster.is_empty() {
            "the cluster".to_string()
        } else {
            format!("the {cluster} cluster")
        };
    }
    let resource = js::trim(
        command
            .resource_name_snapshot
            .as_deref()
            .unwrap_or_default(),
    );
    let agent = js::trim(&command.runner_name_snapshot);
    match (resource.is_empty(), agent.is_empty()) {
        (false, false) => format!("{resource} ({agent})"),
        (false, true) => resource.to_string(),
        (true, false) => agent.to_string(),
        (true, true) => "the resource".to_string(),
    }
}

/// A call's arguments as `JSON.stringify(arguments, null, 2)` writes them.
fn indented_arguments(call: &McpCall) -> String {
    serde_json::to_string_pretty(&Value::Object(call.arguments.clone()))
        .unwrap_or_else(|_| "{}".to_string())
}

/// The runbook steps of what ran (`toRunbookSteps`), each with a new id, in order.
pub fn to_runbook_steps(commands: &[&PlanCommand], calls: &[&McpCall]) -> Vec<Value> {
    let mut steps: Vec<Value> = Vec::with_capacity(commands.len() + calls.len());
    let mut add = |mut step: Value| {
        if let Some(fields) = step.as_object_mut() {
            fields.insert("id".to_string(), json!(Uuid::new_v4().to_string()));
            fields.insert("order".to_string(), json!(steps.len() + 1));
        }
        steps.push(step);
    };
    for command in commands {
        if command.step_type == CommandStepType::Bash {
            add(json!({
                "type": "Bash",
                "title": cut(&command.command, MAX_STEP_TITLE_LENGTH),
                "description": describe_command(command, None),
                "requireApprovalBeforeRunning":
                    command.policy_verdict == PolicyVerdict::RequiresApproval,
                "config": {
                    "script": command.command,
                    "agentId": command.runner_id,
                    "timeoutInMs": command.timeout_in_ms,
                },
            }));
            continue;
        }
        let target = agent_target(command);
        add(json!({
            "type": "Manual",
            "title": cut(&format!("On {target}: {}", command.command), MAX_STEP_TITLE_LENGTH),
            "description": describe_command(
                command,
                Some(format!(
                    "Run this on {target}: {}\n\nOneUptime AI made this change through the AI agent there. Ask OneUptime AI to make it again, or make it yourself, then mark this step done.",
                    command.command
                )),
            ),
            "config": {},
        }));
    }
    for call in calls {
        let server = js::trim(&call.server_name_snapshot);
        let server = if server.is_empty() {
            "the MCP server"
        } else {
            server
        };
        add(json!({
            "type": "Manual",
            "title": cut(&format!("{} on {server}", call.tool_name), MAX_STEP_TITLE_LENGTH),
            "description": format!(
                "Call the tool {} on {server} with these arguments:\n\n{}\n\nOneUptime AI made this change through the MCP server. Ask OneUptime AI to make it again, or make it yourself, then mark this step done.",
                call.tool_name,
                indented_arguments(call)
            ),
            "config": {},
        }));
    }
    steps
}

/// The runbook a verified fix is written down as (`buildVerifiedFixRunbook`): named for what it
/// fixed, saying where it comes from, its steps what ran. Its name may be taken in the project
/// already; [`unique_name`] makes it unique.
pub fn build(input: &Input<'_>) -> Draft {
    let is_mcp = input.suggestion_type == Some(SuggestionType::McpToolCalls);
    let commands = if is_mcp {
        Vec::new()
    } else {
        succeeded_commands(input.command_plan)
    };
    let calls = if is_mcp {
        succeeded_mcp_calls(input.mcp_plan)
    } else {
        Vec::new()
    };
    let subject = input.subject.as_told();
    let title = subject
        .field(Some(js::trim(&input.subject.title)))
        .filter(|title| !title.is_empty());
    let called = subject
        .instead_of_title()
        .or_else(|| title.map(str::to_string));
    let name = cut(
        &match called {
            Some(called) => format!("Fix: {called}"),
            None => "Verified fix".to_string(),
        },
        MAX_RUNBOOK_NAME_LENGTH,
    );
    let description = cut(
        &format!(
            "Written from the fix OneUptime AI ran for {}{}, which was verified when it recovered. Turned off until someone reviews each step and turns it on.",
            name_subject(input.subject),
            title.map(|title| format!(" ({title})")).unwrap_or_default()
        ),
        MAX_RUNBOOK_DESCRIPTION_LENGTH,
    );
    Draft {
        name,
        description,
        steps: to_runbook_steps(&commands, &calls),
    }
}

/// A name no runbook of the project has yet (`getUniqueRunbookName`): `name` itself, or with
/// " (2)", " (3)" ... after it, cut so the whole stays within a runbook's name.
pub fn unique_name(name: &str, taken_names: &[String]) -> String {
    let taken: std::collections::HashSet<String> = taken_names
        .iter()
        .map(|taken| js::trim(taken).to_lowercase())
        .collect();
    if !taken.contains(&js::trim(name).to_lowercase()) {
        return name.to_string();
    }
    for number in 2..1000 {
        let suffix = format!(" ({number})");
        let candidate = format!(
            "{}{suffix}",
            cut(name, MAX_RUNBOOK_NAME_LENGTH - js::length(&suffix))
        );
        if !taken.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    format!(
        "{} {}",
        cut(name, MAX_RUNBOOK_NAME_LENGTH - 37),
        Uuid::new_v4()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plan(commands: Value) -> Option<CommandPlan> {
        CommandPlan::parse(Some(&json!({ "commands": commands })))
    }

    fn ran(sequence: i64, step: Value, status: &str) -> Value {
        let mut command = json!({
            "sequence": sequence,
            "runnerId": "8f2c1f6a-0000-4000-8000-000000000001",
            "runnerNameSnapshot": "prod runner",
            "command": "systemctl restart nginx",
            "timeoutInMs": 30000,
            "rationale": "nginx stopped answering",
            "expectedEffect": "nginx serves again",
            "rollbackCommand": "systemctl stop nginx",
            "policyVerdict": "RequiresApproval",
            "execution": { "status": status },
        });
        if let (Some(command), Some(step)) = (command.as_object_mut(), step.as_object()) {
            for (key, value) in step {
                command.insert(key.clone(), value.clone());
            }
        }
        command
    }

    fn subject() -> SubjectText {
        SubjectText {
            kind: "incident",
            handle: "#42".to_string(),
            title: "  Checkout is down ".to_string(),
            is_private: false,
        }
    }

    /// Whoever reads the project's runbooks reads this one, and may not be allowed to read a
    /// private incident or alert.
    #[test]
    fn the_fix_of_a_private_record_is_named_by_its_number_alone() {
        let commands = plan(json!([ran(1, json!({"stepType": "Bash"}), "Succeeded")]));
        let draft_of = |kind: &'static str, handle: &str| {
            let subject = SubjectText {
                kind,
                handle: handle.to_string(),
                is_private: true,
                ..subject()
            };
            build(&Input {
                suggestion_type: Some(SuggestionType::CommandPlan),
                verification_status: Some(VerificationStatus::Verified),
                command_plan: commands.as_ref(),
                mcp_plan: None,
                saved_as_runbook_id: None,
                subject: &subject,
            })
        };
        for (kind, handle, named) in [
            ("incident", "INC-42", "private incident INC-42"),
            ("alert", "#7", "private alert #7"),
            ("incident", "", "private incident"),
        ] {
            let draft = draft_of(kind, handle);
            assert_eq!(draft.name, format!("Fix: {named}"));
            assert_eq!(
                draft.description,
                format!("Written from the fix OneUptime AI ran for {named}, which was verified when it recovered. Turned off until someone reviews each step and turns it on.")
            );
            assert_eq!(draft.steps.len(), 1);
        }
    }

    #[test]
    fn only_a_verified_fix_of_its_own_commands_is_saved_and_once() {
        let commands = plan(json!([ran(1, json!({"stepType": "Bash"}), "Succeeded")]));
        let subject = subject();
        let input = |kind, verification, saved| Input {
            suggestion_type: kind,
            verification_status: verification,
            command_plan: commands.as_ref(),
            mcp_plan: None,
            saved_as_runbook_id: saved,
            subject: &subject,
        };
        let verified = Some(VerificationStatus::Verified);
        let command_plan = Some(SuggestionType::CommandPlan);
        assert_eq!(
            refusal(&input(Some(SuggestionType::Runbook), verified, None)),
            Some(Refusal::RanARunbook)
        );
        assert_eq!(
            refusal(&input(command_plan, verified, Some("rb"))),
            Some(Refusal::AlreadySaved)
        );
        for status in [
            None,
            Some(VerificationStatus::Pending),
            Some(VerificationStatus::Failed),
        ] {
            assert_eq!(
                refusal(&input(command_plan, status, None)),
                Some(Refusal::NotVerified)
            );
        }
        assert_eq!(refusal(&input(command_plan, verified, None)), None);
        assert_eq!(
            refusal(&input(Some(SuggestionType::McpToolCalls), verified, None)),
            Some(Refusal::NothingRan)
        );
    }

    #[test]
    fn what_ran_becomes_its_steps_in_order() {
        let commands = plan(json!([
            ran(
                3,
                json!({"stepType": "Kubectl", "kubernetesClusterId": "8f2c1f6a-0000-4000-8000-000000000002",
                       "kubernetesClusterNameSnapshot": "prod", "command": "kubectl rollout restart deployment/api"}),
                "Succeeded"
            ),
            ran(1, json!({"stepType": "Bash"}), "Succeeded"),
            ran(
                2,
                json!({"stepType": "Bash", "command": "rm -rf /tmp/cache"}),
                "Failed"
            ),
        ]));
        let subject = subject();
        let draft = build(&Input {
            suggestion_type: Some(SuggestionType::CommandPlan),
            verification_status: Some(VerificationStatus::Verified),
            command_plan: commands.as_ref(),
            mcp_plan: None,
            saved_as_runbook_id: None,
            subject: &subject,
        });
        assert_eq!(draft.name, "Fix: Checkout is down");
        assert_eq!(
            draft.description,
            "Written from the fix OneUptime AI ran for incident #42 (Checkout is down), which was verified when it recovered. Turned off until someone reviews each step and turns it on."
        );
        assert_eq!(draft.steps.len(), 2);
        let bash = &draft.steps[0];
        assert_eq!(bash["order"], 1);
        assert_eq!(bash["type"], "Bash");
        assert_eq!(bash["title"], "systemctl restart nginx");
        assert_eq!(bash["requireApprovalBeforeRunning"], true);
        assert_eq!(
            bash["config"],
            json!({"script": "systemctl restart nginx", "agentId": "8f2c1f6a-0000-4000-8000-000000000001", "timeoutInMs": 30000})
        );
        assert_eq!(
            bash["description"],
            "Why: nginx stopped answering\n\nWhat it does: nginx serves again\n\nTo undo it: systemctl stop nginx"
        );
        let manual = &draft.steps[1];
        assert_eq!(manual["order"], 2);
        assert_eq!(manual["type"], "Manual");
        assert_eq!(
            manual["title"],
            "On the prod cluster: kubectl rollout restart deployment/api"
        );
        assert!(manual["description"]
            .as_str()
            .is_some_and(|text| text.starts_with("Run this on the prod cluster: kubectl rollout restart deployment/api\n\nOneUptime AI made this change")));
        assert_eq!(manual["config"], json!({}));
    }

    #[test]
    fn a_taken_name_gets_a_number_and_stays_a_runbook_name() {
        assert_eq!(unique_name("Fix: api", &[]), "Fix: api");
        let taken = vec![" fix: API ".to_string(), "Fix: api (2)".to_string()];
        assert_eq!(unique_name("Fix: api", &taken), "Fix: api (3)");
        let long = "x".repeat(100);
        let named = unique_name(&long, std::slice::from_ref(&long));
        assert_eq!(js::length(&named), 100);
        assert!(named.ends_with("… (2)"));
        assert_eq!(cut("  a \n b\t c ", 120), "a b c");
    }
}

#[cfg(test)]
#[path = "verified_fix_runbook_tests.rs"]
mod coverage_tests;
