//! What a task's log says of each tool call. The page of a task in **Code** draws its steps from
//! these words (`step_from_tool_line` in `ou-ai`), and every member of the project reads them:
//! they name a file, a search or a command, never a file's text or what a command printed.

use super::*;
use crate::code_agent_tools::PlanStepStatus;

/// The most characters of a command, a pattern or a question in a step.
const MAX_SAID_CHARS: usize = 200;
/// The most characters of a command that was refused, or that names a saved output.
const MAX_LABEL_CHARS: usize = 120;
/// The most characters of the plan's step in progress.
const MAX_PLAN_STEP_CHARS: usize = 160;
/// The most characters of what is said of a call that failed.
const MAX_FAILURE_CHARS: usize = 500;

/// The text argument `key` of a call, "" where it has none.
fn argument<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

fn one_line<'a>(lines: impl Iterator<Item = &'a str>, most: usize) -> String {
    let line = lines.collect::<Vec<_>>().join(" ");
    line.trim().chars().take(most).collect()
}

/// `text`, which the model wrote, on one line and cut to `most` characters. Its secrets go before
/// anything is cut: half of one would not be known for a secret.
fn said(redactor: &SecretRedactor, text: &str, most: usize) -> String {
    one_line(redactor.redact(text, &[]).lines(), most)
}

/// The same of the command of `args`. A here-document ends it: its lines are a file's text.
fn said_command(redactor: &SecretRedactor, args: &Value, most: usize) -> String {
    let command = redactor.redact(argument(args, "command"), &[]);
    let opens = command.lines().position(|line| line.contains("<<"));
    let shown = opens.map_or(usize::MAX, |at| at + 1);
    one_line(command.lines().take(shown), most)
}

/// The pattern of `args`, as a step quotes it.
pub(super) fn pattern(redactor: &SecretRedactor, args: &Value) -> String {
    format!(
        "\"{}\"",
        said(redactor, argument(args, "pattern"), MAX_SAID_CHARS)
    )
}

/// `path`, as the model gave it, by its name below the repository's root.
pub(super) fn below_root(guard: &CodeAgentWorkspaceGuard, path: &str) -> String {
    match guard.resolve_for_read(path) {
        Ok(target) => target.relative_path.to_string_lossy().into_owned(),
        Err(_) => path.to_string(),
    }
}

/// "ran npm test (exit 1)"; `ended` is what stands in the parentheses.
pub(super) fn ran_command(redactor: &SecretRedactor, args: &Value, ended: &str) -> String {
    let command = said_command(redactor, args, MAX_SAID_CHARS);
    format!("ran {command} ({ended})")
}

/// What is said of a command on a global Runner that cannot keep commands apart.
pub(super) fn refused_on_global_runner(redactor: &SecretRedactor, args: &Value) -> String {
    let command = said_command(redactor, args, MAX_LABEL_CHARS);
    format!("refused run_command on a global Runner: {command}")
}

/// "ran git log main -- src/app.ts".
pub(super) fn ran_git(guard: &CodeAgentWorkspaceGuard, args: &Value) -> String {
    let action = argument(args, "action").to_ascii_lowercase();
    let revision = match argument(args, "revision") {
        "" => String::new(),
        revision => format!(" {revision}"),
    };
    let path = match argument(args, "path") {
        "" => String::new(),
        path => format!(" -- {}", below_root(guard, path)),
    };
    format!("ran git {action}{revision}{path}")
}

/// "updated the plan: 1 of 3 steps done; now: Correct the total".
pub(super) fn updated_plan(redactor: &SecretRedactor, plan: &[PlanStep]) -> String {
    let with = |status: PlanStepStatus| plan.iter().filter(move |step| step.status == status);
    let now = with(PlanStepStatus::InProgress)
        .map(|step| said(redactor, &step.step, MAX_PLAN_STEP_CHARS))
        .map(|step| format!("; now: {step}"))
        .collect::<String>();
    format!(
        "updated the plan: {} of {} steps done{now}",
        with(PlanStepStatus::Done).count(),
        plan.len()
    )
}

/// "asked: Which currency is meant?".
pub(super) fn asked(redactor: &SecretRedactor, question: &str) -> String {
    format!("asked: {}", said(redactor, question, MAX_SAID_CHARS))
}

/// What a call was about, as a saved output is named: "run_command npm test", "git log".
pub(super) fn label(redactor: &SecretRedactor, tool: &str, args: &Value) -> String {
    let about = match tool {
        "run_command" => said_command(redactor, args, MAX_LABEL_CHARS),
        "git" => argument(args, "action").to_string(),
        "find_files" | "search_files" => said(redactor, argument(args, "pattern"), MAX_LABEL_CHARS),
        _ => said(redactor, argument(args, "path"), MAX_LABEL_CHARS),
    };
    format!("{tool} {about}").trim_end().to_string()
}

/// Why a call that lacks what its tool cannot do without is refused.
fn what_is_missing(tool: &str, args: &Value) -> Option<&'static str> {
    let (needed, why) = match tool {
        "read_file" | "edit_file" | "write_file" | "delete_file" => ("path", "no path given"),
        "move_file" if argument(args, "from").is_empty() => ("from", "from and to are required"),
        "move_file" => ("to", "from and to are required"),
        "find_files" | "search_files" => ("pattern", "no pattern given"),
        "git" => ("action", "no action given"),
        "read_tool_output" => ("output_id", "no output_id given"),
        "run_command" => ("command", "no command given"),
        _ => return None,
    };
    argument(args, needed).is_empty().then_some(why)
}

/// What is said of a call of `tool` that ended in `error`.
pub(super) fn failed(
    redactor: &SecretRedactor,
    tool: &str,
    args: &Value,
    error: &CodeAgentError,
) -> String {
    if let CodeAgentError::ToolCall { narration, .. } = error {
        return said(redactor, narration, MAX_FAILURE_CHARS);
    }
    if let Some(missing) = what_is_missing(tool, args) {
        return format!("refused {tool}: {missing}");
    }
    match error {
        CodeAgentError::WorkspaceRefused(_) | CodeAgentError::SandboxRefused(_)
            if tool == "run_command" =>
        {
            let command = said_command(redactor, args, MAX_LABEL_CHARS);
            format!("refused run_command: {command}")
        }
        // The guard says which path or pattern it refused.
        CodeAgentError::WorkspaceRefused(why) => said(
            redactor,
            &format!("{tool} failed: {why}"),
            MAX_FAILURE_CHARS,
        ),
        _ => format!("{} failed", label(redactor, tool, args)),
    }
}

/// What is said of a call of a tool that the model does not have.
pub(super) fn unknown_tool(redactor: &SecretRedactor, name: &str) -> String {
    let name = said(redactor, name, MAX_LABEL_CHARS);
    format!("refused unknown tool {name}")
}

/// What is said of a production telemetry call that the server refused, in its words.
pub(super) fn telemetry_failed(
    redactor: &SecretRedactor,
    tool: &str,
    error: &CodeAgentError,
) -> String {
    said(
        redactor,
        &format!("{tool} failed: {error}"),
        MAX_FAILURE_CHARS,
    )
}
