//! What a task's log says of each tool call of the code agent, against Node's
//! (`packages/Runner/Tests/CodeAgents/InHouseCodeAgentTools.test.ts`). The task's page draws its
//! steps from these words, and every member of the project reads them.

use std::sync::Arc;

use ou_runbook::code_fix_log::{CodeFixTaskLog, TaskLogLine};
use ou_runbook::{
    CodeFixTaskType, InHouseCodeAgent, LlmCompletionResponse, LlmToolCall, RunnerSandboxConfig,
    RunnerSandboxDriver, SecretRedactor, WorkingCopy,
};
use serde_json::{json, Value};
use tempfile::TempDir;

use super::code_agent_node_tools_tests::repository;
use super::code_agent_run_tests::{context, ScriptedServer, TestResult};

/// A reply of the model that makes `calls`.
fn calling(calls: &[(&str, Value)]) -> LlmCompletionResponse {
    LlmCompletionResponse {
        limits: None,
        context_window_tokens: None,
        content: String::new(),
        tool_calls: calls
            .iter()
            .enumerate()
            .map(|(index, (name, arguments))| LlmToolCall {
                id: format!("call-{index}"),
                name: (*name).to_string(),
                arguments: arguments.clone(),
            })
            .collect(),
    }
}

/// The log's lines on tool calls, of a run in `folder` whose model answers with `reply` first.
async fn logged(
    folder: &TempDir,
    sandbox: RunnerSandboxConfig,
    redactor: SecretRedactor,
    reply: LlmCompletionResponse,
) -> Result<Vec<TaskLogLine>, Box<dyn std::error::Error>> {
    let redactor = Arc::new(redactor);
    let (log, mut lines) = CodeFixTaskLog::to_channel("Fix Exception", Arc::clone(&redactor));
    let agent = InHouseCodeAgent::new(
        ScriptedServer::replying([reply]),
        RunnerSandboxDriver::new(sandbox),
        redactor,
    )
    .with_task_log(log);
    let copy = WorkingCopy::open(folder.path()).await?;
    agent
        .run(
            &context(CodeFixTaskType::FixException),
            &copy,
            "main",
            false,
        )
        .await?;
    let mut read = Vec::new();
    while let Ok(line) = lines.try_recv() {
        read.extend(line.line().filter(|line| line.tool_name.is_some()).cloned());
    }
    Ok(read)
}

/// What a line says, after its time, its severity and its task.
fn said(line: &TaskLogLine) -> &str {
    line.message
        .split_once("[Fix Exception] ")
        .map_or("", |(_, said)| said)
}

/// Makes the calls of `steps` in one run and compares what the log says of each.
async fn assert_said(steps: &[(&str, Value, &str)]) -> TestResult {
    let calls: Vec<(&str, Value)> = steps
        .iter()
        .map(|(tool, arguments, _)| (*tool, arguments.clone()))
        .collect();
    let lines = logged(
        &repository()?,
        RunnerSandboxConfig::default(),
        SecretRedactor::new(),
        calling(&calls),
    )
    .await?;
    assert_eq!(lines.len(), steps.len(), "{lines:#?}");
    for (line, (tool, arguments, says)) in lines.iter().zip(steps) {
        assert_eq!(said(line), *says, "{tool} {arguments}");
        assert_eq!(line.tool_name.as_deref(), Some(*tool));
    }
    Ok(())
}

#[tokio::test]
async fn a_step_on_a_file_names_the_file_and_what_was_done_with_it() -> TestResult {
    let app = "src/app.ts";
    let all_a = json!([{ "old_text": "a", "new_text": "A", "replace_all": true }]);
    assert_said(&[
        ("read_file", json!({ "path": app }), "read src/app.ts"),
        (
            "read_file",
            json!({ "path": app, "start_line": 2, "end_line": 3 }),
            "read src/app.ts:2-3",
        ),
        (
            "edit_file",
            json!({ "path": app, "old_text": "TAX = 2", "new_text": "TAX = 3" }),
            "edited src/app.ts (1 replacement)",
        ),
        (
            "edit_file",
            json!({ "path": "docs/readme.md", "edits": all_a }),
            "edited docs/readme.md (2 replacements)",
        ),
        (
            "write_file",
            json!({ "path": "docs/new.md", "content": "Fünf\n" }),
            "wrote docs/new.md (5 chars)",
        ),
        (
            "move_file",
            json!({ "from": "docs/new.md", "to": "docs/guide.md" }),
            "moved docs/new.md to docs/guide.md",
        ),
        (
            "delete_file",
            json!({ "path": "docs/guide.md" }),
            "deleted docs/guide.md",
        ),
    ])
    .await
}

#[tokio::test]
async fn a_step_on_a_file_that_failed_names_the_file_and_says_why() -> TestResult {
    let app = "src/app.ts";
    assert_said(&[
        (
            "read_file",
            json!({ "path": "src/gone.ts" }),
            "read_file src/gone.ts failed: no such file",
        ),
        (
            "read_file",
            json!({ "path": "src" }),
            "read_file src failed: a directory",
        ),
        (
            "read_file",
            json!({ "path": app, "start_line": 40 }),
            "read_file src/app.ts failed: past its end",
        ),
        (
            "read_file",
            json!({ "path": "../notes.txt" }),
            "read_file failed: Path escapes the workspace: ../notes.txt",
        ),
        ("read_file", json!({}), "refused read_file: no path given"),
        (
            "edit_file",
            json!({ "path": "src/gone.ts", "old_text": "a", "new_text": "b" }),
            "edit_file src/gone.ts failed: no such file",
        ),
        (
            "edit_file",
            json!({ "path": app, "old_text": "RATE", "new_text": "TAX" }),
            "edit_file src/app.ts failed: the text to replace did not match",
        ),
        (
            "edit_file",
            json!({ "path": app, "old_text": "total", "new_text": "sum" }),
            "edit_file src/app.ts failed: the text to replace is there 2 times",
        ),
        (
            "edit_file",
            json!({ "path": app, "new_text": "sum" }),
            "refused edit_file src/app.ts: an edit without old_text",
        ),
        (
            "write_file",
            json!({ "path": app, "content": "" }),
            "refused write_file src/app.ts: not read in this task",
        ),
        (
            "write_file",
            json!({ "path": "docs/more.md" }),
            "refused write_file docs/more.md: no content argument",
        ),
        (
            "write_file",
            json!({ "path": "docs", "content": "more" }),
            "write_file docs failed: a directory",
        ),
        (
            "move_file",
            json!({ "from": "docs/readme.md", "to": app }),
            "refused move_file docs/readme.md: src/app.ts exists",
        ),
        (
            "move_file",
            json!({ "from": "docs/readme.md" }),
            "refused move_file: from and to are required",
        ),
        (
            "delete_file",
            json!({ "path": "docs/gone.md" }),
            "delete_file docs/gone.md failed: no such file",
        ),
    ])
    .await
}

#[tokio::test]
async fn a_step_that_looks_something_up_says_what_it_looked_for() -> TestResult {
    assert_said(&[
        ("list_directory", json!({ "path": "src" }), "listed src"),
        ("list_directory", json!({}), "listed ."),
        (
            "list_directory",
            json!({ "path": "nowhere" }),
            "list_directory nowhere failed: no such directory",
        ),
        (
            "list_directory",
            json!({ "path": "src/app.ts" }),
            "list_directory src/app.ts failed: a file",
        ),
        (
            "find_files",
            json!({ "pattern": "*.ts" }),
            "searched file names for \"*.ts\"",
        ),
        (
            "find_files",
            json!({ "pattern": " " }),
            "refused find_files: no pattern given",
        ),
        (
            "find_files",
            json!({ "pattern": "*.ts", "path": "nowhere" }),
            "find_files failed: nowhere is not a folder of the repository.",
        ),
        (
            "search_files",
            json!({ "pattern": "export" }),
            "searched files for \"export\"",
        ),
        (
            "search_files",
            json!({ "pattern": "in no file" }),
            "searched files for \"in no file\"",
        ),
        (
            "search_files",
            json!({ "pattern": "(" }),
            "search_files failed: not a regular expression: (",
        ),
        ("git", json!({ "action": "status" }), "ran git status"),
        (
            "git",
            json!({ "action": "log", "revision": "main", "path": "src/app.ts" }),
            "ran git log main -- src/app.ts",
        ),
        (
            "git",
            json!({ "action": "show", "revision": "nowhere" }),
            "ran git show nowhere (failed)",
        ),
        (
            "git",
            json!({ "action": "push" }),
            "refused git: unknown action push",
        ),
        (
            "git",
            json!({ "action": "log", "revision": "--all" }),
            "refused git log: not a revision",
        ),
        (
            "git",
            json!({ "action": "blame" }),
            "refused git blame: no path given",
        ),
    ])
    .await
}

#[tokio::test]
async fn a_step_says_the_command_and_how_it_ended_and_how_far_the_plan_is() -> TestResult {
    let plan = json!([
        { "step": "Read the code", "status": "done" },
        { "step": "Correct the total", "status": "in_progress" },
        { "step": "Test it", "status": "pending" },
    ]);
    // More than a tool's answer shows at once, so all of it is kept for read_tool_output.
    let long = "seq 1 9000";
    assert_said(&[
        (
            "run_command",
            json!({ "command": "true" }),
            "ran true (exit 0)",
        ),
        (
            "run_command",
            json!({ "command": "cd src\nexit 3" }),
            "ran cd src exit 3 (exit 3)",
        ),
        (
            "run_command",
            json!({ "command": "sleep 30", "timeout_seconds": 1 }),
            "ran sleep 30 (timed out)",
        ),
        (
            "run_command",
            json!({ "command": "git push origin main" }),
            "refused run_command: git push origin main",
        ),
        (
            "run_command",
            json!({}),
            "refused run_command: no command given",
        ),
        (
            "run_command",
            json!({ "command": long }),
            "ran seq 1 9000 (exit 0)",
        ),
        (
            "read_tool_output",
            json!({ "output_id": "out-1", "start_line": 2, "end_line": 4 }),
            "read out-1:2-4 (run_command seq 1 9000)",
        ),
        (
            "read_tool_output",
            json!({ "output_id": "out-1", "pattern": "4242" }),
            "searched out-1 for \"4242\" (run_command seq 1 9000)",
        ),
        (
            "read_tool_output",
            json!({ "output_id": "out-9" }),
            "read_tool_output out-9 failed: no such output",
        ),
        (
            "update_plan",
            json!({ "plan": plan }),
            "updated the plan: 1 of 3 steps done; now: Correct the total",
        ),
        (
            "update_plan",
            json!({}),
            "refused update_plan: no plan given",
        ),
        ("deploy", json!({}), "refused unknown tool deploy"),
        (
            "get_broken_metric",
            json!({}),
            "get_broken_metric failed: metrics are down",
        ),
    ])
    .await
}

#[tokio::test]
async fn a_global_runner_that_runs_no_command_says_which_it_refused() -> TestResult {
    let sandbox = RunnerSandboxConfig {
        require_isolated_sandbox: true,
        ..RunnerSandboxConfig::default()
    };
    let reply = calling(&[("run_command", json!({ "command": "npm test" }))]);
    let lines = logged(&repository()?, sandbox, SecretRedactor::new(), reply).await?;
    let said: Vec<&str> = lines.iter().map(said).collect();
    assert_eq!(said, ["refused run_command on a global Runner: npm test"]);
    Ok(())
}

#[tokio::test]
async fn a_call_that_a_limit_of_the_run_stopped_is_no_step() -> TestResult {
    let reply = LlmCompletionResponse {
        limits: Some(
            json!({ "maxToolCalls": 1, "timeLimitInMinutes": 60, "timeLeftMs": 3_000_000 }),
        ),
        ..calling(&[
            ("read_file", json!({ "path": "src/app.ts" })),
            ("read_file", json!({ "path": "docs/readme.md" })),
        ])
    };
    let sandbox = RunnerSandboxConfig::default();
    let lines = logged(&repository()?, sandbox, SecretRedactor::new(), reply).await?;
    let said: Vec<&str> = lines.iter().map(said).collect();
    assert_eq!(said, ["read src/app.ts"]);
    Ok(())
}

/// Only the owners and admins of a project read what a tool was given and what it answered.
#[tokio::test]
async fn no_step_holds_a_files_text_or_what_a_command_printed() -> TestResult {
    let folder = repository()?;
    std::fs::write(folder.path().join("notes.txt"), "swordfish\n")?;
    let here = "cat > made.txt <<'EOF'\nswordfish\nEOF";
    let reply = calling(&[
        ("read_file", json!({ "path": "notes.txt" })),
        ("search_files", json!({ "pattern": "sword.ish" })),
        ("run_command", json!({ "command": "cat notes.txt" })),
        ("run_command", json!({ "command": here })),
        (
            "write_file",
            json!({ "path": "more.txt", "content": "swordfish" }),
        ),
        (
            "edit_file",
            json!({ "path": "more.txt", "old_text": "swordfish", "new_text": "swordfish!" }),
        ),
        (
            "edit_file",
            json!({ "path": "more.txt", "old_text": "swordfish?", "new_text": "" }),
        ),
    ]);
    let sandbox = RunnerSandboxConfig::default();
    let lines = logged(&folder, sandbox, SecretRedactor::new(), reply).await?;
    assert_eq!(lines.len(), 7, "{lines:#?}");
    for line in &lines {
        let for_owners = format!("{:?} {:?}", line.tool_arguments, line.tool_result);
        assert!(for_owners.contains("swordfish"), "{line:#?}");
        assert!(!line.message.contains("swordfish"), "{line:#?}");
    }
    assert_eq!(said(&lines[3]), "ran cat > made.txt <<'EOF' (exit 0)");
    Ok(())
}

/// A long command is cut, and a secret where it is cut goes whole.
#[tokio::test]
async fn a_long_command_is_cut_after_its_secrets_are_taken_out() -> TestResult {
    let secret = "made-up-value-of-a-variable";
    let redactor = SecretRedactor::new();
    redactor.register(secret, "variable");
    // The secret starts at the 192nd of the 200 characters that a step shows.
    let command = format!("echo {} {secret} {}", "x".repeat(185), "y".repeat(100));
    let reply = calling(&[("run_command", json!({ "command": command }))]);
    let sandbox = RunnerSandboxConfig::default();
    let lines = logged(&repository()?, sandbox, redactor, reply).await?;
    let [line] = lines.as_slice() else {
        return Err(format!("one line: {lines:#?}").into());
    };
    assert!(said(line).starts_with("ran echo xxx"), "{line:#?}");
    assert!(said(line).ends_with(" (exit 0)"), "{line:#?}");
    assert!(!said(line).contains("made"), "{line:#?}");
    assert!(!said(line).contains("yyy"), "{line:#?}");
    Ok(())
}
