//! Behavioral coverage for `ou-runbook` pure, workspace-tool, git, pull-request,
//! variable-resolution, and execution-engine helpers:
//! - `code_agent_tools.rs` (`CodeAgentRunLimits`, `parse_plan`, `render_plan`, `shorten_tool_output`,
//!   `read_tool_output`, `list_directory`, `find_files`, `search_files`, `git_command`, `apply_edits`,
//!   `describe_edit`, `read_file_window`, `repository_instructions`, `build_system_prompt`)
//! - `variables.rs` (all 6 problem reasons singular/plural, Debug redaction, ACL resolution, SSH &
//!   Kubernetes `prepare_job_variables`, host key validation)
//! - `code_fix_git.rs`, `code_fix_log.rs`, `code_host_pull_request.rs`, `code_task_outcome.rs`
//! - `engine/mod.rs` & `engine/executor.rs` (wire status roundtrips, approval helpers, timeout clamping)

use async_trait::async_trait;
use chrono::Utc;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_runbook::code_agent_tools::{
    apply_edits, build_system_prompt, command_max_seconds, describe_command_timed_out,
    describe_edit, find_files, git_command, list_directory, parse_plan, read_file_window,
    read_repository_instructions, read_tool_output, render_plan, repository_files,
    repository_instructions, requested_command_timeout_seconds, search_files, shorten_tool_output,
    CodeAgentRunLimits, PlanStep, PlanStepStatus, RepositoryInstructionsFile, RunStopReason,
    SystemPromptOptions,
};
use ou_runbook::code_fix_git::{
    add_paths, checkout_new_branch, clone_repository, commit_changes, git_changed_files,
    parse_code_repositories, parse_repository_token, push_branch, resolve_clean_remote_url,
    ClonedRepository, CodeFixRepositorySpec, CodeFixRepositoryToken, GitCredentialHandle,
    RunnerCodeHost,
};
use ou_runbook::code_fix_log::{
    next_line, CodeFixTaskLog, CodeFixTaskLogger, TaskLogLine, TaskLogSeverity,
};
use ou_runbook::code_fix_task::task_details_section;
use ou_runbook::code_host_pull_request::{
    open_and_record_on_code_host, open_on_code_host, truncate_body, PushedBranch,
    RunnerPullRequestAsk, MAX_PULL_REQUEST_BODY_LENGTH,
};
use ou_runbook::engine::{
    can_step_type_require_approval, clamp_claim_timeout_ms, get_approval_after_last_step_id,
    get_runbook_step_wait, has_approval_after_step, is_approval_needed_before_running,
    is_step_a_stop_for_a_person, move_approvals_before_their_steps, resolve_step_timeout_ms,
    step_requires_approval_before_running, truncate_step_output, ManualStepAction, Runbook,
    RunbookExecutionEngine, RunbookExecutionStatus, RunbookStep, RunbookStepExecutionState,
    RunbookStepExecutionStatus, RunbookStepWait, RunbookTriggerType, StartRunbookRequest,
};
use ou_runbook::git_host_guard::GitHostGuard;
use ou_runbook::governance::{
    RunbookStepType, RunnerJob, RunnerJobOrigin, RunnerJobStatus, SecretRedactor,
};
use ou_runbook::pg_store::database_endpoint_of_identity;
use ou_runbook::variables::{
    describe_runbook_variable_problems, find_runbook_variable_references, get_pinned_ssh_host_keys,
    get_ssh_host_key_problem, is_ssh_private_key, is_valid_runbook_variable_name,
    job_uses_runbook_variables, parse_single_runbook_variable_reference, prepare_job_variables,
    resolve_runbook_variables, PreparedJobVariables, RunbookVariableAccess, RunbookVariableProblem,
    RunbookVariableProblemReason, RunbookVariableRecord, RunbookVariableReference,
    RunbookVariableScope,
};
use ou_runbook::{
    CodeAgentWorkspaceGuard, CodeFixBackendClient, FixVerificationStatus, VerificationOutcome,
    WorkingCopy,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn run_git_cmd(cwd: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let out = Command::new("git").current_dir(cwd).args(args).output()?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ============================================================================
// 1. `code_agent_tools.rs` comprehensive behavioral tests
// ============================================================================

#[tokio::test]
async fn code_agent_tools_cover_limits_plans_outputs_search_git_edits_and_read_windows(
) -> TestResult {
    // 1. CodeAgentRunLimits: parsing, cap stops, wind-down, skipped-tool, stop-note for all 5 reasons
    assert!(CodeAgentRunLimits::from_value(&json!("not-obj")).is_none());
    let limits = CodeAgentRunLimits::from_value(&json!({
        "maxModelCalls": 5,
        "maxToolCalls": 10,
        "maxTokens": 1000,
        "timeLimitInMinutes": 15,
        "timeLimitSource": "Project",
        "commandTimeLimitInMinutes": 3,
        "timeLeftMs": 60_000,
        "modelCallsUsed": 4,
        "tokensUsed": 200,
        "lastCallTokens": 100
    }))
    .ok_or("expected limits")?;
    assert_eq!(limits.time_limit_minutes(), 15);
    assert_eq!(
        limits.cap_stop(0).map(|s| (s.reason, s.may_answer)),
        Some((RunStopReason::ModelCalls, true))
    );

    let hard_model = CodeAgentRunLimits {
        max_model_calls: Some(5),
        model_calls_used: 5,
        ..CodeAgentRunLimits::default()
    };
    assert_eq!(
        hard_model.cap_stop(0).map(|s| (s.reason, s.may_answer)),
        Some((RunStopReason::ModelCalls, false))
    );

    let near_tokens = CodeAgentRunLimits {
        max_tokens: Some(500),
        tokens_used: 450,
        last_call_tokens: 100,
        ..CodeAgentRunLimits::default()
    };
    assert_eq!(
        near_tokens.cap_stop(0).map(|s| (s.reason, s.may_answer)),
        Some((RunStopReason::Tokens, true))
    );

    let hard_tokens = CodeAgentRunLimits {
        max_tokens: Some(500),
        tokens_used: 500,
        ..CodeAgentRunLimits::default()
    };
    assert_eq!(
        hard_tokens.cap_stop(0).map(|s| (s.reason, s.may_answer)),
        Some((RunStopReason::Tokens, false))
    );

    let tool_cap = CodeAgentRunLimits {
        max_tool_calls: Some(3),
        ..CodeAgentRunLimits::default()
    };
    assert_eq!(
        tool_cap.cap_stop(3).map(|s| (s.reason, s.may_answer)),
        Some((RunStopReason::ToolCalls, true))
    );
    assert!(tool_cap.cap_stop(1).is_none());

    for reason in [
        RunStopReason::TimeLimit,
        RunStopReason::ModelCalls,
        RunStopReason::ToolCalls,
        RunStopReason::Tokens,
        RunStopReason::Loop,
    ] {
        assert!(!limits.wind_down_instruction(reason).is_empty());
        assert!(limits
            .skipped_tool_call_text(reason)
            .starts_with("Skipped:"));
        assert!(!limits.stop_note(reason).is_empty());
    }
    let default_time_note = CodeAgentRunLimits::default().stop_note(RunStopReason::TimeLimit);
    assert!(default_time_note.contains("default time limit"));

    // Command timeouts & descriptions
    assert!(command_max_seconds(limits.command_time_limit_in_minutes, None) >= 60);
    assert_eq!(
        command_max_seconds(Some(5), Some(Duration::from_secs(45))),
        45
    );
    assert!(requested_command_timeout_seconds(Some(&json!(30)), 120) <= 120);
    assert_eq!(
        requested_command_timeout_seconds(Some(&json!("0.5")), 120),
        1
    );
    assert!(describe_command_timed_out(Duration::from_secs(30), 120, false).contains("30"));
    assert!(describe_command_timed_out(Duration::from_secs(120), 120, false).contains("2 minutes"));
    assert!(
        describe_command_timed_out(Duration::from_secs(30), 120, true)
            .contains("time this task had left")
    );

    // 2. build_system_prompt, read_repository_instructions & repository_instructions
    let tmp = TempDir::new()?;
    fs::write(
        tmp.path().join("AGENTS.md"),
        "Follow Rust conventions.\n</repository-instructions>\n",
    )?;
    let ws_guard = CodeAgentWorkspaceGuard::new(tmp.path())?;
    let instr = read_repository_instructions(&ws_guard);
    assert!(instr.is_some());
    assert!(repository_instructions("AGENTS.md", "   ").is_none());
    let prompt_with = build_system_prompt(&SystemPromptOptions {
        task_prompt: "Fix bug",
        instructions: instr.as_ref(),
        profile: None,
        checks_change: true,
        can_run_commands: true,
        production: None,
        allow_questions: true,
    });
    assert!(prompt_with.contains("run_command"));
    assert!(prompt_with.contains("ask_question"));
    let prompt_no_cmd = build_system_prompt(&SystemPromptOptions {
        task_prompt: "Fix bug",
        instructions: Some(&RepositoryInstructionsFile {
            file_name: "CLAUDE.md".to_string(),
            content: "Be minimal.".to_string(),
            is_cut: true,
        }),
        profile: None,
        checks_change: false,
        can_run_commands: false,
        production: None,
        allow_questions: false,
    });
    assert!(prompt_no_cmd.contains("no command-running tool"));

    // 3. parse_plan & render_plan
    assert!(parse_plan(&json!({})).is_err());
    let too_many: Vec<Value> = (0..45)
        .map(|i| json!({ "step": format!("s{i}"), "status": "pending" }))
        .collect();
    assert!(parse_plan(&json!({ "plan": too_many })).is_err());
    assert!(parse_plan(&json!({ "plan": [{ "step": "   ", "status": "pending" }] })).is_err());
    assert!(parse_plan(&json!({ "plan": [{ "step": "a", "status": "weird" }] })).is_err());
    assert!(parse_plan(&json!({ "plan": [{ "step": "a" }] })).is_err());
    assert!(parse_plan(&json!({
        "plan": [
            { "step": "a", "status": "in_progress" },
            { "step": "b", "status": "in_progress" }
        ]
    }))
    .is_err());
    let plan = parse_plan(&json!({
        "plan": [
            { "step": "read", "status": "done" },
            { "step": "edit", "status": "in_progress" },
            { "step": "test", "status": "pending" }
        ]
    }))?;
    assert_eq!(plan.len(), 3);
    assert_eq!(
        render_plan(&[
            PlanStep {
                step: "read".to_string(),
                status: PlanStepStatus::Done,
            },
            PlanStep {
                step: "edit".to_string(),
                status: PlanStepStatus::InProgress,
            },
            PlanStep {
                step: "test".to_string(),
                status: PlanStepStatus::Pending,
            },
        ]),
        "[x] read\n[>] edit\n[ ] test"
    );

    // 4. shorten_tool_output & read_tool_output
    assert!(shorten_tool_output("o1", "short").is_none());
    let long_output = (0..1_000)
        .map(|i| format!("line-{i}: {}", "x".repeat(40)))
        .collect::<Vec<_>>()
        .join("\n");
    let shortened = shorten_tool_output("out-1", &long_output).ok_or("expected shortened")?;
    assert!(shortened.contains("read_tool_output"));
    let mut outputs = HashMap::new();
    outputs.insert("out-1".to_string(), long_output);
    assert!(read_tool_output(&outputs, &json!({ "output_id": "missing" })).is_err());
    assert!(read_tool_output(
        &outputs,
        &json!({ "output_id": "out-1", "pattern": "nomatch_xyz" })
    )?
    .text
    .contains("No line"));
    assert!(read_tool_output(
        &outputs,
        &json!({ "output_id": "out-1", "pattern": "line-" })
    )?
    .text
    .contains("more lines hold it"));
    assert!(read_tool_output(
        &outputs,
        &json!({ "output_id": "out-1", "start_line": 99999 })
    )
    .is_err());
    let page = read_tool_output(
        &outputs,
        &json!({ "output_id": "out-1", "start_line": "1", "end_line": "5" }),
    )?;
    assert!(page.text.contains("Read on with start_line 6"));
    assert_eq!(page.lines, Some((1, 5)));

    // 5. Workspace tools: list_directory, find_files, search_files
    let repo = TempDir::new()?;
    let empty_sub = repo.path().join("empty_dir");
    fs::create_dir_all(&empty_sub)?;
    fs::create_dir_all(repo.path().join("src/nested"))?;
    fs::write(
        repo.path().join("src/main.rs"),
        "fn main() {\n    let x = 1;\n    let y = 2;\n    println!(\"{} {}\", x, y);\n}\n",
    )?;
    fs::write(
        repo.path().join("src/nested/util.ts"),
        "export const needle = 'HELLO';\n",
    )?;
    fs::write(repo.path().join("src/binary.bin"), b"\x00\x01\x02hello")?;
    let guard = CodeAgentWorkspaceGuard::new(repo.path())?;
    let copy = WorkingCopy::open(repo.path()).await?;
    let files = repository_files(&copy, &SecretRedactor::new()).await?;

    let redactor = SecretRedactor::new();
    assert_eq!(
        list_directory(&copy, &guard, &redactor, &json!({ "path": "empty_dir" })).await?,
        "(empty directory)"
    );
    let of_a_file = json!({ "path": "src/main.rs" });
    assert!(list_directory(&copy, &guard, &redactor, &of_a_file)
        .await
        .is_err());
    let whole = json!({ "path": ".", "depth": 3 });
    let listed = list_directory(&copy, &guard, &redactor, &whole).await?;
    assert!(listed.contains("main.rs") && listed.contains("util.ts"));

    assert!(find_files(&guard, &files, &json!({ "pattern": "   " })).is_err());
    assert!(find_files(&guard, &files, &json!({ "pattern": "*.go" }))?.contains("No file matches"));
    let globbed = find_files(&guard, &files, &json!({ "pattern": "**/*.[rt]{s,x}" }))?;
    assert!(globbed.contains("src/main.rs"));
    let neg_class = find_files(&guard, &files, &json!({ "pattern": "*[!z].ts" }))?;
    assert!(neg_class.contains("util.ts"));
    let unclosed_bracket = find_files(&guard, &files, &json!({ "pattern": "src/[unclosed" }))?;
    assert!(unclosed_bracket.contains("No file matches"));

    assert!(search_files(&guard, &files, &json!({ "pattern": "" })).is_err());
    assert!(search_files(&guard, &files, &json!({ "pattern": "[bad-regex" })).is_err());
    let lit = search_files(
        &guard,
        &files,
        &json!({ "pattern": "HELLO", "literal": true, "case_insensitive": true }),
    )?;
    assert!(lit.contains("util.ts"));
    let ctx_search = search_files(
        &guard,
        &files,
        &json!({
            "pattern": "let ",
            "path": "src/main.rs",
            "context_lines": 1,
            "glob": "*.rs"
        }),
    )?;
    assert!(ctx_search.contains("src/main.rs:2:"));
    let files_only = search_files(
        &guard,
        &files,
        &json!({ "pattern": "fn main", "path": "src", "files_only": "true" }),
    )?;
    assert_eq!(files_only, "src/main.rs");
    let with_groups = search_files(
        &guard,
        &files,
        &json!({ "pattern": "let (x|y) = ([0-9]+);" }),
    )?;
    assert_eq!(
        with_groups,
        "src/main.rs:2:    let x = 1;\nsrc/main.rs:3:    let y = 2;"
    );
    assert_eq!(
        search_files(&guard, &files, &json!({ "pattern": "zzzz_not_found" }))?,
        "No matches."
    );

    // 6. git_command validation & all 5 read-only actions
    assert!(git_command(&guard, &json!({ "action": "commit" })).is_err());
    assert!(git_command(
        &guard,
        &json!({ "action": "status", "path": "../etc/passwd" })
    )
    .is_err());
    assert!(git_command(
        &guard,
        &json!({ "action": "status", "path": ".git/config" })
    )
    .is_err());
    assert!(git_command(&guard, &json!({ "action": "log", "revision": "--exec=sh" })).is_err());
    assert!(git_command(&guard, &json!({ "action": "blame" })).is_err());
    let (diff_cmd, untracked) = git_command(
        &guard,
        &json!({ "action": "diff", "stat": true, "path": "src/main.rs" }),
    )?;
    assert!(diff_cmd.contains(&"--stat".to_string()));
    assert!(untracked.is_some());
    let (log_cmd, _) = git_command(
        &guard,
        &json!({ "action": "log", "max_count": 5, "stat": true, "patch": true, "revision": "HEAD" }),
    )?;
    assert!(log_cmd.contains(&"--patch".to_string()));
    let (show_cmd, _) = git_command(
        &guard,
        &json!({ "action": "show", "stat": true, "revision": "HEAD:src/main.rs", "path": "src/main.rs" }),
    )?;
    assert!(!show_cmd.contains(&"--".to_string()));
    for blame_args in [
        json!({ "action": "blame", "path": "src/main.rs", "start_line": 1, "end_line": 3, "revision": "HEAD" }),
        json!({ "action": "blame", "path": "src/main.rs", "start_line": 2 }),
        json!({ "action": "blame", "path": "src/main.rs", "end_line": 4 }),
    ] {
        let (cmd, _) = git_command(&guard, &blame_args)?;
        assert!(cmd.iter().any(|c| c.starts_with("-L")));
    }

    // 7. apply_edits, describe_edit, read_file_window
    let many_edits: Vec<Value> = (0..60)
        .map(|_| json!({ "old_text": "a", "new_text": "b" }))
        .collect();
    assert!(apply_edits("a.rs", "a", &json!({ "edits": many_edits })).is_err());
    assert!(apply_edits("a.rs", "a", &json!({ "old_text": "", "new_text": "b" })).is_err());
    assert!(apply_edits(
        "a.rs",
        "a",
        &json!({ "old_text": "missing", "new_text": "b" })
    )
    .is_err());
    assert!(apply_edits("a.rs", "x x", &json!({ "old_text": "x", "new_text": "y" })).is_err());
    assert_eq!(
        apply_edits(
            "a.rs",
            "x x",
            &json!({ "old_text": "x", "new_text": "y", "replace_all": true })
        )?
        .text,
        "y y"
    );
    assert!(describe_edit("a.rs", "a\nb\nc", "a\nc").contains("the text was removed"));
    let big_after = (0..80)
        .map(|i| format!("new line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(describe_edit("a.rs", "old", &big_after).contains("more changed lines"));
    assert_eq!(
        read_file_window("e.rs", "", &json!({}))?.text,
        "(e.rs is empty.)"
    );
    assert!(read_file_window("e.rs", "a\nb", &json!({ "start_line": 10 })).is_err());
    let single = read_file_window(
        "long.rs",
        &"z".repeat(3_000),
        &json!({ "start_line": 1, "end_line": 1 }),
    )?;
    assert_eq!(single.text.len(), 2 + 3_000);
    let multi_long = (0..100)
        .map(|i| format!("{i}: {}", "w".repeat(1_500)))
        .collect::<Vec<_>>()
        .join("\n");
    let win = read_file_window(
        "long.rs",
        &multi_long,
        &json!({ "start_line": 2, "end_line": 100 }),
    )?;
    assert!(win.text.contains("[Showed lines 2 to"));

    Ok(())
}

// ============================================================================
// 2. `variables.rs` comprehensive behavioral tests
// ============================================================================

#[test]
fn variables_cover_all_problem_reasons_debug_redaction_resolution_ssh_and_kubeconfig() -> TestResult
{
    let project_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let other_runner = Uuid::new_v4();

    assert!(is_valid_runbook_variable_name("API_KEY-1"));
    assert!(!is_valid_runbook_variable_name(""));
    assert!(!is_valid_runbook_variable_name("bad name"));

    let g_ref = RunbookVariableReference {
        scope: RunbookVariableScope::Global,
        name: "G1".to_string(),
    };
    let l_ref = RunbookVariableReference {
        scope: RunbookVariableScope::Local,
        name: "L1".to_string(),
    };
    assert_eq!(g_ref.format_placeholder(), "{{global.variables.G1}}");
    assert_eq!(l_ref.format_placeholder(), "{{local.variables.L1}}");

    // Singular + plural + >5 overflow + >80-char name truncation across ALL 6 reasons
    let long_name_ref = RunbookVariableReference {
        scope: RunbookVariableScope::Global,
        name: "A".repeat(95),
    };
    let mut problems = Vec::new();
    for reason in [
        RunbookVariableProblemReason::Missing,
        RunbookVariableProblemReason::NoRunbook,
        RunbookVariableProblemReason::NotSecret,
        RunbookVariableProblemReason::NoValue,
        RunbookVariableProblemReason::NotForThisRunner,
        RunbookVariableProblemReason::NotForGlobalRunners,
    ] {
        let single_desc = describe_runbook_variable_problems(&[RunbookVariableProblem {
            reference: l_ref.clone(),
            reason,
        }]);
        assert!(!single_desc.is_empty());
        for i in 0..6 {
            problems.push(RunbookVariableProblem {
                reference: RunbookVariableReference {
                    scope: if i % 2 == 0 {
                        RunbookVariableScope::Global
                    } else {
                        RunbookVariableScope::Local
                    },
                    name: format!("V_{i}"),
                },
                reason,
            });
        }
    }
    problems.push(RunbookVariableProblem {
        reference: long_name_ref,
        reason: RunbookVariableProblemReason::Missing,
    });
    let all_desc = describe_runbook_variable_problems(&problems);
    assert!(all_desc.contains("and 1 more") || all_desc.contains("and 2 more"));
    assert!(all_desc.contains('…'));

    // Records + Debug redaction
    let records = vec![
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "SSH_KEY".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(
                "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----"
                    .to_string(),
            ),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "SSH_PASS".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some("super-passphrase-secret".to_string()),
            is_available_to_global_runners: true,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "EMPTY_SEC".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(String::new()),
            is_available_to_global_runners: true,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: Some(runbook_id),
            name: "PLAIN_HOST".to_string(),
            is_secret: false,
            value: Some("prod.internal".to_string()),
            secret_value: None,
            is_available_to_global_runners: true,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(), // different project -> ignored
            runbook_id: None,
            name: "OTHER_PROJ".to_string(),
            is_secret: false,
            value: Some("nope".to_string()),
            secret_value: None,
            is_available_to_global_runners: true,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
        RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: Some(Uuid::new_v4()), // different runbook -> ignored
            name: "OTHER_RB".to_string(),
            is_secret: false,
            value: Some("nope".to_string()),
            secret_value: None,
            is_available_to_global_runners: true,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        },
    ];
    let rec_dbg = format!("{:?}", records[1]);
    assert!(!rec_dbg.contains("super-passphrase-secret"));

    // Resolution across Server, GlobalRunner, ProjectRunner (allowed & refused), NoRunbook, NoValue
    let refs = find_runbook_variable_references(
        "{{global.variables.SSH_KEY}} {{global.variables.EMPTY_SEC}} {{local.variables.PLAIN_HOST}} {{runbookSecrets.SSH_PASS}}",
    );
    assert_eq!(refs.len(), 4);
    let res_server = resolve_runbook_variables(
        project_id,
        None,
        &refs,
        RunbookVariableAccess::Server,
        &records,
    );
    assert!(format!("{res_server:?}").contains("RunbookVariableResolution"));
    assert!(res_server
        .problems
        .iter()
        .any(|p| p.reason == RunbookVariableProblemReason::NoRunbook));
    assert!(res_server
        .problems
        .iter()
        .any(|p| p.reason == RunbookVariableProblemReason::NoValue));

    let res_global = resolve_runbook_variables(
        project_id,
        Some(runbook_id),
        &refs,
        RunbookVariableAccess::GlobalRunner,
        &records,
    );
    assert!(res_global
        .problems
        .iter()
        .any(|p| p.reason == RunbookVariableProblemReason::NotForGlobalRunners));

    let res_other = resolve_runbook_variables(
        project_id,
        Some(runbook_id),
        &refs,
        RunbookVariableAccess::ProjectRunner {
            runner_id: other_runner,
        },
        &records,
    );
    assert!(res_other
        .problems
        .iter()
        .any(|p| p.reason == RunbookVariableProblemReason::NotForThisRunner));

    // prepare_job_variables: SSH (privateKey + passphrase + hostKeys, password, missing host/user, non-single ref, NotSecret, bad hostKey), Kubernetes, Bash
    let mk_job = |step_type: RunbookStepType, script: &str, payload: Value| RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: Some(Uuid::new_v4()),
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type,
        status: RunnerJobStatus::Claimed,
        script: script.to_string(),
        payload,
        secret_variable_names: Vec::new(),
        inputs: Value::Null,
        trigger: None,
        timeout_in_ms: 10_000,
        created_at: Utc::now(),
        claimed_at: Some(Utc::now()),
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };

    assert!(is_ssh_private_key("-----BEGIN OPENSSH PRIVATE KEY-----"));
    assert!(!is_ssh_private_key("plain-password"));
    assert!(parse_single_runbook_variable_reference("{{global.variables.SSH_KEY}}").is_some());
    assert!(
        parse_single_runbook_variable_reference("prefix {{global.variables.SSH_KEY}}").is_none()
    );

    // SSH with privateKey + passphrase + pinned host key
    let ssh_ok = prepare_job_variables(
        &mk_job(
            RunbookStepType::Ssh,
            "",
            json!({
                "host": "{{local.variables.PLAIN_HOST}}",
                "username": "ops",
                "port": 2222,
                "script": "uptime",
                "signIn": "{{global.variables.SSH_KEY}}",
                "passphrase": "{{global.variables.SSH_PASS}}",
                "hostKey": "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU"
            }),
        ),
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    );
    assert!(format!("{ssh_ok:?}").contains("PreparedJobVariables::Ready"));
    assert!(matches!(
        ssh_ok,
        PreparedJobVariables::Ready {
            credential: Some(_),
            ..
        }
    ));

    // SSH with password + empty host/user + non-secret signIn + inline non-ref signIn + invalid hostKey
    let ssh_pw = prepare_job_variables(
        &mk_job(
            RunbookStepType::Ssh,
            "",
            json!({
                "host": "10.0.0.1",
                "username": "root",
                "script": "id",
                "signIn": "{{global.variables.SSH_PASS}}"
            }),
        ),
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    );
    assert!(matches!(ssh_pw, PreparedJobVariables::Ready { .. }));

    for bad_payload in [
        json!({ "host": "h", "username": "u", "signIn": "raw-not-var" }),
        json!({ "host": "h", "username": "u", "signIn": "{{local.variables.PLAIN_HOST}}" }),
        json!({ "host": "", "username": "u", "signIn": "{{global.variables.SSH_PASS}}" }),
        json!({ "host": "h", "username": "u", "signIn": "" }),
        json!({ "host": "h", "username": "u", "signIn": "{{global.variables.SSH_PASS}}", "hostKey": "not-a-valid-host-key" }),
    ] {
        let refused = prepare_job_variables(
            &mk_job(RunbookStepType::Ssh, "", bad_payload),
            project_id,
            Some(runbook_id),
            RunbookVariableAccess::ProjectRunner { runner_id },
            &records,
        );
        assert!(format!("{refused:?}").contains("PreparedJobVariables::Refused"));
        assert!(matches!(refused, PreparedJobVariables::Refused { .. }));
    }

    // Kubernetes with & without kubeconfig, and Bash substitution
    let k8s_ok = prepare_job_variables(
        &mk_job(
            RunbookStepType::Kubernetes,
            "",
            json!({
                "kubeconfig": "{{global.variables.SSH_PASS}}",
                "script": "kubectl get pods -n {{local.variables.PLAIN_HOST}}"
            }),
        ),
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    );
    assert!(matches!(
        k8s_ok,
        PreparedJobVariables::Ready {
            credential: Some(_),
            ..
        }
    ));
    let k8s_none = prepare_job_variables(
        &mk_job(
            RunbookStepType::Kubernetes,
            "",
            json!({ "script": "kubectl version" }),
        ),
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    );
    assert!(matches!(
        k8s_none,
        PreparedJobVariables::Ready {
            credential: None,
            ..
        }
    ));
    let bash_job = mk_job(
        RunbookStepType::Bash,
        "echo {{local.variables.PLAIN_HOST}}",
        json!({}),
    );
    assert!(job_uses_runbook_variables(
        bash_job.step_type,
        &json!({ "script": bash_job.script })
    ));
    let bash_ok = prepare_job_variables(
        &bash_job,
        project_id,
        Some(runbook_id),
        RunbookVariableAccess::ProjectRunner { runner_id },
        &records,
    );
    assert!(matches!(bash_ok, PreparedJobVariables::Ready { .. }));

    // SSH host key edge cases (>16 keys, >50k length, valid public key line)
    assert!(get_ssh_host_key_problem(&"a".repeat(55_000)).is_some());
    let too_many_keys = (0..18)
        .map(|_| "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU")
        .collect::<Vec<_>>()
        .join("\n");
    assert!(get_ssh_host_key_problem(&too_many_keys).is_some());
    assert_eq!(
        get_pinned_ssh_host_keys("SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU").len(),
        1
    );

    Ok(())
}

// ============================================================================
// 3. `code_fix_git.rs`, `code_fix_log.rs`, `code_host_pull_request.rs`
// ============================================================================

#[derive(Debug)]
struct ScriptedCodeHostTransport {
    responses: Mutex<VecDeque<Result<CodeHostHttpResponse, CodeHostHttpError>>>,
}

#[async_trait]
impl CodeHostTransport for ScriptedCodeHostTransport {
    async fn send(
        &self,
        _request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        self.responses.lock().pop_front().unwrap_or_else(|| {
            Ok(CodeHostHttpResponse::new(
                201,
                json!({ "id": 10, "iid": 4, "number": 4, "web_url": "", "html_url": "" })
                    .to_string(),
                BTreeMap::new(),
            ))
        })
    }
}

#[tokio::test]
async fn code_fix_git_log_and_pull_request_opener_cover_errors_debug_and_codeowners() -> TestResult
{
    let tmp = TempDir::new()?;
    let redactor = SecretRedactor::new();

    // 1. RunnerCodeHost, CodeFixRepositoryToken Debug redaction, parse_code_repositories/token, resolve_clean_remote_url
    let host = RunnerCodeHost::read(Some(&json!({
        "type": "GitLab",
        "hostUrl": "https://gitlab.example.com/",
        "apiUrl": "https://gitlab.example.com/api/v4",
        "webUrl": "https://gitlab.example.com/acme/app",
        "username": "oauth2",
        "projectId": 999,
        "hasPullRequests": true,
        "isPrivateNetworkAllowed": true
    })))
    .ok_or("expected code host")?;
    assert_eq!(host.host_url, "https://gitlab.example.com");
    assert_eq!(host.project_id.as_deref(), Some("999"));

    let tok = CodeFixRepositoryToken {
        token: "glpat-super-secret-123".to_string(),
        repository_url: Some("https://gitlab.example.com/acme/app.git".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("app".to_string()),
        username: "oauth2".to_string(),
        server_opens_pull_request: false,
        code_host: Some(host.clone()),
    };
    assert!(!format!("{tok:?}").contains("glpat-super-secret-123"));
    assert_eq!(tok.pull_request_term(), "merge request");

    let cred = GitCredentialHandle::create(
        tmp.path(),
        &tok.token,
        &tok.username,
        "https://gitlab.example.com/acme/app.git",
        &redactor,
    )?;
    assert!(!format!("{cred:?}").contains("glpat-super-secret-123"));
    drop(cred);

    let repos = parse_code_repositories(&json!({
        "repositories": [{ "id": "r1", "organizationName": "acme", "repositoryName": "app" }]
    }));
    assert_eq!(repos.len(), 1);
    assert!(parse_repository_token(&json!({ "token": "" })).is_none());
    let clean_url = resolve_clean_remote_url(&repos[0], &tok)?;
    assert_eq!(clean_url, "https://gitlab.example.com/acme/app.git");

    // 2. Local git repo: invalid branch names, add_paths (deleted tracked, missing untracked, empty), empty commit message
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    run_git_cmd(&work, &["init"])?;
    run_git_cmd(&work, &["checkout", "-b", "main"])?;
    fs::write(work.join("keep.txt"), "hello\n")?;
    fs::write(work.join("del.txt"), "bye\n")?;
    run_git_cmd(&work, &["add", "-A"])?;
    run_git_cmd(
        &work,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@t.com",
            "commit",
            "-m",
            "init",
        ],
    )?;

    let copy = WorkingCopy::open(&work).await?;
    assert!(checkout_new_branch(&copy, "", &redactor).await.is_err());
    assert!(checkout_new_branch(&copy, "-bad", &redactor).await.is_err());
    checkout_new_branch(&copy, "fix/test-branch", &redactor).await?;

    fs::remove_file(work.join("del.txt"))?;
    let changed = git_changed_files(&copy, &redactor).await?;
    assert!(changed.iter().any(|p| p == "del.txt"));

    assert_eq!(
        add_paths(&copy, &["never-existed.txt".to_string()], &redactor).await?,
        0
    );
    assert_eq!(
        add_paths(
            &copy,
            &["del.txt".to_string(), "never-existed.txt".to_string()],
            &redactor
        )
        .await?,
        1
    );
    commit_changes(&copy, "   ", &redactor).await?;
    let dummy_cloned = ClonedRepository {
        copy,
        base_branch: "main".to_string(),
        remote_url: "https://gitlab.example.com/acme/app.git".to_string(),
        fallback: None,
    };
    assert!(push_branch(
        &repos[0],
        &tok,
        &dummy_cloned,
        "-bad-push",
        tmp.path(),
        &GitHostGuard::new(false),
        &redactor
    )
    .await
    .is_err());

    // 3. CodeFixTaskLog & CodeFixTaskLogger
    let redactor_arc = Arc::new(SecretRedactor::new());
    let (log, mut rx) = CodeFixTaskLog::to_channel("test-ctx", Arc::clone(&redactor_arc));
    log.info("started");
    log.warning("warned");
    log.error("failed");
    log.debug("debugged");
    log.tool_call("read_file", "reading", &json!({ "path": "a.rs" }), "ok");
    let first = next_line(&mut rx).await.ok_or("expected first line")?;
    assert_eq!(first.severity, TaskLogSeverity::Information);
    assert!(first.message.contains("[test-ctx] started"));
    let second = next_line(&mut rx).await.ok_or("expected second line")?;
    assert_eq!(second.severity, TaskLogSeverity::Warning);
    let third = next_line(&mut rx).await.ok_or("expected third line")?;
    assert_eq!(third.severity, TaskLogSeverity::Error);
    let fourth = next_line(&mut rx).await.ok_or("expected fourth line")?;
    assert_eq!(fourth.severity, TaskLogSeverity::Debug);
    let fifth = next_line(&mut rx).await.ok_or("expected fifth line")?;
    assert_eq!(fifth.tool_name.as_deref(), Some("read_file"));
    assert_eq!(
        TaskLogLine {
            severity: TaskLogSeverity::Information,
            message: "ok".to_string(),
            tool_name: None,
            tool_arguments: None,
            tool_result: None,
        }
        .severity,
        TaskLogSeverity::Information
    );

    // 4. code_host_pull_request: truncate_body, open_on_code_host (no host, plain Git, GitLab conflict & web_url fallback, Forgejo), open_and_record_on_code_host (with CODEOWNERS + failing record_pull_request)
    let long_body = "x".repeat(MAX_PULL_REQUEST_BODY_LENGTH + 500);
    let trunc = truncate_body(&long_body);
    assert!(trunc.contains("truncated because it exceeded"));

    let transport = Arc::new(ScriptedCodeHostTransport {
        responses: Mutex::new(VecDeque::new()),
    });
    let no_host_tok = CodeFixRepositoryToken {
        code_host: None,
        ..tok.clone()
    };
    assert!(open_on_code_host(
        &no_host_tok,
        Arc::clone(&transport) as Arc<dyn CodeHostTransport>,
        "fix/1",
        "main",
        "t",
        "b"
    )
    .await
    .is_err());

    let plain_git_tok = CodeFixRepositoryToken {
        code_host: Some(RunnerCodeHost {
            kind: CodeRepositoryType::Git,
            has_pull_requests: false,
            api_url: None,
            ..host.clone()
        }),
        ..tok.clone()
    };
    assert!(open_on_code_host(
        &plain_git_tok,
        Arc::clone(&transport) as Arc<dyn CodeHostTransport>,
        "fix/1",
        "main",
        "t",
        "b"
    )
    .await
    .is_err());
    assert!(!PushedBranch::create(&plain_git_tok, "fix/1", "main")
        .describe()
        .is_empty());

    // GitLab 409 Conflict -> clear message
    transport.responses.lock().push_back(Err(CodeHostHttpError {
        kind: CodeHostHttpErrorKind::Conflict,
        status: Some(409),
        message: "already exists".to_string(),
    }));
    let conflict = open_on_code_host(
        &tok,
        Arc::clone(&transport) as Arc<dyn CodeHostTransport>,
        "fix/1",
        "main",
        "t",
        "b",
    )
    .await;
    assert!(conflict
        .err()
        .is_some_and(|e| e.contains("one is already open")));

    // GitLab empty web_url falls back to code_host.web_url
    transport
        .responses
        .lock()
        .push_back(Ok(CodeHostHttpResponse::new(
            201,
            json!({ "id": 10, "iid": 4, "web_url": "" }).to_string(),
            BTreeMap::new(),
        )));
    let gl_opened = open_on_code_host(
        &tok,
        Arc::clone(&transport) as Arc<dyn CodeHostTransport>,
        "fix/1",
        "main",
        "t",
        "b",
    )
    .await?;
    assert!(gl_opened.html_url.ends_with("-/merge_requests/4"));

    // Forgejo open_and_record_on_code_host with CODEOWNERS + failing OneUptime record_pull_request
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let failing_srv = format!("http://{}", listener.local_addr()?);
    let app = axum::Router::new().fallback(|| async {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({ "message": "db down" })),
        )
    });
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = CodeFixBackendClient::new(&failing_srv, Uuid::new_v4().to_string(), "k")?;
    // Also exercise CodeFixTaskLogger::start + finish against the failing backend
    let logger = CodeFixTaskLogger::start(client.clone(), "t1", "ctx", Arc::clone(&redactor_arc));
    logger.log().info("logger line");
    logger.finish().await;

    let forgejo_tok = CodeFixRepositoryToken {
        code_host: Some(RunnerCodeHost {
            kind: CodeRepositoryType::Forgejo,
            host_url: "https://forgejo.example.com".to_string(),
            api_url: Some("https://forgejo.example.com/api/v1".to_string()),
            web_url: Some("https://forgejo.example.com/acme/app".to_string()),
            username: Some("bot".to_string()),
            project_id: None,
            has_pull_requests: true,
            is_private_network_allowed: true,
        }),
        ..tok.clone()
    };
    fs::write(work.join("CODEOWNERS"), "*.rs @alice @acme/core\n")?;
    transport
        .responses
        .lock()
        .push_back(Ok(CodeHostHttpResponse::new(
            201,
            json!({ "id": 20, "number": 7, "html_url": "" }).to_string(),
            BTreeMap::new(),
        )));
    transport
        .responses
        .lock()
        .push_back(Ok(CodeHostHttpResponse::new(
            201,
            json!({}).to_string(),
            BTreeMap::new(),
        )));
    let ver = VerificationOutcome {
        status: FixVerificationStatus::Passed,
        summary: "ok".to_string(),
        repair_attempts_used: 0,
        repair_summaries: Vec::new(),
        repair_paths: Vec::new(),
        failed_stage: None,
        failed_command: None,
        output_tail: None,
    };
    let recorded = open_and_record_on_code_host(
        &client,
        &log,
        &redactor,
        &forgejo_tok,
        Arc::clone(&transport) as Arc<dyn CodeHostTransport>,
        RunnerPullRequestAsk {
            task_id: "t1",
            code_repository_id: "r1",
            head_branch: "fix/1",
            base_branch: "main",
            title: "Fix".to_string(),
            body: "Body".to_string(),
            verification: &ver,
            reproduction: None,
            repository_path: &work,
            changed_files: &["src/lib.rs".to_string()],
        },
    )
    .await?;
    assert!(recorded.url.ends_with("/pulls/7"));
    assert!(recorded.unrecorded.is_some());

    Ok(())
}

// ============================================================================
// 4. `engine/mod.rs` & `engine/executor.rs` status, approval, & helper coverage
// ============================================================================

#[tokio::test]
async fn engine_status_wire_formats_approval_helpers_and_manual_steps_are_covered() -> TestResult {
    assert_eq!(clamp_claim_timeout_ms(None), 120_000);
    assert_eq!(clamp_claim_timeout_ms(Some(10)), 1_000);
    assert_eq!(clamp_claim_timeout_ms(Some(99_999_999)), 3_600_000);
    assert_eq!(resolve_step_timeout_ms(0), 30_000);
    assert_eq!(resolve_step_timeout_ms(50), 1_000);
    assert_eq!(resolve_step_timeout_ms(99_999_999), 3_600_000);
    assert_eq!(truncate_step_output("hello"), "hello");
    assert!(truncate_step_output(&"a".repeat(60_000)).contains("[output truncated]"));

    for st in [
        RunbookExecutionStatus::Scheduled,
        RunbookExecutionStatus::Running,
        RunbookExecutionStatus::WaitingForManualStep,
        RunbookExecutionStatus::WaitingOnRunner,
        RunbookExecutionStatus::Completed,
        RunbookExecutionStatus::Failed,
        RunbookExecutionStatus::Cancelled,
    ] {
        let s = serde_json::to_string(&st)?;
        let parsed: RunbookExecutionStatus = serde_json::from_str(&s)?;
        assert_eq!(parsed.as_wire_str(), st.as_wire_str());
        assert_ne!(st.is_active(), st.is_terminal());
    }
    assert!(serde_json::from_str::<RunbookExecutionStatus>("\"Unknown\"").is_err());
    assert_eq!(
        RunbookExecutionStatus::from_wire_str("Waiting for Manual Step"),
        Some(RunbookExecutionStatus::WaitingForManualStep)
    );
    assert_eq!(
        RunbookExecutionStatus::from_wire_str("Waiting on Runner"),
        Some(RunbookExecutionStatus::WaitingOnRunner)
    );

    for sst in [
        RunbookStepExecutionStatus::Pending,
        RunbookStepExecutionStatus::Running,
        RunbookStepExecutionStatus::WaitingForManualStep,
        RunbookStepExecutionStatus::WaitingOnRunner,
        RunbookStepExecutionStatus::Completed,
        RunbookStepExecutionStatus::Failed,
        RunbookStepExecutionStatus::Skipped,
        RunbookStepExecutionStatus::Cancelled,
    ] {
        let s = serde_json::to_string(&sst)?;
        let parsed: RunbookStepExecutionStatus = serde_json::from_str(&s)?;
        assert_eq!(parsed.as_wire_str(), sst.as_wire_str());
        let _ = sst.is_settled();
    }
    assert!(serde_json::from_str::<RunbookStepExecutionStatus>("\"Bogus\"").is_err());

    let mk_step = |id: &str, step_type: RunbookStepType, pre: bool, post: bool| RunbookStep {
        id: id.to_string(),
        name: id.to_string(),
        step_type: step_type.into(),
        script: "echo hi".to_string(),
        payload: json!({}),
        runner_id: None,
        secret_variable_names: Vec::new(),
        claim_timeout_ms: None,
        timeout_in_ms: 5_000,
        continue_on_error: false,
        order: None,
        require_approval_before_running: pre,
        require_approval: post,
    };
    let manual = mk_step("m1", RunbookStepType::Manual, true, true);
    assert!(!can_step_type_require_approval(
        &RunbookStepType::Manual.into()
    ));
    assert!(!step_requires_approval_before_running(&manual));
    assert!(!has_approval_after_step(&manual));
    assert!(is_step_a_stop_for_a_person(&manual));

    let pre = mk_step("b1", RunbookStepType::Bash, true, false);
    let post = mk_step("b2", RunbookStepType::Bash, false, true);
    assert!(step_requires_approval_before_running(&pre));
    assert!(has_approval_after_step(&post));
    assert!(is_step_a_stop_for_a_person(&pre));
    assert!(!get_approval_after_last_step_id("", &[]).is_empty());
    let first_id = get_approval_after_last_step_id("b2", &[]);
    let second_id = get_approval_after_last_step_id("b2", std::slice::from_ref(&first_id));
    assert_ne!(first_id, second_id);

    let moved = move_approvals_before_their_steps(std::slice::from_ref(&post));
    assert_eq!(moved.len(), 2);
    assert_eq!(moved[1].step_type, RunbookStepType::Manual);

    let st_state_pre = RunbookStepExecutionState {
        step: pre.clone(),
        status: RunbookStepExecutionStatus::WaitingForManualStep,
        runner_job_id: None,
        output: None,
        structured_output: None,
        error_message: None,
        exit_code: None,
        note: None,
        started_at: None,
        completed_at: None,
        approved_at: None,
        approved_by_user_id: None,
        completed_by_user_id: None,
    };
    assert!(is_approval_needed_before_running(&st_state_pre));
    assert_eq!(
        get_runbook_step_wait(&st_state_pre),
        Some(RunbookStepWait::ApprovalToRun)
    );
    let st_state_manual = RunbookStepExecutionState {
        step: manual.clone(),
        ..st_state_pre.clone()
    };
    assert_eq!(
        get_runbook_step_wait(&st_state_manual),
        Some(RunbookStepWait::Manual)
    );

    // Run a 2-step manual runbook: skip step 1, complete step 2 -> Completed
    let (engine, _q) = RunbookExecutionEngine::in_memory();
    let proj_id = Uuid::new_v4();
    let rb_id = Uuid::new_v4();
    let now = Utc::now();
    engine.upsert_runbook(Runbook {
        id: rb_id,
        project_id: proj_id,
        name: "Manual Two Step".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![
            mk_step("m1", RunbookStepType::Manual, false, false),
            mk_step("m2", RunbookStepType::Manual, false, false),
        ],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_id,
                project_id: proj_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await?;
    let paused1 = engine.run_execution(exec.id, now).await?;
    assert_eq!(paused1.status, RunbookExecutionStatus::WaitingForManualStep);
    let _ = engine
        .complete_or_skip_manual_step(
            exec.id,
            proj_id,
            "m1",
            ManualStepAction::Skip,
            None,
            Some(Uuid::new_v4()),
            Some("skipped m1".to_string()),
            now,
        )
        .await?;
    let paused2 = engine.run_execution(exec.id, now).await?;
    assert_eq!(paused2.status, RunbookExecutionStatus::WaitingForManualStep);
    let _ = engine
        .complete_or_skip_manual_step(
            exec.id,
            proj_id,
            "m2",
            ManualStepAction::Complete,
            None,
            Some(Uuid::new_v4()),
            Some("completed m2".to_string()),
            now,
        )
        .await?;
    let finished = engine.run_execution(exec.id, now).await?;
    assert_eq!(finished.status, RunbookExecutionStatus::Completed);

    // 5. RunbookStep serde wire formats (floats, strings, "global", all optional IDs, non-object error) & Runbook Debug redaction
    let full_step = RunbookStep {
        id: "wire-1".to_string(),
        name: "Wire Step".to_string(),
        step_type: RunbookStepType::Ssh.into(),
        script: "uptime".to_string(),
        payload: json!({ "description": "Check uptime", "host": "10.0.0.1" }),
        runner_id: Some(Uuid::new_v4()),
        secret_variable_names: vec!["SSH_KEY".to_string()],
        claim_timeout_ms: Some(45_000),
        timeout_in_ms: 15_000,
        continue_on_error: true,
        order: Some(3),
        require_approval_before_running: true,
        require_approval: true,
    };
    let wire_json = serde_json::to_value(&full_step)?;
    let roundtrip: RunbookStep = serde_json::from_value(wire_json)?;
    assert_eq!(roundtrip.id, "wire-1");
    assert_eq!(roundtrip.claim_timeout_ms, Some(45_000));
    assert!(roundtrip.continue_on_error);
    assert!(roundtrip.require_approval_before_running);
    assert!(roundtrip.require_approval);

    // Tolerant float/string order, timeoutInMs, claimTimeoutInMs, agentId="global", description & instructions
    let tolerant_step: RunbookStep = serde_json::from_value(json!({
        "id": "tol-1",
        "title": "Tolerant",
        "type": "JavaScript",
        "order": 2.0,
        "description": "top desc",
        "instructions": "do thing",
        "config": {
            "script": "return 1;",
            "agentId": "global",
            "timeoutInMs": "12000",
            "claimTimeoutInMs": 9000.0
        }
    }))?;
    assert_eq!(tolerant_step.order, Some(2));
    assert!(tolerant_step.runner_id.is_none());
    assert_eq!(tolerant_step.timeout_in_ms, 12_000);
    assert_eq!(tolerant_step.claim_timeout_ms, Some(9_000));
    let tolerant_str_order: RunbookStep = serde_json::from_value(json!({
        "id": "tol-2",
        "name": "StrOrder",
        "stepType": "Bash",
        "order": "7",
        "runnerId": "",
        "timeoutInMs": 8000.0,
        "claimTimeoutMs": "5000"
    }))?;
    assert_eq!(tolerant_str_order.order, Some(7));
    assert!(tolerant_str_order.runner_id.is_none());
    assert!(serde_json::from_value::<RunbookStep>(json!("not-an-object")).is_err());

    let rb_debug = format!(
        "{:?}",
        Runbook {
            id: rb_id,
            project_id: proj_id,
            name: "Secret RB".to_string(),
            is_enabled: true,
            is_webhook_enabled: true,
            webhook_secret_key: Some("whsec_super_secret_value".to_string()),
            steps: vec![tolerant_step],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        }
    );
    assert!(!rb_debug.contains("whsec_super_secret_value"));

    // Legacy post-step `requireApproval: true` pauses after a worker step completes!
    let rb_post_id = Uuid::new_v4();
    let mut post_ai_step = mk_step("ai-post", RunbookStepType::Ai, false, true);
    post_ai_step.payload = json!({ "prompt": "summarize" });
    engine.upsert_runbook(Runbook {
        id: rb_post_id,
        project_id: proj_id,
        name: "Legacy Post Approval".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![post_ai_step],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let post_exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_post_id,
                project_id: proj_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await?;
    let paused_post = engine.run_execution(post_exec.id, now).await?;
    assert_eq!(
        paused_post.status,
        RunbookExecutionStatus::WaitingForManualStep
    );

    // 6. `resolve_clean_remote_url`, `clone_repository` missing-branch fallback + error, `task_details_section`, `database_endpoint_of_identity`
    let empty_spec = CodeFixRepositorySpec {
        id: "r-empty".to_string(),
        organization_name: String::new(),
        repository_name: String::new(),
        main_branch_name: Some("main".to_string()),
        repository_url: None,
        service_path_in_repository: None,
        memory_brief: None,
        setup_command: None,
        build_command: None,
        test_command: None,
    };
    let empty_tok = CodeFixRepositoryToken {
        token: "t".to_string(),
        repository_url: None,
        organization_name: None,
        repository_name: None,
        username: "x-access-token".to_string(),
        server_opens_pull_request: true,
        code_host: None,
    };
    assert!(resolve_clean_remote_url(&empty_spec, &empty_tok).is_err());
    assert!(resolve_clean_remote_url(
        &empty_spec,
        &CodeFixRepositoryToken {
            repository_url: Some("-bad".to_string()),
            ..empty_tok.clone()
        }
    )
    .is_err());
    assert!(resolve_clean_remote_url(
        &empty_spec,
        &CodeFixRepositoryToken {
            repository_url: Some("ssh://github.com/a/b.git".to_string()),
            ..empty_tok.clone()
        }
    )
    .is_err());
    assert!(resolve_clean_remote_url(
        &empty_spec,
        &CodeFixRepositoryToken {
            repository_url: Some("not a valid url".to_string()),
            ..empty_tok.clone()
        }
    )
    .is_err());
    let stripped = resolve_clean_remote_url(
        &empty_spec,
        &CodeFixRepositoryToken {
            repository_url: Some("https://alice:secret@github.com/acme/app.git".to_string()),
            ..empty_tok.clone()
        },
    )?;
    assert_eq!(stripped, "https://github.com/acme/app.git");
    let fallback_gh = resolve_clean_remote_url(
        &CodeFixRepositorySpec {
            organization_name: "acme".to_string(),
            repository_name: "svc".to_string(),
            ..empty_spec.clone()
        },
        &empty_tok,
    )?;
    assert_eq!(fallback_gh, "https://github.com/acme/svc.git");

    // Local bare repo clone with missing requested branch -> falls back to default branch!
    let tmp = TempDir::new()?;
    let bare = tmp.path().join("origin.git");
    let seed = tmp.path().join("seed");
    let work_root = tmp.path().join("clones");
    let cred_root = tmp.path().join("creds");
    fs::create_dir_all(&bare)?;
    fs::create_dir_all(&seed)?;
    fs::create_dir_all(&work_root)?;
    fs::create_dir_all(&cred_root)?;
    run_git_cmd(&bare, &["init", "--bare"])?;
    run_git_cmd(&seed, &["init"])?;
    run_git_cmd(&seed, &["checkout", "-b", "main"])?;
    fs::write(seed.join("README.md"), "hi\n")?;
    run_git_cmd(&seed, &["add", "-A"])?;
    run_git_cmd(
        &seed,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@t.com",
            "commit",
            "-m",
            "init",
        ],
    )?;
    run_git_cmd(&seed, &["remote", "add", "origin", &bare.to_string_lossy()])?;
    run_git_cmd(&seed, &["push", "-u", "origin", "main"])?;
    run_git_cmd(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"])?;

    let bare_url = format!("file://{}", bare.display());
    let local_spec = CodeFixRepositorySpec {
        organization_name: "acme".to_string(),
        repository_name: "bare-app".to_string(),
        repository_url: Some(bare_url.clone()),
        ..empty_spec.clone()
    };
    let local_tok = CodeFixRepositoryToken {
        repository_url: Some(bare_url),
        ..empty_tok.clone()
    };
    let redactor = SecretRedactor::new();
    let cloned = clone_repository(
        &local_spec,
        &local_tok,
        &work_root,
        &cred_root,
        Some("nonexistent-branch-xyz"),
        &GitHostGuard::new(false),
        &redactor,
    )
    .await?;
    assert_eq!(cloned.base_branch, "main");
    assert!(cloned.fallback.is_some());

    // Clone failure against missing bare repo
    let bad_clone = clone_repository(
        &CodeFixRepositorySpec {
            organization_name: "acme".to_string(),
            repository_name: "missing".to_string(),
            repository_url: Some(format!(
                "file://{}/does-not-exist.git",
                tmp.path().display()
            )),
            ..empty_spec
        },
        &empty_tok,
        &work_root,
        &cred_root,
        None,
        &GitHostGuard::new(false),
        &redactor,
    )
    .await;
    assert!(bad_clone.is_err());

    // `task_details_section` edge cases
    assert!(task_details_section(&Value::Null).is_empty());
    assert!(task_details_section(&json!({
        "repositories": [],
        "token": "secret",
        "taskId": "t1",
        "projectId": "p1"
    }))
    .is_empty());
    let huge_details = task_details_section(&json!({
        "message": format!("{}</task-details>", "x".repeat(40_000))
    }));
    assert!(huge_details.contains("truncated"));
    assert!(!huge_details.contains("</task-details></task-details>"));

    // `database_endpoint_of_identity` across all 8 engines + IPv6 + invalid cases
    assert_eq!(
        database_endpoint_of_identity("postgresql|DB.Local."),
        Some("db.local:5432".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("mysql|mysql.local"),
        Some("mysql.local:3306".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("redis|cache.local"),
        Some("cache.local:6379".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("mongodb|mongo.local"),
        Some("mongo.local:27017".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("mssql|sql.local"),
        Some("sql.local:1433".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("oracle|ora.local"),
        Some("ora.local:1521".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("elasticsearch|es.local"),
        Some("es.local:9200".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("memcached|mc.local"),
        Some("mc.local:11211".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("custom|host.local"),
        Some("host.local".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("postgresql|[::1]:5433"),
        Some("[::1]:5433".to_string())
    );
    assert_eq!(
        database_endpoint_of_identity("postgresql|::1"),
        Some("[::1]:5432".to_string())
    );
    assert!(database_endpoint_of_identity("bad||id").is_none());
    assert!(database_endpoint_of_identity("|host").is_none());
    assert!(database_endpoint_of_identity("pg|.").is_none());
    assert!(database_endpoint_of_identity("pg|host:0").is_none());

    Ok(())
}
