//! Notification message builders and case summary Markdown formatting.

use super::*;
use crate::security_case_ai_hold_words::describe_ai_hold_done_line;
use crate::security_case_targets::{
    describe_target_duration, minutes_left, CaseTarget, TargetAlertKind,
};
use crate::security_case_values::NotificationChoice;
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::PlaybookApprovalEmailEvidence;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::security_playbook::playbook_action;
use ou_model_hooks::security_playbook_steps::parse_steps;
use ou_notifications::telephony_config::build_notification_sms;
use ou_security::mitre::describe_mitre_id;
use serde_json::{json, Map, Value};

/// "1 person", "3 people".
pub(super) fn people(count: usize) -> String {
    format!("{count} {}", if count == 1 { "person" } else { "people" })
}

/// "a1 (IP), a2 (Host), and 3 more": what a message names a case's entities by
/// (`describeEntities`).
pub(super) fn describe_entities(entities: &[SecurityEntity]) -> String {
    let shown: Vec<String> = entities
        .iter()
        .take(ENTITY_NAME_LIMIT)
        .map(|entity| format!("{} ({})", entity.value, entity.entity_type))
        .collect();
    let more = entities.len().saturating_sub(shown.len());
    format!(
        "{}{}",
        shown.join(", "),
        if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        }
    )
}

/// The case's own rows of its emails (`getCaseEmailVars`).
pub(super) fn case_email_vars(facts: &Facts) -> Map<String, Value> {
    let mut vars = Map::new();
    let mut set = |key: &str, value: String| {
        vars.insert(key.to_string(), Value::String(value));
    };
    set("caseNumber", facts.number.clone());
    set("caseTitle", facts.title.clone());
    set("casePriority", facts.priority.clone());
    set("caseStatus", facts.status.clone());
    set("caseSource", facts.source.clone());
    set("caseAssignee", facts.assignee.clone());
    set("caseEntities", describe_entities(&facts.entities));
    set(
        "caseMitreTactics",
        facts
            .mitre_tactics
            .iter()
            .map(|tactic| describe_mitre_id(tactic))
            .collect::<Vec<_>>()
            .join(", "),
    );
    set("caseDescription", facts.description_html.clone());
    set("caseViewLink", facts.url.clone());
    set("projectName", facts.project_name.clone());
    set("priorityBadgeText", facts.priority.clone());
    for (name, value) in
        ou_notifications::email_color::template_variables("priority", Some(&facts.priority_color))
    {
        vars.insert(name, Value::String(value));
    }
    vars
}

/// The case in a few lines, as the notices say it.
pub(super) fn case_summary_markdown(facts: &Facts) -> MarkdownText {
    security_case_summary_markdown(&CaseSummary {
        number: &facts.number,
        title: &facts.title,
        url: &facts.url,
        priority: &facts.priority,
        status: &facts.status,
        assignee: (facts.assignee != "Unassigned").then_some(facts.assignee.as_str()),
        detection_count: facts.detection_count,
        entities: &facts.entities,
        mitre_tactics: &facts.mitre_tactics,
    })
}

/// A case, as its summary says it (`SecurityCaseSummaryInput`).
#[derive(Debug, Clone, Copy)]
pub struct CaseSummary<'a> {
    /// Its number, as the project writes it.
    pub number: &'a str,
    /// Its title.
    pub title: &'a str,
    /// Its page; empty for none.
    pub url: &'a str,
    /// Its priority, as the project names it.
    pub priority: &'a str,
    /// Its status, as the project names it.
    pub status: &'a str,
    /// Who it is assigned to, when anybody is.
    pub assignee: Option<&'a str>,
    /// How many detections it holds.
    pub detection_count: i64,
    /// The users, hosts and addresses it is about.
    pub entities: &'a [SecurityEntity],
    /// Its MITRE ATT&CK tactics.
    pub mitre_tactics: &'a [String],
}

/// The case in a few lines, for an email, a Slack or Teams post, or a note
/// (`securityCaseSummaryMarkdown`).
pub fn security_case_summary_markdown(facts: &CaseSummary<'_>) -> MarkdownText {
    let mut lines: Vec<MarkdownText> = Vec::new();
    lines.push(if facts.url.is_empty() {
        FeedMarkdown::builder()
            .lit("**")
            .text(facts.number)
            .lit("** ")
            .text(facts.title)
            .build()
    } else {
        FeedMarkdown::builder()
            .lit("**[")
            .text(facts.number)
            .lit("](")
            .text(facts.url)
            .lit(")** ")
            .text(facts.title)
            .build()
    });
    let assigned = match facts.assignee {
        None => FeedMarkdown::as_markdown("Unassigned"),
        Some(assignee) => FeedMarkdown::builder()
            .lit("Assigned to **")
            .text(assignee)
            .lit("**")
            .build(),
    };
    lines.push(
        FeedMarkdown::builder()
            .lit("Priority **")
            .text(facts.priority)
            .lit("** · Status **")
            .text(facts.status)
            .lit("** · ")
            .markdown(&assigned)
            .build(),
    );
    let detections = format!(
        "{} detection{}",
        facts.detection_count,
        if facts.detection_count == 1 { "" } else { "s" }
    );
    lines.push(FeedMarkdown::builder().text(&detections).build());
    if !facts.entities.is_empty() {
        let shown: Vec<MarkdownText> = facts
            .entities
            .iter()
            .take(SUMMARY_ENTITY_LIMIT)
            .map(|entity| {
                let code = FeedMarkdown::code(&entity.value);
                FeedMarkdown::builder()
                    .markdown(&code)
                    .lit(" (")
                    .text(&entity.entity_type)
                    .lit(")")
                    .build()
            })
            .collect();
        let more = facts.entities.len().saturating_sub(shown.len());
        let args: Vec<MarkdownArg<'_>> = shown.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&args, ", ");
        let more_text = more.to_string();
        let line = if more > 0 {
            FeedMarkdown::builder()
                .lit("Entities: ")
                .markdown(&joined)
                .lit(", and ")
                .text(&more_text)
                .lit(" more")
                .build()
        } else {
            FeedMarkdown::builder()
                .lit("Entities: ")
                .markdown(&joined)
                .build()
        };
        lines.push(line);
    }
    if !facts.mitre_tactics.is_empty() {
        let described: Vec<String> = facts
            .mitre_tactics
            .iter()
            .map(|tactic| describe_mitre_id(tactic))
            .collect();
        let args: Vec<MarkdownArg<'_>> = described.iter().map(MarkdownArg::from).collect();
        let joined = FeedMarkdown::join(&args, ", ");
        lines.push(
            FeedMarkdown::builder()
                .lit("MITRE ATT&CK: ")
                .markdown(&joined)
                .build(),
        );
    }
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, "\n\n")
}

/// What happened, then the case in a few lines, for Slack and Microsoft Teams
/// (`buildChannelMarkdown`).
pub(super) fn channel_markdown(headline: &MarkdownText, facts: &Facts) -> String {
    let summary = case_summary_markdown(facts);
    FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(headline),
            MarkdownArg::Markdown(&summary),
        ],
        "\n\n",
    )
    .into_string()
}

/// What people are told when a case opens at their priority, or rises to it
/// (`buildPriorityReachedMessage`).
pub(super) fn priority_reached_message(
    facts: &Facts,
    is_new: bool,
    minimum: &NotificationChoice,
    ai_hold: Option<&AiHoldNotice>,
) -> Message {
    let (number, priority, title) = (&facts.number, &facts.priority, &facts.title);
    let headline = if is_new {
        format!("New {priority} security case {number}")
    } else {
        format!("Security case {number} is now {priority}")
    };
    let done_line = ai_hold
        .map(|hold| describe_ai_hold_done_line(&hold.done))
        .unwrap_or_default();
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("Security Case {number}: {title}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(match ai_hold {
            Some(hold) => format!(
                "A new {priority} security case opened in {}. {}",
                facts.project_name, hold.reason
            ),
            None if is_new => format!(
                "A new {priority} security case opened in {}. Nobody may be on it yet.",
                facts.project_name
            ),
            None => format!(
                "This security case in {} is now {priority}.",
                facts.project_name
            ),
        }),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(format!(
            "You can see this project's security cases, and you are told about cases at your chosen priority: {}. Change it in User Settings > Notification Settings.",
            minimum.describe()
        )),
    );
    if let Some(hold) = ai_hold {
        vars.insert("aiHoldReason".into(), json!(hold.reason));
        if !done_line.is_empty() {
            vars.insert("aiHoldDone".into(), json!(done_line));
        }
    }
    Message {
        event_type: EVENT_SECURITY_CASE_OPENED,
        subject: if is_new {
            format!("[{number}] New {priority} security case: {title}")
        } else {
            format!("[{number}] Security case is now {priority}: {title}")
        },
        template: "SecurityCaseOpened.hbs",
        email_vars: vars,
        sms: build_notification_sms(&match ai_hold {
            Some(hold) => format!("New {priority} security case {number}: {title}. {}", hold.reason),
            None if is_new => format!("New {priority} security case {number}: {title}."),
            None => format!("Security case {number} is now {priority}: {title}."),
        }),
        call: match ai_hold {
            Some(hold) => format!(
                "This is a message from OneUptime. {headline}: {title}. {} Open OneUptime to look into it. {CALL_ENDING}",
                hold.reason
            ),
            None => format!(
                "This is a message from OneUptime. {headline}: {title}. Open OneUptime to look into it. {CALL_ENDING}"
            ),
        },
        push_title: headline,
        push_body: match ai_hold {
            Some(hold) => format!("{title}: {}", hold.reason),
            None => format!("{title} ({})", facts.project_name),
        },
        push_type: "security-case-opened",
        require_interaction: facts.is_critical,
        // A Critical case is never held back in an email rollup, nor one that waited for OneUptime AI.
        force_immediate: facts.is_critical || ai_hold.is_some(),
    }
}

/// What a person is told when a case is assigned to them, or to a team they are on
/// (`buildAssignedMessage`).
pub(super) fn assigned_message(
    facts: &Facts,
    team_name: Option<&str>,
    assigned_by: Option<&str>,
) -> Message {
    let (number, priority, title) = (&facts.number, &facts.priority, &facts.title);
    let to_whom = team_name.unwrap_or("you");
    let assigned_to = team_name.map_or_else(
        || "you".to_string(),
        |team| format!("{team}, a team you are on"),
    );
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("Security Case {number}: {title}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(match assigned_by {
            Some(by) => format!("{by} assigned this {priority} security case to {assigned_to}."),
            None => format!("This {priority} security case was assigned to {assigned_to}."),
        }),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(match team_name {
            Some(team) => format!(
                "You are on {team}, the team this case is assigned to. {SETTINGS_SENTENCE}"
            ),
            None => format!("This case was assigned to you. {SETTINGS_SENTENCE}"),
        }),
    );
    Message {
        event_type: EVENT_SECURITY_CASE_ASSIGNED,
        subject: format!("[{number}] Security case assigned to {to_whom}: {title}"),
        template: "SecurityCaseAssigned.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Security case {number} ({priority}) is assigned to {to_whom}: {title}."
        )),
        call: format!(
            "This is a message from OneUptime. Security case {number}, priority {priority}, is assigned to {to_whom}: {title}. {CALL_ENDING}"
        ),
        push_title: format!("Security case {number} assigned to {to_whom}"),
        push_body: format!("{priority}: {title}"),
        push_type: "security-case-assigned",
        require_interaction: facts.is_critical,
        force_immediate: facts.is_critical,
    }
}

/// Why somebody hears what the people on a case are to know.
#[derive(Debug, Clone, Copy)]
pub(super) enum WhyTold {
    /// They are on the case.
    OnCase,
    /// Nobody is, and they are told about cases at its priority.
    NobodyOnCase,
    /// Nobody it is assigned to can see it, and they are told about cases at its priority.
    NobodyOnCaseSeesIt,
}

const NOBODY_ON_CASE_SEES_IT: &str = "Nobody this case is assigned to can see it";

/// Why a case goes to somebody who is not on it: `nobody` else hears of it, and they are told
/// about cases from `minimum` on.
fn told_by_priority(nobody: &str, minimum: Option<&NotificationChoice>) -> String {
    match minimum {
        Some(minimum) => format!(
            "{nobody}, and you are told about cases at your chosen priority: {}. {SETTINGS_SENTENCE}",
            minimum.describe()
        ),
        None => {
            format!("{nobody}, and you are told about cases at its priority. {SETTINGS_SENTENCE}")
        }
    }
}

/// Why somebody hears that a case was handed over, or that a step of it does not hold.
fn reason_on_case(why: WhyTold) -> String {
    match why {
        WhyTold::OnCase => format!("You are on this case. {SETTINGS_SENTENCE}"),
        WhyTold::NobodyOnCase => told_by_priority("Nobody is on this case", None),
        WhyTold::NobodyOnCaseSeesIt => told_by_priority(NOBODY_ON_CASE_SEES_IT, None),
    }
}

/// Why a person hears about a target: on the case, or watching its priority
/// (`SecurityCaseTargetAudience`).
#[derive(Debug, Clone)]
pub(super) struct TargetAudience {
    pub(super) why: WhyTold,
    pub(super) team_name: Option<String>,
    pub(super) minimum: Option<NotificationChoice>,
}

/// A target alert's own facts.
#[derive(Debug, Clone, Copy)]
pub(super) struct TargetFacts {
    pub(super) target: CaseTarget,
    pub(super) alert: TargetAlertKind,
    pub(super) due_at: DateTime<Utc>,
    pub(super) target_in_minutes: Option<i64>,
    pub(super) now: DateTime<Utc>,
}

/// "Acknowledge", "Contain": a target as a row of an email names it.
pub(super) fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

/// What a person is told when a case is about to miss a response target, or misses it: which
/// target, how long it was, when it is due - in their own time zone, on their own clock - and
/// why they are the one told (`buildTargetAlertMessage`).
pub(super) fn target_alert_message(
    facts: &Facts,
    target: &TargetFacts,
    audience: &TargetAudience,
    recipient: &Recipient,
) -> Message {
    let (number, priority, title) = (&facts.number, &facts.priority, &facts.title);
    let verb = target.target.verb();
    let is_missed = target.alert == TargetAlertKind::Missed;
    let target_duration = target.target_in_minutes.map(describe_target_duration);
    let time_left = describe_target_duration(minutes_left(target.due_at, target.now));
    let what = if is_missed {
        format!("missed its {verb} target")
    } else {
        format!("is about to miss its {verb} target")
    };
    let of_duration = target_duration
        .as_deref()
        .map(|duration| format!(" of {duration}"))
        .unwrap_or_default();
    let lead = match (target.target, is_missed) {
        (CaseTarget::Acknowledge, true) => format!(
            "Nobody has taken this {priority} security case on, and it missed its acknowledge target{of_duration}."
        ),
        (CaseTarget::Acknowledge, false) => format!(
            "Nobody has taken this {priority} security case on yet, and its acknowledge target is due in {time_left}."
        ),
        (CaseTarget::Contain, true) => format!(
            "This {priority} security case is not contained yet, and it missed its contain target{of_duration}."
        ),
        (CaseTarget::Contain, false) => format!(
            "This {priority} security case is not contained yet, and its contain target is due in {time_left}."
        ),
    };
    let minimum = audience.minimum.as_ref();
    let reason = match (audience.why, &audience.team_name) {
        (WhyTold::OnCase, Some(team)) => {
            format!("You are on {team}, the team this case is assigned to. {SETTINGS_SENTENCE}")
        }
        (WhyTold::OnCase, None) => format!("This case is assigned to you. {SETTINGS_SENTENCE}"),
        (WhyTold::NobodyOnCase, _) => told_by_priority("Nobody is on this case yet", minimum),
        (WhyTold::NobodyOnCaseSeesIt, _) => told_by_priority(NOBODY_ON_CASE_SEES_IT, minimum),
    };
    let zones: Vec<&str> = recipient.timezone.as_deref().into_iter().collect();
    let due_time = ou_workers::node_dates::dates_in_timezones(
        target.due_at,
        &zones,
        ou_workers::node_dates::prefers_twelve_hour(recipient.clock_format.as_deref()),
    )
    .join("<br/>");
    let mut vars = case_email_vars(facts);
    vars.insert("emailTitle".into(), json!(format!("{number} {what}")));
    vars.insert("leadSentence".into(), json!(lead));
    vars.insert("reasonSentence".into(), json!(reason));
    vars.insert(
        "targetText".into(),
        json!(match &target_duration {
            Some(duration) => format!("{} within {duration}", capitalize(verb)),
            None => capitalize(verb),
        }),
    );
    vars.insert("dueTime".into(), json!(due_time));
    Message {
        event_type: EVENT_SECURITY_CASE_TARGET,
        subject: if is_missed {
            format!("[{number}] Missed its {verb} target: {title}")
        } else {
            format!("[{number}] About to miss its {verb} target: {title}")
        },
        template: "SecurityCaseTargetDue.hbs",
        email_vars: vars,
        sms: build_notification_sms(&if is_missed {
            format!("Security case {number} ({priority}) missed its {verb} target: {title}.")
        } else {
            format!(
                "Security case {number} ({priority}) is about to miss its {verb} target, {time_left} left: {title}."
            )
        }),
        call: if is_missed {
            format!(
                "This is a message from OneUptime. Security case {number}, priority {priority}, missed its {verb} target: {title}. Open OneUptime to work it. {CALL_ENDING}"
            )
        } else {
            format!(
                "This is a message from OneUptime. Security case {number}, priority {priority}, is about to miss its {verb} target, with {time_left} left: {title}. Open OneUptime to work it. {CALL_ENDING}"
            )
        },
        push_title: format!("{number} {what}"),
        push_body: if is_missed {
            format!("{priority}: {title}")
        } else {
            format!("{time_left} left. {priority}: {title}")
        },
        push_type: "security-case-target",
        require_interaction: true,
        // A deadline: never held back.
        force_immediate: true,
    }
}

/// What a person is told when a task on a case is handed to them (`buildTaskAssignedMessage`).
pub(super) fn task_assigned_message(
    facts: &Facts,
    task_title: &str,
    assigned_by: Option<&str>,
    tasks_url: &str,
) -> Message {
    let (number, priority) = (&facts.number, &facts.priority);
    let mut vars = case_email_vars(facts);
    vars.insert("caseViewLink".into(), json!(tasks_url));
    vars.insert(
        "emailTitle".into(),
        json!(format!("Task for you on {number}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(match assigned_by {
            Some(by) => format!("{by} assigned you a task on this {priority} security case."),
            None => format!("You have a task on this {priority} security case."),
        }),
    );
    vars.insert(
        "reasonSentence".into(),
        json!(format!(
            "A task on this case was assigned to you. {SETTINGS_SENTENCE}"
        )),
    );
    vars.insert("taskTitle".into(), json!(task_title));
    Message {
        event_type: EVENT_SECURITY_CASE_TASK_ASSIGNED,
        subject: format!("[{number}] Task for you: {task_title}"),
        template: "SecurityCaseTaskAssigned.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Task for you on security case {number}: {task_title}."
        )),
        call: format!(
            "This is a message from OneUptime. You have a task on security case {number}, priority {priority}: {task_title}. {CALL_ENDING}"
        ),
        push_title: format!("Task for you on {number}"),
        push_body: task_title.to_string(),
        push_type: "security-case-task-assigned",
        require_interaction: false,
        force_immediate: facts.is_critical,
    }
}

/// What a person is told when a step of a case's Response Plan that OneUptime saw done stops
/// holding (`buildStepRegressedMessage`).
pub(super) fn step_regressed_message(
    facts: &Facts,
    line: &str,
    step_title: &str,
    why: WhyTold,
) -> Message {
    let (number, priority) = (&facts.number, &facts.priority);
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("A step stopped holding on {number}")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(format!(
            "A step of this {priority} security case's Response Plan that OneUptime saw done is not holding any more."
        )),
    );
    vars.insert("reasonSentence".into(), json!(reason_on_case(why)));
    vars.insert("evidenceLine".into(), json!(line));
    vars.insert("stepTitle".into(), json!(step_title));
    Message {
        event_type: EVENT_SECURITY_CASE_STEP_REGRESSED,
        subject: format!("[{number}] A step stopped holding: {line}"),
        template: "SecurityCaseStepRegressed.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Security case {number}: a step stopped holding. {line}"
        )),
        call: format!(
            "This is a message from OneUptime. A step of security case {number}, priority {priority}, stopped holding. {line} {CALL_ENDING}"
        ),
        push_title: format!("A step stopped holding on {number}"),
        push_body: line.to_string(),
        push_type: "security-case-step-regressed",
        require_interaction: facts.is_critical,
        force_immediate: true,
    }
}

/// "step 2 (Block the address)": the step of `steps` at `index`, as a notice names it - its
/// number alone when the run no longer has it (`describeStep`).
pub(super) fn describe_step(steps: Option<&Value>, index: usize) -> String {
    let steps = parse_steps(steps, playbook_action).unwrap_or_default();
    match steps.get(index) {
        Some(step) => format!("step {} ({})", index + 1, step.action.title),
        None => format!("step {}", index + 1),
    }
}

/// How a run started, when no person started it, for the approval email's "Started" row
/// (`describeRunTrigger`).
pub(super) fn describe_run_trigger(trigger: &str) -> &'static str {
    match trigger {
        "Case Opened" => "Automatically, when the case opened",
        "Detection Added" => "Automatically, for a new detection",
        "Triaged as Likely Malicious" => {
            "Automatically, when AI triage read the case as Likely Malicious"
        }
        "OneUptime AI" => "By OneUptime AI, which is working the case",
        "Automatic Response" => "Automatically, by an automatic response policy",
        _ => "By hand",
    }
}

/// A playbook's step that waits for somebody to approve it, as its notice says it.
#[derive(Debug, Clone)]
pub(super) struct WaitingStep {
    /// "step 2 (Add tasks)".
    pub(super) description: String,
    /// What the step does.
    pub(super) title: String,
    pub(super) playbook: String,
    pub(super) started_by: String,
    /// What the step would act on.
    pub(super) targets: Vec<String>,
    /// Where the email's button and the push open: the case's playbook runs.
    pub(super) approval_url: String,
}

/// What a person who may approve a playbook's step is told when it waits for them: the run does
/// nothing until somebody approves or rejects it, so it is never held back. The email's button
/// opens the approval on the case and decides nothing: a mail scanner follows every link
/// (`buildApprovalRequestedMessage`).
pub(super) fn approval_requested_message(
    facts: &Facts,
    waiting: &WaitingStep,
    evidence: Option<&PlaybookApprovalEmailEvidence>,
    is_on_case: bool,
    product: &str,
) -> Message {
    let number = &facts.number;
    let (step, playbook) = (&waiting.description, &waiting.playbook);
    let targets = waiting.targets.join(", ");
    let mut vars = case_email_vars(facts);
    let reason = if is_on_case {
        "You can approve playbook steps, and this case is assigned to you or to a team you are on."
    } else {
        "You can approve playbook steps, and nobody the case is assigned to can."
    };
    let step_targets = evidence
        .filter(|e| !e.targets.is_empty())
        .map(|e| e.targets.join("; "))
        .unwrap_or_else(|| targets.clone());
    let approval_action = evidence
        .map(|e| e.action.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| waiting.title.clone());
    let approval_left_alone = evidence
        .map(|e| e.left_alone.join("; "))
        .unwrap_or_default();
    let approval_evidence = evidence.map(|e| e.evidence.join(" ")).unwrap_or_default();
    let approval_undo = evidence
        .map(|e| e.undo.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Cannot be undone from {product}."));
    let approval_url = evidence
        .map(|e| e.approval_url.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| waiting.approval_url.clone());
    for (key, value) in [
        ("emailTitle", format!("Approval needed: {playbook}")),
        (
            "leadSentence",
            format!("Playbook {playbook} is waiting for someone to approve {step} on security case {number}. The run does nothing until somebody approves or rejects it on the case."),
        ),
        ("reasonSentence", format!("{reason} {SETTINGS_SENTENCE}")),
        ("playbookName", playbook.clone()),
        ("stepDescription", step.clone()),
        ("stepTargets", step_targets),
        ("startedBy", waiting.started_by.clone()),
        ("approvalAction", approval_action),
        ("approvalLeftAlone", approval_left_alone),
        ("approvalEvidence", approval_evidence),
        ("approvalUndo", approval_undo),
        ("caseViewLink", approval_url),
    ] {
        vars.insert(key.to_string(), Value::String(value));
    }
    let on = if targets.is_empty() {
        String::new()
    } else {
        format!(" on {targets}")
    };
    Message {
        event_type: EVENT_SECURITY_PLAYBOOK_APPROVAL,
        subject: format!("[{number}] Approval needed: {playbook}, {step}"),
        template: "SecurityPlaybookApprovalRequested.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Approval needed on security case {number}: playbook {playbook}, {step}{on}."
        )),
        call: format!(
            "This is a message from OneUptime. Playbook {playbook} is waiting for your approval on security case {number}: {}. {CALL_ENDING}",
            facts.title
        ),
        push_title: format!("Approval needed: {playbook}"),
        push_body: format!("{step} on {number}: {}", facts.title),
        push_type: "security-playbook-approval",
        require_interaction: true,
        // The run waits for them.
        force_immediate: true,
    }
}

/// What people are told when OneUptime AI hands a case to them (`buildAiHandedOffMessage`).
pub(super) fn ai_handed_off_message(
    facts: &Facts,
    reason: &str,
    why: WhyTold,
    ai_name: &str,
) -> Message {
    let (number, priority) = (&facts.number, &facts.priority);
    let mut vars = case_email_vars(facts);
    vars.insert(
        "emailTitle".into(),
        json!(format!("{ai_name} handed {number} to people")),
    );
    vars.insert(
        "leadSentence".into(),
        json!(format!(
            "{ai_name} was working this {priority} security case, and now a person has to."
        )),
    );
    vars.insert("reasonSentence".into(), json!(reason_on_case(why)));
    vars.insert("handOffReason".into(), json!(reason));
    Message {
        event_type: EVENT_SECURITY_CASE_AI_HANDED_OFF,
        subject: format!("[{number}] {ai_name} handed this case to people"),
        template: "SecurityCaseAiHandedOff.hbs",
        email_vars: vars,
        sms: build_notification_sms(&format!(
            "Security case {number}: {ai_name} handed it to people. {reason}"
        )),
        call: format!(
            "This is a message from OneUptime. {ai_name} handed security case {number}, priority {priority}, to people. {reason} {CALL_ENDING}"
        ),
        push_title: format!("{ai_name} handed {number} to people"),
        push_body: reason.to_string(),
        push_type: "security-case-ai-handed-off",
        require_interaction: facts.is_critical,
        force_immediate: true,
    }
}

/// A sentence of the case's feed, with the text OneUptime places in it escaped
/// (`mdText`): `before` + `value` + `after`, and so on.
pub(super) fn feed_line(parts: &[(&'static str, &str)], end: &'static str) -> String {
    let mut builder = FeedMarkdown::builder();
    for (literal, value) in parts {
        builder = builder.lit(literal).text(value);
    }
    builder.lit(end).build().into_string()
}
