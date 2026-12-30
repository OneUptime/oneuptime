//! The code agent as the model meets it, against Node's (`packages/Runner/CodeAgents`):
//! the tools it is offered carry Node's descriptions and parameters, and each argument
//! described does what it says; the system prompt is Node's; the run keeps the limits the
//! server says with each answer.

use async_trait::async_trait;
use chrono::NaiveDate;
use ou_runbook::code_agent_tools::{read_tool_output, SavedOutputs};
use ou_runbook::{
    code_agent_tool_definitions, run_command_tool_definition, workspace_tool_definitions,
    CodeAgentError, CodeAgentServer, CodeFixTaskContext, CodeFixTaskType, InHouseCodeAgent,
    LlmCompletionResponse, LlmMessage, LlmToolCall, LlmToolDefinition, OpenPullRequestRequest,
    ReproductionStateMachine, RunnerSandboxConfig, RunnerSandboxDriver, SecretRedactor,
    WorkingCopy, WorkspaceToolRuntime, CODE_AGENT_BEGIN,
};
use ou_testkit::tool_schemas::lists_without_items;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Answers each completion with the next scripted reply and records what it was sent.
#[derive(Debug, Default)]
struct Server {
    replies: Mutex<VecDeque<LlmCompletionResponse>>,
    sent: Mutex<Vec<(Vec<LlmMessage>, Vec<LlmToolDefinition>)>>,
}

#[async_trait]
impl CodeAgentServer for Server {
    async fn llm_completion(
        &self,
        _task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        self.sent.lock().push((messages.to_vec(), tools.to_vec()));
        Ok(self
            .replies
            .lock()
            .pop_front()
            .unwrap_or(LlmCompletionResponse {
                limits: None,
                context_window_tokens: None,
                content: "Done.".to_string(),
                tool_calls: Vec::new(),
            }))
    }

    async fn open_pull_request(
        &self,
        _: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError> {
        Err(CodeAgentError::BackendError("no pull requests".to_string()))
    }
}

fn reply(content: &str, calls: Vec<(&str, Value)>, limits: Option<Value>) -> LlmCompletionResponse {
    LlmCompletionResponse {
        limits,
        context_window_tokens: None,
        content: content.to_string(),
        tool_calls: calls
            .into_iter()
            .enumerate()
            .map(|(index, (name, arguments))| LlmToolCall {
                id: format!("call-{index}"),
                name: name.to_string(),
                arguments,
            })
            .collect(),
    }
}

fn context() -> CodeFixTaskContext {
    CodeFixTaskContext {
        task_id: "task-1".to_string(),
        task_type: CodeFixTaskType::FixException,
        code_repository_id: "repo-1".to_string(),
        base_branch: "main".to_string(),
        subject_title: "Checkout total is wrong".to_string(),
        analysis_markdown: "The total skips the tax.".to_string(),
        subject_is_private: false,
        memory_brief: None,
        setup_command: None,
        build_command: None,
        test_command: None,
    }
}

fn agent(server: Arc<Server>) -> InHouseCodeAgent {
    InHouseCodeAgent::new(
        server,
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )
}

fn git(dir: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()?;
    if !out.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A repository with two commits, an ignored build folder and a new file.
pub(super) fn repository() -> Result<TempDir, Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let root = dir.path();
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join("docs"))?;
    fs::create_dir_all(root.join("dist"))?;
    fs::write(root.join(".gitignore"), "dist/\n")?;
    fs::write(
        root.join("src/app.ts"),
        "const total = 1;\nconst TAX = 2;\nexport { total };\n",
    )?;
    fs::write(root.join("docs/readme.md"), "# Docs\nThe a.b rule.\naxb\n")?;
    git(root, &["init", "-q", "-b", "main"])?;
    git(root, &["add", "-A"])?;
    git(root, &["commit", "-q", "-m", "first"])?;
    fs::write(
        root.join("src/app.ts"),
        "const total = 3;\nconst TAX = 2;\nexport { total };\n",
    )?;
    fs::write(root.join("src/util.test.ts"), "test('total', () => {});\n")?;
    git(root, &["add", "-A"])?;
    git(root, &["commit", "-q", "-m", "second"])?;
    fs::write(root.join("dist/app.js"), "const total = 3;\n")?;
    fs::write(root.join("src/new.ts"), "export const fresh = true;\n")?;
    fs::write(
        root.join("src/app.ts"),
        "const total = 4;\nconst TAX = 2;\nexport { total };\n",
    )?;
    Ok(dir)
}

async fn runtime(dir: &Path) -> Result<WorkspaceToolRuntime, CodeAgentError> {
    WorkspaceToolRuntime::new(
        WorkingCopy::open(dir).await?,
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )
}

async fn call(runtime: &mut WorkspaceToolRuntime, name: &str, args: Value) -> (String, bool) {
    let mut repro = ReproductionStateMachine::new(false);
    runtime.execute_tool(name, &args, false, &mut repro).await
}

fn properties(tool: &LlmToolDefinition) -> Vec<String> {
    let mut names: Vec<String> = tool.parameters["properties"]
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn the_tools_carry_nodes_descriptions_and_parameters() {
    let tools = workspace_tool_definitions();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "read_file",
            "edit_file",
            "write_file",
            "delete_file",
            "move_file",
            "list_directory",
            "find_files",
            "search_files",
            "git",
            "read_tool_output",
            "update_plan"
        ]
    );
    let expected: [(&str, &[&str], &[&str]); 11] = [
        ("read_file", &["end_line", "path", "start_line"], &["path"]),
        (
            "edit_file",
            &["edits", "new_text", "old_text", "path", "replace_all"],
            &["path"],
        ),
        ("write_file", &["content", "path"], &["path", "content"]),
        ("delete_file", &["path"], &["path"]),
        ("move_file", &["from", "to"], &["from", "to"]),
        ("list_directory", &["depth", "path"], &[]),
        ("find_files", &["path", "pattern"], &["pattern"]),
        (
            "search_files",
            &[
                "case_insensitive",
                "context_lines",
                "files_only",
                "glob",
                "literal",
                "path",
                "pattern",
            ],
            &["pattern"],
        ),
        (
            "git",
            &[
                "action",
                "end_line",
                "max_count",
                "patch",
                "path",
                "revision",
                "start_line",
                "stat",
            ],
            &["action"],
        ),
        (
            "read_tool_output",
            &["end_line", "output_id", "pattern", "start_line"],
            &["output_id"],
        ),
        ("update_plan", &["plan"], &["plan"]),
    ];
    for (tool, (name, props, required)) in tools.iter().zip(expected) {
        assert_eq!(tool.name, name);
        assert_eq!(properties(tool), props.to_vec(), "{name}");
        let sent_required: Vec<&str> = tool.parameters["required"]
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        assert_eq!(sent_required, required.to_vec(), "{name}");
        assert_eq!(tool.parameters["type"], json!("object"));
        assert!(!tool.description.starts_with("Workspace tool"), "{name}");
    }
    assert_eq!(
        tools[0].description,
        "Read a text file of the repository as numbered lines: each line starts with its number and a tab, which are not part of the file. Reads up to 2,000 lines at a time; read a longer file in windows with start_line and end_line - every partial read says which lines it showed and where to read on. A line longer than 2,000 characters is cut unless it is read alone."
    );
    assert_eq!(
        tools[8].parameters["properties"]["action"]["enum"],
        json!(["status", "diff", "log", "show", "blame"])
    );
    assert_eq!(
        tools[10].parameters["properties"]["plan"]["items"]["properties"]["status"]["enum"],
        json!(["pending", "in_progress", "done"])
    );
    assert_eq!(
        tools[1].parameters["properties"]["edits"]["items"]["required"],
        json!(["old_text", "new_text"])
    );

    let run_command = run_command_tool_definition(600);
    assert_eq!(run_command.description, "Run a shell command in the repository root. It stops after 120 seconds unless timeout_seconds gives it longer, up to 600. Returns the exit code and the combined output; a long output shows its start and its end, and read_tool_output reads the rest.");
    assert_eq!(properties(&run_command), ["command", "timeout_seconds"]);
    assert!(run_command_tool_definition(60)
        .description
        .contains("It stops after 60 seconds, the longest a command may run here."));

    // run_command only where commands run, ask_question only where questions are allowed.
    let offered =
        |defs: Vec<LlmToolDefinition>| defs.into_iter().map(|d| d.name).collect::<Vec<_>>();
    let without = offered(code_agent_tool_definitions(None, None, false));
    assert!(!without
        .iter()
        .any(|n| n == "run_command" || n == "ask_question"));
    let with = offered(code_agent_tool_definitions(Some(600), None, true));
    assert_eq!(&with[11..], ["run_command", "ask_question"]);
    // OpenAI refuses the whole task for one list that does not say what is in it.
    for tool in code_agent_tool_definitions(Some(600), None, true) {
        let refused = lists_without_items(&tool.parameters);
        assert!(refused.is_empty(), "{}: {refused:?}", tool.name);
    }
}

#[tokio::test]
async fn the_model_gets_nodes_system_prompt_and_tools() -> TestResult {
    let dir = repository()?;
    fs::write(
        dir.path().join("AGENTS.md"),
        "Run `make check` before you finish.\n",
    )?;
    let server = Arc::new(Server::default());
    let outcome = agent(server.clone())
        .run_with_prompt(
            &context(),
            &WorkingCopy::open(dir.path()).await?,
            "Fix the checkout total: it skips the tax.",
        )
        .await?;
    assert_eq!(outcome.summary, "Done.");
    let sent = server.sent.lock();
    let (messages, tools) = &sent[0];
    assert_eq!(messages[0].role, "system");
    let system = &messages[0].content;
    assert!(
        system.starts_with("Fix the checkout total: it skips the tax."),
        "{system}"
    );
    assert!(system.contains("<repository-instructions file=\"AGENTS.md\">\nRun `make check` before you finish.\n</repository-instructions>"), "{system}");
    assert!(system.contains("## Check your change before you finish"));
    assert!(system.contains("You are working inside a cloned git repository. Work like a careful"));
    assert!(system.contains("- run_command runs a shell command in the repository root."));
    assert!(
        !system.contains("ask_question"),
        "no questions for this task"
    );
    assert_eq!(messages[1].role, "user");
    assert_eq!(messages[1].content, CODE_AGENT_BEGIN);
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names.len(), 12, "{names:?}");
    assert_eq!(names[11], "run_command");
    assert!(
        tools[11].description.contains("up to 600"),
        "the default Time Limit per Command is 10 minutes"
    );
    Ok(())
}

#[tokio::test]
async fn read_edit_and_write_take_nodes_arguments() -> TestResult {
    let dir = repository()?;
    fs::write(dir.path().join("five.txt"), "a\nb\nc\nd\ne\n")?;
    let mut rt = runtime(dir.path()).await?;

    let (window, err) = call(
        &mut rt,
        "read_file",
        json!({ "path": "five.txt", "start_line": 2, "end_line": 3 }),
    )
    .await;
    assert!(!err);
    assert_eq!(
        window,
        "2\tb\n3\tc\n[Showed lines 2 to 3 of 5. Read on with start_line 4.]"
    );
    let (whole, _) = call(&mut rt, "read_file", json!({ "path": "five.txt" })).await;
    assert_eq!(whole, "1\ta\n2\tb\n3\tc\n4\td\n5\te");

    // Several edits apply in order, all or none.
    let (refused, err) = call(
        &mut rt,
        "edit_file",
        json!({ "path": "five.txt", "edits": [
        { "old_text": "a\n", "new_text": "A\n" },
        { "old_text": "missing", "new_text": "x" }
    ] }),
    )
    .await;
    assert!(
        err && refused.contains("Edit 2: old_text was not found"),
        "{refused}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("five.txt"))?,
        "a\nb\nc\nd\ne\n"
    );
    let (edited, err) = call(
        &mut rt,
        "edit_file",
        json!({ "path": "five.txt", "edits": [
        { "old_text": "b\n", "new_text": "B\n" },
        { "old_text": "B\nc", "new_text": "B\nC" }
    ] }),
    )
    .await;
    assert!(!err);
    assert_eq!(
        edited,
        "Edited five.txt. Lines 2 to 3 now read:\n2\tB\n3\tC"
    );

    // Text found more than once is refused unless replace_all.
    fs::write(dir.path().join("twice.txt"), "x = 1\nx = 1\n")?;
    let (refused, err) = call(
        &mut rt,
        "edit_file",
        json!({ "path": "twice.txt", "old_text": "x = 1", "new_text": "x = 2" }),
    )
    .await;
    assert!(
        err && refused.contains("is in twice.txt 2 times"),
        "{refused}"
    );
    let (_, err) = call(&mut rt, "edit_file", json!({ "path": "twice.txt", "old_text": "x = 1", "new_text": "x = 2", "replace_all": true })).await;
    assert!(!err);
    assert_eq!(
        fs::read_to_string(dir.path().join("twice.txt"))?,
        "x = 2\nx = 2\n"
    );

    // write_file replaces only a file read in this task.
    let (refused, err) = call(
        &mut rt,
        "write_file",
        json!({ "path": "docs/readme.md", "content": "gone" }),
    )
    .await;
    assert!(
        err && refused.contains("you have not read it in this task"),
        "{refused}"
    );
    call(&mut rt, "read_file", json!({ "path": "docs/readme.md" })).await;
    let (_, err) = call(
        &mut rt,
        "write_file",
        json!({ "path": "docs/readme.md", "content": "new" }),
    )
    .await;
    assert!(!err);
    let (_, err) = call(
        &mut rt,
        "move_file",
        json!({ "from": "five.txt", "to": "docs/readme.md" }),
    )
    .await;
    assert!(err, "a move never overwrites");
    Ok(())
}

/// read_file shows lines without their ends, so an edit names them without: a file keeps the
/// ends it has, in the lines the edit adds too.
#[tokio::test]
async fn an_edit_keeps_the_line_ends_of_the_file() -> TestResult {
    let dir = repository()?;
    let file = dir.path().join("lines.txt");
    let mut rt = runtime(dir.path()).await?;
    for (before, old, new, after) in [
        (
            "one\r\ntwo\r\nthree\r\n",
            "two\nthree",
            "2\n3\n3.5",
            "one\r\n2\r\n3\r\n3.5\r\n",
        ),
        ("a\r\nb\r\nc\nd\r\n", "c\nd", "C\nD", "a\r\nb\r\nC\nD\r\n"),
        // A line added beside the one replaced.
        (
            "one\r\ntwo\r\nthree\r\n",
            "two",
            "two\ntwo and a half",
            "one\r\ntwo\r\ntwo and a half\r\nthree\r\n",
        ),
        // Lines with both kinds of ends between them.
        (
            "a\r\nb\r\nc\nd\r\n",
            "b\nc\nd",
            "B\nC\nD",
            "a\r\nB\r\nC\r\nD\r\n",
        ),
        ("a\nb\nc\r\nd\n", "c\nd", "C\nD", "a\nb\nC\r\nD\n"),
        // An edit that names Windows ends is made as it is written.
        ("one\r\ntwo\r\n", "one\r\ntwo", "1\n2", "1\n2\r\n"),
        ("one\ntwo\n", "one\ntwo", "1\n2\n3", "1\n2\n3\n"),
    ] {
        fs::write(&file, before)?;
        let args = json!({ "path": "lines.txt", "old_text": old, "new_text": new });
        let (answer, refused) = call(&mut rt, "edit_file", args).await;
        assert!(!refused, "{before:?}: {answer}");
        assert_eq!(fs::read_to_string(&file)?, after, "{before:?}");
    }

    // Two places that read the same are two places, whatever their line ends.
    fs::write(&file, "x\r\ny\nx\ny\n")?;
    let mut args = json!({ "path": "lines.txt", "old_text": "x\ny", "new_text": "z\nw" });
    let (answer, refused) = call(&mut rt, "edit_file", args.clone()).await;
    assert!(
        refused && answer.contains("is in lines.txt 2 times"),
        "{answer}"
    );
    args["replace_all"] = json!(true);
    let (answer, refused) = call(&mut rt, "edit_file", args).await;
    assert!(!refused, "{answer}");
    assert_eq!(fs::read_to_string(&file)?, "z\r\nw\nz\nw\n");
    Ok(())
}

#[tokio::test]
async fn a_file_that_is_not_utf_8_is_never_changed() -> TestResult {
    let dir = repository()?;
    let bytes = b"caf\xe9\n";
    fs::write(dir.path().join("menu.txt"), bytes)?;
    let picture = b"\x89PNG\0\0";
    fs::write(dir.path().join("logo.png"), picture)?;
    let mut rt = runtime(dir.path()).await?;

    let (shown, err) = call(&mut rt, "read_file", json!({ "path": "menu.txt" })).await;
    assert!(!err && shown.starts_with("1\tcaf\u{FFFD}\n"), "{shown}");
    assert!(shown.contains("menu.txt is not UTF-8 text"), "{shown}");

    let edit = json!({ "path": "menu.txt", "old_text": "caf", "new_text": "bar" });
    let anew = json!({ "path": "menu.txt", "content": "bar\n" });
    for (tool, args) in [("edit_file", edit), ("write_file", anew)] {
        let (answer, refused) = call(&mut rt, tool, args).await;
        assert!(refused, "{tool}: {answer}");
        assert!(answer.contains("menu.txt is not UTF-8 text"), "{answer}");
        assert!(
            answer.contains("Leave it as it is, or say in your summary what should change in it."),
            "{answer}"
        );
        assert_eq!(fs::read(dir.path().join("menu.txt"))?, bytes, "{tool}");
    }

    let edit = json!({ "path": "logo.png", "old_text": "PNG", "new_text": "GIF" });
    let anew = json!({ "path": "logo.png", "content": "GIF" });
    for (tool, args) in [("edit_file", edit), ("write_file", anew)] {
        let (answer, refused) = call(&mut rt, tool, args).await;
        assert!(
            refused && answer.contains(&format!("logo.png is a binary file; {tool}")),
            "{answer}"
        );
        assert_eq!(fs::read(dir.path().join("logo.png"))?, picture, "{tool}");
    }
    Ok(())
}

/// Next.js names folders as patterns read: a folder named is that folder, and a pattern with a
/// folder in it counts from there, for names and for contents alike.
#[tokio::test]
async fn a_pattern_with_a_folder_counts_from_the_folder_searched() -> TestResult {
    let dir = repository()?;
    for path in [
        "app/[id]/page.tsx",
        "app/i/page.tsx",
        "app/d/page.tsx",
        "app/[*?]/x/page.tsx",
        "packages/shop/src/cart/total.ts",
        "src/cart/total.ts",
    ] {
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().ok_or("no folder")?)?;
        fs::write(
            file,
            "export default function Page(): null { return null; }\n",
        )?;
    }
    let mut rt = runtime(dir.path()).await?;
    for (path, glob, found) in [
        ("app/[id]", "*.tsx", "app/[id]/page.tsx"),
        ("app/[*?]", "x/*.tsx", "app/[*?]/x/page.tsx"),
        ("app", "[id]/*.tsx", "app/d/page.tsx\napp/i/page.tsx"),
        (
            "packages/shop",
            "src/**/*.ts",
            "packages/shop/src/cart/total.ts",
        ),
        ("src", "./cart/*.ts", "src/cart/total.ts"),
    ] {
        let names = json!({ "path": path, "pattern": glob });
        assert_eq!(
            call(&mut rt, "find_files", names).await,
            (found.to_string(), false),
            "{path}: {glob}"
        );
        let contents =
            json!({ "path": path, "glob": glob, "pattern": "function Page", "files_only": true });
        assert_eq!(
            call(&mut rt, "search_files", contents).await,
            (found.to_string(), false),
            "{path}: {glob}"
        );
    }
    for glob in ["../src/*.ts", "/src/*.ts"] {
        let args = json!({ "path": "app", "glob": glob, "pattern": "Page" });
        let (answer, refused) = call(&mut rt, "search_files", args).await;
        assert!(
            refused && answer.contains("no .. and no leading /."),
            "{answer}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_ignored_folder_is_listed_when_it_is_asked_for() -> TestResult {
    let dir = repository()?;
    let root = dir.path();
    fs::create_dir_all(root.join("dist/parts"))?;
    fs::write(root.join("dist/parts/one.js"), "1\n")?;
    fs::create_dir_all(root.join("empty"))?;
    symlink("src", root.join("sources"))?;
    let mut rt = runtime(root).await?;
    for (args, listed) in [
        (
            json!({}),
            ".git/\n.gitignore\ndist/\ndocs/\nempty/\nsources (link)\nsrc/",
        ),
        (
            json!({ "depth": 3 }),
            ".git/ (git metadata; not listed)\n.gitignore\ndist/ (ignored by .gitignore; not listed)\ndocs/\n  readme.md\nempty/\nsources (link)\nsrc/\n  app.ts\n  new.ts\n  util.test.ts",
        ),
        (json!({ "path": "dist" }), "app.js\nparts/"),
        (
            json!({ "path": "dist", "depth": 2 }),
            "app.js\nparts/\n  one.js",
        ),
        (json!({ "path": "empty" }), "(empty directory)"),
    ] {
        assert_eq!(
            call(&mut rt, "list_directory", args.clone()).await,
            (listed.to_string(), false),
            "{args}"
        );
    }
    for (path, why) in [
        (
            "docs/readme.md",
            "docs/readme.md is a file. read_file reads it.",
        ),
        ("gone", "gone does not exist."),
    ] {
        let (answer, refused) = call(&mut rt, "list_directory", json!({ "path": path })).await;
        assert!(refused && answer.contains(why), "{answer}");
    }

    for number in 0..=2_000 {
        fs::write(root.join(format!("empty/{number}.txt")), "")?;
    }
    let (listed, _) = call(&mut rt, "list_directory", json!({ "path": "empty" })).await;
    let entries = listed.lines().filter(|line| line.ends_with(".txt")).count();
    assert_eq!(entries, 2_000);
    assert!(listed.contains("[Stopped at 2,000 entries."), "{listed}");
    Ok(())
}

/// A commit is one line with its author's name, and nothing shows the author's e-mail address.
#[tokio::test]
async fn the_history_names_a_commit_in_one_line_without_an_address() -> TestResult {
    let dir = repository()?;
    git(dir.path(), &["tag", "-a", "v1", "-m", "The first version"])?;
    let mut rt = runtime(dir.path()).await?;
    let args = json!({ "action": "log", "path": "src/app.ts" });
    let (log, _) = call(&mut rt, "git", args).await;
    let commits: Vec<Vec<&str>> = log
        .lines()
        .map(|line| line.splitn(3, ' ').collect())
        .collect();
    assert_eq!(commits.len(), 2, "{log}");
    for (commit, subject) in commits.iter().zip(["second", "first"]) {
        let [hash, date, rest] = commit[..] else {
            return Err(log.clone().into());
        };
        assert!(
            hash.len() >= 7 && hash.chars().all(|character| character.is_ascii_hexdigit()),
            "{log}"
        );
        NaiveDate::parse_from_str(date, "%Y-%m-%d")?;
        assert_eq!(rest, format!("Test: {subject}"));
    }
    for args in [
        json!({ "action": "log", "patch": true }),
        json!({ "action": "show" }),
        json!({ "action": "show", "revision": "v1", "stat": true }),
        json!({ "action": "blame", "path": "src/util.test.ts" }),
    ] {
        let (shown, refused) = call(&mut rt, "git", args.clone()).await;
        assert!(!refused && shown.contains("Test"), "{args}: {shown}");
        assert!(!shown.contains("example.com"), "{args}: {shown}");
    }
    Ok(())
}

#[tokio::test]
async fn listing_finding_and_searching_take_nodes_arguments() -> TestResult {
    let dir = repository()?;
    let mut rt = runtime(dir.path()).await?;
    let (listed, _) = call(&mut rt, "list_directory", json!({ "depth": 2 })).await;
    assert_eq!(
        listed,
        ".git/ (git metadata; not listed)\n.gitignore\ndist/ (ignored by .gitignore; not listed)\ndocs/\n  readme.md\nsrc/\n  app.ts\n  new.ts\n  util.test.ts"
    );
    let (top, _) = call(&mut rt, "list_directory", json!({ "path": "src" })).await;
    assert_eq!(top, "app.ts\nnew.ts\nutil.test.ts");

    let (found, _) = call(&mut rt, "find_files", json!({ "pattern": "**/*.test.ts" })).await;
    assert_eq!(found, "src/util.test.ts");
    let (found, _) = call(&mut rt, "find_files", json!({ "pattern": "*.{md,js}" })).await;
    assert_eq!(found, "docs/readme.md", "dist/ is ignored");
    let (found, _) = call(
        &mut rt,
        "find_files",
        json!({ "pattern": "*.ts", "path": "src" }),
    )
    .await;
    assert_eq!(found, "src/app.ts\nsrc/new.ts\nsrc/util.test.ts");
    let (found, _) = call(&mut rt, "find_files", json!({ "pattern": "UTIL" })).await;
    assert_eq!(found, "src/util.test.ts");

    let (hits, _) = call(
        &mut rt,
        "search_files",
        json!({ "pattern": "const \\w+ = \\d", "path": "src" }),
    )
    .await;
    assert_eq!(
        hits,
        "src/app.ts:1:const total = 4;\nsrc/app.ts:2:const TAX = 2;"
    );
    let (hits, _) = call(
        &mut rt,
        "search_files",
        json!({ "pattern": "tax", "case_insensitive": true, "files_only": true }),
    )
    .await;
    assert_eq!(hits, "src/app.ts");
    let (regex, _) = call(
        &mut rt,
        "search_files",
        json!({ "pattern": "a.b", "glob": "*.md" }),
    )
    .await;
    assert_eq!(
        regex,
        "docs/readme.md:2:The a.b rule.\ndocs/readme.md:3:axb"
    );
    let (literal, _) = call(
        &mut rt,
        "search_files",
        json!({ "pattern": "a.b", "literal": true }),
    )
    .await;
    assert_eq!(literal, "docs/readme.md:2:The a.b rule.");
    let (context, _) = call(
        &mut rt,
        "search_files",
        json!({ "pattern": "TAX", "context_lines": 1, "path": "src/app.ts" }),
    )
    .await;
    assert_eq!(context, "src/app.ts-1-const total = 4;\nsrc/app.ts:2:const TAX = 2;\nsrc/app.ts-3-export { total };");
    let (none, err) = call(
        &mut rt,
        "search_files",
        json!({ "pattern": "fresh", "glob": "*.md" }),
    )
    .await;
    assert_eq!((none.as_str(), err), ("No matches.", false));
    Ok(())
}

#[tokio::test]
async fn git_reads_with_nodes_actions_and_never_writes() -> TestResult {
    let dir = repository()?;
    let mut rt = runtime(dir.path()).await?;
    let (status, _) = call(&mut rt, "git", json!({ "action": "status" })).await;
    assert!(
        status.contains(" M src/app.ts") && status.contains("?? src/new.ts"),
        "{status}"
    );
    let (diff, _) = call(&mut rt, "git", json!({ "action": "diff" })).await;
    assert!(diff.contains("+const total = 4;"), "{diff}");
    assert!(
        diff.contains(
            "New files (git diff does not show them; read them with read_file):\nsrc/new.ts"
        ),
        "{diff}"
    );
    let (stat, _) = call(
        &mut rt,
        "git",
        json!({ "action": "diff", "stat": true, "path": "src/app.ts" }),
    )
    .await;
    assert!(
        stat.contains("src/app.ts | 2 +-") && !stat.contains("New files"),
        "{stat}"
    );
    let (log, _) = call(&mut rt, "git", json!({ "action": "log", "max_count": 1 })).await;
    assert!(log.contains("second") && !log.contains("first"), "{log}");
    let (old, _) = call(
        &mut rt,
        "git",
        json!({ "action": "show", "revision": "HEAD~1:src/app.ts" }),
    )
    .await;
    assert_eq!(
        old.trim(),
        "const total = 1;\nconst TAX = 2;\nexport { total };"
    );
    let (blame, _) = call(
        &mut rt,
        "git",
        json!({ "action": "blame", "path": "src/app.ts", "start_line": 2, "end_line": 2 }),
    )
    .await;
    assert!(
        blame.contains("const TAX = 2;") && !blame.contains("total"),
        "{blame}"
    );
    for refused in [
        json!({ "action": "push" }),
        json!({ "action": "log", "revision": "--output=/tmp/x" }),
        json!({ "action": "diff", "path": "../outside" }),
        json!({ "action": "blame" }),
    ] {
        assert!(call(&mut rt, "git", refused.clone()).await.1, "{refused}");
    }
    Ok(())
}

/// Reads what `tool` shows of `args` on from window to window, as each window says, and answers
/// the lines without their numbers. Every line comes once, in its place.
async fn read_on(
    rt: &mut WorkspaceToolRuntime,
    tool: &str,
    mut args: Value,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut lines = Vec::new();
    loop {
        args["start_line"] = json!(lines.len() + 1);
        let (window, err) = call(rt, tool, args.clone()).await;
        assert!(!err && !window.contains("left out"), "{window}");
        // One window: 30,000 characters, and the words on where to read on.
        assert!(window.chars().count() < 30_100, "{tool}: {window}");
        for line in window.lines().filter(|line| !line.starts_with('[')) {
            let (number, text) = line.split_once('\t').ok_or("a line without its number")?;
            assert_eq!(number, (lines.len() + 1).to_string());
            lines.push(text.to_string());
        }
        let next = format!("Read on with start_line {}.]", lines.len() + 1);
        if !window.ends_with(&next) {
            return Ok(lines);
        }
    }
}

/// #19331: a window was shortened once more, to its start and its end, though it said that all
/// of its lines were shown.
#[tokio::test]
async fn a_long_file_and_a_long_output_are_read_on_window_by_window() -> TestResult {
    let dir = repository()?;
    let words = "x".repeat(90);
    let written: Vec<String> = (1..=2_000)
        .map(|number| format!("line {number:05} {words}"))
        .collect();
    fs::write(dir.path().join("long.txt"), written.join("\n"))?;
    let wide = "w".repeat(40_000);
    fs::write(dir.path().join("wide.txt"), format!("a\n{wide}\nc\n"))?;
    let mut rt = runtime(dir.path())
        .await?
        .with_command_timeout(Duration::from_secs(10));

    let of_the_file = json!({ "path": "long.txt" });
    assert_eq!(read_on(&mut rt, "read_file", of_the_file).await?, written);

    // A command's long output, too, whose middle was left out.
    let command = format!("seq -f 'line %05g {words}' 1 2000");
    let (shown, _) = call(&mut rt, "run_command", json!({ "command": command })).await;
    assert!(shown.contains("output_id out-1, start_line"), "{shown}");
    let of_the_output = json!({ "output_id": "out-1", "end_line": 9_999 });
    let read = read_on(&mut rt, "read_tool_output", of_the_output).await?;
    assert_eq!(read[0], "Exit code: 0");
    assert_eq!(read[1..], written);

    // The lines that hold a text: the first of them, and where the others begin.
    let of_a_text = json!({ "output_id": "out-1", "pattern": "LINE" });
    let (found, _) = call(&mut rt, "read_tool_output", of_a_text).await;
    let first = found.lines().count() - 1;
    assert!(found.starts_with("2\tline 00001 ") && found.chars().count() < 30_150);
    let others = format!(
        "\n[{} more lines hold it, after line {}: read on with start_line {}, or look for a longer text.]",
        2_000 - first,
        first + 1,
        first + 2
    );
    assert!(found.ends_with(&others), "{found}");

    // A line that is read alone is shown as far as one window goes.
    let alone = json!({ "path": "wide.txt", "start_line": 2, "end_line": 2 });
    let (line, _) = call(&mut rt, "read_file", alone).await;
    assert_eq!(
        line,
        format!(
            "2\t{}… [line cut at 30,000 characters]\n[Showed lines 2 to 2 of 3. Read on with start_line 3.]",
            &wide[..30_000]
        )
    );
    Ok(())
}

/// #19364: a search that had passed over a large file said "No matches.", also of a file that
/// was named.
#[tokio::test]
async fn a_search_names_the_large_files_it_passed_over_and_searches_one_that_is_named() -> TestResult
{
    let dir = repository()?;
    // 6 MB in lines of 1 KB.
    let filler = format!("{}\n", "x".repeat(1_023)).repeat(6 * 1024);
    fs::write(dir.path().join("data.txt"), format!("{filler}needle\n"))?;
    // No text: it has nothing that a search could show.
    let picture = [vec![0u8; 16], filler.clone().into_bytes()].concat();
    fs::write(dir.path().join("picture.bin"), picture)?;
    let mut rt = runtime(dir.path()).await?;

    let passed_over =
        "[Not searched, being larger than 4 MB: data.txt (6 MB). Name one as path to search it.]";
    let nothing = json!({ "pattern": "needle" });
    let (searched, err) = call(&mut rt, "search_files", nothing).await;
    assert!(!err);
    assert_eq!(searched, format!("No matches.\n{passed_over}"));
    let something = json!({ "pattern": "TAX" });
    let (searched, _) = call(&mut rt, "search_files", something).await;
    assert_eq!(
        searched,
        format!("src/app.ts:2:const TAX = 2;\n{passed_over}")
    );
    // Where it was not looked for, nothing is said of it.
    let elsewhere = json!({ "pattern": "needle", "path": "src" });
    let (searched, _) = call(&mut rt, "search_files", elsewhere).await;
    assert_eq!(searched, "No matches.");

    let named = json!({ "pattern": "needle", "path": "data.txt" });
    let (searched, _) = call(&mut rt, "search_files", named).await;
    assert_eq!(searched, "data.txt:6145:needle");
    Ok(())
}

/// #19364: such a file was taken into memory whole, and a pipe read until somebody wrote to it.
#[tokio::test]
async fn a_file_too_large_to_be_read_whole_and_a_pipe_are_refused_unread() -> TestResult {
    let dir = repository()?;
    // It has a size, and takes no room on the disk.
    fs::File::create(dir.path().join("dump.sql"))?.set_len(45 * 1024 * 1024 + 1024 * 512)?;
    let made = Command::new("mkfifo")
        .arg(dir.path().join("pipe"))
        .status()?;
    assert!(made.success());
    let mut rt = runtime(dir.path()).await?;

    let edit = json!({ "path": "dump.sql", "old_text": "a", "new_text": "b" });
    let write = json!({ "path": "dump.sql", "content": "b" });
    let search = json!({ "path": "dump.sql", "pattern": "a" });
    for (tool, args) in [
        ("read_file", json!({ "path": "dump.sql" })),
        ("edit_file", edit),
        ("write_file", write),
        ("search_files", search),
    ] {
        let (said, err) = call(&mut rt, tool, args).await;
        assert!(err, "{tool}: {said}");
        assert!(
            said.contains("dump.sql is 45.5 MB, too large to read here (32 MB at most)."),
            "{tool}: {said}"
        );
        assert_eq!(rt.narration(), format!("{tool} dump.sql failed: too large"));
    }
    for (tool, args) in [
        ("read_file", json!({ "path": "pipe" })),
        ("write_file", json!({ "path": "pipe", "content": "b" })),
    ] {
        let (said, err) = call(&mut rt, tool, args).await;
        assert!(
            err && said.contains("pipe is not a regular file."),
            "{said}"
        );
    }
    // A folder and a file that is not there are said as before.
    for path in ["src", "gone.txt"] {
        let (said, err) = call(&mut rt, "read_file", json!({ "path": path })).await;
        assert!(err && !said.contains("regular file"), "{said}");
    }
    Ok(())
}

/// #19364: all of a task's long outputs were kept until its end.
#[test]
fn the_oldest_long_outputs_are_let_go_and_asking_for_one_says_so() -> TestResult {
    let mut outputs = SavedOutputs::default();
    let read = |outputs: &SavedOutputs, id: &str| {
        read_tool_output(outputs, &json!({ "output_id": id, "end_line": 1 }))
    };
    for number in 1..=3 {
        assert_eq!(outputs.next_id(), format!("out-{number}"));
        let text = format!("output {number}\n{}", "x".repeat(15_000_000));
        outputs.keep(format!("run_command make {number}"), text);
    }
    let gone = read(&outputs, "out-1").err().ok_or("out-1 was let go")?;
    assert!(gone.to_string().contains("run its tool again"), "{gone}");
    assert_eq!(outputs.label("out-1"), None);
    for number in 2..=3 {
        let id = format!("out-{number}");
        assert!(read(&outputs, &id)?
            .text
            .contains(&format!("output {number}\n")));
        let label = format!("run_command make {number}");
        assert_eq!(outputs.label(&id), Some(label.as_str()));
    }
    // The newest is kept however long it is, and no id is given twice.
    outputs.keep("run_command make 4".to_string(), "y".repeat(41_000_000));
    assert!(read(&outputs, "out-3").is_err() && read(&outputs, "out-4").is_ok());
    assert_eq!(outputs.next_id(), "out-5");
    Ok(())
}

#[tokio::test]
async fn long_outputs_plans_and_command_time_limits_work_as_described() -> TestResult {
    let dir = repository()?;
    // Ten seconds: room for a loaded machine to finish what is asked to finish.
    let mut rt = runtime(dir.path())
        .await?
        .with_command_timeout(Duration::from_secs(10));

    // A long output shows its start and its end; read_tool_output reads the rest.
    let (shown, err) = call(
        &mut rt,
        "run_command",
        json!({ "command": "seq -f 'line %05g of the output' 1 3000" }),
    )
    .await;
    assert!(!err);
    assert!(
        shown.starts_with("Exit code: 0\nline 00001"),
        "{}",
        &shown[..100]
    );
    assert!(shown.contains("output_id out-1, start_line"), "{shown}");
    assert!(shown.trim_end().ends_with("line 03000 of the output"));
    let (middle, _) = call(
        &mut rt,
        "read_tool_output",
        json!({ "output_id": "out-1", "start_line": 1501, "end_line": 1502 }),
    )
    .await;
    assert_eq!(middle, "1501\tline 01500 of the output\n1502\tline 01501 of the output\n[Lines 1501 to 1502 of 3001. Read on with start_line 1503.]");
    let (found, _) = call(
        &mut rt,
        "read_tool_output",
        json!({ "output_id": "out-1", "pattern": "LINE 02999" }),
    )
    .await;
    assert_eq!(found, "3000\tline 02999 of the output");

    // The plan: one step in progress at most.
    let (refused, err) = call(
        &mut rt,
        "update_plan",
        json!({ "plan": [
        { "step": "a", "status": "in_progress" }, { "step": "b", "status": "in_progress" }
    ] }),
    )
    .await;
    assert!(
        err && refused.contains("At most one step is in_progress"),
        "{refused}"
    );
    let (plan, _) = call(
        &mut rt,
        "update_plan",
        json!({ "plan": [
        { "step": "Reproduce", "status": "done" },
        { "step": "Fix", "status": "in_progress" },
        { "step": "Test", "status": "pending" }
    ] }),
    )
    .await;
    assert_eq!(plan, "Plan updated:\n[x] Reproduce\n[>] Fix\n[ ] Test");

    // A command gets what it asks for, up to the longest allowed, and is told how to ask.
    let (timed_out, _) = call(
        &mut rt,
        "run_command",
        json!({ "command": "sleep 3", "timeout_seconds": 1 }),
    )
    .await;
    assert!(timed_out.starts_with("Command timed out after 1 second. If it needs longer, such as a slow install, build or test suite, run it again with timeout_seconds (at most 10)."), "{timed_out}");
    let (finished, _) = call(
        &mut rt,
        "run_command",
        json!({ "command": "sleep 2", "timeout_seconds": "600" }),
    )
    .await;
    assert_eq!(finished, "Exit code: 0");
    Ok(())
}

#[tokio::test]
async fn the_run_keeps_the_limits_the_server_says_with_each_answer() -> TestResult {
    let dir = repository()?;
    let server = Arc::new(Server::default());
    {
        let mut replies = server.replies.lock();
        replies.push_back(reply(
            "Looking around.",
            vec![("list_directory", json!({}))],
            Some(
                json!({ "maxModelCalls": 3, "modelCallsUsed": 1, "commandTimeLimitInMinutes": 1 }),
            ),
        ));
        replies.push_back(reply(
            "Reading.",
            vec![("read_file", json!({ "path": "src/app.ts" }))],
            Some(json!({ "maxModelCalls": 3, "modelCallsUsed": 2, "maxToolCalls": 1, "commandTimeLimitInMinutes": 1 })),
        ));
        replies.push_back(reply("Final.", vec![], None));
    }
    let outcome = agent(server.clone())
        .run_with_prompt(&context(), &WorkingCopy::open(dir.path()).await?, "Fix it.")
        .await?;
    let sent = server.sent.lock();
    assert_eq!(sent.len(), 3);
    // The Time Limit per Command the server said is the longest a command may ask for.
    let run_command = sent[1]
        .1
        .iter()
        .find(|tool| tool.name == "run_command")
        .ok_or("no run_command")?;
    assert!(run_command
        .description
        .contains("It stops after 60 seconds, the longest a command may run here."));
    // A tool call past the project's limit is answered, not made.
    let skipped = sent[2].0.iter().find(|m| {
        m.role == "tool"
            && m.tool_call_id.as_deref() == Some("call-0")
            && m.content.starts_with("Skipped")
    });
    assert_eq!(
        skipped.map(|m| m.content.as_str()),
        Some("Skipped: this run has made 1 tool call, the most the project allows per run. Answer with the data you already have.")
    );
    // The last model call the run may make is asked for an answer, without tools.
    assert!(sent[2].1.is_empty());
    let last = sent[2]
        .0
        .last()
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert_eq!(last, "This is the last model call this run may make: the project allows 3 model calls per run. Do not request any more tools. Reply now with a plain-text summary of the changes you made and anything left undone.");
    assert_eq!(outcome.summary, "Final.\n\n_This run stopped at this project's limit of 3 model calls per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._");
    Ok(())
}

#[tokio::test]
async fn a_run_out_of_time_answers_once_more_and_says_so() -> TestResult {
    let dir = repository()?;
    let server = Arc::new(Server::default());
    server.replies.lock().push_back(reply(
        "Starting.",
        vec![("list_directory", json!({}))],
        Some(json!({ "timeLimitInMinutes": 30, "timeLimitSource": "Project", "timeLeftMs": 0 })),
    ));
    server
        .replies
        .lock()
        .push_back(reply("What I did so far.", vec![], None));
    let outcome = agent(server.clone())
        .run_with_prompt(&context(), &WorkingCopy::open(dir.path()).await?, "Fix it.")
        .await?;
    let sent = server.sent.lock();
    assert_eq!(sent.len(), 2);
    let tool = sent[1]
        .0
        .iter()
        .find(|m| m.role == "tool")
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert_eq!(tool, "Skipped: this run has reached its time limit of 30 minutes. Answer with the data you already have.");
    assert!(sent[1].1.is_empty());
    assert!(sent[1].0.last().is_some_and(|m| m.content.starts_with(
        "This run has reached its time limit of 30 minutes. Do not request any more tools."
    )));
    assert_eq!(outcome.summary, "What I did so far.\n\n_This run stopped at this project's time limit of 30 minutes per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run._");
    Ok(())
}
