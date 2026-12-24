//! The code agent's workspace tools when the file system says no, and the tools that
//! read the workspace.

use ou_runbook::{
    CodeAgentError, ReproductionStateMachine, RunnerSandboxConfig, RunnerSandboxDriver,
    SecretRedactor, WorkingCopy, WorkspaceToolRuntime,
};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn runtime(dir: &Path) -> Result<WorkspaceToolRuntime, CodeAgentError> {
    WorkspaceToolRuntime::new(
        WorkingCopy::open(dir).await?,
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )
}

async fn call(runtime: &mut WorkspaceToolRuntime, name: &str, args: Value) -> (String, bool) {
    let mut repro = ReproductionStateMachine::new(false, None);
    runtime.execute_tool(name, &args, false, &mut repro).await
}

#[tokio::test]
async fn a_file_operation_the_file_system_refuses_is_an_error_the_model_reads() -> TestResult {
    let dir = TempDir::new()?;
    fs::create_dir(dir.path().join("src"))?;
    fs::write(dir.path().join("notes.txt"), "a\n")?;
    let mut runtime = runtime(dir.path()).await?;
    for (tool, args, error) in [
        (
            "write_file",
            json!({ "path": "src", "content": "x" }),
            "Is a directory",
        ),
        (
            "edit_file",
            json!({ "path": "missing.txt", "old_text": "a", "new_text": "b" }),
            "missing.txt does not exist; create it with write_file.",
        ),
        (
            "delete_file",
            json!({ "path": "missing.txt" }),
            "No such file or directory",
        ),
        (
            "move_file",
            json!({ "from": "missing.txt", "to": "moved.txt" }),
            "No such file or directory",
        ),
        (
            "move_file",
            json!({ "from": "notes.txt", "to": "notes.txt/inner.txt" }),
            "File exists",
        ),
        (
            "list_directory",
            json!({ "path": "notes.txt" }),
            "notes.txt is not a folder of the repository.",
        ),
    ] {
        let (answer, failed) = call(&mut runtime, tool, args).await;
        assert!(failed, "{tool}: {answer}");
        // The file system's own refusal, or what the tool says to do instead.
        assert!(
            answer.starts_with(&format!("I/O error: {error}"))
                || answer.ends_with(&format!("refused: {error}")),
            "{tool}: {answer}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn finding_and_searching_read_only_the_workspaces_own_files() -> TestResult {
    let dir = TempDir::new()?;
    fs::create_dir_all(dir.path().join("src"))?;
    fs::create_dir_all(dir.path().join(".git"))?;
    fs::write(dir.path().join(".git/config"), "needle\n")?;
    fs::write(dir.path().join("src/app.ts"), "const needle = 1;\nother\n")?;
    fs::write(dir.path().join("README.md"), "nothing here\n")?;
    // Not text.
    fs::write(dir.path().join("logo.png"), [0xff, 0xfe, 0x00, 0x6e])?;
    symlink(dir.path().join("src/app.ts"), dir.path().join("link.ts"))?;
    let mut runtime = runtime(dir.path()).await?;
    assert_eq!(
        call(&mut runtime, "find_files", json!({ "pattern": "src/*.ts" })).await,
        ("src/app.ts".to_string(), false)
    );
    assert_eq!(
        call(&mut runtime, "search_files", json!({ "pattern": "needle" })).await,
        ("src/app.ts:1:const needle = 1;".to_string(), false)
    );
    Ok(())
}

#[tokio::test]
async fn the_git_tool_passes_its_arguments_on() -> TestResult {
    let dir = TempDir::new()?;
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .output()
    };
    git(&["init", "-q"])?;
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "first change",
    ])?;
    let mut runtime = runtime(dir.path()).await?;
    let (log, is_error) = call(
        &mut runtime,
        "git",
        json!({ "action": "log", "max_count": 1 }),
    )
    .await;
    assert!(!is_error && log.contains("first change"), "{log}");
    Ok(())
}
